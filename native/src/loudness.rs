//! Loudness in LUFS (ITU-R BS.1770 and EBU R128) and mastering to a target: ports of `Loudness` and `Mastering`

use crate::buffer::AudioBuffer;
use crate::dsp::{SILENCE, gain, require_db, require_finite};
use crate::effects::limit_true_peak;
use crate::error::{Result, invalid};
use crate::jfmt::d;
use std::f64::consts::PI;
use std::sync::OnceLock;

/// The level reported for silence
pub const FLOOR: f64 = -120.0;

/// A loudness measurement
pub struct Measure {
    /// Integrated loudness, LUFS
    pub integrated: f64,
    /// Loudness range, LU
    pub range: f64,
    /// True peak, dBFS
    pub true_peak: f64,
    /// Sample peak, dBFS
    pub sample_peak: f64,
    /// Loudest 400 ms
    pub momentary_max: f64,
    /// Loudest 3 s
    pub short_term_max: f64,
}

struct Energy {
    segments: Vec<f64>,
    whole: f64,
    frames: usize,
}

/// Measure a buffer
pub fn measure(audio: &AudioBuffer) -> Measure {
    let energy = energy(audio);
    let momentary = windows(&energy, 4);
    let short_term = windows(&energy, 30);
    Measure {
        integrated: gated_integrated(&momentary),
        range: loudness_range(&short_term),
        true_peak: true_peak_db(audio),
        sample_peak: to_db(audio.peak() as f64),
        momentary_max: max_or(&momentary),
        short_term_max: max_or(&short_term),
    }
}

/// Integrated loudness only
pub fn integrated(audio: &AudioBuffer) -> f64 {
    gated_integrated(&windows(&energy(audio), 4))
}

fn energy(audio: &AudioBuffer) -> Energy {
    let rate = audio.rate();
    let frames = audio.frames();
    let hop = (rate / 10).max(1) as usize;
    let count = frames / hop;
    let mut sums = vec![0f64; count];
    let mut total = 0f64;
    let weights = channel_weights(audio.channels());
    let shelf = shelf_coefficients(rate);
    let high = high_pass_coefficients(rate);
    for ch in 0..audio.channels() {
        if weights[ch] == 0.0 {
            continue;
        }
        let input = audio.channel(ch);
        let w = weights[ch];
        let (mut x1, mut x2, mut y1, mut y2, mut h1, mut h2, mut z1, mut z2) =
            (0f64, 0f64, 0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
        for i in 0..frames {
            let x = input[i] as f64;
            let mut y =
                shelf[0] * x + shelf[1] * x1 + shelf[2] * x2 - shelf[3] * y1 - shelf[4] * y2;
            x2 = x1;
            x1 = x;
            y2 = y1;
            y1 = y;
            if y.abs() < SILENCE {
                y = 0.0;
            }
            let mut z = high[0] * y + high[1] * h1 + high[2] * h2 - high[3] * z1 - high[4] * z2;
            if z.abs() < SILENCE {
                z = 0.0;
            }
            h2 = h1;
            h1 = y;
            z2 = z1;
            z1 = z;
            let e = w * z * z;
            total += e;
            let segment = i / hop;
            if segment < count {
                sums[segment] += e;
            }
        }
    }
    for s in sums.iter_mut() {
        *s /= hop as f64;
    }
    Energy {
        segments: sums,
        whole: if frames == 0 {
            0.0
        } else {
            total / frames as f64
        },
        frames,
    }
}

fn windows(energy: &Energy, per: usize) -> Vec<f64> {
    let segments = &energy.segments;
    if segments.len() < per {
        return if per == 4 && energy.frames > 0 {
            vec![lufs(energy.whole)]
        } else {
            Vec::new()
        };
    }
    let count = segments.len() - per + 1;
    let mut out = vec![0f64; count];
    let mut sum: f64 = segments[..per].iter().sum();
    out[0] = lufs(sum / per as f64);
    for b in 1..count {
        sum += segments[b + per - 1] - segments[b - 1];
        out[b] = lufs(sum.max(0.0) / per as f64);
    }
    out
}

fn lufs(mean_square: f64) -> f64 {
    if mean_square <= 0.0 {
        f64::NEG_INFINITY
    } else {
        -0.691 + 10.0 * mean_square.log10()
    }
}

fn gated_integrated(blocks: &[f64]) -> f64 {
    let (mut sum, mut count) = (0f64, 0usize);
    for &b in blocks {
        if b > -70.0 {
            sum += 10f64.powf((b + 0.691) / 10.0);
            count += 1;
        }
    }
    if count == 0 {
        return FLOOR;
    }
    let relative = lufs(sum / count as f64) - 10.0;
    sum = 0.0;
    count = 0;
    for &b in blocks {
        if b > -70.0 && b > relative {
            sum += 10f64.powf((b + 0.691) / 10.0);
            count += 1;
        }
    }
    if count == 0 {
        FLOOR
    } else {
        lufs(sum / count as f64)
    }
}

fn loudness_range(short_term: &[f64]) -> f64 {
    let mut kept = Vec::new();
    let mut sum = 0f64;
    for &b in short_term {
        if b > -70.0 {
            kept.push(b);
            sum += 10f64.powf((b + 0.691) / 10.0);
        }
    }
    if kept.is_empty() {
        return 0.0;
    }
    let relative = lufs(sum / kept.len() as f64) - 20.0;
    let mut gated: Vec<f64> = kept.into_iter().filter(|&b| b > relative).collect();
    if gated.is_empty() {
        return 0.0;
    }
    gated.sort_by(f64::total_cmp);
    percentile(&gated, 0.95) - percentile(&gated, 0.10)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    let position = p * (sorted.len() - 1) as f64;
    let low = position.floor() as usize;
    let high = position.ceil() as usize;
    sorted[low] + (sorted[high] - sorted[low]) * (position - low as f64)
}

fn max_or(values: &[f64]) -> f64 {
    values
        .iter()
        .copied()
        .filter(|v| !v.is_infinite())
        .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))))
        .unwrap_or(FLOOR)
}

fn to_db(linear: f64) -> f64 {
    if linear <= 0.0 {
        FLOOR
    } else {
        (20.0 * linear.log10()).max(FLOOR)
    }
}

/// The BS.1770 channel weights
pub fn channel_weights(channels: usize) -> Vec<f64> {
    let mut w = vec![1.0; channels];
    if channels == 4 {
        w[2] = 1.41;
        w[3] = 1.41;
    } else if channels == 5 {
        w[3] = 1.41;
        w[4] = 1.41;
    } else if channels >= 6 {
        w[3] = 0.0;
        for x in w.iter_mut().take(channels.min(8)).skip(4) {
            *x = 1.41;
        }
    }
    w
}

fn shelf_coefficients(rate: i32) -> [f64; 5] {
    let f0 = 1681.974450955533;
    let g = 3.999843853973347;
    let q = 0.7071752369554196;
    let k = (PI * f0 / rate as f64).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.4996667741545416);
    let a0 = 1.0 + k / q + k * k;
    [
        (vh + vb * k / q + k * k) / a0,
        2.0 * (k * k - vh) / a0,
        (vh - vb * k / q + k * k) / a0,
        2.0 * (k * k - 1.0) / a0,
        (1.0 - k / q + k * k) / a0,
    ]
}

fn high_pass_coefficients(rate: i32) -> [f64; 5] {
    let f0 = 38.13547087602444;
    let q = 0.5003270373238773;
    let k = (PI * f0 / rate as f64).tan();
    let a0 = 1.0 + k / q + k * k;
    [
        1.0,
        -2.0,
        1.0,
        2.0 * (k * k - 1.0) / a0,
        (1.0 - k / q + k * k) / a0,
    ]
}

const TAPS: usize = 32;

fn sinc(x: f64) -> f64 {
    if x == 0.0 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    }
}

fn phases(factor: usize) -> &'static Vec<Vec<f64>> {
    static TWO: OnceLock<Vec<Vec<f64>>> = OnceLock::new();
    static FOUR: OnceLock<Vec<Vec<f64>>> = OnceLock::new();
    let cell = if factor == 2 { &TWO } else { &FOUR };
    cell.get_or_init(|| {
        (0..factor)
            .map(|p| {
                let offset = p as f64 / factor as f64;
                let mut phase: Vec<f64> = (0..TAPS)
                    .map(|t| {
                        let x = t as f64 - (TAPS / 2) as f64 + 1.0 - offset;
                        sinc(x) * (0.5 + 0.5 * (PI * x / (TAPS as f64 / 2.0 + 1.0)).cos())
                    })
                    .collect();
                let sum: f64 = phase.iter().sum();
                for v in phase.iter_mut() {
                    *v /= sum;
                }
                phase
            })
            .collect()
    })
}

/// The true peak in dBFS, found by four times oversampling below 96 kHz
pub fn true_peak_db(audio: &AudioBuffer) -> f64 {
    let factor = if audio.rate() >= 192000 {
        1
    } else if audio.rate() >= 96000 {
        2
    } else {
        4
    };
    if factor == 1 {
        return to_db(audio.peak() as f64);
    }
    let phases = phases(factor);
    let l1 = phases
        .iter()
        .map(|p| p.iter().map(|t| t.abs()).sum::<f64>())
        .fold(0.0, f64::max);
    const BLOCK: usize = 128;
    let mut peak = audio.peak() as f64;
    for ch in 0..audio.channels() {
        let input = audio.channel(ch);
        let n = input.len() as i64;
        let mut start = 0i64;
        while start < n {
            let end = n.min(start + BLOCK as i64);
            let from = 0.max(start - (TAPS / 2) as i64 + 1);
            let to = n.min(end + (TAPS / 2) as i64);
            let mut local = 0f32;
            for i in from..to {
                local = local.max(input[i as usize].abs());
            }
            if local as f64 * l1 > peak {
                for i in start..end {
                    let base = i - (TAPS / 2) as i64 + 1;
                    for phase in phases.iter() {
                        let lo = 0.max(-base) as usize;
                        let hi = (TAPS as i64).min(n - base) as usize;
                        let mut acc = 0f64;
                        for t in lo..hi {
                            acc += input[(base + t as i64) as usize] as f64 * phase[t];
                        }
                        peak = peak.max(acc.abs());
                    }
                }
            }
            start += BLOCK as i64;
        }
    }
    to_db(peak)
}

/// The loudness targets that have names
pub const PRESETS: [(&str, f64); 5] = [
    ("streaming", -14.0),
    ("podcast", -16.0),
    ("game", -16.0),
    ("broadcast", -23.0),
    ("cinema", -24.0),
];

fn check(lufs: f64) -> Result<f64> {
    if lufs > 0.0 || lufs < -70.0 {
        return invalid(format!(
            "The loudness target must be between -70 and 0 LUFS but was {}",
            d(lufs)
        ));
    }
    Ok(lufs)
}

/// A target given as a number of LUFS or a preset name
pub fn target(value: &crate::host::V) -> Result<f64> {
    use crate::host::V;
    if let V::Num(_) | V::Int(_) = value {
        return check(value.as_num().unwrap_or(0.0));
    }
    let text = value.as_text().unwrap_or_default().trim().to_lowercase();
    if let Some((_, lufs)) = PRESETS.iter().find(|(name, _)| *name == text) {
        return Ok(*lufs);
    }
    match crate::synth::parse_java_double(&text) {
        Some(n) => check(n),
        None => invalid(format!(
            "Unknown loudness target [{}]. Use a number of LUFS or one of {}",
            value.as_text().unwrap_or_default(),
            crate::jfmt::list(PRESETS.iter().map(|(n, _)| *n))
        )),
    }
}

/// Bring a buffer to a loudness, with a true peak limiter
pub fn to_loudness(
    audio: &AudioBuffer,
    target: f64,
    true_peak_ceiling: f64,
) -> Result<AudioBuffer> {
    require_db(target, "target")?;
    require_finite(true_peak_ceiling, "truePeakDb")?;
    if true_peak_ceiling > 0.0 || true_peak_ceiling < -20.0 {
        return invalid(format!(
            "The true peak ceiling must be between -20 and 0 dBFS but was {}",
            d(true_peak_ceiling)
        ));
    }
    let measured = integrated(audio);
    if measured <= FLOOR {
        return Ok(audio.clone());
    }
    let mut correction = target - measured;
    let mut result = None;
    for _ in 0..4 {
        let gained = gain(audio, correction)?;
        let limited = limit_true_peak(&gained, true_peak_ceiling, 150.0, 5.0)?;
        let now = integrated(&limited);
        result = Some(limited);
        let error = target - now;
        if error.abs() < 0.05 {
            break;
        }
        correction += error;
        if correction + measured > 40.0 {
            break;
        }
    }
    Ok(result.unwrap_or_else(|| audio.clone()))
}
