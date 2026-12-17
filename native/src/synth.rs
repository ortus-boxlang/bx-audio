//! Sound generators: note names, oscillators, sweeps, noise, envelopes and drums. A port of the JVM `Synth`, `Drums` and `Notes`.

use crate::buffer::{AudioBuffer, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
use crate::error::{Result, UNSUPPORTED_FORMAT, err, invalid};
use crate::jfmt::{self, d};
use crate::jrandom::JavaRandom;
use std::f64::consts::PI;

/// Oscillator shapes
pub const SHAPES: [&str; 6] = ["sine", "saw", "square", "triangle", "pulse", "additive"];
/// Noise colors
pub const NOISE_COLORS: [&str; 4] = ["white", "pink", "brown", "blue"];
/// Longest sound one generator call makes, in seconds
pub const MAX_SECONDS: f64 = 600.0;
/// RMS level of generated noise
pub const NOISE_RMS: f64 = 0.25;
/// Drum types
pub const DRUM_TYPES: [&str; 8] = [
    "kick", "snare", "hat", "openhat", "clap", "tom", "crash", "riser",
];

/// A MIDI note number to Hz, A4 = 440
pub fn midi_to_hz(midi: f64) -> Result<f64> {
    require_finite(midi, "note")?;
    Ok(440.0 * 2f64.powf((midi - 69.0) / 12.0))
}

/// A note name such as C4, F#3 or Bb2 to a MIDI number
pub fn note_name_to_midi(name: &str) -> Result<i32> {
    let s = name.trim();
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 2 {
        return invalid(format!(
            "Not a note name: [{name}]. Use a letter, an optional # or b, and an octave, like C4 or F#3"
        ));
    }
    let mut base = match chars[0].to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => {
            return invalid(format!(
                "Not a note name: [{name}]. Notes start with a letter from A to G"
            ));
        }
    };
    let mut pos = 1;
    if chars[pos] == '#' {
        base += 1;
        pos += 1;
    } else if chars[pos] == 'b' {
        base -= 1;
        pos += 1;
    }
    let rest: String = chars[pos..].iter().collect();
    let octave: i32 = parse_java_int(&rest).ok_or_else(|| {
        crate::error::AudioError::new(
            crate::error::INVALID_ARGUMENT,
            format!("Not a note name: [{name}]. The octave must be a whole number, like C4"),
        )
    })?;
    let midi = (octave + 1) * 12 + base;
    if !(0..=127).contains(&midi) {
        return invalid(format!(
            "The note [{name}] is outside the MIDI range C-1 to G9"
        ));
    }
    Ok(midi)
}

fn parse_java_int(s: &str) -> Option<i32> {
    if s.is_empty() || s.starts_with('+') && s.len() == 1 {
        return None;
    }
    s.parse::<i32>().ok()
}

/// A note value, a number or a name, as a MIDI number (`Notes.midi`)
pub fn note_midi_from_number(midi: f64) -> Result<f64> {
    if midi.is_nan() || !(0.0..=135.0).contains(&midi) {
        return invalid(format!(
            "A MIDI note must be between 0 and 135 but was {}",
            d(midi)
        ));
    }
    Ok(midi)
}

/// A note given as text: a number, or a note name
pub fn note_midi_from_text(name: &str) -> Result<f64> {
    match parse_java_double(name.trim()) {
        Some(v) => note_midi_from_number(v),
        None => Ok(note_name_to_midi(name)? as f64),
    }
}

/// `Double.parseDouble` for the plain forms
pub fn parse_java_double(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let t = t.strip_suffix(['d', 'D', 'f', 'F']).unwrap_or(t);
    match t {
        "NaN" => Some(f64::NAN),
        "Infinity" | "+Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        _ => {
            if t.chars().all(|c| c.is_ascii_digit() || "+-.eE".contains(c)) {
                t.parse::<f64>().ok()
            } else {
                None
            }
        }
    }
}

/// Generate a tone
#[allow(clippy::too_many_arguments)]
pub fn oscillator(
    shape: &str,
    freq: f64,
    seconds: f64,
    rate: i32,
    harmonics: i64,
    partials: Option<&[[f64; 2]]>,
    width: f64,
    phase: f64,
) -> Result<AudioBuffer> {
    let kind = shape.to_lowercase();
    if !SHAPES.contains(&kind.as_str()) {
        return invalid(format!(
            "Unknown shape [{shape}]. Use one of {}",
            jfmt::list(&SHAPES)
        ));
    }
    let frames = frame_count(seconds, rate)?;
    let nyquist = rate as f64 / 2.0;
    require_finite(freq, "freq")?;
    require_finite(phase, "phase")?;
    if freq <= 0.0 || freq >= nyquist {
        return invalid(format!(
            "The frequency must be above 0 and below {} Hz (half the sample rate) but was {}",
            d(nyquist),
            d(freq)
        ));
    }
    if harmonics < 1 {
        return invalid(format!("Harmonics must be at least 1 but was {harmonics}"));
    }
    let mut out = vec![0f64; frames];
    match kind.as_str() {
        "sine" => add_partial(&mut out, freq, 1.0, phase, rate),
        "saw" => {
            let mut h = 1i64;
            while h <= harmonics && (h as f64) * freq < nyquist {
                add_partial(
                    &mut out,
                    freq * h as f64,
                    (2.0 / PI) / h as f64,
                    phase * h as f64,
                    rate,
                );
                h += 1;
            }
        }
        "square" => {
            let mut h = 1i64;
            while h <= harmonics && (h as f64) * freq < nyquist {
                add_partial(
                    &mut out,
                    freq * h as f64,
                    (4.0 / PI) / h as f64,
                    phase * h as f64,
                    rate,
                );
                h += 2;
            }
        }
        "triangle" => {
            let mut h = 1i64;
            while h <= harmonics && (h as f64) * freq < nyquist {
                let sign = if ((h - 1) / 2) % 2 == 0 { 1.0 } else { -1.0 };
                add_partial(
                    &mut out,
                    freq * h as f64,
                    sign * (8.0 / (PI * PI)) / ((h as f64) * h as f64),
                    phase * h as f64,
                    rate,
                );
                h += 2;
            }
        }
        "pulse" => {
            if width.is_nan() || width <= 0.0 || width >= 1.0 {
                return invalid(format!(
                    "Pulse width must be between 0 and 1 but was {}",
                    d(width)
                ));
            }
            for (i, o) in out.iter_mut().enumerate() {
                let cycle = (freq * i as f64 / rate as f64 + phase) % 1.0;
                *o = if cycle < width { 1.0 } else { -1.0 };
            }
        }
        _ => {
            let partials = match partials {
                Some(p) if !p.is_empty() => p,
                _ => {
                    return invalid(
                        "The additive shape needs partials, for example [ [ 1, 1.0 ], [ 2, 0.5 ] ]",
                    );
                }
            };
            for p in partials {
                if p[0] <= 0.0 || p[1].is_nan() || p[0].is_nan() {
                    return invalid(
                        "Each partial must be a pair of [ frequency multiple above 0, amplitude ]",
                    );
                }
                if freq * p[0] < nyquist {
                    add_partial(&mut out, freq * p[0], p[1], phase * p[0], rate);
                }
            }
        }
    }
    to_buffer(&out, rate)
}

/// A sine that glides exponentially from one pitch to another
pub fn sweep(
    start_hz: f64,
    end_hz: f64,
    seconds: f64,
    speed: f64,
    rate: i32,
) -> Result<AudioBuffer> {
    let frames = frame_count(seconds, rate)?;
    require_finite(start_hz, "startHz")?;
    require_finite(end_hz, "endHz")?;
    require_finite(speed, "speed")?;
    let nyquist = rate as f64 / 2.0;
    if start_hz <= 0.0 || end_hz <= 0.0 || start_hz >= nyquist || end_hz >= nyquist {
        return invalid(format!(
            "Sweep frequencies must be above 0 and below {} Hz",
            d(nyquist)
        ));
    }
    if speed < 0.0 {
        return err(UNSUPPORTED_FORMAT, "Sweep speed cannot be negative");
    }
    let mut out = vec![0f64; frames];
    let mut phase = 0f64;
    for (i, o) in out.iter_mut().enumerate() {
        let t = i as f64 / rate as f64;
        phase += 2.0 * PI * (end_hz + (start_hz - end_hz) * (-speed * t).exp()) / rate as f64;
        *o = phase.sin();
    }
    to_buffer(&out, rate)
}

/// Seeded noise at an RMS of [`NOISE_RMS`]
pub fn noise(seconds: f64, rate: i32, seed: i64, color: &str) -> Result<AudioBuffer> {
    let frames = frame_count(seconds, rate)?;
    let kind = color.to_lowercase();
    if !NOISE_COLORS.contains(&kind.as_str()) {
        return invalid(format!(
            "Unknown noise color [{color}]. Use one of {}",
            jfmt::list(&NOISE_COLORS)
        ));
    }
    let mut rng = JavaRandom::new(seed);
    let mut out = vec![0f64; frames];
    let (mut b0, mut b1, mut b2, mut b3, mut b4, mut b5, mut b6, mut last, mut walk) =
        (0f64, 0f64, 0f64, 0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    for o in out.iter_mut() {
        let w = rng.next_gaussian();
        match kind.as_str() {
            "white" => *o = w,
            "pink" => {
                b0 = 0.99886 * b0 + w * 0.0555179;
                b1 = 0.99332 * b1 + w * 0.0750759;
                b2 = 0.96900 * b2 + w * 0.1538520;
                b3 = 0.86650 * b3 + w * 0.3104856;
                b4 = 0.55000 * b4 + w * 0.5329522;
                b5 = -0.7616 * b5 - w * 0.0168980;
                *o = b0 + b1 + b2 + b3 + b4 + b5 + b6 + w * 0.5362;
                b6 = w * 0.115926;
            }
            "brown" => {
                walk = (walk + 0.02 * w) / 1.02;
                *o = walk;
            }
            _ => {
                *o = w - last;
                last = w;
            }
        }
    }
    let sum: f64 = out.iter().map(|v| v * v).sum();
    let rms = if frames == 0 {
        0.0
    } else {
        (sum / frames as f64).sqrt()
    };
    if rms > 0.0 {
        let scale = NOISE_RMS / rms;
        for o in out.iter_mut() {
            *o *= scale;
        }
    }
    to_buffer(&out, rate)
}

/// A linear attack and an exponential decay
pub fn envelope(audio: &AudioBuffer, attack: f64, decay: f64) -> Result<AudioBuffer> {
    require_finite(attack, "attack")?;
    require_finite(decay, "decay")?;
    if attack < 0.0 || decay < 0.0 {
        return err(UNSUPPORTED_FORMAT, "Attack and decay cannot be negative");
    }
    let rate = audio.rate();
    let mut out = vec![vec![0f32; audio.frames()]; audio.channels()];
    for i in 0..audio.frames() {
        let t = i as f64 / rate as f64;
        let gain = (if attack > 0.0 {
            1f64.min(t / attack)
        } else {
            1.0
        }) * (if decay > 0.0 { (-t / decay).exp() } else { 1.0 });
        for (ch, o) in out.iter_mut().enumerate() {
            o[i] = (audio.channel(ch)[i] as f64 * gain) as f32;
        }
    }
    AudioBuffer::new(out, rate)
}

/// Frames for a length in seconds, with the checks every generator shares
pub fn frame_count(seconds: f64, rate: i32) -> Result<usize> {
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&rate) {
        return invalid(format!(
            "Sample rate must be between {MIN_SAMPLE_RATE} and {MAX_SAMPLE_RATE} Hz but was {rate}"
        ));
    }
    require_finite(seconds, "seconds")?;
    if !(0.0..=MAX_SECONDS).contains(&seconds) {
        return invalid(format!(
            "Length must be between 0 and 600 seconds but was {}",
            d(seconds)
        ));
    }
    Ok(jfmt::round(seconds * rate as f64) as usize)
}

/// Doubles to a mono buffer
pub fn to_buffer(samples: &[f64], rate: i32) -> Result<AudioBuffer> {
    AudioBuffer::mono(samples.iter().map(|&x| x as f32).collect(), rate)
}

/// A number must be finite
pub fn require_finite(value: f64, name: &str) -> Result<()> {
    crate::dsp::require_finite(value, name)
}

fn add_partial(out: &mut [f64], freq: f64, amplitude: f64, phase_cycles: f64, rate: i32) {
    let step = 2.0 * PI * freq / rate as f64;
    let start = 2.0 * PI * phase_cycles;
    for (i, o) in out.iter_mut().enumerate() {
        *o += amplitude * (start + step * i as f64).sin();
    }
}

/// A drum hit
pub fn drum(
    kind: &str,
    rate: i32,
    seed: i64,
    pitch: f64,
    decay: f64,
    level: f64,
    seconds: f64,
) -> Result<AudioBuffer> {
    let k = kind.to_lowercase();
    if !DRUM_TYPES.contains(&k.as_str()) {
        return invalid(format!(
            "Unknown drum type [{kind}]. Use one of {}",
            jfmt::list(&DRUM_TYPES)
        ));
    }
    require_finite(pitch, "pitch")?;
    require_finite(decay, "decay")?;
    require_finite(level, "level")?;
    if pitch <= 0.0 || pitch > 8.0 || decay <= 0.0 || decay > 8.0 {
        return invalid(format!(
            "Pitch and decay must be above 0 and at most 8 but were {} and {}",
            d(pitch),
            d(decay)
        ));
    }
    if !(0.0..=1.0).contains(&level) {
        return invalid(format!(
            "Level must be between 0 and 1 but was {}",
            d(level)
        ));
    }
    let mut out = match k.as_str() {
        "kick" => kick(rate, pitch, decay)?,
        "snare" => snare(rate, seed, pitch, decay)?,
        "hat" => burst(rate, seed, 0.06 * decay, 70.0 / decay)?,
        "openhat" => burst(rate, seed, 0.22 * decay, 18.0 / decay)?,
        "clap" => clap(rate, seed, decay)?,
        "tom" => tom(rate, pitch, decay)?,
        "crash" => burst(rate, seed, 1.5 * decay, 3.0 / decay)?,
        _ => riser(rate, seed, seconds)?,
    };
    if k != "riser" {
        let n = out.len();
        let fade = ((n / 4) as i64).min(1i64.max(jfmt::round(0.012 * rate as f64))) as usize;
        for i in 0..fade {
            out[n - 1 - i] *= 0.5 - 0.5 * (PI * i as f64 / fade as f64).cos();
        }
    }
    let peak = out.iter().fold(0f64, |p, v| p.max(v.abs()));
    let mut samples = vec![0f32; out.len()];
    if peak > 0.0 {
        for (s, v) in samples.iter_mut().zip(&out) {
            *s = (v / peak * level) as f32;
        }
    }
    AudioBuffer::mono(samples, rate)
}

fn kick(rate: i32, pitch: f64, decay: f64) -> Result<Vec<f64>> {
    let frames = frame_count(0.35 * decay, rate)?;
    let mut out = vec![0f64; frames];
    let mut phase = 0f64;
    for (i, o) in out.iter_mut().enumerate() {
        let t = i as f64 / rate as f64;
        phase += 2.0 * PI * (50.0 + 120.0 * (-t * 28.0).exp()) * pitch / rate as f64;
        *o = phase.sin() * (-t * 9.0 / decay).exp();
    }
    Ok(out)
}

fn tom(rate: i32, pitch: f64, decay: f64) -> Result<Vec<f64>> {
    let frames = frame_count(0.4 * decay, rate)?;
    let mut out = vec![0f64; frames];
    let mut phase = 0f64;
    for (i, o) in out.iter_mut().enumerate() {
        let t = i as f64 / rate as f64;
        phase += 2.0 * PI * (80.0 + 80.0 * (-t * 14.0).exp()) * pitch / rate as f64;
        *o = phase.sin() * (-t * 7.0 / decay).exp();
    }
    Ok(out)
}

fn snare(rate: i32, seed: i64, pitch: f64, decay: f64) -> Result<Vec<f64>> {
    let frames = frame_count(0.25 * decay, rate)?;
    let mut rng = JavaRandom::new(seed);
    let mut out = vec![0f64; frames];
    for (i, o) in out.iter_mut().enumerate() {
        let t = i as f64 / rate as f64;
        *o = 0.6 * (2.0 * PI * 185.0 * pitch * t).sin() * (-t * 28.0 / decay).exp()
            + 0.8 * rng.next_gaussian() * (-t * 16.0 / decay).exp();
    }
    Ok(out)
}

fn burst(rate: i32, seed: i64, seconds: f64, decay_rate: f64) -> Result<Vec<f64>> {
    let frames = frame_count(seconds, rate)?;
    let mut rng = JavaRandom::new(seed);
    let mut out = vec![0f64; frames];
    let mut last = 0f64;
    for (i, o) in out.iter_mut().enumerate() {
        let w = rng.next_gaussian();
        *o = (w - last) * (-(i as f64 / rate as f64) * decay_rate).exp();
        last = w;
    }
    Ok(out)
}

fn clap(rate: i32, seed: i64, decay: f64) -> Result<Vec<f64>> {
    let frames = frame_count(0.2 * decay, rate)?;
    let shift = jfmt::round(0.012 * rate as f64) as usize;
    let mut rng = JavaRandom::new(seed);
    let mut out = vec![0f64; frames];
    for (i, o) in out.iter_mut().enumerate() {
        let mut env = burst_envelope(i as f64 / rate as f64, decay);
        if i >= shift {
            env += 0.6 * burst_envelope((i - shift) as f64 / rate as f64, decay);
        }
        *o = rng.next_gaussian() * env;
    }
    Ok(out)
}

fn burst_envelope(t: f64, decay: f64) -> f64 {
    1f64.min(t / 0.001) * (-t / (0.05 * decay)).exp()
}

fn riser(rate: i32, seed: i64, seconds: f64) -> Result<Vec<f64>> {
    if seconds.is_nan() || seconds <= 0.0 {
        return invalid(format!(
            "A riser needs a length in seconds above 0 but was {}",
            d(seconds)
        ));
    }
    let frames = frame_count(seconds, rate)?;
    let mut rng = JavaRandom::new(seed);
    let mut out = vec![0f64; frames];
    let mut last = 0f64;
    for (i, o) in out.iter_mut().enumerate() {
        let w = rng.next_gaussian();
        let x = i as f64 / frames as f64;
        *o = (w - last) * x * x;
        last = w;
    }
    Ok(out)
}
