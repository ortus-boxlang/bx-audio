//! Delay, reverb, chorus, compressor, limiter, EQ and convolution: ports of `Effects`, `Dynamics`, `Eq` and `Convolution`

use crate::buffer::AudioBuffer;
use crate::dsp::{db_to_linear, gain, linear_to_db, require_db, require_finite, resample};
use crate::error::{AudioError, Result, TOO_LARGE, invalid};
use crate::fft::{Fft, next_power_of_two};
use crate::jfmt::{d, round};
use std::f64::consts::PI;

/// The longest tail picked by itself
pub const MAX_AUTO_TAIL_SECONDS: f64 = 10.0;
/// The longest tail that can be asked for
pub const MAX_TAIL_SECONDS: f64 = 60.0;
const COMB_TUNING: [i32; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS_TUNING: [i32; 4] = [556, 441, 341, 225];
const STEREO_SPREAD: i32 = 23;
const FIXED_GAIN: f64 = 0.015;
const WET_SCALE: f64 = 3.0;
const ALLPASS_FEEDBACK: f64 = 0.5;
const CHORUS_BASE_SECONDS: f64 = 0.02;

fn require_mix(mix: f64) -> Result<()> {
    if !(0.0..=1.0).contains(&mix) {
        return invalid(format!("Mix must be between 0 and 1 but was {}", d(mix)));
    }
    Ok(())
}

fn tail_frames(seconds: f64, rate: i32) -> Result<usize> {
    require_finite(seconds, "tail")?;
    if !(0.0..=MAX_TAIL_SECONDS).contains(&seconds) {
        return invalid(format!(
            "The tail must be between 0 and {} seconds but was {}",
            d(MAX_TAIL_SECONDS),
            d(seconds)
        ));
    }
    Ok(round(seconds * rate as f64) as usize)
}

fn output_frames(audio: &AudioBuffer, tail: usize) -> Result<usize> {
    let frames = audio.frames() as i64 + tail as i64;
    if frames * audio.channels() as i64 > i32::MAX as i64 - 8 {
        return Err(AudioError::new(
            TOO_LARGE,
            "The result would be too long to hold in memory",
        ));
    }
    Ok(frames as usize)
}

/// An echo: `time` seconds apart, each repeat `feedback` as loud, mixed in at `mix`
pub fn delay(
    audio: &AudioBuffer,
    time: f64,
    feedback: f64,
    mix: f64,
    ping_pong: bool,
    tail_seconds: Option<f64>,
) -> Result<AudioBuffer> {
    require_finite(time, "time")?;
    require_finite(feedback, "feedback")?;
    require_finite(mix, "mix")?;
    if !(0.001..=5.0).contains(&time) {
        return invalid(format!(
            "The delay time must be between 0.001 and 5 seconds but was {}",
            d(time)
        ));
    }
    if !(0.0..=0.95).contains(&feedback) {
        return invalid(format!(
            "Feedback must be between 0 and 0.95 but was {}",
            d(feedback)
        ));
    }
    require_mix(mix)?;
    if ping_pong && audio.channels() != 2 {
        return invalid(format!(
            "Ping pong needs stereo audio but this buffer has {} channel(s)",
            audio.channels()
        ));
    }
    let rate = audio.rate();
    let dl = round(time * rate as f64).max(1) as usize;
    let tail = match tail_seconds {
        Some(t) => tail_frames(t, rate)?,
        None if feedback == 0.0 => dl,
        None => {
            let repeats = (0.001f64.ln() / feedback.ln()).ceil();
            (repeats * dl as f64)
                .min(MAX_AUTO_TAIL_SECONDS * rate as f64)
                .max(dl as f64) as usize
        }
    };
    let frames = output_frames(audio, tail)?;
    let ch = audio.channels();
    let mut out = vec![vec![0f32; frames]; ch];
    let dry = (1.0 - mix) as f32;
    let wet_gain = mix as f32;
    let fb = feedback as f32;
    if ping_pong {
        let mut wet_l = vec![0f32; frames];
        let mut wet_r = vec![0f32; frames];
        let left = audio.channel(0);
        let right = audio.channel(1);
        for n in dl..frames {
            let src = n - dl;
            let m = if src < left.len() {
                (left[src] + right[src]) * 0.5
            } else {
                0.0
            };
            wet_r[n] = m + fb * wet_l[src];
            wet_l[n] = fb * wet_r[src];
        }
        for n in 0..frames {
            out[0][n] = (if n < left.len() { left[n] * dry } else { 0.0 }) + wet_l[n] * wet_gain;
            out[1][n] = (if n < right.len() { right[n] * dry } else { 0.0 }) + wet_r[n] * wet_gain;
        }
    } else {
        for (c, column) in out.iter_mut().enumerate() {
            let input = audio.channel(c);
            let mut wet = vec![0f32; frames];
            for n in dl..frames {
                let src = n - dl;
                wet[n] = (if src < input.len() { input[src] } else { 0.0 }) + fb * wet[src];
            }
            for n in 0..frames {
                column[n] =
                    (if n < input.len() { input[n] * dry } else { 0.0 }) + wet[n] * wet_gain;
            }
        }
    }
    AudioBuffer::new(out, rate)
}

/// A Freeverb room
pub fn reverb(
    audio: &AudioBuffer,
    room: f64,
    damp: f64,
    mix: f64,
    tail_seconds: Option<f64>,
) -> Result<AudioBuffer> {
    require_finite(room, "room")?;
    require_finite(damp, "damp")?;
    require_finite(mix, "mix")?;
    if !(0.0..=1.0).contains(&room) || !(0.0..=1.0).contains(&damp) {
        return invalid(format!(
            "Room and damp must be between 0 and 1 but were {} and {}",
            d(room),
            d(damp)
        ));
    }
    require_mix(mix)?;
    if audio.channels() > 2 {
        return invalid(format!(
            "Reverb works on mono or stereo audio but this buffer has {} channels",
            audio.channels()
        ));
    }
    let rate = audio.rate();
    let tail = match tail_seconds {
        Some(t) => tail_frames(t, rate)?,
        None => round((0.5 + 6.0 * room) * rate as f64) as usize,
    };
    let frames = output_frames(audio, tail)?;
    let ch = audio.channels();
    let mut input = vec![0f64; frames];
    for c in 0..ch {
        for (n, &v) in audio.channel(c).iter().enumerate() {
            input[n] += v as f64 * FIXED_GAIN * if ch == 1 { 2.0 } else { 1.0 };
        }
    }
    let feedback = room * 0.28 + 0.7;
    let damping = damp * 0.4;
    let dry = (1.0 - mix) as f32;
    let mut out = vec![vec![0f32; frames]; ch];
    for (c, column) in out.iter_mut().enumerate() {
        let wet = freeverb_channel(
            &input,
            rate,
            if c == 0 { 0 } else { STEREO_SPREAD },
            feedback,
            damping,
        );
        let src = audio.channel(c);
        for n in 0..frames {
            column[n] = (if n < src.len() { src[n] * dry } else { 0.0 })
                + (wet[n] * WET_SCALE * mix) as f32;
        }
    }
    AudioBuffer::new(out, rate)
}

fn freeverb_channel(
    input: &[f64],
    rate: i32,
    spread: i32,
    feedback: f64,
    damping: f64,
) -> Vec<f64> {
    let scale = rate as f64 / 44100.0;
    let mut comb: Vec<Vec<f64>> = COMB_TUNING
        .iter()
        .map(|t| vec![0.0; round((t + spread) as f64 * scale).max(1) as usize])
        .collect();
    let mut comb_pos = [0usize; 8];
    let mut comb_store = [0f64; 8];
    let mut ap: Vec<Vec<f64>> = ALLPASS_TUNING
        .iter()
        .map(|t| vec![0.0; round((t + spread) as f64 * scale).max(1) as usize])
        .collect();
    let mut ap_pos = [0usize; 4];
    let mut out = vec![0f64; input.len()];
    for n in 0..input.len() {
        let mut sum = 0.0;
        for i in 0..comb.len() {
            let buf = &mut comb[i];
            let y = buf[comb_pos[i]];
            comb_store[i] = y * (1.0 - damping) + comb_store[i] * damping;
            buf[comb_pos[i]] = input[n] + comb_store[i] * feedback;
            comb_pos[i] = (comb_pos[i] + 1) % buf.len();
            sum += y;
        }
        for i in 0..ap.len() {
            let buf = &mut ap[i];
            let held = buf[ap_pos[i]];
            let y = -sum + held;
            buf[ap_pos[i]] = sum + held * ALLPASS_FEEDBACK;
            ap_pos[i] = (ap_pos[i] + 1) % buf.len();
            sum = y;
        }
        out[n] = sum;
    }
    out
}

/// A chorus: a copy whose delay swings with a sine
pub fn chorus(audio: &AudioBuffer, rate: f64, depth: f64, mix: f64) -> Result<AudioBuffer> {
    require_finite(rate, "rate")?;
    require_finite(depth, "depth")?;
    require_finite(mix, "mix")?;
    if !(0.01..=20.0).contains(&rate) {
        return invalid(format!(
            "The chorus rate must be between 0.01 and 20 Hz but was {}",
            d(rate)
        ));
    }
    if !(0.0..=0.01).contains(&depth) {
        return invalid(format!(
            "The chorus depth must be between 0 and 0.01 seconds but was {}",
            d(depth)
        ));
    }
    require_mix(mix)?;
    let sr = audio.rate();
    let frames = audio.frames();
    let base = CHORUS_BASE_SECONDS * sr as f64;
    let swing = depth * sr as f64;
    let mut out = vec![vec![0f32; frames]; audio.channels()];
    for (c, column) in out.iter_mut().enumerate() {
        let input = audio.channel(c);
        let phase = c as f64 * PI / 2.0;
        for n in 0..frames {
            let pos =
                n as f64 - (base + swing * (2.0 * PI * rate * n as f64 / sr as f64 + phase).sin());
            let mut wet = 0.0;
            if pos >= 0.0 {
                let i = pos as usize;
                let f = pos - i as f64;
                let a = input[i] as f64;
                let b = if i + 1 < frames {
                    input[i + 1] as f64
                } else {
                    0.0
                };
                wet = a + (b - a) * f;
            }
            column[n] = (input[n] as f64 * (1.0 - mix) + wet * mix) as f32;
        }
    }
    AudioBuffer::new(out, sr)
}

fn coefficient(ms: f64, rate: i32) -> f64 {
    if ms <= 0.0 {
        0.0
    } else {
        (-1.0 / (ms / 1000.0 * rate as f64)).exp()
    }
}

fn gain_reduction(level: f64, threshold: f64, ratio: f64, knee: f64) -> f64 {
    let over = level - threshold;
    if knee > 0.0 && over.abs() <= knee / 2.0 {
        let x = over + knee / 2.0;
        return (1.0 - 1.0 / ratio) * x * x / (2.0 * knee);
    }
    if over > 0.0 {
        over * (1.0 - 1.0 / ratio)
    } else {
        0.0
    }
}

/// A feed forward compressor on the peak of all channels
pub fn compress(
    audio: &AudioBuffer,
    threshold_db: f64,
    ratio: f64,
    attack_ms: f64,
    release_ms: f64,
    knee_db: f64,
    makeup_db: f64,
) -> Result<AudioBuffer> {
    require_finite(ratio, "ratio")?;
    require_db(threshold_db, "thresholdDb")?;
    require_db(makeup_db, "makeupDb")?;
    require_finite(attack_ms, "attackMs")?;
    require_finite(release_ms, "releaseMs")?;
    require_finite(knee_db, "kneeDb")?;
    if !(1.0..=100.0).contains(&ratio) {
        return invalid(format!(
            "The ratio must be between 1 and 100 but was {}",
            d(ratio)
        ));
    }
    if threshold_db > 0.0 || threshold_db < -100.0 {
        return invalid(format!(
            "The threshold must be between -100 and 0 dB but was {}",
            d(threshold_db)
        ));
    }
    if attack_ms < 0.0 || release_ms < 0.0 || knee_db < 0.0 {
        return invalid("Attack, release and knee cannot be negative");
    }
    let rate = audio.rate();
    let attack = coefficient(attack_ms, rate);
    let release = coefficient(release_ms, rate);
    let makeup = db_to_linear(makeup_db);
    let frames = audio.frames();
    let chs = audio.channels();
    let mut out = vec![vec![0f32; frames]; chs];
    let mut reduction = 0.0;
    for i in 0..frames {
        let mut peak = 0f64;
        for ch in 0..chs {
            peak = peak.max(audio.channel(ch)[i].abs() as f64);
        }
        let level = if peak <= 1e-9 {
            -180.0
        } else {
            20.0 * peak.log10()
        };
        let target = gain_reduction(level, threshold_db, ratio, knee_db);
        let c = if target > reduction { attack } else { release };
        reduction = c * reduction + (1.0 - c) * target;
        let g = db_to_linear(-reduction) * makeup;
        for ch in 0..chs {
            out[ch][i] = (audio.channel(ch)[i] as f64 * g) as f32;
        }
    }
    AudioBuffer::new(out, rate)
}

/// A compressor whose make up gain gives back the RMS level it took
pub fn compress_matched(
    audio: &AudioBuffer,
    threshold_db: f64,
    ratio: f64,
    attack_ms: f64,
    release_ms: f64,
    knee_db: f64,
) -> Result<AudioBuffer> {
    let out = compress(
        audio,
        threshold_db,
        ratio,
        attack_ms,
        release_ms,
        knee_db,
        0.0,
    )?;
    let before = audio.rms();
    let after = out.rms();
    if before <= 0.0 || after <= 0.0 {
        return Ok(out);
    }
    gain(&out, linear_to_db(before / after).min(24.0))
}

/// A look ahead peak limiter
pub fn limit(
    audio: &AudioBuffer,
    ceiling_db: f64,
    release_ms: f64,
    look_ahead_ms: f64,
) -> Result<AudioBuffer> {
    require_finite(ceiling_db, "ceilingDb")?;
    require_finite(release_ms, "releaseMs")?;
    require_finite(look_ahead_ms, "lookAheadMs")?;
    if ceiling_db > 0.0 || ceiling_db < -60.0 {
        return invalid(format!(
            "The ceiling must be between -60 and 0 dB but was {}",
            d(ceiling_db)
        ));
    }
    if release_ms < 0.0 || !(0.0..=100.0).contains(&look_ahead_ms) {
        return invalid(
            "Release cannot be negative and the look-ahead must be between 0 and 100 ms",
        );
    }
    let rate = audio.rate();
    let frames = audio.frames();
    let n = round(look_ahead_ms / 1000.0 * rate as f64).max(1) as usize;
    let ceiling = db_to_linear(ceiling_db);
    let chs = audio.channels();
    let mut need = vec![1f32; frames];
    for (i, v) in need.iter_mut().enumerate() {
        let mut peak = 0f64;
        for ch in 0..chs {
            peak = peak.max(audio.channel(ch)[i].abs() as f64);
        }
        *v = if peak > ceiling {
            (ceiling / peak) as f32
        } else {
            1.0
        };
    }
    let ahead = sliding_min_ahead(&need, n);
    let mut smooth = need;
    let mut sum = 0f64;
    for i in 0..frames {
        sum += ahead[i] as f64;
        if i >= n {
            sum -= ahead[i - n] as f64;
        }
        let count = (i + 1).min(n);
        smooth[i] = ((sum + (n - count) as f64 * ahead[0] as f64) / n as f64) as f32;
    }
    let rel = coefficient(release_ms, rate);
    let mut out = vec![vec![0f32; frames]; chs];
    let mut g = 1f64;
    for i in 0..frames {
        let released = rel * g + (1.0 - rel) * 1.0;
        g = (smooth[i] as f64).min(released);
        for ch in 0..chs {
            let v = audio.channel(ch)[i] as f64 * g;
            out[ch][i] = v.min(ceiling).max(-ceiling) as f32;
        }
    }
    AudioBuffer::new(out, rate)
}

/// A limiter that keeps the true peak, between the samples, under the ceiling
pub fn limit_true_peak(
    audio: &AudioBuffer,
    ceiling_db: f64,
    release_ms: f64,
    look_ahead_ms: f64,
) -> Result<AudioBuffer> {
    let mut sample_ceiling = ceiling_db;
    let mut out = limit(audio, sample_ceiling, release_ms, look_ahead_ms)?;
    for _ in 0..6 {
        let true_peak = crate::loudness::true_peak_db(&out);
        if true_peak <= ceiling_db + 0.005 || sample_ceiling <= -60.0 {
            break;
        }
        sample_ceiling = (sample_ceiling - (true_peak - ceiling_db) - 0.02).max(-60.0);
        out = limit(audio, sample_ceiling, release_ms, look_ahead_ms)?;
    }
    Ok(out)
}

fn sliding_min_ahead(values: &[f32], n: usize) -> Vec<f32> {
    let mut out = vec![0f32; values.len()];
    let len = n + 1;
    let mut ring = vec![0usize; len];
    let mut head = 0;
    let mut size = 0;
    for i in (0..values.len()).rev() {
        while size > 0 && values[ring[(head + size - 1) % len]] >= values[i] {
            size -= 1;
        }
        ring[(head + size) % len] = i;
        size += 1;
        while ring[head] + 1 > i + n {
            head = (head + 1) % len;
            size -= 1;
        }
        out[i] = values[ring[head]];
    }
    out
}

/// The EQ band kinds
pub const BAND_TYPES: [&str; 6] = [
    "peak",
    "lowshelf",
    "highshelf",
    "lowpass",
    "highpass",
    "notch",
];

/// One EQ band
pub struct Band {
    /// One of [`BAND_TYPES`]
    pub kind: String,
    /// Centre or corner frequency
    pub freq: f64,
    /// Gain of peaks and shelves
    pub gain_db: f64,
    /// Width
    pub q: f64,
}

/// Apply EQ bands one after the other
pub fn eq(audio: &AudioBuffer, bands: &[Band]) -> Result<AudioBuffer> {
    if bands.is_empty() {
        return Ok(audio.clone());
    }
    let mut current = eq_band(audio, &bands[0])?;
    for band in &bands[1..] {
        current = eq_band(&current, band)?;
    }
    Ok(current)
}

fn eq_band(audio: &AudioBuffer, band: &Band) -> Result<AudioBuffer> {
    require_finite(band.freq, "freq")?;
    require_finite(band.q, "q")?;
    require_db(band.gain_db, "gainDb")?;
    let kind = band.kind.to_lowercase();
    if !BAND_TYPES.contains(&kind.as_str()) {
        return invalid(format!(
            "Unknown EQ band type [{}]. Use one of {}",
            band.kind,
            crate::jfmt::list(BAND_TYPES)
        ));
    }
    let rate = audio.rate();
    if band.freq <= 0.0 || band.freq >= rate as f64 / 2.0 {
        return invalid(format!(
            "The band frequency must be above 0 and below {} Hz but was {}",
            d(rate as f64 / 2.0),
            d(band.freq)
        ));
    }
    if band.q <= 0.0 || band.q > 100.0 {
        return invalid(format!(
            "Q must be above 0 and at most 100 but was {}",
            d(band.q)
        ));
    }
    if band.gain_db.abs() > 36.0 {
        return invalid(format!(
            "The band gain must be between -36 and 36 dB but was {}",
            d(band.gain_db)
        ));
    }
    let w0 = 2.0 * PI * band.freq / rate as f64;
    let cos = w0.cos();
    let sin = w0.sin();
    let alpha = sin / (2.0 * band.q);
    let a = 10f64.powf(band.gain_db / 40.0);
    let (b0, b1, b2, a0, a1, a2) = match kind.as_str() {
        "peak" => (
            1.0 + alpha * a,
            -2.0 * cos,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos,
            1.0 - alpha / a,
        ),
        "lowshelf" => {
            let s = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) - (a - 1.0) * cos + s),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - s),
                (a + 1.0) + (a - 1.0) * cos + s,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - s,
            )
        }
        "highshelf" => {
            let s = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) + (a - 1.0) * cos + s),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - s),
                (a + 1.0) - (a - 1.0) * cos + s,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - s,
            )
        }
        "lowpass" => (
            (1.0 - cos) / 2.0,
            1.0 - cos,
            (1.0 - cos) / 2.0,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        ),
        "highpass" => (
            (1.0 + cos) / 2.0,
            -(1.0 + cos),
            (1.0 + cos) / 2.0,
            1.0 + alpha,
            -2.0 * cos,
            1.0 - alpha,
        ),
        _ => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
    };
    let (b0, b1, b2, a1, a2) = (b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0);
    let mut out = Vec::with_capacity(audio.channels());
    for ch in 0..audio.channels() {
        let input = audio.channel(ch);
        let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
        let mut column = Vec::with_capacity(input.len());
        for &v in input {
            let x = v as f64;
            let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y;
            column.push(y as f32);
        }
        out.push(column);
    }
    AudioBuffer::new(out, rate)
}

/// The longest impulse response used
pub const MAX_IMPULSE_SECONDS: f64 = 20.0;
const MIN_FFT: usize = 4096;

/// Convolution with an impulse response, normalized by its energy
pub fn convolve(audio: &AudioBuffer, impulse: &AudioBuffer, mix: f64) -> Result<AudioBuffer> {
    if mix.is_nan() || !(0.0..=1.0).contains(&mix) {
        return invalid(format!(
            "The mix must be between 0 and 1 but was {}",
            d(mix)
        ));
    }
    if audio.channels() > 2 || impulse.channels() > 2 {
        return invalid("Convolution works on mono or stereo audio and impulse responses");
    }
    if impulse.frames() == 0 {
        return invalid("The impulse response is empty");
    }
    let rate = audio.rate();
    if impulse.duration() > MAX_IMPULSE_SECONDS {
        return Err(AudioError::new(
            TOO_LARGE,
            format!(
                "The impulse response is {} seconds, the most that is used is {}",
                round(impulse.duration()),
                MAX_IMPULSE_SECONDS as i64
            ),
        ));
    }
    let resampled;
    let ir = if impulse.rate() == rate {
        impulse
    } else {
        resampled = resample(impulse, rate as i64)?;
        &resampled
    };
    let frames = audio.frames() + ir.frames() - 1;
    let ch = audio.channels().max(ir.channels());
    let mut energy = 0f64;
    for c in 0..ir.channels() {
        let sum: f64 = ir.channel(c).iter().map(|&v| v as f64 * v as f64).sum();
        energy = energy.max(sum);
    }
    let scale = if energy > 0.0 {
        1.0 / energy.sqrt()
    } else {
        0.0
    };
    let dry = (1.0 - mix) as f32;
    let mut out = Vec::with_capacity(ch);
    for c in 0..ch {
        let input = audio.channel(c.min(audio.channels() - 1));
        let taps = ir.channel(c.min(ir.channels() - 1));
        let wet = wet(input, taps, scale, frames)?;
        out.push(
            (0..frames)
                .map(|n| {
                    (if n < input.len() { input[n] * dry } else { 0.0 }) + (wet[n] * mix) as f32
                })
                .collect(),
        );
    }
    AudioBuffer::new(out, rate)
}

fn wet(signal: &[f32], taps: &[f32], scale: f64, frames: usize) -> Result<Vec<f64>> {
    let m = taps.len();
    let size = MIN_FFT.max(next_power_of_two(2 * m));
    let block = size - m + 1;
    let fft = Fft::new(size)?;
    let mut hr = vec![0f64; size];
    let mut hi = vec![0f64; size];
    for i in 0..m {
        hr[i] = taps[i] as f64 * scale;
    }
    fft.forward(&mut hr, &mut hi);
    let mut out = vec![0f64; frames];
    let mut xr = vec![0f64; size];
    let mut xi = vec![0f64; size];
    let mut start = 0;
    while start < signal.len() {
        let len = block.min(signal.len() - start);
        xr.fill(0.0);
        xi.fill(0.0);
        for i in 0..len {
            xr[i] = signal[start + i] as f64;
        }
        fft.forward(&mut xr, &mut xi);
        for k in 0..size {
            let re = xr[k] * hr[k] - xi[k] * hi[k];
            let im = xr[k] * hi[k] + xi[k] * hr[k];
            xr[k] = re;
            xi[k] = im;
        }
        // the inverse, as a forward transform with the parts swapped
        fft.forward(&mut xi, &mut xr);
        let end = frames.min(start + len + m - 1);
        for n in start..end {
            out[n] += xr[n - start] / size as f64;
        }
        start += block;
    }
    Ok(out)
}
