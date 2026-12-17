//! Curves, modulation, timelines and samplers: audioCurve, audioCurveAt, audioLfo, audioModulate, audioTimeline, audioAdd,
//! audioTrackGain, audioBeats, audioPump, audioDuck, audioAutomate, audioRender, audioSampler and audioNote, with the member functions
//! of timelines, samplers and curves

use super::note_midi;
use crate::buffer::AudioBuffer;
use crate::curve::{self, Curve};
use crate::error::{AudioError, Result, invalid};
use crate::host::{Args, Object, V, require_buffer};
use crate::sampler::{Sampler, Zone};
use crate::timeline::Timeline;
use std::sync::{Arc, Mutex};

bifs! {
    table;
    "audioCurve(points!, interpolation=\"linear\")" => audio_curve,
    "audioCurveAt(curve!, seconds!)" => audio_curve_at,
    "audioLfo(shape=\"sine\", rate=1, depth=1, center=0, phase=0, fadeIn=0, seed=0)" => audio_lfo,
    "audioModulate(audio!, param!, curve!, filter=\"lowpass\", q=0.7071)" => audio_modulate,
    "audioTimeline(bpm=120, beatsPerBar=4, sampleRate=44100, channels=2)" => audio_timeline,
    "audioAdd(timeline!, sound!, at=0, track=\"main\", gainDb=0, pan=0)" => audio_add,
    "audioTrackGain(timeline!, track!, gainDb!)" => audio_track_gain,
    "audioBeats(timeline!, start=0, end!, step=1)" => audio_beats,
    "audioPump(timeline!, track!, times!, amountDb=-5, recovery=0.18)" => audio_pump,
    "audioDuck(timeline!, track!, trigger!, amountDb=-12, thresholdDb=-40, attackMs=10, releaseMs=300)" => audio_duck,
    "audioAutomate(timeline!, track!, param!, curve!)" => audio_automate,
    "audioRender(timeline!, tail=0)" => audio_render,
    "audioSampler(audio!, rootNote=\"C4\", loop=false, loopStart=0, loopEnd=0, crossfade=0.02)" => audio_sampler,
    "audioNote(sampler!, note!, seconds=0, velocity=1, attack=0.003, release=0.05)" => audio_note,
    // Timeline members
    "bxaudio.timeline.getBpm(timeline!)" => tl_bpm,
    "bxaudio.timeline.getBeatsPerBar(timeline!)" => tl_beats_per_bar,
    "bxaudio.timeline.getSampleRate(timeline!)" => tl_rate,
    "bxaudio.timeline.getChannels(timeline!)" => tl_channels,
    "bxaudio.timeline.getTrackNames(timeline!)" => tl_track_names,
    "bxaudio.timeline.getDurationSeconds(timeline!)" => tl_duration,
    "bxaudio.timeline.beat(timeline!, beats!)" => tl_beat,
    "bxaudio.timeline.bar(timeline!, bars!)" => tl_bar,
    "bxaudio.timeline.add(timeline!, sound!, atSeconds!, track!, db!, pan!)" => tl_add,
    "bxaudio.timeline.setTrackGain(timeline!, track!, db!)" => tl_set_track_gain,
    "bxaudio.timeline.pump(timeline!, track!, timesSeconds!, amountDb!, recoverySeconds!)" => tl_pump,
    "bxaudio.timeline.duck(timeline!, track!, trigger!, amountDb!, thresholdDb!, attackSeconds!, releaseSeconds!)" => tl_duck,
    "bxaudio.timeline.automate(timeline!, track!, param!, curve!)" => tl_automate,
    "bxaudio.timeline.render(timeline!, tailSeconds!)" => tl_render,
    // Sampler members
    "bxaudio.sampler.getChannels(sampler!)" => sampler_channels,
    "bxaudio.sampler.getSampleRate(sampler!)" => sampler_rate,
    "bxaudio.sampler.note(sampler!, midi!, seconds!, velocity!, attack!, release!)" => sampler_note,
    // Curve members
    "bxaudio.curve.at(curve!, seconds!)" => curve_at,
}

/// Member functions of a timeline
pub const TIMELINE_METHODS: &str = r#"{"getBpm":"bxaudio.timeline.getBpm","getBeatsPerBar":"bxaudio.timeline.getBeatsPerBar","getSampleRate":"bxaudio.timeline.getSampleRate","getChannels":"bxaudio.timeline.getChannels","getTrackNames":"bxaudio.timeline.getTrackNames","getDurationSeconds":"bxaudio.timeline.getDurationSeconds","beat":"bxaudio.timeline.beat","bar":"bxaudio.timeline.bar","add":"bxaudio.timeline.add","setTrackGain":"bxaudio.timeline.setTrackGain","pump":"bxaudio.timeline.pump","duck":"bxaudio.timeline.duck","automate":"bxaudio.timeline.automate","render":"bxaudio.timeline.render"}"#;

/// Member functions of a sampler
pub const SAMPLER_METHODS: &str = r#"{"getChannels":"bxaudio.sampler.getChannels","getSampleRate":"bxaudio.sampler.getSampleRate","note":"bxaudio.sampler.note"}"#;

/// Member functions of a curve
pub const CURVE_METHODS: &str = r#"{"at":"bxaudio.curve.at"}"#;

type Shared = Arc<Mutex<Timeline>>;

fn timeline(a: &Args, i: usize) -> Result<Shared> {
    match a.value(i)? {
        V::Obj(Object::Timeline(t)) => Ok(t),
        other => invalid(format!(
            "The timeline argument must be a timeline from audioTimeline() but was {}",
            other.describe()
        )),
    }
}

fn with<T>(t: &Shared, f: impl FnOnce(&mut Timeline) -> Result<T>) -> Result<T> {
    let mut guard = t.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard)
}

fn curve_arg(a: &Args, i: usize) -> Result<Arc<Curve>> {
    match a.value(i)? {
        V::Obj(Object::Curve(c)) => Ok(c),
        _ => invalid(
            "The curve argument must be a curve from audioCurve() or an LFO from audioLfo()",
        ),
    }
}

fn sampler_arg(a: &Args, i: usize) -> Result<Arc<Sampler>> {
    match a.value(i)? {
        V::Obj(Object::Sampler(s)) => Ok(s),
        _ => invalid("The sampler argument must be an instrument from audioSampler()"),
    }
}

/// `Numbers.toDouble`: a number, or text that reads as one
pub(crate) fn to_double(v: Option<&V>, what: &str) -> Result<f64> {
    let n = match v {
        Some(V::Num(n)) => *n,
        Some(V::Int(i)) => *i as f64,
        Some(V::Str(s)) => match crate::synth::parse_java_double(s.trim()) {
            Some(n) => n,
            None => return invalid(format!("Expected a number for {what} but got [{s}]")),
        },
        Some(other) => {
            return invalid(format!(
                "Expected a number for {what} but got {}",
                other.describe()
            ));
        }
        None => return invalid(format!("Expected a number for {what} but got nothing")),
    };
    if !n.is_finite() {
        return invalid(format!(
            "Expected a finite number for {what} but got {}",
            crate::jfmt::d(n)
        ));
    }
    Ok(n)
}

fn audio_curve(a: &Args) -> Result<V> {
    let mut points = Vec::new();
    for entry in a.array(0, "points")? {
        if !matches!(entry, V::Map(_)) {
            return invalid("Each point must be a struct such as { at: 2, value: -6 }");
        }
        let at = entry
            .get("at")
            .or_else(|| entry.get("time"))
            .filter(|v| !v.is_null());
        let value = entry.get("value").filter(|v| !v.is_null());
        if at.is_none() || value.is_none() {
            return invalid(
                "Each point needs an at (seconds) and a value, such as { at: 2, value: -6 }",
            );
        }
        points.push((
            to_double(at, "the time of a point")?,
            to_double(value, "the value of a point")?,
        ));
    }
    Ok(V::Obj(Object::Curve(Arc::new(curve::points(
        &points,
        &a.string(1, "interpolation")?,
    )?))))
}

fn audio_curve_at(a: &Args) -> Result<V> {
    let c = curve_arg(a, 0)?;
    let seconds = a.num(1, "seconds")?;
    if !(seconds >= 0.0) || seconds.is_infinite() {
        return invalid(format!(
            "The seconds must be zero or more but was {}",
            crate::jfmt::d(seconds)
        ));
    }
    Ok(V::Num(c.at(seconds)))
}

fn audio_lfo(a: &Args) -> Result<V> {
    Ok(V::Obj(Object::Curve(Arc::new(curve::lfo(
        &a.string(0, "shape")?,
        a.num(1, "rate")?,
        a.num(2, "depth")?,
        a.num(3, "center")?,
        a.num(4, "phase")?,
        a.num(5, "fadeIn")?,
        a.int(6, "seed")?,
    )?))))
}

fn audio_modulate(a: &Args) -> Result<V> {
    let c = curve_arg(a, 2)?;
    let audio = a.buffer(0, "audio")?;
    Ok(V::buffer(crate::modulation::apply(
        &audio,
        &a.string(1, "param")?,
        &c,
        &a.string(3, "filter")?,
        a.num(4, "q")?,
    )?))
}

fn audio_timeline(a: &Args) -> Result<V> {
    let t = Timeline::new(
        a.num(0, "bpm")?,
        a.int(1, "beatsPerBar")?,
        a.int(2, "sampleRate")?,
        a.int(3, "channels")?,
    )?;
    Ok(V::Obj(Object::Timeline(Arc::new(Mutex::new(t)))))
}

fn same(t: Shared) -> Result<V> {
    Ok(V::Obj(Object::Timeline(t)))
}

fn audio_add(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let sound = a.buffer(1, "sound")?;
    let (at, track, db, pan) = (
        a.num(2, "at")?,
        a.string(3, "track")?,
        a.num(4, "gainDb")?,
        a.num(5, "pan")?,
    );
    with(&t, |tl| tl.add(&sound, at, &track, db, pan))?;
    same(t)
}

fn audio_track_gain(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let (track, db) = (a.string(1, "track")?, a.num(2, "gainDb")?);
    with(&t, |tl| tl.set_track_gain(&track, db))?;
    same(t)
}

fn audio_beats(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let (start, end, step) = (a.num(1, "start")?, a.num(2, "end")?, a.num(3, "step")?);
    if step <= 0.0 || step.is_nan() || start.is_nan() || end.is_nan() || start < 0.0 {
        return invalid("Beats needs a start of zero or more, an end, and a step above zero");
    }
    if (end - start) / step > 1_000_000.0 {
        return invalid("That would be more than a million moments, check the end and step");
    }
    let count = ((end - start) / step - 1e-9).ceil() as i64;
    let tl = t.lock().unwrap_or_else(|e| e.into_inner());
    Ok(V::Arr(
        (0..count.max(0))
            .map(|i| V::Num(tl.beat(start + i as f64 * step)))
            .collect(),
    ))
}

/// A list of numbers, cast the way BoxLang casts to double
fn doubles(items: &[V]) -> Result<Vec<f64>> {
    items
        .iter()
        .map(|v| {
            v.as_num().ok_or_else(|| {
                AudioError::new(
                    "BoxCastException",
                    format!(
                        "Can't cast [{}] to a Double.",
                        v.as_text().unwrap_or_else(|| v.describe())
                    ),
                )
            })
        })
        .collect::<Result<Vec<f64>>>()
}

fn audio_pump(a: &Args) -> Result<V> {
    let times = doubles(&a.array(2, "times")?)?;
    let t = timeline(a, 0)?;
    let (track, amount, recovery) = (
        a.string(1, "track")?,
        a.num(3, "amountDb")?,
        a.num(4, "recovery")?,
    );
    with(&t, |tl| tl.pump(&track, &times, amount, recovery))?;
    same(t)
}

fn audio_duck(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let (track, trigger) = (a.string(1, "track")?, a.string(2, "trigger")?);
    let (amount, threshold) = (a.num(3, "amountDb")?, a.num(4, "thresholdDb")?);
    let (attack, release) = (
        a.num(5, "attackMs")? / 1000.0,
        a.num(6, "releaseMs")? / 1000.0,
    );
    with(&t, |tl| {
        tl.duck(&track, &trigger, amount, threshold, attack, release)
    })?;
    same(t)
}

fn audio_automate(a: &Args) -> Result<V> {
    let c = curve_arg(a, 3)?;
    let t = timeline(a, 0)?;
    let (track, param) = (a.string(1, "track")?, a.string(2, "param")?);
    with(&t, |tl| tl.automate(&track, &param, c))?;
    same(t)
}

fn audio_render(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let tail = a.num(1, "tail")?;
    Ok(V::buffer(with(&t, |tl| tl.render(tail))?))
}

fn midi_of(v: &V) -> Result<f64> {
    match v {
        V::Num(_) | V::Int(_) | V::Str(_) => {
            let midi = note_midi(v)?;
            Ok(midi)
        }
        _ => invalid("The note must be a note name like C4 or a MIDI number"),
    }
}

fn audio_sampler(a: &Args) -> Result<V> {
    let given = a.value(0)?;
    let mut zones = Vec::new();
    if let V::Map(recordings) = &given {
        for (name, value) in recordings {
            zones.push(Zone {
                root: midi_of(&V::Str(name.clone()))?,
                audio: require_buffer(value, "audio")?,
            });
        }
        if zones.is_empty() {
            return invalid("The struct of recordings is empty");
        }
    } else {
        let recording = require_buffer(&given, "audio")?;
        zones.push(Zone {
            root: midi_of(&a.value(1)?)?,
            audio: recording,
        });
    }
    let s = Sampler::new(
        zones,
        a.boolean(2, "loop")?,
        a.num(3, "loopStart")?,
        a.num(4, "loopEnd")?,
        a.num(5, "crossfade")?,
    )?;
    Ok(V::Obj(Object::Sampler(Arc::new(s))))
}

fn audio_note(a: &Args) -> Result<V> {
    let instrument = sampler_arg(a, 0)?;
    let notes = match a.value(1)? {
        V::Arr(list) => {
            if list.is_empty() {
                return invalid("The chord has no notes");
            }
            list
        }
        other => vec![other],
    };
    let (seconds, velocity, attack, release) = (
        a.num(2, "seconds")?,
        a.num(3, "velocity")?,
        a.num(4, "attack")?,
        a.num(5, "release")?,
    );
    let mut played = Vec::with_capacity(notes.len());
    for each in &notes {
        played.push(instrument.note(midi_of(each)?, seconds, velocity, attack, release)?);
    }
    if played.len() == 1 {
        return Ok(V::buffer(played.pop().unwrap()));
    }
    let refs: Vec<&AudioBuffer> = played.iter().collect();
    Ok(V::buffer(crate::dsp::mix(&refs)?))
}

// Members ---------------------------------------------------------------------------------------------------------------------------

fn tl_bpm(a: &Args) -> Result<V> {
    Ok(V::Num(with(&timeline(a, 0)?, |t| Ok(t.bpm()))?))
}

fn tl_beats_per_bar(a: &Args) -> Result<V> {
    Ok(V::Int(with(&timeline(a, 0)?, |t| Ok(t.beats_per_bar()))?))
}

fn tl_rate(a: &Args) -> Result<V> {
    Ok(V::Int(with(&timeline(a, 0)?, |t| Ok(t.rate() as i64))?))
}

fn tl_channels(a: &Args) -> Result<V> {
    Ok(V::Int(with(&timeline(a, 0)?, |t| Ok(t.channels() as i64))?))
}

fn tl_track_names(a: &Args) -> Result<V> {
    Ok(V::Arr(
        with(&timeline(a, 0)?, |t| Ok(t.track_names()))?
            .into_iter()
            .map(V::Str)
            .collect(),
    ))
}

fn tl_duration(a: &Args) -> Result<V> {
    Ok(V::Num(with(&timeline(a, 0)?, |t| Ok(t.duration()))?))
}

fn tl_beat(a: &Args) -> Result<V> {
    let beats = a.num(1, "beats")?;
    Ok(V::Num(with(&timeline(a, 0)?, |t| Ok(t.beat(beats)))?))
}

fn tl_bar(a: &Args) -> Result<V> {
    let bars = a.num(1, "bars")?;
    Ok(V::Num(with(&timeline(a, 0)?, |t| Ok(t.bar(bars)))?))
}

fn tl_add(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let sound = a.buffer(1, "sound")?;
    let (at, track, db, pan) = (
        a.num(2, "atSeconds")?,
        a.string(3, "track")?,
        a.num(4, "db")?,
        a.num(5, "pan")?,
    );
    with(&t, |tl| tl.add(&sound, at, &track, db, pan))?;
    same(t)
}

fn tl_set_track_gain(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let (track, db) = (a.string(1, "track")?, a.num(2, "db")?);
    with(&t, |tl| tl.set_track_gain(&track, db))?;
    same(t)
}

fn tl_pump(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let times = doubles(&a.array(2, "timesSeconds")?)?;
    let (track, amount, recovery) = (
        a.string(1, "track")?,
        a.num(3, "amountDb")?,
        a.num(4, "recoverySeconds")?,
    );
    with(&t, |tl| tl.pump(&track, &times, amount, recovery))?;
    same(t)
}

fn tl_duck(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let (track, trigger) = (a.string(1, "track")?, a.string(2, "trigger")?);
    let (amount, threshold, attack, release) = (
        a.num(3, "amountDb")?,
        a.num(4, "thresholdDb")?,
        a.num(5, "attackSeconds")?,
        a.num(6, "releaseSeconds")?,
    );
    with(&t, |tl| {
        tl.duck(&track, &trigger, amount, threshold, attack, release)
    })?;
    same(t)
}

fn tl_automate(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let c = match a.value(3)? {
        V::Obj(Object::Curve(c)) => c,
        _ => return invalid("The curve cannot be empty"),
    };
    let (track, param) = (a.string(1, "track")?, a.string(2, "param")?);
    with(&t, |tl| tl.automate(&track, &param, c))?;
    same(t)
}

fn tl_render(a: &Args) -> Result<V> {
    let t = timeline(a, 0)?;
    let tail = a.num(1, "tailSeconds")?;
    Ok(V::buffer(with(&t, |tl| tl.render(tail))?))
}

fn sampler_channels(a: &Args) -> Result<V> {
    Ok(V::Int(sampler_arg(a, 0)?.channels() as i64))
}

fn sampler_rate(a: &Args) -> Result<V> {
    Ok(V::Int(sampler_arg(a, 0)?.rate() as i64))
}

fn sampler_note(a: &Args) -> Result<V> {
    let s = sampler_arg(a, 0)?;
    Ok(V::buffer(s.note(
        a.num(1, "midi")?,
        a.num(2, "seconds")?,
        a.num(3, "velocity")?,
        a.num(4, "attack")?,
        a.num(5, "release")?,
    )?))
}

fn curve_at(a: &Args) -> Result<V> {
    let c = curve_arg(a, 0)?;
    Ok(V::Num(c.at(a.num(1, "seconds")?)))
}
