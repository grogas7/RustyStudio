//! None of these tests use the network: a small server on this computer stands in for GitHub.

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use super::*;

/// What the server sends for a path.
#[derive(Debug, Clone)]
pub(super) struct Reply {
    path: &'static str,
    status: &'static str,
    headers: String,
    body: Vec<u8>,
    /// The connection is closed after this many bytes, or stays open without any more.
    stop: Option<(usize, Stop)>,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Stop {
    HangUp,
    Stall,
    /// Not even the status is sent.
    Silence,
}

impl Reply {
    pub fn ok(path: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self::status(path, "200 OK", body)
    }

    pub fn status(path: &'static str, status: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            path,
            status,
            headers: String::new(),
            body: body.into(),
            stop: None,
        }
    }

    fn header(mut self, line: &str) -> Self {
        self.headers += &format!("{line}\r\n");
        self
    }

    pub fn stop(mut self, bytes: usize, stop: Stop) -> Self {
        self.stop = Some((bytes, stop));
        self
    }

    fn send(&self, stream: &mut TcpStream) -> io::Result<()> {
        let Self {
            status,
            headers,
            body,
            ..
        } = self;
        let length = body.len();
        let head = format!(
            "HTTP/1.1 {status}\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n"
        );
        if let Some((_, Stop::Silence)) = self.stop {
            let _ = stream.read(&mut [0; 1]);
            return Ok(());
        }
        stream.write_all(head.as_bytes())?;
        match self.stop {
            None => stream.write_all(body),
            Some((bytes, stop)) => {
                stream.write_all(&body[..bytes])?;
                stream.flush()?;
                if let Stop::Stall = stop {
                    // Until the client gives up.
                    let _ = stream.read(&mut [0; 1]);
                }
                Ok(())
            }
        }
    }
}

/// A server for one test. Remembers what it was asked for.
pub(super) struct Server {
    address: String,
    pub requests: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// `replies` gets the address of the server, because releases contain links to it.
    pub fn new(replies: impl FnOnce(&str) -> Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let replies = replies(&address);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        // Ends with the tests.
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) > 0 {
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap();
                let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
                log.lock().unwrap().push(request);
                let reply = replies.iter().find(|reply| reply.path == path);
                let missing = Reply::status("", "404 Not Found", "{}");
                // The client may have hung up.
                let _ = reply.unwrap_or(&missing).send(&mut stream);
            }
        });
        Self { address, requests }
    }

    pub fn updater(&self) -> Updater {
        Updater {
            check_timeout: Duration::from_secs(5),
            ..Updater::for_tests(&self.address, "0.4.0")
        }
    }

    /// The paths that it was asked for.
    fn paths(&self) -> Vec<String> {
        let requests = self.requests.lock().unwrap();
        let paths = requests.iter().map(|text| text.split(' ').nth(1).unwrap());
        paths.map(Into::into).collect()
    }
}

/// The page that leads to the latest release.
const LATEST: &str = "/releases/latest";
/// Where [`Updater::for_tests`] looks for the API.
pub(super) const API: &str = "/api";

/// What GitHub answers to a browser that wants to see the latest release.
fn redirect(location: &str) -> Reply {
    Reply::status(LATEST, "302 Found", "").header(&format!("Location: {location}"))
}

pub(super) fn redirect_to_tag(tag: &str) -> Reply {
    redirect(&format!(
        "https://github.com/grogas7/RustyStudio/releases/tag/{tag}"
    ))
}

/// Like the answers of GitHub, with a few of the fields that do not matter here.
pub(super) fn release_json(address: &str, tag: &str, assets: &[(&str, u64)]) -> String {
    let assets: Vec<_> = assets
        .iter()
        .map(|(name, size)| {
            serde_json::json!({
                "id": 978129323, "name": name, "label": "", "state": "uploaded", "size": size,
                "browser_download_url": format!("{address}/{name}"),
            })
        })
        .collect();
    serde_json::json!({
        "url": "https://api.github.com/repos/grogas7/RustyStudio/releases/1",
        "html_url": format!("https://github.com/grogas7/RustyStudio/releases/tag/{tag}"),
        "tag_name": tag, "draft": false, "prerelease": false, "assets": assets,
        "published_at": "2026-12-31T13:09:20Z", "body": "### New\n\n- **Updates**",
    })
    .to_string()
}

pub(super) const MSI: &str = "RustyStudio-0.5.0-windows-x64.msi";

/// Only the API answers, so this is about the fallback.
fn check(reply: Reply) -> Result<Option<UpdateAvailable>, UpdateError> {
    Server::new(|_| vec![reply]).updater().check()
}

#[test]
fn versions_are_compared_by_their_numbers() {
    for (version, current, newer) in [
        ("0.5.0", "0.4.0", true),
        ("0.4.1", "0.4.0", true),
        // Not in the order of the alphabet.
        ("0.10.0", "0.9.9", true),
        ("0.4.0", "0.4.0", false),
        ("0.3.9", "0.4.0", false),
        ("v0.5.0", "0.4.0", true),
        ("V0.5.0", "v0.4.0", true),
        ("v0.4.0", "0.4.0", false),
        // Whoever has a pre-release gets the release, but nobody gets another pre-release.
        ("0.5.0", "0.5.0-beta.1", true),
        ("0.5.0-beta.1", "0.4.0", OFFER_PRE_RELEASES),
        ("0.5.0-beta.2", "0.5.0-beta.1", OFFER_PRE_RELEASES),
        ("0.4.0+build.7", "0.4.0", false),
        ("nightly", "0.4.0", false),
        ("0.5", "0.4.0", false),
        ("", "0.4.0", false),
    ] {
        assert_eq!(is_newer(version, current), newer, "{version} {current}");
    }
    assert!(parse_version(CURRENT_VERSION).is_ok());
}

#[test]
fn github_is_asked_once_a_day() {
    let day = CHECK_INTERVAL.as_secs();
    let now = 1_800_000_000;
    assert!(is_check_due(None, now));
    assert!(!is_check_due(Some(now), now));
    assert!(!is_check_due(Some(now - day + 1), now));
    assert!(is_check_due(Some(now - day), now));
    // The clock was wrong. Otherwise, there would not be any check for years.
    assert!(is_check_due(Some(now + 1), now));
}

#[test]
fn the_installer_is_found_among_the_files() {
    let assets = |names: &[&str]| {
        let names: Vec<_> = names.iter().map(|name| (*name, 7)).collect();
        let (release, _) = parse_release(&release_json("", "v0.5.0", &names)).unwrap();
        let name = |asset: Option<AssetInfo>| asset.map(|asset| asset.name);
        (name(release.msi_asset), name(release.sums_asset))
    };
    let some = |name: &str| Some(name.to_owned());
    assert_eq!(
        assets(&["SHA256SUMS.txt", "RustyStudio-0.5.0-macos.dmg", MSI]),
        (some(MSI), some("SHA256SUMS.txt"))
    );
    assert_eq!(assets(&["SHA256SUMS.txt"]), (None, some("SHA256SUMS.txt")));
    assert_eq!(assets(&[MSI]), (some(MSI), None));
    assert_eq!(assets(&[]), (None, None));

    // Upper and lower case do not matter.
    let other = "rustystudio-0.5.0-Windows-X64.MSI";
    assert_eq!(assets(&[other]), (some(other), None));
    for name in [
        "RustyStudio-0.5.0-windows-arm64.msi",
        "RustyStudio-0.5.0-windows-x64.msi.txt",
        "RustyStudio--windows-x64.msi",
        "Other-0.5.0-windows-x64.msi",
        // Would be somewhere else on the disk.
        "RustyStudio-..\\..\\0.5.0-windows-x64.msi",
        "RustyStudio-../0.5.0-windows-x64.msi",
        "RustyStudio-C:0.5.0-windows-x64.msi",
    ] {
        assert_eq!(assets(&[name]), (None, None), "{name}");
    }
}

#[test]
fn a_newer_release_is_an_update() {
    let server = Server::new(|address| {
        let json = release_json(address, "v0.5.0", &[(MSI, 123), (CHECKSUMS, 98)]);
        vec![redirect_to_tag("v0.5.0"), Reply::ok(API, json)]
    });
    let update = server.updater().check().unwrap().unwrap();
    let asset = |name: &str, size| AssetInfo {
        name: name.into(),
        browser_download_url: format!("{}/{name}", server.address),
        size: Some(size),
    };
    let release = ReleaseInfo {
        version: "0.5.0".into(),
        tag_name: "v0.5.0".into(),
        html_url: "https://github.com/grogas7/RustyStudio/releases/tag/v0.5.0".into(),
        notes: "### New\n\n- **Updates**".into(),
        published_at: "2026-12-31T13:09:20Z".into(),
        msi_asset: Some(asset(MSI, 123)),
        sums_asset: Some(asset(CHECKSUMS, 98)),
    };
    let current = "0.4.0".to_owned();
    assert_eq!(update, UpdateAvailable { current, release });

    // GitHub refuses requests without a name. There is nothing else about the user in it.
    assert_eq!(server.paths(), [LATEST, API]);
    for request in &*server.requests.lock().unwrap() {
        let request = request.to_lowercase();
        assert!(request.contains(&format!("user-agent: rustystudio/{CURRENT_VERSION}\r\n")));
    }
}

#[test]
fn the_tag_is_at_the_end_of_the_address() {
    let page = "https://github.com/grogas7/RustyStudio/releases";
    for (location, tag) in [
        (format!("{page}/tag/v0.7.0"), "v0.7.0"),
        (format!("{page}/tag/0.10.2"), "0.10.2"),
        (format!("{page}/tag/v1.0.0-beta.1"), "v1.0.0-beta.1"),
        (format!("{page}/tag/v0.7.0?from=latest#notes"), "v0.7.0"),
        // Without the server, which is allowed as well.
        ("/grogas7/RustyStudio/releases/tag/v0.7.0".into(), "v0.7.0"),
        // The repository has a new name.
        (
            "https://github.com/a/b/releases/tag/v0.7.0".into(),
            "v0.7.0",
        ),
    ] {
        assert_eq!(tag_in(&location), Ok(tag), "{location}");
    }
    for location in [
        // There is no release yet.
        page.to_owned(),
        format!("{page}/latest"),
        format!("{page}/tag/"),
        format!("{page}/tag/nightly"),
        format!("{page}/tag/v0.7"),
        // It becomes a part of other addresses.
        format!("{page}/tag/v0.7.0/../../../other"),
        "https://github.com/login".into(),
        String::new(),
    ] {
        let error = tag_in(&location).unwrap_err();
        assert!(
            matches!(error, UpdateError::InvalidResponse(_)),
            "{location}"
        );
    }
}

/// This is what nearly every check is like.
#[test]
fn without_a_newer_version_the_api_is_not_asked() {
    for tag in ["v0.4.0", "0.4.0", "v0.3.9", "v0.5.0-beta.1"] {
        let server = Server::new(|address| {
            let json = release_json(address, "v0.5.0", &[(MSI, 1)]);
            vec![
                redirect(&format!("{address}/releases/tag/{tag}")),
                Reply::ok(API, json),
            ]
        });
        assert_eq!(server.updater().check(), Ok(None), "{tag}");
        // The redirect is not followed either.
        assert_eq!(server.paths(), [LATEST], "{tag}");
    }
}

/// The user gets the update, although nobody says what is new.
#[test]
fn an_update_does_not_need_the_api() {
    let status = |status| Reply::status(API, status, "{}");
    for api in [
        status("403 Forbidden").header("X-RateLimit-Remaining: 0"),
        status("429 Too Many Requests"),
        status("500 Oh"),
        Reply::ok(API, "<html>"),
        // It does not know about the new one yet.
        Reply::ok(API, release_json("", "v0.4.0", &[])),
    ] {
        let server = Server::new(|_| vec![redirect_to_tag("v0.5.0"), api]);
        let UpdateAvailable { current, release } = server.updater().check().unwrap().unwrap();
        assert_eq!(server.paths(), [LATEST, API]);
        let pages = format!("{}/releases", server.address);
        let asset = |name: &str| {
            Some(AssetInfo {
                name: name.into(),
                browser_download_url: format!("{pages}/download/v0.5.0/{name}"),
                size: None,
            })
        };
        let expected = ReleaseInfo {
            version: "0.5.0".into(),
            tag_name: "v0.5.0".into(),
            html_url: format!("{pages}/tag/v0.5.0"),
            notes: String::new(),
            published_at: String::new(),
            msi_asset: asset(MSI),
            sums_asset: asset(CHECKSUMS),
        };
        assert_eq!((&*current, release), ("0.4.0", expected));
        assert!(is_installer(MSI));
    }
}

#[test]
fn the_api_helps_if_the_redirect_does_not_work() {
    let status = |status| Reply::status(LATEST, status, "");
    for page in [
        status("404 Not Found"),
        status("500 Oh"),
        status("429 Too Many Requests"),
        // No redirect at all, and redirects to something else.
        Reply::ok(LATEST, "<html>"),
        Reply::ok(LATEST, "").header("Location: /releases/tag/v0.9.0"),
        status("302 Found"),
        redirect("https://github.com/grogas7/RustyStudio/releases"),
        redirect_to_tag("nightly"),
    ] {
        for (tag, is_update) in [("v0.5.0", true), ("v0.4.0", false)] {
            let page = page.clone();
            let server = Server::new(|address| {
                let json = release_json(address, tag, &[(MSI, 123)]);
                vec![page, Reply::ok(API, json)]
            });
            let update = server.updater().check().unwrap();
            let version = update.map(|update| update.release.version);
            assert_eq!(version.as_deref(), is_update.then_some("0.5.0"));
            assert_eq!(server.paths(), [LATEST, API]);
        }
    }
    // There is no answer in time, or nobody is there.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let nowhere = format!("http://{}/releases", port.unwrap());
    for releases in [None, Some(nowhere)] {
        let server = Server::new(|address| {
            let json = release_json(address, "v0.5.0", &[(MSI, 123)]);
            let silent = redirect_to_tag("v0.9.0").stop(0, Stop::Silence);
            vec![silent, Reply::ok(API, json)]
        });
        let updater = server.updater();
        let updater = Updater {
            check_timeout: Duration::from_millis(500),
            releases: releases.unwrap_or(updater.releases),
            ..server.updater()
        };
        let update = updater.check().unwrap().unwrap();
        assert_eq!(update.release.version, "0.5.0");
    }
}

#[test]
fn the_limit_of_the_api_is_explained() {
    for page in [
        Reply::status(LATEST, "500 Oh", ""),
        redirect("https://github.com/grogas7/RustyStudio/releases"),
    ] {
        for limited in [
            Reply::status(API, "403 Forbidden", "{}").header("X-RateLimit-Remaining: 0"),
            // Too many in a short time, whatever remains for this hour.
            Reply::status(API, "403 Forbidden", "{}").header("Retry-After: 60"),
            Reply::status(API, "429 Too Many Requests", "{}"),
        ] {
            let server = Server::new(|_| vec![page.clone(), limited]);
            let error = server.updater().check().unwrap_err();
            assert_eq!(error, UpdateError::RateLimited);
            // The window ends the sentence.
            assert_eq!(
                format!("{error}."),
                "GitHub API rate limit exceeded. The next check will happen automatically later. \
                 You can try again in about an hour."
            );
        }
    }
}

#[test]
fn other_releases_are_not() {
    for tag in ["v0.4.0", "v0.3.0", "v0.5.0-beta.1"] {
        let json = release_json("", tag, &[(MSI, 1)]);
        assert_eq!(check(Reply::ok(API, json)), Ok(None), "{tag}");
    }
    // Marked as a pre-release, whatever its number says.
    let json = release_json("", "v0.5.0", &[]);
    let json = json.replace("\"prerelease\":false", "\"prerelease\":true");
    assert_eq!(check(Reply::ok(API, json)), Ok(None));
    // What GitHub leaves empty is no reason to fail.
    let json = r#"{"tag_name": "v0.5.0", "html_url": "", "body": null, "published_at": null}"#;
    let update = check(Reply::ok(API, json)).unwrap().unwrap();
    assert_eq!(
        (&*update.release.notes, update.release.msi_asset),
        ("", None)
    );
}

#[test]
fn every_failure_of_a_check_has_a_name() {
    let reply = |status| Reply::status(API, status, r#"{"message": "no"}"#);
    let error = |reply| check(reply).unwrap_err();
    assert_eq!(error(reply("404 Not Found")), UpdateError::Http(404));
    assert_eq!(error(reply("500 Oh")), UpdateError::Http(500));
    let limited = reply("403 Forbidden").header("X-RateLimit-Remaining: 0");
    assert_eq!(error(limited), UpdateError::RateLimited);
    let limited = reply("429 Too Many Requests");
    assert_eq!(error(limited), UpdateError::RateLimited);
    // Forbidden for another reason.
    let forbidden = reply("403 Forbidden").header("X-RateLimit-Remaining: 12");
    assert_eq!(error(forbidden), UpdateError::Http(403));

    for text in ["", "<html>", "{", "[]", r#"{"tag_name": 5}"#, r#"{"a": 1}"#] {
        let error = error(Reply::ok(API, text));
        assert!(matches!(error, UpdateError::InvalidResponse(_)), "{text}");
    }
    let error = error(Reply::ok(API, release_json("", "latest", &[])));
    assert!(
        error.to_string().contains("latest is no version"),
        "{error}"
    );
}

#[test]
fn a_check_never_takes_long() {
    let json = release_json("", "v0.5.0", &[]);
    // Nothing at all, and an answer that stops in the middle.
    for bytes in [0, 20] {
        let reply = Reply::ok(API, json.clone()).stop(bytes, Stop::Stall);
        let updater = Updater {
            check_timeout: Duration::from_millis(300),
            ..Server::new(|_| vec![reply]).updater()
        };
        let start = Instant::now();
        assert_eq!(updater.check(), Err(UpdateError::Timeout));
        assert!(start.elapsed() < Duration::from_secs(3));
    }
    let reply = Reply::ok(API, json).stop(20, Stop::HangUp);
    assert!(matches!(check(reply), Err(UpdateError::Network(_))));

    // Nobody is there.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let updater = Updater {
        check_timeout: Duration::from_secs(5),
        ..Updater::for_tests(&format!("http://{}", port.unwrap()), "0.4.0")
    };
    assert!(matches!(
        updater.check(),
        Err(UpdateError::Network(_) | UpdateError::Timeout)
    ));
}

#[test]
fn only_encrypted_connections_are_used() {
    assert_eq!(RELEASES, concat!(env!("CARGO_PKG_REPOSITORY"), "/releases"));
    let repository = env!("CARGO_PKG_REPOSITORY").strip_prefix("https://github.com/");
    let expected = format!(
        "https://api.github.com/repos/{}/releases/latest",
        repository.unwrap()
    );
    assert_eq!(LATEST_RELEASE_API, expected);
    let server = Server::new(|_| Vec::new());
    let updater = Updater {
        https_only: true,
        ..server.updater()
    };
    assert!(updater.check().is_err());
    assert!(server.requests.lock().unwrap().is_empty());
}
