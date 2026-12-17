//! FLAC reading and writing, a port of the JVM `FlacCodec`: fixed predictors with Rice coded residuals and stereo decorrelation out,
//! every standard stream in (fixed and LPC subframes, wasted bits, the escape code).

use crate::buffer::AudioBuffer;
use crate::codec::wav::Quantizer;
use crate::error::{AudioError, CORRUPT_AUDIO, Result, TOO_LARGE, UNSUPPORTED_FORMAT, err};
use md5::{Digest, Md5};

const BLOCK_SIZE: usize = 4096;

/// Whether the bytes start with the FLAC marker
pub fn looks_like_flac(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && &bytes[0..4] == b"fLaC"
}

/// Encode at 16 or 24 bits
pub fn encode(audio: &AudioBuffer, bit_depth: u32) -> Result<Vec<u8>> {
    if bit_depth != 16 && bit_depth != 24 {
        return err(
            UNSUPPORTED_FORMAT,
            format!("FLAC output supports 16 or 24 bits but bitDepth was {bit_depth}"),
        );
    }
    let channels = audio.channels();
    if channels > 8 {
        return err(
            UNSUPPORTED_FORMAT,
            format!("FLAC holds at most 8 channels but the audio has {channels}"),
        );
    }
    if audio.rate() > 655350 {
        return err(
            UNSUPPORTED_FORMAT,
            format!(
                "FLAC holds sample rates up to 655350 Hz but the audio has {}",
                audio.rate()
            ),
        );
    }
    let frames = audio.frames();
    let mut quantizer = Quantizer::new(audio, bit_depth);
    let mut pcm = vec![vec![0i32; frames]; channels];
    for (ch, row) in pcm.iter_mut().enumerate() {
        for (i, v) in row.iter_mut().enumerate() {
            *v = quantizer.next(audio.channel(ch)[i]);
        }
    }
    let bytes_per_sample = bit_depth as usize / 8;
    let mut md5 = Md5::new();
    let mut chunk = Vec::with_capacity(4096 * channels * bytes_per_sample);
    let mut start = 0;
    while start < frames {
        let count = 4096.min(frames - start);
        chunk.clear();
        for i in 0..count {
            for row in &pcm {
                for b in 0..bytes_per_sample {
                    chunk.push((row[start + i] >> (8 * b)) as u8);
                }
            }
        }
        md5.update(&chunk);
        start += 4096;
    }
    let mut body = Vec::new();
    let (mut min_frame, mut max_frame, mut min_block, mut max_block) =
        (usize::MAX, 0usize, usize::MAX, 0usize);
    let mut number = 0u64;
    let mut start = 0;
    while start < frames {
        let size = BLOCK_SIZE.min(frames - start);
        let frame = encode_frame(&pcm, start, size, bit_depth, number);
        body.extend_from_slice(&frame);
        min_frame = min_frame.min(frame.len());
        max_frame = max_frame.max(frame.len());
        min_block = min_block.min(size);
        max_block = max_block.max(size);
        start += BLOCK_SIZE;
        number += 1;
    }
    if number == 0 {
        min_frame = 0;
        min_block = 0;
    }
    let mut head = BitWriter::default();
    head.bytes(b"fLaC");
    head.bits(1, 1);
    head.bits(0, 7);
    head.bits(34, 24);
    let block_min = if number == 0 {
        BLOCK_SIZE
    } else {
        16.max(if min_block == max_block {
            min_block
        } else {
            BLOCK_SIZE
        })
    };
    let block_max = if number == 0 {
        BLOCK_SIZE
    } else {
        16.max(max_block)
    };
    head.bits(block_min as u64, 16);
    head.bits(block_max as u64, 16);
    head.bits(min_frame as u64, 24);
    head.bits(max_frame as u64, 24);
    head.bits(audio.rate() as u64, 20);
    head.bits(channels as u64 - 1, 3);
    head.bits(bit_depth as u64 - 1, 5);
    head.bits(frames as u64, 36);
    head.bytes(&md5.finalize());
    let mut all = head.out;
    all.extend_from_slice(&body);
    Ok(all)
}

fn encode_frame(pcm: &[Vec<i32>], start: usize, size: usize, bps: u32, number: u64) -> Vec<u8> {
    let channels = pcm.len();
    let mut signals: Vec<Vec<i64>> = pcm
        .iter()
        .map(|row| row[start..start + size].iter().map(|&v| v as i64).collect())
        .collect();
    let mut sample_bits = vec![bps; channels];
    let mut assignment = channels as u64 - 1;
    if channels == 2 {
        let l = signals[0].clone();
        let r = signals[1].clone();
        let mid: Vec<i64> = l.iter().zip(&r).map(|(a, b)| (a + b) >> 1).collect();
        let side: Vec<i64> = l.iter().zip(&r).map(|(a, b)| a - b).collect();
        let (cl, cr, cm, cs) = (cost(&l), cost(&r), cost(&mid), cost(&side));
        let mut best = cl + cr;
        if cl + cs < best {
            best = cl + cs;
            assignment = 8;
            signals = vec![l.clone(), side.clone()];
            sample_bits = vec![bps, bps + 1];
        }
        if cs + cr < best {
            best = cs + cr;
            assignment = 9;
            signals = vec![side.clone(), r.clone()];
            sample_bits = vec![bps + 1, bps];
        }
        if cm + cs < best {
            assignment = 10;
            signals = vec![mid, side];
            sample_bits = vec![bps, bps + 1];
        }
    }
    let mut w = BitWriter::default();
    w.bits(0xFFF8, 16);
    let block_code = if size == BLOCK_SIZE {
        12
    } else if size <= 256 {
        6
    } else {
        7
    };
    w.bits(block_code, 4);
    w.bits(0, 4);
    w.bits(assignment, 4);
    w.bits(if bps == 16 { 4 } else { 6 }, 3);
    w.bits(0, 1);
    w.utf8(number);
    if block_code == 6 {
        w.bits(size as u64 - 1, 8);
    } else if block_code == 7 {
        w.bits(size as u64 - 1, 16);
    }
    let c8 = crc8(&w.out);
    w.bits(c8 as u64, 8);
    for (x, &b) in signals.iter().zip(&sample_bits) {
        subframe(&mut w, x, b);
    }
    w.align();
    let c16 = crc16(&w.out);
    w.bits(c16 as u64, 16);
    w.out
}

fn cost(x: &[i64]) -> i64 {
    let mut sum = 0i64;
    for i in 2..x.len() {
        sum += (x[i] - 2 * x[i - 1] + x[i - 2]).abs();
    }
    sum
}

fn subframe(w: &mut BitWriter, x: &[i64], bps: u32) {
    let n = x.len();
    let constant = x.iter().all(|&v| v == x[0]);
    if constant && n > 0 {
        w.bits(0, 1);
        w.bits(0, 6);
        w.bits(0, 1);
        w.signed(x[0], bps);
        return;
    }
    let mut best_bits = 8i64 + n as i64 * bps as i64;
    let mut best: Option<(usize, Vec<i64>, Plan)> = None;
    let mut order = 0;
    while order <= 4 && order < n {
        let res = residual(x, order);
        let plan = rice_plan(&res, order, n);
        let bits = 8 + order as i64 * bps as i64 + 2 + 4 + plan.bits;
        if bits < best_bits {
            best_bits = bits;
            best = Some((order, res, plan));
        }
        order += 1;
    }
    let Some((order, res, plan)) = best else {
        w.bits(0, 1);
        w.bits(1, 6);
        w.bits(0, 1);
        for &v in x {
            w.signed(v, bps);
        }
        return;
    };
    w.bits(0, 1);
    w.bits(8 + order as u64, 6);
    w.bits(0, 1);
    for &v in &x[..order] {
        w.signed(v, bps);
    }
    let ks = &plan.ks;
    let wide = ks[1..].iter().any(|&k| k > 14);
    w.bits(if wide { 1 } else { 0 }, 2);
    let partition_order = ks[0];
    w.bits(partition_order as u64, 4);
    let parts = 1usize << partition_order;
    let mut cursor = 0;
    for p in 0..parts {
        let count = (n >> partition_order) - if p == 0 { order } else { 0 };
        let k = ks[1 + p];
        w.bits(k as u64, if wide { 5 } else { 4 });
        for i in 0..count {
            let u = zigzag(res[cursor + i]);
            w.unary(u >> k);
            w.bits(u & ((1u64 << k) - 1), k);
        }
        cursor += count;
    }
}

fn residual(x: &[i64], order: usize) -> Vec<i64> {
    (order..x.len())
        .map(|i| {
            let prediction = match order {
                0 => 0,
                1 => x[i - 1],
                2 => 2 * x[i - 1] - x[i - 2],
                3 => 3 * x[i - 1] - 3 * x[i - 2] + x[i - 3],
                _ => 4 * x[i - 1] - 6 * x[i - 2] + 4 * x[i - 3] - x[i - 4],
            };
            x[i] - prediction
        })
        .collect()
}

struct Plan {
    bits: i64,
    ks: Vec<u32>,
}

fn rice_plan(res: &[i64], order: usize, block: usize) -> Plan {
    let mut best: Option<Plan> = None;
    for p in 0..=8u32 {
        let parts = 1usize << p;
        if block % parts != 0 || (block >> p) <= order {
            break;
        }
        let mut ks = vec![0u32; 1 + parts];
        ks[0] = p;
        let mut bits = 0i64;
        let mut cursor = 0;
        for part in 0..parts {
            let count = (block >> p) - if part == 0 { order } else { 0 };
            let mut sum = 0f64;
            for i in 0..count {
                sum += zigzag(res[cursor + i]) as f64;
            }
            let guess = if count == 0 {
                0
            } else {
                0f64.max((1f64.max(sum / count as f64)).ln() / 2f64.ln())
                    .floor() as i64
            };
            let mut best_k = 0u32;
            let mut best_part = i64::MAX;
            let lo = 0i64.max(guess.min(30) - 1);
            let hi = 30i64.min(guess + 1);
            let mut k = lo;
            while k <= hi {
                let mut part_bits = 0i64;
                for i in 0..count {
                    part_bits += (zigzag(res[cursor + i]) >> k) as i64 + 1 + k;
                }
                if part_bits < best_part {
                    best_part = part_bits;
                    best_k = k as u32;
                }
                k += 1;
            }
            ks[1 + part] = best_k;
            bits += best_part + 4;
            cursor += count;
        }
        if best.as_ref().is_none_or(|b| bits < b.bits) {
            best = Some(Plan { bits, ks });
        }
    }
    best.unwrap_or(Plan {
        bits: i64::MAX / 4,
        ks: vec![0, 0],
    })
}

fn zigzag(v: i64) -> u64 {
    if v >= 0 {
        (v as u64) << 1
    } else {
        (((-v) as u64) << 1) - 1
    }
}

/// Decode a FLAC stream
pub fn decode(bytes: &[u8]) -> Result<AudioBuffer> {
    if !looks_like_flac(bytes) {
        return err(CORRUPT_AUDIO, "Not a FLAC file");
    }
    let mut r = BitReader {
        data: bytes,
        byte_pos: 4,
        bit_pos: 0,
    };
    let (mut rate, mut channels, mut bps, mut total) = (0u32, 0usize, 0u32, 0u64);
    loop {
        let last = r.bits(1)? == 1;
        let kind = r.bits(7)?;
        let length = r.bits(24)? as usize;
        if kind == 0 {
            r.bits(16)?;
            r.bits(16)?;
            r.bits(24)?;
            r.bits(24)?;
            rate = r.bits(20)? as u32;
            channels = r.bits(3)? as usize + 1;
            bps = r.bits(5)? as u32 + 1;
            total = r.bits(36)?;
            r.byte_pos += 16;
        } else {
            r.byte_pos += length;
        }
        if last {
            break;
        }
    }
    if rate == 0 {
        return err(CORRUPT_AUDIO, "The FLAC file has no stream info");
    }
    if total > i32::MAX as u64 {
        return err(TOO_LARGE, "The FLAC file is too long to hold in memory");
    }
    let unknown = total == 0;
    let mut out: Vec<Vec<f32>> = vec![Vec::with_capacity(total as usize); channels];
    let mut pos = 0u64;
    let scale = 2f64.powi(bps as i32 - 1);
    let damaged = || {
        AudioError::new(
            CORRUPT_AUDIO,
            "The FLAC file is damaged: a frame does not decode",
        )
    };
    while (unknown || pos < total) && r.has_more() {
        let frame_start = r.byte_pos;
        if r.bits(14)? != 0x3FFE {
            return err(
                CORRUPT_AUDIO,
                format!("The FLAC file is damaged: bad frame sync at byte {frame_start}"),
            );
        }
        r.bits(2)?;
        let block_code = r.bits(4)? as u32;
        let rate_code = r.bits(4)?;
        let assignment = r.bits(4)? as u32;
        let size_code = r.bits(3)?;
        r.bits(1)?;
        r.utf8()?;
        let size = match block_code {
            1 => 192,
            2..=5 => 576usize << (block_code - 2),
            6 => r.bits(8)? as usize + 1,
            7 => r.bits(16)? as usize + 1,
            0 => return Err(damaged()),
            _ => 256usize << (block_code - 8),
        };
        if rate_code == 12 {
            r.bits(8)?;
        } else if rate_code == 13 || rate_code == 14 {
            r.bits(16)?;
        }
        let frame_bps = match size_code {
            1 => 8,
            2 => 12,
            4 => 16,
            5 => 20,
            6 => 24,
            _ => bps,
        };
        r.bits(8)?;
        let frame_channels = if assignment < 8 {
            assignment as usize + 1
        } else {
            2
        };
        let mut signals = Vec::with_capacity(frame_channels);
        for ch in 0..frame_channels {
            let extra = (assignment == 8 && ch == 1)
                || (assignment == 9 && ch == 0)
                || (assignment == 10 && ch == 1);
            signals.push(read_subframe(&mut r, size, frame_bps + extra as u32)?);
        }
        r.align();
        let crc_at = r.byte_pos;
        let stored = r.bits(16)?;
        if crc16(&bytes[frame_start..crc_at]) as u64 != stored {
            return err(
                CORRUPT_AUDIO,
                format!(
                    "The FLAC file is damaged: the checksum of the frame at byte {frame_start} does not match"
                ),
            );
        }
        match assignment {
            8 => {
                for i in 0..size {
                    signals[1][i] = signals[0][i] - signals[1][i];
                }
            }
            9 => {
                for i in 0..size {
                    signals[0][i] += signals[1][i];
                }
            }
            10 => {
                for i in 0..size {
                    let side = signals[1][i];
                    let mid = (signals[0][i] << 1) | (side & 1);
                    signals[0][i] = (mid + side) >> 1;
                    signals[1][i] = (mid - side) >> 1;
                }
            }
            _ => {}
        }
        let take = if unknown {
            size
        } else {
            size.min((total - pos) as usize)
        };
        for ch in 0..channels {
            if ch < frame_channels {
                out[ch].extend(
                    signals[ch][..take]
                        .iter()
                        .map(|&v| (v as f64 / scale) as f32),
                );
            } else {
                out[ch].extend(std::iter::repeat_n(0f32, take));
            }
        }
        pos += size as u64;
    }
    if !unknown && pos < total {
        return err(
            CORRUPT_AUDIO,
            format!("The FLAC file ends early: {pos} of {total} frames are there"),
        );
    }
    AudioBuffer::new(out, rate as i32)
}

fn read_subframe(r: &mut BitReader, size: usize, bps: u32) -> Result<Vec<i64>> {
    r.bits(1)?;
    let kind = r.bits(6)? as u32;
    let mut wasted = 0u32;
    if r.bits(1)? == 1 {
        wasted = 1;
        while r.bits(1)? == 0 {
            wasted += 1;
        }
    }
    let bits = bps.saturating_sub(wasted);
    let mut x = vec![0i64; size];
    if kind == 0 {
        let v = r.signed(bits)?;
        x.fill(v);
    } else if kind == 1 {
        for v in x.iter_mut() {
            *v = r.signed(bits)?;
        }
    } else if (8..=12).contains(&kind) {
        let order = (kind - 8) as usize;
        if order > size {
            return err(
                CORRUPT_AUDIO,
                "The FLAC file is damaged: a frame does not decode",
            );
        }
        for v in x.iter_mut().take(order) {
            *v = r.signed(bits)?;
        }
        let res = read_residual(r, size, order)?;
        for i in order..size {
            let prediction = match order {
                0 => 0,
                1 => x[i - 1],
                2 => 2 * x[i - 1] - x[i - 2],
                3 => 3 * x[i - 1] - 3 * x[i - 2] + x[i - 3],
                _ => 4 * x[i - 1] - 6 * x[i - 2] + 4 * x[i - 3] - x[i - 4],
            };
            x[i] = prediction + res[i - order];
        }
    } else if kind >= 32 {
        let order = (kind - 31) as usize;
        if order > size {
            return err(
                CORRUPT_AUDIO,
                "The FLAC file is damaged: a frame does not decode",
            );
        }
        for v in x.iter_mut().take(order) {
            *v = r.signed(bits)?;
        }
        let precision = r.bits(4)? as u32 + 1;
        let shift = r.signed(5)?;
        let mut coefs = vec![0i64; order];
        for c in coefs.iter_mut() {
            *c = r.signed(precision)?;
        }
        let res = read_residual(r, size, order)?;
        for i in order..size {
            let mut sum = 0i64;
            for j in 0..order {
                sum = sum.wrapping_add(coefs[j].wrapping_mul(x[i - 1 - j]));
            }
            x[i] = (if shift >= 0 {
                sum >> shift.min(63)
            } else {
                sum
            }) + res[i - order];
        }
    } else {
        return err(
            CORRUPT_AUDIO,
            format!("The FLAC file uses a subframe type that is reserved ({kind})"),
        );
    }
    if wasted > 0 {
        for v in x.iter_mut() {
            *v <<= wasted.min(63);
        }
    }
    Ok(x)
}

fn read_residual(r: &mut BitReader, size: usize, order: usize) -> Result<Vec<i64>> {
    let method = r.bits(2)?;
    let param_bits = if method == 0 { 4 } else { 5 };
    let escape = if method == 0 { 15 } else { 31 };
    let part_order = r.bits(4)? as usize;
    let parts = 1usize << part_order;
    let mut res = vec![0i64; size - order];
    let mut cursor = 0usize;
    for p in 0..parts {
        let span = size >> part_order;
        let skip = if p == 0 { order } else { 0 };
        if span < skip || cursor + span - skip > res.len() {
            return err(
                CORRUPT_AUDIO,
                "The FLAC file is damaged: a frame does not decode",
            );
        }
        let count = span - skip;
        let k = r.bits(param_bits)? as u32;
        if k == escape {
            let raw = r.bits(5)? as u32;
            for i in 0..count {
                res[cursor + i] = if raw == 0 { 0 } else { r.signed(raw)? };
            }
        } else {
            for i in 0..count {
                let q = r.unary()?;
                let u = (q << k) | r.bits(k)?;
                res[cursor + i] = if u & 1 == 0 {
                    (u >> 1) as i64
                } else {
                    -(((u + 1) >> 1) as i64)
                };
            }
        }
        cursor += count;
    }
    Ok(res)
}

fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                ((crc << 1) ^ 0x07) & 0xFF
            } else {
                (crc << 1) & 0xFF
            };
        }
    }
    crc as u8
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u32;
    for &b in data {
        crc ^= (b as u32) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                ((crc << 1) ^ 0x8005) & 0xFFFF
            } else {
                (crc << 1) & 0xFFFF
            };
        }
    }
    crc as u16
}

#[derive(Default)]
struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    count: u32,
}

impl BitWriter {
    fn bits(&mut self, value: u64, n: u32) {
        for i in (0..n).rev() {
            self.acc = (self.acc << 1) | ((value >> i) & 1);
            self.count += 1;
            if self.count == 8 {
                self.out.push(self.acc as u8);
                self.acc = 0;
                self.count = 0;
            }
        }
    }

    fn signed(&mut self, value: i64, n: u32) {
        let mask = if n >= 64 { u64::MAX } else { (1u64 << n) - 1 };
        self.bits(value as u64 & mask, n);
    }

    fn unary(&mut self, q: u64) {
        for _ in 0..q {
            self.bits(0, 1);
        }
        self.bits(1, 1);
    }

    fn utf8(&mut self, n: u64) {
        if n < 0x80 {
            self.bits(n, 8);
        } else if n < 0x800 {
            self.bits(0xC0 | (n >> 6), 8);
            self.bits(0x80 | (n & 0x3F), 8);
        } else if n < 0x10000 {
            self.bits(0xE0 | (n >> 12), 8);
            self.bits(0x80 | ((n >> 6) & 0x3F), 8);
            self.bits(0x80 | (n & 0x3F), 8);
        } else if n < 0x200000 {
            self.bits(0xF0 | (n >> 18), 8);
            self.bits(0x80 | ((n >> 12) & 0x3F), 8);
            self.bits(0x80 | ((n >> 6) & 0x3F), 8);
            self.bits(0x80 | (n & 0x3F), 8);
        } else {
            self.bits(0xF8 | (n >> 24), 8);
            self.bits(0x80 | ((n >> 18) & 0x3F), 8);
            self.bits(0x80 | ((n >> 12) & 0x3F), 8);
            self.bits(0x80 | ((n >> 6) & 0x3F), 8);
            self.bits(0x80 | (n & 0x3F), 8);
        }
    }

    fn bytes(&mut self, data: &[u8]) {
        for &b in data {
            self.bits(b as u64, 8);
        }
    }

    fn align(&mut self) {
        while self.count != 0 {
            self.bits(0, 1);
        }
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_pos: u32,
}

impl BitReader<'_> {
    fn has_more(&self) -> bool {
        self.byte_pos + 4 < self.data.len()
    }

    fn bits(&mut self, n: u32) -> Result<u64> {
        let mut v = 0u64;
        for _ in 0..n {
            let Some(&byte) = self.data.get(self.byte_pos) else {
                return err(CORRUPT_AUDIO, "The FLAC file ends in the middle of a frame");
            };
            v = (v << 1) | ((byte >> (7 - self.bit_pos)) & 1) as u64;
            self.bit_pos += 1;
            if self.bit_pos == 8 {
                self.bit_pos = 0;
                self.byte_pos += 1;
            }
        }
        Ok(v)
    }

    fn signed(&mut self, n: u32) -> Result<i64> {
        if n == 0 {
            return Ok(0);
        }
        let v = self.bits(n)?;
        Ok(if n < 64 && v & (1u64 << (n - 1)) != 0 {
            v as i64 - (1i64 << n)
        } else {
            v as i64
        })
    }

    fn unary(&mut self) -> Result<u64> {
        let mut q = 0;
        while self.bits(1)? == 0 {
            q += 1;
        }
        Ok(q)
    }

    fn align(&mut self) {
        if self.bit_pos != 0 {
            self.bit_pos = 0;
            self.byte_pos += 1;
        }
    }

    fn utf8(&mut self) -> Result<u64> {
        let first = self.bits(8)?;
        let extra = if first < 0x80 {
            0
        } else if first < 0xE0 {
            1
        } else if first < 0xF0 {
            2
        } else if first < 0xF8 {
            3
        } else if first < 0xFC {
            4
        } else {
            5
        };
        let mut v = if extra == 0 {
            first
        } else {
            first & (0x3F >> extra)
        };
        for _ in 0..extra {
            v = (v << 6) | (self.bits(8)? & 0x3F);
        }
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let tone = crate::synth::oscillator("saw", 220.0, 0.3, 44100, 16, None, 0.5, 0.0).unwrap();
        let stereo = crate::dsp::pan(&tone, 0.3).unwrap();
        for bits in [16, 24] {
            let bytes = encode(&stereo, bits).unwrap();
            let back = decode(&bytes).unwrap();
            assert_eq!(back.frames(), stereo.frames());
            let wav = crate::codec::wav::decode(
                &crate::codec::wav::encode(&stereo, bits as i64).unwrap(),
            )
            .unwrap();
            // The dither runs channel by channel for FLAC and frame by frame for WAV, as on the JVM, so 16 bits differ by the dither
            let step = 2.0 / (1u32 << (bits - 1)) as f32;
            for ch in 0..2 {
                for i in 0..wav.frames() {
                    let (a, b) = (back.channel(ch)[i], wav.channel(ch)[i]);
                    assert!(
                        (a - b).abs() <= step,
                        "bits {bits} ch {ch} frame {i}: flac {a} wav {b}"
                    );
                }
            }
            if bits == 24 {
                assert_eq!(
                    back, wav,
                    "FLAC decodes to the same samples as the WAV of the same quantization"
                );
            }
        }
    }
}
