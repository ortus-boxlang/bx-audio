//! Silence, spectra, tempo and waveform peaks: ports of `Silence`, `Spectrum`, `Tempo` and `Waveform`

use crate::buffer::AudioBuffer;
use crate::dsp::trim as trim_range;
use crate::error::{invalid, Result};
use crate::fft::{hann, Fft};
use crate::jfmt::{d, round, roundf};

/// A quiet stretch, in seconds
pub struct Range {
    /// Where it starts
    pub start: f64,
    /// Where it ends
    pub end: f64,
}

/// The stretches quieter than a threshold for at least `min_seconds`, in 10 ms windows
pub fn detect_silence(audio: &AudioBuffer, threshold_db: f64, min_seconds: f64) -> Result<Vec<Range>> {
    if threshold_db > 0.0 || threshold_db < -120.0 {
        return invalid(format!("The threshold must be between -120 and 0 dB but was {}", d(threshold_db)));
    }
    if min_seconds < 0.0 {
        return invalid("The minimum length cannot be negative");
    }
    let rate = audio.rate();
    let window = (rate / 100).max(1) as usize;
    let threshold = 10f64.powf(threshold_db / 20.0);
    let frames = audio.frames();
    let windows = frames.div_ceil(window);
    let mut ranges = Vec::new();
    let mut run_start: i64 = -1;
    for w in 0..=windows {
        let mut quiet = w < windows;
        if quiet {
            let end = frames.min((w + 1) * window);
            'channels: for ch in 0..audio.channels() {
                for &v in &audio.channel(ch)[w * window..end] {
                    if v.abs() as f64 > threshold {
                        quiet = false;
                        break 'channels;
                    }
                }
            }
        }
        if quiet && run_start < 0 {
            run_start = w as i64;
        } else if !quiet && run_start >= 0 {
            let from = run_start as f64 * window as f64 / rate as f64;
            let to = ((w * window) as f64).min(frames as f64) / rate as f64;
            if to - from >= min_seconds {
                ranges.push(Range { start: from, end: to });
            }
            run_start = -1;
        }
    }
    Ok(ranges)
}

/// Cut silence from both ends, keeping `pad` seconds
pub fn trim_silence(audio: &AudioBuffer, threshold_db: f64, pad: f64) -> Result<AudioBuffer> {
    let silent = detect_silence(audio, threshold_db, 0.0)?;
    let total = audio.duration();
    let (mut start, mut end) = (0.0, total);
    if let Some(first) = silent.first() {
        if first.start <= 0.0 {
            start = first.end;
        }
    }
    if let Some(last) = silent.last() {
        if (last.end - total).abs() < 1e-9 {
            end = last.start;
        }
    }
    if end <= start {
        return AudioBuffer::silence(audio.channels() as i64, 0, audio.rate());
    }
    trim_range(audio, (start - pad).max(0.0), total.min(end + pad))
}

/// Shorten every gap of silence inside the sound to at most `max_seconds`
pub fn close_gaps(audio: &AudioBuffer, threshold_db: f64, max_seconds: f64) -> Result<AudioBuffer> {
    if max_seconds < 0.0 {
        return invalid(format!("The longest gap cannot be negative but was {}", d(max_seconds)));
    }
    let rate = audio.rate() as f64;
    let frames = audio.frames() as i64;
    let mut cuts = Vec::new();
    for range in detect_silence(audio, threshold_db, max_seconds)? {
        let from = round(range.start * rate);
        let to = round(range.end * rate);
        if from <= 0 || to >= frames {
            continue;
        }
        let keep_from = from + round(max_seconds * rate);
        if keep_from < to {
            cuts.push((keep_from as usize, to as usize));
        }
    }
    if cuts.is_empty() {
        return Ok(audio.clone());
    }
    let mut out = Vec::with_capacity(audio.channels());
    for ch in 0..audio.channels() {
        let input = audio.channel(ch);
        let mut column = Vec::with_capacity(input.len());
        let mut cursor = 0;
        for &(a, b) in &cuts {
            column.extend_from_slice(&input[cursor..a]);
            cursor = b;
        }
        column.extend_from_slice(&input[cursor..]);
        out.push(column);
    }
    AudioBuffer::new(out, audio.rate())
}

/// The largest peak of each of `points` slices
pub const MAX_POINTS: i64 = 100_000;

/// Waveform peaks
pub fn peaks(audio: &AudioBuffer, points: i64) -> Result<Vec<f64>> {
    if !(1..=MAX_POINTS).contains(&points) {
        return invalid(format!("Points must be between 1 and {MAX_POINTS} but was {points}"));
    }
    let points = points as usize;
    let frames = audio.frames();
    let mut result = vec![0f64; points];
    if frames == 0 {
        return Ok(result);
    }
    for (i, slot) in result.iter_mut().enumerate() {
        let start = i * frames / points;
        let mut end = (i + 1) * frames / points;
        if end <= start {
            end = frames.min(start + 1);
        }
        let mut peak = 0f32;
        for ch in 0..audio.channels() {
            for &v in &audio.channel(ch)[start..end] {
                peak = peak.max(v.abs());
            }
        }
        *slot = peak as f64;
    }
    Ok(result)
}

/// The FFT size used for bands and spectrograms
pub const DEFAULT_SIZE: usize = 4096;
/// The lowest level reported
pub const FLOOR_DB: f64 = -120.0;

/// The average of the channels
pub fn mono(audio: &AudioBuffer) -> Vec<f32> {
    let mut mono = vec![0f32; audio.frames()];
    let n = audio.channels() as f32;
    for ch in 0..audio.channels() {
        for (m, &v) in mono.iter_mut().zip(audio.channel(ch)) {
            *m += v / n;
        }
    }
    mono
}

/// One FFT: the frequency and the amplitude of each bin
pub fn fft(audio: &AudioBuffer, size: i64, start: f64) -> Result<(Vec<f64>, Vec<f64>)> {
    if size > 1 << 22 {
        return invalid(format!("The FFT size can be at most 4194304 but was {size}"));
    }
    if size < 2 || !(size as u64).is_power_of_two() {
        return invalid(format!("The FFT size must be a power of two, at least 2, but was {size}"));
    }
    let size = size as usize;
    let f = Fft::new(size)?;
    let mono = mono(audio);
    let offset = round(start * audio.rate() as f64);
    let mags = f.magnitudes(&mono, offset, Some(&hann(size)));
    let freqs = (0..mags.len()).map(|i| i as f64 * audio.rate() as f64 / size as f64).collect();
    Ok((freqs, mags))
}

fn validate(bands: i64, min_hz: f64, max_hz: f64, audio: &AudioBuffer) -> Result<()> {
    if !(1..=512).contains(&bands) {
        return invalid(format!("Bands must be between 1 and 512 but was {bands}"));
    }
    if min_hz <= 0.0 || max_hz <= min_hz {
        return invalid(format!("Need 0 < minHz < maxHz but got {} and {}", d(min_hz), d(max_hz)));
    }
    if min_hz >= audio.rate() as f64 / 2.0 {
        return invalid(format!("minHz must be below half the sample rate, {}", d(audio.rate() as f64 / 2.0)));
    }
    Ok(())
}

struct Analysis<'a> {
    audio: &'a AudioBuffer,
    bands: usize,
    mono: Vec<f32>,
    fft: Fft,
    window: Vec<f64>,
    edges: Vec<usize>,
}

impl<'a> Analysis<'a> {
    fn new(audio: &'a AudioBuffer, bands: usize, min_hz: f64, max_hz: f64) -> Result<Analysis<'a>> {
        Ok(Analysis {
            audio,
            bands,
            mono: mono(audio),
            fft: Fft::new(DEFAULT_SIZE)?,
            window: hann(DEFAULT_SIZE),
            edges: edges(audio.rate(), bands, min_hz, max_hz.min(audio.rate() as f64 / 2.0)),
        })
    }

    fn levels(&self, start: f64, seconds: f64) -> Vec<f64> {
        let rate = self.audio.rate() as f64;
        let frames_total = self.audio.frames() as i64;
        let first = round(start * rate);
        let last = if seconds <= 0.0 { frames_total } else { frames_total.min(first + round(seconds * rate)) };
        let mut power = vec![0f64; self.bands];
        let mut frames = 0;
        let mut pos = first;
        while pos < last.max(first + 1) {
            let mags = self.fft.magnitudes(&self.mono, pos, Some(&self.window));
            for (b, p) in power.iter_mut().enumerate() {
                let mut sum = 0.0;
                for &m in &mags[self.edges[b]..self.edges[b + 1]] {
                    sum += m * m;
                }
                *p += sum;
            }
            frames += 1;
            pos += (DEFAULT_SIZE / 2) as i64;
        }
        power
            .iter()
            .map(|&p| {
                let p = if frames == 0 { 0.0 } else { p / frames as f64 };
                if p <= 1e-12 { FLOOR_DB } else { (10.0 * p.log10()).max(FLOOR_DB) }
            })
            .collect()
    }
}

fn edges(rate: i32, bands: usize, min_hz: f64, max_hz: f64) -> Vec<usize> {
    let mut edges = vec![0usize; bands + 1];
    let bin_hz = rate as f64 / DEFAULT_SIZE as f64;
    for b in 0..=bands {
        let hz = min_hz * (max_hz / min_hz).powf(b as f64 / bands as f64);
        let previous = if b == 0 { 0 } else { edges[b - 1] as i64 };
        edges[b] = (DEFAULT_SIZE as i64 / 2).min(previous.max(round(hz / bin_hz))) as usize;
    }
    for b in 1..=bands {
        if edges[b] <= edges[b - 1] {
            edges[b] = (DEFAULT_SIZE / 2 + 1).min(edges[b - 1] + 1);
        }
    }
    edges
}

/// Levels in dB of log spaced bands, averaged from `start` for `seconds` (0 to the end)
pub fn bands(audio: &AudioBuffer, bands: i64, min_hz: f64, max_hz: f64, start: f64, seconds: f64) -> Result<Vec<f64>> {
    validate(bands, min_hz, max_hz, audio)?;
    Ok(Analysis::new(audio, bands as usize, min_hz, max_hz)?.levels(start, seconds))
}

/// Band levels for `frames` slices of the sound
pub fn spectrogram(audio: &AudioBuffer, bands: i64, frames: i64, min_hz: f64, max_hz: f64) -> Result<Vec<Vec<f64>>> {
    validate(bands, min_hz, max_hz, audio)?;
    if !(1..=10000).contains(&frames) {
        return invalid(format!("Frames must be between 1 and 10000 but was {frames}"));
    }
    let analysis = Analysis::new(audio, bands as usize, min_hz, max_hz)?;
    let slice = audio.duration() / frames as f64;
    Ok((0..frames).map(|f| analysis.levels(f as f64 * slice, slice.max(1.0 / audio.rate() as f64))).collect())
}

const TEMPO_FFT: usize = 1024;

/// A tempo estimate
pub struct Tempo {
    /// Beats per minute, 0 when none was found
    pub bpm: f64,
    /// 0 to 1
    pub confidence: f64,
    /// Beat times in seconds
    pub beats: Vec<f64>,
}

/// Estimate the tempo and the beats
pub fn tempo(audio: &AudioBuffer, min_bpm: f64, max_bpm: f64) -> Result<Tempo> {
    if !(min_bpm >= 20.0 && max_bpm <= 400.0 && min_bpm < max_bpm) {
        return invalid(format!(
            "The tempo range must have a minimum of at least 20, a maximum of at most 400 and the minimum below the maximum, but was {} to {} BPM",
            d(min_bpm),
            d(max_bpm)
        ));
    }
    let none = Tempo { bpm: 0.0, confidence: 0.0, beats: Vec::new() };
    let rate = audio.rate();
    let hop = (rate / 100).max(64) as usize;
    let onset = onset_strength(&mono(audio), hop)?;
    let fps = rate as f64 / hop as f64;
    let min_lag = (fps * 60.0 / max_bpm).floor().max(2.0) as usize;
    let max_lag = (fps * 60.0 / min_bpm).ceil() as usize;
    if onset.len() < max_lag * 2 {
        return Ok(none);
    }
    let energy: f64 = onset.iter().map(|v| v * v).sum();
    if energy < 1e-9 {
        return Ok(none);
    }
    let mut auto = vec![0f64; max_lag + 2];
    for lag in (min_lag - 1)..=(max_lag + 1) {
        let mut sum = 0.0;
        for i in lag..onset.len() {
            sum += onset[i] * onset[i - lag];
        }
        auto[lag] = sum / (onset.len() - lag) as f64;
    }
    let mut best_lag = min_lag;
    let mut best_score = f64::NEG_INFINITY;
    let mut mean = 0.0;
    for lag in min_lag..=max_lag {
        let bpm = fps * 60.0 / lag as f64;
        let prior = (-0.5 * ((bpm / 120.0).ln() / 2f64.ln() / 1.4).powi(2)).exp();
        let score = auto[lag] * prior;
        mean += auto[lag];
        if score > best_score {
            best_score = score;
            best_lag = lag;
        }
    }
    mean /= (max_lag - min_lag + 1) as f64;
    let half = roundf(best_lag as f32 / 2.0) as usize;
    if half >= min_lag && auto[half] >= 0.85 * auto[best_lag] {
        best_lag = half;
    }
    let mut lag = best_lag as f64;
    if best_lag > min_lag && best_lag < max_lag {
        let (a, b, c) = (auto[best_lag - 1], auto[best_lag], auto[best_lag + 1]);
        let denom = a - 2.0 * b + c;
        if denom.abs() > 1e-12 {
            lag += 0.5 * (a - c) / denom;
        }
    }
    let bpm = fps * 60.0 / lag;
    let confidence = if mean <= 0.0 { 0.0 } else { ((auto[best_lag] / mean - 1.0) / 4.0).min(1.0).max(0.0) };
    Ok(Tempo { bpm, confidence, beats: beats(&onset, lag, fps, TEMPO_FFT as f64 / 2.0 / rate as f64) })
}

fn onset_strength(mono: &[f32], hop: usize) -> Result<Vec<f64>> {
    let f = Fft::new(TEMPO_FFT)?;
    let window = hann(TEMPO_FFT);
    let frames = if mono.len() >= TEMPO_FFT { (mono.len() - TEMPO_FFT) / hop + 1 } else { 0 };
    let mut onset = vec![0f64; frames];
    let mut prev: Option<Vec<f64>> = None;
    for (fr, slot) in onset.iter_mut().enumerate() {
        let mut mags = f.magnitudes(mono, (fr * hop) as i64, Some(&window));
        for m in mags.iter_mut() {
            *m = (1000.0 * *m).ln_1p();
        }
        if let Some(p) = &prev {
            let mut flux = 0.0;
            for i in 1..mags.len() / 2 {
                flux += (mags[i] - p[i]).max(0.0);
            }
            *slot = flux;
        }
        prev = Some(mags);
    }
    let half = 50usize;
    Ok((0..frames)
        .map(|fr| {
            let from = fr.saturating_sub(half);
            let to = (frames - 1).min(fr + half);
            let sum: f64 = onset[from..=to].iter().sum();
            (onset[fr] - sum / (to - from + 1) as f64).max(0.0)
        })
        .collect())
}

fn beats(onset: &[f64], period: f64, fps: f64, offset: f64) -> Vec<f64> {
    let n = onset.len();
    let mut score = vec![0f64; n];
    let mut back = vec![-1i64; n];
    let tight = 100.0;
    for i in 0..n {
        let mut best = 0.0;
        let mut from = -1i64;
        let low = (i as f64 - 2.0 * period).floor().max(0.0) as i64;
        let high = (i as f64 - period / 2.0).floor() as i64;
        let mut j = low;
        while j <= high {
            let penalty = tight * (((i as i64 - j) as f64 / period).ln()).powi(2);
            let candidate = score[j as usize] - penalty;
            if candidate > best {
                best = candidate;
                from = j;
            }
            j += 1;
        }
        score[i] = onset[i] + best;
        back[i] = from;
    }
    let mut end = n as i64 - 1;
    let mut top = f64::NEG_INFINITY;
    for i in ((n as f64 - period) as i64).max(0)..n as i64 {
        if score[i as usize] > top {
            top = score[i as usize];
            end = i;
        }
    }
    let mut times = Vec::new();
    let mut i = end;
    while i >= 0 {
        times.push(i as f64 / fps + offset);
        if back[i as usize] < 0 {
            break;
        }
        i = back[i as usize];
    }
    times.reverse();
    times
}
