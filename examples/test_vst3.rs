//! The test plugin of `rustystudio-core` as a real VST3 file, for `tests/plugin_scan.rs`.
//!
//! Depending on the name of the file that the scanner was started with, it misbehaves.

use std::ffi::c_void;
use std::time::Duration;

use rustystudio_core::plugin::vst3_test_plugin;

#[unsafe(no_mangle)]
extern "system" fn GetPluginFactory() -> *mut c_void {
    let file = std::env::args().next_back().unwrap_or_default();
    if file.ends_with("crash.vst3") {
        // SAFETY: None, it is meant to crash: this address is never valid.
        unsafe { std::ptr::without_provenance_mut::<u8>(1).write_volatile(0) };
    }
    if file.ends_with("exit.vst3") {
        std::process::exit(0);
    }
    if file.ends_with("hang.vst3") {
        std::thread::sleep(Duration::from_secs(600));
    }
    println!("a plugin that prints something");
    vst3_test_plugin::factory().into_raw().cast()
}
