# bx-audio MatchBox backend

The published package is still **bx-audio**: one module, one zip, one version. The JVM jar and `ModuleConfig.bx` are unchanged. This folder holds a Rust plugin that [MatchBox](https://github.com/ortus-boxlang/matchbox) loads instead when the module runs without a JVM. It is listed under `matchbox.artifacts` in the packaged `box.json`, and the JVM module loader ignores that metadata.

## What it supports

All 83 functions of the module are registered on MatchBox, with the same names, arguments, defaults and error types as on the JVM. The objects they return (`AudioBuffer`, `Mixer`, `Playback`, `Timeline`, `Sampler`, `Curve`) are native objects with the same member functions:

| Object | Member functions |
| --- | --- |
| `AudioBuffer` | `getChannels`, `getFrames`, `getSampleRate`, `getDurationSeconds`, `getPeak`, `getRms`, `copy`, `channel`, `toString` |
| `Mixer` | `play`, `crossfade`, `setVolume`, `getVolume`, `stopAll`, `getActiveCount`, `render`, `waitUntilSilent`, `close`, `getSampleRate`, `getChannels`, `getOutput` |
| `Playback` | `isPlaying`, `isFinished`, `isPaused`, `getBus`, `getVolume`, `getPan`, `getPitch`, `getPosition`, `setVolume`, `setPan`, `setPitch`, `pause`, `resume`, `stop`, `fadeTo` |
| `Timeline` | `getBpm`, `getBeatsPerBar`, `getSampleRate`, `getChannels`, `getTrackNames`, `getDurationSeconds`, `beat`, `bar`, `add`, `setTrackGain`, `pump`, `duck`, `automate`, `render` |
| `Sampler` | `getChannels`, `getSampleRate`, `note` |
| `Curve` | `at` |

What works the same on both runtimes:

- Loading, saving and editing: WAV (8 to 32 bit PCM and float in; 16, 24 and 32 bit out), FLAC, MP3 decoding (Symphonia), and every other format through FFmpeg, as on the JVM
- Synthesis, noise, chords, sequences, samplers, timelines, modulation, automation curves and every effect
- Loudness (LUFS, true peak), normalizing and mastering, time stretch and pitch shift
- Analysis: silence, trimming, tempo and beats, FFT, spectrum, spectrogram, waveform points and the waveform and spectrogram pictures (SVG and PNG)
- Tags, covers and chapters of MP3 (ID3v2), FLAC (Vorbis comments) and WAV (LIST INFO, cue points)
- Markers, subtitles, sound sprites and `audioHttpResponse`
- The real time mixer: `audioMixer( output="null" )` runs on its own thread between calls, and `output="speakers"` plays through ALSA on Linux (loaded when a mixer first opens the speakers, so the plugin loads on servers without ALSA), Core Audio on macOS and WASAPI on Windows
- FFmpeg: found from the `ffmpeg` setting, `BX_AUDIO_FFMPEG`, the bx-audio home or the `PATH`, and installed with `audioFfmpegInstall()`
- The voice catalog: `audioVoices`, `audioLicenses`, `audioCredits`, `audioSpeechStatus`, `audioVoiceInstall`, `audioVoiceRemove`, `audioStorage`, `audioStorageClear`. Voices installed by MatchBox are used by the JVM, and the other way round, since both share the bx-audio home
- The module settings `home`, `autoInstall` and `ffmpeg`

### Numbers

Sample values match the JVM within 1e-7 (the largest difference seen in the contract and in comparison scripts was about 2e-8, from float rounding in a different order). Analysis results (silence ranges, tempo, FFT magnitudes, spectra, waveform points) matched to 4.3e-14. Random noise uses the same generator as `java.util.Random`, so a seeded noise gives the same samples. SVG pictures are byte for byte the same.

### Not available on MatchBox

| Function | Why |
| --- | --- |
| `audioSpeak`, `audioSpeakCues` | The speech engine is a set of Java libraries (Piper and Kokoro through ONNX Runtime for Java), so text to speech runs on the BoxLang JVM only. They fail with `bxaudio.notSupported`. Make the speech on the JVM and ship it as audio files. The voice catalog and voice downloads do work. |
| AI agent tools | They are registered in the tool registry of the BoxLang AI module (bx-ai), which does not run on MatchBox. `ModuleConfig.bx` registers them only when that registry exists, so nothing is registered and nothing fails. |

### Differences from the JVM

- `onProgress` of `audioFfmpegInstall` and `audioVoiceInstall` is accepted but not called: a MatchBox plugin has no way to call a BoxLang closure yet. The download itself works and is checked the same way.
- MP3 encoding uses the LAME library of the system, loaded at run time (`libmp3lame`), or FFmpeg when LAME is missing. The JVM uses jump3r. The MP3 files decode to the same length and play the same, but their bytes and sizes differ (for example 5014 against 5431 bytes for a quarter of a second at 128 kbps). Without LAME and FFmpeg, writing MP3 fails with an error that says what to install.
- PNG pictures have the same pixels, but the compressed bytes differ (a different zlib), so their hashes differ.
- MatchBox prints a double with fewer digits than the JVM (`1.16` where the JVM prints `1.1600000000000001`). The values are the same: only their text differs.
- The `bx-audio` command line (`Cli.bx`) has not been tried on MatchBox.
- On Linux, when ALSA finds no sound card, ALSA itself prints a few lines to standard error before `output="speakers"` fails with its error.

## Build

`native/Cargo.toml` takes `matchbox-plugin-sdk` straight from GitHub, pinned to a commit, because the SDK is not on crates.io:

```toml
matchbox-plugin-sdk = { git = "https://github.com/ortus-boxlang/matchbox", rev = "c0ac3359677a" }
```

This is an author side dependency only: consumers install the prebuilt zip and compile nothing.

Build the package with the native plugin added (`zipModuleStructure` runs after `build`, so the jar has its BIF service file):

```bash
./gradlew downloadBoxLang
./gradlew build -x test -PmatchboxTargets=x86_64-unknown-linux-gnu
# Or add a target to an already built package
java -jar src/test/resources/libs/boxlang-1.18.0-snapshot.jar native/package.bxs build/module x86_64-unknown-linux-gnu
```

`native/package.bxs`, a BoxLang script, runs `cargo build --release`, copies the library into `build/module/native/<target>/` and records its path and SHA-256 in `build/module/box.json`. Several targets can be given, separated by commas; you supply the cross compilation toolchains. `MATCHBOX_GLIBC=2.28` builds a Linux target against that glibc with cargo-zigbuild. CI builds `x86_64-unknown-linux-gnu` against glibc 2.28 for releases.

## Tests

One script, `native/audio-contract.bxs`, runs on every runtime. It synthesizes, edits, saves and reads audio, renders timelines and mixers, analyses, draws, tags and checks the errors, with its numbers fixed from the JVM.

```bash
cargo test --release --manifest-path native/Cargo.toml

# MatchBox, interpreted. Options go before the script.
matchbox --module build/module native/audio-contract.bxs

# MatchBox, native binary: the plugin is embedded, so it runs anywhere
matchbox --target native --module build/module --output audio-app native/audio-contract.bxs
./audio-app

# JVM: a complete BoxLang runtime jar, such as the one from ./gradlew downloadBoxLang
java -cp src/test/resources/libs/boxlang-1.18.0-snapshot.jar native/AudioContract.java build/module native/audio-contract.bxs
```

The JVM harness uses an isolated runtime home and loads this package before running the script.

## For MatchBox maintainers

What the port needed from the plugin SDK that it does not have yet:

- **Member only functions.** Member functions are registered as global functions with dotted names (`bxaudio.mixer.play`) and mapped from the object. A flag in the function metadata to keep them out of the global scope would need a host change, since the function JSON is read with `deny_unknown_fields`.
- **Calling a closure.** There is no capability to call a BoxLang closure or function value from a plugin, so progress callbacks cannot be called.
- **Errors are sticky.** A failed host operation leaves an error on the call context, so a plugin can never probe (try a conversion and fall back). The plugin checks types first instead.
- **Threads.** The host may only be called from the thread of the call. The mixer thread works only on its own data and never calls the host.
