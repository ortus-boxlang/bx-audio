//! The functions MatchBox registers, with the same names, arguments and defaults as the JVM BIFs, and the member functions of the native
//! objects. Each handler reads its arguments, calls the audio code and returns plain data.

use crate::buffer::AudioBuffer;
use crate::dsp;
use crate::error::{AudioError, INVALID_ARGUMENT, Result, invalid};
use crate::host::{Args, Object, V, require_buffer};
use crate::mixer::{Mixer, PlayOptions, Playback};
use crate::stretch;
use crate::synth;
use std::sync::Arc;

/// Builds the registration table: each entry is a signature and an invocation callback that runs its handler
macro_rules! bifs {
    ($table:ident; $( $sig:literal => $handler:path ),* $(,)?) => {
        /// Functions of the plugin: their signatures and their callbacks
        pub fn $table() -> Vec<(&'static str, matchbox_plugin_sdk::Invoke)> {
            vec![ $( ($sig, {
                unsafe extern "C" fn invoke(
                    ctx: matchbox_plugin_sdk::Context,
                    api: *const matchbox_plugin_sdk::ValuesV1,
                    _data: *mut std::ffi::c_void,
                    args: *const matchbox_plugin_sdk::Value,
                    len: usize,
                    out: *mut matchbox_plugin_sdk::Value,
                ) -> i32 {
                    unsafe { crate::host::dispatch(ctx, api, args, len, out, $handler) }
                }
                invoke as matchbox_plugin_sdk::Invoke
            }) ),* ]
        }
    };
}

mod analysis;
mod files;
mod fx;
mod meta;
mod music;
mod speech;
pub use music::{CURVE_METHODS, SAMPLER_METHODS, TIMELINE_METHODS};

/// Every function of the plugin: its signature and its callback
pub fn table() -> Vec<(&'static str, matchbox_plugin_sdk::Invoke)> {
    let mut all = core();
    all.extend(analysis::table());
    all.extend(files::table());
    all.extend(fx::table());
    all.extend(meta::table());
    all.extend(music::table());
    all.extend(speech::table());
    all
}

/// Member functions of an audio buffer
pub const BUFFER_METHODS: &str = r#"{"getChannels":"bxaudio.buffer.getChannels","getFrames":"bxaudio.buffer.getFrames","getSampleRate":"bxaudio.buffer.getSampleRate","getDurationSeconds":"bxaudio.buffer.getDurationSeconds","getPeak":"bxaudio.buffer.getPeak","getRms":"bxaudio.buffer.getRms","copy":"bxaudio.buffer.copy","channel":"bxaudio.buffer.channel","toString":"bxaudio.buffer.toString"}"#;

/// Member functions of a mixer
pub const MIXER_METHODS: &str = r#"{"play":"bxaudio.mixer.play","crossfade":"bxaudio.mixer.crossfade","setVolume":"bxaudio.mixer.setVolume","getVolume":"bxaudio.mixer.getVolume","stopAll":"bxaudio.mixer.stopAll","getActiveCount":"bxaudio.mixer.getActiveCount","render":"bxaudio.mixer.render","waitUntilSilent":"bxaudio.mixer.waitUntilSilent","close":"bxaudio.mixer.close","getSampleRate":"bxaudio.mixer.getSampleRate","getChannels":"bxaudio.mixer.getChannels","getOutput":"bxaudio.mixer.getOutput"}"#;

/// Member functions of a playback
pub const PLAYBACK_METHODS: &str = r#"{"isPlaying":"bxaudio.playback.isPlaying","isFinished":"bxaudio.playback.isFinished","isPaused":"bxaudio.playback.isPaused","getBus":"bxaudio.playback.getBus","getVolume":"bxaudio.playback.getVolume","getPan":"bxaudio.playback.getPan","getPitch":"bxaudio.playback.getPitch","getPosition":"bxaudio.playback.getPosition","setVolume":"bxaudio.playback.setVolume","setPan":"bxaudio.playback.setPan","setPitch":"bxaudio.playback.setPitch","pause":"bxaudio.playback.pause","resume":"bxaudio.playback.resume","stop":"bxaudio.playback.stop","fadeTo":"bxaudio.playback.fadeTo"}"#;

bifs! {
    core;
    // Synthesis
    "audioFreq(note!)" => audio_freq,
    "audioOsc(shape!, freq!, seconds!, sampleRate=44100, harmonics=16, partials, width=0.5, phase=0)" => audio_osc,
    "audioSweep(startHz!, endHz!, seconds!, speed=28, sampleRate=44100)" => audio_sweep,
    "audioNoise(seconds!, sampleRate=44100, seed=1, color=\"white\")" => audio_noise,
    "audioEnvelope(audio!, attack=0.005, decay=0)" => audio_envelope,
    "audioDrum(type!, sampleRate=44100, seed=1, pitch=1, decay=1, level=1, seconds=1)" => audio_drum,
    "audioSilence(seconds!, channels=2, sampleRate=44100)" => audio_silence,
    // Editing
    "audioFilter(audio!, type!, cutoff!, q=0.7071)" => audio_filter,
    "audioGain(audio!, gainDb!)" => audio_gain,
    "audioFade(audio!, fadeIn=0, fadeOut=0, curve=\"linear\")" => audio_fade,
    "audioConcat(audios!)" => audio_concat,
    "audioMix(audios!)" => audio_mix,
    "audioPan(audio!, pan!)" => audio_pan,
    "audioNormalize(audio!, targetDb=-1)" => audio_normalize,
    "audioTrim(audio!, start=0, end)" => audio_trim,
    "audioReverse(audio!)" => audio_reverse,
    "audioSaturate(audio!, drive=2.2, level=0.9)" => audio_saturate,
    "audioChannels(audio!, channels!)" => audio_channels,
    "audioResample(audio!, sampleRate!)" => audio_resample,
    "audioLoopify(audio!, crossfade=0.25)" => audio_loopify,
    "audioVariations(audio!, count=5, pitchRange=1, gainRangeDb=2, seed=1)" => audio_variations,
    "audioStretch(audio!, rate!)" => audio_stretch,
    "audioFitTo(audio!, seconds!)" => audio_fit_to,
    "audioPitch(audio!, semitones!)" => audio_pitch,
    // Real time
    "audioMixer(sampleRate=44100, channels=2, output=\"speakers\", buses)" => audio_mixer,
    "audioPlay(audio!, wait=true, volume=1, output=\"speakers\")" => audio_play,
    // Buffer members
    "bxaudio.buffer.getChannels(audio!)" => buffer_channels,
    "bxaudio.buffer.getFrames(audio!)" => buffer_frames,
    "bxaudio.buffer.getSampleRate(audio!)" => buffer_rate,
    "bxaudio.buffer.getDurationSeconds(audio!)" => buffer_duration,
    "bxaudio.buffer.getPeak(audio!)" => buffer_peak,
    "bxaudio.buffer.getRms(audio!)" => buffer_rms,
    "bxaudio.buffer.copy(audio!)" => buffer_copy,
    "bxaudio.buffer.channel(audio!, channel!)" => buffer_channel,
    "bxaudio.buffer.toString(audio!)" => buffer_to_string,
    // Mixer members
    "bxaudio.mixer.play(mixer!, sound!, options)" => mixer_play,
    "bxaudio.mixer.crossfade(mixer!, from, to!, seconds!, options!)" => mixer_crossfade,
    "bxaudio.mixer.setVolume(mixer!, busOrVolume!, volume)" => mixer_set_volume,
    "bxaudio.mixer.getVolume(mixer!, bus)" => mixer_get_volume,
    "bxaudio.mixer.stopAll(mixer!, bus, fadeSeconds)" => mixer_stop_all,
    "bxaudio.mixer.getActiveCount(mixer!)" => mixer_active_count,
    "bxaudio.mixer.render(mixer!, seconds!)" => mixer_render,
    "bxaudio.mixer.waitUntilSilent(mixer!, timeoutSeconds!)" => mixer_wait,
    "bxaudio.mixer.close(mixer!)" => mixer_close,
    "bxaudio.mixer.getSampleRate(mixer!)" => mixer_rate,
    "bxaudio.mixer.getChannels(mixer!)" => mixer_channels,
    "bxaudio.mixer.getOutput(mixer!)" => mixer_output,
    // Playback members
    "bxaudio.playback.isPlaying(playback!)" => playback_is_playing,
    "bxaudio.playback.isFinished(playback!)" => playback_is_finished,
    "bxaudio.playback.isPaused(playback!)" => playback_is_paused,
    "bxaudio.playback.getBus(playback!)" => playback_bus,
    "bxaudio.playback.getVolume(playback!)" => playback_volume,
    "bxaudio.playback.getPan(playback!)" => playback_pan,
    "bxaudio.playback.getPitch(playback!)" => playback_pitch,
    "bxaudio.playback.getPosition(playback!)" => playback_position,
    "bxaudio.playback.setVolume(playback!, volume!)" => playback_set_volume,
    "bxaudio.playback.setPan(playback!, pan!)" => playback_set_pan,
    "bxaudio.playback.setPitch(playback!, pitch!)" => playback_set_pitch,
    "bxaudio.playback.pause(playback!)" => playback_pause,
    "bxaudio.playback.resume(playback!)" => playback_resume,
    "bxaudio.playback.stop(playback!, fadeSeconds)" => playback_stop,
    "bxaudio.playback.fadeTo(playback!, level!, seconds!)" => playback_fade_to,
}

fn buf(b: AudioBuffer) -> Result<V> {
    Ok(V::buffer(b))
}

fn rate(a: &Args, i: usize) -> Result<i32> {
    let r = a.int(i, "sampleRate")?;
    Ok(r.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}

/// A list of buffers from an array argument
pub fn buffers(items: &[V], name: &str) -> Result<Vec<Arc<AudioBuffer>>> {
    items.iter().map(|v| require_buffer(v, name)).collect()
}

/// A note, given as a name or a number, as a MIDI number
pub fn note_midi(v: &V) -> Result<f64> {
    match v {
        V::Num(n) => synth::note_midi_from_number(*n),
        V::Int(i) => synth::note_midi_from_number(*i as f64),
        V::Str(s) => synth::note_midi_from_text(s),
        _ => invalid("The note must be a note name like C4 or a MIDI number"),
    }
}

fn audio_freq(a: &Args) -> Result<V> {
    Ok(V::Num(synth::midi_to_hz(note_midi(&a.value(0)?)?)?))
}

fn audio_osc(a: &Args) -> Result<V> {
    let partials = match a.opt_array(5, "partials")? {
        None => None,
        Some(raw) => {
            let mut out = Vec::with_capacity(raw.len());
            for item in raw {
                match item {
                    V::Arr(pair) if pair.len() == 2 => {
                        let f = pair[0].as_num();
                        let g = pair[1].as_num();
                        match (f, g) {
                            (Some(f), Some(g)) => out.push([f, g]),
                            _ => {
                                return invalid(
                                    "Each partial must be a pair of [ frequency multiple, amplitude ]",
                                );
                            }
                        }
                    }
                    _ => {
                        return invalid(
                            "Each partial must be a pair of [ frequency multiple, amplitude ]",
                        );
                    }
                }
            }
            Some(out)
        }
    };
    buf(synth::oscillator(
        &a.string(0, "shape")?,
        a.num(1, "freq")?,
        a.num(2, "seconds")?,
        rate(a, 3)?,
        a.int(4, "harmonics")?,
        partials.as_deref(),
        a.num(6, "width")?,
        a.num(7, "phase")?,
    )?)
}

fn audio_sweep(a: &Args) -> Result<V> {
    buf(synth::sweep(
        a.num(0, "startHz")?,
        a.num(1, "endHz")?,
        a.num(2, "seconds")?,
        a.num(3, "speed")?,
        rate(a, 4)?,
    )?)
}

fn audio_noise(a: &Args) -> Result<V> {
    buf(synth::noise(
        a.num(0, "seconds")?,
        rate(a, 1)?,
        a.int(2, "seed")?,
        &a.string(3, "color")?,
    )?)
}

fn audio_envelope(a: &Args) -> Result<V> {
    buf(synth::envelope(
        &*a.buffer(0, "audio")?,
        a.num(1, "attack")?,
        a.num(2, "decay")?,
    )?)
}

fn audio_drum(a: &Args) -> Result<V> {
    buf(synth::drum(
        &a.string(0, "type")?,
        rate(a, 1)?,
        a.int(2, "seed")?,
        a.num(3, "pitch")?,
        a.num(4, "decay")?,
        a.num(5, "level")?,
        a.num(6, "seconds")?,
    )?)
}

fn audio_silence(a: &Args) -> Result<V> {
    buf(AudioBuffer::silence_seconds(
        a.num(0, "seconds")?,
        a.int(1, "channels")?,
        rate(a, 2)?,
    )?)
}

fn audio_filter(a: &Args) -> Result<V> {
    buf(dsp::filter(
        &*a.buffer(0, "audio")?,
        &a.string(1, "type")?,
        a.num(2, "cutoff")?,
        a.num(3, "q")?,
    )?)
}

fn audio_gain(a: &Args) -> Result<V> {
    buf(dsp::gain(&*a.buffer(0, "audio")?, a.num(1, "gainDb")?)?)
}

fn audio_fade(a: &Args) -> Result<V> {
    let curve = a.string(3, "curve")?.to_lowercase();
    if curve != "linear" && curve != "smooth" {
        return invalid(format!(
            "The curve must be linear or smooth but was [{curve}]"
        ));
    }
    buf(dsp::fade(
        &*a.buffer(0, "audio")?,
        a.num(1, "fadeIn")?,
        a.num(2, "fadeOut")?,
        curve == "smooth",
    )?)
}

fn audio_concat(a: &Args) -> Result<V> {
    let parts = buffers(&a.array(0, "audios")?, "audios")?;
    let refs: Vec<&AudioBuffer> = parts.iter().map(|b| b.as_ref()).collect();
    buf(dsp::concat(&refs)?)
}

fn audio_mix(a: &Args) -> Result<V> {
    let parts = buffers(&a.array(0, "audios")?, "audios")?;
    let refs: Vec<&AudioBuffer> = parts.iter().map(|b| b.as_ref()).collect();
    buf(dsp::mix(&refs)?)
}

fn audio_pan(a: &Args) -> Result<V> {
    buf(dsp::pan(&*a.buffer(0, "audio")?, a.num(1, "pan")?)?)
}

fn audio_normalize(a: &Args) -> Result<V> {
    buf(dsp::normalize(
        &*a.buffer(0, "audio")?,
        a.num(1, "targetDb")?,
    )?)
}

fn audio_trim(a: &Args) -> Result<V> {
    let audio = a.buffer(0, "audio")?;
    let end = a.opt_num(2, "end")?.unwrap_or_else(|| audio.duration());
    buf(dsp::trim(&audio, a.num(1, "start")?, end)?)
}

fn audio_reverse(a: &Args) -> Result<V> {
    buf(dsp::reverse(&*a.buffer(0, "audio")?)?)
}

fn audio_saturate(a: &Args) -> Result<V> {
    buf(dsp::saturate(
        &*a.buffer(0, "audio")?,
        a.num(1, "drive")?,
        a.num(2, "level")?,
    )?)
}

fn audio_channels(a: &Args) -> Result<V> {
    buf(dsp::to_channels(
        &*a.buffer(0, "audio")?,
        a.int(1, "channels")?,
    )?)
}

fn audio_resample(a: &Args) -> Result<V> {
    buf(dsp::resample(
        &*a.buffer(0, "audio")?,
        a.int(1, "sampleRate")?,
    )?)
}

fn audio_loopify(a: &Args) -> Result<V> {
    buf(stretch::loopify(
        &*a.buffer(0, "audio")?,
        a.num(1, "crossfade")?,
    )?)
}

fn audio_variations(a: &Args) -> Result<V> {
    let count = a.int(1, "count")?;
    if !(1..=256).contains(&count) {
        return invalid(format!("count must be between 1 and 256 but was {count}"));
    }
    let source = a.buffer(0, "audio")?;
    let pitch_range = a.num(2, "pitchRange")?;
    let gain_range = a.num(3, "gainRangeDb")?;
    let mut random = crate::jrandom::JavaRandom::new(a.int(4, "seed")?);
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let semitones = (random.next_double() * 2.0 - 1.0) * pitch_range;
        let db = (random.next_double() * 2.0 - 1.0) * gain_range;
        out.push(V::buffer(dsp::gain(
            &stretch::varispeed(&source, 2f64.powf(semitones / 12.0))?,
            db,
        )?));
    }
    Ok(V::Arr(out))
}

fn audio_stretch(a: &Args) -> Result<V> {
    buf(stretch::stretch(
        &*a.buffer(0, "audio")?,
        a.num(1, "rate")?,
    )?)
}

fn audio_fit_to(a: &Args) -> Result<V> {
    buf(stretch::fit_to(
        &*a.buffer(0, "audio")?,
        a.num(1, "seconds")?,
    )?)
}

fn audio_pitch(a: &Args) -> Result<V> {
    buf(stretch::pitch(
        &*a.buffer(0, "audio")?,
        a.num(1, "semitones")?,
    )?)
}

// Real time ------------------------------------------------------------------------------------------------------------------------

fn audio_mixer(a: &Args) -> Result<V> {
    let mixer = Mixer::open(
        a.int(0, "sampleRate")?,
        a.int(1, "channels")?,
        &a.string(2, "output")?,
    )?;
    if let Some(buses) = a.opt_map(3, "buses")? {
        for (name, value) in buses {
            if let V::Num(_) | V::Int(_) = value {
                mixer.set_bus(&name, value.as_num().unwrap_or(1.0));
            }
        }
    }
    Ok(V::Obj(Object::Mixer(mixer)))
}

fn audio_play(a: &Args) -> Result<V> {
    let where_ = a.string(3, "output")?.to_lowercase();
    if where_ == "memory" {
        return invalid(
            "audioPlay needs a mixer that runs: use speakers or null, or audioMixer( output=\"memory\" ) and render() for the audio",
        );
    }
    let sound = a.buffer(0, "audio")?;
    let rate = if (8000..=192000).contains(&sound.rate()) {
        sound.rate()
    } else {
        44100
    };
    let mixer = Mixer::open(
        rate as i64,
        if sound.channels() == 1 { 1 } else { 2 },
        &where_,
    )?;
    let playback = mixer.play(
        &sound,
        &PlayOptions {
            volume: Some(a.num(2, "volume")?),
            ..Default::default()
        },
    )?;
    let timeout = sound.duration() + 5.0;
    if a.boolean(1, "wait")? {
        mixer.wait_until_silent(timeout);
        mixer.close();
    } else {
        let m = mixer.clone();
        let _ = std::thread::Builder::new()
            .name("bxaudio-play-closer".into())
            .spawn(move || {
                m.wait_until_silent(timeout);
                m.close();
            });
    }
    Ok(V::Obj(Object::Playback(playback)))
}

// Members --------------------------------------------------------------------------------------------------------------------------

fn buffer_channels(a: &Args) -> Result<V> {
    Ok(V::Int(a.buffer(0, "audio")?.channels() as i64))
}
fn buffer_frames(a: &Args) -> Result<V> {
    Ok(V::Int(a.buffer(0, "audio")?.frames() as i64))
}
fn buffer_rate(a: &Args) -> Result<V> {
    Ok(V::Int(a.buffer(0, "audio")?.rate() as i64))
}
fn buffer_duration(a: &Args) -> Result<V> {
    Ok(V::Num(a.buffer(0, "audio")?.duration()))
}
fn buffer_peak(a: &Args) -> Result<V> {
    Ok(V::Num(a.buffer(0, "audio")?.peak() as f64))
}
fn buffer_rms(a: &Args) -> Result<V> {
    Ok(V::Num(a.buffer(0, "audio")?.rms()))
}
fn buffer_copy(a: &Args) -> Result<V> {
    Ok(V::buffer((*a.buffer(0, "audio")?).clone()))
}
fn buffer_channel(a: &Args) -> Result<V> {
    let audio = a.buffer(0, "audio")?;
    let ch = a.int(1, "channel")?;
    if ch < 0 || ch as usize >= audio.channels() {
        return invalid(format!(
            "Channel {ch} is out of range, this buffer has {} channels",
            audio.channels()
        ));
    }
    Ok(V::Arr(
        audio
            .channel(ch as usize)
            .iter()
            .map(|&x| V::Num(x as f64))
            .collect(),
    ))
}
fn buffer_to_string(a: &Args) -> Result<V> {
    Ok(V::Str(a.buffer(0, "audio")?.describe()))
}

fn mixer_of(a: &Args) -> Result<Arc<Mixer>> {
    match a.value(0)? {
        V::Obj(Object::Mixer(m)) => Ok(m),
        other => invalid(format!(
            "Expected a mixer from audioMixer() but was {}",
            other.describe()
        )),
    }
}

fn playback_of(v: &V) -> Result<Arc<Playback>> {
    match v {
        V::Obj(Object::Playback(p)) => Ok(p.clone()),
        other => invalid(format!(
            "Expected a playback from mixer.play() but was {}",
            other.describe()
        )),
    }
}

/// Read the options struct of `play`, the way the JVM does: numbers only from numbers, booleans only from booleans
pub fn play_options(v: &V) -> Result<PlayOptions> {
    let pairs = match v {
        V::Null => return Ok(PlayOptions::default()),
        V::Map(pairs) => pairs,
        other => {
            return invalid(format!(
                "The play options must be a struct but was {}",
                other.describe()
            ));
        }
    };
    let num = |key: &str| -> Option<f64> {
        pairs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .and_then(|(_, v)| match v {
                V::Num(n) => Some(*n),
                V::Int(i) => Some(*i as f64),
                _ => None,
            })
    };
    let bool_ = |key: &str| -> Option<bool> {
        pairs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .and_then(|(_, v)| match v {
                V::Bool(b) => Some(*b),
                _ => None,
            })
    };
    let bus = pairs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("bus"))
        .and_then(|(_, v)| {
            if v.is_null() {
                None
            } else {
                Some(v.as_text().unwrap_or_else(|| v.describe()))
            }
        });
    Ok(PlayOptions {
        bus,
        volume: num("volume"),
        pan: num("pan"),
        pitch: num("pitch"),
        looping: bool_("loop"),
        loop_start: num("loopStart"),
        loop_end: num("loopEnd"),
        start: num("start"),
        fade_in: num("fadeIn"),
    })
}

fn mixer_play(a: &Args) -> Result<V> {
    let mixer = mixer_of(a)?;
    let sound = a.buffer(1, "sound")?;
    let options = play_options(&a.value(2)?)?;
    Ok(V::Obj(Object::Playback(mixer.play(&sound, &options)?)))
}

fn mixer_crossfade(a: &Args) -> Result<V> {
    let mixer = mixer_of(a)?;
    let from = a.value(1)?;
    let from = if from.is_null() {
        None
    } else {
        Some(playback_of(&from)?)
    };
    let to = a.buffer(2, "to")?;
    let options = play_options(&a.value(4)?)?;
    Ok(V::Obj(Object::Playback(mixer.crossfade(
        from.as_ref(),
        &to,
        a.num(3, "seconds")?,
        &options,
    )?)))
}

fn mixer_set_volume(a: &Args) -> Result<V> {
    let mixer = mixer_of(a)?;
    let first = a.value(1)?;
    if a.is_null(2) {
        let v = first.as_num().ok_or_else(|| {
            AudioError::new(
                INVALID_ARGUMENT,
                "setVolume needs a volume, or a bus name and a volume",
            )
        })?;
        mixer.set_master(v);
    } else {
        let bus = first.as_text().unwrap_or_default();
        mixer.set_bus(&bus, a.num(2, "volume")?);
    }
    Ok(V::Obj(Object::Mixer(mixer)))
}

fn mixer_get_volume(a: &Args) -> Result<V> {
    let mixer = mixer_of(a)?;
    Ok(V::Num(if a.is_null(1) {
        mixer.master()
    } else {
        mixer.bus_volume(&a.string(1, "bus")?)
    }))
}

fn mixer_stop_all(a: &Args) -> Result<V> {
    let mixer = mixer_of(a)?;
    if a.is_null(1) && a.is_null(2) {
        mixer.stop_all();
    } else if a.is_null(2) {
        // as on the JVM, where the methods are stopAll() and stopAll( bus, fadeSeconds )
        return Err(AudioError::new(
            "BoxRuntimeException",
            "stopAll takes no arguments, or a bus and the seconds to fade it out over, such as stopAll( \"music\", 0.5 )",
        ));
    } else {
        mixer.stop_bus(&a.string(1, "bus")?, a.num(2, "fadeSeconds")?);
    }
    Ok(V::Null)
}

fn mixer_active_count(a: &Args) -> Result<V> {
    Ok(V::Int(mixer_of(a)?.active_count() as i64))
}

fn mixer_render(a: &Args) -> Result<V> {
    buf(mixer_of(a)?.render(a.num(1, "seconds")?)?)
}

fn mixer_wait(a: &Args) -> Result<V> {
    Ok(V::Bool(
        mixer_of(a)?.wait_until_silent(a.num(1, "timeoutSeconds")?),
    ))
}

fn mixer_close(a: &Args) -> Result<V> {
    mixer_of(a)?.close();
    Ok(V::Null)
}

fn mixer_rate(a: &Args) -> Result<V> {
    Ok(V::Int(mixer_of(a)?.rate() as i64))
}

fn mixer_channels(a: &Args) -> Result<V> {
    Ok(V::Int(mixer_of(a)?.channels() as i64))
}

fn mixer_output(a: &Args) -> Result<V> {
    Ok(V::s(mixer_of(a)?.output()))
}

fn pb(a: &Args) -> Result<Arc<Playback>> {
    playback_of(&a.value(0)?)
}

fn playback_is_playing(a: &Args) -> Result<V> {
    Ok(V::Bool(pb(a)?.is_playing()))
}
fn playback_is_finished(a: &Args) -> Result<V> {
    Ok(V::Bool(pb(a)?.is_finished()))
}
fn playback_is_paused(a: &Args) -> Result<V> {
    Ok(V::Bool(pb(a)?.is_paused()))
}
fn playback_bus(a: &Args) -> Result<V> {
    Ok(V::s(pb(a)?.bus()))
}
fn playback_volume(a: &Args) -> Result<V> {
    Ok(V::Num(pb(a)?.volume()))
}
fn playback_pan(a: &Args) -> Result<V> {
    Ok(V::Num(pb(a)?.pan()))
}
fn playback_pitch(a: &Args) -> Result<V> {
    Ok(V::Num(pb(a)?.pitch()))
}
fn playback_position(a: &Args) -> Result<V> {
    Ok(V::Num(pb(a)?.position()))
}
fn playback_set_volume(a: &Args) -> Result<V> {
    let p = pb(a)?;
    p.set_volume(a.num(1, "volume")?);
    Ok(V::Obj(Object::Playback(p)))
}
fn playback_set_pan(a: &Args) -> Result<V> {
    let p = pb(a)?;
    p.set_pan(a.num(1, "pan")?);
    Ok(V::Obj(Object::Playback(p)))
}
fn playback_set_pitch(a: &Args) -> Result<V> {
    let p = pb(a)?;
    p.set_pitch(a.num(1, "pitch")?)?;
    Ok(V::Obj(Object::Playback(p)))
}
fn playback_pause(a: &Args) -> Result<V> {
    let p = pb(a)?;
    p.pause();
    Ok(V::Obj(Object::Playback(p)))
}
fn playback_resume(a: &Args) -> Result<V> {
    let p = pb(a)?;
    p.resume();
    Ok(V::Obj(Object::Playback(p)))
}
fn playback_stop(a: &Args) -> Result<V> {
    let p = pb(a)?;
    match a.opt_num(1, "fadeSeconds")? {
        Some(f) => p.stop_fade(f),
        None => p.stop(),
    }
    Ok(V::Null)
}
fn playback_fade_to(a: &Args) -> Result<V> {
    let p = pb(a)?;
    p.fade_to(a.num(1, "level")?, a.num(2, "seconds")?);
    Ok(V::Obj(Object::Playback(p)))
}
