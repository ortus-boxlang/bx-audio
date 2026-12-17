//! The folders of the bx-audio home and their sizes, a port of `Storage.java`

use crate::error::{AudioError, INVALID_ARGUMENT, IO, Result};
use crate::home;
use std::path::{Path, PathBuf};

/// The kinds of folders, in the order they are listed
pub const KINDS: [&str; 4] = ["engine", "voices", "ffmpeg", "cache"];

/// The file that marks a folder as a bx-audio home, so a clear never deletes a folder it does not own
pub const MARKER: &str = ".bxaudio-home";

/// One folder of the home
pub struct Entry {
    /// engine, voices, ffmpeg or cache
    pub kind: &'static str,
    /// Where it is
    pub path: PathBuf,
    /// What it holds
    pub description: &'static str,
    /// Its size
    pub bytes: u64,
}

/// Every folder of the home
pub fn list(home: &Path) -> Vec<Entry> {
    KINDS
        .iter()
        .map(|kind| {
            let path = folder(home, kind);
            Entry {
                kind,
                bytes: size(&path),
                description: describe(kind),
                path,
            }
        })
        .collect()
}

/// Delete one kind of folder, or all of them; returns the bytes freed
pub fn clear(home: &Path, kind: &str) -> Result<u64> {
    let name = kind.trim().to_lowercase();
    if name != "all" && !KINDS.contains(&name.as_str()) {
        return Err(AudioError::new(
            INVALID_ARGUMENT,
            format!(
                "Unknown kind [{kind}]. Use one of: {}, all.",
                KINDS.join(", ")
            ),
        ));
    }
    require_owned(home)?;
    if name == "all" {
        let mut freed = 0;
        for each in KINDS {
            freed += clear(home, each)?;
        }
        return Ok(freed);
    }
    let path = folder(home, &name);
    let bytes = size(&path);
    delete(&path)?;
    Ok(bytes)
}

/// Mark the home a downloaded file lives in
pub fn claim(downloaded: &Path) {
    let mut dir = downloaded.parent();
    while let Some(d) = dir {
        let Some(parent) = d.parent() else { return };
        if d.file_name()
            .map(|n| KINDS.contains(&n.to_string_lossy().as_ref()))
            .unwrap_or(false)
        {
            let _ = std::fs::write(
                parent.join(MARKER),
                "This folder is a bx-audio home. `bx-audio clean` may delete its engine, voices, ffmpeg and cache folders.\n",
            );
            return;
        }
        dir = Some(parent);
    }
}

fn require_owned(home: &Path) -> Result<()> {
    let normal = home::absolute(home);
    let default_home = home::user_home().join(".bxaudio");
    if normal.join(MARKER).exists() || normal == default_home || !normal.is_dir() {
        return Ok(());
    }
    Err(AudioError::new(
        INVALID_ARGUMENT,
        format!(
            "[{}] is not known to be a bx-audio home (it has no {MARKER} file), so nothing was deleted. Downloads write that file. If this is the folder you set as home and you want it cleared, create the file yourself.",
            normal.display()
        ),
    ))
}

fn folder(home: &Path, kind: &str) -> PathBuf {
    match kind {
        "engine" => home::engine(home),
        "voices" => home::voices(home),
        "ffmpeg" => home::ffmpeg(home),
        _ => home::cache(home),
    }
}

fn describe(kind: &str) -> &'static str {
    match kind {
        "engine" => "Text to speech engine jars",
        "voices" => "Downloaded voices",
        "ffmpeg" => "FFmpeg, when the system has none",
        _ => "Rendered samples and other things that can be rebuilt",
    }
}

/// The bytes of the files under a folder
pub fn size(path: &Path) -> u64 {
    let Ok(read) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0;
    for entry in read.flatten() {
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.is_dir() {
            total += size(&entry.path());
        } else if meta.is_file() {
            total += meta.len();
        }
    }
    total
}

/// Delete a folder and everything in it, reporting the files that could not go
pub fn delete(path: &Path) -> Result<()> {
    if !path.is_dir() {
        return Ok(());
    }
    let mut stuck: Vec<PathBuf> = Vec::new();
    let mut reason = String::new();
    fn walk(path: &Path, stuck: &mut Vec<PathBuf>, reason: &mut String) {
        if let Ok(read) = std::fs::read_dir(path) {
            for entry in read.flatten() {
                let p = entry.path();
                let is_dir = std::fs::symlink_metadata(&p)
                    .map(|m| m.is_dir())
                    .unwrap_or(false);
                if is_dir {
                    walk(&p, stuck, reason);
                } else if let Err(e) = std::fs::remove_file(&p) {
                    if stuck.is_empty() {
                        *reason = e.to_string();
                    }
                    stuck.push(p);
                }
            }
        }
        // a folder that still holds a stuck file cannot go either, which is not worth reporting again
        let _ = std::fs::remove_dir(path);
    }
    walk(path, &mut stuck, &mut reason);
    if !stuck.is_empty() {
        return Err(AudioError::new(
            IO,
            format!(
                "Could not delete {} file{} in {} (first: {}, {reason}). They are probably in use. The rest was deleted. Stop BoxLang and run the clean again.",
                stuck.len(),
                if stuck.len() == 1 { "" } else { "s" },
                path.display(),
                stuck[0].display()
            ),
        ));
    }
    Ok(())
}
