//! Audio graph, DSP, plugin hosting and session model.
//!
//! Also defines the [messages](message) that the UI, the control thread and the audio
//! callback exchange. The UI depends on this crate only, so it cannot reach the
//! playback engine.

pub mod arrangement;
pub mod automation;
pub mod edit;
pub mod error;
pub mod files;
pub mod input;
pub mod instrument;
pub mod master;
pub mod message;
pub mod midi;
pub mod mixer;
pub mod plugin;
pub mod project;
pub mod recovery;
pub mod undo;
pub mod updater;
