//! Tags, markers, subtitles and sprites: audioTags, audioMarkers, audioSubtitles and audioSprite

use std::sync::Arc;

use super::music::to_double;
use crate::buffer::AudioBuffer;
use crate::error::{AudioError, FILE_NOT_FOUND, INVALID_ARGUMENT, IO, Result, TOO_LARGE, invalid};
use crate::host::{Args, V};
use crate::markers::{self, Cue, Json, Marker};
use crate::tags::{self, Chapter, Cover, TEXT_KEYS, TagSet};

bifs! {
    table;
    "audioTags(path!, tags)" => audio_tags,
    "audioMarkers(markers!, format=\"json\", path=\"\", fps=30, total=0)" => audio_markers,
    "audioSubtitles(cues!, format=\"srt\", path=\"\", offset=0)" => audio_subtitles,
    "audioSprite(sounds!, gap=0.1, path=\"\")" => audio_sprite,
}

/// The largest cover a tag can hold
const MAX_COVER: u64 = 16 * 1024 * 1024;
/// The most chapters a file can have
const MAX_CHAPTERS: usize = 255;

fn audio_tags(a: &Args) -> Result<V> {
    let path = a.path(&a.string(0, "path")?)?;
    if !path.is_file() {
        return Err(AudioError::new(
            FILE_NOT_FOUND,
            format!("The audio file [{}] does not exist", path.display()),
        ));
    }
    let shown = path.to_string_lossy().into_owned();
    if let Some(edit) = a.opt_map(1, "tags")? {
        let outcome = tags::write(&path, &to_tag_set(a, &edit)?)?;
        let names = |list: Vec<String>| V::Arr(list.into_iter().map(V::Str).collect());
        return Ok(V::map([
            ("path", V::Str(shown)),
            ("format", V::Str(outcome.format)),
            ("written", names(outcome.written)),
            ("ignored", names(outcome.ignored)),
        ]));
    }
    let (format, found) = tags::read(&path)?;
    let mut result = vec![("format".to_string(), V::Str(format))];
    for key in TEXT_KEYS {
        result.push((key.to_string(), V::s(found.get(key).unwrap_or(""))));
    }
    result.push((
        "cover".into(),
        match found.cover {
            None => V::Null,
            Some(c) => V::map([
                ("mimeType", V::Str(c.mime)),
                ("size", V::Int(c.data.len() as i64)),
                ("data", V::Bin(c.data)),
            ]),
        },
    ));
    let chapters = found
        .chapters
        .unwrap_or_default()
        .into_iter()
        .map(|c| {
            V::map([
                ("start", V::Num(c.start)),
                ("end", c.end.map(V::Num).unwrap_or(V::Null)),
                ("title", V::Str(c.title)),
            ])
        })
        .collect();
    result.push(("chapters".into(), V::Arr(chapters)));
    Ok(V::Map(result))
}

fn to_tag_set(a: &Args, edit: &[(String, V)]) -> Result<TagSet> {
    let mut set = TagSet::default();
    for (name, value) in edit {
        if name.eq_ignore_ascii_case("cover") {
            set.cover_touched = true;
            set.cover = cover(a, value)?;
        } else if name.eq_ignore_ascii_case("chapters") {
            set.chapters = Some(chapters(value)?);
        } else {
            let Some(known) = TEXT_KEYS.iter().find(|k| k.eq_ignore_ascii_case(name)) else {
                return invalid(format!(
                    "Unknown tag [{name}]. Use {}, cover or chapters",
                    TEXT_KEYS.join(", ")
                ));
            };
            let text = match value {
                V::Null => None,
                other => Some(other.as_text().unwrap_or_else(|| other.describe())),
            };
            set.put(known, text);
        }
    }
    Ok(set)
}

fn cover(a: &Args, value: &V) -> Result<Option<Cover>> {
    let data = match value {
        V::Null => return Ok(None),
        V::Str(s) if s.trim().is_empty() => return Ok(None),
        V::Bin(bytes) => bytes.clone(),
        V::Str(path) => read_picture(&a.path(path)?)?,
        V::Map(_) => match (value.get("data"), value.get("path")) {
            (Some(V::Bin(bytes)), _) => bytes.clone(),
            (_, Some(file)) if !file.is_null() => {
                read_picture(&a.path(&file.as_text().unwrap_or_else(|| file.describe()))?)?
            }
            _ => return invalid("A cover struct needs data (binary) or path"),
        },
        _ => return invalid("The cover must be a path, binary data or a struct with data or path"),
    };
    if data.len() as u64 > MAX_COVER {
        return Err(AudioError::new(
            TOO_LARGE,
            format!(
                "The cover is {} bytes, which is more than the 16 MB a tag can hold",
                data.len()
            ),
        ));
    }
    Ok(Some(Cover {
        mime: tags::image_type(&data)?.to_string(),
        data,
    }))
}

fn read_picture(file: &std::path::Path) -> Result<Vec<u8>> {
    let meta = std::fs::metadata(file).ok().filter(|m| m.is_file());
    let Some(meta) = meta else {
        return Err(AudioError::new(
            FILE_NOT_FOUND,
            format!("The cover picture [{}] does not exist", file.display()),
        ));
    };
    if meta.len() > MAX_COVER {
        return Err(AudioError::new(
            TOO_LARGE,
            format!(
                "The cover [{}] is larger than the 16 MB a tag can hold",
                file.display()
            ),
        ));
    }
    std::fs::read(file).map_err(|e| {
        AudioError::new(
            IO,
            format!("Could not read the cover [{}]: {e}", file.display()),
        )
    })
}

fn chapters(value: &V) -> Result<Vec<Chapter>> {
    let list = match value {
        V::Null => return Ok(Vec::new()),
        V::Arr(list) => list,
        _ => {
            return invalid(
                "chapters must be an array of structs such as { start: 0, title: \"Intro\" }",
            );
        }
    };
    if list.len() > MAX_CHAPTERS {
        return Err(AudioError::new(
            INVALID_ARGUMENT,
            format!(
                "A file can have at most {MAX_CHAPTERS} chapters but {} were given",
                list.len()
            ),
        ));
    }
    let mut result = Vec::new();
    for entry in list {
        if !matches!(entry, V::Map(_)) {
            return invalid("Each chapter must be a struct such as { start: 0, title: \"Intro\" }");
        }
        let present = |k: &str| entry.get(k).filter(|v| !v.is_null());
        let Some(start) = present("start").or_else(|| present("time")) else {
            return invalid("Each chapter needs a start in seconds");
        };
        let from = to_double(Some(start), "the chapter start")?;
        let end = match present("end") {
            None => None,
            Some(e) => Some(to_double(Some(e), "the chapter end")?),
        };
        if from < 0.0 || end.is_some_and(|e| e < from) {
            return invalid(format!(
                "A chapter starts at zero or later and ends after it starts, this one starts at {}",
                crate::jfmt::d(from)
            ));
        }
        let title = present("title")
            .or_else(|| present("label"))
            .map(|t| t.as_text().unwrap_or_else(|| t.describe()))
            .unwrap_or_default();
        result.push(Chapter {
            start: from,
            end,
            title,
        });
    }
    result.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(result)
}

/// The text of a value, as `String.valueOf`
fn text_of(v: &V) -> String {
    match v {
        V::Null => "null".into(),
        other => other.as_text().unwrap_or_else(|| other.describe()),
    }
}

/// Write text to a file, creating its folder
fn write_text(a: &Args, file: &str, text: &str) -> Result<()> {
    let fail = |e: std::io::Error| AudioError::new(IO, format!("Could not write [{file}]: {e}"));
    let target = a.path(file)?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(fail)?;
    }
    std::fs::write(&target, text).map_err(fail)
}

fn audio_markers(a: &Args) -> Result<V> {
    let mut list = Vec::new();
    for entry in a.array(0, "markers")? {
        let time = entry.get("time").filter(|v| !v.is_null());
        let (V::Map(_), Some(time)) = (&entry, time) else {
            return invalid(
                "Each marker must be a struct with a time in seconds and a label, such as { time: 12.5, label: \"Chorus\" }",
            );
        };
        let duration = match entry.get("duration").filter(|v| !v.is_null()) {
            None => 0.0,
            Some(d) => to_double(Some(d), "the duration of a marker")?,
        };
        list.push(Marker {
            time: to_double(Some(time), "the time of a marker")?,
            label: entry.get("label").map(text_of).unwrap_or_default(),
            duration,
        });
    }
    let text = markers::format_markers(&list, &a.string(1, "format")?, a.int(3, "fps")?, a.num(4, "total")?)?;
    let file = a.string(2, "path")?;
    if !file.trim().is_empty() {
        write_text(a, &file, &text)?;
    }
    Ok(V::Str(text))
}

fn audio_subtitles(a: &Args) -> Result<V> {
    let mut list = Vec::new();
    for entry in a.array(0, "cues")? {
        let field = |k: &str| entry.get(k).filter(|v| !v.is_null());
        let (V::Map(_), Some(start), Some(end), Some(text)) = (&entry, field("start"), field("end"), field("text")) else {
            return invalid(
                "Each cue must be a struct with start, end and text, such as { start: 0, end: 2.5, text: \"Hello\" }",
            );
        };
        list.push(Cue {
            start: to_double(Some(start), "the start of a cue")?,
            end: to_double(Some(end), "the end of a cue")?,
            text: text_of(text),
        });
    }
    let text = markers::format_subtitles(&list, &a.string(1, "format")?, a.num(3, "offset")?)?;
    let file = a.string(2, "path")?;
    if !file.trim().is_empty() {
        write_text(a, &file, &text)?;
    }
    Ok(V::Str(text))
}

fn audio_sprite(a: &Args) -> Result<V> {
    let given = a.map(0, "sounds")?;
    if given.is_empty() {
        return invalid("sounds must have at least one sound");
    }
    let gap = a.num(1, "gap")?;
    let mut buffers: Vec<Arc<AudioBuffer>> = Vec::new();
    let mut sprites = Vec::new();
    let mut map = Vec::new();
    let mut clock = 0.0;
    for (name, value) in &given {
        let sound = crate::host::require_buffer(value, &format!("sounds.{name}"))?;
        if let Some(first) = buffers.first().cloned() {
            if sound.channels() != first.channels() || sound.rate() != first.rate() {
                return invalid(format!(
                    "All sounds in a sprite must have the same channels and sample rate: [{name}] is {} ch {} Hz but the first is {} ch {} Hz. Use audioChannels() and audioResample().",
                    sound.channels(),
                    sound.rate(),
                    first.channels(),
                    first.rate()
                ));
            }
            if gap > 0.0 {
                let s = AudioBuffer::silence_seconds(gap, first.channels() as i64, first.rate())?;
                clock += s.duration();
                buffers.push(Arc::new(s));
            }
        }
        let length = sound.duration();
        sprites.push((
            name.clone(),
            V::map([
                ("start", V::Num(clock)),
                ("end", V::Num(clock + length)),
                ("duration", V::Num(length)),
            ]),
        ));
        map.push((
            name.clone(),
            Json::List(vec![
                Json::Long(crate::jfmt::round(clock * 1000.0)),
                Json::Long(crate::jfmt::round(length * 1000.0)),
            ]),
        ));
        buffers.push(sound);
        clock += length;
    }
    let parts: Vec<&AudioBuffer> = buffers.iter().map(|b| &**b).collect();
    let joined = crate::dsp::concat(&parts)?;
    let mut result = Vec::new();
    let file = a.string(2, "path")?;
    let mut paths = Vec::new();
    if !file.trim().is_empty() {
        let target = a.path(&file)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                AudioError::new(
                    IO,
                    format!("Could not create the folder of [{}]: {e}", target.display()),
                )
            })?;
        }
        crate::codec::files::write(&joined, &target, 16, 0)?;
        let name = target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = match name.rfind('.') {
            Some(dot) => &name[..dot],
            None => name.as_str(),
        };
        let map_file = target.with_file_name(format!("{stem}.json"));
        let howler = Json::Object(vec![
            ("src".into(), Json::List(vec![Json::Text(name.clone())])),
            ("sprite".into(), Json::Object(map)),
        ]);
        std::fs::write(&map_file, markers::pretty(&howler) + "\n").map_err(|e| {
            AudioError::new(
                IO,
                format!("Could not write [{}]: {e}", map_file.display()),
            )
        })?;
        paths.push(("path".to_string(), V::Str(target.to_string_lossy().into_owned())));
        paths.push(("mapPath".to_string(), V::Str(map_file.to_string_lossy().into_owned())));
    }
    result.push(("audio".to_string(), V::buffer(joined)));
    result.push(("sprites".to_string(), V::Map(sprites)));
    result.extend(paths);
    Ok(V::Map(result))
}
