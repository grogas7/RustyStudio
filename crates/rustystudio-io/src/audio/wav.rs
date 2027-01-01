//! WAV file loading.

use std::path::Path;

use hound::{SampleFormat, WavReader, WavSpec};
use rustystudio_core::instrument::SampleAudio;

use super::AudioError;

/// A decoded WAV file.
#[derive(Debug, Clone, PartialEq)]
pub struct WavData {
    /// Mono samples. Multi-channel files are averaged down to one channel.
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    /// The number of channels in the file, before downmixing.
    pub channels: u16,
}

/// Loads an integer or float WAV file and downmixes it to mono.
pub fn load_wav(path: &Path) -> Result<WavData, AudioError> {
    let (samples, spec) = decode(path, average)?;
    Ok(WavData {
        samples,
        sample_rate: spec.sample_rate,
        channels: spec.channels,
    })
}

/// Loads a WAV file for a sampler. Stereo stays stereo. Files with more channels are averaged down to
/// one, like clips, because it is not certain which of them are left and right.
pub fn load_sample(path: &Path) -> Result<SampleAudio, AudioError> {
    let (mut frames, spec) = decode(path, |frame| match frame {
        [left, right] => [*left, *right],
        frame => [average(frame); 2],
    })?;
    if frames.is_empty() {
        let error = format!("{}: there is no audio in it", path.display());
        return Err(AudioError::WavDecodeError(error));
    }
    for sample in frames.iter_mut().flatten() {
        // A single one of these in a damaged file would silence the whole mix.
        if !sample.is_finite() {
            *sample = 0.0;
        }
    }
    Ok(SampleAudio {
        frames,
        sample_rate: spec.sample_rate,
        channels: spec.channels,
    })
}

fn average(frame: &[f32]) -> f32 {
    frame.iter().sum::<f32>() / frame.len().max(1) as f32
}

/// Reads a file and converts each of its frames, which have a sample for every channel.
fn decode<T>(path: &Path, convert: impl Fn(&[f32]) -> T) -> Result<(Vec<T>, WavSpec), AudioError> {
    let decode_error =
        |e: hound::Error| AudioError::WavDecodeError(format!("{}: {e}", path.display()));

    let mut reader = WavReader::open(path).map_err(decode_error)?;
    let spec = reader.spec();
    let frames = match spec.sample_format {
        SampleFormat::Float => collect_frames(reader.samples::<f32>(), spec.channels, convert),
        SampleFormat::Int => {
            let scale = 1.0 / 2.0_f32.powi(i32::from(spec.bits_per_sample) - 1);
            let samples = reader
                .samples::<i32>()
                .map(|sample| sample.map(|value| value as f32 * scale));
            collect_frames(samples, spec.channels, convert)
        }
    }
    .map_err(decode_error)?;

    Ok((frames, spec))
}

fn collect_frames<T>(
    interleaved: impl Iterator<Item = hound::Result<f32>>,
    channels: u16,
    convert: impl Fn(&[f32]) -> T,
) -> hound::Result<Vec<T>> {
    let channels = usize::from(channels).max(1);
    let mut frames = Vec::with_capacity(interleaved.size_hint().0 / channels);
    let mut frame = Vec::with_capacity(channels);
    for sample in interleaved {
        frame.push(sample?);
        if frame.len() == channels {
            frames.push(convert(&frame));
            frame.clear();
        }
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hound::{Sample, WavWriter};
    use std::path::PathBuf;

    /// A WAV in the temp directory that is removed when dropped.
    struct TempWav(PathBuf);

    impl TempWav {
        fn new<S: Sample + Copy>(name: &str, spec: WavSpec, samples: &[S]) -> Self {
            let file = format!("rustystudio-{}-{name}.wav", std::process::id());
            let path = std::env::temp_dir().join(file);
            let mut writer = WavWriter::create(&path, spec).unwrap();
            for sample in samples {
                writer.write_sample(*sample).unwrap();
            }
            writer.finalize().unwrap();
            Self(path)
        }
    }

    impl Drop for TempWav {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn spec(channels: u16, bits_per_sample: u16, sample_format: SampleFormat) -> WavSpec {
        WavSpec {
            channels,
            sample_rate: 44_100,
            bits_per_sample,
            sample_format,
        }
    }

    #[test]
    fn downmixes_16_bit_stereo() {
        let samples = [16_384_i16, 0, -32_768, -32_768];
        let wav = TempWav::new("stereo16", spec(2, 16, SampleFormat::Int), &samples);
        let data = load_wav(&wav.0).unwrap();
        assert_eq!(data.samples, [0.25, -1.0]);
        assert_eq!((data.sample_rate, data.channels), (44_100, 2));
    }

    #[test]
    fn loads_24_bit_and_float_mono() {
        let int = TempWav::new("mono24", spec(1, 24, SampleFormat::Int), &[4_194_304_i32]);
        assert_eq!(load_wav(&int.0).unwrap().samples, [0.5]);

        let samples = [0.5_f32, -0.25];
        let float = TempWav::new("float32", spec(1, 32, SampleFormat::Float), &samples);
        assert_eq!(load_wav(&float.0).unwrap().samples, samples);
    }

    #[test]
    fn samples_stay_in_stereo() {
        let int = SampleFormat::Int;
        let stereo = [16_384_i16, 0, -32_768, 8_192];
        let wav = TempWav::new("sample-stereo", spec(2, 16, int), &stereo);
        let sample = load_sample(&wav.0).unwrap();
        assert_eq!(sample.frames, [[0.5, 0.0], [-1.0, 0.25]]);
        assert_eq!((sample.sample_rate, sample.channels), (44_100, 2));
        // One channel is heard on both sides, and more than two are averaged.
        let wav = TempWav::new("sample-mono", spec(1, 16, int), &[16_384_i16, 0]);
        assert_eq!(load_sample(&wav.0).unwrap().frames, [[0.5; 2], [0.0; 2]]);
        let four = [16_384_i16, 0, 16_384, 0];
        let wav = TempWav::new("sample-four", spec(4, 16, int), &four);
        assert_eq!(load_sample(&wav.0).unwrap().frames, [[0.25; 2]]);
    }

    #[test]
    fn samples_without_usable_audio() {
        let float = spec(1, 32, SampleFormat::Float);
        let wav = TempWav::new("sample-empty", float, &[] as &[f32]);
        let result = load_sample(&wav.0);
        assert!(matches!(result, Err(AudioError::WavDecodeError(_))));
        let values = [0.5, f32::NAN, f32::INFINITY];
        let wav = TempWav::new("sample-damaged", float, &values);
        let frames = load_sample(&wav.0).unwrap().frames;
        assert_eq!(frames, [[0.5; 2], [0.0; 2], [0.0; 2]]);
    }

    #[test]
    fn missing_file_is_an_error() {
        let result = load_wav(Path::new("does-not-exist.wav"));
        assert!(matches!(result, Err(AudioError::WavDecodeError(_))));
    }
}
