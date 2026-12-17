//! The HTTP response that serves audio: range requests, ETag, Last-Modified, 304 and 416, a port of `HttpAudio`. It only builds
//! the status, headers and body; the web server sends them.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{AudioError, IO, Result, TOO_LARGE};

/// The largest slice of a range request
const MAX_SLICE: u64 = 16 * 1024 * 1024;
/// The largest body sent in one piece
const MAX_WHOLE: u64 = 1024 * 1024 * 1024;

/// What is served: bytes in memory or a file
pub enum Content {
    /// Bytes, with a strong ETag of their SHA-256
    Bytes { data: Vec<u8>, etag: String },
    /// A file, with a weak ETag of its size and time
    File {
        path: PathBuf,
        size: u64,
        etag: String,
        modified: i64,
    },
}

impl Content {
    /// Bytes in memory
    pub fn bytes(data: Vec<u8>) -> Content {
        let hash = Sha256::digest(&data);
        let hex: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
        Content::Bytes {
            data,
            etag: format!("\"{hex}\""),
        }
    }

    /// A file
    pub fn file(path: &Path) -> Result<Content> {
        let fail = |e: std::io::Error| {
            AudioError::new(IO, format!("Could not read [{}]: {e}", path.display()))
        };
        let meta = std::fs::metadata(path).map_err(fail)?;
        let millis = meta
            .modified()
            .map_err(fail)?
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Ok(Content::File {
            path: path.to_path_buf(),
            size: meta.len(),
            etag: format!("W/\"{:x}-{:x}\"", meta.len(), millis),
            modified: millis / 1000,
        })
    }

    fn length(&self) -> u64 {
        match self {
            Content::Bytes { data, .. } => data.len() as u64,
            Content::File { size, .. } => *size,
        }
    }

    fn etag(&self) -> &str {
        match self {
            Content::Bytes { etag, .. } | Content::File { etag, .. } => etag,
        }
    }

    /// Seconds since the epoch, for files
    fn last_modified(&self) -> Option<i64> {
        match self {
            Content::Bytes { .. } => None,
            Content::File { modified, .. } => Some(*modified),
        }
    }

    fn read(&self, first: u64, last: u64) -> Result<Vec<u8>> {
        match self {
            Content::Bytes { data, .. } => Ok(data[first as usize..=last as usize].to_vec()),
            Content::File { path, .. } => {
                use std::io::{Read, Seek, SeekFrom};
                let fail = |e: std::io::Error| {
                    AudioError::new(IO, format!("Could not read [{}]: {e}", path.display()))
                };
                let mut f = std::fs::File::open(path).map_err(fail)?;
                f.seek(SeekFrom::Start(first)).map_err(fail)?;
                let want = (last - first + 1) as usize;
                let mut out = Vec::with_capacity(want);
                f.take(want as u64).read_to_end(&mut out).map_err(fail)?;
                out.resize(want, 0);
                Ok(out)
            }
        }
    }
}

/// How to serve
pub struct Options {
    /// The MIME type
    pub content_type: String,
    /// Cache lifetime: positive caches, 0 revalidates, negative never stores
    pub max_age_seconds: i64,
    /// The file name to offer
    pub filename: String,
    /// Download instead of playing inline
    pub download: bool,
}

/// The response
pub struct Response {
    /// Status code
    pub status: i64,
    /// Status text
    pub status_text: &'static str,
    /// Headers in order
    pub headers: Vec<(String, String)>,
    /// Body
    pub body: Vec<u8>,
}

fn set(headers: &mut Vec<(String, String)>, name: &str, value: impl Into<String>) {
    let value = value.into();
    match headers.iter_mut().find(|(k, _)| k == name) {
        Some(h) => h.1 = value,
        None => headers.push((name.to_string(), value)),
    }
}

/// Answer a request for the content
pub fn respond(method: &str, request: &[(String, String)], content: &Content, options: &Options) -> Result<Response> {
    let header = |name: &str| request.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    let verb = if method.trim().is_empty() {
        "GET".to_string()
    } else {
        method.trim().to_uppercase()
    };
    let mut headers = Vec::new();
    if verb != "GET" && verb != "HEAD" {
        set(&mut headers, "Allow", "GET, HEAD");
        set(&mut headers, "Content-Length", "0");
        return Ok(Response {
            status: 405,
            status_text: "Method Not Allowed",
            headers,
            body: Vec::new(),
        });
    }
    let length = content.length();
    let etag = content.etag().to_string();
    set(&mut headers, "Content-Type", options.content_type.clone());
    set(&mut headers, "Accept-Ranges", "bytes");
    set(&mut headers, "ETag", etag.clone());
    set(&mut headers, "Cache-Control", cache_control(options.max_age_seconds));
    if let Some(m) = content.last_modified() {
        set(&mut headers, "Last-Modified", http_date(m));
    }
    if let Some(d) = disposition(options) {
        set(&mut headers, "Content-Disposition", d);
    }
    let not_modified = if let Some(none_match) = header("if-none-match") {
        matches_any(none_match, &etag, false)
    } else if let (Some(since), Some(modified)) = (header("if-modified-since"), content.last_modified()) {
        parse_date(since).is_some_and(|s| modified <= s)
    } else {
        false
    };
    if not_modified {
        headers.retain(|(k, _)| k != "Content-Type");
        return Ok(Response {
            status: 304,
            status_text: "Not Modified",
            headers,
            body: Vec::new(),
        });
    }
    let mut bounds = None;
    if let Some(range) = header("range")
        && range.trim().to_lowercase().starts_with("bytes=")
        && if_range_allows(header("if-range"), content)
    {
        let spec = range.trim()[6..].trim();
        if !spec.contains(',') {
            bounds = parse_range(spec, length);
            if bounds.is_none() {
                headers.clear();
                set(&mut headers, "Content-Range", format!("bytes */{length}"));
                set(&mut headers, "Content-Length", "0");
                return Ok(Response {
                    status: 416,
                    status_text: "Range Not Satisfiable",
                    headers,
                    body: Vec::new(),
                });
            }
        }
    }
    if let Some((first, last)) = bounds {
        let last = last.min(first + MAX_SLICE - 1);
        set(&mut headers, "Content-Range", format!("bytes {first}-{last}/{length}"));
        set(&mut headers, "Content-Length", (last - first + 1).to_string());
        let body = if verb == "HEAD" {
            Vec::new()
        } else {
            content.read(first, last)?
        };
        return Ok(Response {
            status: 206,
            status_text: "Partial Content",
            headers,
            body,
        });
    }
    if length > MAX_WHOLE && verb != "HEAD" {
        return Err(AudioError::new(
            TOO_LARGE,
            format!(
                "The file is {length} bytes, which is too large to send in one piece. Ask for it with Range requests."
            ),
        ));
    }
    set(&mut headers, "Content-Length", length.to_string());
    let body = if verb == "HEAD" || length == 0 {
        Vec::new()
    } else {
        content.read(0, length - 1)?
    };
    Ok(Response {
        status: 200,
        status_text: "OK",
        headers,
        body,
    })
}

/// `Long.parseLong`: an optional sign and decimal digits
fn parse_long(text: &str) -> Option<i64> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The first and last byte of a range spec such as `0-99`, `100-` or `-500`, or `None` when it cannot be served
pub fn parse_range(spec: &str, length: u64) -> Option<(u64, u64)> {
    let dash = spec.find('-')?;
    if length == 0 {
        return None;
    }
    let length = length as i64;
    let (from, to) = (spec[..dash].trim(), spec[dash + 1..].trim());
    if from.is_empty() {
        let n = parse_long(to)?;
        if n <= 0 {
            return None;
        }
        return Some(((length - n).max(0) as u64, (length - 1) as u64));
    }
    let first = parse_long(from)?;
    let last = if to.is_empty() {
        length - 1
    } else {
        parse_long(to)?.min(length - 1)
    };
    if first < 0 || first >= length || last < first {
        return None;
    }
    Some((first as u64, last as u64))
}

fn if_range_allows(if_range: Option<&str>, content: &Content) -> bool {
    let Some(value) = if_range.map(str::trim).filter(|v| !v.is_empty()) else {
        return true;
    };
    if value.starts_with('"') || value.starts_with("W/") {
        return matches_any(value, content.etag(), true);
    }
    match (parse_date(value), content.last_modified()) {
        (Some(date), Some(modified)) => date == modified,
        _ => false,
    }
}

/// Whether an If-None-Match or If-Range list names the ETag; strong comparison for If-Range
pub fn matches_any(header: &str, etag: &str, strong: bool) -> bool {
    let list = header.trim();
    if list == "*" {
        return true;
    }
    let etag_weak = etag.starts_with("W/");
    let bare = etag.strip_prefix("W/").unwrap_or(etag);
    list.split(',').any(|candidate| {
        let c = candidate.trim();
        let weak = c.starts_with("W/");
        let cb = c.strip_prefix("W/").unwrap_or(c);
        cb == bare && (!strong || (!weak && !etag_weak))
    })
}

fn cache_control(max_age: i64) -> String {
    if max_age > 0 {
        format!("public, max-age={max_age}")
    } else if max_age == 0 {
        "no-cache".into()
    } else {
        "no-store".into()
    }
}

fn disposition(options: &Options) -> Option<String> {
    let name: String = options
        .filename
        .chars()
        .filter(|&c| !(c.is_ascii_control() || c == '"' || c == '\\' || c == '/'))
        .collect::<String>()
        .trim()
        .to_string();
    if name.is_empty() {
        return options.download.then(|| "attachment".to_string());
    }
    let kind = if options.download { "attachment" } else { "inline" };
    // one underscore for each UTF-16 unit, as Java replaces them
    let ascii: String = name
        .chars()
        .map(|c| if (' '..='~').contains(&c) { c.to_string() } else { "_".repeat(c.len_utf16()) })
        .collect();
    let mut result = format!("{kind}; filename=\"{ascii}\"");
    if ascii != name {
        let mut encoded = String::new();
        for b in name.bytes() {
            if b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_' {
                encoded.push(b as char);
            } else {
                encoded.push_str(&format!("%{b:02X}"));
            }
        }
        result.push_str(&format!("; filename*=UTF-8''{encoded}"));
    }
    Some(result)
}

/// The format of audio bytes, from their first bytes
pub fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.len() < 12 {
        return None;
    }
    if &b[..4] == b"RIFF" && &b[8..12] == b"WAVE" {
        return Some("wav");
    }
    if &b[..4] == b"fLaC" {
        return Some("flac");
    }
    if &b[..4] == b"OggS" {
        return Some("ogg");
    }
    if &b[4..8] == b"ftyp" {
        return Some("m4a");
    }
    if &b[..3] == b"ID3" || (b[0] == 0xFF && b[1] & 0xE0 == 0xE0) {
        return Some("mp3");
    }
    None
}

const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// The date of a day number since 1970-01-01 (Howard Hinnant's civil from days)
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The day number since 1970-01-01 of a date
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// An HTTP date such as `Sun, 06 Nov 1994 08:49:37 GMT`
pub fn http_date(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let secs = seconds.rem_euclid(86_400);
    let (y, m, d) = civil(days);
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        DAYS[days.rem_euclid(7) as usize],
        d,
        MONTHS[(m - 1) as usize],
        y,
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
}

/// Seconds since the epoch of an RFC 1123 date, as `DateTimeFormatter.RFC_1123_DATE_TIME` reads it
pub fn parse_date(value: &str) -> Option<i64> {
    let mut text = value.trim();
    let mut weekday = None;
    if let Some(comma) = text.find(',') {
        weekday = Some(DAYS.iter().position(|d| *d == &text[..comma])? as i64);
        text = text[comma + 1..].trim_start_matches(' ');
    }
    let parts: Vec<&str> = text.split(' ').collect();
    if parts.len() != 5 {
        return None;
    }
    let day: i64 = (parts[0].len() <= 2 && parts[0].bytes().all(|b| b.is_ascii_digit()))
        .then(|| parts[0].parse().ok())??;
    let month = MONTHS.iter().position(|m| *m == parts[1])? as i64 + 1;
    let year: i64 = (parts[2].len() == 4).then(|| parts[2].parse().ok())??;
    let clock: Vec<&str> = parts[3].split(':').collect();
    if !(2..=3).contains(&clock.len()) || clock.iter().any(|c| c.len() != 2) {
        return None;
    }
    let hour: i64 = clock[0].parse().ok()?;
    let minute: i64 = clock[1].parse().ok()?;
    let second: i64 = clock.get(2).map(|s| s.parse().ok()).unwrap_or(Some(0))?;
    let offset = match parts[4] {
        "GMT" => 0,
        zone if zone.len() == 5 && (zone.starts_with('+') || zone.starts_with('-')) => {
            let h: i64 = zone[1..3].parse().ok()?;
            let m: i64 = zone[3..5].parse().ok()?;
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            sign * (h * 3600 + m * 60)
        }
        _ => return None,
    };
    if !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let last = [31, if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if day > last[(month - 1) as usize] {
        return None;
    }
    let days = days_from_civil(year, month, day);
    // a day of the week that does not match the date makes the date invalid
    if weekday.is_some_and(|w| w != days.rem_euclid(7)) {
        return None;
    }
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        assert_eq!(http_date(784111777), "Sun, 06 Nov 1994 08:49:37 GMT");
        assert_eq!(parse_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784111777));
        assert_eq!(parse_date("6 Nov 1994 10:49:37 +0200"), Some(784111777));
        assert_eq!(parse_date("Sun, 06 Nov 1994 08:49 GMT"), Some(784111740));
        assert_eq!(parse_date("yesterday"), None);
        assert_eq!(parse_date("Mon, 06 Nov 1994 08:49:37 GMT"), None);
        assert_eq!(http_date(0), "Thu, 01 Jan 1970 00:00:00 GMT");
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("900-", 1000), Some((900, 999)));
        assert_eq!(parse_range("-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("-5000", 1000), Some((0, 999)));
        assert_eq!(parse_range("2000-", 1000), None);
        assert_eq!(parse_range("5-1", 1000), None);
        assert_eq!(parse_range("x-1", 1000), None);
    }
}
