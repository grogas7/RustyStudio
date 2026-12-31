//! Stands in for the editor window on platforms that do not have one yet.

use std::convert::Infallible;
use std::ffi::c_void;

use super::PluginError;

pub(super) struct EditorWindow(Infallible);

/// There are none.
pub fn arrange_editors(_: bool) {}

impl EditorWindow {
    pub fn new(_: &str) -> Result<Self, PluginError> {
        Err(PluginError::EditorFailed(
            "editor windows are only supported on Windows so far".into(),
        ))
    }

    pub fn handle(&self) -> *mut c_void {
        match self.0 {}
    }

    pub fn scale(&self) -> f64 {
        match self.0 {}
    }

    pub fn show(&self) {
        match self.0 {}
    }

    pub fn focus(&self) {
        match self.0 {}
    }

    pub fn set_resizable(&self, _: bool) {
        match self.0 {}
    }

    pub fn set_client_size(&self, _: u32, _: u32) {
        match self.0 {}
    }

    pub fn close_requested(&self) -> bool {
        match self.0 {}
    }

    pub fn take_resize(&self) -> Option<(u32, u32)> {
        match self.0 {}
    }
}
