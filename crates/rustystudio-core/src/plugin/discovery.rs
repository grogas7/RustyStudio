//! Finds installed plugins.
//!
//! Looking into a plugin file means loading it, so a plugin that crashes takes the process
//! with it. That is why RustyStudio itself only calls [`find_plugin_files`], which loads
//! nothing, and leaves [`scan_file`] to a separate process, see
//! [`PluginScan`](super::PluginScan).

use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use clack_host::entry::PluginEntry;
use serde_derive::{Deserialize, Serialize};

use super::clap::{inspect, load_entry};
use super::{PluginDescriptor, PluginError, PluginFormat, SkippedPlugin, vst3};

/// Limits the search in case of links that form a loop.
const MAX_DEPTH: usize = 8;

/// What a scan found.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanReport {
    pub plugins: Vec<PluginDescriptor>,
    pub skipped: Vec<SkippedPlugin>,
}

impl ScanReport {
    /// A report about a file that nothing could be found out about.
    pub(super) fn failed(path: &Path, reason: PluginError) -> Self {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Self {
            plugins: Vec::new(),
            skipped: vec![SkippedPlugin {
                name: name.into_owned(),
                path: path.to_owned(),
                reason,
            }],
        }
    }

    /// Adds what was found in another file. Leaves out plugins that are known already: the
    /// same plugin in a later folder is a duplicate.
    pub(super) fn add(&mut self, other: Self) {
        let known: HashSet<_> = self
            .plugins
            .iter()
            .map(|plugin| (plugin.format, plugin.id.clone()))
            .collect();
        let is_new =
            |plugin: &PluginDescriptor| !known.contains(&(plugin.format, plugin.id.clone()));
        self.plugins
            .extend(other.plugins.into_iter().filter(is_new));
        self.skipped.extend(other.skipped);
    }
}

/// The CLAP and VST3 files in the platform's standard folders. The folders in the
/// `CLAP_PATH` and `VST3_PATH` environment variables come first.
pub fn find_plugin_files() -> Vec<PathBuf> {
    [PluginFormat::Clap, PluginFormat::Vst3]
        .into_iter()
        .flat_map(|format| find_files(&folders_of(format), format))
        .collect()
}

/// The folders that are searched for plugins, whether they exist or not.
pub fn plugin_folders() -> Vec<PathBuf> {
    [PluginFormat::Clap, PluginFormat::Vst3]
        .into_iter()
        .flat_map(folders_of)
        .collect()
}

fn folders_of(format: PluginFormat) -> Vec<PathBuf> {
    // The first one is part of the CLAP specification. VST3 has nothing like it.
    let extra = std::env::var_os(match format {
        PluginFormat::Clap => "CLAP_PATH",
        PluginFormat::Vst3 => "VST3_PATH",
    });
    search_folders(extra.as_deref(), standard_folders(format))
}

/// Loads a plugin file and looks at every plugin in it. A plugin that crashes takes this
/// process with it.
pub fn scan_file(path: &Path) -> ScanReport {
    let found = match format_of(path) {
        Some(PluginFormat::Clap) => load_entry(path).map(|entry| {
            descriptors(&entry, path)
                .into_iter()
                .map(|descriptor| inspect(&entry, descriptor))
                .collect()
        }),
        Some(PluginFormat::Vst3) => vst3::inspect(path),
        None => Err(PluginError::LoadFailed(
            "the file is not named like a plugin".into(),
        )),
    };
    let found = match found {
        Ok(found) => found,
        Err(reason) => return ScanReport::failed(path, reason),
    };
    let mut report = ScanReport::default();
    for (descriptor, supported) in found {
        match supported {
            Ok(()) => report.plugins.push(descriptor),
            Err(reason) => report.skipped.push(SkippedPlugin {
                name: descriptor.name,
                path: path.to_owned(),
                reason,
            }),
        }
    }
    report
}

fn format_of(path: &Path) -> Option<PluginFormat> {
    let extension = path.extension()?;
    [PluginFormat::Clap, PluginFormat::Vst3]
        .into_iter()
        .find(|format| extension.eq_ignore_ascii_case(format.extension()))
}

/// The plugins in a loaded CLAP file. Leaves out any without a valid ID, which could not be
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
            let mut features = descriptor.features();
            Some(PluginDescriptor {
                format: PluginFormat::Clap,
                name: if name.is_empty() { id.clone() } else { name },
                id,
                vendor: text(descriptor.vendor()),
                version: text(descriptor.version()),
                path: path.to_owned(),
                is_instrument: features.any(|feature| feature == c"instrument"),
            })
        })
        .collect()
}

/// The extra folders first, then the standard ones, without duplicates.
fn search_folders(extra: Option<&OsStr>, standard: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    let extra = extra.map(std::env::split_paths).into_iter().flatten();
    for folder in extra.chain(standard) {
        if !folder.as_os_str().is_empty() && !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    folders
}

/// The folders that the format's specification names for this platform.
fn standard_folders(format: PluginFormat) -> Vec<PathBuf> {
    let name = format.label();
    let in_folder = |variable: &str, rest: &str| {
        std::env::var_os(variable).map(|base| PathBuf::from(base).join(rest))
    };
    if cfg!(windows) {
        [
            in_folder("CommonProgramFiles", name),
            in_folder("LOCALAPPDATA", &format!("Programs/Common/{name}")),
        ]
        .into_iter()
        .flatten()
        .collect()
    } else if cfg!(target_os = "macos") {
        in_folder("HOME", &format!("Library/Audio/Plug-Ins/{name}"))
            .into_iter()
            .chain([format!("/Library/Audio/Plug-Ins/{name}").into()])
            .collect()
    } else {
        let name = format.extension();
        in_folder("HOME", &format!(".{name}"))
            .into_iter()
            .chain([format!("/usr/lib/{name}").into()])
            .collect()
    }
}

/// All plugins of a format in `folders` and their subfolders. Folders that do not exist or
/// cannot be read are ignored.
fn find_files(folders: &[PathBuf], format: PluginFormat) -> Vec<PathBuf> {
    fn search(folder: &Path, format: PluginFormat, depth: usize, found: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        // Folders with a plugin's name are plugins themselves: all of them on macOS, and
        // most VST3 plugins elsewhere.
        let bundles = format == PluginFormat::Vst3 || cfg!(target_os = "macos");
        for path in paths {
            if format_of(&path) == Some(format) && (path.is_file() || bundles) {
                if !found.contains(&path) {
                    found.push(path);
                }
            } else if depth < MAX_DEPTH && path.is_dir() {
                search(&path, format, depth + 1, found);
            }
        }
    }

    let mut found = Vec::new();
    for folder in folders {
        search(folder, format, 0, &mut found);
    }
    found
}

#[cfg(all(test, feature = "test-plugin"))]
mod tests {
    use super::*;
    use crate::plugin::test_plugin;
    use std::fs;

    /// A folder in the temp directory that is removed when dropped.
    struct TempFolder(PathBuf);

    impl TempFolder {
        fn new(name: &str) -> Self {
            let name = format!("rustystudio-{}-{name}", std::process::id());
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
        for format in [PluginFormat::Clap, PluginFormat::Vst3] {
            let folders = standard_folders(format);
            assert!(!folders.is_empty());
            assert!(folders.iter().all(|folder| folder.is_absolute()));
        }
    }

    #[test]
    fn finds_plugins_in_subfolders() {
        let folder = TempFolder::new("find");
        let nested = folder.file("vendor/b.CLAP");
        let top = folder.file("a.clap");
        let single = folder.file("c.vst3");
        // The file inside belongs to the bundle.
        let binary = folder.file("d.vst3/Contents/x86_64-win/d.vst3");
        let bundle = binary.ancestors().nth(3).unwrap().to_owned();
        let folders = [folder.0.clone(), folder.0.clone(), "missing".into()];
        assert_eq!(find_files(&folders, PluginFormat::Clap), [top, nested]);
        assert_eq!(find_files(&folders, PluginFormat::Vst3), [single, bundle]);
    }

    #[test]
    fn reports_files_that_are_not_plugins() {
        let folder = TempFolder::new("dummy");
        for name in ["dummy.clap", "dummy.vst3", "dummy.txt"] {
            let path = folder.file(name);
            let report = scan_file(&path);
            assert!(report.plugins.is_empty());
            let [skipped] = report.skipped.as_slice() else {
                panic!("{report:?}");
            };
            assert_eq!((skipped.name.as_str(), &skipped.path), (name, &path));
            assert!(matches!(skipped.reason, PluginError::LoadFailed(_)));
        }
    }

    #[test]
    fn leaves_out_duplicates() {
        let report = |format, path: &str| ScanReport {
            plugins: vec![PluginDescriptor {
                format,
                path: path.into(),
                ..test_plugin::descriptor::<2>()
            }],
            skipped: Vec::new(),
        };
        let mut all = report(PluginFormat::Clap, "first");
        all.add(report(PluginFormat::Clap, "second"));
        all.add(report(PluginFormat::Vst3, "third"));
        let paths: Vec<_> = all.plugins.iter().map(|plugin| &plugin.path).collect();
        assert_eq!(paths, [Path::new("first"), Path::new("third")]);
    }

    #[test]
    fn reads_descriptors() {
        let path = Path::new("/plugins/test.clap");
        assert_eq!(
            descriptors(&test_plugin::entry::<2>(), path),
            [PluginDescriptor {
                format: PluginFormat::Clap,
                id: "rustystudio.test.gain2".into(),
                name: "Test Gain".into(),
                vendor: "RustyStudio".into(),
                version: "1.2.3".into(),
                path: path.into(),
                is_instrument: false,
            }]
        );
        let instrument = descriptors(&test_plugin::instrument_entry(), path).remove(0);
        assert_eq!(instrument.name, "Test Instrument");
        assert!(instrument.is_instrument);
    }
}
