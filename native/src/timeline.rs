//! A multi track timeline that places sounds at times and renders them to one buffer, a port of `Timeline.java`

use crate::buffer::{AudioBuffer, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
use crate::curve::Curve;
use crate::dsp::{db_to_linear, resample};
use crate::error::{AudioError, FILE_NOT_FOUND, Result, invalid};
use crate::jfmt::{d, round};
use crate::modulation::{balance_gains, linear};
use std::f64::consts::PI;
use std::sync::Arc;

/// The longest timeline, in seconds
pub const MAX_SECONDS: i64 = 1800;
/// The track sounds go to when none is named
pub const DEFAULT_TRACK: &str = "main";

enum Duck {
    Pump {
        starts: Vec<i64>,
        amount: f32,
        recovery: i64,
    },
    Side {
        trigger: String,
        amount: f32,
        threshold: f32,
        attack: f64,
        release: f64,
    },
}

struct Track {
    name: String,
    data: Vec<Vec<f32>>,
    used: usize,
    gain: f32,
    ducks: Vec<Duck>,
    /// gainDb and pan, in the order they were first set
    automation: Vec<(String, Arc<Curve>)>,
}

impl Track {
    fn ensure_capacity(&mut self, frames: usize) {
        let have = self.data[0].len();
        if frames <= have {
            return;
        }
        let capacity = (frames.max(have * 3 / 2)).min(i32::MAX as usize - 8);
        for column in self.data.iter_mut() {
            column.resize(capacity, 0.0);
        }
    }

    fn curve(&self, name: &str) -> Option<&Arc<Curve>> {
        self.automation
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, c)| c)
    }
}

/// A timeline
pub struct Timeline {
    bpm: f64,
    beats_per_bar: i64,
    rate: i32,
    channels: usize,
    tracks: Vec<Track>,
}

impl Timeline {
    /// A timeline at a tempo
    pub fn new(bpm: f64, beats_per_bar: i64, rate: i64, channels: i64) -> Result<Timeline> {
        if !bpm.is_finite() || !(1.0..=999.0).contains(&bpm) {
            return invalid(format!(
                "Tempo must be between 1 and 999 bpm but was {}",
                d(bpm)
            ));
        }
        if !(1..=64).contains(&beats_per_bar) {
            return invalid(format!(
                "Beats per bar must be between 1 and 64 but was {beats_per_bar}"
            ));
        }
        if rate < MIN_SAMPLE_RATE as i64 || rate > MAX_SAMPLE_RATE as i64 {
            return invalid(format!(
                "Sample rate must be between {MIN_SAMPLE_RATE} and {MAX_SAMPLE_RATE} Hz but was {rate}"
            ));
        }
        if channels != 1 && channels != 2 {
            return invalid(format!(
                "A timeline is mono (1) or stereo (2) but channels was {channels}"
            ));
        }
        Ok(Timeline {
            bpm,
            beats_per_bar,
            rate: rate as i32,
            channels: channels as usize,
            tracks: Vec::new(),
        })
    }

    /// Beats per minute
    pub fn bpm(&self) -> f64 {
        self.bpm
    }

    /// Beats in a bar
    pub fn beats_per_bar(&self) -> i64 {
        self.beats_per_bar
    }

    /// Sample rate
    pub fn rate(&self) -> i32 {
        self.rate
    }

    /// Channels
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Track names in the order they were made
    pub fn track_names(&self) -> Vec<String> {
        self.tracks.iter().map(|t| t.name.clone()).collect()
    }

    /// How long the sound on it lasts
    pub fn duration(&self) -> f64 {
        self.used_frames() as f64 / self.rate as f64
    }

    /// Seconds of a number of beats
    pub fn beat(&self, beats: f64) -> f64 {
        beats * 60.0 / self.bpm
    }

    /// Seconds of a number of bars
    pub fn bar(&self, bars: f64) -> f64 {
        self.beat(bars * self.beats_per_bar as f64)
    }

    fn track_for(&mut self, name: &str) -> &mut Track {
        if let Some(i) = self.tracks.iter().position(|t| t.name == name) {
            return &mut self.tracks[i];
        }
        self.tracks.push(Track {
            name: name.to_string(),
            data: vec![Vec::new(); self.channels],
            used: 0,
            gain: 1.0,
            ducks: Vec::new(),
            automation: Vec::new(),
        });
        self.tracks.last_mut().unwrap()
    }

    /// Place a sound at a time on a track
    pub fn add(
        &mut self,
        sound: &AudioBuffer,
        at: f64,
        track: &str,
        db: f64,
        pan: f64,
    ) -> Result<()> {
        if !at.is_finite() || at < 0.0 {
            return invalid(format!(
                "A sound must start at zero or later but the start was {}",
                d(at)
            ));
        }
        if !db.is_finite() || pan.is_nan() || !(-1.0..=1.0).contains(&pan) {
            return invalid("Gain must be a finite number of decibels and pan between -1 and 1");
        }
        if track.trim().is_empty() {
            return invalid("A track name cannot be empty");
        }
        if at > MAX_SECONDS as f64 {
            return invalid(format!(
                "A start of {} seconds is past the {MAX_SECONDS} second limit of a timeline",
                d(at)
            ));
        }
        let converted;
        let source = if sound.rate() == self.rate {
            sound
        } else {
            converted = resample(sound, self.rate as i64)?;
            &converted
        };
        if source.channels() > 2 {
            return invalid(format!(
                "Only mono and stereo sounds can be placed on a timeline but this one has {}",
                source.channels()
            ));
        }
        let start = round(at * self.rate as f64);
        let end = start + source.frames() as i64;
        if end > MAX_SECONDS * self.rate as i64 {
            return invalid(format!(
                "The sound would end past the {MAX_SECONDS} second limit of a timeline"
            ));
        }
        let channels = self.channels;
        let t = self.track_for(track);
        t.ensure_capacity(end as usize);
        let g = db_to_linear(db);
        let from = start as usize;
        let frames = source.frames();
        if channels == 2 && source.channels() == 1 {
            let angle = (pan + 1.0) * PI / 4.0;
            let left = (g * angle.cos()) as f32;
            let right = (g * angle.sin()) as f32;
            let input = source.channel(0);
            for i in 0..frames {
                t.data[0][from + i] += input[i] * left;
                t.data[1][from + i] += input[i] * right;
            }
        } else if channels == 2 {
            let left = (g * if pan > 0.0 {
                (pan * PI / 2.0).cos()
            } else {
                1.0
            }) as f32;
            let right = (g * if pan < 0.0 {
                (-pan * PI / 2.0).cos()
            } else {
                1.0
            }) as f32;
            for i in 0..frames {
                t.data[0][from + i] += source.channel(0)[i] * left;
                t.data[1][from + i] += source.channel(1)[i] * right;
            }
        } else {
            let scale = (g / source.channels() as f64) as f32;
            for ch in 0..source.channels() {
                let input = source.channel(ch);
                for i in 0..frames {
                    t.data[0][from + i] += input[i] * scale;
                }
            }
        }
        t.used = t.used.max(end as usize);
        Ok(())
    }

    /// The gain of a whole track
    pub fn set_track_gain(&mut self, track: &str, db: f64) -> Result<()> {
        if !db.is_finite() {
            return invalid(format!(
                "Track gain must be a finite number of decibels but was {}",
                d(db)
            ));
        }
        self.track_for(track).gain = db_to_linear(db) as f32;
        Ok(())
    }

    /// Duck a track at times, recovering over a time
    pub fn pump(
        &mut self,
        track: &str,
        times: &[f64],
        amount_db: f64,
        recovery: f64,
    ) -> Result<()> {
        if !amount_db.is_finite() || amount_db > 0.0 {
            return invalid(format!(
                "The ducking amount must be zero or a negative number of decibels but was {}",
                d(amount_db)
            ));
        }
        if !recovery.is_finite() || recovery <= 0.0 || recovery > MAX_SECONDS as f64 {
            return invalid(format!(
                "The recovery time must be more than zero and at most 1800 seconds but was {}",
                d(recovery)
            ));
        }
        let mut starts = Vec::with_capacity(times.len());
        for &time in times {
            if !time.is_finite() || time < 0.0 {
                return invalid(format!(
                    "Every ducking time must be zero or later but one was {}",
                    d(time)
                ));
            }
            starts.push(round(time * self.rate as f64).min(i32::MAX as i64));
        }
        let duck = Duck::Pump {
            starts,
            amount: db_to_linear(amount_db) as f32,
            recovery: round(recovery * self.rate as f64).max(1),
        };
        self.track_for(track).ducks.push(duck);
        Ok(())
    }

    /// Duck a track while another one plays
    pub fn duck(
        &mut self,
        track: &str,
        trigger: &str,
        amount_db: f64,
        threshold_db: f64,
        attack: f64,
        release: f64,
    ) -> Result<()> {
        if !amount_db.is_finite() || amount_db > 0.0 {
            return invalid(format!(
                "The ducking amount must be zero or a negative number of decibels but was {}",
                d(amount_db)
            ));
        }
        if !threshold_db.is_finite()
            || attack.is_nan()
            || attack < 0.0
            || release.is_nan()
            || release < 0.0
        {
            return invalid(
                "The threshold must be finite and the attack and release times cannot be negative",
            );
        }
        if !self.tracks.iter().any(|t| t.name == trigger) {
            return Err(AudioError::new(
                FILE_NOT_FOUND,
                format!("The trigger track [{trigger}] does not exist, add some sound to it first"),
            ));
        }
        if track == trigger {
            return invalid("A track cannot duck itself");
        }
        let duck = Duck::Side {
            trigger: trigger.to_string(),
            amount: db_to_linear(amount_db) as f32,
            threshold: db_to_linear(threshold_db) as f32,
            attack,
            release,
        };
        self.track_for(track).ducks.push(duck);
        Ok(())
    }

    /// Automate the gain or the pan of a track with a curve
    pub fn automate(&mut self, track: &str, param: &str, curve: Arc<Curve>) -> Result<()> {
        let kind = param.trim();
        let is_pan = kind.eq_ignore_ascii_case("pan");
        if !kind.eq_ignore_ascii_case("gainDb") && !is_pan {
            return invalid(format!("A track can automate gainDb or pan, not [{param}]"));
        }
        if is_pan && self.channels != 2 {
            return invalid(format!(
                "Pan can only be automated on a stereo timeline, this one has {} channel(s)",
                self.channels
            ));
        }
        let key = if is_pan { "pan" } else { "gainDb" };
        let t = self.track_for(track);
        match t.automation.iter_mut().find(|(k, _)| k == key) {
            Some(slot) => slot.1 = curve,
            None => t.automation.push((key.to_string(), curve)),
        }
        Ok(())
    }

    /// Mix every track down, with a tail of silence
    pub fn render(&self, tail: f64) -> Result<AudioBuffer> {
        if !tail.is_finite() || tail < 0.0 {
            return invalid(format!(
                "The tail must be zero or more seconds but was {}",
                d(tail)
            ));
        }
        let frames = self.used_frames() as i64 + round(tail * self.rate as f64);
        if frames > MAX_SECONDS * self.rate as i64 {
            return invalid(format!(
                "The rendered audio would pass the {MAX_SECONDS} second limit of a timeline"
            ));
        }
        for t in &self.tracks {
            if t.used == 0 && (t.gain != 1.0 || !t.ducks.is_empty() || !t.automation.is_empty()) {
                return invalid(format!(
                    "The track [{}] was given a gain, a duck or automation but no sound was ever added to it. Check the track name for a typo.",
                    t.name
                ));
            }
        }
        let frames = frames as usize;
        let mut out = vec![vec![0f32; frames]; self.channels];
        for t in &self.tracks {
            let mut curve = self.duck_curve(t);
            if let Some(volume) = t.curve("gainDb") {
                if t.used > 0 {
                    let c = curve.get_or_insert_with(|| vec![1f32; t.used]);
                    for (i, v) in c.iter_mut().enumerate() {
                        *v *= linear(volume.at(i as f64 / self.rate as f64)) as f32;
                    }
                }
            }
            let balance = match t.curve("pan") {
                Some(pan) if t.used > 0 => {
                    let mut b = vec![vec![0f32; t.used]; 2];
                    for i in 0..t.used {
                        let g = balance_gains(pan.at(i as f64 / self.rate as f64));
                        b[0][i] = g[0];
                        b[1][i] = g[1];
                    }
                    Some(b)
                }
                _ => None,
            };
            for (ch, dst) in out.iter_mut().enumerate() {
                let src = &t.data[ch];
                if curve.is_none() && balance.is_none() {
                    for i in 0..t.used {
                        dst[i] += src[i] * t.gain;
                    }
                } else {
                    for i in 0..t.used {
                        let mut g = t.gain * curve.as_ref().map(|c| c[i]).unwrap_or(1.0);
                        if let Some(b) = &balance {
                            g *= b[ch][i];
                        }
                        dst[i] += src[i] * g;
                    }
                }
            }
        }
        AudioBuffer::new(out, self.rate)
    }

    fn duck_curve(&self, t: &Track) -> Option<Vec<f32>> {
        if t.ducks.is_empty() || t.used == 0 {
            return None;
        }
        let mut curve = vec![1f32; t.used];
        for duck in &t.ducks {
            match duck {
                Duck::Pump {
                    starts,
                    amount,
                    recovery,
                } => {
                    for &start in starts {
                        let end = (t.used as i64).min(start + recovery);
                        let mut i = start;
                        while i < end {
                            curve[i as usize] *=
                                amount + (1.0 - amount) * ((i - start) as f32 / *recovery as f32);
                            i += 1;
                        }
                    }
                }
                Duck::Side {
                    trigger,
                    amount,
                    threshold,
                    attack,
                    release,
                } => {
                    if let Some(trig) = self.tracks.iter().find(|x| &x.name == trigger) {
                        self.sidechain(&mut curve, *amount, *threshold, *attack, *release, trig);
                    }
                }
            }
        }
        Some(curve)
    }

    #[allow(clippy::too_many_arguments)]
    fn sidechain(
        &self,
        curve: &mut [f32],
        amount: f32,
        threshold: f32,
        attack: f64,
        release: f64,
        trigger: &Track,
    ) {
        let rate = self.rate as f64;
        let attack = 1.0 - (-1.0 / (attack.max(1e-6) * rate)).exp();
        let release = 1.0 - (-1.0 / (release.max(1e-6) * rate)).exp();
        let follow = 1.0 - (-1.0 / (0.005 * rate)).exp();
        let mut envelope = 0f64;
        let mut gain = 1f64;
        for (i, c) in curve.iter_mut().enumerate() {
            let mut level = 0f64;
            if i < trigger.used {
                for ch in 0..self.channels {
                    level = level.max((trigger.data[ch][i].abs() * trigger.gain) as f64);
                }
            }
            envelope += (level - envelope) * if level > envelope { 0.5 } else { follow };
            let target = if envelope > threshold as f64 {
                amount as f64
            } else {
                1.0
            };
            gain += (target - gain) * if target < gain { attack } else { release };
            *c *= gain as f32;
        }
    }

    fn used_frames(&self) -> usize {
        self.tracks.iter().map(|t| t.used).max().unwrap_or(0)
    }
}
