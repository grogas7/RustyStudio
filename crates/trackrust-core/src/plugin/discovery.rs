//! Finds installed CLAP plugins.
//!
//! Scanning loads every plugin into this process, so a plugin that crashes takes the
//! program with it. It therefore only happens when the user asks for it. M3b moves it to
//! a separate process.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use clack_host::entry::PluginEntry;

use super::slot::{check_ports, load_entry};
use super::{PluginDescriptor, SkippedPlugin};

/// Limits the search in case of links that form a loop.
const MAX_DEPTH: usize = 8;

/// What a scan found.
#[derive(Debug, Default)]
pub struct ScanReport {
    pub plugins: Vec<PluginDescriptor>,
    pub skipped: Vec<SkippedPlugin>,
}

/// Loads every plugin in the `CLAP_PATH` environment variable's folders and in the
/// platform's standard ones.
///
/// Call this on the thread that will load plugins, see [`PluginSlot`](super::PluginSlot).
pub fn scan() -> ScanReport {
    let clap_path = std::env::var_os("CLAP_PATH");
    scan_folders(&search_folders(clap_path.as_deref(), standard_folders()))
}

fn scan_folders(folders: &[PathBuf]) -> ScanReport {
    let mut report = ScanReport::default();
    let mut ids = HashSet::new();
    for path in find_clap_files(folders) {
        match load_entry(&path) {
            Ok(entry) => {
                for descriptor in descriptors(&entry, &path) {
                    // The same plugin in a later folder is a duplicate.
                    if !ids.insert(descriptor.id.clone()) {
                        continue;
                    }
                    match check_ports(&entry, &descriptor) {
                        Ok(()) => report.plugins.push(descriptor),
                        Err(reason) => report.skipped.push(SkippedPlugin {
                            name: descriptor.name,
                            path: path.clone(),
                            reason,
                        }),
                    }
                }
            }
            Err(reason) => report.skipped.push(SkippedPlugin {
                name: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                path,
                reason,
            }),
        }
    }
    report
}

/// The plugins in a loaded file. Leaves out any without a valid ID, which could not be
/// loaded either.
pub(super) fn descriptors(entry: &PluginEntry, path: &Path) -> Vec<PluginDescriptor> {
    let Some(factory) = entry.get_plugin_factory() else {
        return Vec::new();
    };
    factory
        .plugin_descriptors()
        .filter_map(|descriptor| {
            let text = |value: Option<&std::ffi::CStr>| {
                value
                    .map(|v| v.to_string_lossy().into_owned())
                    .unwrap_or_default()
            };
            let id = descriptor.id()?.to_str().ok()?.to_owned();
            let name = text(descriptor.name());
            Some(PluginDescriptor {
                name: if name.is_empty() { id.clone() } else { name },
                id,
                vendor: text(descriptor.vendor()),
                version: text(descriptor.version()),
                path: path.to_owned(),
            })
        })
        .collect()
}

/// `CLAP_PATH` first, then the standard folders, without duplicates.
fn search_folders(clap_path: Option<&OsStr>, standard: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    let extra = clap_path.map(std::env::split_paths).into_iter().flatten();
    for folder in extra.chain(standard) {
        if !folder.as_os_str().is_empty() && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// The folders that the CLAP specification names for this platform.
fn standard_folders() -> Vec<PathBuf> {
    let in_folder = |variable: &str, rest: &str| {
        std::env::var_os(variable).map(|base| PathBuf::from(base).join(rest))
    };
    if cfg!(windows) {
        [
            in_folder("CommonProgramFiles", "CLAP"),
            in_folder("LOCALAPPDATA", "Programs/Common/CLAP"),
        ]
        .into_iter()
        .flatten()
        .collect()
    } else if cfg!(target_os = "macos") {
        in_folder("HOME", "Library/Audio/Plug-Ins/CLAP")
            .into_iter()
            .chain(["/Library/Audio/Plug-Ins/CLAP".into()])
            .collect()
    } else {
        in_folder("HOME", ".clap")
            .into_iter()
            .chain(["/usr/lib/clap".into()])
            .collect()
    }
}

/// All `.clap` files in `folders` and their subfolders. Folders that do not exist or
/// cannot be read are ignored.
fn find_clap_files(folders: &[PathBuf]) -> Vec<PathBuf> {
    fn search(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            let is_clap = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("clap"));
            // On macOS, plugins are bundles: folders named `.clap`.
            if is_clap && (path.is_file() || cfg!(target_os = "macos")) {
                if !found.contains(&path) {
                    found.push(path);
                }
            } else if depth < MAX_DEPTH && path.is_dir() {
                search(&path, depth + 1, found);
            }
        }
    }

    let mut found = Vec::new();
    for folder in folders {
        search(folder, 0, &mut found);
    }
    found
}

#[cfg(all(test, feature = "test-plugin"))]
mod tests {
    use super::*;
    use crate::plugin::{PluginError, test_plugin};
    use std::fs;

    /// A folder in the temp directory that is removed when dropped.
    struct TempFolder(PathBuf);

    impl TempFolder {
        fn new(name: &str) -> Self {
            let name = format!("trackrust-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "not a plugin").unwrap();
            path
        }
    }

    impl Drop for TempFolder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn clap_path_comes_before_the_standard_folders() {
        let clap_path = std::env::join_paths(["first", "", "standard"]).unwrap();
        let standard: Vec<PathBuf> = vec!["standard".into(), "last".into()];
        assert_eq!(
            search_folders(Some(&clap_path), standard.clone()),
            ["first", "standard", "last"].map(PathBuf::from)
        );
        assert_eq!(search_folders(None, standard.clone()), standard);
    }

    #[test]
    fn there_are_standard_folders() {
        let folders = standard_folders();
        assert!(!folders.is_empty());
        assert!(folders.iter().all(|folder| folder.is_absolute()));
    }

    #[test]
    fn finds_clap_files_in_subfolders() {
        let folder = TempFolder::new("find");
        let nested = folder.file("vendor/b.CLAP");
        let top = folder.file("a.clap");
        folder.file("c.vst3");
        let folders = [folder.0.clone(), folder.0.clone(), "missing".into()];
        assert_eq!(find_clap_files(&folders), [top, nested]);
    }

    #[test]
    fn reports_files_that_are_not_plugins() {
        let folder = TempFolder::new("dummy");
        let path = folder.file("dummy.clap");
        let report = scan_folders(std::slice::from_ref(&folder.0));
        assert!(report.plugins.is_empty());
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(report.skipped[0].name, "dummy.clap");
        assert_eq!(report.skipped[0].path, path);
        assert!(matches!(
            report.skipped[0].reason,
            PluginError::LoadFailed(_)
        ));
    }

    #[test]
    fn reads_descriptors() {
        let path = Path::new("/plugins/test.clap");
        assert_eq!(
            descriptors(&test_plugin::entry::<2>(), path),
            [PluginDescriptor {
                id: "trackrust.test.gain2".into(),
                name: "Test Gain".into(),
                vendor: "TrackRust".into(),
                version: "1.2.3".into(),
                path: path.into(),
            }]
        );
    }
}
