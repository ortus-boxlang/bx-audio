//! The MatchBox (native) backend of bx-audio: the same functions as the JVM module, as a MatchBox plugin.
#![allow(clippy::needless_range_loop)]

pub mod analysis;
pub mod bifs;
pub mod buffer;
pub mod codec;
pub mod curve;
pub mod download;
pub mod dsp;
pub mod effects;
pub mod error;
pub mod ffmpeg;
pub mod fft;
pub mod home;
pub mod image;
pub mod host;
pub mod jfmt;
pub mod jrandom;
pub mod loudness;
pub mod markers;
pub mod mixer;
pub mod modulation;
pub mod output;
pub mod sampler;
pub mod storage;
pub mod stretch;
pub mod synth;
pub mod tags;
pub mod timeline;
pub mod voices;
pub mod web;

use matchbox_plugin_sdk::*;

/// Turn a compact signature such as `audioOsc(shape!, freq!, sampleRate=44100, partials)` into the registration JSON: `!` marks a
/// required argument, `=` gives a default (a number, `true`, `false` or a quoted string), and a bare name defaults to null.
pub fn signature_json(signature: &str) -> String {
    let open = signature.find('(').expect("signature needs (");
    let name = signature[..open].trim();
    let inner = signature[open + 1..signature.rfind(')').expect("signature needs )")].trim();
    let mut args = Vec::new();
    if !inner.is_empty() {
        for part in split_arguments(inner) {
            let part = part.trim();
            let (arg, json) = if let Some(arg) = part.strip_suffix('!') {
                (
                    arg.trim(),
                    format!(r#"{{"name":"{}","required":true}}"#, arg.trim()),
                )
            } else if let Some((arg, default)) = part.split_once('=') {
                let default = default.trim();
                let value = if default.starts_with('"') {
                    default.to_string()
                } else {
                    default.to_string()
                };
                (
                    arg.trim(),
                    format!(
                        r#"{{"name":"{}","required":false,"default":{}}}"#,
                        arg.trim(),
                        value
                    ),
                )
            } else {
                (
                    part,
                    format!(r#"{{"name":"{part}","required":false,"default":null}}"#),
                )
            };
            let _ = arg;
            args.push(json);
        }
    }
    format!(r#"{{"name":"{name}","arguments":[{}]}}"#, args.join(","))
}

fn split_arguments(inner: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in inner.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                current.push(c);
            }
            ',' if !quoted => parts.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current);
    }
    parts
}

/// The plugin entry point: ask for the capabilities and register every function
///
/// # Safety
/// Called by MatchBox with its host table and registration context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn matchbox_plugin_init_v1(host: *const HostV1, ctx: Context) -> i32 {
    let result = std::panic::catch_unwind(|| unsafe {
        if let Err(status) = require_values(host, ctx) {
            return status;
        }
        let apis = (|| {
            Ok::<_, i32>(host::Apis {
                types: require_types(host, ctx)?,
                collections: require_collections(host, ctx)?,
                bytes: require_bytes(host, ctx)?,
                integers: require_integers(host, ctx)?,
                errors: require_errors(host, ctx)?,
                structs: require_structs(host, ctx)?,
                paths: require_paths(host, ctx)?,
                settings: {
                    let p = ((*host).capability)(Text::new(SETTINGS_V1));
                    if p.is_null() {
                        None
                    } else {
                        Some(&*p.cast::<SettingsV1>())
                    }
                },
            })
        })();
        let apis = match apis {
            Ok(a) => a,
            Err(status) => return status,
        };
        let _ = host::APIS.set(apis);
        for (signature, invoke) in bifs::table() {
            let json = signature_json(signature);
            if ((*host).register)(ctx, Text::new(&json), invoke) != 0 {
                return 1;
            }
        }
        0
    });
    result.unwrap_or(1)
}

#[cfg(test)]
mod tests {
    #[test]
    fn signatures_become_json() {
        assert_eq!(
            super::signature_json(r#"audioFade(audio!, fadeIn=0, curve="linear", tail)"#),
            r#"{"name":"audioFade","arguments":[{"name":"audio","required":true},{"name":"fadeIn","required":false,"default":0},{"name":"curve","required":false,"default":"linear"},{"name":"tail","required":false,"default":null}]}"#
        );
    }
}
