//! Remembers what the last scan has found, so that the program does not have to look into every
//! plugin whenever it starts.
//!
//! The file is only a copy of a [`ScanReport`]. Without it, or if it cannot be used, there is
//! another scan, and nothing is lost.

use std::io;
use std::path::Path;

use serde_derive::{Deserialize, Serialize};

use super::{PluginDescriptor, ScanReport, SkippedPlugin};
use crate::files::{read_ron, write_ron};

/// To be increased when descriptors change, or what a scan finds out. Files with another version
/// are not used.
const CACHE_VERSION: u32 = 2;

/// The part of the file that has to be the same in all versions.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Version {
    cache_version: u32,
}

#[derive(Deserialize)]
struct CacheFile {
    plugins: Vec<PluginDescriptor>,
    skipped: Vec<SkippedPlugin>,
}

/// The same as [`Version`] and [`CacheFile`] together.
#[derive(Serialize)]
struct NewCacheFile<'a> {
    cache_version: u32,
    plugins: &'a [PluginDescriptor],
    skipped: &'a [SkippedPlugin],
}

/// What was found by an earlier scan and is still there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedPlugins {
    pub report: ScanReport,
    /// How many plugins were left out because their files are gone. The file still has them, in
    /// case that they are on a drive that is only missing today.
    pub missing: usize,
}

/// Reads the results of the last scan. `None` if there are none, or if they are those of another
/// version of the program. Loads no plugins, and only checks whether their files exist.
pub fn load_plugin_cache(file: &Path) -> io::Result<Option<CachedPlugins>> {
    let version: Option<Version> = read_ron(file)?;
    if version.is_none_or(|version| version.cache_version != CACHE_VERSION) {
        return Ok(None);
    }
    let Some(CacheFile {
        mut plugins,
        mut skipped,
    }) = read_ron(file)?
    else {
        return Ok(None);
    };
    let known = plugins.len();
    plugins.retain(|plugin| plugin.path.exists());
    skipped.retain(|plugin| plugin.path.exists());
    Ok(Some(CachedPlugins {
        missing: known - plugins.len(),
        report: ScanReport { plugins, skipped },
    }))
}

/// Keeps the results of a scan for the next start.
pub fn save_plugin_cache(file: &Path, report: &ScanReport) -> io::Result<()> {
    write_ron(
        file,
        &NewCacheFile {
            cache_version: CACHE_VERSION,
            plugins: &report.plugins,
            skipped: &report.skipped,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::TestFolder;
    use crate::plugin::{PluginError, PluginFormat};
    use std::fs;

    /// Two plugins in files that exist, and one that was skipped.
    fn report(folder: &TestFolder) -> ScanReport {
        let file = |name: &str| {
            let path = folder.0.join(name);
            fs::write(&path, "").unwrap();
            path
        };
        let plugin = |format, name: &str, path| PluginDescriptor {
            format,
            id: format!("id.of.{name}"),
            name: name.into(),
            vendor: "Sürround \"8\"".into(),
            version: "1.2.3".into(),
            path,
            is_instrument: format == PluginFormat::Vst3,
        };
        ScanReport {
            plugins: vec![
                plugin(PluginFormat::Clap, "First", file("a b.clap")),
                plugin(PluginFormat::Vst3, "Second", file("ö.vst3")),
            ],
            skipped: vec![SkippedPlugin {
                name: "Third".into(),
                path: file("third.vst3"),
                reason: PluginError::UnsupportedPorts("8 in, 8 out".into()),
            }],
        }
    }

    #[test]
    fn results_are_the_same_after_a_restart() {
        let folder = TestFolder::new("cache");
        // The folder of the file is created as well.
        let cache = folder.0.join("config").join("plugins.ron");
        assert_eq!(load_plugin_cache(&cache).unwrap(), None);
        let report = report(&folder);
        save_plugin_cache(&cache, &report).unwrap();
        let expected = CachedPlugins { report, missing: 0 };
        assert_eq!(load_plugin_cache(&cache).unwrap(), Some(expected));
    }

    #[test]
    fn plugins_whose_files_are_gone_are_left_out() {
        let folder = TestFolder::new("cache-stale");
        let cache = folder.0.join("plugins.ron");
        let mut report = report(&folder);
        save_plugin_cache(&cache, &report).unwrap();
        fs::remove_file(&report.plugins[0].path).unwrap();
        fs::remove_file(&report.skipped[0].path).unwrap();
        report.plugins.remove(0);
        report.skipped.clear();
        let found = load_plugin_cache(&cache).unwrap().unwrap();
        assert_eq!((found.report, found.missing), (report, 1));
        // They come back with their files.
        fs::write(folder.0.join("a b.clap"), "").unwrap();
        assert_eq!(load_plugin_cache(&cache).unwrap().unwrap().missing, 0);
    }

    #[test]
    fn files_of_other_versions_are_not_used() {
        let folder = TestFolder::new("cache-version");
        let cache = folder.0.join("plugins.ron");
        save_plugin_cache(&cache, &report(&folder)).unwrap();
        let text = fs::read_to_string(&cache).unwrap();
        let this = format!("cache_version: {CACHE_VERSION}");
        assert!(text.contains(&this));
        for other in [
            "cache_version: 0",
            "cache_version: 999, new: Some((a: [1]))",
            "b: 1",
        ] {
            fs::write(&cache, text.replace(&this, other)).unwrap();
            assert_eq!(load_plugin_cache(&cache).unwrap(), None, "{other}");
        }
    }

    #[test]
    fn damaged_files_are_an_error() {
        let folder = TestFolder::new("cache-damaged");
        let cache = folder.0.join("plugins.ron");
        save_plugin_cache(&cache, &report(&folder)).unwrap();
        let text = fs::read_to_string(&cache).unwrap();
        // The middle depends on the path of the folder, and could be inside of a letter such as ü.
        let middle = text.floor_char_boundary(text.len() / 2);
        for damaged in ["", "(cache_version: 2)", "nonsense", &text[..middle]] {
            fs::write(&cache, damaged).unwrap();
            assert!(load_plugin_cache(&cache).is_err(), "{damaged}");
        }
    }
}
