//! Changing gain, pan, filter cutoff or pitch along a curve, a port of `Modulation.java`

use crate::buffer::AudioBuffer;
use crate::curve::Curve;
use crate::dsp::{FILTER_TYPES, SILENCE, biquad};
use crate::error::{AudioError, Result, TOO_LARGE, invalid};
use crate::jfmt::{d, list};
use std::f64::consts::PI;

/// What can be modulated
pub const PARAMS: [&str; 4] = ["gainDb", "pan", "cutoff", "pitch"];
const MIN_DB: f64 = -120.0;
const MAX_DB: f64 = 24.0;
const BLOCK: usize = 16;
const MAX_SECONDS: f64 = 600.0;

/// Apply a curve to a parameter
pub fn apply(
    audio: &AudioBuffer,
    param: &str,
    curve: &Curve,
    filter: &str,
    q: f64,
) -> Result<AudioBuffer> {
    match param.trim().to_lowercase().as_str() {
        "gaindb" => gain(audio, curve),
        "pan" => pan(audio, curve),
        "cutoff" => cutoff(audio, curve, filter, q),
        "pitch" => pitch(audio, curve),
        _ => invalid(format!(
            "Unknown parameter [{param}]. Use one of {}",
            list(PARAMS)
        )),
    }
}

/// Decibels to a gain, clamped to -120..24 dB; NaN is unity
pub fn linear(db: f64) -> f64 {
    if db.is_nan() {
        return 1.0;
    }
    10f64.powf(db.min(MAX_DB).max(MIN_DB) / 20.0)
}

/// Equal power pan gains of a mono sound
pub fn pan_gains(pan: f64) -> [f32; 2] {
    let angle = ((if pan.is_nan() { 0.0 } else { pan }).min(1.0).max(-1.0) + 1.0) * PI / 4.0;
    [angle.cos() as f32, angle.sin() as f32]
}

/// Balance gains of a stereo sound
pub fn balance_gains(pan: f64) -> [f32; 2] {
    let p = (if pan.is_nan() { 0.0 } else { pan }).min(1.0).max(-1.0);
    [
        if p > 0.0 {
            (p * PI / 2.0).cos() as f32
        } else {
            1.0
        },
        if p < 0.0 {
            (-p * PI / 2.0).cos() as f32
        } else {
            1.0
        },
    ]
}

fn gain(audio: &AudioBuffer, curve: &Curve) -> Result<AudioBuffer> {
    let rate = audio.rate();
    let frames = audio.frames();
    let mut out = vec![vec![0f32; frames]; audio.channels()];
    for i in 0..frames {
        let g = linear(curve.at(i as f64 / rate as f64)) as f32;
        for (ch, column) in out.iter_mut().enumerate() {
            column[i] = audio.channel(ch)[i] * g;
        }
    }
    AudioBuffer::new(out, rate)
}

fn pan(audio: &AudioBuffer, curve: &Curve) -> Result<AudioBuffer> {
    let rate = audio.rate();
    let frames = audio.frames();
    match audio.channels() {
        1 => {
            let input = audio.channel(0);
            let mut out = vec![vec![0f32; frames]; 2];
            for i in 0..frames {
                let g = pan_gains(curve.at(i as f64 / rate as f64));
                out[0][i] = input[i] * g[0];
                out[1][i] = input[i] * g[1];
            }
            AudioBuffer::new(out, rate)
        }
        2 => {
            let mut out = vec![vec![0f32; frames]; 2];
            for i in 0..frames {
                let g = balance_gains(curve.at(i as f64 / rate as f64));
                out[0][i] = audio.channel(0)[i] * g[0];
                out[1][i] = audio.channel(1)[i] * g[1];
            }
            AudioBuffer::new(out, rate)
        }
        n => invalid(format!(
            "Pan works on mono or stereo audio but this buffer has {n} channels"
        )),
    }
}

fn cutoff(audio: &AudioBuffer, curve: &Curve, filter: &str, q: f64) -> Result<AudioBuffer> {
    let kind = filter.to_lowercase();
    if !FILTER_TYPES.contains(&kind.as_str()) {
        return invalid(format!(
            "Unknown filter type [{filter}]. Use one of {}",
            list(FILTER_TYPES)
        ));
    }
    if !(q > 0.0 && q <= 100.0) {
        return invalid(format!(
            "Q must be above 0 and at most 100 but was {}",
            d(q)
        ));
    }
    let rate = audio.rate();
    let top = rate as f64 * 0.45;
    let frames = audio.frames();
    let blocks = frames.div_ceil(BLOCK);
    let coefficients: Vec<[f64; 5]> = (0..blocks)
        .map(|b| {
            let hz = curve.at((b * BLOCK) as f64 / rate as f64);
            let hz = if hz.is_nan() {
                1000.0
            } else {
                hz.min(top).max(10.0)
            };
            biquad(&kind, hz, q, rate)
        })
        .collect();
    let mut out = Vec::with_capacity(audio.channels());
    for ch in 0..audio.channels() {
        let input = audio.channel(ch);
        let (mut z1, mut z2) = (0f64, 0f64);
        let mut column = Vec::with_capacity(frames);
        for (i, &v) in input.iter().enumerate() {
            let c = &coefficients[i / BLOCK];
            let x = v as f64;
            let y = c[0] * x + z1;
            z1 = c[1] * x - c[3] * y + z2;
            z2 = c[2] * x - c[4] * y;
            if z1.abs() < SILENCE && z2.abs() < SILENCE {
                z1 = 0.0;
                z2 = 0.0;
            }
            column.push(y as f32);
        }
        out.push(column);
    }
    AudioBuffer::new(out, rate)
}

fn pitch(audio: &AudioBuffer, curve: &Curve) -> Result<AudioBuffer> {
    let rate = audio.rate();
    let frames = audio.frames();
    if frames < 4 {
        return Ok(audio.clone());
    }
    let cap = (MAX_SECONDS * rate as f64) as i64;
    let limit = cap.min(frames as i64 * 8 + 16) as usize;
    let mut positions = Vec::with_capacity(limit.min(frames * 2 + 16));
    let mut pos = 0f64;
    while pos <= (frames - 1) as f64 && positions.len() < limit {
        positions.push(pos);
        let semitones = curve.at(positions.len() as f64 / rate as f64);
        pos += 2f64.powf(
            (if semitones.is_nan() { 0.0 } else { semitones })
                .min(36.0)
                .max(-36.0)
                / 12.0,
        );
    }
    if pos <= (frames - 1) as f64 {
        return Err(AudioError::new(
            TOO_LARGE,
            format!(
                "The pitch curve slows the sound so much that it would be longer than {} seconds",
                MAX_SECONDS as i64
            ),
        ));
    }
    let mut out = Vec::with_capacity(audio.channels());
    for ch in 0..audio.channels() {
        let input = audio.channel(ch);
        out.push(positions.iter().map(|&p| cubic(input, p)).collect());
    }
    AudioBuffer::new(out, rate)
}

fn cubic(input: &[f32], position: f64) -> f32 {
    let i = position.floor() as i64;
    let t = position - i as f64;
    let last = input.len() as i64 - 1;
    let at = |k: i64| input[k.max(0).min(last) as usize] as f64;
    let (p0, p1, p2, p3) = (
        at((i - 1).max(0)),
        at(i.min(last)),
        at((i + 1).min(last)),
        at((i + 2).min(last)),
    );
    (0.5 * (2.0 * p1
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t)) as f32
}
