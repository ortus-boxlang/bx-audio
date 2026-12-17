//! The real time mixer, a port of the JVM `Mixer` and `Playback`: many sounds at once, each with its own volume, pan and pitch, on buses
//! with their own volume under a master volume. One function mixes a block; a thread that feeds the sound card (or keeps time with no
//! sound) calls it, or the script does through `render`.

use crate::buffer::AudioBuffer;
use crate::dsp;
use crate::error::{AudioError, INVALID_ARGUMENT, Result, err, invalid};
use crate::jfmt::{self, d};
use crate::output;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// Frames mixed per block
pub const BLOCK: usize = 512;

/// The options of `play`
#[derive(Clone, Debug, Default)]
pub struct PlayOptions {
    /// The bus name, default main
    pub bus: Option<String>,
    /// Level, default 1
    pub volume: Option<f64>,
    /// -1 left to 1 right
    pub pan: Option<f64>,
    /// Speed factor
    pub pitch: Option<f64>,
    /// Repeat until stopped
    pub looping: Option<bool>,
    /// Loop start in seconds
    pub loop_start: Option<f64>,
    /// Loop end in seconds
    pub loop_end: Option<f64>,
    /// Seconds into the sound to begin at
    pub start: Option<f64>,
    /// Fade in over seconds
    pub fade_in: Option<f64>,
}

struct PlaybackState {
    volume: f64,
    pan: f64,
    pitch: f64,
    paused: bool,
    finished: bool,
    position: f64,
    current_gain: f64,
    fade_target: f64,
    fade_frames_left: i64,
    stop_when_faded: bool,
    fade_level: f64,
}

/// One sound being played by a mixer
pub struct Playback {
    data: Arc<Vec<Vec<f32>>>,
    frames: usize,
    bus: String,
    looping: bool,
    loop_start: f64,
    loop_end: f64,
    rate: i32,
    state: Mutex<PlaybackState>,
}

impl Playback {
    fn lock(&self) -> std::sync::MutexGuard<'_, PlaybackState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Playing: not finished and not paused
    pub fn is_playing(&self) -> bool {
        let s = self.lock();
        !s.finished && !s.paused
    }

    /// Done
    pub fn is_finished(&self) -> bool {
        self.lock().finished
    }

    /// Paused
    pub fn is_paused(&self) -> bool {
        self.lock().paused
    }

    /// The bus
    pub fn bus(&self) -> &str {
        &self.bus
    }

    /// The volume setting
    pub fn volume(&self) -> f64 {
        self.lock().volume
    }

    /// The pan setting
    pub fn pan(&self) -> f64 {
        self.lock().pan
    }

    /// The pitch setting
    pub fn pitch(&self) -> f64 {
        self.lock().pitch
    }

    /// How far into the sound, in seconds of the sound at normal speed
    pub fn position(&self) -> f64 {
        self.lock().position / self.rate as f64
    }

    /// Set the volume
    pub fn set_volume(&self, volume: f64) {
        self.lock().volume = 0f64.max(volume);
    }

    /// Set the pan, -1 to 1
    pub fn set_pan(&self, pan: f64) {
        self.lock().pan = (-1f64).max(1f64.min(pan));
    }

    /// Set the playback speed
    pub fn set_pitch(&self, pitch: f64) -> Result<()> {
        if pitch <= 0.0 || pitch > 16.0 || pitch.is_nan() {
            return err(
                "BoxRuntimeException",
                format!(
                    "The pitch must be above 0 and at most 16 but was {}",
                    d(pitch)
                ),
            );
        }
        self.lock().pitch = pitch;
        Ok(())
    }

    /// Pause
    pub fn pause(&self) {
        self.lock().paused = true;
    }

    /// Resume
    pub fn resume(&self) {
        self.lock().paused = false;
    }

    /// Stop at once
    pub fn stop(&self) {
        self.lock().finished = true;
    }

    /// Fade out over a time, then stop
    pub fn stop_fade(&self, seconds: f64) {
        if seconds <= 0.0 {
            self.stop();
            return;
        }
        let mut s = self.lock();
        Self::fade_locked(&mut s, 0.0, seconds, self.rate);
        s.stop_when_faded = true;
    }

    /// Move the volume to a level over a time
    pub fn fade_to(&self, level: f64, seconds: f64) {
        let mut s = self.lock();
        Self::fade_locked(&mut s, level, seconds, self.rate);
    }

    fn fade_locked(s: &mut PlaybackState, level: f64, seconds: f64, rate: i32) {
        s.stop_when_faded = false;
        s.fade_target = 0f64.max(level);
        s.fade_frames_left = 1i64.max(jfmt::round(seconds * rate as f64));
    }
}

fn advance_fade(s: &mut PlaybackState) -> f64 {
    if s.fade_target >= 0.0 && s.fade_frames_left > 0 {
        s.fade_level += (s.fade_target - s.fade_level) / s.fade_frames_left as f64;
        s.fade_frames_left -= 1;
        if s.fade_frames_left == 0 {
            s.fade_level = s.fade_target;
            s.fade_target = -1.0;
            if s.stop_when_faded {
                s.finished = true;
            }
        }
    }
    s.fade_level
}

struct MixState {
    voices: Vec<Arc<Playback>>,
    buses: HashMap<String, f64>,
    master: f64,
}

/// The part of a mixer the device thread shares
pub struct Shared {
    rate: i32,
    channels: usize,
    state: Mutex<MixState>,
    running: AtomicBool,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, MixState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the device thread should keep going
    pub fn running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Output channels
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Output rate
    pub fn rate(&self) -> i32 {
        self.rate
    }

    /// Mix the next block into `out`, which is overwritten
    pub fn mix(&self, out: &mut [Vec<f32>], frames: usize) {
        for c in out.iter_mut() {
            c[..frames].fill(0.0);
        }
        let mut state = self.lock();
        let master = state.master;
        let buses = state.buses.clone();
        state.voices.retain(|v| !v.lock().finished);
        for v in state.voices.iter() {
            let mut s = v.lock();
            if s.paused {
                continue;
            }
            let bus = buses.get(&v.bus).copied().unwrap_or(1.0) * master;
            mix_voice(v, &mut s, bus, out, frames, self.channels);
        }
        drop(state);
        for c in out.iter_mut() {
            for x in c[..frames].iter_mut() {
                *x = x.clamp(-1.0, 1.0);
            }
        }
    }
}

fn mix_voice(
    v: &Playback,
    s: &mut PlaybackState,
    bus: f64,
    out: &mut [Vec<f32>],
    frames: usize,
    channels: usize,
) {
    let angle = (s.pan + 1.0) * std::f64::consts::PI / 4.0;
    let stereo = v.data.len() == 2;
    let norm = if stereo { 2f64.sqrt() } else { 1.0 };
    let left = angle.cos() * norm;
    let right = angle.sin() * norm;
    let gain0 = if s.current_gain < 0.0 {
        s.volume * bus
    } else {
        s.current_gain
    };
    let target = s.volume * bus;
    let l = &v.data[0];
    let r = if stereo { &v.data[1] } else { l };
    let step = s.pitch;
    for i in 0..frames {
        let mut position = s.position;
        if v.looping && position >= v.loop_end {
            position -= (v.loop_end - v.loop_start)
                * ((position - v.loop_start) / (v.loop_end - v.loop_start)).floor();
            s.position = position;
        }
        if position >= v.frames as f64 - 1.0 && !v.looping {
            s.finished = true;
            break;
        }
        let index = position as i64;
        let index = index.clamp(0, v.frames as i64 - 1) as usize;
        let frac = position - index as f64;
        let mut next = index as i64 + 1;
        if next as f64 >= v.loop_end && v.looping {
            next = v.loop_start as i64 + (next - v.loop_end as i64);
        }
        if next >= v.frames as i64 {
            next = v.frames as i64 - 1;
        }
        let next = next.max(0) as usize;
        let sl = l[index] as f64 + (l[next] as f64 - l[index] as f64) * frac;
        let sr = r[index] as f64 + (r[next] as f64 - r[index] as f64) * frac;
        let gain = (gain0 + (target - gain0) * (i + 1) as f64 / frames as f64) * advance_fade(s);
        if channels == 1 {
            out[0][i] += ((sl + sr) * 0.5 * gain) as f32;
        } else {
            out[0][i] += (sl * left * gain) as f32;
            out[1][i] += (sr * right * gain) as f32;
        }
        s.position = position + step;
    }
    s.current_gain = target;
}

/// A real time mixer
pub struct Mixer {
    shared: Arc<Shared>,
    output: String,
    closed: AtomicBool,
    converted: Mutex<HashMap<usize, (Weak<AudioBuffer>, Arc<Vec<Vec<f32>>>)>>,
    device: Mutex<Option<output::Device>>,
}

static OPEN: Mutex<Vec<Weak<Mixer>>> = Mutex::new(Vec::new());

impl Mixer {
    /// Open a mixer: output is speakers, null or memory
    pub fn open(rate: i64, channels: i64, output: &str) -> Result<Arc<Mixer>> {
        if !(8000..=192000).contains(&rate) {
            return invalid(format!(
                "The mixer sample rate must be between 8000 and 192000 Hz but was {rate}"
            ));
        }
        if !(1..=2).contains(&channels) {
            return invalid(format!(
                "The mixer has 1 or 2 channels but was asked for {channels}"
            ));
        }
        let mode = output.to_lowercase();
        if !["speakers", "null", "memory"].contains(&mode.as_str()) {
            return invalid(format!(
                "Unknown mixer output [{output}]. Use speakers, null or memory."
            ));
        }
        let shared = Arc::new(Shared {
            rate: rate as i32,
            channels: channels as usize,
            state: Mutex::new(MixState {
                voices: Vec::new(),
                buses: HashMap::new(),
                master: 1.0,
            }),
            running: AtomicBool::new(true),
        });
        let mixer = Arc::new(Mixer {
            shared: shared.clone(),
            output: mode.clone(),
            closed: AtomicBool::new(false),
            converted: Mutex::new(HashMap::new()),
            device: Mutex::new(None),
        });
        if mode != "memory" {
            let device = output::Device::start(shared, mode == "speakers")?;
            *mixer.device.lock().unwrap() = Some(device);
            let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
            open.retain(|m| m.strong_count() > 0);
            open.push(Arc::downgrade(&mixer));
        }
        Ok(mixer)
    }

    /// Close every mixer that is still open
    pub fn close_all() {
        let open: Vec<Weak<Mixer>> =
            std::mem::take(&mut *OPEN.lock().unwrap_or_else(|e| e.into_inner()));
        for m in open.iter().filter_map(Weak::upgrade) {
            m.close();
        }
    }

    /// Output sample rate
    pub fn rate(&self) -> i32 {
        self.shared.rate
    }

    /// Output channels
    pub fn channels(&self) -> usize {
        self.shared.channels
    }

    /// speakers, null or memory
    pub fn output(&self) -> &str {
        &self.output
    }

    fn prepare(&self, sound: &Arc<AudioBuffer>) -> Result<Arc<Vec<Vec<f32>>>> {
        let key = Arc::as_ptr(sound) as usize;
        let mut cache = self.converted.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((weak, data)) = cache.get(&key) {
            if weak.upgrade().is_some_and(|s| Arc::ptr_eq(&s, sound)) {
                return Ok(data.clone());
            }
        }
        cache.retain(|_, (w, _)| w.strong_count() > 0);
        let mut a = if sound.rate() == self.shared.rate {
            (**sound).clone()
        } else {
            dsp::resample(sound, self.shared.rate as i64)?
        };
        if a.channels() > 2 {
            a = dsp::to_channels(&a, 1)?;
        }
        let data = Arc::new(a.into_data());
        cache.insert(key, (Arc::downgrade(sound), data.clone()));
        Ok(data)
    }

    /// Play a sound
    pub fn play(&self, sound: &Arc<AudioBuffer>, options: &PlayOptions) -> Result<Arc<Playback>> {
        if self.closed.load(Ordering::SeqCst) {
            return invalid("The mixer is closed");
        }
        for (name, value) in [
            ("volume", options.volume),
            ("pan", options.pan),
            ("pitch", options.pitch),
            ("loopStart", options.loop_start),
            ("loopEnd", options.loop_end),
            ("start", options.start),
            ("fadeIn", options.fade_in),
        ] {
            if let Some(v) = value {
                if !v.is_finite() {
                    return invalid(format!(
                        "The play option [{name}] must be a finite number but was {}",
                        d(v)
                    ));
                }
            }
        }
        let rate = self.shared.rate as f64;
        let data = self.prepare(sound)?;
        let frames = data[0].len();
        let looping = options.looping.unwrap_or(false);
        let loop_start = 0f64.max(options.loop_start.unwrap_or(0.0) * rate);
        let loop_end = if options.loop_end.unwrap_or(0.0) > 0.0 {
            (frames as f64).min(options.loop_end.unwrap_or(0.0) * rate)
        } else {
            frames as f64
        };
        if looping && loop_end - loop_start < 64.0 {
            return invalid(
                "The loop must be at least 64 frames long: check loopStart and loopEnd",
            );
        }
        let start = options.start.unwrap_or(0.0);
        if start < 0.0 {
            return invalid(format!(
                "The play option [start] cannot be negative but was {}",
                d(start)
            ));
        }
        let pitch = options.pitch.unwrap_or(1.0);
        if pitch <= 0.0 || pitch > 16.0 {
            return invalid(format!(
                "The pitch must be above 0 and at most 16 but was {}",
                d(pitch)
            ));
        }
        let playback = Arc::new(Playback {
            data,
            frames,
            bus: options.bus.clone().unwrap_or_else(|| "main".into()),
            looping,
            loop_start,
            loop_end,
            rate: self.shared.rate,
            state: Mutex::new(PlaybackState {
                volume: 0f64.max(options.volume.unwrap_or(1.0)),
                pan: (-1f64).max(1f64.min(options.pan.unwrap_or(0.0))),
                pitch,
                paused: false,
                finished: false,
                position: (frames as f64).min(start * rate),
                current_gain: -1.0,
                fade_target: -1.0,
                fade_frames_left: 0,
                stop_when_faded: false,
                fade_level: 1.0,
            }),
        });
        let fade_in = options.fade_in.unwrap_or(0.0);
        if fade_in > 0.0 {
            let mut s = playback.lock();
            s.fade_level = 0.0;
            Playback::fade_locked(&mut s, 1.0, fade_in, self.shared.rate);
        }
        self.shared.lock().voices.push(playback.clone());
        Ok(playback)
    }

    /// Fade a playback out and start another sound in over the same time
    pub fn crossfade(
        &self,
        from: Option<&Arc<Playback>>,
        to: &Arc<AudioBuffer>,
        seconds: f64,
        options: &PlayOptions,
    ) -> Result<Arc<Playback>> {
        if let Some(from) = from {
            from.stop_fade(seconds);
        }
        let mut merged = options.clone();
        merged.fade_in = Some(seconds);
        self.play(to, &merged)
    }

    /// Set the master volume
    pub fn set_master(&self, volume: f64) {
        self.shared.lock().master = 0f64.max(volume);
    }

    /// Set the volume of a bus
    pub fn set_bus(&self, bus: &str, volume: f64) {
        self.shared
            .lock()
            .buses
            .insert(bus.to_string(), 0f64.max(volume));
    }

    /// The master volume
    pub fn master(&self) -> f64 {
        self.shared.lock().master
    }

    /// The volume of a bus
    pub fn bus_volume(&self, bus: &str) -> f64 {
        self.shared.lock().buses.get(bus).copied().unwrap_or(1.0)
    }

    /// Stop everything
    pub fn stop_all(&self) {
        for v in self.shared.lock().voices.iter() {
            v.stop();
        }
    }

    /// Stop every sound on a bus with a fade
    pub fn stop_bus(&self, bus: &str, fade: f64) {
        for v in self.shared.lock().voices.iter().filter(|v| v.bus == bus) {
            v.stop_fade(fade);
        }
    }

    /// How many sounds are playing or paused
    pub fn active_count(&self) -> usize {
        self.shared
            .lock()
            .voices
            .iter()
            .filter(|v| !v.is_finished())
            .count()
    }

    /// Mix the sounds playing now for a length of time, for a memory mixer
    pub fn render(&self, seconds: f64) -> Result<AudioBuffer> {
        if self.output != "memory" {
            return invalid(format!(
                "render() is for a mixer opened with output=\"memory\"; this one plays to {}",
                self.output
            ));
        }
        if !(0.0..=3600.0).contains(&seconds) {
            return invalid(format!(
                "Seconds must be between 0 and 3600 but was {}",
                d(seconds)
            ));
        }
        let total = jfmt::round(seconds * self.shared.rate as f64) as usize;
        let channels = self.shared.channels;
        let mut result = vec![Vec::with_capacity(total); channels];
        let mut block = vec![vec![0f32; BLOCK]; channels];
        let mut done = 0;
        while done < total {
            let n = BLOCK.min(total - done);
            self.shared.mix(&mut block, n);
            for (r, b) in result.iter_mut().zip(&block) {
                r.extend_from_slice(&b[..n]);
            }
            done += BLOCK;
        }
        AudioBuffer::new(result, self.shared.rate)
    }

    /// Wait until nothing plays any more, or the time runs out
    pub fn wait_until_silent(&self, timeout: f64) -> bool {
        let end = Instant::now() + Duration::from_secs_f64(timeout.clamp(0.0, 1e9));
        while self.active_count() > 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.active_count() == 0
    }

    /// Close the mixer: stop the device thread and drop every sound
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.shared.running.store(false, Ordering::SeqCst);
        if let Some(device) = self.device.lock().unwrap_or_else(|e| e.into_inner()).take() {
            device.stop();
        }
        self.shared.lock().voices.clear();
    }

    /// Whether `close` was called
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

/// An error for an option of the wrong type
pub fn option_error(name: &str) -> AudioError {
    AudioError::new(
        INVALID_ARGUMENT,
        format!("The play option [{name}] must be a finite number"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_mixer_renders_and_loops() {
        let m = Mixer::open(44100, 2, "memory").unwrap();
        let tone = Arc::new(
            crate::synth::oscillator("sine", 440.0, 0.1, 44100, 16, None, 0.5, 0.0).unwrap(),
        );
        let p = m
            .play(
                &tone,
                &PlayOptions {
                    looping: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        let out = m.render(0.5).unwrap();
        assert_eq!(out.frames(), 22050);
        assert!(out.peak() > 0.5);
        assert!(p.is_playing());
        p.stop_fade(0.1);
        m.render(0.2).unwrap();
        assert!(p.is_finished());
        assert_eq!(m.active_count(), 0);
    }
}
