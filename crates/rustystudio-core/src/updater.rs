//! Finds out whether there is a newer version of the program, [downloads](download) its installer, and
//! [starts](install) that.
//!
//! The versions are the releases of the repository on GitHub, whose API is asked for the latest one. All
//! of this blocks, so it must run on a thread of its own: neither on the one of the window nor on the
//! control thread, and least of all in the audio callback.
//!
//! **Rate limit:** Without an account, GitHub answers 60 requests per hour for each IP address, and
//! everybody in the same network shares them. So the program only asks by itself if the last answer is
//! older than [`CHECK_INTERVAL`], no matter how often it is started. The time of that answer is one of
//! the user's settings. See [`is_check_due`].
//!
//! **Pre-releases** such as `1.0.0-beta.1` are never offered, see [`OFFER_PRE_RELEASES`].

mod download;
mod install;

use std::error::Error;
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use reqwest::header::ACCEPT;
use semver::Version;
use serde_derive::Deserialize;

pub use download::{Downloaded, Progress, clean_old_updates};
pub use install::{
    INSTALL_ARGUMENT, RESTART_ARGUMENT, UPDATE_FAILED_ARGUMENT, describe_failure, run_installer,
    run_restart,
};

/// The version of this program.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long an answer of GitHub is good enough. Until then, the program does not ask again by itself.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Whether versions such as `1.0.0-beta.1` count as updates. GitHub already leaves them out of the latest
/// release if they are marked there.
pub const OFFER_PRE_RELEASES: bool = false;

/// The repository is the one in `Cargo.toml`, which a test makes sure of.
const LATEST_RELEASE: &str = "https://api.github.com/repos/grogas7/RustyStudio/releases/latest";

/// GitHub refuses requests without a name.
const USER_AGENT: &str = concat!("RustyStudio/", env!("CARGO_PKG_VERSION"));

/// How long a check may take at most.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// Far more than a description of a release has. Protects the memory from anything else.
const MAX_TEXT_BYTES: u64 = 4 << 20;

const CHECKSUMS: &str = "SHA256SUMS.txt";

/// A release on GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Without the `v` in front of it.
    pub version: String,
    pub tag_name: String,
    /// The page for people.
    pub html_url: String,
    /// What is new, in Markdown.
    pub notes: String,
    pub published_at: String,
    /// The installer for Windows, if the release has one.
    pub msi_asset: Option<AssetInfo>,
    /// The checksums of its files.
    pub sums_asset: Option<AssetInfo>,
}

/// A file that belongs to a release.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AssetInfo {
    pub name: String,
    pub browser_download_url: String,
    pub size: Option<u64>,
}

/// A release that is newer than this program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateAvailable {
    /// The version of this program.
    pub current: String,
    pub release: ReleaseInfo,
}

/// Why there is no update. The texts are for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// There is no connection, or it was lost.
    Network(String),
    Timeout,
    /// GitHub has answered with this status.
    Http(u16),
    /// There were too many requests from this network.
    RateLimited,
    /// The answer is not what it should be.
    InvalidResponse(String),
    /// The release has no installer for this system.
    NoInstaller,
    /// The installer is not the one that was released. It has been deleted.
    WrongChecksum,
    /// The user does not want to wait for the download.
    Cancelled,
    /// A file of the update cannot be written or read.
    File(String),
    /// The user has not given the permission of an administrator.
    NotPermitted,
    /// The installer could not be started for another reason.
    NotStarted(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(reason) => write!(f, "GitHub cannot be reached: {reason}"),
            Self::Timeout => write!(
                f,
                "GitHub does not answer. Is there an internet connection?"
            ),
            Self::Http(status) => write!(f, "GitHub has answered with the error {status}"),
            Self::RateLimited => write!(
                f,
                "GitHub does not answer any more requests from this network for now. Try again in an \
                 hour"
            ),
            Self::InvalidResponse(reason) => {
                write!(f, "the answer of GitHub makes no sense: {reason}")
            }
            Self::NoInstaller => write!(f, "there is no installer for this system"),
            Self::WrongChecksum => write!(
                f,
                "the installer is damaged or was changed: it does not have the checksum of the \
                 release. It was deleted, and nothing was installed"
            ),
            Self::Cancelled => write!(f, "the download was cancelled"),
            Self::File(reason) => write!(f, "the installer could not be saved: {reason}"),
            Self::NotPermitted => write!(
                f,
                "Windows was not given the permission to install the update. Nothing has changed"
            ),
            Self::NotStarted(reason) => {
                write!(
                    f,
                    "the installer could not be started: {reason}. Nothing has changed"
                )
            }
        }
    }
}

impl Error for UpdateError {}

impl From<reqwest::Error> for UpdateError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            return Self::Timeout;
        }
        // The innermost error says what has happened, and those around it only where.
        let mut reason: &dyn Error = &error;
        while let Some(source) = reason.source() {
            reason = source;
        }
        Self::Network(reason.to_string())
    }
}

/// Whether the program should ask by itself. `last_check` is when GitHub has answered for the last time,
/// and both are in seconds since 1970.
pub fn is_check_due(last_check: Option<u64>, now: u64) -> bool {
    // A time in the future means that the clock was wrong, then or now.
    let age = last_check.and_then(|time| now.checked_sub(time));
    age.is_none_or(|age| age >= CHECK_INTERVAL.as_secs())
}

/// Whether one version comes after another. False if one of them is not a version at all.
pub fn is_newer(version: &str, current: &str) -> bool {
    match (parse_version(version), parse_version(current)) {
        (Ok(version), Ok(current)) => {
            (version.pre.is_empty() || OFFER_PRE_RELEASES)
                // What comes after a + does not count.
                && version.cmp_precedence(&current).is_gt()
        }
        _ => false,
    }
}

fn parse_version(text: &str) -> Result<Version, UpdateError> {
    let number = text.strip_prefix(['v', 'V']).unwrap_or(text);
    Version::parse(number)
        .map_err(|error| UpdateError::InvalidResponse(format!("{text} is no version: {error}")))
}

/// What GitHub says about a release, as far as it matters here.
#[derive(Deserialize)]
struct Answer {
    tag_name: String,
    html_url: String,
    body: Option<String>,
    published_at: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<AssetInfo>,
}

/// Reads the answer of GitHub. The second value is whether it is marked as a pre-release.
fn parse_release(json: &str) -> Result<(ReleaseInfo, bool), UpdateError> {
    let answer: Answer = serde_json::from_str(json)
        .map_err(|error| UpdateError::InvalidResponse(error.to_string()))?;
    let find = |is_it: fn(&str) -> bool| {
        let mut assets = answer.assets.iter();
        assets.find(|asset| is_it(&asset.name)).cloned()
    };
    let release = ReleaseInfo {
        version: parse_version(&answer.tag_name)?.to_string(),
        msi_asset: find(is_installer),
        sums_asset: find(|name| name.eq_ignore_ascii_case(CHECKSUMS)),
        tag_name: answer.tag_name,
        html_url: answer.html_url,
        notes: answer.body.unwrap_or_default(),
        published_at: answer.published_at.unwrap_or_default(),
    };
    Ok((release, answer.prerelease))
}

/// Whether a file is the installer: `RustyStudio-*-windows-x64.msi`. It becomes the name of a file on this
/// computer, so it may not contain anything that could lead into another folder.
fn is_installer(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let version = lower
        .strip_prefix("rustystudio-")
        .and_then(|rest| rest.strip_suffix("-windows-x64.msi"));
    let is_harmless = |c: char| c.is_ascii_alphanumeric() || ".-_+".contains(c);
    version.is_some_and(|version| !version.is_empty() && version.chars().all(is_harmless))
}

/// What the window needs for updates. Everything blocks, for minutes if need be, so it has to be called on a
/// thread of its own.
pub trait UpdateService: Send + Sync {
    /// Looks for a newer version. `None` if this is the latest one.
    fn check(&self) -> Result<Option<UpdateAvailable>, UpdateError>;

    /// Whether a release has something to install on this computer.
    fn can_install(&self, release: &ReleaseInfo) -> bool {
        release.msi_asset.is_some()
    }

    /// Downloads the installer of a release and verifies it.
    fn download(
        &self,
        release: &ReleaseInfo,
        progress: &mut dyn FnMut(Progress),
        cancelled: &AtomicBool,
    ) -> Result<Downloaded, UpdateError>;

    /// Starts to install. After success, the program has to end, because the installer waits for that. After
    /// an error, everything is as before.
    fn install(&self, update: &Downloaded) -> Result<(), UpdateError>;
}

/// Asks the real GitHub, and keeps the installers in a folder of the program.
pub struct GitHubUpdates {
    pub updater: Updater,
    /// See [`AppFolders::updates`](crate::files::AppFolders::updates).
    pub folder: PathBuf,
}

impl UpdateService for GitHubUpdates {
    fn check(&self) -> Result<Option<UpdateAvailable>, UpdateError> {
        self.updater.check()
    }

    fn can_install(&self, release: &ReleaseInfo) -> bool {
        cfg!(windows) && release.msi_asset.is_some()
    }

    fn download(
        &self,
        release: &ReleaseInfo,
        progress: &mut dyn FnMut(Progress),
        cancelled: &AtomicBool,
    ) -> Result<Downloaded, UpdateError> {
        let folder: &Path = &self.folder;
        self.updater
            .download_update(release, folder, progress, cancelled)
    }

    fn install(&self, update: &Downloaded) -> Result<(), UpdateError> {
        install::install(update)
    }
}

/// Asks GitHub.
#[derive(Debug, Clone)]
pub struct Updater {
    /// Where to ask for the latest release.
    latest_release: String,
    current: String,
    check_timeout: Duration,
    /// Only the tests do without encryption.
    https_only: bool,
}

impl Default for Updater {
    fn default() -> Self {
        Self {
            latest_release: LATEST_RELEASE.into(),
            current: CURRENT_VERSION.into(),
            check_timeout: CHECK_TIMEOUT,
            https_only: true,
        }
    }
}

impl Updater {
    /// Asks a server on this computer instead, and pretends to be another version. Only for tests, because
    /// nothing is encrypted.
    #[doc(hidden)]
    pub fn for_tests(latest_release: String, current: &str) -> Self {
        Self {
            latest_release,
            current: current.into(),
            https_only: false,
            ..Self::default()
        }
    }

    /// Looks for a newer version. `None` if this is the latest one. Takes [`CHECK_TIMEOUT`] at most.
    pub fn check(&self) -> Result<Option<UpdateAvailable>, UpdateError> {
        let deadline = Instant::now() + self.check_timeout;
        let request = self.client(self.check_timeout)?.get(&self.latest_release);
        let response = request
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()?;
        let (release, is_pre_release) = parse_release(&read_text(response, deadline)?)?;
        let is_wanted = !is_pre_release || OFFER_PRE_RELEASES;
        let is_update = is_wanted && is_newer(&release.version, &self.current);
        Ok(is_update.then(|| UpdateAvailable {
            current: self.current.clone(),
            release,
        }))
    }

    /// `timeout` is for connecting, and then for every single wait.
    fn client(&self, timeout: Duration) -> Result<Client, UpdateError> {
        let client = Client::builder()
            .user_agent(USER_AGENT)
            .https_only(self.https_only)
            .connect_timeout(self.check_timeout)
            .timeout(timeout)
            .build()?;
        Ok(client)
    }
}

/// Fails unless the answer is what was asked for.
fn successful(response: Response) -> Result<Response, UpdateError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let remaining = response.headers().get("x-ratelimit-remaining");
    let is_used_up = remaining.is_some_and(|remaining| remaining == "0");
    Err(match status {
        StatusCode::TOO_MANY_REQUESTS => UpdateError::RateLimited,
        StatusCode::FORBIDDEN if is_used_up => UpdateError::RateLimited,
        _ => UpdateError::Http(status.as_u16()),
    })
}

/// Reads a short answer as text.
fn read_text(response: Response, deadline: Instant) -> Result<String, UpdateError> {
    let mut body = successful(response)?.take(MAX_TEXT_BYTES);
    let mut text = Vec::new();
    let mut part = [0; 16 << 10];
    loop {
        // Somebody could send a little all the time, which no other limit notices.
        if Instant::now() > deadline {
            return Err(UpdateError::Timeout);
        }
        match body.read(&mut part).map_err(read_error)? {
            0 => break,
            count => text.extend_from_slice(&part[..count]),
        }
    }
    String::from_utf8(text).map_err(|error| UpdateError::InvalidResponse(error.to_string()))
}

/// An error while reading an answer, which has the actual one inside.
fn read_error(error: io::Error) -> UpdateError {
    let is_timeout = |error: &io::Error| {
        let inner = error.get_ref();
        let inner = inner.and_then(|inner| inner.downcast_ref::<reqwest::Error>());
        error.kind() == io::ErrorKind::TimedOut || inner.is_some_and(reqwest::Error::is_timeout)
    };
    if is_timeout(&error) {
        return UpdateError::Timeout;
    }
    UpdateError::Network(error.to_string())
}

#[cfg(test)]
mod tests;
