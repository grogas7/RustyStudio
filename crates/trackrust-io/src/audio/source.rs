//! What the engine plays, and its overview for display.

use std::f32::consts::TAU;
use std::path::Path;
use std::sync::Arc;

use trackrust_core::message::SourceInfo;

use super::{AudioError, load_wav};

const TONE_HZ: f64 = 440.0;
const TONE_SECONDS: u32 = 2;
const TONE_AMPLITUDE: f32 = 0.2;

/// Sections in the waveform overview.
const PEAK_COUNT: usize = 1024;

/// Something to play. Cheap to clone.
#[derive(Debug, Clone)]
pub enum Source {
    /// A 2-second 440 Hz sine, available at any sample rate.
    TestTone,
    /// Mono samples from a file, at a fixed sample rate.
    File {
        name: String,
        samples: Arc<Vec<f32>>,
        sample_rate: u32,
    },
}

impl Source {
    /// Loads a WAV file.
    pub fn load(path: &Path) -> Result<Self, AudioError> {
        let wav = load_wav(path)?;
        let name = path.file_name().unwrap_or(path.as_os_str());
        Ok(Self::File {
            name: name.to_string_lossy().into_owned(),
            samples: Arc::new(wav.samples),
            sample_rate: wav.sample_rate,
        })
    }

    /// The samples to play on a device running at `device_rate`.
    pub fn samples_at(&self, device_rate: u32) -> Result<Arc<Vec<f32>>, AudioError> {
        match self {
            Self::TestTone => Ok(Arc::new(test_tone(device_rate))),
            Self::File {
                samples,
                sample_rate,
                ..
            } => {
                if *sample_rate == device_rate {
                    Ok(Arc::clone(samples))
                } else {
                    // Playing it anyway would change its pitch.
                    Err(AudioError::SampleRateMismatch {
                        file: *sample_rate,
                        device: device_rate,
                    })
                }
            }
        }
    }

    /// Describes the source for display, given its samples.
    pub(super) fn info(&self, samples: &[f32]) -> SourceInfo {
        SourceInfo {
            name: match self {
                Self::TestTone => "440 Hz test tone".into(),
                Self::File { name, .. } => name.clone(),
            },
            frames: samples.len(),
            peaks: peaks(samples, PEAK_COUNT),
        }
    }
}

fn test_tone(sample_rate: u32) -> Vec<f32> {
    (0..sample_rate * TONE_SECONDS)
        .map(|n| {
            // Keep only the fraction of the current cycle, so precision does not
            // degrade over time.
            let cycles = f64::from(n) * TONE_HZ / f64::from(sample_rate);
            (cycles.fract() as f32 * TAU).sin() * TONE_AMPLITUDE
        })
        .collect()
}

/// The largest absolute value in each of `count` equal sections, or every sample's if
/// there are fewer than that.
fn peaks(samples: &[f32], count: usize) -> Vec<f32> {
    let count = count.min(samples.len());
    (0..count)
        .map(|i| {
            let section = i * samples.len() / count..(i + 1) * samples.len() / count;
            samples[section].iter().fold(0.0, |max, s| s.abs().max(max))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tone_adapts_to_the_device_but_files_do_not() {
        assert_eq!(Source::TestTone.samples_at(8_000).unwrap().len(), 16_000);
        let file = Source::File {
            name: "a.wav".into(),
            samples: Arc::new(vec![0.5]),
            sample_rate: 44_100,
        };
        assert_eq!(*file.samples_at(44_100).unwrap(), [0.5]);
        assert_eq!(
            file.samples_at(48_000),
            Err(AudioError::SampleRateMismatch {
                file: 44_100,
                device: 48_000
            })
        );
    }

    #[test]
    fn peaks_cover_every_sample() {
        assert_eq!(peaks(&[0.1, -0.9, 0.3, 0.2, -0.4], 2), [0.9, 0.4]);
        assert_eq!(peaks(&[-0.5, 0.25], 8), [0.5, 0.25]);
        assert!(peaks(&[], 8).is_empty());
    }
}
