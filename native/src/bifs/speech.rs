//! Text to speech: the voice catalog and the bx-audio home work on MatchBox (audioVoices, audioLicenses, audioCredits,
//! audioStorage, audioStorageClear, audioSpeechStatus, audioVoiceInstall, audioVoiceRemove); speaking (audioSpeak,
//! audioSpeakCues) needs the Java speech engine and fails with bxaudio.notSupported.

use crate::error::{AudioError, DOWNLOAD_FAILED, INVALID_ARGUMENT, Result};
use crate::home::{self, megabytes};
use crate::host::{Args, V};
use crate::voices::{self, ENGINES, LICENSES, USAGES};

bifs! {
    table;
    "audioVoices(language=\"\", installed=false, status=\"offered\", license=\"\", usage=\"\", engine=\"\")" => audio_voices,
    "audioLicenses()" => audio_licenses,
    "audioCredits(voices!)" => audio_credits,
    "audioStorage()" => audio_storage,
    "audioStorageClear(kind=\"all\")" => audio_storage_clear,
    "audioSpeechStatus()" => audio_speech_status,
    // onProgress is accepted for parity; MatchBox gives plugins no way to call a closure yet, so it is not called
    "audioVoiceInstall(voice!, onProgress)" => audio_voice_install,
    "audioVoiceRemove(voice!)" => audio_voice_remove,
    "audioSpeak(text!, voice!, autoInstall, onProgress, speed=1, pauses, pronunciations, maxGap)" => audio_speak,
    "audioSpeakCues(text!, voice!, autoInstall, onProgress, speed=1, pauses, pronunciations, maxGap, maxChars=80, split=\"sentence\")" => audio_speak_cues,
}

fn audio_voices(a: &Args) -> Result<V> {
    let language = a.string(0, "language")?;
    let wanted = if a.boolean(1, "installed")? {
        "installed".to_string()
    } else {
        a.string(2, "status")?.trim().to_lowercase()
    };
    let license = a.string(3, "license")?;
    let mut usages = Vec::new();
    for each in a.string(4, "usage")?.split(',') {
        let name = each.trim().to_lowercase();
        if name.is_empty() {
            continue;
        }
        if !USAGES.contains(&name.as_str()) {
            return Err(AudioError::new(
                INVALID_ARGUMENT,
                format!("Unknown usage [{name}]. Use one or more of: {}", USAGES.join(", ")),
            ));
        }
        usages.push(name);
    }
    let engine = a.string(5, "engine")?.trim().to_lowercase();
    if !engine.is_empty() && !ENGINES.contains(&engine.as_str()) {
        return Err(AudioError::new(
            INVALID_ARGUMENT,
            format!("Unknown engine [{engine}]. Use one of: {}", ENGINES.join(", ")),
        ));
    }
    if !["offered", "installed", "downloadable", "excluded", "all"].contains(&wanted.as_str()) {
        return Err(AudioError::new(
            DOWNLOAD_FAILED,
            format!("Unknown status [{wanted}]. Use offered, installed, downloadable, excluded or all."),
        ));
    }
    let filters = |l: &str, lic: &str, e: &str, usage: &str| {
        (language.is_empty() || l.eq_ignore_ascii_case(&language))
            && (license.is_empty() || lic.eq_ignore_ascii_case(&license))
            && (engine.is_empty() || e == engine)
            && (usages.is_empty() || usages.iter().any(|u| u == usage))
    };
    let catalog = voices::catalog()?;
    let mut result = Vec::new();
    for voice in &catalog.voices {
        let installed = voices::is_installed(voice);
        let state = if installed { "installed" } else { "downloadable" };
        let shown = match wanted.as_str() {
            "offered" | "all" => true,
            "excluded" => false,
            other => other == state,
        };
        if !shown || !filters(&voice.language, &voice.license, voice.engine, &voice.usage) {
            continue;
        }
        result.push(V::Map(vec![
            ("id".into(), V::s(&voice.id)),
            ("name".into(), V::s(&voice.name)),
            ("language".into(), V::s(&voice.language)),
            ("quality".into(), V::s(&voice.quality)),
            ("license".into(), V::s(&voice.license)),
            ("licenseText".into(), V::s(&voice.license_text)),
            ("usage".into(), V::s(&voice.usage)),
            ("commercial".into(), V::Bool(voice.commercial())),
            ("credit".into(), V::Str(voices::credit_line(voice))),
            ("engine".into(), V::s(voice.engine)),
            ("shareAlike".into(), V::Bool(voice.share_alike)),
            ("source".into(), V::s(&voice.source)),
            ("sizeMB".into(), V::Num(megabytes(voice.download_size()))),
            ("installed".into(), V::Bool(installed)),
            ("status".into(), V::s(state)),
            ("reasonKind".into(), V::s("")),
            ("reason".into(), V::s("")),
            ("warning".into(), V::Str(voice.warning())),
        ]));
    }
    if wanted == "excluded" || wanted == "all" {
        for voice in &catalog.excluded {
            if !filters(&voice.language, &voice.license, voice.engine, &voice.usage) {
                continue;
            }
            result.push(V::Map(vec![
                ("id".into(), V::s(&voice.id)),
                ("name".into(), V::s(&voice.name)),
                ("language".into(), V::s(&voice.language)),
                ("quality".into(), V::s(&voice.quality)),
                ("license".into(), V::s(&voice.license)),
                ("licenseText".into(), V::s(&voice.license_text)),
                ("usage".into(), V::s(&voice.usage)),
                ("commercial".into(), V::Bool(voices::commercial(&voice.usage))),
                ("credit".into(), V::s("")),
                ("shareAlike".into(), V::Bool(voice.license.contains("-SA-"))),
                ("source".into(), V::s(&voice.source)),
                ("sizeMB".into(), V::Num(megabytes(voice.size))),
                ("installed".into(), V::Bool(false)),
                ("status".into(), V::s("excluded")),
                ("engine".into(), V::s(voice.engine)),
                ("reasonKind".into(), V::s(&voice.reason_kind)),
                ("reason".into(), V::s(&voice.reason)),
                ("warning".into(), V::s("")),
            ]));
        }
    }
    Ok(V::Arr(result))
}

fn audio_licenses(_a: &Args) -> Result<V> {
    let catalog = voices::catalog()?;
    Ok(V::Arr(
        LICENSES
            .iter()
            .map(|l| {
                let count = catalog.voices.iter().filter(|v| v.license == l.id).count();
                V::map([
                    ("id", V::s(l.id)),
                    ("name", V::s(l.name)),
                    ("url", V::s(l.url)),
                    ("commercial", V::Bool(l.commercial)),
                    ("attribution", V::Bool(l.attribution)),
                    ("shareAlike", V::Bool(l.share_alike)),
                    ("summary", V::s(l.summary)),
                    ("voices", V::Int(count as i64)),
                ])
            })
            .collect(),
    ))
}

fn audio_credits(a: &Args) -> Result<V> {
    let names: Vec<String> = match a.value(0)? {
        V::Arr(items) => items
            .iter()
            .map(|v| v.as_text().unwrap_or_else(|| v.describe()))
            .collect(),
        other => other
            .as_text()
            .unwrap_or_else(|| other.describe())
            .split(',')
            .map(str::to_string)
            .collect(),
    };
    let names: Vec<String> = names.into_iter().filter(|n| !n.trim().is_empty()).collect();
    if names.is_empty() {
        return Err(AudioError::new(
            INVALID_ARGUMENT,
            "Name at least one voice, for example audioCredits( \"joe\" )",
        ));
    }
    let catalog = voices::catalog()?;
    let found = names
        .iter()
        .map(|n| catalog.find(n))
        .collect::<Result<Vec<_>>>()?;
    Ok(V::Str(voices::credits(&found)))
}

fn path_text(p: &std::path::Path) -> V {
    V::Str(p.to_string_lossy().into_owned())
}

fn audio_storage(_a: &Args) -> Result<V> {
    let home_dir = home::home();
    let mut total = 0;
    let folders = crate::storage::list(&home_dir)
        .into_iter()
        .map(|e| {
            total += e.bytes;
            V::map([
                ("kind", V::s(e.kind)),
                ("path", path_text(&e.path)),
                ("description", V::s(e.description)),
                ("exists", V::Bool(e.path.is_dir())),
                ("sizeMB", V::Num(megabytes(e.bytes))),
            ])
        })
        .collect();
    Ok(V::map([
        ("home", path_text(&home_dir)),
        ("totalMB", V::Num(megabytes(total))),
        ("folders", V::Arr(folders)),
    ]))
}

fn audio_storage_clear(a: &Args) -> Result<V> {
    Ok(V::Num(megabytes(crate::storage::clear(&home::home(), &a.string(0, "kind")?)?)))
}

fn audio_speech_status(_a: &Args) -> Result<V> {
    let engine = voices::engine()?;
    let installed = voices::catalog()?
        .voices
        .iter()
        .filter(|v| voices::is_installed(v))
        .map(|v| V::s(&v.id))
        .collect();
    Ok(V::map([
        ("home", path_text(&home::home())),
        ("engineInstalled", V::Bool(engine.is_installed())),
        ("engineSizeMB", V::Num(megabytes(engine.download_size()))),
        ("voicesDir", path_text(&voices::voices_dir())),
        ("voices", V::Arr(installed)),
    ]))
}

fn audio_voice_install(a: &Args) -> Result<V> {
    let name = a.string(0, "voice")?;
    if name.eq_ignore_ascii_case("engine") {
        let engine = voices::engine()?;
        engine.install(&mut |_, _, _| {})?;
        return Ok(V::map([
            ("name", V::s("engine")),
            ("installed", V::Bool(engine.is_installed())),
            ("path", path_text(&engine.dir)),
        ]));
    }
    let voice = voices::catalog()?.find(&name)?;
    voices::install(voice, &mut |_, _| {})?;
    Ok(V::map([
        ("name", V::s(&voice.id)),
        ("installed", V::Bool(voices::is_installed(voice))),
        ("path", path_text(&voices::model_file(voice))),
    ]))
}

fn audio_voice_remove(a: &Args) -> Result<V> {
    let name = a.string(0, "voice")?;
    let removed = if name.eq_ignore_ascii_case("engine") {
        voices::engine()?.remove()?
    } else {
        voices::remove(voices::catalog()?.find(&name)?)?
    };
    Ok(V::Bool(removed))
}

fn audio_speak(_a: &Args) -> Result<V> {
    voices::engine_is_jvm_only("audioSpeak")
}

fn audio_speak_cues(_a: &Args) -> Result<V> {
    voices::engine_is_jvm_only("audioSpeakCues")
}
