//! The errors of the module. Every error carries one of the exception types the JVM backend throws (`AudioException`), so a script
//! catches the same type on both runtimes.

use std::fmt;

/// An argument is out of range or of the wrong kind
pub const INVALID_ARGUMENT: &str = "bxaudio.invalidArgument";
/// A file to read does not exist
pub const FILE_NOT_FOUND: &str = "bxaudio.fileNotFound";
/// Reading or writing failed
pub const IO: &str = "bxaudio.io";
/// The format is not one the module reads or writes
pub const UNSUPPORTED_FORMAT: &str = "bxaudio.unsupportedFormat";
/// The file is broken
pub const CORRUPT_AUDIO: &str = "bxaudio.corruptAudio";
/// The audio does not fit in memory
pub const TOO_LARGE: &str = "bxaudio.tooLarge";
/// FFmpeg is needed and was not found
pub const FFMPEG_MISSING: &str = "bxaudio.ffmpegMissing";
/// FFmpeg ran and failed
pub const FFMPEG_FAILED: &str = "bxaudio.ffmpegFailed";
/// The speech engine is not installed
pub const ENGINE_NOT_INSTALLED: &str = "bxaudio.engineNotInstalled";
/// The voice is not installed
pub const VOICE_NOT_INSTALLED: &str = "bxaudio.voiceNotInstalled";
/// No voice has that name
pub const VOICE_NOT_FOUND: &str = "bxaudio.voiceNotFound";
/// The voice could not say the text
pub const SPEECH_FAILED: &str = "bxaudio.speechFailed";
/// A download failed
pub const DOWNLOAD_FAILED: &str = "bxaudio.downloadFailed";
/// Something the module ships is missing or unreadable
pub const INTERNAL: &str = "bxaudio.internal";
/// The feature needs the JVM, or a capability MatchBox does not offer yet
pub const NOT_SUPPORTED: &str = "bxaudio.notSupported";

/// An error with the exception type a script catches
#[derive(Debug, Clone, PartialEq)]
pub struct AudioError {
    /// The exception type, one of the constants of this module
    pub kind: &'static str,
    /// The message
    pub message: String,
}

impl AudioError {
    /// A new error of a type
    pub fn new(kind: &'static str, message: impl Into<String>) -> Self {
        AudioError {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AudioError {}

/// The result of an operation of this module
pub type Result<T> = std::result::Result<T, AudioError>;

/// An error of a type, as an `Err`
pub fn err<T>(kind: &'static str, message: impl Into<String>) -> Result<T> {
    Err(AudioError::new(kind, message))
}

/// An invalid argument error, as an `Err`
pub fn invalid<T>(message: impl Into<String>) -> Result<T> {
    err(INVALID_ARGUMENT, message)
}

/// The error of a function that cannot work on MatchBox, with the reason
pub fn jvm_only<T>(function: &str, reason: &str) -> Result<T> {
    err(
        NOT_SUPPORTED,
        format!("{function} is not available on MatchBox: {reason}"),
    )
}
