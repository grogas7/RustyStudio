//! WAV file loading.

use std::path::Path;

use hound::{SampleFormat, WavReader};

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

impl WavData {
    /// Fails with [`AudioError::SampleRateMismatch`] unless the file matches the
    /// device sample rate. Playing it anyway would change its pitch.
    pub fn check_sample_rate(&self, device: u32) -> Result<(), AudioError> {
        if self.sample_rate == device {
            Ok(())
        } else {
            Err(AudioError::SampleRateMismatch {
                file: self.sample_rate,
                device,
            })
        }
    }
}

/// Loads an integer or float WAV file and downmixes it to mono.
pub fn load_wav(path: &Path) -> Result<WavData, AudioError> {
    let decode_error =
        |e: hound::Error| AudioError::WavDecodeError(format!("{}: {e}", path.display()));

    let mut reader = WavReader::open(path).map_err(decode_error)?;
    let spec = reader.spec();
    let samples = match spec.sample_format {
        SampleFormat::Float => downmix(reader.samples::<f32>(), spec.channels),
        SampleFormat::Int => {
            let scale = 1.0 / 2.0_f32.powi(i32::from(spec.bits_per_sample) - 1);
            let samples = reader
                .samples::<i32>()
                .map(|sample| sample.map(|value| value as f32 * scale));
            downmix(samples, spec.channels)
        }
    }
    .map_err(decode_error)?;

    Ok(WavData {
        samples,
        sample_rate: spec.sample_rate,
        channels: spec.channels,
    })
}

/// Averages each frame of interleaved samples.
fn downmix(
    interleaved: impl Iterator<Item = hound::Result<f32>>,
    channels: u16,
) -> hound::Result<Vec<f32>> {
    let channels = usize::from(channels).max(1);
    let mut mono = Vec::with_capacity(interleaved.size_hint().0 / channels);
    let mut sum = 0.0;
    for (index, sample) in interleaved.enumerate() {
        sum += sample?;
        if (index + 1) % channels == 0 {
            mono.push(sum / channels as f32);
            sum = 0.0;
        }
    }
    Ok(mono)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hound::{Sample, WavSpec, WavWriter};
    use std::path::PathBuf;

    /// A WAV in the temp directory that is removed when dropped.
    struct TempWav(PathBuf);

    impl TempWav {
        fn new<S: Sample + Copy>(name: &str, spec: WavSpec, samples: &[S]) -> Self {
            let file = format!("trackrust-{}-{name}.wav", std::process::id());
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
    fn reports_sample_rate_mismatch() {
        let wav = TempWav::new("rate", spec(1, 16, SampleFormat::Int), &[0_i16]);
        let data = load_wav(&wav.0).unwrap();
        assert_eq!(data.check_sample_rate(44_100), Ok(()));
        assert_eq!(
            data.check_sample_rate(48_000),
            Err(AudioError::SampleRateMismatch {
                file: 44_100,
                device: 48_000
            })
        );
    }

    #[test]
    fn missing_file_is_an_error() {
        let result = load_wav(Path::new("does-not-exist.wav"));
        assert!(matches!(result, Err(AudioError::WavDecodeError(_))));
    }
}
