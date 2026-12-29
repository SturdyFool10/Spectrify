//! Wire encoding: packet header, optional zlib envelope.

use alloc::vec;
use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::types::{Compression, Options};

/// Size of the standard packet header (`STANDARD_DATA_HEADER_SIZE`).
pub const HEADER_SIZE: usize = 24;
/// Size of the compressed envelope header (`COMPRESSED_HEADER_SIZE`).
pub const COMPRESSED_HEADER_SIZE: usize = 16;
/// Size of the status record the device sends after each frame.
pub const RESPONSE_SIZE: usize = 72;
/// TCP port the firmware's socket server listens on.
pub const DEFAULT_PORT: u16 = 49152;
/// Most pixels one packet can describe (the wire length is a `u32`).
pub const MAX_PIXELS: usize = (u32::MAX as usize - HEADER_SIZE) / 3;

const CMD_PIXELDATA64: u16 = 3;
const MAGIC: u32 = 0x4441_5645; // "DAVE"

pub(crate) fn write_header(out: &mut [u8; HEADER_SIZE], pixels: usize, o: &Options) {
    out[0..2].copy_from_slice(&CMD_PIXELDATA64.to_le_bytes());
    out[2..4].copy_from_slice(&o.channels.mask().to_le_bytes());
    out[4..8].copy_from_slice(&(pixels as u32).to_le_bytes());
    out[8..16].copy_from_slice(&o.at.seconds.to_le_bytes());
    out[16..24].copy_from_slice(&o.at.micros.to_le_bytes());
}

/// Reserve space either infallibly (aborts on OOM like any Vec) or fallibly.
fn reserve<T>(v: &mut Vec<T>, extra: usize, fallible: bool) -> Result<()> {
    if fallible {
        v.try_reserve(extra).map_err(|_| Error::OutOfMemory)
    } else {
        v.reserve(extra);
        Ok(())
    }
}

fn filled<T: Clone>(n: usize, value: T, fallible: bool) -> Result<Vec<T>> {
    if !fallible {
        return Ok(vec![value; n]);
    }
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::OutOfMemory)?;
    v.resize(n, value);
    Ok(v)
}

/// Minimal zlib encoder: greedy LZ77 over a hash chain with fixed Huffman codes. LED frames are
/// dominated by runs and repeats, which is what this captures, and fixed codes are understood by
/// every inflater (including the firmware's uzlib) with no tables to send. The algorithm is the
/// same as the C++ library's, so both produce identical bytes.
struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    acc: u32,
    nb: u32,
}

impl BitWriter<'_> {
    fn put(&mut self, v: u32, n: u32) {
        self.acc |= v << self.nb;
        self.nb += n;
        while self.nb >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.nb -= 8;
        }
    }
    /// Huffman codes are packed MSB first.
    fn code(&mut self, c: u32, n: u32) {
        let mut r = 0;
        for i in 0..n {
            r = (r << 1) | ((c >> i) & 1);
        }
        self.put(r, n);
    }
    fn lit(&mut self, s: u32) {
        match s {
            0..=143 => self.code(0x30 + s, 8),
            144..=255 => self.code(0x190 + s - 144, 9),
            256..=279 => self.code(s - 256, 7),
            _ => self.code(0xC0 + s - 280, 8),
        }
    }
    fn flush(&mut self) {
        if self.nb > 0 {
            self.out.push(self.acc as u8);
        }
        self.acc = 0;
        self.nb = 0;
    }
}

const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const WINDOW: usize = 32768;
const MAX_LEN: usize = 258;
const DEPTH: usize = 16;
const HASH_BITS: u32 = 15;

fn zlib_compress(input: &[u8], fallible: bool) -> Result<Vec<u8>> {
    let n = input.len();
    let mut out = Vec::new();
    // Fixed Huffman never expands by more than 9/8, so a worst-case reservation up front means a
    // fallible build can't hit an allocation failure while pushing bytes.
    reserve(&mut out, if fallible { n + n / 8 + 16 } else { n / 2 + 64 }, fallible)?;
    out.push(0x78); // CMF: deflate, 32K window
    out.push(0x9C); // FLG: default level, header check bits

    let mut head = filled::<i32>(1 << HASH_BITS, -1, fallible)?;
    let mut prev = filled::<i32>(n, -1, fallible)?;
    let hash_at = |i: usize| -> usize {
        let v = input[i] as u32 | (input[i + 1] as u32) << 8 | (input[i + 2] as u32) << 16;
        (v.wrapping_mul(2_654_435_761) >> (32 - HASH_BITS)) as usize
    };

    let mut bw = BitWriter { out: &mut out, acc: 0, nb: 0 };
    bw.put(1, 1); // BFINAL
    bw.put(1, 2); // BTYPE = fixed Huffman

    let mut i = 0;
    while i < n {
        let (mut best_len, mut best_dist) = (0usize, 0usize);
        if i + 3 <= n {
            let limit = MAX_LEN.min(n - i);
            let mut cand = head[hash_at(i)];
            let mut d = 0;
            while cand >= 0 && d < DEPTH && i - cand as usize <= WINDOW {
                let c = cand as usize;
                // Slices up front so the compare loop carries no per-byte bounds checks.
                let l = input[c..c + limit].iter().zip(&input[i..i + limit]).take_while(|(a, b)| a == b).count();
                if l > best_len {
                    best_len = l;
                    best_dist = i - c;
                }
                if l == limit {
                    break;
                }
                d += 1;
                cand = prev[c];
            }
        }
        let advance = if best_len >= 3 {
            let li = LEN_BASE.iter().rposition(|&b| b as usize <= best_len).unwrap_or(0);
            bw.lit(257 + li as u32);
            bw.put((best_len - LEN_BASE[li] as usize) as u32, LEN_EXTRA[li] as u32);
            let di = DIST_BASE.iter().rposition(|&b| b as usize <= best_dist).unwrap_or(0);
            bw.code(di as u32, 5);
            bw.put((best_dist - DIST_BASE[di] as usize) as u32, DIST_EXTRA[di] as u32);
            best_len
        } else {
            bw.lit(input[i] as u32);
            1
        };
        for (k, link) in prev.iter_mut().enumerate().skip(i).take(advance) {
            if k + 3 <= n {
                let h = hash_at(k);
                *link = head[h];
                head[h] = k as i32;
            }
        }
        i += advance;
    }
    bw.lit(256);
    bw.flush();

    // Adler-32, big-endian trailer.
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in input.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    out.extend_from_slice(&(b << 16 | a).to_be_bytes());
    Ok(out)
}

/// Append one packet carrying `rgb` (packed R,G,B bytes) to `out`.
pub(crate) fn append_packet(out: &mut Vec<u8>, rgb: &[u8], o: &Options, fallible: bool) -> Result<()> {
    let pixels = rgb.len() / 3;
    if pixels > MAX_PIXELS {
        return Err(Error::TooManyPixels);
    }
    let raw_size = HEADER_SIZE + rgb.len();
    let start = out.len();
    reserve(out, raw_size, fallible)?;

    let mut hdr = [0u8; HEADER_SIZE];
    write_header(&mut hdr, pixels, o);
    out.extend_from_slice(&hdr);
    out.extend_from_slice(rgb);

    if o.compression == Compression::None || pixels == 0 {
        return Ok(());
    }
    let z = zlib_compress(&out[start..], fallible)?;
    // Keep it raw unless smaller. The device reads >= 24 bytes before parsing any packet header,
    // so a compressed packet shorter than that would stall the stream.
    let total = COMPRESSED_HEADER_SIZE + z.len();
    if total >= raw_size || total < HEADER_SIZE {
        return Ok(());
    }
    out.truncate(start); // capacity is kept, and the envelope is smaller than the raw packet
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&(z.len() as u32).to_le_bytes());
    out.extend_from_slice(&(raw_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&z);
    Ok(())
}

/// Wrap a complete packet in the zlib envelope: `u32 'DAVE' | u32 compressed size | u32 expanded size
/// | u32 reserved | zlib stream`. With `always == false` the input is returned unchanged unless the
/// envelope is smaller and at least [`HEADER_SIZE`] bytes (the device needs 24 to frame it).
pub(crate) fn wrap_compressed_impl(inner: &[u8], always: bool, reserved: u32) -> Result<Vec<u8>> {
    if inner.len() > u32::MAX as usize {
        return Err(Error::TooManyPixels);
    }
    let z = zlib_compress(inner, true)?;
    let total = COMPRESSED_HEADER_SIZE + z.len();
    let mut out = Vec::new();
    if !always && (total >= inner.len() || total < HEADER_SIZE) {
        out.try_reserve_exact(inner.len()).map_err(|_| Error::OutOfMemory)?;
        out.extend_from_slice(inner);
        return Ok(out);
    }
    out.try_reserve_exact(total).map_err(|_| Error::OutOfMemory)?;
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&(z.len() as u32).to_le_bytes());
    out.extend_from_slice(&(inner.len() as u32).to_le_bytes());
    out.extend_from_slice(&reserved.to_le_bytes());
    out.extend_from_slice(&z);
    Ok(out)
}
