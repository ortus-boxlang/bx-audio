//! MP3, a port of `Mp3Codec`, `Mp3Decoder` and `Mp3Gapless`. Decoding uses Symphonia (MPL-2.0). Encoding uses the LAME library of the
//! system, loaded at run time, so the LGPL encoder is never linked into the plugin (the JVM backend ships its MP3 jars separately for the
//! same reason); without LAME the encoder is FFmpeg, and without either the error says what to install.

use crate::buffer::AudioBuffer;
use crate::codec::wav::Quantizer;
use crate::error::{AudioError, CORRUPT_AUDIO, INVALID_ARGUMENT, IO, Result, UNSUPPORTED_FORMAT};
use std::os::raw::{c_int, c_short, c_uchar, c_void};

/// The sample rates MP3 holds
pub const SAMPLE_RATES: [i32; 9] = [8000, 11025, 12000, 16000, 22050, 24000, 32000, 44100, 48000];
const BITRATES_MPEG1: [i64; 14] = [
    32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];
const BITRATES_MPEG2: [i64; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

/// What every MP3 decoder adds at the start, in samples
pub const DECODER_DELAY: i64 = 529;

/// Whether the bytes start like an MP3 file
pub fn looks_like_mp3(b: &[u8]) -> bool {
    if b.len() < 4 {
        return false;
    }
    if &b[0..3] == b"ID3" {
        return true;
    }
    let layer = (b[1] >> 1) & 0x03;
    b[0] == 0xFF && (b[1] & 0xE0) == 0xE0 && layer != 0
}

/// The bitrate used when none is given
pub fn default_bitrate(rate: i32) -> i64 {
    if rate >= 32000 { 192 } else { 128 }
}

/// The bitrates allowed at a sample rate
pub fn bitrates_for(rate: i32) -> &'static [i64] {
    if rate >= 32000 {
        &BITRATES_MPEG1
    } else {
        &BITRATES_MPEG2
    }
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------------------------------------------------------------

/// Decode MP3 bytes, cutting the encoder delay and padding when the file has a LAME tag
pub fn decode(bytes: &[u8]) -> Result<AudioBuffer> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{Decoder, DecoderOptions};
    use symphonia::core::formats::{FormatOptions, FormatReader};
    use symphonia::core::io::MediaSourceStream;

    let start = id3_length(bytes).min(bytes.len());
    let source = MediaSourceStream::new(
        Box::new(std::io::Cursor::new(bytes[start..].to_vec())),
        Default::default(),
    );
    let options = FormatOptions {
        enable_gapless: false,
        ..Default::default()
    };
    let mut reader = symphonia::default::formats::MpaReader::try_new(source, &options)
        .map_err(|_| AudioError::new(CORRUPT_AUDIO, "No MP3 audio was found in the file"))?;
    let track = reader
        .default_track()
        .ok_or_else(|| AudioError::new(CORRUPT_AUDIO, "No MP3 audio was found in the file"))?;
    let params = track.codec_params.clone();
    let mut decoder =
        symphonia::default::codecs::MpaDecoder::try_new(&params, &DecoderOptions::default())
            .map_err(|e| AudioError::new(IO, format!("Could not decode the MP3: {e}")))?;
    let mut pcm: Vec<i16> = Vec::new();
    let mut channels = 0usize;
    let mut rate = 0u32;
    let mut scratch: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match reader.next_packet() {
            Ok(p) => p,
            // the end of the stream, or trailing bytes that are not frames (an ID3v1 tag)
            Err(_) => break,
        };
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(symphonia::core::errors::Error::DecodeError(_)) if channels > 0 => continue,
            Err(e) => {
                if channels > 0 {
                    break;
                }
                return Err(AudioError::new(
                    CORRUPT_AUDIO,
                    format!("The MP3 is damaged: {e}"),
                ));
            }
        };
        let spec = *decoded.spec();
        let count = spec.channels.count();
        if channels == 0 {
            channels = count;
            rate = spec.rate;
        }
        if count != channels || spec.rate != rate {
            return Err(AudioError::new(
                UNSUPPORTED_FORMAT,
                "This MP3 changes its sample rate or channel count part way through, which is not supported",
            ));
        }
        let buf = scratch.get_or_insert_with(|| SampleBuffer::new(decoded.capacity() as u64, spec));
        if (buf.capacity()) < decoded.capacity() * count {
            *buf = SampleBuffer::new(decoded.capacity() as u64, spec);
        }
        buf.copy_interleaved_ref(decoded);
        // As JLayer: scaled to 16 bits, clipped and cut toward zero
        pcm.extend(
            buf.samples()
                .iter()
                .map(|&x| (x * 32768.0).clamp(-32768.0, 32767.0) as i16),
        );
    }
    if channels == 0 || pcm.is_empty() {
        return Err(AudioError::new(
            CORRUPT_AUDIO,
            "No MP3 audio was found in the file",
        ));
    }
    let total = (pcm.len() / channels) as i64;
    let info = read_info(bytes);
    let (mut from, mut to) = (0i64, total);
    // Symphonia drops the Info frame itself, so its samples are not counted here as they are by JLayer
    if info.info_length > 0 && info.delay >= 0 {
        from = info.delay as i64 + DECODER_DELAY;
        let end = if info.frames >= 0 {
            info.frames * info.samples as i64
        } else {
            total
        };
        to = total.min(end - info.padding as i64 + DECODER_DELAY);
        from = from.min(total);
        to = to.max(from);
    }
    let frames = (to - from) as usize;
    if frames == 0 {
        return Err(AudioError::new(
            CORRUPT_AUDIO,
            "No MP3 audio was found in the file",
        ));
    }
    let mut out = vec![Vec::with_capacity(frames); channels];
    for i in 0..frames {
        let base = (from as usize + i) * channels;
        for (ch, column) in out.iter_mut().enumerate() {
            column.push(pcm[base + ch] as f32 / 32768.0);
        }
    }
    AudioBuffer::new(out, rate as i32)
}

/// The gapless information of the first frame
pub struct Info {
    /// Where the audio frames start, 0 without an Info frame
    pub info_length: usize,
    /// Samples per frame
    pub samples: i32,
    /// Frames after the Info frame, or -1
    pub frames: i64,
    /// Encoder delay, or -1
    pub delay: i32,
    /// Padding at the end, or -1
    pub padding: i32,
}

const BITRATE_V1: [i32; 15] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];
const BITRATE_V2: [i32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
const RATE_V1: [i32; 3] = [44100, 48000, 32000];

/// Read the Xing or Info frame and its LAME tag
pub fn read_info(b: &[u8]) -> Info {
    let none = Info {
        info_length: 0,
        samples: 1152,
        frames: -1,
        delay: -1,
        padding: -1,
    };
    let id3 = id3_length(b);
    let mut at = id3;
    while at + 4 <= b.len() && !(b[at] == 0xFF && (b[at + 1] & 0xE0) == 0xE0) {
        at += 1;
        if at > 8192 + id3 {
            return none;
        }
    }
    let size = frame_size(b, at);
    if size == 0 || at + size > b.len() {
        return none;
    }
    let v1 = ((b[at + 1] >> 3) & 3) == 3;
    let mono = ((b[at + 3] >> 6) & 3) == 3;
    let xing = at
        + 4
        + if v1 {
            if mono { 17 } else { 32 }
        } else if mono {
            9
        } else {
            17
        };
    if xing + 8 > at + size {
        return none;
    }
    let tag = &b[xing..xing + 4];
    if tag != b"Xing" && tag != b"Info" {
        return none;
    }
    let samples = if v1 { 1152 } else { 576 };
    let flags = b[xing + 7];
    let mut o = xing + 8;
    let mut frames = -1i64;
    if flags & 1 != 0 && o + 4 <= at + size {
        frames = u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as i64;
        o += 4;
    }
    if flags & 2 != 0 {
        o += 4;
    }
    if flags & 4 != 0 {
        o += 100;
    }
    if flags & 8 != 0 {
        o += 4;
    }
    let (mut delay, mut padding) = (-1, -1);
    if o + 24 <= at + size && b[o..o + 4].iter().all(|&c| (0x20..=0x7E).contains(&c)) {
        delay = ((b[o + 21] as i32) << 4) | ((b[o + 22] as i32) >> 4);
        padding = ((b[o + 22] as i32 & 0x0F) << 8) | b[o + 23] as i32;
    }
    Info {
        info_length: at + size,
        samples,
        frames,
        delay,
        padding,
    }
}

/// The size of the layer III frame at `at`, or 0
pub fn frame_size(b: &[u8], at: usize) -> usize {
    if at + 4 > b.len() {
        return 0;
    }
    let version = (b[at + 1] >> 3) & 3;
    let layer = (b[at + 1] >> 1) & 3;
    let bitrate = ((b[at + 2] >> 4) & 0xF) as usize;
    let rate_idx = ((b[at + 2] >> 2) & 3) as usize;
    let padding = ((b[at + 2] >> 1) & 1) as i32;
    if version == 1 || layer != 1 || bitrate == 0 || bitrate == 15 || rate_idx == 3 {
        return 0;
    }
    let v1 = version == 3;
    let rate = RATE_V1[rate_idx]
        / if v1 {
            1
        } else if version == 2 {
            2
        } else {
            4
        };
    let kbps = if v1 {
        BITRATE_V1[bitrate]
    } else {
        BITRATE_V2[bitrate]
    };
    ((if v1 { 144 } else { 72 }) * kbps * 1000 / rate + padding) as usize
}

fn id3_length(b: &[u8]) -> usize {
    if b.len() >= 10 && &b[0..3] == b"ID3" {
        let size = ((b[6] as usize & 0x7F) << 21)
            | ((b[7] as usize & 0x7F) << 14)
            | ((b[8] as usize & 0x7F) << 7)
            | (b[9] as usize & 0x7F);
        return 10 + size + if b[5] & 0x10 != 0 { 10 } else { 0 };
    }
    0
}

/// The Info frame with a LAME tag that tells a decoder the delay and the padding, so the sound keeps its length and timing
pub fn info_frame(stream: &[u8], samples: i64, encoder_delay: i64) -> Vec<u8> {
    if stream.len() < 4 || stream[0] != 0xFF || (stream[1] & 0xE0) != 0xE0 {
        return Vec::new();
    }
    let v1 = ((stream[1] >> 3) & 3) == 3;
    let mono = ((stream[3] >> 6) & 3) == 3;
    let spf: i64 = if v1 { 1152 } else { 576 };
    let size = frame_size(stream, 0);
    if size < 4 + 32 + 120 + 24 {
        return Vec::new();
    }
    let mut frames = 0i64;
    let mut pos = 0usize;
    while pos + 4 <= stream.len() && stream[pos] == 0xFF && (stream[pos + 1] & 0xE0) == 0xE0 {
        let next = frame_size(stream, pos);
        if next == 0 || pos + next > stream.len() {
            break;
        }
        frames += 1;
        pos += next;
    }
    let delay = encoder_delay;
    let padding = frames * spf - delay - samples;
    if !(0..=4095).contains(&padding) || delay > 4095 {
        return Vec::new();
    }
    let mut frame = vec![0u8; size];
    frame[..4].copy_from_slice(&stream[..4]);
    let xing = 4 + if v1 {
        if mono { 17 } else { 32 }
    } else if mono {
        9
    } else {
        17
    };
    frame[xing..xing + 4].copy_from_slice(b"Info");
    frame[xing + 7] = 0x0F;
    frame[xing + 8..xing + 12].copy_from_slice(&(frames as u32).to_be_bytes());
    frame[xing + 12..xing + 16].copy_from_slice(&((size + pos) as u32).to_be_bytes());
    for i in 0..100 {
        frame[xing + 16 + i] = crate::jfmt::round(i as f64 * 256.0 / 100.0).min(255) as u8;
    }
    let tag = xing + 120;
    frame[tag..tag + 9].copy_from_slice(b"LAME3.98 ");
    frame[tag + 21] = (delay >> 4) as u8;
    frame[tag + 22] = (((delay & 0x0F) << 4) | (padding >> 8)) as u8;
    frame[tag + 23] = (padding & 0xFF) as u8;
    frame
}

// ---------------------------------------------------------------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------------------------------------------------------------

/// Encode a buffer as a constant bitrate MP3; 0 picks the default bitrate for the sample rate
pub fn encode(audio: &AudioBuffer, bitrate: i64) -> Result<Vec<u8>> {
    let kbps = if bitrate == 0 {
        default_bitrate(audio.rate())
    } else {
        bitrate
    };
    if audio.channels() > 2 {
        return Err(AudioError::new(
            UNSUPPORTED_FORMAT,
            format!(
                "MP3 holds mono or stereo audio but this buffer has {} channels. Use audioChannels() first",
                audio.channels()
            ),
        ));
    }
    if !SAMPLE_RATES.contains(&audio.rate()) {
        return Err(AudioError::new(
            UNSUPPORTED_FORMAT,
            format!(
                "MP3 cannot hold a sample rate of {} Hz. Use audioResample() to one of {}",
                audio.rate(),
                crate::jfmt::list(SAMPLE_RATES.iter().map(|r| r.to_string()))
            ),
        ));
    }
    let allowed = bitrates_for(audio.rate());
    if !allowed.contains(&kbps) {
        return Err(AudioError::new(
            INVALID_ARGUMENT,
            format!(
                "A bitrate of {kbps} kbps is not valid for {} Hz. Use one of {}",
                audio.rate(),
                crate::jfmt::list(allowed.iter().map(|r| r.to_string()))
            ),
        ));
    }
    if audio.frames() == 0 {
        return Err(AudioError::new(
            INVALID_ARGUMENT,
            "Cannot make an MP3 from empty audio",
        ));
    }
    match Lame::load() {
        Some(lame) => lame.encode(audio, kbps as c_int),
        None => {
            let ff = crate::ffmpeg::require(
                "Writing MP3 needs the LAME library (libmp3lame), which was not found, so it falls back to FFmpeg. Writing MP3",
            )?;
            let temp = std::env::temp_dir().join(format!(
                "bxaudio-mp3-{:08x}.mp3",
                crate::codec::files::random_u32()
            ));
            let wav = std::env::temp_dir().join(format!(
                "bxaudio-mp3-{:08x}.wav",
                crate::codec::files::random_u32()
            ));
            let result = (|| {
                std::fs::write(&wav, crate::codec::wav::encode(audio, 32)?)
                    .map_err(|e| AudioError::new(IO, format!("Could not encode the MP3: {e}")))?;
                let out = crate::ffmpeg::run(&[
                    ff.ffmpeg().to_string_lossy().into_owned(),
                    "-hide_banner".into(),
                    "-nostdin".into(),
                    "-v".into(),
                    "error".into(),
                    "-y".into(),
                    "-i".into(),
                    wav.to_string_lossy().into_owned(),
                    "-c:a".into(),
                    "libmp3lame".into(),
                    "-b:a".into(),
                    format!("{kbps}k"),
                    temp.to_string_lossy().into_owned(),
                ])?;
                if out.exit != 0 {
                    return Err(AudioError::new(
                        crate::error::FFMPEG_FAILED,
                        format!("FFmpeg failed: {}", out.err.trim()),
                    ));
                }
                std::fs::read(&temp)
                    .map_err(|e| AudioError::new(IO, format!("Could not encode the MP3: {e}")))
            })();
            let _ = std::fs::remove_file(&temp);
            let _ = std::fs::remove_file(&wav);
            result
        }
    }
}

type Gfp = *mut c_void;

/// The functions of the LAME library this module uses
struct Lame {
    _lib: libloading::Library,
    init: unsafe extern "C" fn() -> Gfp,
    set_in_samplerate: unsafe extern "C" fn(Gfp, c_int) -> c_int,
    set_out_samplerate: unsafe extern "C" fn(Gfp, c_int) -> c_int,
    set_num_channels: unsafe extern "C" fn(Gfp, c_int) -> c_int,
    set_brate: unsafe extern "C" fn(Gfp, c_int) -> c_int,
    set_quality: unsafe extern "C" fn(Gfp, c_int) -> c_int,
    set_mode: unsafe extern "C" fn(Gfp, c_int) -> c_int,
    set_write_vbr_tag: unsafe extern "C" fn(Gfp, c_int) -> c_int,
    init_params: unsafe extern "C" fn(Gfp) -> c_int,
    encode_buffer: unsafe extern "C" fn(
        Gfp,
        *const c_short,
        *const c_short,
        c_int,
        *mut c_uchar,
        c_int,
    ) -> c_int,
    encode_flush: unsafe extern "C" fn(Gfp, *mut c_uchar, c_int) -> c_int,
    get_encoder_delay: unsafe extern "C" fn(Gfp) -> c_int,
    close: unsafe extern "C" fn(Gfp) -> c_int,
}

impl Lame {
    fn candidates() -> Vec<String> {
        let mut names = Vec::new();
        if let Ok(path) = std::env::var("BX_AUDIO_LAME") {
            if !path.trim().is_empty() {
                names.push(path.trim().to_string());
            }
        }
        if cfg!(target_os = "macos") {
            names.extend(
                [
                    "libmp3lame.0.dylib",
                    "libmp3lame.dylib",
                    "/opt/homebrew/lib/libmp3lame.dylib",
                    "/usr/local/lib/libmp3lame.dylib",
                ]
                .map(String::from),
            );
        } else if cfg!(windows) {
            names.extend(["libmp3lame.dll", "lame_enc.dll", "mp3lame.dll"].map(String::from));
        } else {
            names.extend(["libmp3lame.so.0", "libmp3lame.so"].map(String::from));
        }
        names
    }

    fn load() -> Option<Lame> {
        for name in Self::candidates() {
            // Loading a library runs its initializers; LAME's are plain C
            let Ok(lib) = (unsafe { libloading::Library::new(&name) }) else {
                continue;
            };
            if let Some(lame) = unsafe { Self::bind(lib) } {
                return Some(lame);
            }
        }
        None
    }

    unsafe fn bind(lib: libloading::Library) -> Option<Lame> {
        unsafe {
            macro_rules! f {
                ($name:literal) => {
                    *lib.get($name).ok()?
                };
            }
            Some(Lame {
                init: f!(b"lame_init\0"),
                set_in_samplerate: f!(b"lame_set_in_samplerate\0"),
                set_out_samplerate: f!(b"lame_set_out_samplerate\0"),
                set_num_channels: f!(b"lame_set_num_channels\0"),
                set_brate: f!(b"lame_set_brate\0"),
                set_quality: f!(b"lame_set_quality\0"),
                set_mode: f!(b"lame_set_mode\0"),
                set_write_vbr_tag: f!(b"lame_set_bWriteVbrTag\0"),
                init_params: f!(b"lame_init_params\0"),
                encode_buffer: f!(b"lame_encode_buffer\0"),
                encode_flush: f!(b"lame_encode_flush\0"),
                get_encoder_delay: f!(b"lame_get_encoder_delay\0"),
                close: f!(b"lame_close\0"),
                _lib: lib,
            })
        }
    }

    fn encode(&self, audio: &AudioBuffer, kbps: c_int) -> Result<Vec<u8>> {
        let fail = |what: &str| AudioError::new(IO, format!("Could not encode the MP3: {what}"));
        let channels = audio.channels();
        let frames = audio.frames();
        unsafe {
            let gfp = (self.init)();
            if gfp.is_null() {
                return Err(fail("LAME could not start"));
            }
            struct Close<'a>(&'a Lame, Gfp);
            impl Drop for Close<'_> {
                fn drop(&mut self) {
                    unsafe { (self.0.close)(self.1) };
                }
            }
            let _close = Close(self, gfp);
            (self.set_in_samplerate)(gfp, audio.rate());
            (self.set_out_samplerate)(gfp, audio.rate());
            (self.set_num_channels)(gfp, channels as c_int);
            (self.set_brate)(gfp, kbps);
            (self.set_quality)(gfp, 2);
            // joint stereo for two channels, mono for one: what LAME picks by itself
            (self.set_mode)(gfp, if channels == 1 { 3 } else { 1 });
            (self.set_write_vbr_tag)(gfp, 0);
            if (self.init_params)(gfp) < 0 {
                return Err(fail("LAME refused the settings"));
            }
            const BLOCK: usize = 4096;
            let mut quantizer = Quantizer::new(audio, 16);
            let mut left = vec![0i16; BLOCK];
            let mut right = vec![0i16; BLOCK];
            let mut out = vec![0u8; BLOCK * 5 / 4 + 7200];
            let mut mp3 = Vec::with_capacity((frames / 8).max(1024));
            let mut start = 0;
            while start < frames {
                let count = BLOCK.min(frames - start);
                for i in 0..count {
                    left[i] = quantizer.next(audio.channel(0)[start + i]) as i16;
                    if channels == 2 {
                        right[i] = quantizer.next(audio.channel(1)[start + i]) as i16;
                    }
                }
                let r = if channels == 2 {
                    right.as_ptr()
                } else {
                    left.as_ptr()
                };
                let written = (self.encode_buffer)(
                    gfp,
                    left.as_ptr(),
                    r,
                    count as c_int,
                    out.as_mut_ptr(),
                    out.len() as c_int,
                );
                if written < 0 {
                    return Err(fail(&format!("LAME error {written}")));
                }
                mp3.extend_from_slice(&out[..written as usize]);
                start += count;
            }
            let written = (self.encode_flush)(gfp, out.as_mut_ptr(), out.len() as c_int);
            if written < 0 {
                return Err(fail(&format!("LAME error {written}")));
            }
            mp3.extend_from_slice(&out[..written as usize]);
            let delay = (self.get_encoder_delay)(gfp) as i64;
            let info = info_frame(&mp3, frames as i64, delay);
            let mut file = info;
            file.extend_from_slice(&mp3);
            Ok(file)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_with_the_length_and_timing_kept() {
        let rate = 44100;
        let mut left = vec![0f32; rate as usize];
        left[10000] = 0.9;
        left[10001] = -0.9;
        let audio = AudioBuffer::new(vec![left.clone(), left], rate).unwrap();
        let Ok(bytes) = encode(&audio, 192) else {
            eprintln!("no LAME or FFmpeg here, skipped");
            return;
        };
        assert!(looks_like_mp3(&bytes));
        let back = decode(&bytes).unwrap();
        assert_eq!(back.frames(), audio.frames(), "length kept");
        let peak = back
            .channel(0)
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
            .unwrap()
            .0;
        assert!((peak as i64 - 10000).abs() <= 2, "click at {peak}");
    }
}
