//! A radix 2 FFT, a port of `Fft.java`, so spectra match the JVM

use crate::error::{Result, invalid};
use std::f64::consts::PI;

/// A transform of one power of two size
pub struct Fft {
    size: usize,
    cos: Vec<f64>,
    sin: Vec<f64>,
    reverse: Vec<usize>,
}

impl Fft {
    /// A transform of `size` points
    pub fn new(size: usize) -> Result<Fft> {
        if size < 2 || !size.is_power_of_two() {
            return invalid(format!(
                "The FFT size must be a power of two, at least 2, but was {size}"
            ));
        }
        let cos = (0..size / 2)
            .map(|i| (2.0 * PI * i as f64 / size as f64).cos())
            .collect();
        let sin = (0..size / 2)
            .map(|i| -(2.0 * PI * i as f64 / size as f64).sin())
            .collect();
        let bits = size.trailing_zeros();
        let reverse = (0..size)
            .map(|i| ((i as u32).reverse_bits() >> (32 - bits)) as usize)
            .collect();
        Ok(Fft {
            size,
            cos,
            sin,
            reverse,
        })
    }

    /// The number of points
    pub fn size(&self) -> usize {
        self.size
    }

    /// Transform in place
    pub fn forward(&self, re: &mut [f64], im: &mut [f64]) {
        for i in 0..self.size {
            let j = self.reverse[i];
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= self.size {
            let half = len / 2;
            let step = self.size / len;
            let mut start = 0;
            while start < self.size {
                for k in 0..half {
                    let wr = self.cos[k * step];
                    let wi = self.sin[k * step];
                    let a = start + k;
                    let b = a + half;
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
                start += len;
            }
            len <<= 1;
        }
    }

    /// Amplitudes of the bins 0 to size/2 of the samples from `offset`, windowed and scaled so a full scale sine reads 1
    pub fn magnitudes(&self, samples: &[f32], offset: i64, window: Option<&[f64]>) -> Vec<f64> {
        let mut re = vec![0.0; self.size];
        let mut im = vec![0.0; self.size];
        let mut sum = 0.0;
        for i in 0..self.size {
            let index = offset + i as i64;
            let w = window.map(|w| w[i]).unwrap_or(1.0);
            re[i] = if index >= 0 && (index as usize) < samples.len() {
                samples[index as usize] as f64 * w
            } else {
                0.0
            };
            sum += w;
        }
        self.forward(&mut re, &mut im);
        (0..=self.size / 2)
            .map(|i| 2.0 * re[i].hypot(im[i]) / sum)
            .collect()
    }
}

/// A Hann window
pub fn hann(size: usize) -> Vec<f64> {
    (0..size)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / size as f64).cos())
        .collect()
}

/// The smallest power of two of at least `n`, and at least 2
pub fn next_power_of_two(n: usize) -> usize {
    let mut p = 2;
    while p < n {
        p <<= 1;
    }
    p
}
