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
            latest_release: format!("{}/latest", self.address),
            current: "0.4.0".into(),
            check_timeout: Duration::from_secs(5),
            https_only: false,
        }
    }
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
        vec![Reply::ok("/latest", json)]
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
    let requests = server.requests.lock().unwrap();
    let [request] = &requests[..] else {
        panic!("{requests:?}")
    };
    let request = request.to_lowercase();
    assert!(request.contains(&format!("user-agent: rustystudio/{CURRENT_VERSION}\r\n")));
}

#[test]
fn other_releases_are_not() {
    for tag in ["v0.4.0", "v0.3.0", "v0.5.0-beta.1"] {
        let json = release_json("", tag, &[(MSI, 1)]);
        assert_eq!(check(Reply::ok("/latest", json)), Ok(None), "{tag}");
    }
    // Marked as a pre-release, whatever its number says.
    let json = release_json("", "v0.5.0", &[]);
    let json = json.replace("\"prerelease\":false", "\"prerelease\":true");
    assert_eq!(check(Reply::ok("/latest", json)), Ok(None));
    // What GitHub leaves empty is no reason to fail.
    let json = r#"{"tag_name": "v0.5.0", "html_url": "", "body": null, "published_at": null}"#;
    let update = check(Reply::ok("/latest", json)).unwrap().unwrap();
    assert_eq!(
        (&*update.release.notes, update.release.msi_asset),
        ("", None)
    );
}

#[test]
fn every_failure_of_a_check_has_a_name() {
    let reply = |status| Reply::status("/latest", status, r#"{"message": "no"}"#);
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
        let error = error(Reply::ok("/latest", text));
        assert!(matches!(error, UpdateError::InvalidResponse(_)), "{text}");
    }
    let error = error(Reply::ok("/latest", release_json("", "latest", &[])));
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
        let reply = Reply::ok("/latest", json.clone()).stop(bytes, Stop::Stall);
        let updater = Updater {
            check_timeout: Duration::from_millis(300),
            ..Server::new(|_| vec![reply]).updater()
        };
        let start = Instant::now();
        assert_eq!(updater.check(), Err(UpdateError::Timeout));
        assert!(start.elapsed() < Duration::from_secs(3));
    }
    let reply = Reply::ok("/latest", json).stop(20, Stop::HangUp);
    assert!(matches!(check(reply), Err(UpdateError::Network(_))));

    // Nobody is there.
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let updater = Updater {
        latest_release: format!("http://{}/latest", port.unwrap()),
        ..Server::new(|_| Vec::new()).updater()
    };
    assert!(matches!(
        updater.check(),
        Err(UpdateError::Network(_) | UpdateError::Timeout)
    ));
}

#[test]
fn only_encrypted_connections_are_used() {
    assert!(LATEST_RELEASE.starts_with("https://"));
    let repository = env!("CARGO_PKG_REPOSITORY").strip_prefix("https://github.com/");
    let expected = format!(
        "https://api.github.com/repos/{}/releases/latest",
        repository.unwrap()
    );
    assert_eq!(LATEST_RELEASE, expected);
    let server = Server::new(|_| Vec::new());
    let updater = Updater {
        https_only: true,
        ..server.updater()
    };
    assert!(updater.check().is_err());
    assert!(server.requests.lock().unwrap().is_empty());
}
