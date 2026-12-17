//! The audio buffer: one `Vec<f32>` of samples per channel, in the range -1.0 to 1.0, plus the sample rate. A port of the JVM
//! `AudioBuffer`.

use crate::error::{INVALID_ARGUMENT, Result, TOO_LARGE, UNSUPPORTED_FORMAT, err};
use crate::jfmt;

/// Upper bound for the channel count
pub const MAX_CHANNELS: usize = 32;
/// Smallest sample rate accepted, in Hz
pub const MIN_SAMPLE_RATE: i32 = 1000;
/// Largest sample rate accepted, in Hz
pub const MAX_SAMPLE_RATE: i32 = 768000;

/// An in-memory block of audio. All channels have the same number of frames.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioBuffer {
    samples: Vec<Vec<f32>>,
    rate: i32,
}

impl AudioBuffer {
    /// Wrap sample data. Samples that are not finite become 0.
    pub fn new(mut samples: Vec<Vec<f32>>, rate: i32) -> Result<Self> {
        validate_sample_rate(rate)?;
        if samples.is_empty() || samples.len() > MAX_CHANNELS {
            return err(
                INVALID_ARGUMENT,
                format!("An audio buffer needs between 1 and {MAX_CHANNELS} channels"),
            );
        }
        let frames = samples[0].len();
        if samples.iter().any(|c| c.len() != frames) {
            return err(
                INVALID_ARGUMENT,
                "All channels of an audio buffer must be present and have the same length",
            );
        }
        for channel in samples.iter_mut() {
            for s in channel.iter_mut() {
                if !s.is_finite() {
                    *s = 0.0;
                }
            }
        }
        Ok(AudioBuffer { samples, rate })
    }

    /// A mono buffer
    pub fn mono(samples: Vec<f32>, rate: i32) -> Result<Self> {
        Self::new(vec![samples], rate)
    }

    /// A buffer of silence
    pub fn silence(channels: i64, frames: i64, rate: i32) -> Result<Self> {
        if channels < 1 || channels > MAX_CHANNELS as i64 {
            return err(
                INVALID_ARGUMENT,
                format!("Channels must be between 1 and {MAX_CHANNELS} but was {channels}"),
            );
        }
        if frames < 0 {
            return err(
                UNSUPPORTED_FORMAT,
                format!("Frames cannot be negative but was {frames}"),
            );
        }
        Self::new(vec![vec![0.0; frames as usize]; channels as usize], rate)
    }

    /// A buffer of silence with a length in seconds
    pub fn silence_seconds(seconds: f64, channels: i64, rate: i32) -> Result<Self> {
        validate_sample_rate(rate)?;
        if !seconds.is_finite() || seconds < 0.0 {
            return err(
                INVALID_ARGUMENT,
                format!(
                    "Seconds must be a finite number of zero or more but was {}",
                    jfmt::d(seconds)
                ),
            );
        }
        let frames = jfmt::rint(seconds * rate as f64);
        if frames * (channels.max(1) as f64) > i32::MAX as f64 {
            return err(
                TOO_LARGE,
                format!(
                    "That much audio does not fit in memory: {} seconds on {channels} channels",
                    jfmt::d(seconds)
                ),
            );
        }
        Self::silence(channels, frames as i64, rate)
    }

    /// The number of channels
    pub fn channels(&self) -> usize {
        self.samples.len()
    }

    /// The number of frames (samples per channel)
    pub fn frames(&self) -> usize {
        self.samples[0].len()
    }

    /// The sample rate in Hz
    pub fn rate(&self) -> i32 {
        self.rate
    }

    /// The length in seconds
    pub fn duration(&self) -> f64 {
        self.frames() as f64 / self.rate as f64
    }

    /// The samples of one channel
    pub fn channel(&self, channel: usize) -> &[f32] {
        &self.samples[channel]
    }

    /// The samples of one channel, to change
    pub fn channel_mut(&mut self, channel: usize) -> &mut Vec<f32> {
        &mut self.samples[channel]
    }

    /// All channels
    pub fn data(&self) -> &[Vec<f32>] {
        &self.samples
    }

    /// The channels, taken out of the buffer
    pub fn into_data(self) -> Vec<Vec<f32>> {
        self.samples
    }

    /// The largest absolute sample value across all channels
    pub fn peak(&self) -> f32 {
        let mut peak = 0f32;
        for c in &self.samples {
            for &s in c {
                let a = s.abs();
                if a > peak {
                    peak = a;
                }
            }
        }
        peak
    }

    /// The root mean square level across all channels
    pub fn rms(&self) -> f64 {
        let count = self.channels() * self.frames();
        if count == 0 {
            return 0.0;
        }
        let mut sum = 0f64;
        for c in &self.samples {
            for &s in c {
                sum += s as f64 * s as f64;
            }
        }
        (sum / count as f64).sqrt()
    }

    /// How the JVM's `toString` describes the buffer
    pub fn describe(&self) -> String {
        format!(
            "AudioBuffer[{} ch, {} Hz, {} frames, {:.3} s]",
            self.channels(),
            self.rate,
            self.frames(),
            self.duration()
        )
    }
}

/// Check a sample rate is one a buffer can have
pub fn validate_sample_rate(rate: i32) -> Result<()> {
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&rate) {
        return err(
            INVALID_ARGUMENT,
            format!(
                "Sample rate must be between {MIN_SAMPLE_RATE} and {MAX_SAMPLE_RATE} Hz but was {rate}"
            ),
        );
    }
    Ok(())
}
