//! The FFmpeg bridge, a port of `Ffmpeg.java`, `FfmpegSupport.java` and `FfmpegInstaller.java`. FFmpeg runs as a separate program and
//! is never linked: the module finds it (setting, BX_AUDIO_FFMPEG, the bx-audio home, the PATH) or downloads a pinned build.

use crate::buffer::AudioBuffer;
use crate::codec::wav;
use crate::error::{
    AudioError, DOWNLOAD_FAILED, FFMPEG_FAILED, FFMPEG_MISSING, FILE_NOT_FOUND, IO, Result,
    TOO_LARGE, UNSUPPORTED_FORMAT,
};
use crate::home;
use serde_json::Value as Json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

const MAX_DECODE_BYTES: u64 = 1_800_000_000;
const MANIFEST: &str = include_str!("../../src/main/resources/ffmpeg.json");

/// A located FFmpeg with its FFprobe
#[derive(Clone)]
pub struct Ffmpeg {
    ffmpeg: PathBuf,
    ffprobe: PathBuf,
    source: &'static str,
    version: String,
}

/// What a finished program left behind
pub struct Output {
    /// The exit code
    pub exit: i32,
    /// Standard output
    pub out: Vec<u8>,
    /// Standard error
    pub err: String,
}

impl Output {
    fn text(&self) -> String {
        format!("{}{}", String::from_utf8_lossy(&self.out), self.err)
    }
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Find FFmpeg, or None when there is none. A configured FFmpeg that does not run is an error.
pub fn locate() -> Result<Option<Ffmpeg>> {
    let mut configured = crate::host::setting_text("ffmpeg");
    if configured.is_empty() {
        configured = std::env::var("BX_AUDIO_FFMPEG")
            .map(|v| v.trim().to_string())
            .unwrap_or_default();
    }
    if !configured.is_empty() {
        return match from_path(Path::new(&configured), "configured") {
            Some(found) => Ok(Some(found)),
            None => Err(AudioError::new(
                FFMPEG_MISSING,
                format!(
                    "The configured FFmpeg [{configured}] was not found or does not run. Fix the ffmpeg module setting or BX_AUDIO_FFMPEG, or clear it to use the installed or system FFmpeg."
                ),
            )),
        };
    }
    let installer = installer();
    if installer.is_installed() {
        if let Some(found) = from_programs(
            &installer.ffmpeg_path(),
            &installer.ffprobe_path(),
            "installed",
        ) {
            return Ok(Some(found));
        }
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for entry in std::env::split_paths(&path) {
        let mut dir = entry.to_string_lossy().trim().to_string();
        if dir.len() > 1 && dir.starts_with('"') && dir.ends_with('"') {
            dir = dir[1..dir.len() - 1].to_string();
        }
        if dir.trim().is_empty() {
            continue;
        }
        let folder = PathBuf::from(dir);
        if let Some(found) = from_programs(
            &folder.join(exe("ffmpeg")),
            &folder.join(exe("ffprobe")),
            "system",
        ) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// The installer that keeps FFmpeg in the bx-audio home
pub fn installer() -> Installer {
    Installer::new(&home::ffmpeg(&home::home()), &platform_key())
}

fn from_path(path: &Path, source: &'static str) -> Option<Ffmpeg> {
    if path.is_dir() {
        let bin = if path.join("bin").is_dir() {
            path.join("bin")
        } else {
            path.to_path_buf()
        };
        return from_programs(&bin.join(exe("ffmpeg")), &bin.join(exe("ffprobe")), source);
    }
    let name = path
        .file_name()?
        .to_string_lossy()
        .replace("ffmpeg", "ffprobe");
    from_programs(path, &path.with_file_name(name), source)
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn from_programs(ffmpeg: &Path, ffprobe: &Path, source: &'static str) -> Option<Ffmpeg> {
    static VERIFIED: Mutex<Option<HashMap<String, Ffmpeg>>> = Mutex::new(None);
    if !is_executable(ffmpeg) || !is_executable(ffprobe) {
        return None;
    }
    let meta = std::fs::metadata(ffmpeg).ok()?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let key = format!(
        "{source}|{}|{}|{modified}|{}",
        home::absolute(ffmpeg).display(),
        meta.len(),
        home::absolute(ffprobe).display()
    );
    let mut verified = VERIFIED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = verified.get_or_insert_with(HashMap::new).get(&key) {
        return Some(known.clone());
    }
    let mut candidate = Ffmpeg {
        ffmpeg: ffmpeg.to_path_buf(),
        ffprobe: ffprobe.to_path_buf(),
        source,
        version: String::new(),
    };
    candidate.version = candidate.read_version().ok()?;
    verified
        .get_or_insert_with(HashMap::new)
        .insert(key, candidate.clone());
    Some(candidate)
}

/// FFmpeg, installing it first when allowed, or an error that says how to get it
pub fn require(why: &str) -> Result<Ffmpeg> {
    require_with(why, home::auto_install(), &mut |_, _, _| {})
}

/// [`require`] with the install choice and a progress callback
pub fn require_with(
    why: &str,
    install: bool,
    progress: &mut dyn FnMut(&str, u64, u64),
) -> Result<Ffmpeg> {
    if let Some(found) = locate()? {
        return Ok(found);
    }
    let installer = installer();
    if install && installer.is_supported() {
        installer.install(progress)?;
        if let Some(found) = locate()? {
            return Ok(found);
        }
    }
    let how = if installer.is_supported() {
        format!(
            "Run `bx-audio ffmpeg install` or audioFfmpegInstall() to download it ({} MB, kept in {}), or allow downloads with autoInstall=true.",
            crate::jfmt::d(home::megabytes(installer.download_size())),
            home::home().display()
        )
    } else {
        "There is no download for this computer, so install FFmpeg so it is on the PATH."
            .to_string()
    };
    Err(AudioError::new(
        FFMPEG_MISSING,
        format!(
            "{why} needs FFmpeg, and FFmpeg is not installed on this computer (it was not found in the bx-audio home or on the PATH). {how}"
        ),
    ))
}

/// Run a program to the end, reading both of its outputs
pub fn run(command: &[String]) -> Result<Output> {
    let child = Command::new(&command[0])
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            AudioError::new(
                FFMPEG_FAILED,
                format!("Could not start {}: {e}", command[0]),
            )
        })?;
    let output = child
        .wait_with_output()
        .map_err(|e| AudioError::new(IO, format!("Could not read the output of FFmpeg: {e}")))?;
    Ok(Output {
        exit: output.status.code().unwrap_or(-1),
        out: output.stdout,
        err: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

fn temp_file(prefix: &str, suffix: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "{prefix}{:08x}{suffix}",
        crate::codec::files::random_u32()
    ))
}

impl Ffmpeg {
    /// The ffmpeg program
    pub fn ffmpeg(&self) -> &Path {
        &self.ffmpeg
    }

    /// The ffprobe program
    pub fn ffprobe(&self) -> &Path {
        &self.ffprobe
    }

    /// configured, installed or system
    pub fn source(&self) -> &str {
        self.source
    }

    /// The version FFmpeg reports
    pub fn version(&self) -> &str {
        &self.version
    }

    fn read_version(&self) -> Result<String> {
        let out = run(&[
            self.ffmpeg.to_string_lossy().into_owned(),
            "-hide_banner".into(),
            "-version".into(),
        ])?;
        let text = out.text();
        let first = text.lines().next().unwrap_or("");
        let mut words = first.split_whitespace();
        while let Some(word) = words.next() {
            if word == "version" {
                if let Some(v) = words.next() {
                    return Ok(v.to_string());
                }
            }
        }
        Err(AudioError::new(
            FFMPEG_FAILED,
            format!("[{}] does not look like FFmpeg", self.ffmpeg.display()),
        ))
    }

    /// The audio encoders of interest this build has
    pub fn encoders(&self) -> Result<Vec<String>> {
        let all = run(&[
            self.ffmpeg.to_string_lossy().into_owned(),
            "-hide_banner".into(),
            "-encoders".into(),
        ])?
        .text();
        Ok(["libvorbis", "libopus", "aac", "libmp3lame", "flac"]
            .iter()
            .filter(|name| all.contains(&format!(" {name} ")))
            .map(|s| s.to_string())
            .collect())
    }

    fn call(&self, args: &[String]) -> Result<Output> {
        let mut command: Vec<String> = vec![
            self.ffmpeg.to_string_lossy().into_owned(),
            "-hide_banner".into(),
            "-nostdin".into(),
            "-v".into(),
            "error".into(),
        ];
        command.extend_from_slice(args);
        let result = run(&command)?;
        if result.exit != 0 {
            return Err(AudioError::new(
                FFMPEG_FAILED,
                format!("FFmpeg failed: {}", result.err.trim()),
            ));
        }
        Ok(result)
    }

    /// FFprobe's description of a file, as JSON
    pub fn probe(&self, file: &Path) -> Result<Json> {
        if !file.is_file() {
            return Err(AudioError::new(
                FILE_NOT_FOUND,
                format!("The file [{}] does not exist", file.display()),
            ));
        }
        let result = run(&[
            self.ffprobe.to_string_lossy().into_owned(),
            "-v".into(),
            "error".into(),
            "-print_format".into(),
            "json".into(),
            "-show_format".into(),
            "-show_streams".into(),
            file.to_string_lossy().into_owned(),
        ])?;
        if result.exit != 0 {
            return Err(AudioError::new(
                FFMPEG_FAILED,
                format!(
                    "FFprobe could not read [{}]: {}",
                    file.display(),
                    result.err.trim()
                ),
            ));
        }
        serde_json::from_slice(&result.out).map_err(|e| {
            AudioError::new(
                FFMPEG_FAILED,
                format!("Could not read the FFprobe output: {e}"),
            )
        })
    }

    /// Decode the first audio stream of a file
    pub fn decode(&self, file: &Path) -> Result<AudioBuffer> {
        let info = self.probe(file)?;
        let empty = vec![];
        let streams = info
            .get("streams")
            .and_then(Json::as_array)
            .unwrap_or(&empty);
        let Some(audio) = streams
            .iter()
            .find(|s| s.get("codec_type").and_then(Json::as_str) == Some("audio"))
        else {
            return Err(AudioError::new(
                UNSUPPORTED_FORMAT,
                format!("The file [{}] has no audio stream", file.display()),
            ));
        };
        let channels = audio
            .get("channels")
            .and_then(Json::as_i64)
            .unwrap_or(1)
            .clamp(1, crate::buffer::MAX_CHANNELS as i64) as usize;
        let rate: i32 = match audio.get("sample_rate") {
            Some(Json::String(s)) => s.parse().unwrap_or(0),
            Some(Json::Number(n)) => n.as_i64().unwrap_or(0) as i32,
            _ => 0,
        };
        let raw = temp_file("bxaudio-decode-", ".f32");
        let result = (|| {
            self.call(&[
                "-y".into(),
                "-i".into(),
                file.to_string_lossy().into_owned(),
                "-vn".into(),
                "-map".into(),
                "0:a:0".into(),
                "-ac".into(),
                channels.to_string(),
                "-f".into(),
                "f32le".into(),
                "-acodec".into(),
                "pcm_f32le".into(),
                raw.to_string_lossy().into_owned(),
            ])?;
            let io = |e: std::io::Error| {
                AudioError::new(
                    IO,
                    format!("Could not read the audio of [{}]: {e}", file.display()),
                )
            };
            let size = std::fs::metadata(&raw).map_err(io)?.len();
            let frames = size / 4 / channels as u64;
            if frames > i32::MAX as u64 - 16 || frames * channels as u64 * 4 > MAX_DECODE_BYTES {
                return Err(AudioError::new(
                    TOO_LARGE,
                    format!(
                        "The audio of [{}] is too long to hold in memory",
                        file.display()
                    ),
                ));
            }
            let bytes = std::fs::read(&raw).map_err(io)?;
            let frames = frames as usize;
            let mut data = vec![Vec::with_capacity(frames); channels];
            for frame in bytes.chunks_exact(4 * channels).take(frames) {
                for (ch, s) in frame.chunks_exact(4).enumerate() {
                    data[ch].push(f32::from_le_bytes([s[0], s[1], s[2], s[3]]));
                }
            }
            AudioBuffer::new(data, rate)
        })();
        let _ = std::fs::remove_file(&raw);
        result
    }

    /// Encode a buffer to a file whose extension FFmpeg writes (OGG, Opus, M4A, MP4, AAC)
    pub fn encode(&self, audio: &AudioBuffer, target: &Path, bitrate: i64) -> Result<()> {
        let ext = crate::codec::files::extension(&target.to_string_lossy());
        let rate = |default: i64| format!("{}k", if bitrate > 0 { bitrate } else { default });
        let codec: Vec<String> = match ext.as_str() {
            ".ogg" | ".oga" => {
                if bitrate > 0 {
                    vec!["-c:a".into(), "libvorbis".into(), "-b:a".into(), rate(0)]
                } else {
                    vec!["-c:a".into(), "libvorbis".into(), "-q:a".into(), "5".into()]
                }
            }
            ".opus" => vec![
                "-c:a".into(),
                "libopus".into(),
                "-b:a".into(),
                rate(128),
                "-ar".into(),
                "48000".into(),
            ],
            ".m4a" | ".mp4" => vec![
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                rate(192),
                "-movflags".into(),
                "+faststart".into(),
            ],
            ".aac" => vec![
                "-c:a".into(),
                "aac".into(),
                "-b:a".into(),
                rate(192),
                "-f".into(),
                "adts".into(),
            ],
            _ => {
                return Err(AudioError::new(
                    UNSUPPORTED_FORMAT,
                    format!(
                        "Cannot write [{ext}] files. Use .wav, .mp3, .flac, .ogg, .opus, .m4a or .aac"
                    ),
                ));
            }
        };
        let temp = temp_file("bxaudio-", ".wav");
        let io = |e: std::io::Error| {
            AudioError::new(IO, format!("Could not write [{}]: {e}", target.display()))
        };
        let result = (|| {
            std::fs::write(&temp, wav::encode(audio, 32)?).map_err(io)?;
            if let Some(parent) = home::absolute(target).parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            let mut args: Vec<String> = vec![
                "-y".into(),
                "-i".into(),
                temp.to_string_lossy().into_owned(),
                "-vn".into(),
            ];
            args.extend(codec);
            args.push(target.to_string_lossy().into_owned());
            self.call(&args).map(|_| ())
        })();
        let _ = std::fs::remove_file(&temp);
        result
    }

    /// Put a soundtrack under a video, copying the picture
    #[allow(clippy::too_many_arguments)]
    pub fn mux(
        &self,
        video: &Path,
        audio: &AudioBuffer,
        target: &Path,
        keep_original: bool,
        original_db: f64,
        offset: f64,
        bitrate: i64,
    ) -> Result<()> {
        if !video.is_file() {
            return Err(AudioError::new(
                FILE_NOT_FOUND,
                format!("The video [{}] does not exist", video.display()),
            ));
        }
        let webm = target.to_string_lossy().to_lowercase().ends_with(".webm");
        let temp = temp_file("bxaudio-", ".wav");
        let io = |e: std::io::Error| {
            AudioError::new(IO, format!("Could not write [{}]: {e}", target.display()))
        };
        let result = (|| {
            std::fs::write(&temp, wav::encode(audio, 32)?).map_err(io)?;
            let absolute = home::absolute(target);
            if let Some(parent) = absolute.parent() {
                std::fs::create_dir_all(parent).map_err(io)?;
            }
            let mut args: Vec<String> = vec![
                "-y".into(),
                "-i".into(),
                video.to_string_lossy().into_owned(),
                "-i".into(),
                temp.to_string_lossy().into_owned(),
            ];
            let delay = if offset > 0.0 {
                format!(",adelay={}:all=1", crate::jfmt::round(offset * 1000.0))
            } else {
                String::new()
            };
            let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
            if keep_original && self.has_audio(video)? {
                args.push("-filter_complex".into());
                args.push(format!(
                    "[0:a]volume={}dB[o];[1:a]anull{delay}[n];[o][n]amix=inputs=2:duration=longest:normalize=0[a]",
                    crate::jfmt::d(original_db)
                ));
                args.extend(s(&["-map", "0:v:0", "-map", "[a]"]));
            } else if offset > 0.0 {
                args.push("-filter_complex".into());
                args.push(format!("[1:a]anull{delay}[a]"));
                args.extend(s(&["-map", "0:v:0", "-map", "[a]"]));
            } else {
                args.extend(s(&["-map", "0:v:0", "-map", "1:a:0"]));
            }
            args.extend(s(&["-c:v", "copy", "-ac"]));
            args.push(audio.channels().min(2).to_string());
            if webm {
                args.extend(s(&["-c:a", "libopus", "-b:a"]));
                args.push(format!("{}k", if bitrate > 0 { bitrate } else { 160 }));
                args.extend(s(&["-ar", "48000"]));
            } else {
                args.extend(s(&["-c:a", "aac", "-b:a"]));
                args.push(format!("{}k", if bitrate > 0 { bitrate } else { 192 }));
            }
            args.push("-t".into());
            args.push(crate::jfmt::d(self.video_seconds(video)?));
            let name = absolute
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default();
            let part = absolute.with_file_name(format!(
                ".bxaudio-{:08x}-{name}",
                crate::codec::files::random_u32()
            ));
            args.push(part.to_string_lossy().into_owned());
            let done = self
                .call(&args)
                .and_then(|_| std::fs::rename(&part, target).map_err(io));
            let _ = std::fs::remove_file(&part);
            done
        })();
        let _ = std::fs::remove_file(&temp);
        result
    }

    /// Whether a file has an audio stream
    pub fn has_audio(&self, file: &Path) -> Result<bool> {
        let info = self.probe(file)?;
        Ok(info
            .get("streams")
            .and_then(Json::as_array)
            .map(|s| {
                s.iter()
                    .any(|x| x.get("codec_type").and_then(Json::as_str) == Some("audio"))
            })
            .unwrap_or(false))
    }

    fn video_seconds(&self, video: &Path) -> Result<f64> {
        let info = self.probe(video)?;
        Ok(match info.get("format").and_then(|f| f.get("duration")) {
            Some(Json::String(s)) => s.parse().unwrap_or(1e9),
            Some(Json::Number(n)) => n.as_f64().unwrap_or(1e9),
            _ => 1e9,
        })
    }
}

/// The platform name used by the download list, such as linux-amd64
pub fn platform_key() -> String {
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        "linux" => "linux",
        other => other,
    };
    let cpu = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}-{cpu}")
}

/// One pinned download
pub struct Archive {
    url: String,
    size: u64,
    sha256: String,
    /// target name to the name in the zip
    extract: Vec<(String, String)>,
}

/// Downloads a pinned FFmpeg build into the bx-audio home
pub struct Installer {
    dir: PathBuf,
    version: String,
    platform: String,
    archives: Vec<Archive>,
}

impl Installer {
    /// The installer for a platform, from the list in the module
    pub fn new(ffmpeg_dir: &Path, platform: &str) -> Installer {
        let manifest: Json = serde_json::from_str(MANIFEST).unwrap_or(Json::Null);
        let mut version = manifest
            .get("version")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        let mut archives = Vec::new();
        if let Some(entry) = manifest.get("platforms").and_then(|p| p.get(platform)) {
            if let Some(v) = entry.get("version").and_then(Json::as_str) {
                version = v.to_string();
            }
            for f in entry
                .get("archives")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
            {
                archives.push(Archive {
                    url: f
                        .get("url")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_string(),
                    size: f.get("size").and_then(Json::as_u64).unwrap_or(0),
                    sha256: f
                        .get("sha256")
                        .and_then(Json::as_str)
                        .unwrap_or("")
                        .to_string(),
                    extract: f
                        .get("extract")
                        .and_then(Json::as_object)
                        .map(|m| {
                            m.iter()
                                .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                                .collect()
                        })
                        .unwrap_or_default(),
                });
            }
        }
        Installer {
            dir: ffmpeg_dir.join(&version),
            version,
            platform: platform.to_string(),
            archives,
        }
    }

    /// The platform
    pub fn platform(&self) -> &str {
        &self.platform
    }

    /// The pinned version
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Where it installs
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Whether there is a download for this platform
    pub fn is_supported(&self) -> bool {
        !self.archives.is_empty()
    }

    /// The bytes to download
    pub fn download_size(&self) -> u64 {
        self.archives.iter().map(|a| a.size).sum()
    }

    /// The installed ffmpeg
    pub fn ffmpeg_path(&self) -> PathBuf {
        self.dir.join(self.exe("ffmpeg"))
    }

    /// The installed ffprobe
    pub fn ffprobe_path(&self) -> PathBuf {
        self.dir.join(self.exe("ffprobe"))
    }

    fn exe(&self, name: &str) -> String {
        if self.platform.starts_with("windows") {
            format!("{name}.exe")
        } else {
            name.to_string()
        }
    }

    /// Whether both programs are installed
    pub fn is_installed(&self) -> bool {
        self.is_supported() && self.ffmpeg_path().is_file() && self.ffprobe_path().is_file()
    }

    /// Download, check and unpack the programs; progress gets the program names and the bytes so far
    pub fn install(&self, progress: &mut dyn FnMut(&str, u64, u64)) -> Result<()> {
        if !self.is_supported() {
            return Err(AudioError::new(
                DOWNLOAD_FAILED,
                format!(
                    "There is no FFmpeg download for this computer ({}). Install FFmpeg yourself so it is on the PATH, or set the ffmpeg module setting or BX_AUDIO_FFMPEG to its path.",
                    self.platform
                ),
            ));
        }
        if self.is_installed() {
            return Ok(());
        }
        let downloads = self.dir.join("downloads");
        for archive in &self.archives {
            let file_name = archive.url.rsplit('/').next().unwrap_or("ffmpeg.zip");
            let zip = downloads.join(format!(
                "{}-{file_name}",
                &archive.sha256[..12.min(archive.sha256.len())]
            ));
            let name = archive
                .extract
                .iter()
                .map(|(k, _)| k.as_str())
                .collect::<Vec<_>>()
                .join(" and ");
            crate::download::download(
                &archive.url,
                &zip,
                archive.size,
                &archive.sha256,
                &mut |done, total| progress(&name, done, total),
            )?;
            self.unzip(&zip, &archive.extract)?;
            let _ = std::fs::remove_file(&zip);
        }
        let _ = std::fs::remove_dir(&downloads);
        Ok(())
    }

    fn unzip(&self, zip: &Path, wanted: &[(String, String)]) -> Result<()> {
        let io = |e: std::io::Error| AudioError::new(IO, format!("Could not install FFmpeg: {e}"));
        let file = std::fs::File::open(zip).map_err(io)?;
        let mut archive = zip::ZipArchive::new(file)
            .map_err(|e| AudioError::new(IO, format!("Could not install FFmpeg: {e}")))?;
        std::fs::create_dir_all(&self.dir).map_err(io)?;
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| AudioError::new(IO, format!("Could not install FFmpeg: {e}")))?;
            let entry_name = entry.name().to_string();
            for (target, inner) in wanted {
                if &entry_name == inner {
                    let part = self.dir.join(format!("{target}.part"));
                    let mut out = std::fs::File::create(&part).map_err(io)?;
                    std::io::copy(&mut entry, &mut out).map_err(io)?;
                    drop(out);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755))
                            .map_err(io)?;
                    }
                    std::fs::rename(&part, self.dir.join(target)).map_err(io)?;
                    break;
                }
            }
        }
        for (name, _) in wanted {
            if !self.dir.join(name).is_file() {
                return Err(AudioError::new(
                    DOWNLOAD_FAILED,
                    format!("The FFmpeg download did not contain {name}"),
                ));
            }
        }
        Ok(())
    }

    /// Delete the installed version
    pub fn remove(&self) -> Result<bool> {
        if !self.dir.is_dir() {
            return Ok(false);
        }
        std::fs::remove_dir_all(&self.dir)
            .map_err(|e| AudioError::new(IO, format!("Could not remove FFmpeg: {e}")))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn manifest_has_this_platform() {
        let installer = super::Installer::new(std::path::Path::new("/tmp/x"), "linux-amd64");
        assert!(installer.is_supported());
        assert!(installer.download_size() > 0);
    }
}
