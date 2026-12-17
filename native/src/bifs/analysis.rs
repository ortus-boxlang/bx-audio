//! Analysis: audioDetectSilence, audioTrimSilence, audioBpm, audioFft, audioSpectrum, audioSpectrogram and audioWaveform, and
//! the pictures audioWaveformImage and audioSpectrogramImage

use crate::analysis;
use crate::error::Result;
use crate::error::invalid;
use crate::host::{Args, V};
use crate::image::{self, WaveformOptions};

bifs! {
    table;
    "audioDetectSilence(audio!, thresholdDb=-50, minSeconds=0.3)" => audio_detect_silence,
    "audioTrimSilence(audio!, thresholdDb=-50, pad=0)" => audio_trim_silence,
    "audioBpm(audio!, minBpm=60, maxBpm=200)" => audio_bpm,
    "audioFft(audio!, size=2048, start=0)" => audio_fft,
    "audioSpectrum(audio!, bands=16, minHz=40, maxHz=16000, start=0, seconds=0)" => audio_spectrum,
    "audioSpectrogram(audio!, bands=16, frames=64, minHz=40, maxHz=16000)" => audio_spectrogram,
    "audioWaveform(audio!, points=800)" => audio_waveform,
    "audioWaveformImage(audio!, width=800, height=160, format=\"\", path=\"\", color=\"#3b82f6\", background=\"\", style=\"filled\", split=false)" => audio_waveform_image,
    "audioSpectrogramImage(audio!, width=800, height=256, format=\"\", path=\"\", minHz=40, maxHz=16000, rangeDb=80, scale=\"magma\")" => audio_spectrogram_image,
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

/// Return a picture, or write it to the path and return the path
fn picture(a: &Args, path: &str, data: Vec<u8>, result: V) -> Result<V> {
    if path.trim().is_empty() {
        return Ok(result);
    }
    let target = a.path(path)?;
    image::write(&target, &data)?;
    Ok(V::Str(target.to_string_lossy().into_owned()))
}

fn audio_waveform_image(a: &Args) -> Result<V> {
    let buffer = a.buffer(0, "audio")?;
    let path = a.string(4, "path")?;
    let kind = image::format(&a.string(3, "format")?, &path, "svg")?;
    let (w, h) = (a.int(1, "width")?, a.int(2, "height")?);
    image::check_size(w, h, 8192, 4096)?;
    let style = a.string(7, "style")?;
    let chosen = style.trim().to_lowercase();
    if chosen != "filled" && chosen != "bars" {
        return invalid(format!("The style must be filled or bars but was [{style}]"));
    }
    let background = a.string(6, "background")?;
    let options = WaveformOptions {
        width: w as usize,
        height: h as usize,
        color: image::parse_color(&a.string(5, "color")?, "color")?,
        background: if background.trim().is_empty() {
            0
        } else {
            image::parse_color(&background, "background")?
        },
        bars: chosen == "bars",
        split: a.boolean(8, "split")?,
    };
    if kind == "svg" {
        let svg = image::waveform_svg(&buffer, &options);
        picture(a, &path, svg.clone().into_bytes(), V::Str(svg))
    } else {
        let png = image::png(options.width, options.height, &image::waveform_pixels(&buffer, &options));
        picture(a, &path, png.clone(), V::Bin(png))
    }
}

fn audio_spectrogram_image(a: &Args) -> Result<V> {
    let buffer = a.buffer(0, "audio")?;
    let path = a.string(4, "path")?;
    let kind = image::format(&a.string(3, "format")?, &path, "png")?;
    let (w, h) = (a.int(1, "width")?, a.int(2, "height")?);
    image::check_size(w, h, 4000, 512)?;
    let range = a.num(7, "rangeDb")?;
    if !(10.0..=120.0).contains(&range) {
        return invalid(format!("rangeDb must be between 10 and 120 but was {}", crate::jfmt::d(range)));
    }
    let scale = a.string(8, "scale")?;
    let chosen = scale.trim().to_lowercase();
    if !["magma", "viridis", "gray"].contains(&chosen.as_str()) {
        return invalid(format!("The scale must be magma, viridis or gray but was [{scale}]"));
    }
    let (w, h) = (w as usize, h as usize);
    let pixels = image::spectrogram_pixels(&buffer, w, h, a.num(5, "minHz")?, a.num(6, "maxHz")?, range, &chosen)?;
    let png = image::png(w, h, &pixels);
    if kind == "svg" {
        let svg = image::spectrogram_svg(w, h, &png, buffer.duration());
        picture(a, &path, svg.clone().into_bytes(), V::Str(svg))
    } else {
        picture(a, &path, png.clone(), V::Bin(png))
    }
}
