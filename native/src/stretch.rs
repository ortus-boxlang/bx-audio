//! Time and pitch: WSOLA time stretching, pitch shifting and varispeed. A port of the JVM `Stretch` and `Loops` classes.

use crate::buffer::{AudioBuffer, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
use crate::dsp;
use crate::error::{Result, invalid};
use crate::jfmt::{self, d};
use std::f64::consts::PI;

/// Slowest rate
pub const MIN_RATE: f64 = 0.25;
/// Fastest rate
pub const MAX_RATE: f64 = 4.0;

/// Change the speed without changing the pitch
pub fn stretch(audio: &AudioBuffer, rate: f64) -> Result<AudioBuffer> {
    if rate.is_nan() || !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return invalid(format!(
            "The rate must be between {} and {} but was {}",
            d(MIN_RATE),
            d(MAX_RATE),
            d(rate)
        ));
    }
    if (rate - 1.0).abs() < 1e-6 || audio.frames() == 0 {
        return Ok(audio.clone());
    }
    if !(0.5..=2.0).contains(&rate) {
        let half = rate.sqrt();
        return wsola(&wsola(audio, half)?, half);
    }
    wsola(audio, rate)
}

/// Change the length to a number of seconds without changing the pitch
pub fn fit_to(audio: &AudioBuffer, seconds: f64) -> Result<AudioBuffer> {
    if seconds.is_nan() || seconds <= 0.0 {
        return invalid(format!(
            "The target length must be above 0 seconds but was {}",
            d(seconds)
        ));
    }
    if audio.frames() == 0 {
        return invalid("Cannot fit silence of no length to a duration");
    }
    let rate = audio.duration() / seconds;
    if !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return invalid(format!(
            "The new length must be between a quarter and four times the original ({} s), but {} s was asked for",
            d(audio.duration()),
            d(seconds)
        ));
    }
    let result = stretch(audio, rate)?;
    exact_length(result, jfmt::round(seconds * audio.rate() as f64) as usize)
}

/// Change the pitch without changing the length
pub fn pitch(audio: &AudioBuffer, semitones: f64) -> Result<AudioBuffer> {
    if semitones.is_nan() || semitones.abs() > 24.0 {
        return invalid(format!(
            "The shift must be within 24 semitones either way but was {}",
            d(semitones)
        ));
    }
    if semitones.abs() < 1e-9 || audio.frames() == 0 {
        return Ok(audio.clone());
    }
    let factor = 2f64.powf(semitones / 12.0);
    let longer = stretch(audio, 1.0 / factor)?;
    let relabeled = AudioBuffer::new(
        longer.into_data(),
        jfmt::round(audio.rate() as f64 * factor) as i32,
    )?;
    let back = dsp::resample(&relabeled, audio.rate() as i64)?;
    exact_length(back, audio.frames())
}

/// Play faster or slower like a tape: speed and pitch move together
pub fn varispeed(audio: &AudioBuffer, factor: f64) -> Result<AudioBuffer> {
    if factor.is_nan() || !(0.125..=8.0).contains(&factor) {
        return invalid(format!(
            "The speed factor must be between 0.125 and 8 but was {}",
            d(factor)
        ));
    }
    if (factor - 1.0).abs() < 1e-9 {
        return Ok(audio.clone());
    }
    let new_rate = jfmt::round(audio.rate() as f64 * factor);
    if new_rate < MIN_SAMPLE_RATE as i64 || new_rate > MAX_SAMPLE_RATE as i64 {
        return invalid(format!(
            "Playing audio at {} Hz {} times as fast needs {new_rate} Hz, which is outside the {MIN_SAMPLE_RATE} to {MAX_SAMPLE_RATE} Hz this module handles. Use a smaller factor.",
            audio.rate(),
            d(factor)
        ));
    }
    let relabeled = AudioBuffer::new(audio.data().to_vec(), new_rate as i32)?;
    dsp::resample(&relabeled, audio.rate() as i64)
}

fn exact_length(audio: AudioBuffer, frames: usize) -> Result<AudioBuffer> {
    if audio.frames() == frames {
        return Ok(audio);
    }
    let rate = audio.rate();
    let out = audio
        .into_data()
        .into_iter()
        .map(|mut c| {
            c.resize(frames, 0.0);
            c
        })
        .collect();
    AudioBuffer::new(out, rate)
}

fn wsola(audio: &AudioBuffer, rate: f64) -> Result<AudioBuffer> {
    let sr = audio.rate();
    let frames = audio.frames();
    let size = 64usize.max((jfmt::round(0.05 * sr as f64) as usize) & !1);
    let hop = size / 2;
    let analysis_hop = hop as f64 * rate;
    let tolerance = size / 4;
    let out_frames = jfmt::round(frames as f64 / rate) as usize;
    let channels = audio.channels();
    let padded = frames + size + 2 * tolerance + 8;
    let mut input = vec![vec![0f32; padded]; channels];
    let mut mono = vec![0f32; padded];
    for ch in 0..channels {
        input[ch][tolerance..tolerance + frames].copy_from_slice(audio.channel(ch));
        for i in 0..padded {
            mono[i] += input[ch][i] / channels as f32;
        }
    }
    let decimation = 4usize;
    let coarse = decimate(&mono, decimation);
    let window: Vec<f64> = (0..size)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / size as f64).cos())
        .collect();
    let mut first = window.clone();
    for f in first.iter_mut().take(hop) {
        *f = 1.0;
    }
    let mut out = vec![vec![0f32; out_frames + size + hop]; channels];
    let mut previous: i64 = -1;
    let mut k = 0usize;
    loop {
        let out_pos = k * hop;
        if out_pos >= out_frames + hop {
            break;
        }
        let last_start = 0i64.max((tolerance + frames) as i64 - size as i64);
        let nominal = (jfmt::round(k as f64 * analysis_hop) + tolerance as i64).min(last_start);
        let mut chosen = if previous < 0 {
            nominal
        } else {
            let template = previous + hop as i64;
            best_match(
                &mono,
                &coarse,
                decimation as i64,
                template,
                nominal,
                tolerance as i64,
                hop as i64,
            )
        };
        chosen = chosen.min(last_start);
        previous = chosen;
        let weights = if k == 0 { &first } else { &window };
        for ch in 0..channels {
            let src = &input[ch];
            let dst = &mut out[ch];
            for i in 0..size {
                let s = chosen + i as i64;
                if s >= 0 && (s as usize) < padded {
                    dst[out_pos + i] += (src[s as usize] as f64 * weights[i]) as f32;
                }
            }
        }
        if nominal - tolerance as i64 > (frames + tolerance) as i64 {
            break;
        }
        k += 1;
    }
    let result = out
        .into_iter()
        .map(|mut c| {
            c.truncate(out_frames);
            c
        })
        .collect();
    AudioBuffer::new(result, sr)
}

fn decimate(input: &[f32], factor: usize) -> Vec<f32> {
    (0..input.len() / factor)
        .map(|i| {
            let mut sum = 0f32;
            for j in 0..factor {
                sum += input[i * factor + j];
            }
            sum / factor as f32
        })
        .collect()
}

fn best_match(
    mono: &[f32],
    coarse: &[f32],
    decimation: i64,
    template: i64,
    nominal: i64,
    tolerance: i64,
    length: i64,
) -> i64 {
    let coarse_length = length / decimation;
    let coarse_template = template / decimation;
    let low = 0i64.max((nominal - tolerance) / decimation);
    let high = (coarse.len() as i64 - coarse_length - 1).min((nominal + tolerance) / decimation);
    if high < low || coarse_template + coarse_length >= coarse.len() as i64 {
        return nominal;
    }
    let mut best = low;
    let mut best_score = f64::NEG_INFINITY;
    for c in low..=high {
        let score = correlation(coarse, coarse, c, coarse_template, coarse_length, 1);
        if score > best_score {
            best_score = score;
            best = c;
        }
    }
    let centre = best * decimation;
    let lo = 0i64.max((nominal - tolerance).max(centre - decimation));
    let hi = (mono.len() as i64 - length - 1).min((nominal + tolerance).min(centre + decimation));
    if template + length >= mono.len() as i64 || hi < lo {
        return 0i64.max((mono.len() as i64 - length - 1).min(centre));
    }
    let mut result = lo;
    best_score = f64::NEG_INFINITY;
    for c in lo..=hi {
        let score = correlation(mono, mono, c, template, length, 2);
        if score > best_score {
            best_score = score;
            result = c;
        }
    }
    result
}

fn correlation(
    a: &[f32],
    b: &[f32],
    start_a: i64,
    start_b: i64,
    length: i64,
    stride: usize,
) -> f64 {
    let (mut dot, mut ea, mut eb) = (0f64, 0f64, 0f64);
    let mut i = 0i64;
    while i < length {
        let x = a[(start_a + i) as usize] as f64;
        let y = b[(start_b + i) as usize] as f64;
        dot += x * y;
        ea += x * x;
        eb += y * y;
        i += stride as i64;
    }
    let norm = (ea * eb).sqrt();
    if norm < 1e-12 { 0.0 } else { dot / norm }
}

/// Fold the end of a sound into its start so it loops without a click
pub fn loopify(audio: &AudioBuffer, crossfade: f64) -> Result<AudioBuffer> {
    dsp::require_finite(crossfade, "crossfade")?;
    let too_long = || {
        invalid(format!(
            "The crossfade of {} s is longer than half of the sound ({} s)",
            d(crossfade),
            d(audio.duration())
        ))
    };
    if crossfade * audio.rate() as f64 > audio.frames() as f64 {
        return too_long();
    }
    let fade = jfmt::round(crossfade * audio.rate() as f64);
    if fade <= 0 {
        return Ok(audio.clone());
    }
    let fade = fade as usize;
    if fade * 2 > audio.frames() {
        return too_long();
    }
    let out_frames = audio.frames() - fade;
    let alike = alike(audio, fade, out_frames);
    let mut out = Vec::with_capacity(audio.channels());
    for ch in 0..audio.channels() {
        let input = audio.channel(ch);
        let mut c = input[..out_frames].to_vec();
        for i in 0..fade {
            let t = (i as f64 + 0.5) / fade as f64;
            let fade_in = (t * PI / 2.0).sin();
            let fade_out = (t * PI / 2.0).cos();
            let level = 1.0 / (1.0 + alike * (t * PI).sin()).sqrt();
            c[i] = ((input[i] as f64 * fade_in + input[out_frames + i] as f64 * fade_out) * level)
                as f32;
        }
        out.push(c);
    }
    AudioBuffer::new(out, audio.rate())
}

fn alike(audio: &AudioBuffer, fade: usize, out_frames: usize) -> f64 {
    let (mut cross, mut head, mut tail) = (0f64, 0f64, 0f64);
    for ch in 0..audio.channels() {
        let input = audio.channel(ch);
        for i in 0..fade {
            let a = input[i] as f64;
            let b = input[out_frames + i] as f64;
            cross += a * b;
            head += a * a;
            tail += b * b;
        }
    }
    if head <= 0.0 || tail <= 0.0 {
        return 0.0;
    }
    0f64.max(1f64.min(cross / (head * tail).sqrt()))
}
