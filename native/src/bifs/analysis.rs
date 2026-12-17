//! Analysis: audioDetectSilence, audioTrimSilence, audioBpm, audioFft, audioSpectrum, audioSpectrogram and audioWaveform

use crate::analysis;
use crate::error::Result;
use crate::host::{Args, V};

bifs! {
    table;
    "audioDetectSilence(audio!, thresholdDb=-50, minSeconds=0.3)" => audio_detect_silence,
    "audioTrimSilence(audio!, thresholdDb=-50, pad=0)" => audio_trim_silence,
    "audioBpm(audio!, minBpm=60, maxBpm=200)" => audio_bpm,
    "audioFft(audio!, size=2048, start=0)" => audio_fft,
    "audioSpectrum(audio!, bands=16, minHz=40, maxHz=16000, start=0, seconds=0)" => audio_spectrum,
    "audioSpectrogram(audio!, bands=16, frames=64, minHz=40, maxHz=16000)" => audio_spectrogram,
    "audioWaveform(audio!, points=800)" => audio_waveform,
}

/// A list of numbers as a BoxLang array
pub fn numbers(values: &[f64]) -> V {
    V::Arr(values.iter().map(|v| V::Num(*v)).collect())
}

fn audio_detect_silence(a: &Args) -> Result<V> {
    let ranges = analysis::detect_silence(&*a.buffer(0, "audio")?, a.num(1, "thresholdDb")?, a.num(2, "minSeconds")?)?;
    Ok(V::Arr(
        ranges
            .iter()
            .map(|r| {
                V::map([
                    ("start", V::Num(r.start)),
                    ("end", V::Num(r.end)),
                    ("duration", V::Num(r.end - r.start)),
                ])
            })
            .collect(),
    ))
}

fn audio_trim_silence(a: &Args) -> Result<V> {
    Ok(V::buffer(analysis::trim_silence(
        &*a.buffer(0, "audio")?,
        a.num(1, "thresholdDb")?,
        a.num(2, "pad")?,
    )?))
}

fn audio_bpm(a: &Args) -> Result<V> {
    let t = analysis::tempo(&*a.buffer(0, "audio")?, a.num(1, "minBpm")?, a.num(2, "maxBpm")?)?;
    Ok(V::map([
        ("bpm", V::Num(t.bpm)),
        ("confidence", V::Num(t.confidence)),
        ("beats", numbers(&t.beats)),
    ]))
}

fn audio_fft(a: &Args) -> Result<V> {
    let (freqs, mags) = analysis::fft(&*a.buffer(0, "audio")?, a.int(1, "size")?, a.num(2, "start")?)?;
    Ok(V::map([("frequencies", numbers(&freqs)), ("magnitudes", numbers(&mags))]))
}

fn audio_spectrum(a: &Args) -> Result<V> {
    Ok(numbers(&analysis::bands(
        &*a.buffer(0, "audio")?,
        a.int(1, "bands")?,
        a.num(2, "minHz")?,
        a.num(3, "maxHz")?,
        a.num(4, "start")?,
        a.num(5, "seconds")?,
    )?))
}

fn audio_spectrogram(a: &Args) -> Result<V> {
    let grid = analysis::spectrogram(
        &*a.buffer(0, "audio")?,
        a.int(1, "bands")?,
        a.int(2, "frames")?,
        a.num(3, "minHz")?,
        a.num(4, "maxHz")?,
    )?;
    Ok(V::Arr(grid.iter().map(|row| numbers(row)).collect()))
}

fn audio_waveform(a: &Args) -> Result<V> {
    Ok(numbers(&analysis::peaks(&*a.buffer(0, "audio")?, a.int(1, "points")?)?))
}
