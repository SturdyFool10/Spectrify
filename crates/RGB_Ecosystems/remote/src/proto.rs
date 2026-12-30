//! The wire format: `[kind u8][length u32 LE][payload]`.
//!
//! Control messages are small JSON documents; frames of pixels (the only thing sent at 60 Hz) are binary so a strip of a thousand LEDs is
//! three kilobytes and not thirty.

use rgb::{CctPixel, ChannelDesc, ChannelFrame, Capabilities, DeviceInfo, Layout, Pixels, Shape, Submission};
use serde::{Deserialize, Serialize};
use std::io;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const VERSION: u32 = 3;
pub const DEFAULT_PORT: u16 = 49300;
/// What a slave advertises itself as on the local network.
pub const SERVICE: &str = "_spectrify-slave._tcp.local.";
/// The largest message either side accepts.
const MAX_MESSAGE: usize = 16 << 20;

pub const KIND_CONTROL: u8 = 1;
pub const KIND_SUBMIT: u8 = 2;
pub const KIND_REPLY: u8 = 3;
pub const KIND_AUDIO: u8 = 4;
/// What a slave made of its own sound: the bands, level and beat of each slice of it (see [`AnalysisPacket`]).
pub const KIND_ANALYSIS: u8 = 5;

/// Master to slave.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Control {
    Hello { version: u32, token: Option<String> },
    /// This connection is the one driving `device` from now on (taking it from whichever master had it).
    Claim { device: usize },
    Power { device: usize, on: bool },
    /// The length of a resizable channel, before it is used.
    Resize { device: usize, channel: usize, leds: usize },
    /// Answered at once with `Pong`; the master measures the round trip and the difference between the two clocks from it.
    Ping { id: i64 },
    /// Record `source` (`default`, `loopback`, or a name from the slave's list) and send it back as audio packets, resampled to at most `rate`.
    AudioStart { stream: u16, source: String, rate: u32, codec: u8 },
    /// Listen to `source` on the slave, work out here what it is (the level, the `bands` bands of its spectrum, the beat) and send that back as
    /// analysis packets. Nothing of the sound itself crosses the network: the slave is the one that listens and does the sums, and the master only
    /// hands the result to the shaders. Stopped with `AudioStop`.
    AnalyseStart { stream: u16, source: String, bands: usize },
    AudioStop { stream: u16 },
}

/// Slave to master.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Reply {
    Welcome {
        id: String,
        name: String,
        devices: Vec<WireDevice>,
        /// The sound devices this slave can record.
        #[serde(default)]
        audio: Vec<WireAudio>,
    },
    Denied { reason: String },
    /// How one of the slave's devices is doing (sent when it changes).
    State { device: usize, connected: bool, error: Option<String> },
    /// The slave's wall clock (microseconds since the Unix epoch) when it answered `Ping { id }`.
    Pong { id: i64, clock_micros: i64 },
    AudioStarted { stream: u16, rate: u32, codec: u8 },
    AudioFailed { stream: u16, reason: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireAudio {
    pub name: String,
    pub input: bool,
    pub output: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireChannel {
    pub name: String,
    pub shape: Shape,
    pub wiring: Layout,
    pub caps: Capabilities,
    #[serde(default)]
    pub resizable: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireDevice {
    pub id: String,
    pub name: String,
    pub backend: String,
    pub model: Option<String>,
    pub address: Option<String>,
    pub channels: Vec<WireChannel>,
    /// Ids the device used to have (a computer that is older than this field says none).
    #[serde(default)]
    pub aliases: Vec<String>,
}

impl From<&DeviceInfo> for WireDevice {
    fn from(i: &DeviceInfo) -> Self {
        WireDevice {
            id: i.id.clone(),
            name: i.name.clone(),
            backend: i.backend.to_string(),
            model: i.model.clone(),
            address: i.address.clone(),
            channels: i.channels.iter().map(|c| WireChannel { name: c.name.clone(), shape: c.shape.clone(), wiring: c.wiring, caps: c.caps.clone(), resizable: c.resizable }).collect(),
            aliases: i.aliases.clone(),
        }
    }
}

impl WireDevice {
    pub fn channel_descs(&self) -> Vec<ChannelDesc> {
        self.channels.iter().map(|c| ChannelDesc { name: c.name.clone(), shape: c.shape.clone(), wiring: c.wiring, caps: c.caps.clone(), resizable: c.resizable }).collect()
    }
}

pub async fn write_message<W: AsyncWrite + Unpin>(w: &mut W, kind: u8, payload: &[u8]) -> io::Result<()> {
    let mut buf = Vec::with_capacity(5 + payload.len());
    buf.push(kind);
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(payload);
    // one write, so a frame is never split by another writer's message
    w.write_all(&buf).await
}

pub async fn read_message<R: AsyncRead + Unpin>(r: &mut R) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head).await?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX_MESSAGE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("a message of {len} bytes is over the {MAX_MESSAGE} limit")));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload).await?;
    Ok((head[0], payload))
}

pub fn json<T: Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
}

pub fn parse<T: for<'a> Deserialize<'a>>(bytes: &[u8]) -> io::Result<T> {
    serde_json::from_slice(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

pub fn micros(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

pub fn from_micros(us: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_micros(us.max(0) as u64)
}

/// `device u16, frames u16, show-at i64 (microseconds since the epoch on the *receiver's* clock, 0 = now), then per frame: channel u16, pixel
/// kind u8, count u32, bytes`. The sender has already moved `at` onto the receiver's clock.
pub fn encode_submit(device: usize, s: &Submission) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(device as u16).to_le_bytes());
    out.extend_from_slice(&(s.frames.len() as u16).to_le_bytes());
    out.extend_from_slice(&s.at.map_or(0, micros).to_le_bytes());
    for f in &s.frames {
        out.extend_from_slice(&(f.channel as u16).to_le_bytes());
        let (kind, bytes): (u8, Vec<u8>) = match &f.pixels {
            Pixels::Rgb(_) => (0, f.pixels.to_bytes()),
            Pixels::Rgbw(_) => (1, f.pixels.to_bytes()),
            Pixels::Rgbww(_) => (2, f.pixels.to_bytes()),
            Pixels::Cct(_) => (3, f.pixels.to_bytes()),
            Pixels::Mono(_) => (4, f.pixels.to_bytes()),
        };
        out.push(kind);
        out.extend_from_slice(&(f.pixels.len() as u32).to_le_bytes());
        out.extend_from_slice(&bytes);
    }
    out
}

pub fn decode_submit(b: &[u8]) -> io::Result<(usize, Submission)> {
    let mut at = 0usize;
    let mut take = |n: usize| -> io::Result<&[u8]> {
        let s = b.get(at..at + n).ok_or_else(|| bad("a frame message ends early"))?;
        at += n;
        Ok(s)
    };
    let device = u16::from_le_bytes(take(2)?.try_into().unwrap()) as usize;
    let count = u16::from_le_bytes(take(2)?.try_into().unwrap()) as usize;
    let at = i64::from_le_bytes(take(8)?.try_into().unwrap());
    let mut frames = Vec::with_capacity(count);
    for _ in 0..count {
        let channel = u16::from_le_bytes(take(2)?.try_into().unwrap()) as usize;
        let kind = take(1)?[0];
        let n = u32::from_le_bytes(take(4)?.try_into().unwrap()) as usize;
        let per = match kind {
            0 | 3 => 3,
            1 => 4,
            2 => 5,
            4 => 1,
            _ => return Err(bad("an unknown pixel kind")),
        };
        let data = take(n.checked_mul(per).ok_or_else(|| bad("a frame is too long"))?)?;
        let pixels = match kind {
            0 => Pixels::Rgb(data.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect()),
            1 => Pixels::Rgbw(data.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]).collect()),
            2 => Pixels::Rgbww(data.chunks_exact(5).map(|c| [c[0], c[1], c[2], c[3], c[4]]).collect()),
            3 => Pixels::Cct(data.chunks_exact(3).map(|c| CctPixel { kelvin: u16::from_le_bytes([c[0], c[1]]), level: c[2] }).collect()),
            _ => Pixels::Mono(data.to_vec()),
        };
        frames.push(ChannelFrame { channel, pixels });
    }
    Ok((device, Submission { frames, at: (at > 0).then(|| from_micros(at)) }))
}

/// One piece of recorded sound: `stream u16, sequence u32, captured-at i64 (the slave's clock), samples u32, codec u8, then the codec's bytes`.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioPacket {
    pub stream: u16,
    pub sequence: u32,
    pub captured_micros: i64,
    pub samples: u32,
    pub codec: u8,
    pub data: Vec<u8>,
}

impl AudioPacket {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(19 + self.data.len());
        out.extend_from_slice(&self.stream.to_le_bytes());
        out.extend_from_slice(&self.sequence.to_le_bytes());
        out.extend_from_slice(&self.captured_micros.to_le_bytes());
        out.extend_from_slice(&self.samples.to_le_bytes());
        out.push(self.codec);
        out.extend_from_slice(&self.data);
        out
    }

    pub fn decode(b: &[u8]) -> io::Result<AudioPacket> {
        if b.len() < 19 {
            return Err(bad("an audio packet ends early"));
        }
        Ok(AudioPacket {
            stream: u16::from_le_bytes([b[0], b[1]]),
            sequence: u32::from_le_bytes(b[2..6].try_into().unwrap()),
            captured_micros: i64::from_le_bytes(b[6..14].try_into().unwrap()),
            samples: u32::from_le_bytes(b[14..18].try_into().unwrap()),
            codec: b[18],
            data: b[19..].to_vec(),
        })
    }
}

/// One slice of a slave's sound, analysed: what a sound effect reacts to.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalysisPacket {
    pub stream: u16,
    /// When the slice was of, on the slave's clock (microseconds since the Unix epoch).
    pub captured_micros: i64,
    pub level: f32,
    pub peak: f32,
    pub beat: bool,
    pub beat_strength: f32,
    pub bands: Vec<f32>,
}

impl AnalysisPacket {
    pub fn of(stream: u16, f: &rgb::AudioFrame) -> AnalysisPacket {
        AnalysisPacket { stream, captured_micros: micros(f.at), level: f.level, peak: f.peak, beat: f.beat, beat_strength: f.beat_strength, bands: f.bands.clone() }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(24 + 4 * self.bands.len());
        out.extend_from_slice(&self.stream.to_le_bytes());
        out.extend_from_slice(&self.captured_micros.to_le_bytes());
        out.extend_from_slice(&self.level.to_le_bytes());
        out.extend_from_slice(&self.peak.to_le_bytes());
        out.extend_from_slice(&self.beat_strength.to_le_bytes());
        out.push(self.beat as u8);
        out.push(self.bands.len().min(255) as u8);
        for b in self.bands.iter().take(255) {
            out.extend_from_slice(&b.to_le_bytes());
        }
        out
    }

    pub fn decode(b: &[u8]) -> io::Result<AnalysisPacket> {
        if b.len() < 24 {
            return Err(bad("an analysis packet ends early"));
        }
        let f = |at: usize| f32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        let count = b[23] as usize;
        let body = b.get(24..24 + 4 * count).ok_or_else(|| bad("an analysis packet ends early"))?;
        Ok(AnalysisPacket {
            stream: u16::from_le_bytes([b[0], b[1]]),
            captured_micros: i64::from_le_bytes(b[2..10].try_into().unwrap()),
            level: f(10),
            peak: f(14),
            beat_strength: f(18),
            beat: b[22] != 0,
            bands: body.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
        })
    }

    /// As a frame for the effects, stamped with the moment it arrived here (the slave's clock is not this one's).
    pub fn frame(&self) -> rgb::AudioFrame {
        rgb::AudioFrame { bands: self.bands.clone(), level: self.level, peak: self.peak, beat: self.beat, beat_strength: self.beat_strength, at: SystemTime::now() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_analysis_packet_survives_the_wire() {
        let f = rgb::AudioFrame { bands: (0..16).map(|i| i as f32 / 16.0).collect(), level: 0.4, peak: 0.9, beat: true, beat_strength: 0.7, at: SystemTime::now() };
        let p = AnalysisPacket::of(3, &f);
        let back = AnalysisPacket::decode(&p.encode()).unwrap();
        assert_eq!(back, p);
        assert!(back.frame().beat && back.frame().bands == f.bands);
        assert!(AnalysisPacket::decode(&p.encode()[..30]).is_err(), "cut short");
        assert!(AnalysisPacket::decode(&[0; 5]).is_err());
    }

    #[test]
    fn every_pixel_kind_survives_the_wire() {
        let s = Submission {
            frames: vec![
                ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[1, 2, 3], [4, 5, 6]]) },
                ChannelFrame { channel: 1, pixels: Pixels::Rgbw(vec![[1, 2, 3, 4]]) },
                ChannelFrame { channel: 2, pixels: Pixels::Rgbww(vec![[1, 2, 3, 4, 5]]) },
                ChannelFrame { channel: 3, pixels: Pixels::Cct(vec![CctPixel { kelvin: 2700, level: 9 }]) },
                ChannelFrame { channel: 4, pixels: Pixels::Mono(vec![7, 8]) },
            ],
            at: Some(from_micros(1_800_000_000_123_456)),
        };
        let (device, back) = decode_submit(&encode_submit(5, &s)).unwrap();
        assert_eq!((device, back), (5, s));
    }

    #[test]
    fn an_audio_packet_survives_the_wire() {
        let p = AudioPacket { stream: 3, sequence: 9, captured_micros: 12345, samples: 640, codec: 1, data: vec![1, 2, 3] };
        assert_eq!(AudioPacket::decode(&p.encode()).unwrap(), p);
        assert!(AudioPacket::decode(&[0; 18]).is_err());
    }

    #[test]
    fn a_cut_off_frame_is_an_error_not_a_panic() {
        let s = Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[1, 2, 3]; 4]) }], at: None };
        let bytes = encode_submit(0, &s);
        for cut in 0..bytes.len() {
            assert!(decode_submit(&bytes[..cut]).is_err(), "cut at {cut}");
        }
    }
}
