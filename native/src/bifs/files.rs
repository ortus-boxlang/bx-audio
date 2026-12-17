//! Files, bytes and FFmpeg: audioLoad, audioSave, audioInfo, audioEncode, audioDecode, audioFfmpeg, audioFfmpegInstall, videoInfo and
//! audioMux

use crate::codec::{files, wav};
use crate::error::{AudioError, FILE_NOT_FOUND, INVALID_ARGUMENT, IO, Result};
use crate::host::{Args, V, require_buffer};
use crate::{ffmpeg, home};
use serde_json::Value as Json;

bifs! {
    table;
    "audioLoad(path!)" => audio_load,
    "audioSave(audio!, path!, bitDepth=16, bitrate=0)" => audio_save,
    "audioInfo(source!, levels=false)" => audio_info,
    "audioEncode(audio!, format=\"wav\", bitDepth=16, bitrate=0)" => audio_encode,
    "audioDecode(data!, format=\"\")" => audio_decode,
    "audioFfmpeg()" => audio_ffmpeg,
    "audioFfmpegInstall(onProgress)" => audio_ffmpeg_install,
    "videoInfo(path!)" => video_info,
    "audioMux(video!, audio!, output!, keepOriginal=false, originalDb=-12, offset=0, bitrate=0)" => audio_mux,
    // Asked for by ModuleConfig.bx to know the native backend is loaded; the name cannot be called as a function
    "bxaudio.native()" => native_info,
}

fn native_info(_a: &Args) -> Result<V> {
    Ok(V::map([
        ("backend", V::s("matchbox")),
        ("version", V::s(env!("CARGO_PKG_VERSION"))),
    ]))
}

/// A JSON value as a BoxLang value
pub fn json(value: &Json) -> V {
    match value {
        Json::Null => V::Null,
        Json::Bool(b) => V::Bool(*b),
        Json::Number(n) => match n.as_i64() {
            Some(i) => V::Int(i),
            None => V::Num(n.as_f64().unwrap_or(0.0)),
        },
        Json::String(s) => V::Str(s.clone()),
        Json::Array(items) => V::Arr(items.iter().map(json).collect()),
        Json::Object(map) => V::Map(map.iter().map(|(k, v)| (k.clone(), json(v))).collect()),
    }
}

fn path_string(p: &std::path::Path) -> V {
    V::Str(p.to_string_lossy().into_owned())
}

fn audio_load(a: &Args) -> Result<V> {
    let path = a.path(&a.string(0, "path")?)?;
    if !path.is_file() {
        return Err(AudioError::new(
            FILE_NOT_FOUND,
            format!("The audio file [{}] does not exist", path.display()),
        ));
    }
    Ok(V::buffer(files::read(&path)?))
}

fn audio_save(a: &Args) -> Result<V> {
    let audio = match a.value(0)? {
        v @ V::Obj(crate::host::Object::Buffer(_)) => require_buffer(&v, "audio")?,
        _ => {
            return Err(AudioError::new(
                INVALID_ARGUMENT,
                "The audio argument must be an audio buffer, for example from audioLoad() or audioSilence()",
            ));
        }
    };
    let path = a.path(&a.string(1, "path")?)?;
    files::check_writable(&path)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            AudioError::new(
                IO,
                format!("Could not create the folder for [{}]: {e}", path.display()),
            )
        })?;
    }
    files::write(&audio, &path, a.int(2, "bitDepth")?, a.int(3, "bitrate")?)?;
    Ok(path_string(&path))
}

fn audio_info(a: &Args) -> Result<V> {
    let audio = match a.value(0)? {
        V::Str(text) => {
            let path = a.path(&text)?;
            if !path.is_file() {
                return Err(AudioError::new(
                    FILE_NOT_FOUND,
                    format!("The audio file [{}] does not exist", path.display()),
                ));
            }
            if !a.boolean(1, "levels")? {
                let read = wav::info_file(&path).map_err(|e| {
                    AudioError::new(
                        IO,
                        format!("Could not read audio file [{}]: {e}", path.display()),
                    )
                })?;
                if let Some(header) = read.transpose()? {
                    return Ok(V::map([
                        ("channels", V::Int(header.channels as i64)),
                        ("sampleRate", V::Int(header.sample_rate as i64)),
                        ("frames", V::Int(header.frames as i64)),
                        (
                            "seconds",
                            V::Num(header.frames as f64 / header.sample_rate as f64),
                        ),
                    ]));
                }
            }
            std::sync::Arc::new(files::read(&path)?)
        }
        v @ V::Obj(crate::host::Object::Buffer(_)) => require_buffer(&v, "source")?,
        _ => {
            return Err(AudioError::new(
                INVALID_ARGUMENT,
                "The source argument must be an audio buffer or the path of an audio file",
            ));
        }
    };
    Ok(V::map([
        ("channels", V::Int(audio.channels() as i64)),
        ("sampleRate", V::Int(audio.rate() as i64)),
        ("frames", V::Int(audio.frames() as i64)),
        ("seconds", V::Num(audio.duration())),
        ("peak", V::Num(audio.peak() as f64)),
        ("rms", V::Num(audio.rms())),
    ]))
}

fn audio_encode(a: &Args) -> Result<V> {
    let audio = a.buffer(0, "audio")?;
    Ok(V::Bin(files::encode(
        &audio,
        &a.string(1, "format")?,
        a.int(2, "bitDepth")?,
        a.int(3, "bitrate")?,
    )?))
}

fn audio_decode(a: &Args) -> Result<V> {
    match a.value(0)? {
        V::Bin(bytes) => Ok(V::buffer(files::decode(&bytes, &a.string(1, "format")?)?)),
        _ => Err(AudioError::new(
            INVALID_ARGUMENT,
            "The data argument must be binary data, for example from fileReadBinary() or audioEncode()",
        )),
    }
}

fn audio_ffmpeg(_a: &Args) -> Result<V> {
    let (found, problem) = match ffmpeg::locate() {
        Ok(found) => (found, None),
        Err(e) => (None, Some(e.message)),
    };
    let installer = ffmpeg::installer();
    let mut out = vec![
        ("available".to_string(), V::Bool(found.is_some())),
        ("platform".to_string(), V::s(installer.platform())),
        ("installable".to_string(), V::Bool(installer.is_supported())),
        ("autoInstall".to_string(), V::Bool(home::auto_install())),
        (
            "downloadSizeMB".to_string(),
            V::Num(home::megabytes(installer.download_size())),
        ),
        ("installDir".to_string(), path_string(installer.dir())),
    ];
    if let Some(problem) = problem {
        out.push(("problem".into(), V::Str(problem)));
    }
    if let Some(found) = found {
        out.push(("source".into(), V::s(found.source())));
        out.push(("path".into(), path_string(found.ffmpeg())));
        out.push(("probePath".into(), path_string(found.ffprobe())));
        out.push(("version".into(), V::s(found.version())));
        out.push((
            "encoders".into(),
            V::Arr(found.encoders()?.into_iter().map(V::Str).collect()),
        ));
    }
    Ok(V::Map(out))
}

fn audio_ffmpeg_install(_a: &Args) -> Result<V> {
    // onProgress is accepted for parity; a MatchBox plugin cannot call a BoxLang function, so no progress is reported (see native/README.md)
    let installer = ffmpeg::installer();
    installer.install(&mut |_, _, _| {})?;
    Ok(V::map([
        ("installed", V::Bool(installer.is_installed())),
        ("version", V::s(installer.version())),
        ("path", path_string(&installer.ffmpeg_path())),
        ("probePath", path_string(&installer.ffprobe_path())),
    ]))
}

fn number(value: Option<&Json>) -> V {
    V::Num(match value {
        None | Some(Json::Null) => 0.0,
        Some(Json::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Json::String(s)) => crate::synth::parse_java_double(s).unwrap_or(0.0),
        Some(other) => crate::synth::parse_java_double(&other.to_string()).unwrap_or(0.0),
    })
}

fn fps(stream: &Json) -> f64 {
    let text = stream
        .get("avg_frame_rate")
        .and_then(Json::as_str)
        .unwrap_or("0/1");
    let mut parts = text.split('/');
    let top: f64 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0.0);
    let bottom: f64 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(1.0);
    if bottom == 0.0 {
        0.0
    } else {
        crate::jfmt::round(top / bottom * 1000.0) as f64 / 1000.0
    }
}

fn video_info(a: &Args) -> Result<V> {
    let file = a.path(&a.string(0, "path")?)?;
    let tools = ffmpeg::require("Reading media information")?;
    let info = tools.probe(&file)?;
    let format = info.get("format").cloned().unwrap_or(Json::Null);
    let mut video = V::Null;
    let mut audio = V::Null;
    let mut streams = Vec::new();
    for stream in info
        .get("streams")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        streams.push(json(stream));
        let kind = stream.get("codec_type").and_then(Json::as_str);
        let field = |k: &str| stream.get(k).map(json).unwrap_or(V::Null);
        if video.is_null() && kind == Some("video") {
            video = V::map([
                ("codec", field("codec_name")),
                ("width", field("width")),
                ("height", field("height")),
                ("fps", V::Num(fps(stream))),
            ]);
        } else if audio.is_null() && kind == Some("audio") {
            let rate = match stream.get("sample_rate") {
                Some(Json::String(s)) => s.parse::<i64>().unwrap_or(0),
                Some(Json::Number(n)) => n.as_i64().unwrap_or(0),
                _ => 0,
            };
            audio = V::map([
                ("codec", field("codec_name")),
                ("channels", field("channels")),
                ("sampleRate", V::Int(rate)),
            ]);
        }
    }
    Ok(V::map([
        ("path", path_string(&file)),
        (
            "format",
            format.get("format_name").map(json).unwrap_or(V::Null),
        ),
        ("seconds", number(format.get("duration"))),
        ("bitrate", number(format.get("bit_rate"))),
        ("sizeBytes", number(format.get("size"))),
        ("video", video),
        ("audio", audio),
        ("streams", V::Arr(streams)),
    ]))
}

fn audio_mux(a: &Args) -> Result<V> {
    let out = a.path(&a.string(2, "output")?)?;
    let tools = ffmpeg::require("Adding audio to a video")?;
    let video = a.path(&a.string(0, "video")?)?;
    let audio = a.buffer(1, "audio")?;
    tools.mux(
        &video,
        &audio,
        &out,
        a.boolean(3, "keepOriginal")?,
        a.num(4, "originalDb")?,
        a.num(5, "offset")?,
        a.int(6, "bitrate")?,
    )?;
    Ok(path_string(&out))
}
