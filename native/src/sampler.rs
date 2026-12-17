//! An instrument made from recordings, played at any note, a port of `Sampler.java`

use crate::buffer::AudioBuffer;
use crate::dsp::trim;
use crate::error::{Result, invalid};
use crate::jfmt::{d, round};
use crate::stretch::{loopify, varispeed};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

const MAX_NOTE_SECONDS: f64 = 600.0;
const MIN_LOOP_FRAMES: i64 = 64;

/// A recording and the note it sounds
pub struct Zone {
    /// The MIDI note of the recording
    pub root: f64,
    /// The recording
    pub audio: Arc<AudioBuffer>,
}

struct Prepared {
    pitched: AudioBuffer,
    looped: Option<AudioBuffer>,
    loop_at: usize,
}

/// A sampler
pub struct Sampler {
    zones: Vec<Zone>,
    looping: bool,
    loop_start: f64,
    loop_end: f64,
    crossfade: f64,
    cache: Mutex<HashMap<(usize, i64), Arc<Prepared>>>,
}

impl Sampler {
    /// A sampler from recordings
    pub fn new(
        mut zones: Vec<Zone>,
        looping: bool,
        loop_start: f64,
        loop_end: f64,
        crossfade: f64,
    ) -> Result<Sampler> {
        if zones.is_empty() {
            return invalid("A sampler needs at least one recording");
        }
        let (channels, rate) = (zones[0].audio.channels(), zones[0].audio.rate());
        for zone in &zones {
            if zone.audio.channels() != channels || zone.audio.rate() != rate {
                return invalid(format!(
                    "The recordings of a sampler must all have the same channels and sample rate, but {} and {} differ. Use audioChannels() and audioResample() to match them first",
                    zones[0].audio.describe(),
                    zone.audio.describe()
                ));
            }
            if zone.audio.frames() < 2 {
                return invalid("A recording of a sampler must have some sound in it");
            }
        }
        if loop_start < 0.0
            || loop_start.is_nan()
            || loop_end.is_nan()
            || loop_end < 0.0
            || (loop_end != 0.0 && loop_end <= loop_start)
            || crossfade < 0.0
            || crossfade.is_nan()
        {
            return invalid(
                "The loop must start at zero or later and end after it starts (0 for the end of the recording), and the crossfade cannot be negative",
            );
        }
        if looping {
            for zone in &zones {
                let seconds = zone.audio.duration();
                let end = if loop_end == 0.0 { seconds } else { loop_end };
                if loop_start >= seconds
                    || end > seconds + 1e-9
                    || (end - loop_start) * (zone.audio.rate() as f64) < MIN_LOOP_FRAMES as f64
                {
                    return invalid(format!(
                        "The loop from {} to {} seconds does not fit in a recording of {} seconds, or is shorter than {MIN_LOOP_FRAMES} samples",
                        d(loop_start),
                        d(end),
                        d(seconds)
                    ));
                }
            }
        }
        zones.sort_by(|a, b| a.root.total_cmp(&b.root));
        Ok(Sampler {
            zones,
            looping,
            loop_start,
            loop_end,
            crossfade,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// Channels of its recordings
    pub fn channels(&self) -> usize {
        self.zones[0].audio.channels()
    }

    /// Sample rate of its recordings
    pub fn rate(&self) -> i32 {
        self.zones[0].audio.rate()
    }

    fn nearest(&self, midi: f64) -> usize {
        let mut best = 0;
        let mut best_distance = f64::MAX;
        for (i, zone) in self.zones.iter().enumerate() {
            let distance = (midi - zone.root).abs();
            if distance < best_distance - 1e-9 {
                best_distance = distance;
                best = i;
            }
        }
        best
    }

    fn prepare(&self, index: usize, midi: f64) -> Result<Arc<Prepared>> {
        let zone = &self.zones[index];
        let cents = round((midi - zone.root) * 100.0);
        let factor = 2f64.powf(cents as f64 / 1200.0);
        if !(0.125..=8.0).contains(&factor) {
            return invalid(format!(
                "The note is more than three octaves from the nearest recording of the sampler (which sounds at {}). Add a recording nearer to it.",
                d(zone.root)
            ));
        }
        if let Some(found) = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(index, cents))
        {
            return Ok(found.clone());
        }
        let pitched = varispeed(&zone.audio, factor)?;
        let (mut looped, mut at) = (None, 0usize);
        if self.looping {
            let rate = pitched.rate() as f64;
            let frames = pitched.frames() as i64;
            let mut from = round(self.loop_start / factor * rate);
            let to = if self.loop_end == 0.0 {
                frames
            } else {
                frames.min(round(self.loop_end / factor * rate))
            };
            from = from.min((to - MIN_LOOP_FRAMES).max(0));
            let region = trim(&pitched, from as f64 / rate, to as f64 / rate)?;
            let fade = self.crossfade.min(region.duration() / 2.5);
            looped = Some(loopify(&region, fade)?);
            at = from as usize;
        }
        let prepared = Arc::new(Prepared {
            pitched,
            looped,
            loop_at: at,
        });
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((index, cents), prepared.clone());
        Ok(prepared)
    }

    /// Play a note: `seconds` 0 plays the whole recording
    pub fn note(
        &self,
        midi: f64,
        seconds: f64,
        velocity: f64,
        attack: f64,
        release: f64,
    ) -> Result<AudioBuffer> {
        if midi.is_nan() || !(0.0..=135.0).contains(&midi) {
            return invalid(
                "The note must be a MIDI number from 0 to 135 or a note name from C-1 to G9",
            );
        }
        if !(0.0..=1.0).contains(&velocity) {
            return invalid(format!(
                "The velocity must be between 0 and 1 but was {}",
                d(velocity)
            ));
        }
        if !(0.0..=MAX_NOTE_SECONDS).contains(&seconds)
            || !(0.0..=60.0).contains(&attack)
            || !(0.0..=60.0).contains(&release)
        {
            return invalid(format!(
                "The seconds must be between 0 and {} and the attack and release between 0 and 60, but they were {}, {} and {}",
                d(MAX_NOTE_SECONDS),
                d(seconds),
                d(attack),
                d(release)
            ));
        }
        let prepared = self.prepare(self.nearest(midi), midi)?;
        let pitched = &prepared.pitched;
        let rate = pitched.rate() as f64;
        let gate = if seconds > 0.0 {
            seconds
        } else {
            pitched.duration()
        };
        let fade_out = if seconds > 0.0 { release } else { 0.0 };
        let gate_frames = round(gate * rate) as usize;
        let total = gate_frames + round(fade_out * rate) as usize;
        let mut out = vec![vec![0f32; total]; pitched.channels()];
        for (ch, dst) in out.iter_mut().enumerate() {
            let input = pitched.channel(ch);
            match &prepared.looped {
                Some(block) if total > input.len() => {
                    let head = prepared.loop_at.min(input.len());
                    let n = head.min(total);
                    dst[..n].copy_from_slice(&input[..n]);
                    let block = block.channel(ch);
                    for (k, i) in (head..total).enumerate() {
                        dst[i] = block[k % block.len()];
                    }
                }
                _ => {
                    let n = input.len().min(total);
                    dst[..n].copy_from_slice(&input[..n]);
                }
            }
        }
        let attack_frames = round(attack * rate) as usize;
        let release_frames = total - gate_frames;
        for dst in out.iter_mut() {
            for (i, v) in dst.iter_mut().enumerate() {
                let mut g = velocity;
                if i < attack_frames {
                    g *= (PI / 2.0 * (i as f64 + 0.5) / attack_frames as f64).sin();
                }
                if i >= gate_frames && release_frames > 0 {
                    g *=
                        (PI / 2.0 * ((i - gate_frames) as f64 + 0.5) / release_frames as f64).cos();
                }
                *v *= g as f32;
            }
        }
        AudioBuffer::new(out, pitched.rate())
    }
}
