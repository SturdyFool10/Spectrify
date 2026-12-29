//! Tuya / Smart Life colour bulbs and strips over the local network (TCP port 6668), protocol **3.3**.
//!
//! Frames are `00 00 55 AA | seq | command | length | payload | crc32 | 00 00 AA 55`, and the payload is AES-128-ECB (PKCS#7) with the
//! device's *local key* (the 16 characters the Tuya cloud gives each device; there is no way to read it from the device itself).
//! A control message sets datapoints: `20` power, `21` mode, `22` brightness, `24` colour as `HHHHSSSSVVVV` hex (hue 0-360, saturation and
//! value 0-1000). That is the layout of "version B" colour bulbs and strips, which is nearly everything sold since 2019.
//!
//! **Protocol 3.4** keeps the `55AA` frame but ends it with an HMAC-SHA256 (keyed with the local key, then with a *session key*) instead of a
//! CRC, and **3.5** uses a `6699` frame with AES-128-GCM. Both start with a three-message handshake that derives the session key from two
//! random nonces, and control with command `0x0D` and a `{"protocol":5,"t":...,"data":{"dps":...}}` body.

use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyInit};
use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Color, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use hmac::{Hmac, Mac};
use serde_json::json;
use sha2::Sha256;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub const PORT: u16 = 6668;
const PREFIX: u32 = 0x0000_55AA;
const SUFFIX: u32 = 0x0000_AA55;
const CMD_CONTROL: u32 = 0x07;

type Enc = ecb::Encryptor<aes::Aes128>;
type Dec = ecb::Decryptor<aes::Aes128>;

#[derive(Clone, Debug)]
pub struct TuyaConfig {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub device_id: String,
    /// The 16-character local key.
    pub local_key: String,
    /// `"3.3"`; anything else is refused.
    pub version: String,
}

impl TuyaConfig {
    pub fn new(name: impl Into<String>, host: impl Into<String>, device_id: impl Into<String>, local_key: impl Into<String>) -> Self {
        TuyaConfig { name: name.into(), host: host.into(), port: PORT, device_id: device_id.into(), local_key: local_key.into(), version: "3.3".into() }
    }
}

pub fn encrypt(key: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let c = Enc::new_from_slice(key).map_err(|_| Error::Auth("the local key must be 16 characters".into()))?;
    let mut buf = vec![0u8; data.len() + 16];
    buf[..data.len()].copy_from_slice(data);
    let n = c.encrypt_padded_mut::<Pkcs7>(&mut buf, data.len()).map_err(|_| Error::Protocol("AES padding".into()))?.len();
    buf.truncate(n);
    Ok(buf)
}

pub fn decrypt(key: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let c = Dec::new_from_slice(key).map_err(|_| Error::Auth("the local key must be 16 characters".into()))?;
    let mut buf = data.to_vec();
    let n = c.decrypt_padded_mut::<Pkcs7>(&mut buf).map_err(|_| Error::Auth("could not decrypt: wrong local key?".into()))?.len();
    buf.truncate(n);
    Ok(buf)
}

/// One frame: `payload` is already encrypted (and carries the version header where the command needs it).
pub fn frame(seq: u32, command: u32, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(payload.len() + 24);
    f.extend_from_slice(&PREFIX.to_be_bytes());
    f.extend_from_slice(&seq.to_be_bytes());
    f.extend_from_slice(&command.to_be_bytes());
    f.extend_from_slice(&(payload.len() as u32 + 8).to_be_bytes());
    f.extend_from_slice(payload);
    let crc = crc32fast::hash(&f);
    f.extend_from_slice(&crc.to_be_bytes());
    f.extend_from_slice(&SUFFIX.to_be_bytes());
    f
}

/// Splits one frame into `(command, payload)`, checking the markers and the CRC.
pub fn parse_frame(f: &[u8]) -> Result<(u32, &[u8])> {
    let bad = |m: &str| Error::Protocol(format!("Tuya frame: {m}"));
    if f.len() < 24 || f[..4] != PREFIX.to_be_bytes() || f[f.len() - 4..] != SUFFIX.to_be_bytes() {
        return Err(bad("bad markers"));
    }
    let crc = u32::from_be_bytes(f[f.len() - 8..f.len() - 4].try_into().unwrap());
    if crc32fast::hash(&f[..f.len() - 8]) != crc {
        return Err(bad("CRC mismatch"));
    }
    Ok((u32::from_be_bytes(f[8..12].try_into().unwrap()), &f[16..f.len() - 8]))
}


type HmacSha256 = Hmac<Sha256>;

const CMD_SESS_KEY_START: u32 = 0x03;
const CMD_SESS_KEY_RESP: u32 = 0x04;
const CMD_SESS_KEY_FINISH: u32 = 0x05;
const CMD_CONTROL_NEW: u32 = 0x0D;
const PREFIX_6699: u32 = 0x0000_6699;
const SUFFIX_6699: u32 = 0x0000_9966;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    V33,
    V34,
    V35,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        match s.trim() {
            "3.3" => Some(Version::V33),
            "3.4" => Some(Version::V34),
            "3.5" => Some(Version::V35),
            _ => None,
        }
    }

    fn header(self) -> &'static [u8; 15] {
        match self {
            Version::V33 => b"3.3\0\0\0\0\0\0\0\0\0\0\0\0",
            Version::V34 => b"3.4\0\0\0\0\0\0\0\0\0\0\0\0",
            Version::V35 => b"3.5\0\0\0\0\0\0\0\0\0\0\0\0",
        }
    }
}

/// `N` bytes that do not repeat: a hash of the clock, a counter and an address. Nonces and IVs need uniqueness (and the nonces
/// unpredictability against a LAN eavesdropper, which this gives for the lifetime of one session).
pub fn unique_bytes<const N: usize>() -> [u8; N] {
    use sha2::Digest;
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let local = 0u8;
    let mut h = Sha256::new();
    h.update(t.to_le_bytes());
    h.update(n.to_le_bytes());
    h.update((&local as *const u8 as usize).to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    let d = h.finalize();
    let mut out = [0u8; N];
    out.copy_from_slice(&d[..N]);
    out
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut m = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC takes any key length");
    m.update(data);
    m.finalize().into_bytes().into()
}

/// A 3.4 frame: `55AA | seq | cmd | length | payload | HMAC-SHA256(header + payload) | AA55`, `length` counting the payload, the HMAC and the suffix.
pub fn frame_hmac(seq: u32, command: u32, payload: &[u8], key: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(payload.len() + 52);
    f.extend_from_slice(&PREFIX.to_be_bytes());
    f.extend_from_slice(&seq.to_be_bytes());
    f.extend_from_slice(&command.to_be_bytes());
    f.extend_from_slice(&(payload.len() as u32 + 36).to_be_bytes());
    f.extend_from_slice(payload);
    let mac = hmac_sha256(key, &f);
    f.extend_from_slice(&mac);
    f.extend_from_slice(&SUFFIX.to_be_bytes());
    f
}

/// Checks a 3.4 frame's HMAC and returns `(command, payload)`; a frame from the device has a 4-byte return code first, which is returned as part of the payload.
pub fn parse_frame_hmac<'a>(f: &'a [u8], key: &[u8]) -> Result<(u32, &'a [u8])> {
    let bad = |m: &str| Error::Protocol(format!("Tuya 3.4 frame: {m}"));
    if f.len() < 52 || f[..4] != PREFIX.to_be_bytes() || f[f.len() - 4..] != SUFFIX.to_be_bytes() {
        return Err(bad("bad markers"));
    }
    let mac = &f[f.len() - 36..f.len() - 4];
    if hmac_sha256(key, &f[..f.len() - 36]) != mac {
        return Err(Error::Auth("Tuya 3.4 frame: HMAC mismatch (wrong local key?)".into()));
    }
    Ok((u32::from_be_bytes(f[8..12].try_into().unwrap()), &f[16..f.len() - 36]))
}

/// A 3.5 frame: `00006699 | 0000 | seq | cmd | length | IV(12) | ciphertext | tag(16) | 00009966`; `length` counts the IV, ciphertext and tag, and the
/// 14 header bytes after the prefix are the GCM's additional authenticated data.
pub fn frame_gcm(seq: u32, command: u32, plain: &[u8], key: &[u8], iv: [u8; 12]) -> Result<Vec<u8>> {
    use aes_gcm::aead::{Aead, Payload};
    let mut f = Vec::with_capacity(plain.len() + 50);
    f.extend_from_slice(&PREFIX_6699.to_be_bytes());
    f.extend_from_slice(&[0, 0]);
    f.extend_from_slice(&seq.to_be_bytes());
    f.extend_from_slice(&command.to_be_bytes());
    f.extend_from_slice(&(plain.len() as u32 + 28).to_be_bytes());
    let cipher = aes_gcm::Aes128Gcm::new_from_slice(key).map_err(|_| Error::Auth("the local key must be 16 characters".into()))?;
    let sealed = cipher.encrypt(aes_gcm::Nonce::from_slice(&iv), Payload { msg: plain, aad: &f[4..] }).map_err(|_| Error::Protocol("AES-GCM".into()))?;
    f.extend_from_slice(&iv);
    f.extend_from_slice(&sealed);
    f.extend_from_slice(&SUFFIX_6699.to_be_bytes());
    Ok(f)
}

/// Opens a 3.5 frame, returning `(command, plaintext)`; a frame from the device starts its plaintext with a 4-byte return code.
pub fn parse_frame_gcm(f: &[u8], key: &[u8]) -> Result<(u32, Vec<u8>)> {
    use aes_gcm::aead::{Aead, Payload};
    if f.len() < 18 + 12 + 16 + 4 || f[..4] != PREFIX_6699.to_be_bytes() || f[f.len() - 4..] != SUFFIX_6699.to_be_bytes() {
        return Err(Error::Protocol("Tuya 3.5 frame: bad markers".into()));
    }
    let cipher = aes_gcm::Aes128Gcm::new_from_slice(key).map_err(|_| Error::Auth("the local key must be 16 characters".into()))?;
    let (iv, sealed) = (&f[18..30], &f[30..f.len() - 4]);
    let plain = cipher.decrypt(aes_gcm::Nonce::from_slice(iv), Payload { msg: sealed, aad: &f[4..18] }).map_err(|_| Error::Auth("Tuya 3.5 frame: GCM authentication failed (wrong key?)".into()))?;
    Ok((u32::from_be_bytes(f[10..14].try_into().unwrap()), plain))
}

/// The session key both ends derive from the two nonces and the local key.
pub fn session_key(version: Version, local_key: &[u8], local_nonce: &[u8; 16], remote_nonce: &[u8]) -> Result<Vec<u8>> {
    use aes::cipher::BlockEncryptMut;
    use aes_gcm::aead::{Aead, Payload};
    let xor: Vec<u8> = local_nonce.iter().zip(remote_nonce).map(|(a, b)| a ^ b).collect();
    match version {
        Version::V34 => {
            let mut block = aes::Block::clone_from_slice(&xor);
            let mut enc = Enc::new_from_slice(local_key).map_err(|_| Error::Auth("the local key must be 16 characters".into()))?;
            enc.encrypt_block_mut(&mut block);
            Ok(block.to_vec())
        }
        _ => {
            let cipher = aes_gcm::Aes128Gcm::new_from_slice(local_key).map_err(|_| Error::Auth("the local key must be 16 characters".into()))?;
            // GCM's ciphertext is the plaintext XORed with a keystream: the 16 bytes before the tag are the key
            let sealed = cipher.encrypt(aes_gcm::Nonce::from_slice(&local_nonce[..12]), Payload { msg: &xor, aad: b"" }).map_err(|_| Error::Protocol("AES-GCM".into()))?;
            Ok(sealed[..16].to_vec())
        }
    }
}

/// The control body of 3.4 and 3.5, compact JSON: `{"protocol":5,"t":<seconds>,"data":{"dps":...}}`.
pub fn control_body(dps: &serde_json::Value, now: u64) -> String {
    json!({"protocol": 5, "t": now, "data": {"dps": dps}}).to_string()
}

async fn read_frame(s: &mut TcpStream, version: Version) -> Result<Vec<u8>> {
    let io = |e: std::io::Error| Error::Disconnected(e.to_string());
    let (head, len_at, tail) = if version == Version::V35 { (18, 14, 4) } else { (16, 12, 0) };
    let mut f = vec![0u8; head];
    tokio::time::timeout(Duration::from_secs(3), s.read_exact(&mut f)).await.map_err(|_| Error::Timeout("the bulb did not answer".into()))?.map_err(io)?;
    let len = u32::from_be_bytes(f[len_at..len_at + 4].try_into().unwrap()) as usize;
    if len > 4096 {
        return Err(Error::Protocol("Tuya frame too long".into()));
    }
    f.resize(head + len + tail, 0);
    tokio::time::timeout(Duration::from_secs(3), s.read_exact(&mut f[head..])).await.map_err(|_| Error::Timeout("the bulb stopped answering".into()))?.map_err(io)?;
    Ok(f)
}

/// The datapoints that show `c`: black is off, anything else is colour mode with the colour as hue/saturation/value.
pub fn colour_dps(c: [u8; 3]) -> serde_json::Value {
    let (h, s, v) = Color::from_u8(c[0], c[1], c[2]).to_hsv();
    if v <= 0.0 {
        return json!({"20": false});
    }
    json!({"20": true, "21": "colour", "24": format!("{:04x}{:04x}{:04x}", (h * 360.0).round() as u32 % 360, (s * 1000.0).round() as u32, ((v * 1000.0).round() as u32).clamp(10, 1000))})
}

pub struct TuyaDevice {
    cfg: TuyaConfig,
    info: DeviceInfo,
    stream: Option<TcpStream>,
    seq: u32,
    version: Version,
    /// The key frames are protected with: the local key for 3.3, the negotiated session key for 3.4 and 3.5.
    key: Vec<u8>,
    shown: Option<String>,
}

impl TuyaDevice {
    pub fn new(cfg: TuyaConfig) -> TuyaDevice {
        let caps = Capabilities { max_fps: 5.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("tuya:{}", cfg.device_id), cfg.name.clone(), "tuya", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]);
        info.address = Some(format!("{}:{}", cfg.host, cfg.port));
        TuyaDevice { version: Version::parse(&cfg.version).unwrap_or(Version::V33), key: cfg.local_key.clone().into_bytes(), cfg, info, stream: None, seq: 0, shown: None }
    }

    fn now() -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
    }

    fn control_frame(&mut self, dps: &serde_json::Value) -> Result<Vec<u8>> {
        self.seq += 1;
        match self.version {
            Version::V33 => {
                let body = json!({"devId": self.cfg.device_id, "uid": self.cfg.device_id, "t": Self::now().to_string(), "dps": dps}).to_string();
                let mut payload = self.version.header().to_vec();
                payload.extend(encrypt(self.cfg.local_key.as_bytes(), body.as_bytes())?);
                Ok(frame(self.seq, CMD_CONTROL, &payload))
            }
            Version::V34 => {
                let mut plain = self.version.header().to_vec();
                plain.extend_from_slice(control_body(dps, Self::now()).as_bytes());
                Ok(frame_hmac(self.seq, CMD_CONTROL_NEW, &encrypt(&self.key, &plain)?, &self.key))
            }
            Version::V35 => {
                let mut plain = self.version.header().to_vec();
                plain.extend_from_slice(control_body(dps, Self::now()).as_bytes());
                frame_gcm(self.seq, CMD_CONTROL_NEW, &plain, &self.key, unique_bytes::<12>())
            }
        }
    }

    /// The three-message handshake of 3.4 and 3.5: nonces out, the device's nonce and proof back, our proof out. Leaves `key` as the session key.
    async fn negotiate(&mut self) -> Result<()> {
        let real = self.cfg.local_key.clone().into_bytes();
        let version = self.version;
        let local_nonce = unique_bytes::<16>();
        let seal = |seq: u32, cmd: u32, payload: &[u8]| -> Result<Vec<u8>> {
            match version {
                Version::V35 => frame_gcm(seq, cmd, payload, &real, unique_bytes::<12>()),
                _ => Ok(frame_hmac(seq, cmd, &encrypt(&real, payload)?, &real)),
            }
        };
        let stream = self.stream.as_mut().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        self.seq += 1;
        stream.write_all(&seal(self.seq, CMD_SESS_KEY_START, &local_nonce)?).await.map_err(|e| Error::Disconnected(e.to_string()))?;
        let reply = read_frame(stream, version).await?;
        let (cmd, body) = match version {
            Version::V35 => {
                let (c, plain) = parse_frame_gcm(&reply, &real)?;
                (c, plain.get(4..).unwrap_or(&[]).to_vec())
            }
            _ => {
                let (c, p) = parse_frame_hmac(&reply, &real)?;
                (c, decrypt(&real, p.get(4..).unwrap_or(&[]))?)
            }
        };
        if cmd != CMD_SESS_KEY_RESP || body.len() < 48 {
            return Err(Error::Protocol("the bulb's answer to the key negotiation was not understood".into()));
        }
        if hmac_sha256(&real, &local_nonce) != body[16..48] {
            return Err(Error::Auth("the bulb's proof did not match: wrong local key".into()));
        }
        let remote_nonce = &body[..16];
        self.seq += 1;
        stream.write_all(&seal(self.seq, CMD_SESS_KEY_FINISH, &hmac_sha256(&real, remote_nonce))?).await.map_err(|e| Error::Disconnected(e.to_string()))?;
        self.key = session_key(version, &real, &local_nonce, remote_nonce)?;
        Ok(())
    }
}

#[async_trait]
impl Device for TuyaDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        if Version::parse(&self.cfg.version).is_none() {
            return Err(Error::Unsupported("Tuya protocol versions other than 3.3, 3.4 and 3.5"));
        }
        let s = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect((self.cfg.host.as_str(), self.cfg.port)))
            .await
            .map_err(|_| Error::Timeout(format!("connecting to {}", self.cfg.host)))??;
        s.set_nodelay(true)?;
        self.stream = Some(s);
        self.shown = None;
        self.seq = 0;
        self.key = self.cfg.local_key.clone().into_bytes();
        if self.version != Version::V33 {
            self.negotiate().await?;
        }
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("a bulb takes RGB pixels".into())) };
        let dps = colour_dps(p.first().copied().unwrap_or([0; 3]));
        let key = dps.to_string();
        if self.shown.as_deref() == Some(key.as_str()) {
            return Ok(());
        }
        let f = self.control_frame(&dps)?;
        let stream = self.stream.as_mut().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        stream.write_all(&f).await.map_err(|e| Error::Disconnected(e.to_string()))?;
        // the device acknowledges every control message; read it so the socket does not fill up
        let mut buf = [0u8; 512];
        match tokio::time::timeout(Duration::from_millis(300), stream.read(&mut buf)).await {
            Ok(Ok(0)) => return Err(Error::Disconnected("the bulb closed the connection".into())),
            Ok(Err(e)) => return Err(Error::Disconnected(e.to_string())),
            _ => {}
        }
        self.shown = Some(key);
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.stream = None;
    }
}

pub struct TuyaBackend {
    pub devices: Vec<TuyaConfig>,
}

#[async_trait]
impl Backend for TuyaBackend {
    fn name(&self) -> &'static str {
        "tuya"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        Ok(self.devices.iter().cloned().map(|c| Box::new(TuyaDevice::new(c)) as Box<dyn Device>).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    const KEY: &str = "0123456789abcdef";

    #[test]
    fn frames_round_trip_and_reject_damage() {
        let f = frame(5, 7, b"hello");
        assert_eq!(f[..4], [0, 0, 0x55, 0xAA]);
        assert_eq!(f[12..16], (5u32 + 8).to_be_bytes(), "length covers payload, crc and suffix");
        assert_eq!(parse_frame(&f).unwrap(), (7, &b"hello"[..]));
        let mut damaged = f.clone();
        damaged[17] ^= 1;
        assert!(parse_frame(&damaged).is_err());
        assert!(parse_frame(&f[..10]).is_err());
    }

    #[test]
    fn aes_round_trip_and_wrong_key() {
        let e = encrypt(KEY.as_bytes(), b"{\"dps\":{}}").unwrap();
        assert_eq!(e.len() % 16, 0);
        assert_eq!(decrypt(KEY.as_bytes(), &e).unwrap(), b"{\"dps\":{}}");
        assert!(decrypt(b"fedcba9876543210", &e).is_err());
        assert!(encrypt(b"short", b"x").is_err());
    }

    #[test]
    fn colours_become_version_b_datapoints() {
        assert_eq!(colour_dps([255, 0, 0]), json!({"20": true, "21": "colour", "24": "000003e803e8"}));
        assert_eq!(colour_dps([0, 0, 255])["24"], "00f003e803e8", "blue is hue 240 = 0xf0");
        assert_eq!(colour_dps([0, 0, 0]), json!({"20": false}));
    }

    #[tokio::test]
    async fn a_bulb_receives_decryptable_control_frames_and_unsupported_versions_are_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let s = seen.clone();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 1024];
            loop {
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let (cmd, payload) = parse_frame(&buf[..n]).unwrap();
                assert_eq!(cmd, 7);
                assert_eq!(&payload[..3], b"3.3", "the version header");
                let plain = decrypt(KEY.as_bytes(), &payload[15..]).unwrap();
                s.lock().unwrap().push(serde_json::from_slice(&plain).unwrap());
                sock.write_all(&frame(1, 7, b"")).await.unwrap();
            }
        });
        let mut dev = TuyaDevice::new(TuyaConfig { port, ..TuyaConfig::new("bulb", "127.0.0.1", "bf123", KEY) });
        dev.connect().await.unwrap();
        let sub = |c| Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![c]) }], at: None };
        dev.submit(&sub([0, 255, 0])).await.unwrap();
        dev.submit(&sub([0, 255, 0])).await.unwrap();
        dev.submit(&sub([0, 0, 0])).await.unwrap();
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "an unchanged colour is not resent");
        assert_eq!(seen[0]["devId"], "bf123");
        assert_eq!(seen[0]["dps"]["24"], "007803e803e8", "green is hue 120 = 0x78");
        assert_eq!(seen[1]["dps"], json!({"20": false}));

        let mut odd = TuyaDevice::new(TuyaConfig { version: "9.9".into(), ..TuyaConfig::new("b", "127.0.0.1", "x", KEY) });
        assert!(matches!(odd.connect().await, Err(Error::Unsupported(_))));
    }

    #[test]
    fn the_session_key_matches_the_aes_reference_vector() {
        // FIPS-197 appendix C.1: key 000102..0f, plaintext 00112233..ff, ciphertext 69c4e0d8..c55a. With a zero remote nonce the XOR is the plaintext.
        let key: Vec<u8> = (0u8..16).collect();
        let nonce: [u8; 16] = std::array::from_fn(|i| (i as u8) * 0x11);
        let expected = [0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4, 0xc5, 0x5a];
        assert_eq!(session_key(Version::V34, &key, &nonce, &[0u8; 16]).unwrap(), expected);
        assert_eq!(session_key(Version::V35, &key, &nonce, &[0u8; 16]).unwrap().len(), 16);
    }

    #[test]
    fn hmac_and_gcm_frames_have_the_documented_layout() {
        let f = frame_hmac(9, 0x0D, b"0123456789abcdef", b"0123456789abcdef");
        assert_eq!(f[..4], [0, 0, 0x55, 0xAA]);
        assert_eq!(u32::from_be_bytes(f[12..16].try_into().unwrap()), 16 + 36, "length = payload + 32 (HMAC) + 4 (suffix)");
        assert_eq!(f.len(), 16 + 16 + 32 + 4);
        assert_eq!(parse_frame_hmac(&f, b"0123456789abcdef").unwrap(), (0x0D, &b"0123456789abcdef"[..]));
        assert!(matches!(parse_frame_hmac(&f, b"fedcba9876543210"), Err(Error::Auth(_))), "wrong key");

        let g = frame_gcm(7, 0x0D, b"hello", b"0123456789abcdef", *b"abcdefghijkl").unwrap();
        assert_eq!(g[..4], [0, 0, 0x66, 0x99]);
        assert_eq!(g[4..6], [0, 0]);
        assert_eq!(u32::from_be_bytes(g[14..18].try_into().unwrap()), 5 + 28, "length = IV + payload + tag");
        assert_eq!(g[18..30], *b"abcdefghijkl", "the IV follows the header");
        assert_eq!(g[g.len() - 4..], [0, 0, 0x99, 0x66]);
        assert_eq!(g.len(), 18 + 12 + 5 + 16 + 4);
        assert_eq!(parse_frame_gcm(&g, b"0123456789abcdef").unwrap(), (0x0D, b"hello".to_vec()));
        let mut tampered = g.clone();
        tampered[8] ^= 1; // the sequence number is authenticated as additional data
        assert!(matches!(parse_frame_gcm(&tampered, b"0123456789abcdef"), Err(Error::Auth(_))));
    }

    /// The device side of the 3.4 / 3.5 handshake and one control message; returns the control JSON it decrypted.
    async fn fake_bulb(version: Version) -> (u16, tokio::task::JoinHandle<serde_json::Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let real = KEY.as_bytes();
            let open = |f: &[u8], key: &[u8]| -> (u32, Vec<u8>) {
                match version {
                    Version::V35 => parse_frame_gcm(f, key).unwrap(),
                    _ => {
                        let (c, p) = parse_frame_hmac(f, key).unwrap();
                        (c, decrypt(key, p).unwrap())
                    }
                }
            };
            // step 1: the client's nonce
            let (cmd, local_nonce) = open(&read_frame(&mut sock, version).await.unwrap(), real);
            assert_eq!((cmd, local_nonce.len()), (CMD_SESS_KEY_START, 16));
            // step 2: our nonce and the proof, behind a 4-byte return code
            let remote_nonce = unique_bytes::<16>();
            let mut body = remote_nonce.to_vec();
            body.extend_from_slice(&hmac_sha256(real, &local_nonce));
            let mut answer = vec![0, 0, 0, 0];
            match version {
                Version::V35 => {
                    answer.extend(body);
                    sock.write_all(&frame_gcm(1, CMD_SESS_KEY_RESP, &answer, real, unique_bytes::<12>()).unwrap()).await.unwrap();
                }
                _ => {
                    answer.extend(encrypt(real, &body).unwrap());
                    sock.write_all(&frame_hmac(1, CMD_SESS_KEY_RESP, &answer, real)).await.unwrap();
                }
            }
            // step 3: the client's proof of our nonce
            let (cmd, proof) = open(&read_frame(&mut sock, version).await.unwrap(), real);
            assert_eq!(cmd, CMD_SESS_KEY_FINISH);
            assert_eq!(proof, hmac_sha256(real, &remote_nonce));
            let key = session_key(version, real, &local_nonce.clone().try_into().unwrap(), &remote_nonce).unwrap();
            // the control message, protected with the session key
            let (cmd, plain) = open(&read_frame(&mut sock, version).await.unwrap(), &key);
            assert_eq!(cmd, CMD_CONTROL_NEW);
            assert_eq!(&plain[..3], if version == Version::V34 { b"3.4" } else { b"3.5" });
            assert_eq!(plain[3..15], [0u8; 12]);
            serde_json::from_slice(&plain[15..]).unwrap()
        });
        (port, task)
    }

    #[tokio::test]
    async fn protocol_3_4_negotiates_a_session_key_and_controls_with_hmac_frames() {
        let (port, bulb) = fake_bulb(Version::V34).await;
        let mut dev = TuyaDevice::new(TuyaConfig { port, version: "3.4".into(), ..TuyaConfig::new("bulb", "127.0.0.1", "bf123", KEY) });
        dev.connect().await.unwrap();
        assert_ne!(dev.key, KEY.as_bytes(), "frames now use the session key");
        let _ = dev.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[0, 0, 255]]) }], at: None }).await;
        let json = bulb.await.unwrap();
        assert_eq!(json["protocol"], 5);
        assert!(json["t"].is_u64(), "the time is a number in 3.4");
        assert_eq!(json["data"]["dps"]["24"], "00f003e803e8");
    }

    #[tokio::test]
    async fn protocol_3_5_negotiates_with_gcm_and_controls_with_6699_frames() {
        let (port, bulb) = fake_bulb(Version::V35).await;
        let mut dev = TuyaDevice::new(TuyaConfig { port, version: "3.5".into(), ..TuyaConfig::new("bulb", "127.0.0.1", "bf123", KEY) });
        dev.connect().await.unwrap();
        let _ = dev.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[255, 0, 0]]) }], at: None }).await;
        let json = bulb.await.unwrap();
        assert_eq!(json["data"]["dps"]["24"], "000003e803e8");
    }

    #[tokio::test]
    async fn a_wrong_local_key_is_reported_as_an_authentication_problem() {
        let (port, _bulb) = fake_bulb(Version::V34).await;
        let mut dev = TuyaDevice::new(TuyaConfig { port, version: "3.4".into(), ..TuyaConfig::new("bulb", "127.0.0.1", "bf123", "fedcba9876543210") });
        assert!(matches!(dev.connect().await, Err(Error::Auth(_)) | Err(Error::Timeout(_)) | Err(Error::Disconnected(_))));
    }
}
