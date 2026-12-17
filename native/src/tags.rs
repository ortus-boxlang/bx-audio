//! Tags, cover art and chapters of MP3 (ID3v2), FLAC (Vorbis comments and pictures) and WAV (LIST INFO, cue and adtl) files:
//! a port of the JVM `tags` package. Reading never decodes audio; writing copies the audio bytes untouched behind the new tags,
//! through a temporary file.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::codec::files;
use crate::error::{AudioError, CORRUPT_AUDIO, INVALID_ARGUMENT, IO, Result, TOO_LARGE, UNSUPPORTED_FORMAT};
use crate::jfmt::round;

/// The text tags, in the order they are reported
pub const TEXT_KEYS: [&str; 10] = [
    "title",
    "artist",
    "album",
    "albumArtist",
    "composer",
    "genre",
    "year",
    "track",
    "disc",
    "comment",
];

/// A cover picture
#[derive(Clone, Debug)]
pub struct Cover {
    /// The MIME type, such as image/png
    pub mime: String,
    /// The bytes of the picture
    pub data: Vec<u8>,
}

/// A chapter
#[derive(Clone, Debug)]
pub struct Chapter {
    /// Start in seconds
    pub start: f64,
    /// End in seconds, when the format stores one
    pub end: Option<f64>,
    /// Title
    pub title: String,
}

/// The tags read from a file, or the edit to write
#[derive(Default, Debug)]
pub struct TagSet {
    /// Text tags by name, in insertion order; a `None` value clears the tag when writing
    pub text: Vec<(String, Option<String>)>,
    /// The cover
    pub cover: Option<Cover>,
    /// Whether the edit sets or clears the cover
    pub cover_touched: bool,
    /// The chapters, `None` when there are none or the edit leaves them alone
    pub chapters: Option<Vec<Chapter>>,
}

impl TagSet {
    /// The value of a text tag
    pub fn get(&self, key: &str) -> Option<&str> {
        self.text
            .iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.as_deref())
    }

    fn has(&self, key: &str) -> bool {
        self.text.iter().any(|(k, _)| k == key)
    }

    /// Set a text tag, replacing an earlier value
    pub fn put(&mut self, key: &str, value: Option<String>) {
        match self.text.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value,
            None => self.text.push((key.to_string(), value)),
        }
    }

    fn put_if_absent(&mut self, key: &str, value: String) {
        if !self.has(key) {
            self.text.push((key.to_string(), Some(value)));
        }
    }
}

/// What writing tags did
pub struct Outcome {
    /// mp3, flac or wav
    pub format: String,
    /// The tags written
    pub written: Vec<String>,
    /// The tags the format cannot hold
    pub ignored: Vec<String>,
}

// ---------------------------------------------------------------------------------------------------------------------------
// File access
// ---------------------------------------------------------------------------------------------------------------------------

/// Read up to `len` bytes at a position; fewer at the end of the file
fn read_at(file: &File, pos: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut f = file;
    f.seek(SeekFrom::Start(pos))?;
    let mut out = Vec::with_capacity(len.min(1 << 20));
    f.take(len as u64).read_to_end(&mut out)?;
    Ok(out)
}

fn size_of(file: &File) -> std::io::Result<u64> {
    Ok(file.metadata()?.len())
}

/// Copy the bytes of the source from a position to an end into the target
fn copy_range(source: &File, from: u64, to: u64, target: &mut File) -> std::io::Result<()> {
    if to <= from {
        return Ok(());
    }
    let mut f = source;
    f.seek(SeekFrom::Start(from))?;
    std::io::copy(&mut f.take(to - from), target)?;
    Ok(())
}

/// The failures of reading and writing, as the JVM reports them
enum Fail {
    Io(std::io::Error),
    Audio(AudioError),
}

impl From<std::io::Error> for Fail {
    fn from(e: std::io::Error) -> Self {
        Fail::Io(e)
    }
}

impl From<AudioError> for Fail {
    fn from(e: AudioError) -> Self {
        Fail::Audio(e)
    }
}

type R<T> = std::result::Result<T, Fail>;

fn fail<T>(kind: &'static str, message: impl Into<String>) -> R<T> {
    Err(Fail::Audio(AudioError::new(kind, message)))
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

// ---------------------------------------------------------------------------------------------------------------------------
// The format of a file
// ---------------------------------------------------------------------------------------------------------------------------

fn format_of(file: &File) -> R<String> {
    let head = read_at(file, 0, 12)?;
    if head.len() >= 12 {
        if &head[..4] == b"RIFF" && &head[8..12] == b"WAVE" {
            return Ok("wav".into());
        }
        if &head[..4] == b"fLaC" {
            return Ok("flac".into());
        }
        if &head[..3] == b"ID3" {
            let at = id3::parse(file)?.audio_at;
            if read_at(file, at, 4)? == b"fLaC" {
                return Ok("flac".into());
            }
            return Ok("mp3".into());
        }
        if head[0] == 0xFF && head[1] & 0xE0 == 0xE0 {
            return Ok("mp3".into());
        }
        if &head[..4] == b"OggS" || &head[4..8] == b"ftyp" {
            return fail(
                UNSUPPORTED_FORMAT,
                "Tags of OGG, Opus and M4A files are not supported yet. MP3, FLAC and WAV files are.",
            );
        }
    }
    fail(
        UNSUPPORTED_FORMAT,
        "Tags can be read and written for MP3, FLAC and WAV files, and this is none of them",
    )
}

/// Read the format and the tags of a file
pub fn read(path: &Path) -> Result<(String, TagSet)> {
    let run = || -> R<(String, TagSet)> {
        let file = File::open(path)?;
        let format = format_of(&file)?;
        let tags = match format.as_str() {
            "mp3" => id3::read(&file)?,
            "flac" => flac::read(&file)?,
            _ => wav::read(&file)?,
        };
        Ok((format, tags))
    };
    run().map_err(|f| match f {
        Fail::Io(e) => AudioError::new(
            IO,
            format!("Could not read the tags of [{}]: {e}", path.display()),
        ),
        Fail::Audio(e) => e,
    })
}

/// Write tags into a file, keeping its audio, and say which tags were written and which the format cannot hold
pub fn write(path: &Path, edit: &TagSet) -> Result<Outcome> {
    let mut format = String::new();
    files::atomically(path, |temp| {
        let run = || -> R<String> {
            let source = File::open(path)?;
            let mut target = File::create(temp)?;
            let format = format_of(&source)?;
            match format.as_str() {
                "mp3" => id3::write(&source, &mut target, edit)?,
                "flac" => flac::write(&source, &mut target, edit)?,
                _ => wav::write(&source, &mut target, edit)?,
            }
            target.flush()?;
            Ok(format)
        };
        format = run().map_err(|f| match f {
            Fail::Io(e) => AudioError::new(
                IO,
                format!("Could not write the tags of [{}]: {e}", path.display()),
            ),
            Fail::Audio(e) => e,
        })?;
        Ok(())
    })?;
    let wav = format == "wav";
    let mut written = Vec::new();
    let mut ignored = Vec::new();
    for key in TEXT_KEYS {
        if edit.has(key) {
            if wav && (key == "albumArtist" || key == "disc") {
                ignored.push(key.to_string());
            } else {
                written.push(key.to_string());
            }
        }
    }
    if edit.cover_touched {
        if wav { &mut ignored } else { &mut written }.push("cover".into());
    }
    if edit.chapters.is_some() {
        written.push("chapters".into());
    }
    Ok(Outcome {
        format,
        written,
        ignored,
    })
}

/// The MIME type of a picture, from its first bytes
pub fn image_type(b: &[u8]) -> Result<&'static str> {
    if b.len() >= 8 && b[0] == 0x89 && &b[1..4] == b"PNG" {
        return Ok("image/png");
    }
    if b.len() >= 3 && b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF {
        return Ok("image/jpeg");
    }
    if b.len() >= 6 && &b[..3] == b"GIF" {
        return Ok("image/gif");
    }
    if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return Ok("image/webp");
    }
    if b.len() >= 2 && &b[..2] == b"BM" {
        return Ok("image/bmp");
    }
    Err(AudioError::new(
        INVALID_ARGUMENT,
        "The cover must be a PNG, JPEG, GIF, WebP or BMP picture",
    ))
}

// ---------------------------------------------------------------------------------------------------------------------------
// MP3: ID3v2
// ---------------------------------------------------------------------------------------------------------------------------

mod id3 {
    use super::*;

    const MAX_TAG: u32 = 64 * 1024 * 1024;
    const FRAMES: [(&str, &str); 9] = [
        ("title", "TIT2"),
        ("artist", "TPE1"),
        ("album", "TALB"),
        ("albumArtist", "TPE2"),
        ("composer", "TCOM"),
        ("genre", "TCON"),
        ("year", "TDRC"),
        ("track", "TRCK"),
        ("disc", "TPOS"),
    ];
    const OBSOLETE: [&str; 8] = ["TDAT", "TIME", "TORY", "TRDA", "TSIZ", "IPLS", "EQUA", "RVAD"];
    const V22: [(&str, &str); 10] = [
        ("TT2", "TIT2"),
        ("TP1", "TPE1"),
        ("TAL", "TALB"),
        ("TP2", "TPE2"),
        ("TCM", "TCOM"),
        ("TCO", "TCON"),
        ("TYE", "TYER"),
        ("TRK", "TRCK"),
        ("TPA", "TPOS"),
        ("COM", "COMM"),
    ];
    const GENRES: [&str; 80] = [
        "Blues", "Classic Rock", "Country", "Dance", "Disco", "Funk", "Grunge", "Hip-Hop", "Jazz", "Metal", "New Age", "Oldies",
        "Other", "Pop", "R&B", "Rap", "Reggae", "Rock", "Techno", "Industrial", "Alternative", "Ska", "Death Metal", "Pranks",
        "Soundtrack", "Euro-Techno", "Ambient", "Trip-Hop", "Vocal", "Jazz+Funk", "Fusion", "Trance", "Classical", "Instrumental",
        "Acid", "House", "Game", "Sound Clip", "Gospel", "Noise", "AlternRock", "Bass", "Soul", "Punk", "Space", "Meditative",
        "Instrumental Pop", "Instrumental Rock", "Ethnic", "Gothic", "Darkwave", "Techno-Industrial", "Electronic", "Pop-Folk",
        "Eurodance", "Dream", "Southern Rock", "Comedy", "Cult", "Gangsta", "Top 40", "Christian Rap", "Pop/Funk", "Jungle",
        "Native American", "Cabaret", "New Wave", "Psychadelic", "Rave", "Showtunes", "Trailer", "Lo-Fi", "Tribal", "Acid Punk",
        "Acid Jazz", "Polka", "Retro", "Musical", "Rock & Roll", "Hard Rock",
    ];

    pub struct Frame {
        pub id: String,
        pub data: Vec<u8>,
    }

    pub struct Parsed {
        pub version: u8,
        pub audio_at: u64,
        pub frames: Vec<Frame>,
    }

    fn frame_id(key: &str) -> &'static str {
        FRAMES
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| *v)
            .unwrap_or("COMM")
    }

    fn syncsafe(b: &[u8], at: usize) -> u32 {
        (b[at] as u32 & 0x7F) << 21
            | (b[at + 1] as u32 & 0x7F) << 14
            | (b[at + 2] as u32 & 0x7F) << 7
            | (b[at + 3] as u32 & 0x7F)
    }

    fn deunsync(d: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(d.len());
        let mut i = 0;
        while i < d.len() {
            out.push(d[i]);
            if d[i] == 0xFF && i + 1 < d.len() && d[i + 1] == 0 {
                i += 1;
            }
            i += 1;
        }
        out
    }

    pub fn parse(file: &File) -> R<Parsed> {
        let head = read_at(file, 0, 10)?;
        if head.len() < 10 || &head[..3] != b"ID3" {
            return Ok(Parsed {
                version: 0,
                audio_at: 0,
                frames: Vec::new(),
            });
        }
        let version = head[3];
        if !(2..=4).contains(&version) {
            return fail(
                UNSUPPORTED_FORMAT,
                format!("The ID3 tag is version 2.{version}, which is not supported"),
            );
        }
        let flags = head[5];
        let size = syncsafe(&head, 6);
        if size > MAX_TAG {
            return fail(
                CORRUPT_AUDIO,
                format!("The ID3 tag claims to be {size} bytes, which is more than is believable"),
            );
        }
        let audio_at = 10 + size as u64 + if version == 4 && flags & 0x10 != 0 { 10 } else { 0 };
        let mut tag = read_at(file, 10, size as usize)?;
        if flags & 0x80 != 0 {
            tag = deunsync(&tag);
        }
        let mut pos = 0usize;
        if flags & 0x40 != 0 && tag.len() >= 4 {
            let p = if version == 4 {
                syncsafe(&tag, 0) as i64
            } else {
                4 + be32(&tag, 0) as i32 as i64
            };
            if p < 0 || p > tag.len() as i64 {
                return fail(
                    CORRUPT_AUDIO,
                    "The ID3 extended header claims a size past the end of the tag",
                );
            }
            pos = p as usize;
        }
        let frames = parse_frames(&tag, pos, tag.len(), version);
        Ok(Parsed {
            version,
            audio_at,
            frames,
        })
    }

    pub fn parse_frames(tag: &[u8], from: usize, to: usize, version: u8) -> Vec<Frame> {
        let mut frames = Vec::new();
        let header = if version == 2 { 6 } else { 10 };
        let mut pos = from;
        while pos + header <= to {
            if tag[pos] == 0 {
                break;
            }
            let (id, size, flags): (String, i64, u32) = if version == 2 {
                let id = latin1(&tag[pos..pos + 3]);
                let size = (tag[pos + 3] as i64) << 16 | (tag[pos + 4] as i64) << 8 | tag[pos + 5] as i64;
                let id = V22
                    .iter()
                    .find(|(k, _)| *k == id)
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_else(|| format!("v22:{id}"));
                (id, size, 0)
            } else {
                let id = latin1(&tag[pos..pos + 4]);
                let size = if version == 4 {
                    syncsafe(tag, pos + 4) as i64
                } else {
                    be32(tag, pos + 4) as i32 as i64
                };
                (id, size, (tag[pos + 8] as u32) << 8 | tag[pos + 9] as u32)
            };
            pos += header;
            if size < 0 || pos as i64 + size > to as i64 {
                break;
            }
            let mut data = tag[pos..pos + size as usize].to_vec();
            pos += size as usize;
            let mut skip = false;
            if version == 4 {
                skip = flags & 0x0008 != 0 || flags & 0x0004 != 0;
                if !skip && flags & 0x0040 != 0 && !data.is_empty() {
                    data.remove(0);
                }
                if !skip && flags & 0x0002 != 0 {
                    data = deunsync(&data);
                }
                if !skip && flags & 0x0001 != 0 && data.len() >= 4 {
                    data.drain(..4);
                }
            } else if version == 3 {
                skip = flags & 0x0080 != 0 || flags & 0x0040 != 0;
                if !skip && flags & 0x0020 != 0 && !data.is_empty() {
                    data.remove(0);
                }
            }
            if !skip {
                frames.push(Frame { id, data });
            }
        }
        frames
    }

    fn terminator(d: &[u8], from: usize, encoding: u8) -> usize {
        if encoding == 1 || encoding == 2 {
            let mut i = from;
            while i + 1 < d.len() {
                if d[i] == 0 && d[i + 1] == 0 {
                    return i;
                }
                i += 2;
            }
            return d.len();
        }
        (from..d.len()).find(|&i| d[i] == 0).unwrap_or(d.len())
    }

    /// UTF-16 as Java decodes it: a byte order mark picks the order, big endian otherwise
    fn utf16(b: &[u8], big_endian_default: bool, honor_bom: bool) -> String {
        let mut bytes = b;
        let mut big = big_endian_default;
        if honor_bom && bytes.len() >= 2 {
            if bytes[0] == 0xFE && bytes[1] == 0xFF {
                big = true;
                bytes = &bytes[2..];
            } else if bytes[0] == 0xFF && bytes[1] == 0xFE {
                big = false;
                bytes = &bytes[2..];
            }
        }
        let units: Vec<u16> = bytes
            .chunks(2)
            .filter(|c| c.len() == 2)
            .map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) })
            .collect();
        let mut s: String = char::decode_utf16(units).map(|r| r.unwrap_or('\u{FFFD}')).collect();
        if bytes.len() % 2 == 1 {
            s.push('\u{FFFD}');
        }
        s
    }

    fn decode(d: &[u8], from: usize, to: usize, encoding: u8) -> String {
        if to <= from {
            return String::new();
        }
        let b = &d[from..to];
        let s = match encoding {
            1 => utf16(b, true, true),
            2 => utf16(b, true, false),
            3 => String::from_utf8_lossy(b).into_owned(),
            _ => latin1(b),
        };
        let s = s.replace('\u{FEFF}', "");
        s.trim_end_matches('\0').to_string()
    }

    pub fn text(d: &[u8]) -> String {
        if d.len() < 2 {
            return String::new();
        }
        let encoding = d[0];
        let width = if encoding == 1 || encoding == 2 { 2 } else { 1 };
        let mut values = Vec::new();
        let mut pos = 1;
        while pos < d.len() {
            let end = terminator(d, pos, encoding);
            let v = decode(d, pos, end, encoding);
            if !v.is_empty() {
                values.push(v);
            }
            pos = end + width;
        }
        values.join(", ")
    }

    fn genre(raw: &str) -> String {
        let mut number: Option<&str> = None;
        let mut rest = raw;
        if let Some(inner) = raw.strip_prefix('(')
            && let Some(close) = inner.find(')')
            && close > 0
            && inner[..close].bytes().all(|b| b.is_ascii_digit())
        {
            number = Some(&inner[..close]);
            rest = &inner[close + 1..];
        } else if !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()) {
            number = Some(raw);
            rest = "";
        }
        if !rest.trim().is_empty() {
            return rest.to_string();
        }
        if let Some(n) = number {
            return match n.parse::<usize>() {
                Ok(i) if i < GENRES.len() => GENRES[i].to_string(),
                _ => raw.to_string(),
            };
        }
        raw.to_string()
    }

    fn comment(d: &[u8]) -> Option<String> {
        if d.len() < 5 {
            return None;
        }
        let encoding = d[0];
        let width = if encoding == 1 || encoding == 2 { 2 } else { 1 };
        let desc_end = terminator(d, 4, encoding);
        Some(decode(d, d.len().min(desc_end + width), d.len(), encoding))
    }

    fn comment_description(d: &[u8]) -> String {
        if d.len() < 5 {
            return String::new();
        }
        let encoding = d[0];
        decode(d, 4, terminator(d, 4, encoding), encoding)
    }

    fn picture(d: &[u8]) -> Option<(u8, String, Vec<u8>)> {
        if d.len() < 4 {
            return None;
        }
        let encoding = d[0];
        let mime_end = terminator(d, 1, 0);
        if mime_end + 2 >= d.len() {
            return None;
        }
        let mut mime = latin1(&d[1..mime_end]);
        let kind = d[mime_end + 1];
        let width = if encoding == 1 || encoding == 2 { 2 } else { 1 };
        let desc_end = terminator(d, mime_end + 2, encoding);
        let start = d.len().min(desc_end + width);
        if mime.eq_ignore_ascii_case("JPG") {
            mime = "image/jpeg".into();
        } else if mime.eq_ignore_ascii_case("PNG") {
            mime = "image/png".into();
        }
        Some((kind, mime, d[start..].to_vec()))
    }

    pub fn read(file: &File) -> R<TagSet> {
        let parsed = parse(file)?;
        let mut tags = TagSet::default();
        for f in &parsed.frames {
            match f.id.as_str() {
                "TIT2" => tags.put_if_absent("title", text(&f.data)),
                "TPE1" => tags.put_if_absent("artist", text(&f.data)),
                "TALB" => tags.put_if_absent("album", text(&f.data)),
                "TPE2" => tags.put_if_absent("albumArtist", text(&f.data)),
                "TCOM" => tags.put_if_absent("composer", text(&f.data)),
                "TCON" => tags.put_if_absent("genre", genre(&text(&f.data))),
                "TDRC" | "TYER" => tags.put_if_absent("year", text(&f.data)),
                "TRCK" => tags.put_if_absent("track", text(&f.data)),
                "TPOS" => tags.put_if_absent("disc", text(&f.data)),
                "COMM" => {
                    if comment_description(&f.data).is_empty()
                        && let Some(c) = comment(&f.data)
                    {
                        tags.put_if_absent("comment", c);
                    }
                }
                "APIC" => {
                    if let Some((kind, mime, data)) = picture(&f.data)
                        && (tags.cover.is_none() || kind == 3)
                    {
                        tags.cover = Some(Cover { mime, data });
                    }
                }
                _ => {}
            }
        }
        let chapters = chapters(&parsed);
        if !chapters.is_empty() {
            tags.chapters = Some(chapters);
        }
        Ok(tags)
    }

    fn chapters(parsed: &Parsed) -> Vec<Chapter> {
        let mut result = Vec::new();
        for f in parsed.frames.iter().filter(|f| f.id == "CHAP") {
            let d = &f.data;
            let at = terminator(d, 0, 0) + 1;
            if at + 16 > d.len() {
                continue;
            }
            let start = be32(d, at) as f64 / 1000.0;
            let end = be32(d, at + 4) as f64 / 1000.0;
            let version = if parsed.version == 3 { 3 } else { 4 };
            let title = parse_frames(d, at + 16, d.len(), version)
                .into_iter()
                .find(|s| s.id == "TIT2")
                .map(|s| text(&s.data))
                .unwrap_or_default();
            result.push(Chapter {
                start,
                end: if end > start { Some(end) } else { None },
                title,
            });
        }
        result.sort_by(|a, b| a.start.total_cmp(&b.start));
        result
    }

    fn syncsafe_bytes(n: usize) -> R<[u8; 4]> {
        if n >= 1 << 28 {
            return fail(TOO_LARGE, "The ID3 tag would be larger than 256 MB");
        }
        Ok([(n >> 21) as u8 & 0x7F, (n >> 14) as u8 & 0x7F, (n >> 7) as u8 & 0x7F, n as u8 & 0x7F])
    }

    fn frame(id: &str, data: &[u8]) -> R<Vec<u8>> {
        let mut out = Vec::with_capacity(data.len() + 10);
        out.extend_from_slice(&id.bytes().collect::<Vec<_>>());
        out.extend_from_slice(&syncsafe_bytes(data.len())?);
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(data);
        Ok(out)
    }

    fn text_frame(id: &str, value: &str) -> R<Vec<u8>> {
        let mut data = vec![3u8];
        data.extend_from_slice(value.as_bytes());
        frame(id, &data)
    }

    fn comment_frame(value: &str) -> R<Vec<u8>> {
        let mut data = vec![3u8];
        data.extend_from_slice(b"eng");
        data.push(0);
        data.extend_from_slice(value.as_bytes());
        frame("COMM", &data)
    }

    fn picture_frame(cover: &Cover) -> R<Vec<u8>> {
        let mut data = Vec::with_capacity(cover.data.len() + 32);
        data.push(0);
        data.extend(cover.mime.chars().map(|c| c as u32 as u8));
        data.extend_from_slice(&[0, 3, 0]);
        data.extend_from_slice(&cover.data);
        frame("APIC", &data)
    }

    fn chapter_frames(chapters: &[Chapter], total: f64) -> R<Vec<Vec<u8>>> {
        let mut frames = Vec::new();
        let mut ids = Vec::new();
        for (i, c) in chapters.iter().enumerate() {
            let mut end = c.end.unwrap_or_else(|| {
                chapters.get(i + 1).map(|n| n.start).unwrap_or(total)
            });
            if end < c.start {
                end = c.start;
            }
            let id = format!("chp{i}");
            let mut data = Vec::new();
            data.extend_from_slice(id.as_bytes());
            data.push(0);
            data.extend_from_slice(&(round(c.start * 1000.0) as u32).to_be_bytes());
            data.extend_from_slice(&(round(end * 1000.0) as u32).to_be_bytes());
            data.extend_from_slice(&[0xFF; 8]);
            if !c.title.is_empty() {
                data.extend_from_slice(&text_frame("TIT2", &c.title)?);
            }
            frames.push(frame("CHAP", &data)?);
            ids.push(id);
        }
        let mut toc = Vec::new();
        toc.extend_from_slice(b"toc\0");
        toc.push(0x03);
        toc.push(ids.len() as u8);
        for id in &ids {
            toc.extend_from_slice(id.as_bytes());
            toc.push(0);
        }
        frames.insert(0, frame("CTOC", &toc)?);
        Ok(frames)
    }

    fn subframes_as_24(id: &str, d: &[u8]) -> R<Vec<u8>> {
        let id_end = terminator(d, 0, 0);
        let mut head;
        if id == "CHAP" {
            head = id_end + 1 + 16;
        } else {
            if id_end + 3 > d.len() {
                return Ok(d.to_vec());
            }
            head = id_end + 3;
            let count = d[id_end + 2];
            let mut i = 0;
            while i < count && head < d.len() {
                head = terminator(d, head, 0) + 1;
                i += 1;
            }
        }
        if head > d.len() {
            return Ok(d.to_vec());
        }
        let mut out = Vec::with_capacity(d.len() + 16);
        out.extend_from_slice(&d[..head]);
        for sub in parse_frames(d, head, d.len(), 3) {
            out.extend_from_slice(&frame(&sub.id, &sub.data)?);
        }
        Ok(out)
    }

    pub fn write(source: &File, target: &mut File, edit: &TagSet) -> R<()> {
        let parsed = parse(source)?;
        let mut removed: Vec<&str> = Vec::new();
        for (key, _) in &edit.text {
            match key.as_str() {
                "comment" => removed.push("COMM"),
                "year" => removed.extend(["TDRC", "TYER"]),
                other => removed.push(frame_id(other)),
            }
        }
        let has_year = parsed.frames.iter().any(|f| f.id == "TDRC");
        let mut out: Vec<Vec<u8>> = Vec::new();
        for f in &parsed.frames {
            let mut id = f.id.as_str();
            let chapter_frame = id == "CHAP" || id == "CTOC";
            if id.starts_with("v22:")
                || OBSOLETE.contains(&id)
                || chapter_frame && edit.chapters.is_some()
                || id == "APIC" && edit.cover_touched
                || removed.contains(&id) && !(id == "COMM" && !comment_description(&f.data).is_empty())
            {
                continue;
            }
            if id == "TYER" {
                if has_year {
                    continue;
                }
                id = "TDRC";
            }
            let data = if parsed.version == 3 && chapter_frame {
                subframes_as_24(id, &f.data)?
            } else {
                f.data.clone()
            };
            out.push(frame(id, &data)?);
        }
        for (key, value) in &edit.text {
            let Some(v) = value.as_deref().filter(|v| !v.is_empty()) else {
                continue;
            };
            out.push(if key == "comment" {
                comment_frame(v)?
            } else {
                text_frame(frame_id(key), v)?
            });
        }
        if edit.cover_touched
            && let Some(cover) = &edit.cover
        {
            out.push(picture_frame(cover)?);
        }
        if let Some(chapters) = edit.chapters.as_ref().filter(|c| !c.is_empty()) {
            let needs_total = chapters[chapters.len() - 1].end.is_none();
            let total = if needs_total {
                mp3_duration(source, parsed.audio_at)?
            } else {
                0.0
            };
            out.extend(chapter_frames(chapters, total)?);
        }
        let size: usize = out.iter().map(Vec::len).sum();
        let mut tag = Vec::with_capacity(size + 10);
        if size > 0 {
            tag.extend_from_slice(&[b'I', b'D', b'3', 4, 0, 0]);
            tag.extend_from_slice(&syncsafe_bytes(size)?);
            for f in &out {
                tag.extend_from_slice(f);
            }
        }
        target.write_all(&tag)?;
        copy_range(source, parsed.audio_at, size_of(source)?, target)?;
        Ok(())
    }

    const BITRATE_V1: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const BITRATE_V2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    const RATE_V1: [u32; 3] = [44100, 48000, 32000];

    /// The length of MP3 audio in seconds, from the Xing or Info frame count, or from the bitrate of the first frame
    fn mp3_duration(file: &File, audio_at: u64) -> R<f64> {
        let b = read_at(file, audio_at, 8192)?;
        let got = b.len();
        let mut i = 0;
        while i + 4 <= got {
            if b[i] != 0xFF || b[i + 1] & 0xE0 != 0xE0 {
                i += 1;
                continue;
            }
            let version_bits = (b[i + 1] >> 3) & 3;
            let layer_bits = (b[i + 1] >> 1) & 3;
            let bitrate_idx = ((b[i + 2] >> 4) & 0xF) as usize;
            let rate_idx = ((b[i + 2] >> 2) & 3) as usize;
            if version_bits == 1 || layer_bits != 1 || bitrate_idx == 0 || bitrate_idx == 15 || rate_idx == 3 {
                i += 1;
                continue;
            }
            let v1 = version_bits == 3;
            let rate = RATE_V1[rate_idx] / if v1 { 1 } else if version_bits == 2 { 2 } else { 4 };
            let kbps = if v1 { BITRATE_V1[bitrate_idx] } else { BITRATE_V2[bitrate_idx] };
            let spf: u64 = if v1 { 1152 } else { 576 };
            let mono = (b[i + 3] >> 6) & 3 == 3;
            let xing = i + 4 + if v1 { if mono { 17 } else { 32 } } else if mono { 9 } else { 17 };
            if xing + 12 <= got {
                let tag = &b[xing..xing + 4];
                if (tag == b"Xing" || tag == b"Info") && b[xing + 7] & 1 != 0 {
                    let frames = be32(&b, xing + 8) as u64;
                    return Ok((frames * spf) as f64 / rate as f64);
                }
            }
            let size = size_of(file)?;
            let mut audio_bytes = size as i64 - (audio_at as i64 + i as i64);
            if size > 128 && read_at(file, size - 128, 3)? == b"TAG" {
                audio_bytes -= 128;
            }
            return Ok(audio_bytes as f64 * 8.0 / (kbps as f64 * 1000.0));
        }
        Ok(0.0)
    }
}

// ---------------------------------------------------------------------------------------------------------------------------
// FLAC: Vorbis comments and pictures
// ---------------------------------------------------------------------------------------------------------------------------

mod flac {
    use super::*;

    const STREAMINFO: u8 = 0;
    const PADDING: u8 = 1;
    const VORBIS_COMMENT: u8 = 4;
    const PICTURE: u8 = 6;
    const MAX_BLOCK: usize = 0xFFFFFF;

    struct Block {
        kind: u8,
        body: Vec<u8>,
    }

    struct Stream {
        start: u64,
        blocks: Vec<Block>,
        audio_at: u64,
    }

    fn scan(file: &File) -> R<Stream> {
        let start = id3::parse(file)?.audio_at;
        if read_at(file, start, 4)? != b"fLaC" {
            return fail(UNSUPPORTED_FORMAT, "Not a FLAC file");
        }
        let mut blocks = Vec::new();
        let mut pos = start + 4;
        let mut last = false;
        while !last {
            let header = read_at(file, pos, 4)?;
            if header.len() < 4 {
                return fail(CORRUPT_AUDIO, "The FLAC file ends in the middle of its metadata");
            }
            last = header[0] & 0x80 != 0;
            let kind = header[0] & 0x7F;
            let length = (header[1] as usize) << 16 | (header[2] as usize) << 8 | header[3] as usize;
            let body = read_at(file, pos + 4, length)?;
            if body.len() < length {
                return fail(CORRUPT_AUDIO, "The FLAC file ends in the middle of its metadata");
            }
            blocks.push(Block { kind, body });
            pos += 4 + length as u64;
        }
        Ok(Stream {
            start,
            blocks,
            audio_at: pos,
        })
    }

    struct Comments {
        vendor: String,
        entries: Vec<String>,
    }

    fn comments(body: &[u8]) -> Comments {
        let empty = || Comments {
            vendor: String::new(),
            entries: Vec::new(),
        };
        if body.len() < 8 {
            return empty();
        }
        let vendor_length = le32(body, 0) as i32 as i64;
        if vendor_length < 0 || 4 + vendor_length + 4 > body.len() as i64 {
            return empty();
        }
        let vl = vendor_length as usize;
        let vendor = String::from_utf8_lossy(&body[4..4 + vl]).into_owned();
        let count = le32(body, 4 + vl) as i32;
        let mut pos = 8 + vl;
        let mut entries = Vec::new();
        let mut i = 0;
        while i < count && pos + 4 <= body.len() {
            let length = le32(body, pos) as i32 as i64;
            pos += 4;
            if length < 0 || pos as i64 + length > body.len() as i64 {
                break;
            }
            entries.push(String::from_utf8_lossy(&body[pos..pos + length as usize]).into_owned());
            pos += length as usize;
            i += 1;
        }
        Comments { vendor, entries }
    }

    fn comment_block(vendor: &str, entries: &[String]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        out.extend_from_slice(vendor.as_bytes());
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for e in entries {
            out.extend_from_slice(&(e.len() as u32).to_le_bytes());
            out.extend_from_slice(e.as_bytes());
        }
        out
    }

    fn clock(seconds: f64) -> String {
        let ms = round(seconds * 1000.0);
        format!(
            "{:02}:{:02}:{:02}.{:03}",
            ms / 3_600_000,
            ms / 60_000 % 60,
            ms / 1000 % 60,
            ms % 1000
        )
    }

    fn parse_clock(text: &str) -> Option<f64> {
        let mut seconds = 0.0;
        for part in text.trim().split(':') {
            seconds = seconds * 60.0 + part.trim().parse::<f64>().ok()?;
        }
        Some(seconds)
    }

    /// The number of a CHAPTERnnn or CHAPTERnnnNAME key
    fn chapter_number(key: &str, name: bool) -> Option<&str> {
        let rest = key.strip_prefix("CHAPTER")?;
        let digits = if name { rest.strip_suffix("NAME")? } else { rest };
        (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(digits)
    }

    pub fn read(file: &File) -> R<TagSet> {
        let stream = scan(file)?;
        let mut tags = TagSet::default();
        for block in &stream.blocks {
            if block.kind == VORBIS_COMMENT {
                from_comments(&comments(&block.body), &mut tags);
            } else if block.kind == PICTURE
                && let Some(c) = picture(&block.body)
                && (tags.cover.is_none() || be32(&block.body, 0) == 3)
            {
                tags.cover = Some(c);
            }
        }
        Ok(tags)
    }

    fn from_comments(comments: &Comments, tags: &mut TagSet) {
        let mut by_key: Vec<(String, Vec<String>)> = Vec::new();
        let mut times: std::collections::BTreeMap<i32, f64> = Default::default();
        let mut names: std::collections::HashMap<i32, String> = Default::default();
        for entry in &comments.entries {
            let Some(eq) = entry.find('=').filter(|&e| e > 0) else {
                continue;
            };
            let key = entry[..eq].to_uppercase();
            let value = &entry[eq + 1..];
            if let Some(n) = chapter_number(&key, true) {
                if let Ok(n) = n.parse::<i32>() {
                    names.insert(n, value.to_string());
                }
            } else if let Some(n) = chapter_number(&key, false) {
                if let (Ok(n), Some(t)) = (n.parse::<i32>(), parse_clock(value)) {
                    times.insert(n, t);
                }
            } else {
                match by_key.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, values)) => values.push(value.to_string()),
                    None => by_key.push((key, vec![value.to_string()])),
                }
            }
        }
        let first = |keys: &[&str]| -> Option<String> {
            keys.iter().find_map(|k| {
                by_key
                    .iter()
                    .find(|(key, values)| key == k && !values.is_empty())
                    .map(|(_, values)| values.join(", "))
            })
        };
        for (name, keys) in [
            ("title", &["TITLE"][..]),
            ("artist", &["ARTIST"]),
            ("album", &["ALBUM"]),
            ("albumArtist", &["ALBUMARTIST", "ALBUM ARTIST"]),
            ("composer", &["COMPOSER"]),
            ("genre", &["GENRE"]),
            ("year", &["DATE", "YEAR"]),
            ("comment", &["COMMENT", "DESCRIPTION"]),
        ] {
            if let Some(v) = first(keys) {
                tags.put(name, Some(v));
            }
        }
        for (name, number, totals) in [
            ("track", "TRACKNUMBER", ["TRACKTOTAL", "TOTALTRACKS"]),
            ("disc", "DISCNUMBER", ["DISCTOTAL", "TOTALDISCS"]),
        ] {
            if let Some(n) = first(&[number]) {
                let total = first(&totals);
                let v = match total {
                    Some(t) if !n.contains('/') => format!("{n}/{t}"),
                    _ => n,
                };
                tags.put(name, Some(v));
            }
        }
        if !times.is_empty() {
            let mut chapters: Vec<Chapter> = times
                .iter()
                .map(|(n, t)| Chapter {
                    start: *t,
                    end: None,
                    title: names.get(n).cloned().unwrap_or_default(),
                })
                .collect();
            chapters.sort_by(|a, b| a.start.total_cmp(&b.start));
            tags.chapters = Some(chapters);
        }
    }

    fn picture(b: &[u8]) -> Option<Cover> {
        if b.len() < 32 {
            return None;
        }
        let mime_length = be32(b, 4) as i32 as i64;
        let mut at = 8usize;
        if mime_length < 0 || at as i64 + mime_length + 4 > b.len() as i64 {
            return None;
        }
        let mime = latin1(&b[at..at + mime_length as usize]);
        at += mime_length as usize;
        let desc_length = be32(b, at) as i32 as i64;
        if desc_length < 0 || at as i64 + 4 + desc_length + 16 + 4 > b.len() as i64 {
            return None;
        }
        at += 4 + desc_length as usize + 16;
        let data_length = be32(b, at) as i32 as i64;
        at += 4;
        if data_length < 0 || at as i64 + data_length > b.len() as i64 {
            return None;
        }
        Some(Cover {
            mime,
            data: b[at..at + data_length as usize].to_vec(),
        })
    }

    fn picture_block(cover: &Cover) -> Vec<u8> {
        let mut out = Vec::with_capacity(cover.data.len() + 64);
        out.extend_from_slice(&3u32.to_be_bytes());
        let mime: Vec<u8> = cover.mime.chars().map(|c| c as u32 as u8).collect();
        out.extend_from_slice(&(mime.len() as u32).to_be_bytes());
        out.extend_from_slice(&mime);
        out.extend_from_slice(&[0; 4 + 16]);
        out.extend_from_slice(&(cover.data.len() as u32).to_be_bytes());
        out.extend_from_slice(&cover.data);
        out
    }

    fn managed(tag: &str) -> &'static [&'static str] {
        match tag {
            "title" => &["TITLE"],
            "artist" => &["ARTIST"],
            "album" => &["ALBUM"],
            "albumArtist" => &["ALBUMARTIST", "ALBUM ARTIST"],
            "composer" => &["COMPOSER"],
            "genre" => &["GENRE"],
            "year" => &["DATE", "YEAR"],
            "track" => &["TRACKNUMBER", "TRACKTOTAL", "TOTALTRACKS"],
            "disc" => &["DISCNUMBER", "DISCTOTAL", "TOTALDISCS"],
            _ => &["COMMENT", "DESCRIPTION"],
        }
    }

    pub fn write(source: &File, target: &mut File, edit: &TagSet) -> R<()> {
        let stream = scan(source)?;
        let old = stream
            .blocks
            .iter()
            .find(|b| b.kind == VORBIS_COMMENT)
            .map(|b| comments(&b.body))
            .unwrap_or(Comments {
                vendor: "bx-audio".into(),
                entries: Vec::new(),
            });
        let drop: Vec<&str> = edit.text.iter().flat_map(|(k, _)| managed(k).iter().copied()).collect();
        let mut entries: Vec<String> = Vec::new();
        for entry in &old.entries {
            let key = entry.split_once('=').map(|(k, _)| k).unwrap_or(entry).to_uppercase();
            let chapter = chapter_number(&key, false).is_some() || chapter_number(&key, true).is_some();
            if drop.contains(&key.as_str()) || edit.chapters.is_some() && chapter {
                continue;
            }
            entries.push(entry.clone());
        }
        for (key, value) in &edit.text {
            let Some(v) = value.as_deref().filter(|v| !v.is_empty()) else {
                continue;
            };
            match key.as_str() {
                "title" => entries.push(format!("TITLE={v}")),
                "artist" => entries.push(format!("ARTIST={v}")),
                "album" => entries.push(format!("ALBUM={v}")),
                "albumArtist" => entries.push(format!("ALBUMARTIST={v}")),
                "composer" => entries.push(format!("COMPOSER={v}")),
                "genre" => entries.push(format!("GENRE={v}")),
                "year" => entries.push(format!("DATE={v}")),
                "comment" => entries.push(format!("COMMENT={v}")),
                "track" | "disc" => {
                    let name = if key == "track" { "TRACK" } else { "DISC" };
                    match v.split_once('/') {
                        None => entries.push(format!("{name}NUMBER={v}")),
                        Some((n, total)) => {
                            entries.push(format!("{name}NUMBER={}", n.trim()));
                            if !total.trim().is_empty() {
                                entries.push(format!("{name}TOTAL={}", total.trim()));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(chapters) = &edit.chapters {
            for (i, c) in chapters.iter().enumerate() {
                let id = format!("{:03}", i + 1);
                entries.push(format!("CHAPTER{id}={}", clock(c.start)));
                entries.push(format!("CHAPTER{id}NAME={}", c.title));
            }
        }
        let mut blocks: Vec<(u8, std::borrow::Cow<'_, [u8]>)> = Vec::new();
        for block in &stream.blocks {
            if block.kind == VORBIS_COMMENT || block.kind == PADDING || block.kind == PICTURE && edit.cover_touched {
                continue;
            }
            blocks.push((block.kind, std::borrow::Cow::Borrowed(&block.body)));
            if block.kind == STREAMINFO {
                blocks.push((VORBIS_COMMENT, comment_block(&old.vendor, &entries).into()));
            }
        }
        if edit.cover_touched
            && let Some(cover) = &edit.cover
        {
            blocks.push((PICTURE, picture_block(cover).into()));
        }
        let prefix = read_at(source, 0, stream.start as usize)?;
        target.write_all(&prefix)?;
        let mut header = b"fLaC".to_vec();
        let count = blocks.len();
        for (i, (kind, body)) in blocks.iter().enumerate() {
            if body.len() > MAX_BLOCK {
                return fail(
                    TOO_LARGE,
                    format!(
                        "A FLAC metadata block cannot be larger than 16 MB, this one is {} bytes",
                        body.len()
                    ),
                );
            }
            header.push(if i == count - 1 { 0x80 } else { 0 } | kind);
            header.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
            header.extend_from_slice(body);
        }
        target.write_all(&header)?;
        copy_range(source, stream.audio_at, size_of(source)?, target)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------------------------------------
// WAV: LIST INFO, cue points and adtl labels
// ---------------------------------------------------------------------------------------------------------------------------

mod wav {
    use super::*;

    const INFO: [(&str, &str); 8] = [
        ("title", "INAM"),
        ("artist", "IART"),
        ("album", "IPRD"),
        ("year", "ICRD"),
        ("track", "ITRK"),
        ("genre", "IGNR"),
        ("comment", "ICMT"),
        ("composer", "IMUS"),
    ];

    struct Chunk {
        at: u64,
        id: String,
        size: u64,
        form: Option<String>,
    }

    fn chunks(file: &File) -> R<Vec<Chunk>> {
        let head = read_at(file, 0, 12)?;
        if head.len() < 12 || &head[..4] != b"RIFF" || &head[8..12] != b"WAVE" {
            return fail(
                UNSUPPORTED_FORMAT,
                "Tags can be read and written for WAV files that are RIFF, this one is not",
            );
        }
        let mut result = Vec::new();
        let mut pos = 12u64;
        let length = size_of(file)?;
        while pos + 8 <= length {
            let h = read_at(file, pos, 8)?;
            let id = latin1(&h[..4]);
            let mut size = le32(&h, 4) as u64;
            if pos + 8 + size > length || size == 0xFFFFFFFF {
                size = length - pos - 8;
            }
            let form = if id == "LIST" && size >= 4 {
                Some(latin1(&read_at(file, pos + 8, 4)?))
            } else {
                None
            };
            result.push(Chunk { at: pos, id, size, form });
            pos += 8 + size + (size & 1);
        }
        Ok(result)
    }

    fn body(file: &File, c: &Chunk) -> R<Vec<u8>> {
        if c.size > 64 * 1024 * 1024 {
            return fail(
                CORRUPT_AUDIO,
                format!(
                    "The WAV chunk {} is {} bytes, which is more than is believable",
                    c.id, c.size
                ),
            );
        }
        let mut b = read_at(file, c.at + 8, c.size as usize)?;
        b.resize(c.size as usize, 0);
        Ok(b)
    }

    fn is(c: &Chunk, form: &str) -> bool {
        c.id == "LIST" && c.form.as_deref() == Some(form)
    }

    /// Windows-1252, the fallback for text that is not UTF-8
    fn cp1252(b: &[u8]) -> String {
        const HIGH: [u32; 32] = [
            0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D, 0x017D,
            0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D,
            0x017E, 0x0178,
        ];
        b.iter()
            .map(|&c| {
                if (0x80..0xA0).contains(&c) {
                    char::from_u32(HIGH[(c - 0x80) as usize]).unwrap_or('\u{FFFD}')
                } else {
                    c as char
                }
            })
            .collect()
    }

    fn text(b: &[u8]) -> String {
        match std::str::from_utf8(b) {
            Ok(s) => s.to_string(),
            Err(_) => cp1252(b),
        }
    }

    fn info(list: &[u8]) -> Vec<(String, String)> {
        let mut entries: Vec<(String, String)> = Vec::new();
        let mut pos = 4usize;
        while pos + 8 <= list.len() {
            let id = latin1(&list[pos..pos + 4]);
            let size = le32(list, pos + 4) as i32 as i64;
            pos += 8;
            if size < 0 || pos as i64 + size > list.len() as i64 {
                break;
            }
            let size = size as usize;
            let mut end = pos + size;
            while end > pos && list[end - 1] == 0 {
                end -= 1;
            }
            let value = text(&list[pos..end]);
            match entries.iter_mut().find(|(k, _)| *k == id) {
                Some(e) => e.1 = value,
                None => entries.push((id, value)),
            }
            pos += size + (size & 1);
        }
        entries
    }

    pub fn read(file: &File) -> R<TagSet> {
        let mut tags = TagSet::default();
        let mut rate = 0i32;
        let mut points: Vec<(u32, u32)> = Vec::new();
        let mut labels: Vec<(u32, String)> = Vec::new();
        for c in chunks(file)? {
            if c.id == "fmt " && c.size >= 8 {
                rate = le32(&body(file, &c)?, 4) as i32;
            } else if is(&c, "INFO") {
                let entries = info(&body(file, &c)?);
                for (name, id) in INFO {
                    if let Some((_, v)) = entries.iter().find(|(k, _)| k == id) {
                        tags.put(name, Some(v.clone()));
                    }
                }
            } else if c.id == "cue " && c.size >= 4 {
                let b = body(file, &c)?;
                let count = le32(&b, 0) as i32;
                let mut i = 0;
                while i < count && 4 + (i as usize + 1) * 24 <= b.len() {
                    let at = 4 + i as usize * 24;
                    points.push((le32(&b, at), le32(&b, at + 20)));
                    i += 1;
                }
            } else if is(&c, "adtl") {
                let b = body(file, &c)?;
                let mut pos = 4usize;
                while pos + 8 <= b.len() {
                    let id = &b[pos..pos + 4];
                    let size = le32(&b, pos + 4) as i32 as i64;
                    pos += 8;
                    if size < 0 || pos as i64 + size > b.len() as i64 {
                        break;
                    }
                    let size = size as usize;
                    if id == b"labl" && size >= 4 {
                        let mut end = pos + size;
                        while end > pos + 4 && b[end - 1] == 0 {
                            end -= 1;
                        }
                        let key = le32(&b, pos);
                        let value = text(&b[pos + 4..end]);
                        match labels.iter_mut().find(|(k, _)| *k == key) {
                            Some(e) => e.1 = value,
                            None => labels.push((key, value)),
                        }
                    }
                    pos += size + (size & 1);
                }
            }
        }
        if !points.is_empty() && rate > 0 {
            let mut chapters: Vec<Chapter> = points
                .iter()
                .map(|(id, sample)| Chapter {
                    start: *sample as f64 / rate as f64,
                    end: None,
                    title: labels
                        .iter()
                        .find(|(k, _)| k == id)
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default(),
                })
                .collect();
            chapters.sort_by(|a, b| a.start.total_cmp(&b.start));
            tags.chapters = Some(chapters);
        }
        Ok(tags)
    }

    fn chunk(out: &mut Vec<u8>, id: &[u8], body: &[u8]) {
        out.extend_from_slice(id);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        if body.len() & 1 != 0 {
            out.push(0);
        }
    }

    pub fn write(source: &File, target: &mut File, edit: &TagSet) -> R<()> {
        let chunks = chunks(source)?;
        let mut rate = 0i32;
        let mut entries: Vec<(String, String)> = Vec::new();
        for c in &chunks {
            if c.id == "fmt " && c.size >= 8 {
                rate = le32(&body(source, c)?, 4) as i32;
            } else if is(c, "INFO") {
                for (k, v) in info(&body(source, c)?) {
                    match entries.iter_mut().find(|(key, _)| *key == k) {
                        Some(e) => e.1 = v,
                        None => entries.push((k, v)),
                    }
                }
            }
        }
        let chapters = edit.chapters.as_ref().filter(|c| !c.is_empty());
        if chapters.is_some() && rate <= 0 {
            return fail(
                CORRUPT_AUDIO,
                "The WAV file has no format chunk, so the chapter times cannot be turned into samples",
            );
        }
        for (key, value) in &edit.text {
            let Some((_, id)) = INFO.iter().find(|(k, _)| k == key) else {
                continue;
            };
            match value.as_deref().filter(|v| !v.is_empty()) {
                None => entries.retain(|(k, _)| k != id),
                Some(v) => match entries.iter_mut().find(|(k, _)| k == id) {
                    Some(e) => e.1 = v.to_string(),
                    None => entries.push((id.to_string(), v.to_string())),
                },
            }
        }
        let mut tail = Vec::new();
        if !entries.is_empty() {
            let mut list = b"INFO".to_vec();
            for (id, value) in &entries {
                let mut body = value.as_bytes().to_vec();
                body.push(0);
                chunk(&mut list, id.as_bytes(), &body);
            }
            chunk(&mut tail, b"LIST", &list);
        }
        if let Some(chapters) = chapters {
            let mut cue = (chapters.len() as u32).to_le_bytes().to_vec();
            let mut adtl = b"adtl".to_vec();
            for (i, c) in chapters.iter().enumerate() {
                let sample = round(c.start * rate as f64) as u32;
                cue.extend_from_slice(&(i as u32 + 1).to_le_bytes());
                cue.extend_from_slice(&sample.to_le_bytes());
                cue.extend_from_slice(b"data");
                cue.extend_from_slice(&[0; 8]);
                cue.extend_from_slice(&sample.to_le_bytes());
                let mut label = (i as u32 + 1).to_le_bytes().to_vec();
                label.extend_from_slice(c.title.as_bytes());
                label.push(0);
                chunk(&mut adtl, b"labl", &label);
            }
            chunk(&mut tail, b"cue ", &cue);
            chunk(&mut tail, b"LIST", &adtl);
        }
        target.write_all(b"RIFF\0\0\0\0WAVE")?;
        for c in &chunks {
            let info = is(c, "INFO");
            let adtl = is(c, "adtl");
            // the INFO list is always rewritten from the merged entries, in the tail
            if info || (c.id == "cue " || adtl) && edit.chapters.is_some() {
                continue;
            }
            target.write_all(&c.id.chars().map(|ch| ch as u32 as u8).collect::<Vec<_>>())?;
            target.write_all(&(c.size as u32).to_le_bytes())?;
            copy_range(source, c.at + 8, c.at + 8 + c.size, target)?;
            if c.size & 1 != 0 {
                target.write_all(&[0])?;
            }
        }
        target.write_all(&tail)?;
        let total = target.stream_position()?;
        if total - 8 > 0xFFFFFFFF {
            return fail(TOO_LARGE, "The WAV file would be larger than 4 GB");
        }
        target.seek(SeekFrom::Start(4))?;
        target.write_all(&((total - 8) as u32).to_le_bytes())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bx-audio-tags-{}", files::random_u32()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn edit() -> TagSet {
        let mut t = TagSet::default();
        t.put("title", Some("Mine Sweeper".into()));
        t.put("artist", Some("Ortus".into()));
        t.put("track", Some("3/12".into()));
        t.put("comment", Some("ÿ unicode ✓".into()));
        t.cover_touched = true;
        t.cover = Some(Cover {
            mime: "image/png".into(),
            data: b"\x89PNG\r\n\x1a\nfake".to_vec(),
        });
        t.chapters = Some(vec![
            Chapter { start: 0.0, end: None, title: "Intro".into() },
            Chapter { start: 0.25, end: None, title: "Main".into() },
        ]);
        t
    }

    #[test]
    fn round_trips_every_format() {
        let audio = crate::buffer::AudioBuffer::mono(vec![0.1; 22050], 44100).unwrap();
        for format in ["wav", "flac", "mp3"] {
            let bytes = match format {
                "mp3" => {
                    // a hand made MPEG 1 layer 3 frame header is enough for tags
                    let mut b = vec![0xFF, 0xFB, 0x90, 0x64];
                    b.resize(4180, 0);
                    b
                }
                _ => files::encode(&audio, format, 16, 0).unwrap(),
            };
            let path = temp(&format!("a.{format}"), &bytes);
            let outcome = write(&path, &edit()).unwrap();
            assert_eq!(outcome.format, format);
            let (found, tags) = read(&path).unwrap();
            assert_eq!(found, format);
            assert_eq!(tags.get("title"), Some("Mine Sweeper"));
            assert_eq!(tags.get("artist"), Some("Ortus"));
            assert_eq!(tags.get("comment"), Some("ÿ unicode ✓"));
            assert_eq!(tags.get("track"), Some("3/12"));
            let chapters = tags.chapters.unwrap();
            assert_eq!(chapters.len(), 2);
            assert_eq!(chapters[1].title, "Main");
            assert!((chapters[1].start - 0.25).abs() < 1e-3);
            if format == "wav" {
                assert!(outcome.ignored.contains(&"cover".to_string()));
                assert!(files::read(&path).is_ok());
            } else {
                assert_eq!(tags.cover.unwrap().mime, "image/png");
            }
            if format == "flac" {
                assert_eq!(files::read(&path).unwrap().frames(), 22050);
            }
        }
    }
}
