//! Runs the real scanner process on real plugin files, including ones that crash and hang.
//!
//! What matters most is that this test process, which stands for RustyStudio, gets to the end.
#![cfg(windows)]

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use rustystudio_core::plugin::{
    PluginError, PluginFormat, PluginScan, ScanReport, vst3_test_plugin,
};

const SCANNER: &str = env!("CARGO_BIN_EXE_rustystudio");

/// Enough for a slow computer that runs other tests at the same time.
const PATIENT: Duration = Duration::from_secs(60);

/// A folder in the temp directory that is removed when dropped.
struct TempFolder(PathBuf);

impl TempFolder {
    fn new(name: &str) -> Self {
        let name = format!("rustystudio-{}-scan-{name}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    /// Adds a copy of the test plugin from `examples/`, which `cargo test` builds.
    fn plugin(&self, name: &str) -> PathBuf {
        let library = Path::new(SCANNER)
            .with_file_name("examples")
            .join("test_vst3.dll");
        assert!(library.exists(), "run `cargo build --example test_vst3`");
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::copy(library, &path).unwrap();
        path
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scan(files: &[&Path], timeout: Duration) -> ScanReport {
    let files = files.iter().map(|file| file.to_path_buf()).collect();
    let mut scan = PluginScan::with_program(SCANNER.into(), files, timeout);
    while !scan.is_finished() {
        // Never waits for the process, since the control thread has other things to do.
        let start = Instant::now();
        let done = scan.poll();
        assert!(done || start.elapsed() < Duration::from_millis(500));
        thread::sleep(Duration::from_millis(5));
    }
    scan.into_report()
}

fn scan_error(report: &ScanReport, index: usize) -> &str {
    match &report.skipped[index].reason {
        PluginError::ScanFailed(reason) => reason,
        other => panic!("{other:?}"),
    }
}

#[test]
fn finds_plugins_in_files_and_bundles() {
    let folder = TempFolder::new("good");
    let file = folder.plugin("single.vst3");
    let binary = folder.plugin("bündle.vst3/Contents/x86_64-win/bündle.vst3");
    let bundle = binary.ancestors().nth(3).unwrap();

    let report = scan(&[&file], PATIENT);
    let [plugin, instrument] = report.plugins.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(plugin.name, "Test Gain");
    assert_eq!(plugin.vendor, "RustyStudio");
    assert_eq!(plugin.format, PluginFormat::Vst3);
    assert_eq!(plugin.id, vst3_test_plugin::descriptor().id);
    assert_eq!(plugin.path, file);
    assert_eq!(instrument.name, "Test Instrument");
    assert!(instrument.is_instrument && !plugin.is_instrument);
    // The file also contains one with six channels.
    assert_eq!(report.skipped[0].name, "Test Surround");
    assert!(matches!(
        report.skipped[0].reason,
        PluginError::UnsupportedPorts(_)
    ));

    let report = scan(&[bundle], PATIENT);
    assert_eq!(report.plugins[0].path, bundle);
}

#[test]
fn survives_a_plugin_that_crashes() {
    let folder = TempFolder::new("crash");
    let crash = folder.plugin("crash.vst3");
    let exit = folder.plugin("exit.vst3");
    let good = folder.plugin("good.vst3");
    let report = scan(&[&crash, &exit, &good], PATIENT);
    assert_eq!(report.skipped[0].name, "crash.vst3");
    assert_eq!(report.skipped[0].path, crash);
    assert!(scan_error(&report, 0).contains("crashed"));
    assert!(scan_error(&report, 1).contains("without a result"));
    // The scan carries on with the next file.
    assert_eq!(report.plugins.len(), 2);
}

#[test]
fn gives_up_on_a_plugin_that_hangs() {
    let folder = TempFolder::new("hang");
    let hang = folder.plugin("hang.vst3");
    let start = Instant::now();
    let report = scan(&[&hang], Duration::from_secs(2));
    assert!(start.elapsed() < Duration::from_secs(20));
    assert!(scan_error(&report, 0).contains("did not respond"));
    // The process is gone, or Windows would not let go of the file.
    fs::remove_file(&hang).unwrap();
}

#[test]
fn reports_files_that_are_not_plugins() {
    let folder = TempFolder::new("bad");
    let text = folder.0.join("text.vst3");
    fs::write(&text, "not a plugin").unwrap();
    let clap = folder.0.join("text.clap");
    fs::write(&clap, "not a plugin").unwrap();
    let missing = folder.0.join("missing.vst3");
    // A library, but of another kind.
    let library = folder.0.join("library.vst3");
    fs::copy(r"C:\Windows\System32\version.dll", &library).unwrap();
    let empty = folder.0.join("empty.vst3");
    fs::create_dir(&empty).unwrap();

    let files = [&*text, &*clap, &*missing, &*library, &*empty];
    let report = scan(&files, PATIENT);
    assert!(report.plugins.is_empty());
    assert_eq!(report.skipped.len(), files.len());
    for skipped in &report.skipped {
        assert!(
            matches!(skipped.reason, PluginError::LoadFailed(_)),
            "{skipped:?}"
        );
    }
}
