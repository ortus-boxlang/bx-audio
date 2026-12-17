//! Curves over time: point curves and LFOs, a port of `Curves.java`. A curve is a native object with an `at( seconds )` member.

use crate::error::{Result, invalid};
use crate::jfmt::{d, list};
use std::f64::consts::PI;

/// The LFO shapes
pub const LFO_SHAPES: [&str; 5] = ["sine", "triangle", "saw", "square", "random"];
/// How points are joined
pub const INTERPOLATIONS: [&str; 3] = ["linear", "smooth", "step"];

/// A value that changes over time
#[derive(Clone, Debug)]
pub enum Curve {
    /// A low frequency oscillator
    Lfo {
        kind: String,
        rate: f64,
        depth: f64,
        center: f64,
        phase: f64,
        fade_in: f64,
        seed: i64,
    },
    /// Points joined by an interpolation
    Points {
        kind: String,
        times: Vec<f64>,
        values: Vec<f64>,
    },
}

fn finite(v: f64, what: &str) -> Result<()> {
    if !v.is_finite() {
        return invalid(format!(
            "The {what} must be a finite number but was {}",
            d(v)
        ));
    }
    Ok(())
}

/// An LFO
pub fn lfo(
    shape: &str,
    rate: f64,
    depth: f64,
    center: f64,
    phase: f64,
    fade_in: f64,
    seed: i64,
) -> Result<Curve> {
    let kind = shape.to_lowercase();
    if !LFO_SHAPES.contains(&kind.as_str()) {
        return invalid(format!(
            "Unknown LFO shape [{shape}]. Use one of {}",
            list(LFO_SHAPES)
        ));
    }
    finite(rate, "rate")?;
    finite(depth, "depth")?;
    finite(center, "center")?;
    finite(phase, "phase")?;
    finite(fade_in, "fadeIn")?;
    if rate <= 0.0 || rate > 1000.0 {
        return invalid(format!(
            "The rate must be above 0 and at most 1000 cycles per second but was {}",
            d(rate)
        ));
    }
    if !(0.0..=1.0).contains(&phase) || fade_in < 0.0 {
        return invalid("The phase must be between 0 and 1 and the fade in cannot be negative");
    }
    Ok(Curve::Lfo {
        kind,
        rate,
        depth,
        center,
        phase,
        fade_in,
        seed,
    })
}

fn random(seed: i64, cycle: i64) -> f64 {
    let mut z = seed
        .wrapping_mul(0x9E3779B97F4A7C15u64 as i64)
        .wrapping_add(cycle.wrapping_mul(0xBF58476D1CE4E5B9u64 as i64))
        .wrapping_add(0x94D049BB133111EBu64 as i64);
    z = (z ^ ((z as u64) >> 30) as i64).wrapping_mul(0xBF58476D1CE4E5B9u64 as i64);
    z = (z ^ ((z as u64) >> 27) as i64).wrapping_mul(0x94D049BB133111EBu64 as i64);
    z ^= ((z as u64) >> 31) as i64;
    (((z as u64) >> 11) as f64 / (1u64 << 53) as f64) * 2.0 - 1.0
}

/// A curve through points of `(seconds, value)`
pub fn points(points: &[(f64, f64)], interpolation: &str) -> Result<Curve> {
    let kind = interpolation.to_lowercase();
    if !INTERPOLATIONS.contains(&kind.as_str()) {
        return invalid(format!(
            "Unknown interpolation [{interpolation}]. Use one of {}",
            list(INTERPOLATIONS)
        ));
    }
    if points.is_empty() {
        return invalid("A curve needs at least one point");
    }
    for &(t, v) in points {
        finite(t, "time of a point")?;
        finite(v, "value of a point")?;
        if t < 0.0 {
            return invalid(format!(
                "The time of a point cannot be negative but was {}",
                d(t)
            ));
        }
    }
    let mut sorted = points.to_vec();
    // a stable sort, as Java's List.sort
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    for i in 1..sorted.len() {
        if sorted[i].0 == sorted[i - 1].0 {
            return invalid(format!(
                "Two points are at the same time, {} seconds",
                d(sorted[i].0)
            ));
        }
    }
    Ok(Curve::Points {
        kind,
        times: sorted.iter().map(|p| p.0).collect(),
        values: sorted.iter().map(|p| p.1).collect(),
    })
}

impl Curve {
    /// The value at a time in seconds
    pub fn at(&self, seconds: f64) -> f64 {
        match self {
            Curve::Lfo {
                kind,
                rate,
                depth,
                center,
                phase,
                fade_in,
                seed,
            } => {
                let cycles = phase + rate * seconds.max(0.0);
                let whole = cycles.floor();
                let x = cycles - whole;
                let wave = match kind.as_str() {
                    "sine" => (2.0 * PI * x).sin(),
                    "triangle" => {
                        if x < 0.25 {
                            4.0 * x
                        } else if x < 0.75 {
                            2.0 - 4.0 * x
                        } else {
                            4.0 * x - 4.0
                        }
                    }
                    "saw" => {
                        if x < 0.5 {
                            2.0 * x
                        } else {
                            2.0 * x - 2.0
                        }
                    }
                    "square" => {
                        if x < 0.5 {
                            1.0
                        } else {
                            -1.0
                        }
                    }
                    _ => random(*seed, whole as i64),
                };
                let grow = if *fade_in > 0.0 {
                    (seconds.max(0.0) / fade_in).min(1.0)
                } else {
                    1.0
                };
                center + depth * wave * grow
            }
            Curve::Points {
                kind,
                times,
                values,
            } => {
                if seconds <= times[0] {
                    return values[0];
                }
                let last = times.len() - 1;
                if seconds >= times[last] {
                    return values[last];
                }
                let (mut lo, mut hi) = (0, last);
                while hi - lo > 1 {
                    let mid = (lo + hi) / 2;
                    if times[mid] <= seconds {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                if kind == "step" {
                    return values[lo];
                }
                let mut f = (seconds - times[lo]) / (times[hi] - times[lo]);
                if kind == "smooth" {
                    f = f * f * (3.0 - 2.0 * f);
                }
                values[lo] + (values[hi] - values[lo]) * f
            }
        }
    }
}
