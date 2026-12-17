//! Reading and writing audio files by format, a port of the JVM `AudioFiles`: WAV, MP3 and FLAC are handled in the plugin, the other
//! formats (OGG, Opus, AAC, M4A and the video containers) through FFmpeg when it is installed.

use crate::buffer::AudioBuffer;
use crate::codec::{flac, mp3, wav};
use crate::error::{AudioError, INVALID_ARGUMENT, IO, Result, UNSUPPORTED_FORMAT, err};
use crate::ffmpeg;
use std::path::{Path, PathBuf};

const FFMPEG_READABLE: [&str; 27] = [
    ".ogg", ".oga", ".opus", ".m4a", ".mp4", ".m4v", ".mov", ".mkv", ".webm", ".avi", ".aac",
    ".wma", ".wmv", ".aiff", ".aif", ".aifc", ".ac3", ".amr", ".3gp", ".flv", ".mpg", ".mpeg",
    ".ts", ".caf", ".mka", ".wv", ".ape",
];

/// The formats `audioEncode` writes
pub const FORMATS: [&str; 7] = ["wav", "mp3", "flac", "ogg", "opus", "m4a", "aac"];

/// The lower case extension with its dot, or empty
pub fn extension(name: &str) -> String {
    let file = Path::new(name)
        .file_name()
        .map(|f| f.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match file.rfind('.') {
        Some(dot) => file[dot..].to_string(),
        None => String::new(),
    }
}

fn looks_like_ffmpeg_container(b: &[u8]) -> bool {
    if b.len() < 12 {
        return false;
    }
    b.starts_with(b"OggS")
        || b.starts_with(b"FORM")
        || b.starts_with(b"caff")
        || b.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])
        || &b[4..8] == b"ftyp"
        || b.starts_with(&[0x30, 0x26, 0xb2, 0x75])
}

/// Fail for an extension the module cannot write
pub fn check_writable(path: &Path) -> Result<()> {
    let ext = extension(&path.to_string_lossy());
    match ext.as_str() {
        "" | ".wav" | ".wave" | ".mp3" | ".flac" | ".ogg" | ".oga" | ".opus" | ".m4a" | ".mp4"
        | ".aac" => Ok(()),
        _ => err(
            UNSUPPORTED_FORMAT,
            format!("Cannot write [{ext}] files. Use .wav, .mp3, .flac, .ogg, .opus, .m4a or .aac"),
        ),
    }
}

/// Write a file through a temporary file and a rename, so a reader never sees half of it
pub fn atomically(target: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let dir = target
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let name = target
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = dir.join(format!(".bxaudio-{:08x}-{name}", random_u32()));
    let result = write(&temp).and_then(|_| {
        std::fs::rename(&temp, target).map_err(|e| {
            AudioError::new(
                IO,
                format!("Could not write audio file [{}]: {e}", target.display()),
            )
        })
    });
    let _ = std::fs::remove_file(&temp);
    result
}

/// A random number for temporary names
pub fn random_u32() -> u32 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    h.finish() as u32
}

/// Read an audio file
pub fn read(path: &Path) -> Result<AudioBuffer> {
    let io = |e: std::io::Error| {
        AudioError::new(
            IO,
            format!("Could not read audio file [{}]: {e}", path.display()),
        )
    };
    let mut head = [0u8; 12];
    let starts_like_wav = {
        use std::io::Read;
        std::fs::File::open(path)
            .and_then(|mut f| f.read_exact(&mut head))
            .is_ok()
            && wav::is_wav(&head)
    };
    if starts_like_wav {
        // read from the file a block at a time, so a long WAV is held once, as samples
        return wav::read_file(path).map_err(io)?;
    }
    let bytes = std::fs::read(path).map_err(io)?;
    let name = path
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    decode_bytes(&bytes, &name, Some(path))
}

/// Decode the bytes of an audio file; the hint is a file name or format used when the bytes do not say
pub fn decode(bytes: &[u8], hint: &str) -> Result<AudioBuffer> {
    decode_bytes(bytes, hint, None)
}

fn decode_bytes(bytes: &[u8], name: &str, on_disk: Option<&Path>) -> Result<AudioBuffer> {
    let bytes = without_id3_before_flac(bytes);
    if wav::is_wav(bytes) {
        return wav::decode(bytes);
    }
    if mp3::looks_like_mp3(bytes) {
        return mp3::decode(bytes);
    }
    if flac::looks_like_flac(bytes) {
        return flac::decode(bytes);
    }
    let label = if name.is_empty() {
        "the data".to_string()
    } else {
        name.to_string()
    };
    let ext = extension(name);
    if !FFMPEG_READABLE.contains(&ext.as_str()) && !looks_like_ffmpeg_container(bytes) {
        return err(
            UNSUPPORTED_FORMAT,
            format!(
                "[{label}] is not an audio file this module can read: it is not WAV, MP3 or FLAC, and it is not a container FFmpeg is asked to read"
            ),
        );
    }
    let ff = ffmpeg::require(&format!(
        "Reading [{label}], which is not WAV, MP3 or FLAC,"
    ))?;
    if let Some(path) = on_disk {
        return ff.decode(path);
    }
    let temp = std::env::temp_dir().join(format!("bxaudio-decode-{:08x}.bin", random_u32()));
    std::fs::write(&temp, bytes)
        .map_err(|e| AudioError::new(IO, format!("Could not decode the audio: {e}")))?;
    let result = ff.decode(&temp);
    let _ = std::fs::remove_file(&temp);
    result
}

fn without_id3_before_flac(bytes: &[u8]) -> &[u8] {
    if bytes.len() > 14 && &bytes[0..3] == b"ID3" {
        let size = ((bytes[6] as usize & 0x7F) << 21)
            | ((bytes[7] as usize & 0x7F) << 14)
            | ((bytes[8] as usize & 0x7F) << 7)
            | (bytes[9] as usize & 0x7F);
        let at = 10 + size;
        if at + 4 <= bytes.len() && &bytes[at..at + 4] == b"fLaC" {
            return &bytes[at..];
        }
    }
    bytes
}

/// Write an audio file in the format its extension names
pub fn write(audio: &AudioBuffer, path: &Path, bit_depth: i64, bitrate: i64) -> Result<()> {
    let ext = extension(&path.to_string_lossy());
    check_writable(path)?;
    atomically(path, |temp| {
        let bytes = match ext.as_str() {
            "" | ".wav" | ".wave" => wav::encode(audio, bit_depth)?,
            ".mp3" => mp3::encode(audio, bitrate)?,
            ".flac" => flac::encode(audio, flac_depth(bit_depth)?)?,
            _ => {
                return ffmpeg::require(&format!("Writing {ext} files"))?
                    .encode(audio, temp, bitrate);
            }
        };
        std::fs::write(temp, bytes).map_err(|e| {
            AudioError::new(
                IO,
                format!("Could not write audio file [{}]: {e}", path.display()),
            )
        })
    })
}

/// The canonical name of a format or extension, or `None`
pub fn format_name(format: &str) -> Option<&'static str> {
    let mut f = format.trim().to_lowercase();
    if let Some(rest) = f.strip_prefix('.') {
        f = rest.to_string();
    }
    if f == "wave" {
        f = "wav".into();
    }
    FORMATS.iter().copied().find(|x| *x == f)
}

/// The MIME type of a format
pub fn mime_type(format: &str) -> &'static str {
    match format_name(format) {
        None => "application/octet-stream",
        Some("wav") => "audio/wav",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("ogg") | Some("opus") => "audio/ogg",
        Some("m4a") => "audio/mp4",
        Some(_) => "audio/aac",
    }
}

/// Encode a buffer to the bytes of a file of a format
pub fn encode(audio: &AudioBuffer, format: &str, bit_depth: i64, bitrate: i64) -> Result<Vec<u8>> {
    let Some(f) = format_name(format) else {
        return err(
            UNSUPPORTED_FORMAT,
            format!(
                "Cannot encode [{format}]. Use one of {}",
                FORMATS.join(", ")
            ),
        );
    };
    match f {
        "wav" => return wav::encode(audio, bit_depth),
        "mp3" => return mp3::encode(audio, bitrate),
        "flac" => return flac::encode(audio, flac_depth(bit_depth)?),
        _ => {}
    }
    let ff = ffmpeg::require(&format!("Encoding {f}"))?;
    let temp = std::env::temp_dir().join(format!("bxaudio-encode-{:08x}.{f}", random_u32()));
    let result = ff.encode(audio, &temp, bitrate).and_then(|_| {
        std::fs::read(&temp)
            .map_err(|e| AudioError::new(IO, format!("Could not encode the audio: {e}")))
    });
    let _ = std::fs::remove_file(&temp);
    result
}

fn flac_depth(bit_depth: i64) -> Result<u32> {
    if bit_depth != 16 && bit_depth != 24 {
        return err(
            INVALID_ARGUMENT,
            format!("FLAC can be written with a bit depth of 16 or 24 but was {bit_depth}"),
        );
    }
    Ok(bit_depth as u32)
}
