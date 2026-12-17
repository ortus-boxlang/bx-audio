//! Pictures of audio: the waveform as SVG or PNG and the spectrogram as PNG or SVG, ports of the JVM `image` package (`Png`,
//! `Colors`, `ImageOutput`, `WaveformImage` and `SpectrogramImage`). The SVG text is the same as on the JVM; a PNG holds the
//! same pixels, though its compressed bytes may differ since the deflate implementations differ.

use std::io::Write;
use std::path::Path;

use crate::analysis;
use crate::buffer::AudioBuffer;
use crate::codec::files;
use crate::error::{AudioError, IO, Result, TOO_LARGE, invalid};
use crate::jfmt::{fixed, round};

/// The most pixels a picture may have
const MAX_PIXELS: i64 = 16_000_000;

/// The opacity of the peak envelope of a filled waveform, under the solid RMS body
const PEAK_OPACITY: f64 = 0.4;

const MAGMA: [u32; 6] = [0x000004, 0x3b0f70, 0x8c2981, 0xde4968, 0xfe9f6d, 0xfcfdbf];
const VIRIDIS: [u32; 5] = [0x440154, 0x3b528b, 0x21918c, 0x5ec962, 0xfde725];
const GRAY: [u32; 2] = [0x000000, 0xFFFFFF];

/// A hex color (`#3b82f6`, `#fff` or `#3b82f680`) as ARGB
pub fn parse_color(text: &str, what: &str) -> Result<u32> {
    let mut hex = text.trim().to_lowercase();
    if let Some(rest) = hex.strip_prefix('#') {
        hex = rest.to_string();
    }
    let valid = matches!(hex.len(), 3 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    if !valid {
        return invalid(format!(
            "The {what} must be a hex color such as #3b82f6, #fff or #3b82f680 but was [{text}]"
        ));
    }
    if hex.len() == 3 {
        hex = hex.chars().flat_map(|c| [c, c]).collect();
    }
    let rgb = u32::from_str_radix(&hex[..6], 16).unwrap_or(0);
    let alpha = if hex.len() == 8 {
        u32::from_str_radix(&hex[6..], 16).unwrap_or(255)
    } else {
        255
    };
    Ok(alpha << 24 | rgb)
}

/// The `#rrggbb` text of a color, without its alpha
fn hex(argb: u32) -> String {
    format!("#{:06x}", argb & 0xFFFFFF)
}

/// The opacity of a color, 0 to 1
fn opacity(argb: u32) -> f64 {
    (argb >> 24) as f64 / 255.0
}

/// The color of a value from 0 to 1 on a color scale: magma, viridis or gray
pub fn scale(name: &str, t: f64) -> u32 {
    let v = t.clamp(0.0, 1.0);
    let stops: &[u32] = match name {
        "viridis" => &VIRIDIS,
        "gray" => &GRAY,
        _ => &MAGMA,
    };
    let position = v * (stops.len() - 1) as f64;
    let i = (stops.len() - 2).min(position as usize);
    let f = position - i as f64;
    let (a, b) = (stops[i], stops[i + 1]);
    let mix = |shift: u32| {
        round(((a >> shift) & 255) as f64 * (1.0 - f) + ((b >> shift) & 255) as f64 * f) as u32
    };
    0xFF000000 | mix(16) << 16 | mix(8) << 8 | mix(0)
}

/// The format of a picture: the one given, else the extension of the path, else the fallback
pub fn format(given: &str, path: &str, fallback: &str) -> Result<String> {
    let given_l = given.trim().to_lowercase();
    let name = path.to_lowercase();
    let ext = if path.trim().is_empty() {
        ""
    } else if name.ends_with(".svg") {
        "svg"
    } else if name.ends_with(".png") {
        "png"
    } else {
        ""
    };
    if !given_l.is_empty() && given_l != "svg" && given_l != "png" {
        return invalid(format!("The format must be svg or png but was [{given}]"));
    }
    if !given_l.is_empty() && !ext.is_empty() && given_l != ext {
        return invalid(format!(
            "The format is {given_l} but the path ends in .{ext}"
        ));
    }
    Ok(if !given_l.is_empty() {
        given_l
    } else if !ext.is_empty() {
        ext.into()
    } else {
        fallback.into()
    })
}

/// Check the size of a picture
pub fn check_size(width: i64, height: i64, max_width: i64, max_height: i64) -> Result<()> {
    if !(8..=max_width).contains(&width) {
        return invalid(format!(
            "The width must be between 8 and {max_width} pixels but was {width}"
        ));
    }
    if !(8..=max_height).contains(&height) {
        return invalid(format!(
            "The height must be between 8 and {max_height} pixels but was {height}"
        ));
    }
    if width * height > MAX_PIXELS {
        return Err(AudioError::new(
            TOO_LARGE,
            format!(
                "A picture of {width} x {height} pixels is more than the {MAX_PIXELS} allowed"
            ),
        ));
    }
    Ok(())
}

/// Write a picture to a file, creating its folder, through a temporary file
pub fn write(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            AudioError::new(
                IO,
                format!("Could not create the folder of [{}]: {e}", path.display()),
            )
        })?;
    }
    files::atomically(path, |temp| {
        std::fs::write(temp, data).map_err(|e| {
            AudioError::new(IO, format!("Could not write [{}]: {e}", path.display()))
        })
    })
}

/// A PNG of ARGB pixels, 8 bit RGBA without interlacing
pub fn png(width: usize, height: usize, argb: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(width * height / 2 + 1024);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n']);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    let mut deflater = flate2::write::ZlibEncoder::new(
        Vec::with_capacity(width * height / 4 + 256),
        flate2::Compression::new(6),
    );
    let mut row = vec![0u8; 1 + width * 4];
    for y in 0..height {
        for x in 0..width {
            let p = argb[y * width + x];
            row[1 + x * 4] = (p >> 16) as u8;
            row[1 + x * 4 + 1] = (p >> 8) as u8;
            row[1 + x * 4 + 2] = p as u8;
            row[1 + x * 4 + 3] = (p >> 24) as u8;
        }
        // writing to a Vec does not fail
        let _ = deflater.write_all(&row);
    }
    let idat = deflater.finish().unwrap_or_default();
    chunk(&mut out, b"IDAT", &idat);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = crc32fast::Hasher::new();
    crc.update(kind);
    crc.update(data);
    out.extend_from_slice(&crc.finalize().to_be_bytes());
}

/// Standard base64 with padding, as `Base64.getEncoder()`
pub fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for group in data.chunks(3) {
        let b = [group[0], *group.get(1).unwrap_or(&0), *group.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if group.len() > 1 { TABLE[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if group.len() > 2 { TABLE[n as usize & 63] as char } else { '=' });
    }
    out
}

/// The options of a waveform picture
pub struct WaveformOptions {
    /// Width in pixels
    pub width: usize,
    /// Height in pixels
    pub height: usize,
    /// ARGB color of the wave
    pub color: u32,
    /// ARGB background, transparent when 0
    pub background: u32,
    /// Bars instead of a filled envelope
    pub bars: bool,
    /// One lane per channel
    pub split: bool,
}

/// The lowest, highest and RMS level of each column of one lane
struct Lane {
    min: Vec<f32>,
    max: Vec<f32>,
    rms: Vec<f32>,
}

fn lanes(audio: &AudioBuffer, columns: usize, split: bool) -> Vec<Lane> {
    let channels = audio.channels();
    let count = if split { channels } else { 1 };
    let frames = audio.frames();
    (0..count)
        .map(|lane| {
            let mut min = vec![0f32; columns];
            let mut max = vec![0f32; columns];
            let mut rms = vec![0f32; columns];
            for c in 0..columns {
                let from = (c as i64 * frames as i64 / columns as i64) as usize;
                let to = (from + 1)
                    .max(((c as i64 + 1) * frames as i64 / columns as i64) as usize)
                    .min(frames);
                let (mut lo, mut hi, mut sum, mut n) = (0f32, 0f32, 0f64, 0usize);
                let range = if split { lane..lane + 1 } else { 0..channels };
                for ch in range {
                    let data = audio.channel(ch);
                    for &v in &data[from.min(to)..to] {
                        if v < lo {
                            lo = v;
                        }
                        if v > hi {
                            hi = v;
                        }
                        sum += v as f64 * v as f64;
                        n += 1;
                    }
                }
                min[c] = lo;
                max[c] = hi;
                rms[c] = if n == 0 { 0.0 } else { (sum / n as f64).sqrt() as f32 };
            }
            Lane { min, max, rms }
        })
        .collect()
}

fn y(amplitude: f64, center: f64, half: f64) -> f64 {
    center - amplitude.clamp(-1.0, 1.0) * half
}

/// A number with at most two decimals and no trailing zeros
fn number(v: f64) -> String {
    let mut s = fixed(v, 2);
    if s.contains('.') {
        s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    s
}

/// The waveform as SVG text
pub fn waveform_svg(audio: &AudioBuffer, o: &WaveformOptions) -> String {
    let lanes = lanes(audio, if o.bars { (o.width / 4).max(1) } else { o.width }, o.split);
    let mut svg = String::with_capacity(4096);
    svg.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\" role=\"img\" aria-label=\"Waveform of {} seconds\">",
        number(audio.duration()),
        w = o.width,
        h = o.height
    ));
    if opacity(o.background) > 0.0 {
        svg.push_str(&format!(
            "<rect width=\"100%\" height=\"100%\" fill=\"{}\" fill-opacity=\"{}\"/>",
            hex(o.background),
            number(opacity(o.background))
        ));
    }
    let fill = hex(o.color);
    let alpha = opacity(o.color);
    let lane_h = o.height as f64 / lanes.len() as f64;
    let alpha_attr = if alpha < 1.0 {
        format!(" fill-opacity=\"{}\"", number(alpha))
    } else {
        String::new()
    };
    for (l, lane) in lanes.iter().enumerate() {
        let center = l as f64 * lane_h + lane_h / 2.0;
        let half = lane_h / 2.0 - 0.5;
        let n = lane.min.len();
        if o.bars {
            svg.push_str(&format!("<g fill=\"{fill}\"{alpha_attr}>"));
            for c in 0..n {
                let amp = (lane.min[c].abs().max(lane.max[c].abs())) as f64;
                let h = (amp.min(1.0) * half * 2.0).max(2.0);
                svg.push_str(&format!(
                    "<rect x=\"{}\" y=\"{}\" width=\"3\" height=\"{}\"/>",
                    c * 4,
                    number(center - h / 2.0),
                    number(h)
                ));
            }
            svg.push_str("</g>");
        } else {
            svg.push_str(&format!(
                "<path fill=\"{fill}\" fill-opacity=\"{}\" d=\"",
                number(PEAK_OPACITY * alpha)
            ));
            envelope(&mut svg, &lane.max, &lane.min, center, half, true);
            svg.push_str(&format!("\"/><path fill=\"{fill}\"{alpha_attr} d=\""));
            let negative: Vec<f32> = lane.rms.iter().map(|r| -r).collect();
            envelope(&mut svg, &lane.rms, &negative, center, half, false);
            svg.push_str("\"/>");
        }
    }
    svg.push_str("</svg>");
    svg
}

fn envelope(svg: &mut String, top: &[f32], bottom: &[f32], center: f64, half: f64, at_least_a_pixel: bool) {
    let n = top.len();
    let mut yt = vec![0f64; n];
    let mut yb = vec![0f64; n];
    for c in 0..n {
        yt[c] = y(top[c] as f64, center, half);
        yb[c] = y(bottom[c] as f64, center, half);
        if at_least_a_pixel && yb[c] - yt[c] < 1.0 {
            let mid = (yt[c] + yb[c]) / 2.0;
            yt[c] = mid - 0.5;
            yb[c] = mid + 0.5;
        }
    }
    for c in 0..n {
        svg.push(if c == 0 { 'M' } else { 'L' });
        svg.push_str(&number(c as f64 + 0.5));
        svg.push(' ');
        svg.push_str(&number(yt[c]));
    }
    for c in (0..n).rev() {
        svg.push('L');
        svg.push_str(&number(c as f64 + 0.5));
        svg.push(' ');
        svg.push_str(&number(yb[c]));
    }
    svg.push('Z');
}

/// Paint a color over a pixel with source-over blending
fn blend(pixels: &mut [u32], index: usize, color: u32, amount: f64) {
    let sa = ((color >> 24) as f64 / 255.0) * amount;
    if sa <= 0.0 {
        return;
    }
    let dst = pixels[index];
    let da = (dst >> 24) as f64 / 255.0;
    let oa = sa + da * (1.0 - sa);
    let mix = |shift: u32| {
        round(
            (((color >> shift) & 255) as f64 * sa + ((dst >> shift) & 255) as f64 * da * (1.0 - sa))
                / oa,
        ) as u32
    };
    let (r, g, b) = (mix(16), mix(8), mix(0));
    pixels[index] = (round(oa * 255.0) as u32) << 24 | r << 16 | g << 8 | b;
}

/// Paint a vertical span of a column, with partial coverage at its ends
#[allow(clippy::too_many_arguments)]
fn span(pixels: &mut [u32], width: usize, height: usize, x: usize, y0: f64, y1: f64, color: u32, amount: f64) {
    let from = y0.clamp(0.0, height as f64);
    let to = y1.clamp(0.0, height as f64);
    let mut row = from as usize;
    while (row as f64) < to.ceil() {
        let coverage = to.min(row as f64 + 1.0) - from.max(row as f64);
        if coverage > 0.0 {
            blend(pixels, row * width + x, color, amount * coverage);
        }
        row += 1;
    }
}

/// The waveform as ARGB pixels
pub fn waveform_pixels(audio: &AudioBuffer, o: &WaveformOptions) -> Vec<u32> {
    let mut pixels = vec![0u32; o.width * o.height];
    if opacity(o.background) > 0.0 {
        pixels.fill(o.background);
    }
    let lanes = lanes(audio, if o.bars { (o.width / 4).max(1) } else { o.width }, o.split);
    let lane_h = o.height as f64 / lanes.len() as f64;
    for (l, lane) in lanes.iter().enumerate() {
        let center = l as f64 * lane_h + lane_h / 2.0;
        let half = lane_h / 2.0 - 0.5;
        if o.bars {
            for c in 0..lane.min.len() {
                let amp = (lane.min[c].abs().max(lane.max[c].abs())) as f64;
                let h = (amp.min(1.0) * half * 2.0).max(2.0);
                let mut dx = 0;
                while dx < 3 && c * 4 + dx < o.width {
                    span(&mut pixels, o.width, o.height, c * 4 + dx, center - h / 2.0, center + h / 2.0, o.color, 1.0);
                    dx += 1;
                }
            }
        } else {
            for x in 0..o.width {
                let mut top = y(lane.max[x] as f64, center, half);
                let mut bottom = y(lane.min[x] as f64, center, half);
                if bottom - top < 1.0 {
                    let mid = (top + bottom) / 2.0;
                    top = mid - 0.5;
                    bottom = mid + 0.5;
                }
                span(&mut pixels, o.width, o.height, x, top, bottom, o.color, PEAK_OPACITY);
                let r = lane.rms[x] as f64;
                span(&mut pixels, o.width, o.height, x, y(r, center, half), y(-r, center, half), o.color, 1.0);
            }
        }
    }
    pixels
}

/// The spectrogram as ARGB pixels, low frequencies at the bottom
pub fn spectrogram_pixels(
    audio: &AudioBuffer,
    width: usize,
    height: usize,
    min_hz: f64,
    max_hz: f64,
    range_db: f64,
    scale_name: &str,
) -> Result<Vec<u32>> {
    let grid = analysis::spectrogram(audio, height as i64, width as i64, min_hz, max_hz)?;
    let loudest = grid
        .iter()
        .flatten()
        .fold(analysis::FLOOR_DB, |a, &v| a.max(v));
    let silent = loudest <= analysis::FLOOR_DB + 1.0;
    let floor = loudest - range_db;
    let mut pixels = vec![0u32; width * height];
    for x in 0..width {
        for band in 0..height {
            let t = if silent { 0.0 } else { (grid[x][band] - floor) / range_db };
            pixels[(height - 1 - band) * width + x] = scale(scale_name, t);
        }
    }
    Ok(pixels)
}

/// A spectrogram PNG wrapped in SVG
pub fn spectrogram_svg(width: usize, height: usize, png: &[u8], seconds: f64) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\" role=\"img\" aria-label=\"Spectrogram of {} seconds\"><image width=\"{width}\" height=\"{height}\" preserveAspectRatio=\"none\" href=\"data:image/png;base64,{}\"/></svg>",
        fixed(seconds, 1),
        base64(png)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_pads_like_java() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
    }

    #[test]
    fn colors_parse_and_scale() {
        assert_eq!(parse_color("#fff", "color").unwrap(), 0xFFFFFFFF);
        assert_eq!(parse_color(" #3B82F680 ", "color").unwrap(), 0x803b82f6);
        assert!(parse_color("blue", "color").is_err());
        assert_eq!(scale("gray", 0.5), 0xFF808080);
        assert_eq!(scale("magma", 0.0), 0xFF000004);
        assert_eq!(scale("magma", 2.0), 0xFFfcfdbf);
    }
}
