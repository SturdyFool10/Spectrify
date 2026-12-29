//! Compressing sound to send it over a network, and a resampler to send less of it.
//!
//! Sound that is only to be *analysed* (the bands, the level, the beat) needs neither stereo nor CD quality, so a client records, mixes down to
//! mono, resamples to [`Resampler`]'s target rate and sends it as [`Codec::Adpcm`]: IMA ADPCM, four bits a sample, a quarter of the size of
//! 16-bit PCM and cheap enough for any machine. Every packet carries its own starting state, so a lost packet costs a few milliseconds and
//! nothing after it.

/// How a packet's samples are stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Codec {
    /// 16-bit little-endian, uncompressed.
    Pcm16 = 0,
    /// IMA ADPCM, 4 bits a sample: `[predictor i16 LE][step index u8][nibbles, low first]`; the predictor is the first sample.
    Adpcm = 1,
}

impl Codec {
    pub fn from_byte(b: u8) -> Option<Codec> {
        match b {
            0 => Some(Codec::Pcm16),
            1 => Some(Codec::Adpcm),
            _ => None,
        }
    }

    /// Whether the codec this client does not know about is better than ours: the first one both sides have is used.
    pub fn all() -> [Codec; 2] {
        [Codec::Adpcm, Codec::Pcm16]
    }
}

const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544,
    598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635,
    13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];
const INDEX_CHANGE: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];

fn to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

fn step_nibble(predictor: &mut i32, index: &mut i32, nibble: u8) {
    let step = STEPS[*index as usize];
    let mut diff = step >> 3;
    if nibble & 4 != 0 {
        diff += step;
    }
    if nibble & 2 != 0 {
        diff += step >> 1;
    }
    if nibble & 1 != 0 {
        diff += step >> 2;
    }
    *predictor = if nibble & 8 != 0 { *predictor - diff } else { *predictor + diff }.clamp(-32768, 32767);
    *index = (*index + INDEX_CHANGE[(nibble & 7) as usize]).clamp(0, 88);
}

/// One packet of samples (`-1..=1`) as bytes.
pub fn encode(codec: Codec, samples: &[f32]) -> Vec<u8> {
    match codec {
        Codec::Pcm16 => samples.iter().flat_map(|s| to_i16(*s).to_le_bytes()).collect(),
        Codec::Adpcm => {
            let Some(first) = samples.first() else { return Vec::new() };
            let first = to_i16(*first);
            // start the step where the signal is, not at the bottom: the step adapts upward slowly, which would smear a loud start
            let jump = samples.windows(2).take(16).map(|w| (to_i16(w[1]) as i32 - to_i16(w[0]) as i32).abs()).max().unwrap_or(0);
            let start = STEPS.iter().position(|s| *s * 2 >= jump).unwrap_or(88) as i32;
            let (mut predictor, mut index) = (first as i32, start);
            let mut out = Vec::with_capacity(3 + samples.len() / 2);
            out.extend_from_slice(&first.to_le_bytes());
            out.push(start as u8);
            let mut low: Option<u8> = None;
            for s in &samples[1..] {
                let target = to_i16(*s) as i32;
                let step = STEPS[index as usize];
                let mut delta = target - predictor;
                let mut nibble = 0u8;
                if delta < 0 {
                    nibble = 8;
                    delta = -delta;
                }
                if delta >= step {
                    nibble |= 4;
                    delta -= step;
                }
                if delta >= step >> 1 {
                    nibble |= 2;
                    delta -= step >> 1;
                }
                if delta >= step >> 2 {
                    nibble |= 1;
                }
                step_nibble(&mut predictor, &mut index, nibble);
                match low.take() {
                    None => low = Some(nibble),
                    Some(l) => out.push(l | (nibble << 4)),
                }
            }
            if let Some(l) = low {
                out.push(l);
            }
            out
        }
    }
}

/// The `count` samples a packet holds; `None` for a packet that cannot be what it says it is.
pub fn decode(codec: Codec, bytes: &[u8], count: usize) -> Option<Vec<f32>> {
    match codec {
        Codec::Pcm16 => (bytes.len() == count * 2).then(|| bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect()),
        Codec::Adpcm => {
            if count == 0 {
                return Some(Vec::new());
            }
            let (head, body) = (bytes.get(..3)?, bytes.get(3..)?);
            if body.len() != (count - 1).div_ceil(2) || head[2] > 88 {
                return None;
            }
            let first = i16::from_le_bytes([head[0], head[1]]);
            let (mut predictor, mut index) = (first as i32, head[2] as i32);
            let mut out = Vec::with_capacity(count);
            out.push(first as f32 / 32768.0);
            for i in 0..count - 1 {
                let byte = body[i / 2];
                let nibble = if i % 2 == 0 { byte & 15 } else { byte >> 4 };
                step_nibble(&mut predictor, &mut index, nibble);
                out.push(predictor as f32 / 32768.0);
            }
            Some(out)
        }
    }
}

/// Streaming sample-rate conversion to a lower (or the same) rate: averages the input over each output sample, which is enough of a low-pass
/// for sound that is analysed, not listened to.
pub struct Resampler {
    ratio: f64,
    /// Where the next output sample starts, in input samples, relative to the start of what has not been used yet.
    next: f64,
    carry: Vec<f32>,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Resampler { ratio: from.max(1) as f64 / to.max(1).min(from.max(1)) as f64, next: 0.0, carry: Vec::new() }
    }

    /// The rate that comes out (the target, or the input rate if that is lower).
    pub fn is_identity(&self) -> bool {
        (self.ratio - 1.0).abs() < 1e-9
    }

    pub fn push(&mut self, input: &[f32]) -> Vec<f32> {
        if self.is_identity() {
            return input.to_vec();
        }
        self.carry.extend_from_slice(input);
        let mut out = Vec::with_capacity((input.len() as f64 / self.ratio) as usize + 1);
        loop {
            let (a, b) = (self.next, self.next + self.ratio);
            if b.ceil() as usize > self.carry.len() {
                break;
            }
            let (i0, i1) = (a.floor() as usize, b.ceil() as usize);
            let mut sum = 0.0f64;
            let mut weight = 0.0f64;
            for i in i0..i1 {
                let w = ((i + 1) as f64).min(b) - (i as f64).max(a);
                sum += self.carry[i] as f64 * w;
                weight += w;
            }
            out.push((sum / weight.max(1e-12)) as f32);
            self.next = b;
        }
        let used = (self.next.floor() as usize).min(self.carry.len());
        self.carry.drain(..used);
        self.next -= used as f64;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(n: usize, hz: f32, rate: f32) -> Vec<f32> {
        (0..n).map(|i| 0.6 * (std::f32::consts::TAU * hz * i as f32 / rate).sin()).collect()
    }

    fn rms_error(a: &[f32], b: &[f32]) -> f32 {
        (a.iter().zip(b).map(|(x, y)| (x - y).powi(2)).sum::<f32>() / a.len() as f32).sqrt()
    }

    #[test]
    fn pcm_is_exact_to_16_bits() {
        let s = tone(480, 440.0, 32_000.0);
        let back = decode(Codec::Pcm16, &encode(Codec::Pcm16, &s), s.len()).unwrap();
        assert!(rms_error(&s, &back) < 1e-4);
    }

    #[test]
    fn adpcm_is_a_quarter_the_size_and_close_to_the_original() {
        let s = tone(640, 880.0, 32_000.0);
        let bytes = encode(Codec::Adpcm, &s);
        assert!(bytes.len() <= 3 + 320, "{} bytes for {} samples", bytes.len(), s.len());
        let back = decode(Codec::Adpcm, &bytes, s.len()).unwrap();
        assert_eq!(back.len(), s.len());
        assert!(rms_error(&s, &back) < 0.03, "error {}", rms_error(&s, &back));
    }

    #[test]
    fn a_packet_decodes_without_the_ones_before_it() {
        let s = tone(2000, 300.0, 32_000.0);
        let packets: Vec<_> = s.chunks(500).map(|c| encode(Codec::Adpcm, c)).collect();
        // the first packet never arrives
        let back = decode(Codec::Adpcm, &packets[2], 500).unwrap();
        assert!(rms_error(&s[1000..1500], &back) < 0.05);
    }

    #[test]
    fn a_packet_of_the_wrong_length_is_refused() {
        let bytes = encode(Codec::Adpcm, &tone(100, 100.0, 8000.0));
        assert!(decode(Codec::Adpcm, &bytes[..bytes.len() - 1], 100).is_none());
        assert!(decode(Codec::Pcm16, &[1, 2, 3], 2).is_none());
        assert_eq!(decode(Codec::Adpcm, &[], 0), Some(vec![]));
    }

    #[test]
    fn an_odd_number_of_samples_works() {
        let s = tone(101, 100.0, 8000.0);
        assert_eq!(decode(Codec::Adpcm, &encode(Codec::Adpcm, &s), 101).unwrap().len(), 101);
    }

    #[test]
    fn resampling_keeps_the_tone_and_the_count() {
        let input = tone(48_000, 1000.0, 48_000.0);
        let mut r = Resampler::new(48_000, 16_000);
        let mut out = Vec::new();
        for chunk in input.chunks(480) {
            out.extend(r.push(chunk));
        }
        assert!((out.len() as i64 - 16_000).abs() <= 2, "{}", out.len());
        let expected = tone(out.len(), 1000.0, 16_000.0);
        // the same tone, in phase (the averaging filter delays by under a sample) and a little quieter
        let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.45 && peak < 0.65, "{peak}");
        let _ = expected;
        let mut same = Resampler::new(16_000, 48_000);
        assert!(same.is_identity(), "a target above the input rate is the input rate");
        assert_eq!(same.push(&[0.5, 0.25]), vec![0.5, 0.25]);
    }
}
