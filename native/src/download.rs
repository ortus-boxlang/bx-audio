//! Checked, resumable downloads, a port of `Downloader.java`. The proxy comes from HTTPS_PROXY and friends, as on the JVM.

use crate::error::{AudioError, DOWNLOAD_FAILED, Result};
use sha2::Digest;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

fn fail(url: &str, why: impl std::fmt::Display) -> AudioError {
    AudioError::new(DOWNLOAD_FAILED, format!("Could not download {url}: {why}"))
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .try_proxy_from_env(true)
            .timeout_connect(Duration::from_secs(30))
            .timeout_read(Duration::from_secs(stall_seconds()))
            .redirects(5)
            .https_only(false)
            .build()
    })
}

fn stall_seconds() -> u64 {
    std::env::var("BX_AUDIO_DOWNLOAD_STALL_SECONDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60)
}

/// The SHA-256 of a file as lower case hex
pub fn sha256(path: &Path) -> std::io::Result<String> {
    digest(path, "SHA-256")
}

fn hash_file<D: Digest>(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = D::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// The digest of a file as lower case hex, by its Java name: SHA-256, SHA-1 or MD5
pub fn digest(path: &Path, algorithm: &str) -> std::io::Result<String> {
    match algorithm {
        "SHA-1" => hash_file::<sha1::Sha1>(path),
        "MD5" => hash_file::<md5::Md5>(path),
        _ => hash_file::<sha2::Sha256>(path),
    }
}

/// Download a file of a known size and SHA-256 to `target`, keeping a partial file to resume from. `progress` gets the bytes so far.
pub fn download(
    url: &str,
    target: &Path,
    expected_size: u64,
    expected_hex: &str,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    download_checked(url, target, expected_size, "SHA-256", expected_hex, progress)
}

/// Download a file of a known size and digest (SHA-256, SHA-1 or MD5) to `target`, keeping a partial file to resume from
pub fn download_checked(
    url: &str,
    target: &Path,
    expected_size: u64,
    algorithm: &str,
    expected_hex: &str,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let target = crate::home::absolute(target);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| fail(url, e))?;
    }
    download_locked(url, &target, expected_size, algorithm, expected_hex, progress, true)?;
    crate::storage::claim(&target);
    Ok(())
}

fn download_locked(
    url: &str,
    target: &Path,
    expected_size: u64,
    algorithm: &str,
    expected_hex: &str,
    progress: &mut dyn FnMut(u64, u64),
    may_retry: bool,
) -> Result<()> {
    let io = |e: std::io::Error| fail(url, e);
    if target.is_file()
        && std::fs::metadata(target).map(|m| m.len()).unwrap_or(0) == expected_size
        && digest(target, algorithm)
            .map_err(io)?
            .eq_ignore_ascii_case(expected_hex)
    {
        return Ok(());
    }
    let part = target.with_file_name(format!(
        "{}.part",
        target.file_name().unwrap_or_default().to_string_lossy()
    ));
    let mut have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if have > expected_size {
        std::fs::remove_file(&part).map_err(io)?;
        have = 0;
    }
    if have < expected_size {
        let mut request = agent().get(url);
        if have > 0 {
            request = request.set("Range", &format!("bytes={have}-"));
        }
        let response = match request.call() {
            Ok(r) => r,
            Err(ureq::Error::Status(code, _)) => {
                return Err(fail(url, format!("the server answered {code}")));
            }
            Err(e) => return Err(fail(url, e)),
        };
        let status = response.status();
        if status != 200 && status != 206 {
            return Err(fail(url, format!("the server answered {status}")));
        }
        let resumed = status == 206 && have > 0;
        if resumed {
            let starts = response
                .header("Content-Range")
                .map(|h| {
                    h.trim_start_matches("bytes")
                        .trim()
                        .split('-')
                        .next()
                        .and_then(|n| n.trim().parse::<u64>().ok())
                        == Some(have)
                })
                .unwrap_or(true);
            if !starts {
                let _ = std::fs::remove_file(&part);
                if may_retry {
                    return download_locked(
                        url,
                        target,
                        expected_size,
                        algorithm,
                        expected_hex,
                        progress,
                        false,
                    );
                }
                return Err(fail(url, "the server did not resume where it was asked to"));
            }
        } else {
            have = 0;
        }
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(resumed)
            .truncate(!resumed)
            .open(&part)
            .map_err(io)?;
        let mut body = response.into_reader();
        let mut buf = vec![0u8; 1 << 16];
        let mut done = have;
        loop {
            let n = match body.read(&mut buf) {
                Ok(n) => n,
                Err(e)
                    if e.kind() == std::io::ErrorKind::TimedOut
                        || e.kind() == std::io::ErrorKind::WouldBlock =>
                {
                    return Err(fail(
                        url,
                        format!(
                            "nothing was received for {} seconds, so the download of {url} was stopped. Run it again: what arrived is kept and the download carries on from there",
                            stall_seconds()
                        ),
                    ));
                }
                Err(e) => return Err(io(e)),
            };
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(io)?;
            done += n as u64;
            progress(done, expected_size);
        }
        out.flush().map_err(io)?;
    }
    let size = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if size != expected_size
        || !digest(&part, algorithm)
            .map_err(io)?
            .eq_ignore_ascii_case(expected_hex)
    {
        let _ = std::fs::remove_file(&part);
        return Err(AudioError::new(
            DOWNLOAD_FAILED,
            format!(
                "The download of {url} is not the file that was expected (size or {algorithm} does not match). It was removed, try again."
            ),
        ));
    }
    std::fs::rename(&part, target).map_err(io)?;
    Ok(())
}
