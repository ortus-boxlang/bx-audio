//! The voice collection of text to speech: the catalog, the licenses and credits, where voices and the engine are stored, and
//! their downloads. Ports of `VoiceCatalog`, `VoiceInfo`, `VoiceStore`, `EngineInstaller`, `Licenses`, `Credits` and `Usage`.
//!
//! Speaking itself needs the speech engine, a set of Java libraries, so it is JVM only; everything here works on files and
//! behaves the same on both runtimes.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::Value as Json;

use crate::error::{AudioError, INTERNAL, IO, Result, VOICE_NOT_FOUND};
use crate::home;

/// The engines of the collection
pub const ENGINES: [&str; 2] = ["piper", "kokoro"];

/// The usage classes of a voice license
pub const USAGES: [&str; 7] = [
    "permissive",
    "attribution",
    "sharealike",
    "noncommercial",
    "copyleft",
    "custom",
    "unclear",
];

/// Whether a usage class allows use in a product that is sold
pub fn commercial(usage: &str) -> bool {
    matches!(usage, "permissive" | "attribution" | "sharealike")
}

/// A file of a voice
#[derive(Clone, Debug)]
pub struct VoiceFile {
    /// Path under the base URL, or a full URL
    pub path: String,
    /// Bytes
    pub size: u64,
    /// Hex digest
    pub digest: String,
    /// SHA-256 or MD5
    pub algorithm: &'static str,
}

impl VoiceFile {
    fn url(&self, base: &str) -> String {
        if self.path.starts_with("http://") || self.path.starts_with("https://") {
            self.path.clone()
        } else {
            format!("{base}{}", self.path)
        }
    }

    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// A voice that can be installed
#[derive(Clone, Debug)]
pub struct Voice {
    /// Id, such as en_US-amy-medium
    pub id: String,
    /// Name, such as amy
    pub name: String,
    /// Language, such as en_US
    pub language: String,
    /// Quality
    pub quality: String,
    /// License id
    pub license: String,
    /// License text of the model card
    pub license_text: String,
    /// Usage class
    pub usage: String,
    /// Whether the license is share alike
    pub share_alike: bool,
    /// Training data
    pub source: String,
    /// The model
    pub model: VoiceFile,
    /// The config, or the voice pack of Kokoro
    pub config: VoiceFile,
    /// piper or kokoro
    pub engine: &'static str,
}

impl Voice {
    /// Whether the voice may be used in a product that is sold
    pub fn commercial(&self) -> bool {
        commercial(&self.usage)
    }

    /// The license warning, empty for voices fit for commercial use
    pub fn warning(&self) -> String {
        if self.commercial() {
            return String::new();
        }
        let card = if self.license_text.trim().is_empty() {
            "its model card".to_string()
        } else {
            format!("its license [{}]", self.license_text)
        };
        if self.usage == "noncommercial" {
            format!(
                "The voice [{}] is for non-commercial use only ({card}). Do not use it in a product you sell.",
                self.id
            )
        } else {
            format!(
                "The license of the voice [{}] is not clear ({card}). Check it before you use the voice in a product you sell.",
                self.id
            )
        }
    }

    /// The bytes to download
    pub fn download_size(&self) -> u64 {
        self.model.size + self.config.size
    }
}

/// A voice that is not offered, and why
#[derive(Clone, Debug)]
pub struct Excluded {
    /// Id
    pub id: String,
    /// Name
    pub name: String,
    /// Language
    pub language: String,
    /// Quality
    pub quality: String,
    /// License id
    pub license: String,
    /// License text
    pub license_text: String,
    /// Usage class
    pub usage: String,
    /// Training data
    pub source: String,
    /// What kind of reason: license, quality, ...
    pub reason_kind: String,
    /// Why it is not offered
    pub reason: String,
    /// Bytes
    pub size: u64,
    /// piper or kokoro
    pub engine: &'static str,
}

/// The voice catalog
pub struct Catalog {
    /// The base URL of the Piper voices
    pub base_url: String,
    /// The offered voices
    pub voices: Vec<Voice>,
    /// The voices that are not offered
    pub excluded: Vec<Excluded>,
}

fn text(node: &Json, key: &str) -> String {
    node.get(key).and_then(Json::as_str).unwrap_or("").to_string()
}

fn number(node: &Json, key: &str) -> u64 {
    node.get(key).and_then(Json::as_u64).unwrap_or(0)
}

fn file(node: &Json) -> VoiceFile {
    let (digest, algorithm) = match node.get("sha256").and_then(Json::as_str) {
        Some(sha) => (sha.to_string(), "SHA-256"),
        None => (text(node, "md5"), "MD5"),
    };
    VoiceFile {
        path: text(node, "path"),
        size: number(node, "size"),
        digest,
        algorithm,
    }
}

fn excluded(node: &Json, engine: &'static str) -> Excluded {
    Excluded {
        id: text(node, "id"),
        name: text(node, "name"),
        language: text(node, "language"),
        quality: text(node, "quality"),
        license: text(node, "license"),
        license_text: text(node, "licenseText"),
        usage: node
            .get("usage")
            .and_then(Json::as_str)
            .unwrap_or("unclear")
            .to_string(),
        source: text(node, "source"),
        reason_kind: text(node, "reasonKind"),
        reason: text(node, "reason"),
        size: number(node, "size"),
        engine,
    }
}

fn load() -> Result<Catalog> {
    let parse = |name: &str, json: &str| -> Result<Json> {
        serde_json::from_str(json).map_err(|e| {
            AudioError::new(INTERNAL, format!("The voice catalog ({name}) is broken: {e}"))
        })
    };
    let piper = parse("voices.json", include_str!("../../src/main/resources/voices.json"))?;
    let kokoro = parse("kokoro.json", include_str!("../../src/main/resources/kokoro.json"))?;
    let list = |root: &Json, key: &str| root.get(key).and_then(Json::as_array).cloned().unwrap_or_default();
    let mut voices: Vec<Voice> = list(&piper, "voices")
        .iter()
        .map(|v| Voice {
            id: text(v, "id"),
            name: text(v, "name"),
            language: text(v, "language"),
            quality: text(v, "quality"),
            license: text(v, "license"),
            license_text: text(v, "licenseText"),
            usage: v.get("usage").and_then(Json::as_str).unwrap_or("unclear").to_string(),
            share_alike: v.get("shareAlike").and_then(Json::as_bool).unwrap_or(false),
            source: text(v, "source"),
            model: file(v.get("model").unwrap_or(&Json::Null)),
            config: file(v.get("config").unwrap_or(&Json::Null)),
            engine: "piper",
        })
        .collect();
    let mut skipped: Vec<Excluded> = list(&piper, "excluded").iter().map(|v| excluded(v, "piper")).collect();
    let model = file(kokoro.get("model").unwrap_or(&Json::Null));
    let pack = file(kokoro.get("pack").unwrap_or(&Json::Null));
    for v in list(&kokoro, "voices") {
        voices.push(Voice {
            id: text(&v, "id"),
            name: text(&v, "name"),
            language: text(&v, "language"),
            quality: text(&kokoro, "quality"),
            license: text(&kokoro, "license"),
            license_text: text(&kokoro, "licenseText"),
            usage: text(&kokoro, "usage"),
            share_alike: false,
            source: text(&kokoro, "source"),
            model: model.clone(),
            config: pack.clone(),
            engine: "kokoro",
        });
    }
    skipped.extend(list(&kokoro, "excluded").iter().map(|v| excluded(v, "kokoro")));
    Ok(Catalog {
        base_url: text(&piper, "source"),
        voices,
        excluded: skipped,
    })
}

/// The catalog shipped with the module
pub fn catalog() -> Result<&'static Catalog> {
    static CATALOG: OnceLock<std::result::Result<Catalog, AudioError>> = OnceLock::new();
    CATALOG.get_or_init(load).as_ref().map_err(Clone::clone)
}

impl Catalog {
    /// A voice by id or name, optionally prefixed by its engine as in `kokoro:bella`
    pub fn find(&self, id_or_name: &str) -> Result<&Voice> {
        let mut wanted = id_or_name.trim().to_string();
        let mut engine = String::new();
        if let Some(colon) = wanted.find(':') {
            engine = wanted[..colon].trim().to_lowercase();
            wanted = wanted[colon + 1..].trim().to_string();
            if !ENGINES.contains(&engine.as_str()) {
                return Err(AudioError::new(
                    VOICE_NOT_FOUND,
                    format!(
                        "Unknown engine [{engine}]. Use one of: {}, as in {}:name.",
                        ENGINES.join(", "),
                        ENGINES[0]
                    ),
                ));
            }
        }
        let pool: Vec<&Voice> = self
            .voices
            .iter()
            .filter(|v| engine.is_empty() || v.engine == engine)
            .collect();
        if let Some(v) = pool.iter().find(|v| v.id.eq_ignore_ascii_case(&wanted)) {
            return Ok(v);
        }
        let by_name: Vec<&&Voice> = pool.iter().filter(|v| v.name.eq_ignore_ascii_case(&wanted)).collect();
        if by_name.len() == 1 {
            return Ok(by_name[0]);
        }
        if by_name.len() > 1 {
            return Err(AudioError::new(
                VOICE_NOT_FOUND,
                format!(
                    "More than one voice is called [{wanted}], use the engine and the full id: {}",
                    by_name
                        .iter()
                        .map(|v| format!("{}:{}", v.engine, v.id))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        let pooled: Vec<&Excluded> = self
            .excluded
            .iter()
            .filter(|v| engine.is_empty() || v.engine == engine)
            .collect();
        let mut skipped: Vec<&&Excluded> = pooled.iter().filter(|v| v.id.eq_ignore_ascii_case(&wanted)).collect();
        if skipped.is_empty() {
            skipped = pooled.iter().filter(|v| v.name.eq_ignore_ascii_case(&wanted)).collect();
        }
        if let Some(first) = skipped.first() {
            return Err(AudioError::new(
                VOICE_NOT_FOUND,
                format!(
                    "The voice [{}] is not offered: {}. Run `bx-audio voices --excluded` to see every voice that is not offered and why.",
                    if skipped.len() > 1 { wanted.as_str() } else { first.id.as_str() },
                    first.reason
                ),
            ));
        }
        Err(AudioError::new(
            VOICE_NOT_FOUND,
            format!(
                "Unknown voice [{id_or_name}]. Run audioVoices() or `bx-audio voices` to see the voices you can install."
            ),
        ))
    }
}

/// A license and what it asks of you
pub struct License {
    /// SPDX id
    pub id: &'static str,
    /// Name
    pub name: &'static str,
    /// Where to read it
    pub url: &'static str,
    /// Commercial use allowed
    pub commercial: bool,
    /// Credit required
    pub attribution: bool,
    /// Share alike
    pub share_alike: bool,
    /// What it asks, in one line
    pub summary: &'static str,
}

/// The licenses of the offered voices
pub const LICENSES: [License; 7] = [
    License {
        id: "CC0-1.0",
        name: "Creative Commons Zero 1.0",
        url: "https://creativecommons.org/publicdomain/zero/1.0/",
        commercial: true,
        attribution: false,
        share_alike: false,
        summary: "No restrictions. Credit is welcome but not required.",
    },
    License {
        id: "Public-Domain",
        name: "Public domain",
        url: "https://creativecommons.org/publicdomain/mark/1.0/",
        commercial: true,
        attribution: false,
        share_alike: false,
        summary: "No restrictions. The recordings are in the public domain.",
    },
    License {
        id: "Unlicense",
        name: "The Unlicense",
        url: "https://unlicense.org/",
        commercial: true,
        attribution: false,
        share_alike: false,
        summary: "No restrictions.",
    },
    License {
        id: "Apache-2.0",
        name: "Apache License 2.0",
        url: "https://www.apache.org/licenses/LICENSE-2.0",
        commercial: true,
        attribution: true,
        share_alike: false,
        summary: "Commercial use is fine. Keep the license notice and say what you changed.",
    },
    License {
        id: "CC-BY-4.0",
        name: "Creative Commons Attribution 4.0",
        url: "https://creativecommons.org/licenses/by/4.0/",
        commercial: true,
        attribution: true,
        share_alike: false,
        summary: "Commercial use is fine. Credit the author and link the license.",
    },
    License {
        id: "CC-BY-3.0",
        name: "Creative Commons Attribution 3.0",
        url: "https://creativecommons.org/licenses/by/3.0/",
        commercial: true,
        attribution: true,
        share_alike: false,
        summary: "Commercial use is fine. Credit the author and link the license.",
    },
    License {
        id: "CC-BY-SA-4.0",
        name: "Creative Commons Attribution-ShareAlike 4.0",
        url: "https://creativecommons.org/licenses/by-sa/4.0/",
        commercial: true,
        attribution: true,
        share_alike: true,
        summary: "Commercial use is fine. Credit the author, and share what you make from it under the same license.",
    },
];

/// The credit line a voice's license asks for, empty when none is needed
pub fn credit_line(voice: &Voice) -> String {
    let Some(license) = LICENSES.iter().find(|l| l.id == voice.license) else {
        return String::new();
    };
    if !license.attribution {
        return String::new();
    }
    let trained = if voice.source.trim().is_empty() {
        "the dataset named on its model card".to_string()
    } else if voice.source.starts_with("http") {
        format!("<{}>", voice.source)
    } else {
        voice.source.clone()
    };
    let mut line = format!(
        "Voice \"{}\" ({}), trained on {trained}. Licensed under {} ({}).",
        voice.name, voice.language, license.name, license.url
    );
    if license.share_alike {
        line.push_str(" Adapted material that you share must carry the same license.");
    }
    line
}

/// The credits of some voices, as text for an about page
pub fn credits(voices: &[&Voice]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut free = Vec::new();
    let mut warned = Vec::new();
    for voice in voices {
        let line = credit_line(voice);
        if !voice.commercial() {
            warned.push(voice.warning());
        } else if line.is_empty() {
            free.push(format!("{} ({})", voice.name, voice.license));
        } else if !lines.contains(&format!("- {line}")) {
            lines.push(format!("- {line}"));
        }
    }
    let mut out = String::new();
    if !lines.is_empty() {
        out.push_str("Voices\n\n");
        out.push_str(&lines.join("\n"));
        out.push('\n');
    }
    if !free.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("No credit is required for {}.\n", free.join(", ")));
    }
    for warning in warned {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("Warning: {warning}\n"));
    }
    out
}

/// The folder of the installed voices
pub fn voices_dir() -> PathBuf {
    home::voices(&home::home())
}

fn base_url(catalog: &Catalog) -> String {
    if catalog.base_url.ends_with('/') {
        catalog.base_url.clone()
    } else {
        format!("{}/", catalog.base_url)
    }
}

/// The model file of a voice
pub fn model_file(voice: &Voice) -> PathBuf {
    if voice.engine == "kokoro" {
        return voices_dir().join("kokoro").join(voice.model.name());
    }
    voices_dir().join(&voice.id).join(format!("{}.onnx", voice.id))
}

/// The config file of a voice, or the voice pack of Kokoro
pub fn config_file(voice: &Voice) -> PathBuf {
    if voice.engine == "kokoro" {
        return voices_dir().join("kokoro").join(voice.config.name());
    }
    voices_dir().join(&voice.id).join(format!("{}.onnx.json", voice.id))
}

fn has(path: &Path, size: u64) -> bool {
    std::fs::metadata(path).map(|m| m.is_file() && m.len() == size).unwrap_or(false)
}

/// Whether a voice is installed: both files there, at their size
pub fn is_installed(voice: &Voice) -> bool {
    has(&model_file(voice), voice.model.size) && has(&config_file(voice), voice.config.size)
}

/// Download a voice and check it
pub fn install(voice: &Voice, progress: &mut dyn FnMut(u64, u64)) -> Result<()> {
    let base = base_url(catalog()?);
    crate::download::download_checked(
        &voice.config.url(&base),
        &config_file(voice),
        voice.config.size,
        voice.config.algorithm,
        &voice.config.digest,
        &mut |_, _| {},
    )?;
    crate::download::download_checked(
        &voice.model.url(&base),
        &model_file(voice),
        voice.model.size,
        voice.model.algorithm,
        &voice.model.digest,
        progress,
    )
}

fn delete_tree(dir: &Path, what: &str) -> Result<bool> {
    if !dir.is_dir() {
        return Ok(false);
    }
    std::fs::remove_dir_all(dir)
        .map(|_| true)
        .map_err(|e| AudioError::new(IO, format!("Could not remove {what}: {e}")))
}

/// Delete an installed voice; false when it was not installed
pub fn remove(voice: &Voice) -> Result<bool> {
    let dir = voices_dir().join(if voice.engine == "kokoro" { "kokoro" } else { voice.id.as_str() });
    delete_tree(&dir, &format!("voice [{}]", voice.id))
}

/// A jar of the speech engine
pub struct Artifact {
    /// The file name
    pub file: String,
    /// Where to download it
    pub url: String,
    /// Its SHA-1
    pub sha1: String,
    /// Its size
    pub size: u64,
}

/// The speech engine: its folder and jars
pub struct Engine {
    /// The folder of this engine version
    pub dir: PathBuf,
    /// The jars
    pub artifacts: Vec<Artifact>,
}

/// The speech engine of the module, under the home
pub fn engine() -> Result<Engine> {
    let root: Json = serde_json::from_str(include_str!("../../src/main/resources/engine.json")).map_err(|e| {
        AudioError::new(INTERNAL, format!("The engine list (engine.json) is broken: {e}"))
    })?;
    let artifacts = root
        .get("artifacts")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|a| Artifact {
            file: format!("{}-{}.jar", text(a, "artifact"), text(a, "version")),
            url: text(a, "url"),
            sha1: text(a, "sha1"),
            size: number(a, "size"),
        })
        .collect();
    Ok(Engine {
        dir: home::engine(&home::home()).join(text(&root, "engine")),
        artifacts,
    })
}

impl Engine {
    /// The bytes to download
    pub fn download_size(&self) -> u64 {
        self.artifacts.iter().map(|a| a.size).sum()
    }

    /// Whether every jar is there at its size
    pub fn is_installed(&self) -> bool {
        self.artifacts.iter().all(|a| has(&self.dir.join(&a.file), a.size))
    }

    /// Download the jars, for the JVM backend: MatchBox cannot run them
    pub fn install(&self, progress: &mut dyn FnMut(&str, u64, u64)) -> Result<()> {
        for a in &self.artifacts {
            crate::download::download_checked(&a.url, &self.dir.join(&a.file), a.size, "SHA-1", &a.sha1, &mut |done, total| {
                progress(&a.file, done, total)
            })?;
        }
        Ok(())
    }

    /// Delete the engine; false when it was not installed
    pub fn remove(&self) -> Result<bool> {
        delete_tree(&self.dir, "the engine")
    }
}

/// The error for speaking, which needs the Java speech engine
pub fn engine_is_jvm_only<T>(function: &str) -> Result<T> {
    crate::error::jvm_only(
        function,
        "the speech engine is a set of Java libraries (Piper and Kokoro through ONNX Runtime for Java), so text to speech runs on the BoxLang JVM only. Make the speech there and ship it as audio files",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_loads_and_finds() {
        let c = catalog().unwrap();
        assert!(c.voices.len() > 40);
        assert!(!c.excluded.is_empty());
        assert_eq!(c.find("kokoro:alloy").unwrap().engine, "kokoro");
        assert!(c.find("nobody").is_err());
        assert!(engine().unwrap().download_size() > 0);
    }
}
