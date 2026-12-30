//! Plugin hosting: CLAP through clack-host and VST3 through the bindings of the `vst3` crate.
//!
//! Both formats divide a plugin between two threads, and so does this module. The
//! [`PluginSlot`] stays on the control thread, which creates, activates and destroys the
//! plugin. Its [`PluginProcessor`] is lent to the audio callback and has to come back
//! before the plugin can be shut down.
//!
//! Only `trackrust-io` may use slots and processors. The UI works with descriptors and
//! parameter information, and changes parameters by sending commands.

mod cache;
mod clap;
mod discovery;
#[cfg_attr(not(windows), path = "editor_window_unsupported.rs")]
mod editor_window;
pub(crate) mod params;
mod scanner;
mod slot;
mod suspension;
#[cfg(feature = "test-plugin")]
pub mod test_plugin;
mod vst3;

use std::fmt;
use std::path::PathBuf;

use serde_derive::{Deserialize, Serialize};

pub use cache::{CachedPlugins, load_plugin_cache, save_plugin_cache};
pub use discovery::{ScanReport, find_plugin_files, plugin_folders, scan_file};
pub use scanner::{PluginScan, SCAN_ARGUMENT, run_scanner};
pub use slot::{PluginProcessor, PluginSlot, shut_down};
#[cfg(feature = "test-plugin")]
pub use vst3::test_plugin as vst3_test_plugin;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PluginFormat {
    Clap,
    Vst3,
}

/// The sound that goes into a plugin.
#[derive(Debug, Clone, Copy)]
enum PluginInput<'a> {
    /// Every channel of the plugin gets the same.
    Mono(&'a [f32]),
    /// Interleaved. A plugin with a single channel gets the average of both sides.
    Stereo(&'a [f32]),
}

impl<'a> PluginInput<'a> {
    fn frames(self) -> usize {
        match self {
            Self::Mono(samples) => samples.len(),
            Self::Stereo(samples) => samples.len() / 2,
        }
    }

    /// Divides it into blocks of up to `max_frames`.
    fn blocks(self, max_frames: usize) -> impl Iterator<Item = Self> {
        let (samples, size) = match self {
            Self::Mono(samples) => (samples, max_frames),
            Self::Stereo(samples) => (samples, max_frames * 2),
        };
        samples.chunks(size.max(1)).map(move |block| match self {
            Self::Mono(_) => Self::Mono(block),
            Self::Stereo(_) => Self::Stereo(block),
        })
    }

    /// Writes what the plugin gets on one of its `channels`.
    fn write_channel(self, channel: usize, channels: usize, to: &mut [f32]) {
        match self {
            Self::Mono(samples) => {
                for (to, from) in to.iter_mut().zip(samples) {
                    *to = *from;
                }
            }
            Self::Stereo(samples) => {
                for (to, [left, right]) in to.iter_mut().zip(samples.as_chunks::<2>().0) {
                    *to = match (channels, channel) {
                        (1, _) => (left + right) / 2.0,
                        (_, 0) => *left,
                        _ => *right,
                    };
                }
            }
        }
    }
}

impl PluginFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Clap => "CLAP",
            Self::Vst3 => "VST3",
        }
    }

    /// The extension of its files, without the dot.
    fn extension(self) -> &'static str {
        match self {
            Self::Clap => "clap",
            Self::Vst3 => "vst3",
        }
    }
}

/// A plugin that can be loaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDescriptor {
    pub format: PluginFormat,
    /// Unique within the format and stable. Such as `com.example.reverb` for CLAP, and the
    /// 32 hexadecimal digits of the class ID for VST3.
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    /// The `.clap` file, or the `.vst3` file or folder. One can contain several plugins.
    pub path: PathBuf,
}

/// Something found by a scan that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// Everything that a plugin needs to come back as it was. See
/// [`PluginSlot::save_state`] and [`PluginSlot::restore_state`].
#[derive(Debug, Clone, PartialEq)]
pub struct PluginState {
    pub data: PluginStateData,
    /// The values that the user has set for parameters that followed automation at the time,
    /// because `data` has the automated ones. With the IDs of the parameters.
    pub manual: Vec<(u32, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PluginStateData {
    /// What the plugin itself has saved. Only the plugin knows what it means.
    Native(Vec<u8>),
    /// The IDs and values of all parameters that the user can change, for plugins that cannot
    /// save their state. Whatever else there is to the plugin is lost.
    Params(Vec<(u32, f64)>),
}

/// The plugin's own window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorState {
    /// The plugin has none.
    Unavailable,
    Closed,
    Open,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PluginError {
    /// The file is not a plugin or failed to load.
    LoadFailed(String),
    /// The file does not contain this plugin.
    NotFound(String),
    /// The plugin does not have exactly one mono or stereo main input and output.
    UnsupportedPorts(String),
    /// The plugin refused to start with the given sample rate and block size.
    ActivationFailed(String),
    UnknownParameter(u32),
    /// Parameter changes arrive faster than the audio thread handles them.
    ParameterQueueFull,
    /// The plugin's editor window could not be opened.
    EditorFailed(String),
    /// The plugin crashed or hung while it was being scanned.
    ScanFailed(String),
    /// The plugin did not accept a state that was saved before.
    StateFailed,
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
            Self::EditorFailed(reason) => write!(f, "could not open the editor: {reason}"),
            Self::ScanFailed(reason) => write!(f, "could not scan the plugin: {reason}"),
            Self::StateFailed => write!(f, "the plugin did not accept its saved settings"),
        }
    }
}

impl std::error::Error for PluginError {}
