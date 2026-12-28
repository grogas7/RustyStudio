//! CLAP plugin hosting.
//!
//! CLAP divides a plugin between two threads, and so does this module. The
//! [`PluginSlot`] stays on the control thread, which creates, activates and destroys the
//! plugin. Its [`PluginProcessor`] is lent to the audio callback and has to come back
//! before the plugin can be shut down.
//!
//! Only `trackrust-io` may use slots and processors. The UI works with descriptors and
//! parameter information, and changes parameters by sending commands.

mod discovery;
mod slot;
#[cfg(feature = "test-plugin")]
pub mod test_plugin;

use std::fmt;
use std::path::PathBuf;

pub use discovery::{ScanReport, scan};
pub use slot::{PluginProcessor, PluginSlot};

/// A plugin that can be loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDescriptor {
    /// Unique and stable, such as `com.example.reverb`.
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    /// The `.clap` file. One file can contain several plugins.
    pub path: PathBuf,
}

/// Something found by a scan that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedPlugin {
    /// The plugin's name, or its file's name if it could not be loaded.
    pub name: String,
    pub path: PathBuf,
    pub reason: PluginError,
}

/// A parameter that the user can change.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamInfo {
    pub id: u32,
    pub name: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub current: f64,
    /// Whether only whole numbers are valid.
    pub stepped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginError {
    /// The file is not a CLAP plugin or failed to load.
    LoadFailed(String),
    /// The file does not contain this plugin.
    NotFound(String),
    /// The plugin does not have exactly one mono or stereo input and output.
    UnsupportedPorts(String),
    /// The plugin refused to start with the given sample rate and block size.
    ActivationFailed(String),
    UnknownParameter(u32),
    /// Parameter changes arrive faster than the audio thread handles them.
    ParameterQueueFull,
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LoadFailed(reason) => write!(f, "could not load the plugin: {reason}"),
            Self::NotFound(id) => write!(f, "the file does not contain the plugin {id}"),
            Self::UnsupportedPorts(ports) => write!(
                f,
                "only plugins with one mono or stereo input and output are supported, this one has {ports}"
            ),
            Self::ActivationFailed(reason) => write!(f, "could not start the plugin: {reason}"),
            Self::UnknownParameter(id) => write!(f, "the plugin has no parameter {id}"),
            Self::ParameterQueueFull => write!(f, "the plugin is not accepting parameter changes"),
        }
    }
}

impl std::error::Error for PluginError {}
