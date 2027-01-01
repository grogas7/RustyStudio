//! Audio input: what tracks listen to, and what is known about the device.
//!
//! The device itself is a matter of `rustystudio-io`. This is only what the UI, the control thread and
//! the mixer have to agree on.
//!
//! # What arming a track means
//!
//! Every [`Track`](crate::arrangement::Track) has an [`InputSource`], and `armed` turns it on:
//!
//! | source  | armed                                                                        |
//! |---------|------------------------------------------------------------------------------|
//! | `None`  | Nothing happens. The track can be armed all the same, before it has a source. |
//! | `Midi`  | It gets what MIDI devices send, for playing and for recording.               |
//! | `Audio` | It can be heard through the track, and is recorded.                          |
//!
//! Hearing it is a setting of its own, `monitor`, which has no button. The user turns it on by arming the
//! track, or by choosing `Audio` for one that is armed, and off by the opposite. Nothing else ever turns
//! it on, because an open microphone next to loudspeakers is not a nice surprise.
//!
//! New tracks have the source `Audio`. One that gets its first [instrument](crate::instrument) listens to
//! MIDI from then on, and to audio again when the instrument is taken away. What the user chooses after
//! that stays, also with another instrument. See
//! [`Arrangement::set_instrument`](crate::arrangement::Arrangement::set_instrument).
//!
//! The source of a track can be undone, but arming and monitoring cannot: undoing something else must not
//! open a microphone.

use serde_derive::{Deserialize, Serialize};

/// What a track gets while it is armed. See the [module](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum InputSource {
    None,
    /// What new tracks have.
    #[default]
    Audio,
    Midi,
}

impl InputSource {
    /// In the order to offer them.
    pub const ALL: [Self; 3] = [Self::None, Self::Audio, Self::Midi];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Audio => "Audio",
            Self::Midi => "MIDI",
        }
    }
}

/// An input device that can be chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDeviceInfo {
    /// Different for every device.
    pub name: String,
    pub channels: u16,
    /// The one that the system has set for the device. Many devices do not support any other.
    pub default_sample_rate: u32,
}

/// The input device in use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputStatus {
    pub name: String,
    /// All of them are mixed to a single one.
    pub channels: u16,
    /// Always the same as that of the output.
    pub sample_rate: u32,
    /// How many frames the device delivers at a time. Zero if it does not say.
    pub buffer_frames: u32,
}

/// By how much recordings of the audio input are moved, so that they fit to what was heard. That much is
/// left out at their beginning.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum LatencyCompensation {
    /// By an estimate, see [`estimated_latency_ms`].
    #[default]
    Auto,
    /// By as many milliseconds as the user has measured.
    Manual(f32),
}

impl LatencyCompensation {
    /// The most that can be entered, in milliseconds.
    pub const MAX_MS: f32 = 1_000.0;

    /// The setting with a value that makes sense. It may come from a file.
    pub fn limited(self) -> Self {
        match self {
            // A comparison with NaN is never true.
            Self::Manual(ms) if ms >= 0.0 => Self::Manual(ms.min(Self::MAX_MS)),
            Self::Manual(_) => Self::Manual(0.0),
            Self::Auto => Self::Auto,
        }
    }

    /// The compensation in samples, given the buffer sizes of both devices.
    pub fn samples(self, input_frames: u32, output_frames: u32, sample_rate: u32) -> usize {
        match self {
            // Without the detour through milliseconds.
            Self::Auto => input_frames.saturating_add(output_frames) as usize,
            Self::Manual(ms) => (f64::from(ms) / 1000.0 * f64::from(sample_rate)).round() as usize,
        }
    }

    /// The compensation in milliseconds, given the `estimate`.
    pub fn milliseconds(self, estimate: f32) -> f32 {
        match self {
            Self::Auto => estimate,
            Self::Manual(ms) => ms,
        }
    }
}

/// How long it takes from the input to the output, in milliseconds: one buffer of each.
///
/// The devices and their drivers add some more, but do not say how much. So the actual latency is
/// always longer than this.
pub fn estimated_latency_ms(input_frames: u32, output_frames: u32, sample_rate: u32) -> f32 {
    if sample_rate == 0 {
        return 0.0;
    }
    let frames = f64::from(input_frames) + f64::from(output_frames);
    (frames / f64::from(sample_rate) * 1000.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_estimate_is_one_buffer_of_each_device() {
        assert_eq!(estimated_latency_ms(480, 480, 48_000), 20.0);
        assert_eq!(estimated_latency_ms(441, 882, 44_100), 30.0);
        assert_eq!(estimated_latency_ms(0, 480, 48_000), 10.0);
        assert_eq!(estimated_latency_ms(480, 480, 0), 0.0);
        // Does not overflow.
        assert!(estimated_latency_ms(u32::MAX, u32::MAX, 1).is_finite());
    }

    #[test]
    fn the_compensation_is_whole_samples() {
        let auto = LatencyCompensation::Auto;
        assert_eq!(auto.samples(480, 480, 48_000), 960);
        assert_eq!(auto.samples(441, 256, 44_100), 697);
        let manual = |ms, rate| LatencyCompensation::Manual(ms).samples(480, 480, rate);
        assert_eq!(manual(100.0, 48_000), 4_800);
        assert_eq!(manual(12.5, 44_100), 551);
        assert_eq!(manual(0.0, 48_000), 0);
        assert_eq!(manual(100.0, 0), 0);
    }

    #[test]
    fn the_user_can_replace_the_estimate() {
        assert_eq!(LatencyCompensation::default().milliseconds(20.0), 20.0);
        assert_eq!(LatencyCompensation::Manual(7.5).milliseconds(20.0), 7.5);
        for (ms, expected) in [
            (7.5, 7.5),
            (-1.0, 0.0),
            (f32::NAN, 0.0),
            (f32::INFINITY, LatencyCompensation::MAX_MS),
        ] {
            let limited = LatencyCompensation::Manual(ms).limited();
            assert_eq!(limited, LatencyCompensation::Manual(expected));
        }
    }
}
