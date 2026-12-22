//! Silent self-update of the installed single-file build.
//!
//! A background thread asks GitHub for the latest release shortly after the start and
//! then every few hours. A newer `Peek.exe` is downloaded, checked against the SHA-256
//! GitHub reports for it, and staged next to the installed exe. The window then swaps
//! the files at a quiet moment (panel closed, no animation) and starts the new version,
//! which brings its own hook exe up to date (`setup::finish_update`).
//!
//! Only release builds update themselves: they are the ones built with PEEK_VERSION.

use crate::setup;
use serde_json::Value;
use std::ffi::c_void;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

/// The release this exe was built for, e.g. "0.1.6". Set by the release workflow.
const VERSION: Option<&str> = option_env!("PEEK_VERSION");
const LATEST_URL: &str = "https://api.github.com/repos/dadoo555/peek/releases/latest";
const ASSET: &str = "Peek.exe";
const FIRST_CHECK: Duration = Duration::from_secs(20);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_JSON: usize = 4 << 20;
const MAX_EXE: usize = 64 << 20;

/// The downloaded and verified exe, waiting for the swap.
const STAGED_EXE: &str = "peek-update.exe";
/// The last release we tried to switch to. It is tried only once, so a release that
/// doesn't start or reports the wrong version can't cause a restart loop.
const TRIED_FILE: &str = "update-tried.txt";
/// Why the last check failed, if it did.
const ERROR_FILE: &str = "update-error.txt";
/// First argument of the new version when the old one starts it.
pub const UPDATED_ARG: &str = "--updated";

static STAGED: AtomicBool = AtomicBool::new(false);

type Version = (u64, u64, u64);

#[derive(Debug, PartialEq)]
struct Release {
    tag: String,
    version: Version,
    url: String,
    sha256: String,
}

/// Starts the background checks, if this copy is an installed release build.
pub fn start() {
    let Some(current) = VERSION.and_then(parse_version) else {
        return;
    };
    if !setup::is_installed() {
        return;
    }
    std::thread::spawn(move || {
        let error_file = setup::install_dir().join(ERROR_FILE);
        std::thread::sleep(FIRST_CHECK);
        loop {
            match stage_newer(current) {
                Ok(staged) => {
                    let _ = std::fs::remove_file(&error_file);
                    if staged {
                        STAGED.store(true, Ordering::Release);
                    }
                }
                Err(e) => {
                    let _ = std::fs::write(&error_file, e);
                }
            }
            std::thread::sleep(CHECK_EVERY);
        }
    });
}

/// A new version is ready to be switched to.
pub fn is_staged() -> bool {
    STAGED.load(Ordering::Acquire)
}

/// Swaps in the staged exe and starts it. On success the caller must quit; otherwise
/// the old version is back in place and keeps running.
pub fn apply() -> bool {
    STAGED.store(false, Ordering::Release);
    let dir = setup::install_dir();
    let app = dir.join(setup::APP_EXE);
    let result = setup::swap_in(&dir.join(STAGED_EXE), &app).and_then(|old| {
        Command::new(&app)
            .arg(UPDATED_ARG)
            .spawn()
            .map(|_| ())
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&app);
                let _ = std::fs::rename(&old, &app);
            })
    });
    if let Err(e) = &result {
        let _ = std::fs::write(dir.join(ERROR_FILE), format!("switching versions: {e}"));
    }
    result.is_ok()
}

/// Downloads the latest release if it is newer than `current` and wasn't tried before.
fn stage_newer(current: Version) -> Result<bool, String> {
    let json = get(LATEST_URL, MAX_JSON)?;
    let release = parse_release(&json)?;
    let dir = setup::install_dir();
    let tried = std::fs::read_to_string(dir.join(TRIED_FILE)).unwrap_or_default();
    if release.version <= current || tried.trim() == release.tag {
        return Ok(false);
    }
    let exe = get(&release.url, MAX_EXE)?;
    if sha256(&exe)? != release.sha256 {
        return Err(format!("{}: SHA-256 of {ASSET} doesn't match", release.tag));
    }
    write(&dir.join(STAGED_EXE), &exe)?;
    write(&dir.join(TRIED_FILE), release.tag.as_bytes())?;
    Ok(true)
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    std::fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// "v1.2.3" or "1.2.3"; anything else is not a release version.
fn parse_version(s: &str) -> Option<Version> {
    let mut parts = s.strip_prefix('v').unwrap_or(s).split('.');
    let mut next = || parts.next()?.parse().ok();
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

fn parse_release(json: &[u8]) -> Result<Release, String> {
    let v: Value = serde_json::from_slice(json).map_err(|e| format!("release info: {e}"))?;
    let tag = v["tag_name"].as_str().ok_or("release without a tag")?;
    let version = parse_version(tag).ok_or_else(|| format!("unexpected tag {tag}"))?;
    let asset = v["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|a| a["name"] == ASSET))
        .ok_or_else(|| format!("{tag} has no {ASSET}"))?;
    let url = asset["browser_download_url"].as_str();
    let sha256 = asset["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"));
    match (url, sha256) {
        (Some(url), Some(sha256)) => Ok(Release {
            tag: tag.into(),
            version,
            url: url.into(),
            sha256: sha256.to_ascii_lowercase(),
        }),
        _ => Err(format!("{tag}: {ASSET} has no URL or SHA-256")),
    }
}

fn sha256(data: &[u8]) -> Result<String, String> {
    let mut hash = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash) }
        .ok()
        .map_err(|e| format!("SHA-256: {e}"))?;
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

/// Closes a WinHTTP handle when dropped.
struct Handle(*mut c_void);

impl Handle {
    fn new(h: *mut c_void) -> Result<Self, String> {
        if h.is_null() {
            return Err(windows::core::Error::from_win32().to_string());
        }
        Ok(Handle(h))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// HTTPS GET with the system's proxy and certificates. Follows redirects, but WinHTTP
/// never follows one from https to http.
fn get(url: &str, max: usize) -> Result<Vec<u8>, String> {
    let (host, path) = url
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .ok_or_else(|| format!("not an https URL: {url}"))?;
    let fail = |e: windows::core::Error| format!("{host}: {e}");
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("peek-updater"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        let connection = Handle::new(WinHttpConnect(
            session.0,
            &HSTRING::from(host),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &HSTRING::from(format!("/{path}")),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(fail)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(fail)?;

        let (mut status, mut len) = (0u32, 4u32);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(fail)?;
        if status != 200 {
            return Err(format!("{host}: HTTP {status}"));
        }

        let mut body = Vec::new();
        let mut chunk = vec![0u8; 64 << 10];
        loop {
            let mut read = 0u32;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
            )
            .map_err(fail)?;
            if read == 0 {
                return Ok(body);
            }
            body.extend_from_slice(&chunk[..read as usize]);
            if body.len() > max {
                return Err(format!("{host}: response too large"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions_compare_by_number() {
        assert_eq!(parse_version("v0.1.5"), Some((0, 1, 5)));
        assert!(parse_version("v0.1.10") > parse_version("0.1.9"));
        assert!(parse_version("v1.0.0") > parse_version("v0.9.99"));
        for bad in ["", "v1.2", "v1.2.3.4", "v1.2.x", "nightly"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn release_needs_the_exe_and_its_hash() {
        let release = |asset: Value| {
            parse_release(
                json!({ "tag_name": "v0.1.6", "assets": [{ "name": "other.zip" }, asset] })
                    .to_string()
                    .as_bytes(),
            )
        };
        let url = "https://github.com/dadoo555/peek/releases/download/v0.1.6/Peek.exe";
        assert_eq!(
            release(
                json!({ "name": "Peek.exe", "browser_download_url": url, "digest": "sha256:AB12" })
            ),
            Ok(Release {
                tag: "v0.1.6".into(),
                version: (0, 1, 6),
                url: url.into(),
                sha256: "ab12".into(),
            })
        );
        assert!(release(json!({ "name": "Peek.exe", "browser_download_url": url })).is_err());
        assert!(release(json!({ "name": "Setup.exe" })).is_err());
        assert!(parse_release(b"<html>").is_err());
    }

    #[test]
    fn sha256_of_a_known_text() {
        assert_eq!(
            sha256(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn only_https_is_fetched() {
        assert!(get("http://example.com/x", 10).is_err());
    }
}
