//! Writes files so that they are never left half finished, and knows where the program keeps its
//! own.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use directories::BaseDirs;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// The folder with this name is the program's own.
const APP_NAME: &str = "RustyStudio";

/// The folders that the program keeps its own files in. They may not exist yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppFolders {
    pub config: PathBuf,
    pub data: PathBuf,
}

impl AppFolders {
    /// Those of the user who runs the program, in the places that the system intends for this.
    /// `None` if the user has none.
    pub fn of_user() -> Option<Self> {
        let base = BaseDirs::new()?;
        Some(Self {
            config: base.config_dir().join(APP_NAME),
            data: base.data_dir().join(APP_NAME),
        })
    }

    /// See [`recovery`](crate::recovery).
    pub fn recovery(&self) -> PathBuf {
        self.data.join("recovery")
    }

    /// Where audio is recorded to while the project has never been saved.
    pub fn recordings(&self) -> PathBuf {
        self.data.join("recordings")
    }

    /// Where the installers of updates are downloaded to, see [`updater`](crate::updater).
    pub fn updates(&self) -> PathBuf {
        self.data.join("updates")
    }

    pub fn settings_file(&self) -> PathBuf {
        self.config.join("settings.ron")
    }

    /// See [`load_plugin_cache`](crate::plugin::load_plugin_cache).
    pub fn plugin_cache(&self) -> PathBuf {
        self.config.join("plugins.ron")
    }
}

/// Writes a file in one step, whatever happens: it either has all of the new contents
/// afterwards, or is the same as before.
///
/// The contents first go to another file in the same folder. Once that is really on the disk,
/// it takes the place of the target. If anything fails, it is deleted.
pub fn write_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    replace_file(path, |file| file.write_all(contents))
}

/// See [`write_atomically`]. `write` puts the new contents into the file that it gets.
fn replace_file(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not the name of a file"))?;
    let mut temporary = OsString::from(".");
    temporary.push(name);
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(temporary);

    let result = File::create(&temporary)
        .and_then(|mut file| {
            write(&mut file)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temporary, path));
    if result.is_err() {
        // The first error is the interesting one.
        let _ = fs::remove_file(&temporary);
    }
    result?;
    sync_folder(path);
    Ok(())
}

/// Outside Windows, a new name in a folder is only certain to survive a crash of the system
/// once the folder is on the disk as well. The file is fine either way.
fn sync_folder(file: &Path) {
    if !cfg!(windows)
        && let Some(folder) = file.parent().and_then(|folder| File::open(folder).ok())
    {
        let _ = folder.sync_all();
    }
}

/// Reads a RON file. `None` if there is no such file.
pub fn read_ron<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let invalid = |error| io::Error::new(io::ErrorKind::InvalidData, error);
    ron::from_str(without_mark(&text))
        .map(Some)
        .map_err(invalid)
}

/// Some editors put an invisible mark at the beginning of a file, which RON does not know.
pub(crate) fn without_mark(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Writes a RON file [in one step](write_atomically), and creates its folder if necessary.
pub fn write_ron<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let text = to_ron(value).map_err(io::Error::other)?;
    write_atomically(path, text.as_bytes())
}

/// Text that people can read, and even edit.
pub(crate) fn to_ron<T: Serialize>(value: &T) -> Result<String, ron::Error> {
    let layout = ron::ser::PrettyConfig::new()
        .new_line("\n")
        // Notes, points and the like take one line each instead of one for every number.
        .depth_limit(5);
    let mut text = ron::ser::to_string_pretty(value, layout)?;
    text.push('\n');
    Ok(text)
}

/// The current time in seconds since 1970.
pub fn unix_time() -> u64 {
    seconds_since_1970(SystemTime::now())
}

pub(crate) fn seconds_since_1970(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

/// Whether two paths mean the same file, as far as one can tell without looking.
pub fn is_same_path(a: &Path, b: &Path) -> bool {
    let mut parts = (a.components(), b.components());
    loop {
        match (parts.0.next(), parts.1.next()) {
            (Some(a), Some(b)) if is_same_part(a, b) => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// The rest of a path after a folder that it is in, on any level. `None` if it is not in there.
pub(crate) fn path_inside<'a>(path: &'a Path, folder: &Path) -> Option<&'a Path> {
    let mut rest = path.components();
    for part in folder.components() {
        if !is_same_part(rest.next()?, part) {
            return None;
        }
    }
    let rest = rest.as_path();
    (!rest.as_os_str().is_empty()).then_some(rest)
}

/// Windows does not tell apart upper and lower case.
fn is_same_part(a: Component, b: Component) -> bool {
    if cfg!(windows) {
        a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
    } else {
        a == b
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A new empty folder that is deleted in the end.
    pub struct TestFolder(pub PathBuf);

    impl TestFolder {
        pub fn new(name: &str) -> Self {
            let name = format!("rustystudio-core-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        /// The names of everything in the folder.
        pub fn files(&self) -> Vec<String> {
            let entries = fs::read_dir(&self.0).unwrap();
            let mut names: Vec<String> = entries
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for TestFolder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn files_are_replaced_as_a_whole() {
        let folder = TestFolder::new("replace");
        let path = folder.0.join("a.txt");
        write_atomically(&path, b"a long first version").unwrap();
        write_atomically(&path, b"short").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"short");
        assert_eq!(folder.files(), ["a.txt"]);
    }

    /// Such as when the disk is full.
    #[test]
    fn a_write_that_stops_halfway_changes_nothing() {
        let folder = TestFolder::new("halfway");
        let path = folder.0.join("a.txt");
        fs::write(&path, "the old contents").unwrap();
        let result = replace_file(&path, |file| {
            file.write_all(b"the new")?;
            // Neither is there anything wrong with the old file in the meantime.
            assert_eq!(fs::read(&path)?, b"the old contents");
            Err(io::Error::other("the disk is full"))
        });
        assert_eq!(result.unwrap_err().to_string(), "the disk is full");
        assert_eq!(fs::read(&path).unwrap(), b"the old contents");
        assert_eq!(folder.files(), ["a.txt"]);
    }

    #[test]
    fn a_failed_write_changes_nothing() {
        let folder = TestFolder::new("failed-write");
        // A folder in the place of the file cannot be replaced.
        let blocked = folder.0.join("blocked");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("inside"), "still here").unwrap();
        assert!(write_atomically(&blocked, b"new").is_err());
        assert_eq!(folder.files(), ["blocked"]);
        assert_eq!(fs::read(blocked.join("inside")).unwrap(), b"still here");

        assert!(write_atomically(&folder.0.join("missing/a.txt"), b"new").is_err());
        assert!(write_atomically(Path::new(".."), b"new").is_err());
        assert_eq!(folder.files(), ["blocked"]);
    }

    /// Another program that has the file open can prevent that it is replaced.
    #[cfg(windows)]
    #[test]
    fn a_locked_file_stays_as_it_is() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = TestFolder::new("locked");
        let path = folder.0.join("a.txt");
        fs::write(&path, "old").unwrap();
        // Shares nothing.
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(&path);
        assert!(write_atomically(&path, b"new").is_err());
        drop(lock);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(folder.files(), ["a.txt"]);
    }

    #[test]
    fn values_survive_in_a_file() {
        let folder = TestFolder::new("ron");
        // Also creates the folder.
        let path = folder.0.join("new/values.ron");
        assert_eq!(read_ron::<Vec<u32>>(&path).unwrap(), None);
        write_ron(&path, &vec![1_u32, 2]).unwrap();
        assert_eq!(read_ron(&path).unwrap(), Some(vec![1_u32, 2]));
        fs::write(&path, "\u{feff}[3]").unwrap();
        assert_eq!(read_ron(&path).unwrap(), Some(vec![3_u32]));
        fs::write(&path, "[1, ").unwrap();
        assert!(read_ron::<Vec<u32>>(&path).is_err());
    }

    #[test]
    fn paths_are_compared_by_their_parts() {
        let project = Path::new("/music/song");
        let inside = Path::new("/music/song/audio/a.wav");
        assert_eq!(path_inside(inside, project), Some(Path::new("audio/a.wav")));
        for outside in ["/music/song", "/music/song 2/a.wav", "/other/a.wav", "/"] {
            assert_eq!(path_inside(Path::new(outside), project), None, "{outside}");
        }
        assert!(is_same_path(inside, Path::new("/music/song/audio//a.wav")));
        assert!(!is_same_path(inside, project) && !is_same_path(project, inside));
        let shouted = Path::new("/MUSIC/Song/audio/a.wav");
        assert_eq!(is_same_path(inside, shouted), cfg!(windows));
    }

    #[test]
    fn the_folders_are_named_after_the_program() {
        let folders = AppFolders::of_user().unwrap();
        for path in [folders.settings_file(), folders.recovery()] {
            assert!(path.is_absolute());
            assert_eq!(path.parent().unwrap().file_name().unwrap(), "RustyStudio");
        }
    }
}
