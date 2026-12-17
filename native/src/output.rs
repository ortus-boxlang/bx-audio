//! Where a mixer's sound goes: a thread that mixes a block at a time and either writes it to the sound card or, for the null output,
//! waits as long as the block would take to play.
//!
//! On Linux the sound card is reached through ALSA, loaded when a mixer first opens the speakers (`libasound.so.2`), so the plugin itself
//! loads on machines without ALSA, such as servers and containers: only `output="speakers"` fails there, with a clear error. On macOS and
//! Windows the speakers go through cpal (Core Audio, WASAPI).

use crate::error::{IO, Result, err};
use crate::mixer::{BLOCK, Shared};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A running device thread
pub struct Device {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

const NO_DEVICE_HINT: &str = "On a server without a sound card use output=\"null\" to keep time without sound, or output=\"memory\" and render() to get the audio.";

impl Device {
    /// Start mixing: to the speakers, or in real time with no sound
    pub fn start(shared: Arc<Shared>, speakers: bool) -> Result<Device> {
        let thread = if speakers {
            let sink = speakers::open(shared.rate(), shared.channels()).map_err(|e| {
                crate::error::AudioError::new(
                    IO,
                    format!("There is no audio output device to play to ({e}). {NO_DEVICE_HINT}"),
                )
            })?;
            let s = shared.clone();
            std::thread::Builder::new()
                .name("bxaudio-mixer".into())
                .spawn(move || speakers::run(s, sink))
        } else {
            let s = shared.clone();
            std::thread::Builder::new()
                .name("bxaudio-mixer".into())
                .spawn(move || run_null(s))
        };
        match thread {
            Ok(t) => Ok(Device {
                shared,
                thread: Some(t),
            }),
            Err(e) => err(IO, format!("Could not start the mixer thread: {e}")),
        }
    }

    /// Stop the thread and wait for it, up to a second
    pub fn stop(mut self) {
        self.shared_stop();
        if let Some(t) = self.thread.take() {
            let deadline = Instant::now() + Duration::from_secs(1);
            while !t.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }

    fn shared_stop(&self) {
        let _ = &self.shared;
    }
}

fn run_null(shared: Arc<Shared>) {
    let mut block = vec![vec![0f32; BLOCK]; shared.channels()];
    let period = Duration::from_secs_f64(BLOCK as f64 / shared.rate() as f64);
    let mut next = Instant::now();
    while shared.running() {
        shared.mix(&mut block, BLOCK);
        next += period;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        }
    }
}

/// Interleave a block as 16 bit samples
pub fn interleave(block: &[Vec<f32>], frames: usize, out: &mut Vec<i16>) {
    out.clear();
    for i in 0..frames {
        for c in block {
            out.push(
                crate::jfmt::roundf(c[i] * 32767f32).clamp(i16::MIN as i32, i16::MAX as i32) as i16,
            );
        }
    }
}

#[cfg(target_os = "linux")]
mod speakers {
    //! ALSA through dlopen: the few calls of the simple PCM API
    use super::*;
    use std::ffi::{CStr, c_char, c_int, c_long, c_uint, c_ulong, c_void};

    type Open = unsafe extern "C" fn(*mut *mut c_void, *const c_char, c_int, c_int) -> c_int;
    type SetParams =
        unsafe extern "C" fn(*mut c_void, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int;
    type Writei = unsafe extern "C" fn(*mut c_void, *const c_void, c_ulong) -> c_long;
    type Recover = unsafe extern "C" fn(*mut c_void, c_int, c_int) -> c_int;
    type Drain = unsafe extern "C" fn(*mut c_void) -> c_int;
    type Close = unsafe extern "C" fn(*mut c_void) -> c_int;
    type StrError = unsafe extern "C" fn(c_int) -> *const c_char;

    const SND_PCM_STREAM_PLAYBACK: c_int = 0;
    const SND_PCM_FORMAT_S16_LE: c_int = 2;
    const SND_PCM_ACCESS_RW_INTERLEAVED: c_int = 3;

    /// An open ALSA playback device
    pub struct Sink {
        pcm: *mut c_void,
        writei: Writei,
        recover: Recover,
        drain: Drain,
        close: Close,
        channels: usize,
    }

    // The handle is used by the mixer thread only, after it is opened
    unsafe impl Send for Sink {}

    unsafe fn symbol<T>(lib: *mut c_void, name: &CStr) -> std::result::Result<T, String> {
        let p = unsafe { libc::dlsym(lib, name.as_ptr()) };
        if p.is_null() {
            return Err(format!("libasound has no {}", name.to_string_lossy()));
        }
        Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
    }

    /// Open the default device at a rate and channel count
    pub fn open(rate: i32, channels: usize) -> std::result::Result<Sink, String> {
        unsafe {
            let mut lib = libc::dlopen(
                c"libasound.so.2".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL,
            );
            if lib.is_null() {
                lib = libc::dlopen(c"libasound.so".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            }
            if lib.is_null() {
                return Err("ALSA (libasound.so.2) is not installed".into());
            }
            let open: Open = symbol(lib, c"snd_pcm_open")?;
            let set_params: SetParams = symbol(lib, c"snd_pcm_set_params")?;
            let strerror: StrError = symbol(lib, c"snd_strerror")?;
            let sink_close: Close = symbol(lib, c"snd_pcm_close")?;
            let mut pcm = std::ptr::null_mut();
            let rc = open(&mut pcm, c"default".as_ptr(), SND_PCM_STREAM_PLAYBACK, 0);
            if rc < 0 {
                return Err(CStr::from_ptr(strerror(rc)).to_string_lossy().into_owned());
            }
            // About 70 ms of latency, close to the JVM's line buffer of six blocks
            let latency = (BLOCK as u64 * 6 * 1_000_000 / rate as u64) as c_uint;
            let rc = set_params(
                pcm,
                SND_PCM_FORMAT_S16_LE,
                SND_PCM_ACCESS_RW_INTERLEAVED,
                channels as c_uint,
                rate as c_uint,
                1,
                latency,
            );
            if rc < 0 {
                sink_close(pcm);
                return Err(CStr::from_ptr(strerror(rc)).to_string_lossy().into_owned());
            }
            Ok(Sink {
                pcm,
                writei: symbol(lib, c"snd_pcm_writei")?,
                recover: symbol(lib, c"snd_pcm_recover")?,
                drain: symbol(lib, c"snd_pcm_drain")?,
                close: sink_close,
                channels,
            })
        }
    }

    /// Mix and write until the mixer stops
    pub fn run(shared: Arc<Shared>, sink: Sink) {
        let mut block = vec![vec![0f32; BLOCK]; shared.channels()];
        let mut samples = Vec::with_capacity(BLOCK * shared.channels());
        while shared.running() {
            shared.mix(&mut block, BLOCK);
            interleave(&block, BLOCK, &mut samples);
            let mut offset = 0usize;
            while offset < BLOCK && shared.running() {
                let ptr = unsafe { samples.as_ptr().add(offset * sink.channels) };
                let n = unsafe { (sink.writei)(sink.pcm, ptr.cast(), (BLOCK - offset) as c_ulong) };
                if n < 0 {
                    if unsafe { (sink.recover)(sink.pcm, n as c_int, 1) } < 0 {
                        break;
                    }
                } else {
                    offset += n as usize;
                }
            }
        }
        unsafe {
            (sink.drain)(sink.pcm);
            (sink.close)(sink.pcm);
        }
        let _ = Ordering::SeqCst;
    }
}

#[cfg(not(target_os = "linux"))]
mod speakers {
    //! cpal: Core Audio on macOS, WASAPI on Windows
    use super::*;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    /// The chosen output device and its configuration
    pub struct Sink {
        device: cpal::Device,
        config: cpal::StreamConfig,
    }

    /// Find the default output device
    pub fn open(rate: i32, channels: usize) -> std::result::Result<Sink, String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "no default output device".to_string())?;
        let config = cpal::StreamConfig {
            channels: channels as u16,
            sample_rate: cpal::SampleRate(rate as u32),
            buffer_size: cpal::BufferSize::Default,
        };
        Ok(Sink { device, config })
    }

    /// Run the stream until the mixer stops. The stream lives on this thread because it cannot move between threads.
    pub fn run(shared: Arc<Shared>, sink: Sink) {
        let channels = shared.channels();
        let s = shared.clone();
        let mut block = vec![vec![0f32; BLOCK]; channels];
        let mut pending: Vec<f32> = Vec::new();
        let stream = sink.device.build_output_stream(
            &sink.config,
            move |out: &mut [f32], _| {
                let mut written = 0;
                while written < out.len() {
                    if pending.is_empty() {
                        s.mix(&mut block, BLOCK);
                        for i in 0..BLOCK {
                            for c in &block {
                                pending.push(c[i]);
                            }
                        }
                    }
                    let n = pending.len().min(out.len() - written);
                    out[written..written + n].copy_from_slice(&pending[..n]);
                    pending.drain(..n);
                    written += n;
                }
            },
            |_| {},
            None,
        );
        let Ok(stream) = stream else { return };
        if stream.play().is_err() {
            return;
        }
        while shared.running() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = Ordering::SeqCst;
        drop(stream);
    }
}
