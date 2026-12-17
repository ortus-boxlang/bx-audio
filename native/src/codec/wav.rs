//! WAV reading and writing: 8, 16, 24 and 32 bit PCM and 32 or 64 bit float in, 16 or 24 bit PCM (dithered when needed) and 32 bit
//! float out. A port of the JVM `WavCodec` and `Quantizer`, so the bytes written are the same.

use crate::buffer::{AudioBuffer, MAX_CHANNELS};
use crate::error::{CORRUPT_AUDIO, INVALID_ARGUMENT, Result, TOO_LARGE, UNSUPPORTED_FORMAT, err};
use crate::jfmt;
use crate::jrandom::JavaRandom;

const FORMAT_PCM: u16 = 1;
const FORMAT_FLOAT: u16 = 3;
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// The layout of a WAV file
#[derive(Clone, Debug)]
pub struct Info {
    /// PCM (1) or float (3)
    pub format_tag: u16,
    /// Channels
    pub channels: usize,
    /// Sample rate in Hz
    pub sample_rate: i32,
    /// Bits per sample
    pub bits: u16,
    /// Where the samples start
    pub data_start: u64,
    /// Number of frames
    pub frames: u64,
}

fn u16le(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Whether bytes start with a RIFF/WAVE header
pub fn is_wav(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE"
}

/// Somewhere WAV bytes can be read from at any position: memory or a file
pub trait Source {
    /// The total length in bytes
    fn length(&self) -> u64;
    /// Up to `count` bytes from `position`; fewer at the end
    fn read_at(&mut self, position: u64, count: usize) -> Vec<u8>;
}

impl Source for &[u8] {
    fn length(&self) -> u64 {
        self.len() as u64
    }
    fn read_at(&mut self, position: u64, count: usize) -> Vec<u8> {
        if position >= self.len() as u64 {
            return Vec::new();
        }
        let p = position as usize;
        self[p..(p + count).min(self.len())].to_vec()
    }
}

/// A file read in place
pub struct FileSource {
    file: std::fs::File,
    length: u64,
}

impl FileSource {
    /// Open a file
    pub fn open(path: &std::path::Path) -> std::io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let length = file.metadata()?.len();
        Ok(FileSource { file, length })
    }
}

impl Source for FileSource {
    fn length(&self) -> u64 {
        self.length
    }
    fn read_at(&mut self, position: u64, count: usize) -> Vec<u8> {
        use std::io::{Read, Seek, SeekFrom};
        let mut out = vec![0u8; count];
        if self.file.seek(SeekFrom::Start(position)).is_err() {
            return Vec::new();
        }
        let mut total = 0;
        while total < count {
            match self.file.read(&mut out[total..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => total += n,
            }
        }
        out.truncate(total);
        out
    }
}

/// Read the layout of WAV bytes held in memory
pub fn layout(bytes: &[u8]) -> Result<Info> {
    let mut source = bytes;
    layout_of(&mut source)
}

/// Read the layout of a WAV source, reading only the chunk headers
pub fn layout_of<S: Source>(source: &mut S) -> Result<Info> {
    let length = source.length();
    let head = source.read_at(0, 12);
    if length < 12 || !is_wav(&head) {
        return err(
            CORRUPT_AUDIO,
            "Not a WAV file: missing the RIFF/WAVE header",
        );
    }
    let mut format_tag: i32 = -1;
    let mut channels = 0usize;
    let mut sample_rate = 0i32;
    let mut bits = 0u16;
    let mut data_start: i64 = -1;
    let mut data_length = 0u64;
    let mut pos = 12u64;
    while pos + 8 <= length {
        let header = source.read_at(pos, 8);
        if header.len() < 8 {
            break;
        }
        let size = u32le(&header, 4) as u64;
        let body = pos + 8;
        if &header[0..4] == b"fmt " {
            if size < 16 || body + 16 > length {
                return err(
                    CORRUPT_AUDIO,
                    "Corrupt WAV file: the fmt chunk is too short",
                );
            }
            let fmt = source.read_at(body, size.min(40) as usize);
            format_tag = u16le(&fmt, 0) as i32;
            channels = u16le(&fmt, 2) as usize;
            sample_rate = u32le(&fmt, 4) as i32;
            bits = u16le(&fmt, 14);
            if format_tag == FORMAT_EXTENSIBLE as i32 {
                if size < 40 || fmt.len() < 26 {
                    return err(
                        CORRUPT_AUDIO,
                        "Corrupt WAV file: the extensible fmt chunk is too short",
                    );
                }
                format_tag = u16le(&fmt, 24) as i32;
            }
        } else if &header[0..4] == b"data" && data_start < 0 {
            data_start = body as i64;
            let remaining = length - body;
            let to_the_end = size == 0xFFFF_FFFF
                || size > remaining
                || (size == 0 && remaining > 0 && !looks_like_chunk(source, length, body));
            data_length = if to_the_end { remaining } else { size };
            if to_the_end {
                break;
            }
        }
        let next = body + size + (size & 1);
        if next > length {
            break;
        }
        pos = next;
    }
    if format_tag < 0 {
        return err(CORRUPT_AUDIO, "Corrupt WAV file: no fmt chunk found");
    }
    if data_start < 0 {
        return err(CORRUPT_AUDIO, "Corrupt WAV file: no data chunk found");
    }
    if channels < 1 || channels > MAX_CHANNELS {
        return err(
            UNSUPPORTED_FORMAT,
            format!("Unsupported WAV file: {channels} channels"),
        );
    }
    let is_float = format_tag == FORMAT_FLOAT as i32;
    if !is_float && format_tag != FORMAT_PCM as i32 {
        return err(
            UNSUPPORTED_FORMAT,
            format!(
                "Unsupported WAV encoding (format tag {format_tag}). Only PCM and IEEE float are supported"
            ),
        );
    }
    let ok = if is_float {
        bits == 32 || bits == 64
    } else {
        matches!(bits, 8 | 16 | 24 | 32)
    };
    if !ok {
        return err(
            UNSUPPORTED_FORMAT,
            format!(
                "Unsupported WAV bit depth: {bits}{}",
                if is_float { " bit float" } else { " bit PCM" }
            ),
        );
    }
    let frame_size = (bits as u64 / 8) * channels as u64;
    Ok(Info {
        format_tag: format_tag as u16,
        channels,
        sample_rate,
        bits,
        data_start: data_start as u64,
        frames: data_length / frame_size,
    })
}

fn looks_like_chunk<S: Source>(source: &mut S, length: u64, at: u64) -> bool {
    if at + 8 > length {
        return false;
    }
    let b = source.read_at(at, 8);
    if b.len() < 8 || b[0..4].iter().any(|&c| !(0x20..=0x7E).contains(&c)) {
        return false;
    }
    u32le(&b, 4) as u64 <= length - at - 8
}

/// The header of a WAV file on disk, or `None` when it is not a WAV file
pub fn info_file(path: &std::path::Path) -> std::io::Result<Option<Result<Info>>> {
    let mut source = FileSource::open(path)?;
    let head = source.read_at(0, 12);
    if !is_wav(&head) {
        return Ok(None);
    }
    Ok(Some(layout_of(&mut source)))
}

/// Read a WAV file without loading anything but its samples
pub fn read_file(path: &std::path::Path) -> std::io::Result<Result<AudioBuffer>> {
    let mut source = FileSource::open(path)?;
    let info = match layout_of(&mut source) {
        Ok(i) => i,
        Err(e) => return Ok(Err(e)),
    };
    let bytes = source.read_at(
        info.data_start,
        (info.frames as usize) * info.channels * (info.bits as usize / 8),
    );
    Ok(decode_samples(&info, &bytes, 0))
}

/// Decode WAV bytes
pub fn decode(bytes: &[u8]) -> Result<AudioBuffer> {
    let info = layout(bytes)?;
    decode_samples(&info, bytes, info.data_start as usize)
}

fn decode_samples(info: &Info, bytes: &[u8], start: usize) -> Result<AudioBuffer> {
    if info.frames > (i32::MAX - 16) as u64 {
        return err(
            TOO_LARGE,
            format!(
                "This WAV file is too long to hold in memory ({} frames)",
                info.frames
            ),
        );
    }
    let channels = info.channels;
    let frames = info.frames as usize;
    let bps = info.bits as usize / 8;
    if start + frames * channels * bps > bytes.len() {
        return err(
            CORRUPT_AUDIO,
            "Corrupt WAV file: the data ends before its length",
        );
    }
    let is_float = info.format_tag == FORMAT_FLOAT;
    let mut samples = vec![Vec::with_capacity(frames); channels];
    let mut at = start;
    for _ in 0..frames {
        for c in samples.iter_mut() {
            c.push(read_sample(bytes, at, info.bits, is_float));
            at += bps;
        }
    }
    AudioBuffer::new(samples, info.sample_rate)
}

fn read_sample(b: &[u8], at: usize, bits: u16, is_float: bool) -> f32 {
    if is_float {
        return if bits == 32 {
            f32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
        } else {
            let mut x = [0u8; 8];
            x.copy_from_slice(&b[at..at + 8]);
            f64::from_le_bytes(x) as f32
        };
    }
    match bits {
        8 => (b[at] as i32 - 128) as f32 / 128f32,
        16 => i16::from_le_bytes([b[at], b[at + 1]]) as f32 / 32768f32,
        24 => {
            let v = (b[at] as i32) | ((b[at + 1] as i32) << 8) | ((b[at + 2] as i8 as i32) << 16);
            v as f32 / 8388608f32
        }
        _ => i32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as f32 / 2147483648f32,
    }
}

/// Encode a buffer as WAV bytes: 16 or 24 bit PCM, or 32 bit float
pub fn encode(audio: &AudioBuffer, bit_depth: i64) -> Result<Vec<u8>> {
    if bit_depth != 16 && bit_depth != 24 && bit_depth != 32 {
        return err(
            INVALID_ARGUMENT,
            format!("Bit depth must be 16, 24 (integer PCM) or 32 (float) but was {bit_depth}"),
        );
    }
    let is_float = bit_depth == 32;
    let channels = audio.channels();
    let frames = audio.frames();
    let bps = bit_depth as usize / 8;
    let data_bytes = frames as u64 * channels as u64 * bps as u64;
    let extra = if is_float { 14 } else { 0 };
    if data_bytes + 36 + extra > 0xFFFF_FFFF {
        return err(TOO_LARGE, "Audio is too long for a WAV file (over 4 GB)");
    }
    let mut out = Vec::with_capacity(58 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + extra + data_bytes) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&(if is_float { 18u32 } else { 16 }).to_le_bytes());
    out.extend_from_slice(&(if is_float { FORMAT_FLOAT } else { FORMAT_PCM }).to_le_bytes());
    out.extend_from_slice(&(channels as u16).to_le_bytes());
    out.extend_from_slice(&(audio.rate() as u32).to_le_bytes());
    out.extend_from_slice(
        &((audio.rate() as u32).wrapping_mul((channels * bps) as u32)).to_le_bytes(),
    );
    out.extend_from_slice(&((channels * bps) as u16).to_le_bytes());
    out.extend_from_slice(&(bit_depth as u16).to_le_bytes());
    if is_float {
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(b"fact");
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&(frames as u32).to_le_bytes());
    }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    let mut quantizer = if is_float {
        None
    } else {
        Some(Quantizer::new(audio, bit_depth as u32))
    };
    for frame in 0..frames {
        for ch in 0..channels {
            let s = audio.channel(ch)[frame];
            match &mut quantizer {
                None => out.extend_from_slice(&s.to_le_bytes()),
                Some(q) => {
                    let v = q.next(s);
                    if bit_depth == 16 {
                        out.extend_from_slice(&(v as i16).to_le_bytes());
                    } else {
                        out.push(v as u8);
                        out.push((v >> 8) as u8);
                        out.push((v >> 16) as u8);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Turns float samples into integers, with TPDF dither at 16 bits unless the audio already sits on the integer grid
pub struct Quantizer {
    scale: f64,
    min: i64,
    max: i64,
    dither: bool,
    random: JavaRandom,
}

impl Quantizer {
    /// A quantizer for a bit depth
    pub fn new(audio: &AudioBuffer, bits: u32) -> Self {
        let scale = 2f64.powi(bits as i32 - 1);
        Quantizer {
            scale,
            max: scale as i64 - 1,
            min: -(scale as i64),
            dither: bits <= 16 && !on_grid(audio, scale),
            random: JavaRandom::new(0x5EED1),
        }
    }

    /// The next sample as an integer
    pub fn next(&mut self, sample: f32) -> i32 {
        let mut x = (-1.0f64).max(1f64.min(sample as f64)) * self.scale;
        if self.dither {
            x += self.random.next_double() - self.random.next_double();
        }
        self.min.max(self.max.min(jfmt::round(x))) as i32
    }
}

fn on_grid(audio: &AudioBuffer, scale: f64) -> bool {
    for c in audio.data() {
        for &s in c {
            let x = s as f64 * scale;
            if (x - jfmt::rint(x)).abs() > 1e-3 {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_16_24_and_float() {
        let a = AudioBuffer::new(
            vec![vec![0.0, 0.5, -0.5, 0.25], vec![0.1, -0.1, 1.0, -1.0]],
            22050,
        )
        .unwrap();
        for bits in [16, 24, 32] {
            let bytes = encode(&a, bits).unwrap();
            let b = decode(&bytes).unwrap();
            assert_eq!(b.channels(), 2);
            assert_eq!(b.rate(), 22050);
            for ch in 0..2 {
                for i in 0..4 {
                    assert!((a.channel(ch)[i] - b.channel(ch)[i]).abs() < 1e-3);
                }
            }
        }
    }
}
