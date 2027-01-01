//! Keeps copies of projects with unsaved changes, in case the program ends without saving them.
//!
//! The copies are in a folder of the program, never next to the user's own files. A list in the
//! same folder, `recovery.ron`, tells which project each of them belongs to:
//!
//! ```text
//! (
//!     entries: [
//!         (project_path: Some("C:\\Music\\song.trackrust"), autosave_file: "song.1.trackrust", saved_at: 1767000000),
//!         (project_path: None, autosave_file: "untitled.1.trackrust", saved_at: 1767000100),
//!     ],
//! )
//! ```
//!
//! There is one entry for each project that was open, and one for all that have never been
//! saved. As long as everything goes well, an entry does not last: it is removed when the project
//! is saved, and when the user decides to close it without that. So whatever [`Recovery::scan`]
//! finds when the program starts is there because the program has not ended properly.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_derive::{Deserialize, Serialize};

use crate::files::{
    is_same_path, read_ron, seconds_since_1970, to_ron, unix_time, write_atomically,
};
use crate::project::{PROJECT_EXTENSION, Project, ProjectError};

const LIST_NAME: &str = "recovery.ron";
/// What a list is renamed to that cannot be read.
const DAMAGED_NAME: &str = "recovery.damaged.ron";

/// The folder with the copies.
#[derive(Debug, Clone)]
pub struct Recovery {
    folder: PathBuf,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct List {
    entries: Vec<RecoveryEntry>,
}

/// A copy of a project with changes that have not been saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryEntry {
    /// `None` if the project has never been saved.
    pub project_path: Option<PathBuf>,
    /// The name of the copy, which is in the same folder as the list.
    pub autosave_file: PathBuf,
    /// In seconds since 1970.
    pub saved_at: u64,
}

/// Something that [`Recovery::scan`] has found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recoverable {
    pub entry: RecoveryEntry,
    /// Why the copy cannot be opened, if that is so.
    pub problem: Option<String>,
}

impl Recovery {
    /// The folder is created with the first copy.
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Where a copy is.
    pub fn file(&self, entry: &RecoveryEntry) -> PathBuf {
        self.folder.join(&entry.autosave_file)
    }

    /// Saves a copy, in place of the previous one of the same project. `project_path` is where
    /// the user has saved it.
    pub fn autosave(
        &self,
        project: &Project,
        project_path: Option<&Path>,
    ) -> Result<(), ProjectError> {
        let failed =
            |error: io::Error| ProjectError::Io(format!("{}: {error}", self.folder.display()));
        fs::create_dir_all(&self.folder).map_err(failed)?;
        let mut list = self.list().unwrap_or_default();
        let old = list.take(project_path);
        let autosave_file = old
            .map(|entry| entry.autosave_file)
            .unwrap_or_else(|| self.unused_name(project_path));
        // First the copy, then the list. Whatever happens in between, the list is not wrong.
        project.save(&self.folder.join(&autosave_file))?;
        list.entries.push(RecoveryEntry {
            project_path: project_path.map(Path::to_owned),
            autosave_file,
            saved_at: unix_time(),
        });
        self.write(&list).map_err(failed)
    }

    /// Forgets the copy of a project, because it is not needed any more.
    pub fn remove(&self, project_path: Option<&Path>) -> io::Result<()> {
        // A list that cannot be read does not mention it either.
        let mut list = self.list().unwrap_or_default();
        let Some(entry) = list.take(project_path) else {
            return Ok(());
        };
        self.write(&list)?;
        match fs::remove_file(self.file(&entry)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Finds the copies that are newer than their projects, or whose projects are gone, with the
    /// latest first. To be called when the program starts.
    ///
    /// Forgets the others: such a project has been saved since, by whatever means. Fails if the
    /// list is damaged. It is put aside then, so this only happens once.
    pub fn scan(&self) -> Result<Vec<Recoverable>, ProjectError> {
        let mut list = match self.list() {
            Ok(list) => list,
            Err(error) => {
                let list = self.folder.join(LIST_NAME);
                let _ = fs::rename(&list, self.folder.join(DAMAGED_NAME));
                return Err(ProjectError::Io(format!(
                    "The list of autosaved projects is damaged ({error}). The projects may still \
                     be in {}",
                    self.folder.display()
                )));
            }
        };
        let outdated: Vec<_> = list.entries.iter().filter(|e| is_outdated(e)).collect();
        for path in outdated {
            // If this fails, it is outdated again next time.
            let _ = self.remove(path.project_path.as_deref());
        }
        list.entries.retain(|entry| !is_outdated(entry));
        list.entries.sort_by_key(|entry| entry.saved_at);
        let found = list.entries.into_iter().rev().map(|entry| {
            let copy = Project::load(&self.file(&entry));
            Recoverable {
                problem: copy.err().map(|error| error.to_string()),
                entry,
            }
        });
        Ok(found.collect())
    }

    fn list(&self) -> io::Result<List> {
        Ok(read_ron(&self.folder.join(LIST_NAME))?.unwrap_or_default())
    }

    fn write(&self, list: &List) -> io::Result<()> {
        let text = to_ron(list).map_err(io::Error::other)?;
        write_atomically(&self.folder.join(LIST_NAME), text.as_bytes())
    }

    /// A name for a copy that tells people what it is.
    fn unused_name(&self, project_path: Option<&Path>) -> PathBuf {
        let stem = project_path.and_then(Path::file_stem);
        let stem = stem.map_or("untitled".into(), |stem| stem.to_string_lossy());
        (1_u32..)
            .map(|number| PathBuf::from(format!("{stem}.{number}.{PROJECT_EXTENSION}")))
            .find(|name| !self.folder.join(name).exists())
            .unwrap_or_default()
    }
}

impl List {
    /// Removes the entry of a project, and returns it.
    fn take(&mut self, project_path: Option<&Path>) -> Option<RecoveryEntry> {
        let is_wanted = |entry: &RecoveryEntry| match (&entry.project_path, project_path) {
            (Some(a), Some(b)) => is_same_path(a, b),
            (None, None) => true,
            _ => false,
        };
        let index = self.entries.iter().position(is_wanted)?;
        Some(self.entries.remove(index))
    }
}

impl RecoveryEntry {
    /// The name of the project, for display.
    pub fn name(&self) -> String {
        project_name(self.project_path.as_deref())
    }
}

/// How to call a project that is saved at a path, or that has not been saved yet.
pub fn project_name(path: Option<&Path>) -> String {
    let stem = path.and_then(Path::file_stem);
    stem.map_or("Untitled".into(), |stem| stem.to_string_lossy().into())
}

/// Whether the project has been saved after the copy.
fn is_outdated(entry: &RecoveryEntry) -> bool {
    let Some(path) = &entry.project_path else {
        return false;
    };
    let saved = fs::metadata(path).and_then(|file| file.modified());
    // Within the same second, the copy is newer: saving the project would have removed it.
    saved.is_ok_and(|saved| seconds_since_1970(saved) > entry.saved_at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrangement::Arrangement;
    use crate::files::tests::TestFolder;
    use std::time::{Duration, SystemTime};

    fn project(bpm: f64) -> Project {
        Project::new(Arrangement {
            bpm,
            ..Arrangement::default()
        })
    }

    fn names(found: &[Recoverable]) -> Vec<String> {
        found.iter().map(|found| found.entry.name()).collect()
    }

    /// Pretends that a project was saved some seconds after now, or before.
    fn set_age(path: &Path, seconds_from_now: i64) {
        let offset = Duration::from_secs(seconds_from_now.unsigned_abs());
        let now = SystemTime::now();
        let time = if seconds_from_now < 0 {
            now - offset
        } else {
            now + offset
        };
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(time).unwrap();
    }

    #[test]
    fn nothing_is_found_after_everything_went_well() {
        let folder = TestFolder::new("recovery-empty");
        let recovery = Recovery::new(folder.0.join("recovery"));
        assert_eq!(recovery.scan().unwrap(), []);
        recovery.remove(None).unwrap();
        // Nothing is created without a reason.
        assert!(folder.files().is_empty());
    }

    #[test]
    fn unsaved_projects_are_found_and_can_be_forgotten() {
        let folder = TestFolder::new("recovery");
        let recovery = Recovery::new(folder.0.join("recovery"));
        let song = folder.0.join("song.trackrust");
        project(100.0).save(&song).unwrap();
        set_age(&song, -60);
        recovery.autosave(&project(101.0), None).unwrap();
        recovery.autosave(&project(102.0), Some(&song)).unwrap();
        // Replaces the first one.
        recovery.autosave(&project(103.0), None).unwrap();

        let found = recovery.scan().unwrap();
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|found| found.problem.is_none()));
        for (name, path, bpm) in [("Untitled", None, 103.0), ("song", Some(&song), 102.0)] {
            let mut entries = found.iter().map(|found| &found.entry);
            let entry = entries.find(|entry| entry.name() == name).unwrap();
            assert_eq!(entry.project_path.as_ref(), path);
            assert!(unix_time() - entry.saved_at < 60);
            let copy = Project::load(&recovery.file(entry)).unwrap();
            assert_eq!(copy.arrangement.bpm, bpm);
        }
        // The project itself is not touched.
        assert_eq!(Project::load(&song).unwrap().arrangement.bpm, 100.0);

        recovery.remove(Some(&song)).unwrap();
        assert_eq!(names(&recovery.scan().unwrap()), ["Untitled"]);
        recovery.remove(None).unwrap();
        assert_eq!(recovery.scan().unwrap(), []);
        let left = fs::read_dir(recovery.folder()).unwrap();
        assert_eq!(left.count(), 1, "only the list");
    }

    #[test]
    fn only_copies_that_are_newer_than_the_project_count() {
        let folder = TestFolder::new("recovery-age");
        let recovery = Recovery::new(folder.0.join("recovery"));
        let song = folder.0.join("song.trackrust");
        recovery.autosave(&project(102.0), Some(&song)).unwrap();
        // The project is missing.
        assert_eq!(names(&recovery.scan().unwrap()), ["song"]);
        project(100.0).save(&song).unwrap();
        set_age(&song, -5);
        assert_eq!(names(&recovery.scan().unwrap()), ["song"]);
        set_age(&song, 5);
        assert_eq!(recovery.scan().unwrap(), []);
        // It is gone for good.
        set_age(&song, -5);
        assert_eq!(recovery.scan().unwrap(), []);
    }

    #[test]
    fn projects_with_the_same_name_do_not_get_mixed_up() {
        let folder = TestFolder::new("recovery-names");
        let recovery = Recovery::new(folder.0.join("recovery"));
        let (a, b) = (folder.0.join("a/song.x"), folder.0.join("b/song.x"));
        recovery.autosave(&project(101.0), Some(&a)).unwrap();
        recovery.autosave(&project(102.0), Some(&b)).unwrap();
        recovery.autosave(&project(103.0), Some(&a)).unwrap();
        let mut found: Vec<_> = recovery.scan().unwrap();
        found.sort_by_key(|found| found.entry.project_path.clone());
        let bpm = |found: &Recoverable| {
            let copy = Project::load(&recovery.file(&found.entry)).unwrap();
            copy.arrangement.bpm
        };
        assert_eq!(found.iter().map(bpm).collect::<Vec<_>>(), [103.0, 102.0]);
    }

    #[test]
    fn damaged_copies_and_lists_are_reported() {
        let folder = TestFolder::new("recovery-damaged");
        let recovery = Recovery::new(folder.0.clone());
        recovery.autosave(&project(101.0), None).unwrap();
        let entry = recovery.scan().unwrap().remove(0).entry;
        let text = fs::read_to_string(recovery.file(&entry)).unwrap();
        fs::write(recovery.file(&entry), &text[..text.len() / 2]).unwrap();
        let found = recovery.scan().unwrap();
        assert!(found[0].problem.as_ref().unwrap().contains("damaged"));
        fs::remove_file(recovery.file(&entry)).unwrap();
        assert!(recovery.scan().unwrap()[0].problem.is_some());
        // It can still be forgotten.
        recovery.remove(None).unwrap();
        assert_eq!(recovery.scan().unwrap(), []);

        fs::write(folder.0.join(LIST_NAME), "nonsense").unwrap();
        let error = recovery.scan().unwrap_err().to_string();
        assert!(error.contains("damaged"), "{error}");
        assert_eq!(recovery.scan().unwrap(), []);
        assert_eq!(folder.files(), [DAMAGED_NAME]);
        recovery.autosave(&project(101.0), None).unwrap();
        assert_eq!(recovery.scan().unwrap().len(), 1);
    }
}
