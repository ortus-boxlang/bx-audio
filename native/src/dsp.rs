//! Basic signal operations, a port of the JVM `Dsp` class. Every operation returns a new buffer.

use crate::buffer::{AudioBuffer, MAX_CHANNELS, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
use crate::error::{Result, TOO_LARGE, err, invalid};
use crate::jfmt::{self, d};
use std::f64::consts::PI;

const RESAMPLE_HALF_TAPS: f64 = 32.0;

/// Filter state below this is set to zero (-600 dB)
pub const SILENCE: f64 = 1e-30;

/// The filter types of [`filter`]
pub const FILTER_TYPES: [&str; 4] = ["lowpass", "highpass", "bandpass", "notch"];

/// Decibels to a linear gain factor
pub fn db_to_linear(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

/// A linear gain factor to decibels
pub fn linear_to_db(linear: f64) -> f64 {
    20.0 * linear.log10()
}

/// Apply a gain in dB
pub fn gain(audio: &AudioBuffer, db: f64) -> Result<AudioBuffer> {
    require_db(db, "db")?;
    scale(audio, db_to_linear(db) as f32)
}

/// Position in the stereo field with a constant power law
pub fn pan(audio: &AudioBuffer, pan: f64) -> Result<AudioBuffer> {
    require_finite(pan, "pan")?;
    if !(-1.0..=1.0).contains(&pan) {
        return invalid(format!("Pan must be between -1 and 1 but was {}", d(pan)));
    }
    let frames = audio.frames();
    if audio.channels() == 1 {
        let angle = (pan + 1.0) * PI / 4.0;
        let left = angle.cos() as f32;
        let right = angle.sin() as f32;
        let input = audio.channel(0);
        let l: Vec<f32> = input.iter().map(|&x| x * left).collect();
        let r: Vec<f32> = input.iter().map(|&x| x * right).collect();
        return AudioBuffer::new(vec![l, r], audio.rate());
    }
    if audio.channels() == 2 {
        let left = if pan > 0.0 {
            (pan * PI / 2.0).cos() as f32
        } else {
            1.0
        };
        let right = if pan < 0.0 {
            (-pan * PI / 2.0).cos() as f32
        } else {
            1.0
        };
        let l: Vec<f32> = audio.channel(0).iter().map(|&x| x * left).collect();
        let r: Vec<f32> = audio.channel(1).iter().map(|&x| x * right).collect();
        debug_assert_eq!(l.len(), frames);
        return AudioBuffer::new(vec![l, r], audio.rate());
    }
    invalid(format!(
        "Pan works on mono or stereo audio but this buffer has {} channels",
        audio.channels()
    ))
}

/// Fade in at the start and out at the end
pub fn fade(audio: &AudioBuffer, fade_in: f64, fade_out: f64, smooth: bool) -> Result<AudioBuffer> {
    require_finite(fade_in, "fadeIn")?;
    require_finite(fade_out, "fadeOut")?;
    if fade_in < 0.0 || fade_out < 0.0 {
        return invalid("Fade lengths cannot be negative");
    }
    let frames = audio.frames();
    let in_frames = (frames as i64).min(jfmt::round(fade_in * audio.rate() as f64)) as usize;
    let out_frames = (frames as i64).min(jfmt::round(fade_out * audio.rate() as f64)) as usize;
    let mut out = audio.clone();
    for ch in 0..out.channels() {
        let data = out.channel_mut(ch);
        for i in 0..in_frames {
            data[i] *= ramp(i as f64 / in_frames as f64, smooth);
        }
        for i in 0..out_frames {
            data[frames - 1 - i] *= ramp(i as f64 / out_frames as f64, smooth);
        }
    }
    Ok(out)
}

/// Scale so the peak sits at a target level
pub fn normalize(audio: &AudioBuffer, target_db: f64) -> Result<AudioBuffer> {
    require_db(target_db, "targetDb")?;
    let peak = audio.peak();
    if peak < 1e-12f32 {
        return Ok(audio.clone());
    }
    scale(audio, (db_to_linear(target_db) / peak as f64) as f32)
}

/// Cut out a section
pub fn trim(audio: &AudioBuffer, start: f64, end: f64) -> Result<AudioBuffer> {
    require_finite(start, "start")?;
    require_finite(end, "end")?;
    if start < 0.0 || end < start {
        return invalid(format!(
            "Trim needs 0 <= start <= end but got start {} and end {}",
            d(start),
            d(end)
        ));
    }
    let frames = audio.frames() as i64;
    let from = frames.min(jfmt::round(start * audio.rate() as f64)) as usize;
    let to = frames.min(jfmt::round(end * audio.rate() as f64)) as usize;
    let out = audio.data().iter().map(|c| c[from..to].to_vec()).collect();
    AudioBuffer::new(out, audio.rate())
}

/// Join buffers end to end
pub fn concat(parts: &[&AudioBuffer]) -> Result<AudioBuffer> {
    if parts.is_empty() {
        return invalid("Concat needs at least one audio buffer");
    }
    let first = parts[0];
    let mut total: u64 = 0;
    for part in parts {
        if part.channels() != first.channels() || part.rate() != first.rate() {
            return invalid(format!(
                "Cannot join audio with different formats: {} and {}. Use audioChannels() and audioResample() to match them first",
                first.describe(),
                part.describe()
            ));
        }
        total += part.frames() as u64;
    }
    if total > i32::MAX as u64 {
        return err(TOO_LARGE, "The joined audio is too long to hold in memory");
    }
    let mut out = vec![Vec::with_capacity(total as usize); first.channels()];
    for (ch, dst) in out.iter_mut().enumerate() {
        for part in parts {
            dst.extend_from_slice(part.channel(ch));
        }
    }
    AudioBuffer::new(out, first.rate())
}

/// Add buffers together, all starting at time 0
pub fn mix(parts: &[&AudioBuffer]) -> Result<AudioBuffer> {
    if parts.is_empty() {
        return invalid("Mix needs at least one audio buffer");
    }
    let first = parts[0];
    let mut frames = 0;
    for part in parts {
        if part.channels() != first.channels() || part.rate() != first.rate() {
            return invalid(format!(
                "Cannot mix audio with different formats: {} and {}. Use audioChannels() and audioResample() to match them first",
                first.describe(),
                part.describe()
            ));
        }
        frames = frames.max(part.frames());
    }
    let mut out = vec![vec![0f32; frames]; first.channels()];
    for part in parts {
        for (ch, dst) in out.iter_mut().enumerate() {
            for (o, &x) in dst.iter_mut().zip(part.channel(ch)) {
                *o += x;
            }
        }
    }
    AudioBuffer::new(out, first.rate())
}

/// Play the audio backwards
pub fn reverse(audio: &AudioBuffer) -> Result<AudioBuffer> {
    let out = audio
        .data()
        .iter()
        .map(|c| c.iter().rev().copied().collect())
        .collect();
    AudioBuffer::new(out, audio.rate())
}

/// Warm limiting through a tanh curve
pub fn saturate(audio: &AudioBuffer, drive: f64, level: f64) -> Result<AudioBuffer> {
    require_finite(drive, "drive")?;
    require_finite(level, "level")?;
    if drive <= 0.0 {
        return invalid(format!("Drive must be more than 0 but was {}", d(drive)));
    }
    if !(0.0..=1.0).contains(&level) {
        return invalid(format!(
            "Level must be between 0 and 1 but was {}",
            d(level)
        ));
    }
    let peak = audio.peak();
    if peak == 0.0 {
        return Ok(audio.clone());
    }
    let norm = drive.tanh();
    let out = audio
        .data()
        .iter()
        .map(|c| {
            c.iter()
                .map(|&x| ((((x / peak) as f64) * drive).tanh() / norm * level) as f32)
                .collect()
        })
        .collect();
    AudioBuffer::new(out, audio.rate())
}

/// The coefficients of an RBJ biquad divided by a0: b0, b1, b2, a1, a2
pub fn biquad(kind: &str, cutoff: f64, q: f64, rate: i32) -> [f64; 5] {
    let w0 = 2.0 * PI * cutoff / rate as f64;
    let cos = w0.cos();
    let alpha = w0.sin() / (2.0 * q);
    let (b0, b1, b2) = match kind {
        "lowpass" => ((1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0),
        "highpass" => ((1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0),
        "bandpass" => (alpha, 0.0, -alpha),
        _ => (1.0, -2.0 * cos, 1.0),
    };
    let a0 = 1.0 + alpha;
    [
        b0 / a0,
        b1 / a0,
        b2 / a0,
        -2.0 * cos / a0,
        (1.0 - alpha) / a0,
    ]
}

/// Run the audio through a second order filter
pub fn filter(audio: &AudioBuffer, kind: &str, cutoff: f64, q: f64) -> Result<AudioBuffer> {
    let k = kind.to_lowercase();
    if !FILTER_TYPES.contains(&k.as_str()) {
        return invalid(format!(
            "Unknown filter type [{kind}]. Use one of {}",
            jfmt::list(&FILTER_TYPES)
        ));
    }
    require_finite(cutoff, "cutoff")?;
    require_finite(q, "q")?;
    let nyquist = audio.rate() as f64 / 2.0;
    if cutoff <= 0.0 || cutoff >= nyquist {
        return invalid(format!(
            "The cutoff must be above 0 and below {} Hz but was {}",
            d(nyquist),
            d(cutoff)
        ));
    }
    if q <= 0.0 || q > 100.0 {
        return invalid(format!(
            "Q must be above 0 and at most 100 but was {}",
            d(q)
        ));
    }
    let c = biquad(&k, cutoff, q, audio.rate());
    let out = audio
        .data()
        .iter()
        .map(|input| run_biquad(input, &c))
        .collect();
    AudioBuffer::new(out, audio.rate())
}

/// One channel through a biquad, from rest
pub fn run_biquad(input: &[f32], c: &[f64; 5]) -> Vec<f32> {
    let [b0, b1, b2, a1, a2] = *c;
    let (mut x1, mut x2, mut y1, mut y2) = (0f64, 0f64, 0f64, 0f64);
    let mut out = Vec::with_capacity(input.len());
    for &s in input {
        let x = s as f64;
        let mut y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        if y.abs() < SILENCE {
            y = 0.0;
        }
        x2 = x1;
        x1 = x;
        y2 = y1;
        y1 = y;
        out.push(y as f32);
    }
    out
}

/// Convert the channel count: mono to any, any to mono
pub fn to_channels(audio: &AudioBuffer, channels: i64) -> Result<AudioBuffer> {
    if channels < 1 || channels > MAX_CHANNELS as i64 {
        return invalid(format!(
            "Channels must be between 1 and {MAX_CHANNELS} but was {channels}"
        ));
    }
    let channels = channels as usize;
    if channels == audio.channels() {
        return Ok(audio.clone());
    }
    let frames = audio.frames();
    if audio.channels() == 1 {
        return AudioBuffer::new(vec![audio.channel(0).to_vec(); channels], audio.rate());
    }
    if channels == 1 {
        let mut mono = vec![0f32; frames];
        let scale = 1f32 / audio.channels() as f32;
        for ch in 0..audio.channels() {
            for (m, &x) in mono.iter_mut().zip(audio.channel(ch)) {
                *m += x * scale;
            }
        }
        return AudioBuffer::new(vec![mono], audio.rate());
    }
    invalid(format!(
        "Cannot convert {} channels to {channels}, only to or from mono",
        audio.channels()
    ))
}

/// Change the sample rate with a windowed sinc filter
pub fn resample(audio: &AudioBuffer, target: i64) -> Result<AudioBuffer> {
    if target < MIN_SAMPLE_RATE as i64 || target > MAX_SAMPLE_RATE as i64 {
        return invalid(format!(
            "Sample rate must be between {MIN_SAMPLE_RATE} and {MAX_SAMPLE_RATE} Hz but was {target}"
        ));
    }
    let target = target as i32;
    if target == audio.rate() {
        return Ok(audio.clone());
    }
    let in_frames = audio.frames();
    let ratio = target as f64 / audio.rate() as f64;
    let out_long = jfmt::round(in_frames as f64 * ratio);
    if out_long > i32::MAX as i64 {
        return err(
            TOO_LARGE,
            "The resampled audio is too long to hold in memory",
        );
    }
    let out_frames = out_long as usize;
    let cutoff = 1f64.min(ratio);
    let half_width = RESAMPLE_HALF_TAPS / cutoff;
    let mut out = vec![vec![0f32; out_frames]; audio.channels()];
    let g = gcd(target as i64, audio.rate() as i64);
    let p = target as i64 / g;
    let q = audio.rate() as i64 / g;
    let taps = (2.0 * half_width) as i64 + 3;
    if p * taps > 4_000_000 {
        resample_direct(audio, &mut out, ratio, cutoff, half_width);
        return AudioBuffer::new(out, target);
    }
    let phases = p as usize;
    let mut weights: Vec<Vec<f64>> = Vec::with_capacity(phases);
    let mut first_offset = vec![0i64; phases];
    for phase in 0..phases {
        let frac = phase as f64 / phases as f64;
        let first = (frac - half_width).ceil() as i64;
        let last = (frac + half_width).floor() as i64;
        let n = (last - first + 1) as usize;
        let mut w = vec![0f64; n];
        let mut sum = 0f64;
        for (k, wk) in w.iter_mut().enumerate() {
            let x = (first + k as i64) as f64 - frac;
            *wk = cutoff * sinc(x * cutoff) * window(x / half_width);
            sum += *wk;
        }
        for wk in w.iter_mut() {
            *wk /= sum;
        }
        weights.push(w);
        first_offset[phase] = first;
    }
    for (ch, result) in out.iter_mut().enumerate() {
        let input = audio.channel(ch);
        for (o, r) in result.iter_mut().enumerate() {
            let position = o as i64 * q;
            let base = position / p;
            let phase = (position % p) as usize;
            let w = &weights[phase];
            let first = base + first_offset[phase];
            let n = w.len() as i64;
            let mut acc = 0f64;
            if first >= 0 && first + n <= in_frames as i64 {
                let start = first as usize;
                for (k, &wk) in w.iter().enumerate() {
                    acc += input[start + k] as f64 * wk;
                }
            } else {
                let mut inside = 0f64;
                for (k, &wk) in w.iter().enumerate() {
                    let idx = first + k as i64;
                    if idx >= 0 && idx < in_frames as i64 {
                        acc += input[idx as usize] as f64 * wk;
                        inside += wk;
                    }
                }
                acc = if inside != 0.0 { acc / inside } else { 0.0 };
            }
            *r = acc as f32;
        }
    }
    AudioBuffer::new(out, target)
}

fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn resample_direct(
    audio: &AudioBuffer,
    out: &mut [Vec<f32>],
    ratio: f64,
    cutoff: f64,
    half_width: f64,
) {
    let in_frames = audio.frames() as i64;
    let out_frames = out[0].len();
    let mut w = vec![0f64; (2.0 * half_width) as usize + 3];
    for o in 0..out_frames {
        let center = o as f64 / ratio;
        let first = (center - half_width).ceil() as i64;
        let last = (center + half_width).floor() as i64;
        let n = (last - first + 1) as usize;
        let mut sum = 0f64;
        for k in 0..n {
            let x = (first + k as i64) as f64 - center;
            w[k] = cutoff * sinc(x * cutoff) * window(x / half_width);
            sum += w[k];
        }
        let mut inside = 0f64;
        for k in 0..n {
            let idx = first + k as i64;
            if idx >= 0 && idx < in_frames {
                inside += w[k];
            }
        }
        let norm = if inside != 0.0 { sum / inside } else { 1.0 };
        for (ch, dst) in out.iter_mut().enumerate() {
            let input = audio.channel(ch);
            let mut acc = 0f64;
            for k in 0..n {
                let idx = first + k as i64;
                if idx >= 0 && idx < in_frames {
                    acc += input[idx as usize] as f64 * w[k];
                }
            }
            dst[o] = (acc * norm / sum) as f32;
        }
    }
}

/// Multiply every sample by a factor
pub fn scale(audio: &AudioBuffer, factor: f32) -> Result<AudioBuffer> {
    let out = audio
        .data()
        .iter()
        .map(|c| c.iter().map(|&x| x * factor).collect())
        .collect();
    AudioBuffer::new(out, audio.rate())
}

fn ramp(t: f64, smooth: bool) -> f32 {
    (if smooth {
        0.5 - 0.5 * (PI * t).cos()
    } else {
        t
    }) as f32
}

/// sin(pi x) / (pi x)
pub fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    let px = PI * x;
    px.sin() / px
}

fn window(x: f64) -> f64 {
    if x.abs() >= 1.0 {
        0.0
    } else {
        0.5 + 0.5 * (PI * x).cos()
    }
}

/// A number must be finite
pub fn require_finite(value: f64, name: &str) -> Result<()> {
    if !value.is_finite() {
        return invalid(format!(
            "The {name} argument must be a finite number but was {}",
            d(value)
        ));
    }
    Ok(())
}

/// A decibel value must be finite and within 200 dB of zero
pub fn require_db(value: f64, name: &str) -> Result<()> {
    require_finite(value, name)?;
    if value.abs() > 200.0 {
        return invalid(format!(
            "The {name} argument must be between -200 and 200 dB but was {}",
            d(value)
        ));
    }
    Ok(())
}
