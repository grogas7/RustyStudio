//! Scans plugin files in separate processes.
//!
//! For every file, [`PluginScan`] starts this same program with [`SCAN_ARGUMENT`], which
//! makes it call [`run_scanner`]: look at one file, print what it contains and exit. If the
//! plugin crashes, so does only that process. If it hangs, the process is ended.
//!
//! **This protects RustyStudio during scanning only.** A plugin that has been loaded for use
//! runs inside RustyStudio, on its audio and control threads. If it crashes then, RustyStudio
//! goes down with it. Running loaded plugins in processes of their own is not planned.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::{PluginError, ScanReport, find_plugin_files, scan_file, shut_down};

/// Followed by the path of the plugin file.
pub const SCAN_ARGUMENT: &str = "--scan-plugin";

/// Marks the line with the result, because plugins may print to the same output.
const RESULT_MARKER: &str = "rustystudio-scan-result:";

/// Large plugins can take several seconds to load, and more if the disk is busy.
const TIMEOUT: Duration = Duration::from_secs(30);

/// How long to wait for the rest of the output of a scanner that has exited.
const OUTPUT_TIMEOUT: Duration = Duration::from_secs(1);

/// The scanner process: looks at one plugin file and prints a [`ScanReport`] as RON.
pub fn run_scanner(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    // SAFETY: Only sets flags. A crash is expected here, and should not open a dialog.
    unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX, SetErrorMode,
        };
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    }

    let report = scan_file(path);
    shut_down();
    let line = format_result(&report).map_err(io::Error::other)?;
    let mut output = io::stdout().lock();
    // The plugin may have left an unfinished line.
    write!(output, "\n{line}\n")?;
    output.flush()
}

fn format_result(report: &ScanReport) -> Result<String, ron::Error> {
    ron::to_string(report).map(|report| format!("{RESULT_MARKER}{report}"))
}

fn parse_output(output: &str) -> Option<ScanReport> {
    let result = output
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix(RESULT_MARKER))?;
    ron::from_str(result).ok()
}

/// A scan of all installed plugins, one process at a time.
///
/// Nothing here waits: the control thread calls [`poll`](Self::poll) regularly and carries on
/// with its other work.
pub struct PluginScan {
    program: PathBuf,
    timeout: Duration,
    waiting: VecDeque<PathBuf>,
    running: Option<Scanner>,
    total: usize,
    report: ScanReport,
}

impl PluginScan {
    /// Starts to scan every installed plugin.
    pub fn start() -> Result<Self, PluginError> {
        let program =
            std::env::current_exe().map_err(|e| PluginError::ScanFailed(e.to_string()))?;
        Ok(Self::with_program(program, find_plugin_files(), TIMEOUT))
    }

    /// Scans `files` with a program that handles [`SCAN_ARGUMENT`].
    pub fn with_program(program: PathBuf, files: Vec<PathBuf>, timeout: Duration) -> Self {
        let mut scan = Self {
            program,
            timeout,
            total: files.len(),
            waiting: files.into(),
            running: None,
            report: ScanReport::default(),
        };
        scan.start_next();
        scan
    }

    /// Collects the result of the current file, if it is done, and starts the next one.
    /// Returns whether there was a result.
    pub fn poll(&mut self) -> bool {
        let Some(running) = &mut self.running else {
            return false;
        };
        let Some(result) = running.poll(self.timeout) else {
            return false;
        };
        let report = result.unwrap_or_else(|reason| ScanReport::failed(&running.path, reason));
        self.report.add(report);
        self.running = None;
        self.start_next();
        true
    }

    fn start_next(&mut self) {
        while self.running.is_none()
            && let Some(path) = self.waiting.pop_front()
        {
            match Scanner::start(&self.program, &path) {
                Ok(scanner) => self.running = Some(scanner),
                Err(error) => {
                    let reason = PluginError::ScanFailed(error.to_string());
                    self.report.add(ScanReport::failed(&path, reason));
                }
            }
        }
    }

    /// The number of files that are done, and of all files.
    pub fn progress(&self) -> (usize, usize) {
        let open = self.waiting.len() + usize::from(self.running.is_some());
        (self.total - open, self.total)
    }

    pub fn is_finished(&self) -> bool {
        self.running.is_none()
    }

    /// Everything found so far.
    pub fn into_report(self) -> ScanReport {
        self.report
    }
}

/// A process that is scanning a file. Ended when dropped.
struct Scanner {
    path: PathBuf,
    process: Child,
    output: mpsc::Receiver<Vec<u8>>,
    started: Instant,
}

impl Scanner {
    fn start(program: &Path, path: &Path) -> io::Result<Self> {
        let mut command = Command::new(program);
        command
            .arg(SCAN_ARGUMENT)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut process = command.spawn()?;

        // Reads all the time, because the process would have to wait once the pipe is full.
        let (sender, output) = mpsc::channel();
        if let Some(mut pipe) = process.stdout.take() {
            thread::Builder::new()
                .name("plugin-scan-output".into())
                .spawn(move || {
                    let mut bytes = Vec::new();
                    let _ = pipe.read_to_end(&mut bytes);
                    // Fails if the scan was given up in the meantime.
                    let _ = sender.send(bytes);
                })?;
        }
        Ok(Self {
            path: path.to_owned(),
            process,
            output,
            started: Instant::now(),
        })
    }

    /// The result, or `None` if the process is still busy.
    fn poll(&mut self, timeout: Duration) -> Option<Result<ScanReport, PluginError>> {
        let status = match self.process.try_wait() {
            Ok(Some(status)) => status,
            Ok(None) if self.started.elapsed() < timeout => return None,
            Ok(None) => {
                let seconds = timeout.as_secs_f32();
                return Some(Err(PluginError::ScanFailed(format!(
                    "it did not respond within {seconds} seconds"
                ))));
            }
            Err(error) => return Some(Err(PluginError::ScanFailed(error.to_string()))),
        };
        Some(self.read_result(status))
    }

    fn read_result(&self, status: ExitStatus) -> Result<ScanReport, PluginError> {
        // Even if there is a result: a plugin that crashes afterwards is not safe to load.
        if !status.success() {
            return Err(PluginError::ScanFailed(format!("it crashed ({status})")));
        }
        let output = self.output.recv_timeout(OUTPUT_TIMEOUT).unwrap_or_default();
        parse_output(&String::from_utf8_lossy(&output))
            .ok_or_else(|| PluginError::ScanFailed("it ended the scan without a result".into()))
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        // Fails if the process has exited already. The second call collects what is left.
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

#[cfg(all(test, feature = "test-plugin"))]
mod tests {
    use super::*;
    use crate::plugin::{SkippedPlugin, test_plugin, vst3_test_plugin};

    fn report() -> ScanReport {
        ScanReport {
            plugins: vec![
                test_plugin::descriptor::<2>(),
                vst3_test_plugin::descriptor(),
            ],
            skipped: vec![SkippedPlugin {
                name: "Sürround \"8\"\n".into(),
                path: r"C:\Plug-ins\ä b.vst3".into(),
                reason: PluginError::UnsupportedPorts("8 in, 8 out".into()),
            }],
        }
    }

    #[test]
    fn results_round_trip() {
        let line = format_result(&report()).unwrap();
        assert_eq!(line.lines().count(), 1);
        assert_eq!(parse_output(&line), Some(report()));
    }

    #[test]
    fn finds_the_result_between_other_output() {
        let line = format_result(&report()).unwrap();
        let output = format!("Loading presets...\r\n50%\n{line}\r\nbye\n");
        assert_eq!(parse_output(&output), Some(report()));
    }

    #[test]
    fn rejects_other_output() {
        let line = format_result(&report()).unwrap();
        for output in ["", "hello\n", RESULT_MARKER, &line[..line.len() / 2]] {
            assert_eq!(parse_output(output), None);
        }
    }

    #[test]
    fn reports_every_file_if_the_scanner_is_missing() {
        let files = vec!["a.clap".into(), "b.vst3".into()];
        let scan = PluginScan::with_program("no-such-program".into(), files, TIMEOUT);
        assert!(scan.is_finished());
        assert_eq!(scan.progress(), (2, 2));
        let report = scan.into_report();
        assert!(report.plugins.is_empty());
        assert_eq!(report.skipped.len(), 2);
        assert!(matches!(
            report.skipped[1].reason,
            PluginError::ScanFailed(_)
        ));
    }
}
