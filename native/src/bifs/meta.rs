//! Tags of files: audioTags

use super::music::to_double;
use crate::error::{AudioError, FILE_NOT_FOUND, INVALID_ARGUMENT, IO, Result, TOO_LARGE, invalid};
use crate::host::{Args, V};
use crate::tags::{self, Chapter, Cover, TEXT_KEYS, TagSet};

bifs! {
    table;
    "audioTags(path!, tags)" => audio_tags,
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
