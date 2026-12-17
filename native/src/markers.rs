//! Text formats of points in time: markers (JSON, CSV, EDL, SRT, WebVTT, FFmpeg chapters, YouTube chapters), subtitles (SRT,
//! WebVTT), timecodes and the pretty JSON Jackson writes on the JVM. Ports of `Markers`, `Subtitles` and `Timecode`.

use crate::error::{Result, invalid};
use crate::jfmt::{d, fixed, round};

/// A marker: a point in time with a label, and an optional duration
#[derive(Clone, Debug)]
pub struct Marker {
    /// Seconds
    pub time: f64,
    /// Label
    pub label: String,
    /// Seconds, 0 to last until the next marker
    pub duration: f64,
}

/// A caption
#[derive(Clone, Debug)]
pub struct Cue {
    /// Start in seconds
    pub start: f64,
    /// End in seconds
    pub end: f64,
    /// Text
    pub text: String,
}

/// The marker formats
pub const FORMATS: [&str; 7] = ["json", "csv", "edl", "srt", "vtt", "ffmetadata", "youtube"];

/// `HH:MM:SS,mmm` (SRT) or `HH:MM:SS.mmm` (WebVTT)
pub fn clock(seconds: f64, comma: bool) -> String {
    let ms = round(seconds.max(0.0) * 1000.0);
    format!(
        "{:02}:{:02}:{:02}{}{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        if comma { "," } else { "." },
        ms % 1000
    )
}

/// `HH:MM:SS:FF` at a frame rate
pub fn frames(seconds: f64, fps: i64) -> String {
    let total = round(seconds.max(0.0) * fps as f64);
    format!(
        "{:02}:{:02}:{:02}:{:02}",
        total / (3600 * fps),
        total / (60 * fps) % 60,
        total / fps % 60,
        total % fps
    )
}

/// `M:SS`, or `H:MM:SS` from an hour on
pub fn short(seconds: f64) -> String {
    let s = round(seconds.max(0.0));
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// A JSON value, written the way Jackson's pretty printer writes it
pub enum Json {
    /// A double, written as `Double.toString`
    Double(f64),
    /// A whole number
    Long(i64),
    /// Text
    Text(String),
    /// A list
    List(Vec<Json>),
    /// An object with ordered keys
    Object(Vec<(String, Json)>),
}

/// Jackson's escaping of a string
fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Pretty JSON as `JSON.std.with( PRETTY_PRINT_OUTPUT )` writes it: objects one key a line indented by two spaces, lists on
/// one line with spaces inside the brackets
pub fn pretty(value: &Json) -> String {
    let mut out = String::new();
    write(value, 0, &mut out);
    out
}

fn write(value: &Json, depth: usize, out: &mut String) {
    match value {
        Json::Double(v) => out.push_str(&d(*v)),
        Json::Long(v) => out.push_str(&v.to_string()),
        Json::Text(s) => out.push_str(&quote(s)),
        Json::List(items) => {
            if items.is_empty() {
                out.push_str("[ ]");
                return;
            }
            out.push_str("[ ");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write(item, depth, out);
            }
            out.push_str(" ]");
        }
        Json::Object(pairs) => {
            if pairs.is_empty() {
                out.push_str("{ }");
                return;
            }
            out.push('{');
            for (i, (key, item)) in pairs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&"  ".repeat(depth + 1));
                out.push_str(&quote(key));
                out.push_str(" : ");
                write(item, depth + 1, out);
            }
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
            out.push('}');
        }
    }
}

fn ffmetadata(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('=', "\\=")
        .replace(';', "\\;")
        .replace('#', "\\#")
        .replace("\r\n", "\n")
        .replace('\n', "\\\n")
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r')
}

/// Line breaks and the spaces around them become one space
fn one_line(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if is_space(c) {
            let mut j = i;
            while j < chars.len() && is_space(chars[j]) {
                j += 1;
            }
            let run = &chars[i..j];
            if run.iter().any(|&c| c == '\r' || c == '\n') {
                // a run of spaces with a line break in it becomes one space
                out.push(' ');
            } else {
                out.extend(run);
            }
            i = j;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

/// The text of a caption: no blank lines (they end a cue) and no arrows
fn cue_text(text: &str, srt: bool) -> String {
    let mut clean = String::with_capacity(text.len());
    for c in text.replace("\r\n", "\n").chars() {
        if c == '\n' && clean.ends_with('\n') {
            continue;
        }
        clean.push(c);
    }
    let clean = clean.replace("-->", "->");
    if srt {
        clean
    } else {
        clean.replace('&', "&amp;").replace('<', "&lt;")
    }
}

fn end(sorted: &[Marker], index: usize, total: f64) -> f64 {
    let m = &sorted[index];
    if m.duration > 0.0 {
        return m.time + m.duration;
    }
    for next in &sorted[index + 1..] {
        if next.time > m.time {
            return next.time;
        }
    }
    if total > m.time { total } else { m.time + 2.0 }
}

fn csv(text: &str) -> String {
    if text.contains(',') || text.contains('"') || text.contains('\n') {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// Markers as text of a format
pub fn format_markers(markers: &[Marker], format: &str, fps: i64, total: f64) -> Result<String> {
    let kind = format.to_lowercase();
    if !FORMATS.contains(&kind.as_str()) {
        return invalid(format!(
            "Unknown marker format [{format}]. Use one of {}",
            crate::jfmt::list(FORMATS)
        ));
    }
    if !(1..=120).contains(&fps) {
        return invalid(format!("fps must be between 1 and 120 but was {fps}"));
    }
    let mut sorted = markers.to_vec();
    sorted.sort_by(|a, b| a.time.total_cmp(&b.time));
    let mut out = String::new();
    match kind.as_str() {
        "json" => {
            let list = (0..sorted.len())
                .map(|i| {
                    Json::Object(vec![
                        ("time".into(), Json::Double(sorted[i].time)),
                        ("label".into(), Json::Text(sorted[i].label.clone())),
                        ("duration".into(), Json::Double(end(&sorted, i, total) - sorted[i].time)),
                    ])
                })
                .collect();
            return Ok(pretty(&Json::List(list)) + "\n");
        }
        "csv" => {
            out.push_str("time,label,duration\n");
            for (i, m) in sorted.iter().enumerate() {
                out.push_str(&format!(
                    "{},{},{}\n",
                    fixed(m.time, 3),
                    csv(&m.label),
                    fixed(end(&sorted, i, total) - m.time, 3)
                ));
            }
        }
        "edl" => {
            out.push_str("TITLE: Markers\nFCM: NON-DROP FRAME\n\n");
            for (n, m) in sorted.iter().enumerate() {
                let (start, after) = (frames(m.time, fps), frames(m.time + 1.0 / fps as f64, fps));
                out.push_str(&format!(
                    "{:03}  001      V     C        {start} {after} {start} {after}\n |C:ResolveColorBlue |M:{} |D:1\n\n",
                    n + 1,
                    one_line(&m.label).replace('|', "/")
                ));
            }
        }
        "srt" | "vtt" => {
            let srt = kind == "srt";
            if !srt {
                out.push_str("WEBVTT\n\n");
            }
            for (i, m) in sorted.iter().enumerate() {
                if srt {
                    out.push_str(&format!("{}\n", i + 1));
                }
                out.push_str(&format!(
                    "{} --> {}\n{}\n\n",
                    clock(m.time, srt),
                    clock(end(&sorted, i, total), srt),
                    cue_text(&m.label, srt)
                ));
            }
        }
        "ffmetadata" => {
            out.push_str(";FFMETADATA1\n");
            for (i, m) in sorted.iter().enumerate() {
                out.push_str(&format!(
                    "[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle={}\n",
                    round(m.time * 1000.0),
                    round(end(&sorted, i, total) * 1000.0),
                    ffmetadata(&m.label)
                ));
            }
        }
        _ => {
            for m in &sorted {
                out.push_str(&format!("{} {}\n", short(m.time), m.label));
            }
        }
    }
    Ok(out)
}

/// Captions as SRT or WebVTT, moved by an offset in seconds
pub fn format_subtitles(cues: &[Cue], format: &str, offset: f64) -> Result<String> {
    let kind = format.to_lowercase();
    if kind != "srt" && kind != "vtt" {
        return invalid(format!("Unknown subtitle format [{format}]. Use srt or vtt."));
    }
    let srt = kind == "srt";
    let mut out = String::from(if srt { "" } else { "WEBVTT\n\n" });
    for (i, cue) in cues.iter().enumerate() {
        if srt {
            out.push_str(&format!("{}\n", i + 1));
        }
        out.push_str(&format!(
            "{} --> {}\n{}\n\n",
            clock(cue.start + offset, srt),
            clock(cue.end + offset, srt),
            cue_text(&cue.text, srt)
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timecodes() {
        assert_eq!(clock(3725.4, true), "01:02:05,400");
        assert_eq!(clock(-1.0, false), "00:00:00.000");
        assert_eq!(frames(12.5, 30), "00:00:12:15");
        assert_eq!(short(1.5), "0:02");
        assert_eq!(short(3725.4), "1:02:05");
    }

    #[test]
    fn one_line_and_json() {
        assert_eq!(one_line("a \t\n \n b\nc"), "a b c");
        assert_eq!(
            pretty(&Json::Object(vec![
                ("src".into(), Json::List(vec![Json::Text("a.wav".into())])),
                ("sprite".into(), Json::Object(vec![("k".into(), Json::List(vec![Json::Long(0), Json::Long(350)]))])),
            ])),
            "{\n  \"src\" : [ \"a.wav\" ],\n  \"sprite\" : {\n    \"k\" : [ 0, 350 ]\n  }\n}"
        );
        assert_eq!(quote("a\u{1}\"\\"), "\"a\\u0001\\\"\\\\\"");
    }
}
