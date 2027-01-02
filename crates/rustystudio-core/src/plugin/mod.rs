//! Plugin hosting: CLAP through clack-host and VST3 through the bindings of the `vst3` crate.
//!
//! Both formats divide a plugin between two threads, and so does this module. The
//! [`PluginSlot`] stays on the control thread, which creates, activates and destroys the
//! plugin. Its [`PluginProcessor`] is lent to the audio callback and has to come back
//! before the plugin can be shut down.
//!
//! # Parameters
//!
//! Plugins get new values together with the frames of the block from which on they apply, see [`params`]. CLAP
//! plugins get an event for each of them, and VST3 plugins a point in the queue of the parameter.
//!
//! # Effects and instruments
//!
//! Both are plugins, and nearly everything is the same for them. What a plugin is depends on what it
//! says about itself, see [`is_instrument`]. An instrument needs no input: it gets the notes that
//! [`PluginProcessor::note_on`] and the like collect, with the frames that they belong to. If it has
//! an input, that is silent.
//!
//! Only `rustystudio-io` may use slots and processors. The UI works with descriptors and
//! parameter information, and changes parameters by sending commands.

mod cache;
mod clap;
mod discovery;
#[cfg_attr(not(windows), path = "editor_window_unsupported.rs")]
mod editor_window;
mod notes;
pub(crate) mod params;
mod scanner;
mod slot;
mod suspension;
#[cfg(feature = "test-plugin")]
pub mod test_delay;
#[cfg(feature = "test-plugin")]
pub mod test_plugin;
mod vst3;

use std::fmt;
use std::path::PathBuf;

use serde_derive::{Deserialize, Serialize};

pub use cache::{CachedPlugins, load_plugin_cache, save_plugin_cache};
pub use discovery::{ScanReport, find_plugin_files, plugin_folders, scan_file};
pub use editor_window::arrange_editors;
pub(crate) use params::event_interval;
pub use params::{MAX_PARAM_EVENTS, PARAM_INTERVAL};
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
    /// So many frames of nothing, for instruments.
    Silence(usize),
}

impl<'a> PluginInput<'a> {
    fn frames(self) -> usize {
        match self {
            Self::Mono(samples) => samples.len(),
            Self::Stereo(samples) => samples.len() / 2,
            Self::Silence(frames) => frames,
        }
    }

    /// Divides it into blocks of up to `max_frames`, together with the frames where they start.
    fn blocks(self, max_frames: usize) -> impl Iterator<Item = (usize, Self)> {
        let (frames, max) = (self.frames(), max_frames.max(1));
        let starts = (0..frames).step_by(max);
        starts.map(move |start| (start, self.part(start, max.min(frames - start))))
    }

    fn part(self, start: usize, frames: usize) -> Self {
        let part = |samples: &'a [f32], channels: usize| {
            let rest = samples.get(start * channels..).unwrap_or_default();
            rest.get(..frames * channels).unwrap_or(rest)
        };
        match self {
            Self::Mono(samples) => Self::Mono(part(samples, 1)),
            Self::Stereo(samples) => Self::Stereo(part(samples, 2)),
            Self::Silence(_) => Self::Silence(frames),
        }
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
            Self::Silence(_) => to.fill(0.0),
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
    /// Whether it plays notes, see [`is_instrument`]. Everything else is an effect. In files from
    /// before version 0.3, there were only effects.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_instrument: bool,
}

/// Whether a plugin is an instrument, as opposed to an effect. `says_so` is whether it is in the
/// category for instruments of its format, `audio_inputs` and `note_inputs` are how many it has.
///
/// Many effects can get notes as well, such as Guitar Rig, so this alone means nothing. But without
/// any sound to work on, it cannot be an effect.
fn is_instrument(says_so: bool, audio_inputs: usize, note_inputs: usize) -> bool {
    says_so || audio_inputs == 0 && note_inputs > 0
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
    /// The plugin does not have exactly one mono or stereo main output, and as an effect also input.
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
    /// An instrument in the place of an effect, or the other way round.
    WrongKind {
        is_instrument: bool,
    },
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LoadFailed(reason) => write!(f, "could not load the plugin: {reason}"),
            Self::NotFound(id) => write!(f, "the file does not contain the plugin {id}"),
            Self::UnsupportedPorts(ports) => write!(
                f,
                "only effects with one mono or stereo input and output are supported, and instruments with \
                 one such output, but this one has {ports}"
            ),
            Self::ActivationFailed(reason) => write!(f, "could not start the plugin: {reason}"),
            Self::UnknownParameter(id) => write!(f, "the plugin has no parameter {id}"),
            Self::ParameterQueueFull => write!(f, "the plugin is not accepting parameter changes"),
            Self::EditorFailed(reason) => write!(f, "could not open the editor: {reason}"),
            Self::ScanFailed(reason) => write!(f, "could not scan the plugin: {reason}"),
            Self::StateFailed => write!(f, "the plugin did not accept its saved settings"),
            Self::WrongKind {
                is_instrument: true,
            } => write!(f, "this plugin is an instrument, not an effect"),
            Self::WrongKind {
                is_instrument: false,
            } => write!(f, "this plugin is an effect, not an instrument"),
        }
    }
}

impl std::error::Error for PluginError {}
