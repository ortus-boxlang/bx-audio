//! Effects, dynamics and loudness: audioDelay, audioReverb, audioChorus, audioCompress, audioLimit, audioEq, audioConvolve,
//! audioLoudness, audioNormalizeLoudness and audioMaster

use crate::effects::{self, Band};
use crate::error::{AudioError, Result, invalid};
use crate::host::{Args, V};
use crate::loudness;

bifs! {
    table;
    "audioDelay(audio!, time=0.35, feedback=0.4, mix=0.35, pingPong=false, tail)" => audio_delay,
    "audioReverb(audio!, room=0.5, damp=0.5, mix=0.3, tail)" => audio_reverb,
    "audioChorus(audio!, rate=0.8, depth=0.003, mix=0.5)" => audio_chorus,
    "audioCompress(audio!, thresholdDb=-18, ratio=4, attackMs=10, releaseMs=100, kneeDb=6, makeupDb=\"auto\")" => audio_compress,
    "audioLimit(audio!, ceilingDb=-1, releaseMs=100, lookAheadMs=5)" => audio_limit,
    "audioEq(audio!, bands!)" => audio_eq,
    "audioConvolve(audio!, impulse!, mix=0.3)" => audio_convolve,
    "audioLoudness(audio!)" => audio_loudness,
    "audioNormalizeLoudness(audio!, targetLufs=-14, truePeakDb=-1)" => audio_normalize_loudness,
    "audioMaster(audio!, target=\"streaming\", truePeakDb=-1, glue=false)" => audio_master,
}

fn buf(b: crate::buffer::AudioBuffer) -> Result<V> {
    Ok(V::buffer(b))
}

fn audio_delay(a: &Args) -> Result<V> {
    buf(effects::delay(
        &*a.buffer(0, "audio")?,
        a.num(1, "time")?,
        a.num(2, "feedback")?,
        a.num(3, "mix")?,
        a.boolean(4, "pingPong")?,
        a.opt_num(5, "tail")?,
    )?)
}

fn audio_reverb(a: &Args) -> Result<V> {
    buf(effects::reverb(
        &*a.buffer(0, "audio")?,
        a.num(1, "room")?,
        a.num(2, "damp")?,
        a.num(3, "mix")?,
        a.opt_num(4, "tail")?,
    )?)
}

fn audio_chorus(a: &Args) -> Result<V> {
    buf(effects::chorus(
        &*a.buffer(0, "audio")?,
        a.num(1, "rate")?,
        a.num(2, "depth")?,
        a.num(3, "mix")?,
    )?)
}

fn audio_compress(a: &Args) -> Result<V> {
    let makeup = a.value(6)?;
    let input = a.buffer(0, "audio")?;
    let (t, r, at, rel, k) = (
        a.num(1, "thresholdDb")?,
        a.num(2, "ratio")?,
        a.num(3, "attackMs")?,
        a.num(4, "releaseMs")?,
        a.num(5, "kneeDb")?,
    );
    match makeup {
        V::Num(n) => buf(effects::compress(&input, t, r, at, rel, k, n)?),
        V::Int(n) => buf(effects::compress(&input, t, r, at, rel, k, n as f64)?),
        ref other
            if other
                .as_text()
                .map(|s| s.eq_ignore_ascii_case("auto"))
                .unwrap_or(false) =>
        {
            buf(effects::compress_matched(&input, t, r, at, rel, k)?)
        }
        other => Err(AudioError::new(
            "BoxRuntimeException",
            format!(
                "makeupDb must be a number of dB or \"auto\" but was [{}]",
                other.as_text().unwrap_or_else(|| other.describe())
            ),
        )),
    }
}

fn audio_limit(a: &Args) -> Result<V> {
    buf(effects::limit_true_peak(
        &*a.buffer(0, "audio")?,
        a.num(1, "ceilingDb")?,
        a.num(2, "releaseMs")?,
        a.num(3, "lookAheadMs")?,
    )?)
}

fn number(v: &V) -> Result<f64> {
    match v {
        V::Num(n) => Ok(*n),
        V::Int(i) => Ok(*i as f64),
        other => invalid(format!(
            "EQ band values must be numbers but one was [{}]",
            other.as_text().unwrap_or_else(|| other.describe())
        )),
    }
}

fn audio_eq(a: &Args) -> Result<V> {
    let mut parsed = Vec::new();
    for entry in a.array(1, "bands")? {
        let V::Map(band) = &entry else {
            return invalid(
                "Each EQ band must be a struct such as { type: \"peak\", freq: 3000, gainDb: 3 }",
            );
        };
        for (name, _) in band {
            if !["type", "freq", "gainDb", "q"]
                .iter()
                .any(|k| k.eq_ignore_ascii_case(name))
            {
                return invalid(format!(
                    "Unknown EQ band key [{name}]. A band has type, freq, gainDb and q (gain was renamed gainDb)"
                ));
            }
        }
        let kind = entry
            .get("type")
            .and_then(V::as_text)
            .unwrap_or_else(|| "peak".into());
        let Some(f) = entry.get("freq").filter(|v| !v.is_null()) else {
            return invalid("Each EQ band needs a freq in Hz");
        };
        let lower = kind.to_lowercase();
        if entry.get("gainDb").is_none() && (lower == "peak" || lower.ends_with("shelf")) {
            return invalid(format!("A {kind} band needs a gainDb in dB"));
        }
        let gain_db = match entry.get("gainDb") {
            Some(g) => number(g)?,
            None => 0.0,
        };
        let q = match entry.get("q").filter(|v| !v.is_null()) {
            Some(q) => number(q)?,
            None => {
                if lower == "peak" {
                    1.0
                } else {
                    0.7071
                }
            }
        };
        parsed.push(Band {
            kind,
            freq: number(f)?,
            gain_db,
            q,
        });
    }
    buf(effects::eq(&*a.buffer(0, "audio")?, &parsed)?)
}

fn audio_convolve(a: &Args) -> Result<V> {
    buf(effects::convolve(
        &*a.buffer(0, "audio")?,
        &*a.buffer(1, "impulse")?,
        a.num(2, "mix")?,
    )?)
}

fn audio_loudness(a: &Args) -> Result<V> {
    let r = loudness::measure(&*a.buffer(0, "audio")?);
    Ok(V::map([
        ("integrated", V::Num(r.integrated)),
        ("range", V::Num(r.range)),
        ("truePeakDb", V::Num(r.true_peak)),
        ("samplePeakDb", V::Num(r.sample_peak)),
        ("momentaryMax", V::Num(r.momentary_max)),
        ("shortTermMax", V::Num(r.short_term_max)),
    ]))
}

fn audio_normalize_loudness(a: &Args) -> Result<V> {
    buf(loudness::to_loudness(
        &*a.buffer(0, "audio")?,
        a.num(1, "targetLufs")?,
        a.num(2, "truePeakDb")?,
    )?)
}

fn audio_master(a: &Args) -> Result<V> {
    let mut input = (*a.buffer(0, "audio")?).clone();
    if a.boolean(3, "glue")? {
        input = effects::compress(&input, -20.0, 2.0, 30.0, 200.0, 6.0, 0.0)?;
    }
    let target = loudness::target(&a.value(1)?)?;
    buf(loudness::to_loudness(
        &input,
        target,
        a.num(2, "truePeakDb")?,
    )?)
}
