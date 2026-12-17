---
title: MatchBox and native binaries
order: 17
summary: Run the same bx-audio code on MatchBox, with no JVM, interpreted or compiled into one native program.
---

[MatchBox](https://github.com/ortus-boxlang/matchbox) runs BoxLang without a JVM. The bx-audio package carries a native plugin next to its jar, so the same script runs on the BoxLang JVM and on MatchBox, and can be compiled into one program that needs nothing installed. A terminal game with music and sound effects is a good fit: one small binary, real time sound, no Java.

```bash
# Run a script with MatchBox
matchbox --module path/to/bx-audio script.bxs

# Or compile it into one program, with the plugin inside
matchbox --target native --module path/to/bx-audio --output game script.bxs
./game
```

## What works

Every function and every member function, with the same arguments, defaults and errors as on the JVM, except text to speech:

`audioAdd`, `audioAutomate`, `audioBeats`, `audioBpm`, `audioChannels`, `audioChorus`, `audioCompress`, `audioConcat`, `audioConvolve`, `audioCredits`, `audioCurve`, `audioCurveAt`, `audioDecode`, `audioDelay`, `audioDetectSilence`, `audioDrum`, `audioDuck`, `audioEncode`, `audioEnvelope`, `audioEq`, `audioFade`, `audioFfmpeg`, `audioFfmpegInstall`, `audioFft`, `audioFilter`, `audioFitTo`, `audioFreq`, `audioGain`, `audioHttpResponse`, `audioInfo`, `audioLfo`, `audioLicenses`, `audioLimit`, `audioLoad`, `audioLoopify`, `audioLoudness`, `audioMarkers`, `audioMaster`, `audioMix`, `audioMixer`, `audioModulate`, `audioMux`, `audioNoise`, `audioNormalize`, `audioNormalizeLoudness`, `audioNote`, `audioOsc`, `audioPan`, `audioPitch`, `audioPlay`, `audioPump`, `audioRender`, `audioResample`, `audioReverb`, `audioReverse`, `audioSampler`, `audioSaturate`, `audioSave`, `audioSilence`, `audioSpectrogram`, `audioSpectrogramImage`, `audioSpectrum`, `audioSpeechStatus`, `audioSprite`, `audioStorage`, `audioStorageClear`, `audioStretch`, `audioSubtitles`, `audioSweep`, `audioTags`, `audioTimeline`, `audioTrackGain`, `audioTrim`, `audioTrimSilence`, `audioVariations`, `audioVoiceInstall`, `audioVoiceRemove`, `audioVoices`, `audioWaveform`, `audioWaveformImage`, `videoInfo`.

Buffers, mixers, playbacks, timelines, samplers and curves have the same member functions, such as `mixer.play()`, `playback.fadeTo()` and `timeline.render()`.

A mixer keeps playing between calls, on its own thread, as on the JVM:

```boxlang
mixer = audioMixer( output = "speakers" )
music = mixer.play( audioRead( "music.wav" ), { loop: true, bus: "music", volume: 0.6 } )
// later, when something happens in the game
mixer.play( audioRead( "click.wav" ), { bus: "effects" } )
```

## What does not

| Function | On MatchBox |
| --- | --- |
| `audioSpeak`, `audioSpeakCues` | Fail with `bxaudio.notSupported`: the speech engine is a set of Java libraries. Make the speech on the JVM and ship it as audio files. Listing, installing and removing voices works. |
| AI agent tools | Not registered: they need the BoxLang AI module (bx-ai), which runs on the JVM. |

## Differences

- `onProgress` of `audioFfmpegInstall` and `audioVoiceInstall` is not called. The download works the same.
- MP3 files are written by the LAME library of the system, or by FFmpeg. They play the same as the JVM's, but their bytes differ.
- PNG pictures have the same pixels as on the JVM, with different compressed bytes.
- Sample values match the JVM within 1e-7.

The [native backend notes](https://github.com/ortus-boxlang/bx-audio/tree/development/native) explain how the plugin is built and tested.
