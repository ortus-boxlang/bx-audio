//! The bx-audio home: the folder with FFmpeg, the voices and the cache, as on the JVM (`Speech.home()` and `TtsHome`)

use crate::host;
use std::path::{Path, PathBuf};

/// The module's `home` setting, else `BX_AUDIO_HOME`, else `~/.bxaudio`
pub fn home() -> PathBuf {
    let configured = host::setting_text("home");
    if !configured.is_empty() {
        return absolute(Path::new(&configured));
    }
    if let Ok(env) = std::env::var("BX_AUDIO_HOME") {
        if !env.trim().is_empty() {
            return absolute(Path::new(env.trim()));
        }
    }
    user_home().join(".bxaudio")
}

/// The folder of the user
pub fn user_home() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// A path made absolute against the working folder
pub fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Where downloaded voices are kept
pub fn voices(home: &Path) -> PathBuf {
    home.join("voices")
}

/// Where the speech engine is kept
pub fn engine(home: &Path) -> PathBuf {
    home.join("engine")
}

/// Where FFmpeg is kept
pub fn ffmpeg(home: &Path) -> PathBuf {
    home.join("ffmpeg")
}

/// Where cached speech is kept
pub fn cache(home: &Path) -> PathBuf {
    home.join("cache")
}

/// The module's `autoInstall` setting, true unless turned off
pub fn auto_install() -> bool {
    !matches!(host::setting("autoInstall"), Some(host::V::Bool(false)))
}

/// Bytes as megabytes with one decimal, as Java's `Speech.megabytes`
pub fn megabytes(bytes: u64) -> f64 {
    crate::jfmt::round(bytes as f64 / 1_000_000.0 * 10.0) as f64 / 10.0
}
