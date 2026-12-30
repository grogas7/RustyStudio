//! Audio input: what is known about the device.
//!
//! The device itself is a matter of `trackrust-io`. This is only what the UI and the control thread have to
//! agree on.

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
