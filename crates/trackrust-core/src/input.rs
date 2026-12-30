//! Audio input: what tracks listen to, and what is known about the device.
//!
//! The device itself is a matter of `trackrust-io`. This is only what the UI, the control thread and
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
//! | `Audio` | It can be heard through the track, if `monitor` is on as well.               |
//!
//! A track that gets an [instrument](crate::instrument) while it has no source listens to MIDI from
//! then on, and stops doing so when the instrument is taken away. A source that the user has
//! chosen stays. See [`Arrangement::set_instrument`](crate::arrangement::Arrangement::set_instrument).
//!
//! None of these settings can be undone, like the gain and pan of a track.

use serde_derive::{Deserialize, Serialize};

/// What a track gets while it is armed. See the [module](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum InputSource {
    #[default]
    None,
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
