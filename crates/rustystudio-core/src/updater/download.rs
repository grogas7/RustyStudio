//! Downloads the installer of a release, and makes sure that it is the right one.
//!
//! It goes to `<folder>/<version>/<name of the installer>`, but only once it is complete and verified. Until
//! then it is a temporary file next to that, which is deleted whatever happens. The checksum is calculated
//! on the way, so the installer is never in memory as a whole.
//!
//! If the release has a file with checksums, the installer has to be in there with the right one. Without
//! such a file there is nothing to compare with, and [`Downloaded::verified`] is false.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use semver::Version;
use sha2::{Digest, Sha256};

use super::install::HELPER;
use super::{AssetInfo, ReleaseInfo, UpdateError, Updater, is_installer, read_error, read_text};
use super::{parse_version, successful};

/// How long the server may send nothing at all.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

const PREFIX: &str = ".download-";

/// Another copy of the program may still be writing a file that is younger than this.
const ABANDONED_AFTER: Duration = Duration::from_secs(60 * 60);

/// How much of a file is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Progress {
    pub received: u64,
    /// `None` if the server does not say so.
    pub total: Option<u64>,
}

/// An installer that is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downloaded {
    pub path: PathBuf,
    pub version: String,
    /// The checksum that the file has, in hexadecimal.
    pub sha256: String,
    /// Whether the release says that it has to be this one.
    pub verified: bool,
}

impl Updater {
    /// Downloads the installer of a release into its own folder in `folder`. One that is there already and has
    /// the right checksum is used again. `cancelled` can be set by another thread at any time.
    pub fn download_update(
        &self,
        release: &ReleaseInfo,
        folder: &Path,
        progress: &mut dyn FnMut(Progress),
        cancelled: &AtomicBool,
    ) -> Result<Downloaded, UpdateError> {
        let msi = release.msi_asset.as_ref();
        // The name and the version become a path.
        let msi = msi.filter(|msi| is_installer(&msi.name));
        let msi = msi.ok_or(UpdateError::NoInstaller)?;
        let version = parse_version(&release.version)?.to_string();
        let expected = match &release.sums_asset {
            Some(sums) => Some(self.checksum(sums, &msi.name)?),
            None => None,
        };

        let folder = folder.join(&version);
        fs::create_dir_all(&folder).map_err(file_error)?;
        let path = folder.join(&msi.name);
        let done = |sha256| Downloaded {
            path: path.clone(),
            version,
            sha256,
            verified: expected.is_some(),
        };
        if let Some(expected) = &expected
            && File::open(&path)
                .and_then(hash)
                .is_ok_and(|hash| hash == *expected)
        {
            return Ok(done(expected.clone()));
        }

        // Deleted when it goes out of scope, unless it gets its final name.
        let mut file = tempfile::Builder::new()
            .prefix(PREFIX)
            .tempfile_in(&folder)
            .map_err(file_error)?;
        let sha256 = self.fetch(msi, file.as_file_mut(), progress, cancelled)?;
        if expected
            .as_ref()
            .is_some_and(|expected| sha256 != *expected)
        {
            return Err(UpdateError::WrongChecksum);
        }
        file.as_file().sync_all().map_err(file_error)?;
        file.persist(&path)
            .map_err(|error| file_error(error.error))?;
        Ok(done(sha256))
    }

    /// The checksum of a file according to the release.
    fn checksum(&self, sums: &AssetInfo, name: &str) -> Result<String, UpdateError> {
        let deadline = Instant::now() + self.check_timeout;
        let client = self.client(self.check_timeout)?;
        let response = client.get(&sums.browser_download_url).send()?;
        let text = read_text(response, deadline)?;
        find_checksum(&text, name).ok_or_else(|| {
            UpdateError::InvalidResponse(format!("{} has no checksum for {name}", sums.name))
        })
    }

    /// Writes a file of the release to the disk, and returns its checksum.
    fn fetch(
        &self,
        asset: &AssetInfo,
        file: &mut File,
        progress: &mut dyn FnMut(Progress),
        cancelled: &AtomicBool,
    ) -> Result<String, UpdateError> {
        let client = self.client(STALL_TIMEOUT)?;
        let response = client.get(&asset.browser_download_url).send()?;
        let mut body = successful(response)?;
        let total = body.content_length().or(asset.size);
        let mut hasher = Sha256::new();
        let mut received = 0;
        let mut part = vec![0; 64 << 10];
        progress(Progress { received, total });
        loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err(UpdateError::Cancelled);
            }
            let count = body.read(&mut part).map_err(read_error)?;
            if count == 0 {
                break;
            }
            let part = &part[..count];
            hasher.update(part);
            file.write_all(part).map_err(file_error)?;
            received += count as u64;
            if asset.size.is_some_and(|size| received > size) {
                break;
            }
            progress(Progress { received, total });
        }
        match asset.size {
            Some(size) if size != received => Err(UpdateError::InvalidResponse(format!(
                "{} does not have the right size",
                asset.name
            ))),
            _ => Ok(hex::encode(hasher.finalize())),
        }
    }
}

fn file_error(error: io::Error) -> UpdateError {
    UpdateError::File(error.to_string())
}

/// The checksum of the rest of a file, in hexadecimal.
pub(super) fn hash(mut file: File) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut part = vec![0; 64 << 10];
    loop {
        match file.read(&mut part)? {
            0 => return Ok(hex::encode(hasher.finalize())),
            count => hasher.update(&part[..count]),
        }
    }
}

/// Finds a file in the output of `sha256sum`, which has a line such as `0d21…b790  name` for each. In front of
/// the name, there is a star instead of the second space if it was read as a binary file.
fn find_checksum(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (sum, file) = line.trim().split_once([' ', '\t'])?;
        let file = file.trim_start();
        let is_it = file.strip_prefix('*').unwrap_or(file) == name;
        let is_sum = hex::decode(sum).is_ok_and(|bytes| bytes.len() == 32);
        (is_it && is_sum).then(|| sum.to_ascii_lowercase())
    })
}

/// Deletes what earlier updates have left in their folder: every version but the latest one, downloads that
/// were interrupted, and copies of the program that have helped to install. Ignores what cannot be deleted
/// right now, such as a helper that is still running. The next start tries it again.
pub fn clean_old_updates(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    // Anything else in there is not from here.
    let mut versions: Vec<(Version, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let version = Version::parse(entry.file_name().to_str()?).ok()?;
            Some((version, entry.path()))
        })
        .collect();
    versions.sort();
    let latest = versions.pop();
    for (_, old) in versions {
        let _ = fs::remove_dir_all(old);
    }
    let files = latest.and_then(|(_, latest)| fs::read_dir(latest).ok());
    for file in files.into_iter().flatten().flatten() {
        let name = file.file_name();
        let is_abandoned = || {
            let modified = file.metadata().and_then(|data| data.modified());
            let age = modified.map(|time| SystemTime::now().duration_since(time));
            matches!(age, Ok(Ok(age)) if age > ABANDONED_AFTER)
        };
        let is_download = name.to_string_lossy().starts_with(PREFIX);
        if name == HELPER || (is_download && is_abandoned()) {
            let _ = fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::super::tests::{API, MSI, Reply, Server, Stop, redirect_to_tag, release_json};
    use super::super::{CHECKSUMS, UpdateAvailable};
    use super::*;

    /// Stands in for an installer. Takes several parts to read.
    fn contents() -> Vec<u8> {
        (0..300_000_u32).map(|n| (n % 251) as u8).collect()
    }

    fn sum(contents: &[u8]) -> String {
        hex::encode(Sha256::digest(contents))
    }

    /// A release with an installer and, if there is a text for it, a file with checksums.
    fn server(msi: Reply, sums: Option<String>) -> (Server, ReleaseInfo) {
        let server = Server::new(|address| {
            let size = contents().len() as u64;
            let mut assets = vec![(MSI, size)];
            assets.extend(sums.as_ref().map(|sums| (CHECKSUMS, sums.len() as u64)));
            let mut replies = vec![
                Reply::ok(API, release_json(address, "v0.5.0", &assets)),
                msi,
            ];
            replies.extend(sums.map(|sums| Reply::ok("/SHA256SUMS.txt", sums)));
            replies
        });
        let UpdateAvailable { release, .. } = server.updater().check().unwrap().unwrap();
        (server, release)
    }

    const MSI_PATH: &str = "/RustyStudio-0.5.0-windows-x64.msi";

    fn msi() -> Reply {
        Reply::ok(MSI_PATH, contents())
    }

    fn download(
        server: &Server,
        release: &ReleaseInfo,
        folder: &Path,
    ) -> Result<Downloaded, UpdateError> {
        let cancelled = AtomicBool::new(false);
        let updater = server.updater();
        updater.download_update(release, folder, &mut |_| {}, &cancelled)
    }

    /// The names of the files for a version.
    fn files(folder: &Path) -> Vec<String> {
        let files = fs::read_dir(folder.join("0.5.0")).into_iter().flatten();
        let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
        names.collect()
    }

    #[test]
    fn a_verified_installer_gets_its_place() {
        let folder = tempfile::tempdir().unwrap();
        let sums = format!("{}  other.dmg\n{}  {MSI}\n", sum(b""), sum(&contents()));
        let (server, release) = server(msi(), Some(sums));
        let mut steps = Vec::new();
        let update = server
            .updater()
            .download_update(
                &release,
                folder.path(),
                &mut |progress| steps.push(progress),
                &AtomicBool::new(false),
            )
            .unwrap();
        let expected = Downloaded {
            path: folder.path().join("0.5.0").join(MSI),
            version: "0.5.0".into(),
            sha256: sum(&contents()),
            verified: true,
        };
        assert_eq!(update, expected);
        assert_eq!(fs::read(&update.path).unwrap(), contents());
        assert_eq!(files(folder.path()), [MSI]);

        // In several parts, not all at once.
        let size = contents().len() as u64;
        assert!(steps.len() > 4, "{steps:?}");
        assert!(steps.iter().all(|step| step.total == Some(size)));
        assert!(steps.is_sorted_by(|a, b| a.received < b.received));
        assert_eq!(
            (steps[0].received, steps.last().unwrap().received),
            (0, size)
        );

        // It is not downloaded again, unless something has happened to it.
        let count = || {
            let requests = server.requests.lock().unwrap();
            requests.iter().filter(|text| text.contains(MSI)).count()
        };
        assert_eq!(
            download(&server, &release, folder.path()).unwrap(),
            expected
        );
        assert_eq!(count(), 1);
        fs::write(&update.path, "damaged").unwrap();
        assert_eq!(
            download(&server, &release, folder.path()).unwrap(),
            expected
        );
        assert_eq!(count(), 2);
        assert_eq!(fs::read(&update.path).unwrap(), contents());
    }

    /// Only the tag is known, because the API has not answered.
    #[test]
    fn an_installer_with_the_usual_name_is_verified_as_well() {
        let server = |sums: Option<String>| {
            let sums = sums.map(|sums| Reply::ok("/releases/download/v0.5.0/SHA256SUMS.txt", sums));
            let path = "/releases/download/v0.5.0/RustyStudio-0.5.0-windows-x64.msi";
            let mut replies = vec![redirect_to_tag("v0.5.0"), Reply::ok(path, contents())];
            replies.extend(sums);
            let server = Server::new(|_| replies);
            let UpdateAvailable { release, .. } = server.updater().check().unwrap().unwrap();
            (server, release)
        };
        let folder = tempfile::tempdir().unwrap();
        let (right, release) = server(Some(format!("{}  {MSI}\n", sum(&contents()))));
        let update = download(&right, &release, folder.path()).unwrap();
        assert!(update.verified);
        assert_eq!(fs::read(&update.path).unwrap(), contents());

        let wrong = Some(format!("{}  {MSI}\n", sum(b"original")));
        for (sums, error) in [
            (wrong, UpdateError::WrongChecksum),
            // Every release has the list, so nothing is installed without it.
            (None, UpdateError::Http(404)),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let (server, release) = server(sums);
            let result = download(&server, &release, folder.path());
            assert_eq!(result, Err(error));
            assert!(files(folder.path()).is_empty());
        }
    }

    #[test]
    fn an_installer_with_another_checksum_is_deleted() {
        let folder = tempfile::tempdir().unwrap();
        let (server, release) = server(msi(), Some(format!("{}  {MSI}\n", sum(b"original"))));
        let result = download(&server, &release, folder.path());
        assert_eq!(result, Err(UpdateError::WrongChecksum));
        assert!(files(folder.path()).is_empty());
    }

    #[test]
    fn without_a_list_of_checksums_nothing_is_verified() {
        let folder = tempfile::tempdir().unwrap();
        let (server, release) = server(msi(), None);
        let update = download(&server, &release, folder.path()).unwrap();
        assert!(!update.verified);
        // Still known, so that nobody can change it until it is installed.
        assert_eq!(update.sha256, sum(&contents()));
    }

    #[test]
    fn a_list_that_cannot_be_used_is_an_error() {
        // As if somebody had removed the line, or the file.
        for sums in [String::new(), format!("{}  other.msi", sum(&contents()))] {
            let folder = tempfile::tempdir().unwrap();
            let (server, release) = server(msi(), Some(sums));
            let result = download(&server, &release, folder.path());
            assert!(matches!(result, Err(UpdateError::InvalidResponse(_))));
            assert!(files(folder.path()).is_empty());
        }
        let folder = tempfile::tempdir().unwrap();
        let (server, mut release) = server(msi(), Some(sum(b"")));
        let sums = release.sums_asset.as_mut().unwrap();
        sums.browser_download_url += ".gone";
        let result = download(&server, &release, folder.path());
        assert_eq!(result, Err(UpdateError::Http(404)));
    }

    #[test]
    fn checksums_are_found_in_every_notation() {
        let sum = sum(b"x");
        let upper = sum.to_uppercase();
        for text in [
            format!("{sum}  a.msi"),
            format!("{sum} *a.msi\r\n"),
            format!("{}  b.msi\n{upper}\ta.msi\n", "0".repeat(64)),
        ] {
            assert_eq!(find_checksum(&text, "a.msi"), Some(sum.clone()), "{text}");
        }
        for text in [
            format!("{sum}  aa.msi"),
            format!("{sum}  a.msi.sig"),
            format!("{}  a.msi", &sum[2..]),
            format!("{}  a.msi", "x".repeat(64)),
            "a.msi".into(),
        ] {
            assert_eq!(find_checksum(&text, "a.msi"), None, "{text}");
        }
    }

    #[test]
    fn nothing_is_left_of_a_download_that_ends_early() {
        let sums = || Some(format!("{}  {MSI}\n", sum(&contents())));
        // The user cancels it in the middle.
        let folder = tempfile::tempdir().unwrap();
        let (server_, release) = server(msi(), sums());
        let cancelled = AtomicBool::new(false);
        let was_there = Cell::new(false);
        let mut cancel = |progress: Progress| {
            if progress.received > 0 {
                was_there.set(files(folder.path()).len() == 1);
                cancelled.store(true, Ordering::Relaxed);
            }
        };
        let updater = server_.updater();
        let result = updater.download_update(&release, folder.path(), &mut cancel, &cancelled);
        assert_eq!(result, Err(UpdateError::Cancelled));
        assert!(was_there.get() && files(folder.path()).is_empty());

        // The connection is lost, or the file is gone.
        let lost = msi().stop(100_000, Stop::HangUp);
        let gone = Reply::status(MSI_PATH, "404 Not Found", "");
        for reply in [lost, gone] {
            let folder = tempfile::tempdir().unwrap();
            let (server, release) = server(reply, sums());
            assert!(download(&server, &release, folder.path()).is_err());
            assert!(files(folder.path()).is_empty());
        }
        // Without a checksum, at least the size has to be right.
        for contents in [&contents()[1..], &[contents(), vec![0]].concat()] {
            let folder = tempfile::tempdir().unwrap();
            let (server, release) = server(Reply::ok(MSI_PATH, contents), None);
            let result = download(&server, &release, folder.path());
            assert!(matches!(result, Err(UpdateError::InvalidResponse(_))));
            assert!(files(folder.path()).is_empty());
        }
    }

    /// Files do not come from the API, so its limit has nothing to do with this.
    #[test]
    fn too_many_downloads_are_not_blamed_on_the_api() {
        let folder = tempfile::tempdir().unwrap();
        let busy = Reply::status(MSI_PATH, "429 Too Many Requests", "");
        let (server, release) = server(busy, None);
        let error = download(&server, &release, folder.path()).unwrap_err();
        assert_eq!(error, UpdateError::TooManyRequests);
        assert!(!error.to_string().contains("API"), "{error}");
    }

    #[test]
    fn only_installers_are_downloaded() {
        let folder = tempfile::tempdir().unwrap();
        let (server, mut release) = server(msi(), None);
        release.msi_asset.as_mut().unwrap().name = "..\\evil.msi".into();
        let result = download(&server, &release, folder.path());
        assert_eq!(result, Err(UpdateError::NoInstaller));
        release.msi_asset = None;
        let result = download(&server, &release, folder.path());
        assert_eq!(result, Err(UpdateError::NoInstaller));
    }

    #[test]
    fn only_the_latest_update_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        // Nothing has been downloaded yet.
        clean_old_updates(&folder.path().join("none"));
        let file = |path: &str| {
            let path = folder.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "").unwrap();
            path
        };
        let old = [file("0.9.0/a.msi"), file("0.5.0/a.msi")];
        let helper = file(&format!("0.10.0/{HELPER}"));
        let abandoned = file("0.10.0/.download-1");
        let time = SystemTime::now() - 2 * ABANDONED_AFTER;
        let handle = File::options().write(true).open(&abandoned).unwrap();
        handle.set_modified(time).unwrap();
        drop(handle);
        let kept = [
            file("0.10.0/a.msi"),
            file("0.10.0/.download-2"),
            file("notes/a.txt"),
            file("a.txt"),
        ];
        clean_old_updates(folder.path());
        for path in old.iter().chain([&helper, &abandoned]) {
            assert!(!path.exists(), "{path:?}");
        }
        assert!(kept.iter().all(|path| path.exists()));
        assert!(!folder.path().join("0.9.0").exists());
    }
}
