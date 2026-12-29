//! NightDriverStrip backend: the TCP transport (port 49152) over the `nightdriver-strip` packet builder.
//!
//! Everything the firmware offers is reachable through the generic [`rgb::Fixture`]:
//! * scheduled frames on the device's own clock (`SCHEDULING`; the clock offset is measured from the status replies)
//! * several channels in one write, each with its own shape
//! * audio band packets (`NATIVE_AUDIO`)
//! * telemetry from the 72-byte replies (`STATUS`: fps, buffer fill, watts, WiFi RSSI, brightness)
//! * keepalive so the device never drops the link (3 s) or falls back to its own effects
//! * reconnect with the firmware's required >= 1 s pause

use async_trait::async_trait;
use nightdriver_strip::prelude::{Channels, ChannelShape, Compression, Matrix, Options, ResponseDecoder, Strip, Timestamp, Topology};
use rgb::{AudioFrame, Backend, Capabilities, ChannelDesc, ChannelFrame, ClockSync, Device, DeviceInfo, Error, Features, Pixels, Result, Shape, Status, Submission};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::TcpStream;
use tracing::warn;

pub use nightdriver_strip::DEFAULT_PORT;

#[derive(Clone, Debug)]
pub struct NightDriverConfig {
    pub name: String,
    pub host: String,
    pub port: u16,
    /// `(width, height)` of each channel; a strip is `(leds, 1)`. Read them from the device's `/settings`.
    pub channels: Vec<(usize, usize)>,
    /// Number of audio bands the firmware was built with (`NUM_BANDS`, 16 by default); `0` = no audio.
    pub audio_bands: usize,
    pub max_fps: f32,
    /// zlib-compress packets when that is smaller.
    pub compress: bool,
}

impl NightDriverConfig {
    pub fn strip(name: impl Into<String>, host: impl Into<String>, leds: usize) -> Self {
        NightDriverConfig { name: name.into(), host: host.into(), port: DEFAULT_PORT, channels: vec![(leds, 1)], audio_bands: 16, max_fps: 60.0, compress: false }
    }

    pub fn matrix(name: impl Into<String>, host: impl Into<String>, width: usize, height: usize) -> Self {
        NightDriverConfig { channels: vec![(width, height)], ..Self::strip(name, host, 0) }
    }
}

#[derive(Default)]
struct LinkShared {
    clock: Mutex<ClockSync>,
    sent: Mutex<VecDeque<SystemTime>>,
    last: Mutex<Option<nightdriver_strip::Response>>,
    dead: AtomicBool,
}

struct Link {
    writer: OwnedWriteHalf,
    shared: Arc<LinkShared>,
    reader: tokio::task::JoinHandle<()>,
}

/// The LED count the firmware is configured to drive (`CONFIGURED_NUM_LEDS`, falling back to `ACTIVE_NUM_LEDS`) from its
/// `/statistics/static` JSON. A firmware compiled for more LEDs than it is configured for closes the socket on any frame
/// bigger than the configured count.
pub fn parse_configured_leds(json: &str) -> Option<usize> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    ["CONFIGURED_NUM_LEDS", "ACTIVE_NUM_LEDS"].iter().find_map(|k| v.get(k)?.as_u64()).map(|n| n as usize)
}

/// `/statistics/static` from a NightDriver's web server, or `None` when nothing there answers like one.
pub async fn fetch_static(host: &str, port: u16) -> Option<serde_json::Value> {
    let request = async {
        let mut s = TcpStream::connect((host, port)).await.ok()?;
        s.write_all(format!("GET /statistics/static HTTP/1.0\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes()).await.ok()?;
        let mut body = Vec::new();
        s.read_to_end(&mut body).await.ok()?;
        let text = String::from_utf8_lossy(&body).into_owned();
        serde_json::from_str(text.split_once("\r\n\r\n")?.1).ok()
    };
    tokio::time::timeout(Duration::from_secs(2), request).await.ok().flatten()
}

/// Asks the device's web server (port 80) how many LEDs it is configured for; `None` when it cannot be asked.
pub async fn fetch_configured_leds(host: &str) -> Option<usize> {
    fetch_static(host, 80).await.and_then(|v| parse_configured_leds(&v.to_string()))
}

/// A device config from a `/statistics/static` document: a strip, or a matrix when the firmware is configured for one. `None` for
/// anything that is not NightDriver firmware.
pub fn config_from_static(host: &str, v: &serde_json::Value) -> Option<NightDriverConfig> {
    let leds = parse_configured_leds(&v.to_string())?;
    v.get("MATRIX_WIDTH")?; // only NightDriver firmware reports this
    let name = format!("NightDriver {host}");
    let (w, h) = (v["CONFIGURED_MATRIX_WIDTH"].as_u64().unwrap_or(leds as u64) as usize, v["CONFIGURED_MATRIX_HEIGHT"].as_u64().unwrap_or(1) as usize);
    Some(if h > 1 && w * h == leds { NightDriverConfig::matrix(name, host, w, h) } else { NightDriverConfig::strip(name, host, leds) })
}

/// Probes `hosts` for NightDriver firmware (its web server on `http_port`), 64 at a time.
pub async fn find_among(hosts: Vec<String>, http_port: u16) -> Vec<NightDriverConfig> {
    use std::sync::Arc;
    let gate = Arc::new(tokio::sync::Semaphore::new(64));
    let tasks: Vec<_> = hosts
        .into_iter()
        .map(|h| {
            let gate = gate.clone();
            tokio::spawn(async move {
                let _permit = gate.acquire().await.ok()?;
                // a quick connect test first: most addresses on a subnet have nothing listening
                tokio::time::timeout(Duration::from_millis(400), TcpStream::connect((h.as_str(), http_port))).await.ok()?.ok()?;
                config_from_static(&h, &fetch_static(&h, http_port).await?)
            })
        })
        .collect();
    let mut out = Vec::new();
    for t in tasks {
        if let Ok(Some(c)) = t.await {
            out.push(c);
        }
    }
    out
}

/// The NightDriver devices on this machine's own subnets (a /24 or smaller).
pub async fn find() -> Vec<NightDriverConfig> {
    let hosts = tokio::task::spawn_blocking(|| discovery::local_hosts(512)).await.unwrap_or_default();
    find_among(hosts.into_iter().map(|h| h.to_string()).collect(), 80).await
}

pub struct NightDriver {
    cfg: NightDriverConfig,
    info: DeviceInfo,
    topology: Topology,
    link: Option<Link>,
    dropped_at: Option<Instant>,
}

impl NightDriver {
    pub fn new(cfg: NightDriverConfig) -> Self {
        let caps = Capabilities {
            max_fps: cfg.max_fps,
            features: Features::SCHEDULING.with(Features::STATUS).with(if cfg.audio_bands > 0 { Features::NATIVE_AUDIO } else { Features::NONE }),
            // the firmware closes the socket after 3 s of silence and returns to its own effects after ~1 s
            keepalive: Some(Duration::from_secs(1)),
            ..Capabilities::default()
        };
        let channels = cfg
            .channels
            .iter()
            .enumerate()
            .map(|(i, &(w, h))| ChannelDesc::new(format!("channel {i}"), if h <= 1 { Shape::strip(w) } else { Shape::matrix(w, h) }).caps(caps.clone()))
            .collect();
        let mut info = DeviceInfo::new(format!("nightdriver:{}:{}", cfg.host, cfg.port), cfg.name.clone(), "nightdriver", channels);
        info.address = Some(format!("{}:{}", cfg.host, cfg.port));
        let mut topology = Topology::from_channels(cfg.channels.iter().map(|&(w, h)| ChannelShape::new(w, h)));
        if cfg.audio_bands > 0 {
            topology = topology.audio(cfg.audio_bands);
        }
        NightDriver { cfg, info, topology, link: None, dropped_at: None }
    }

    fn link(&mut self) -> Result<&mut Link> {
        match &self.link {
            Some(l) if !l.shared.dead.load(Ordering::Relaxed) => {}
            _ => {
                self.drop_link();
                return Err(Error::Disconnected("link closed by device".into()));
            }
        }
        Ok(self.link.as_mut().unwrap())
    }

    fn drop_link(&mut self) {
        if let Some(l) = self.link.take() {
            l.reader.abort();
            self.dropped_at = Some(Instant::now());
        }
    }

    /// The stamp for a local show time: on the device clock when it is set, else `None` (hold locally).
    fn stamp(&self, at: SystemTime) -> Option<Timestamp> {
        let l = self.link.as_ref()?;
        let clock = l.shared.clock.lock().unwrap();
        clock.device_clock_set().then(|| {
            let mut t = at;
            // keep within what the device's frame ring can buffer (half of it, as the firmware docs advise)
            if let Some(r) = *l.shared.last.lock().unwrap() {
                let max = Duration::from_secs_f64(r.max_lead(self.cfg.max_fps as f64) * 0.5);
                let latest = SystemTime::now() + max;
                if max > Duration::ZERO && t > latest {
                    t = latest;
                }
            }
            Timestamp::at(clock.to_device(t))
        })
    }
}

fn io(e: std::io::Error) -> Error {
    Error::Disconnected(e.to_string())
}

#[async_trait]
impl Device for NightDriver {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        // After a drop the firmware re-creates its listener ~0.5 s later; connecting earlier can complete the
        // handshake and then be reset. Wait >= 1 s from the drop.
        if let Some(t) = self.dropped_at.take() {
            tokio::time::sleep_until(tokio::time::Instant::from_std(t + Duration::from_millis(1000))).await;
        }
        if let Some(configured) = fetch_configured_leds(&self.cfg.host).await {
            for (i, &(w, h)) in self.cfg.channels.iter().enumerate() {
                if w * h > configured {
                    warn!(device = %self.info.id, channel = i, requested = w * h, configured, "the device is configured for fewer LEDs than this channel has: it will close the link on every frame; raise its LED count or use a smaller strip");
                }
            }
        }
        let addr = (self.cfg.host.as_str(), self.cfg.port);
        let stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addr))
            .await
            .map_err(|_| Error::Timeout(format!("connecting to {}", self.cfg.host)))?
            .map_err(|e| {
                self.dropped_at = Some(Instant::now());
                io(e)
            })?;
        stream.set_nodelay(true).map_err(io)?;
        let (mut read, writer) = stream.into_split();
        let shared = Arc::new(LinkShared::default());
        let rs = shared.clone();
        // The device writes a reply per pixel frame with no timeout: it must be drained continuously.
        let reader = tokio::spawn(async move {
            let mut decoder = ResponseDecoder::new();
            let mut buf = [0u8; 4096];
            loop {
                match read.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        decoder.push(&buf[..n]);
                        let received = SystemTime::now();
                        for r in &mut decoder {
                            if let Some(sent) = rs.sent.lock().unwrap().pop_front() {
                                rs.clock.lock().unwrap().observe(sent, received, r.clock);
                            }
                            *rs.last.lock().unwrap() = Some(r);
                        }
                    }
                }
            }
            rs.dead.store(true, Ordering::Relaxed);
        });
        self.link = Some(Link { writer, shared, reader });
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        self.link()?;
        // Timestamps only work once the device reports a real wall clock; until then show on time ourselves.
        let ts = match s.at {
            None => Timestamp::immediate(),
            Some(at) => match self.stamp(at) {
                Some(t) => t,
                None => {
                    if let Ok(wait) = at.duration_since(SystemTime::now()) {
                        tokio::time::sleep(wait).await;
                    }
                    Timestamp::immediate()
                }
            },
        };
        let compression = if self.cfg.compress { Compression::Auto } else { Compression::None };
        let mut wire = Vec::new();
        let mut packets = 0;
        for ChannelFrame { channel, pixels } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("NightDriver takes RGB pixels".into())) };
            let rgb: Vec<u8> = px.iter().flatten().copied().collect();
            let opts = Options::new().channels(Channels::new(*channel as u32).map_err(|e| Error::Protocol(e.message().into()))?).at(ts).compression(compression);
            let packet = match self.info.channels[*channel].shape {
                Shape::Matrix { width, height } => {
                    let mut m = Matrix::new(width, height);
                    m.load_rgb(&rgb);
                    self.topology.packet(&m, opts)
                }
                _ => {
                    let mut st = Strip::new(px.len());
                    st.load_rgb(&rgb);
                    self.topology.packet(&st, opts)
                }
            }
            .map_err(|e| Error::Protocol(e.message().into()))?;
            wire.extend(packet);
            packets += 1;
        }
        let link = self.link()?;
        let now = SystemTime::now();
        link.shared.sent.lock().unwrap().extend(std::iter::repeat(now).take(packets));
        // one write per update, as the firmware expects
        link.writer.write_all(&wire).await.map_err(io)?;
        Ok(())
    }

    async fn audio(&mut self, audio: &AudioFrame) -> Result<()> {
        let bands = audio.bands_resampled(self.cfg.audio_bands);
        let packet = self.topology.peak_packet(&bands, Timestamp::immediate()).map_err(|e| Error::Protocol(e.message().into()))?;
        self.link()?.writer.write_all(&packet).await.map_err(io)
    }

    async fn poll_status(&mut self) -> Result<Option<Status>> {
        let link = self.link()?;
        let (r, rtt) = (*link.shared.last.lock().unwrap(), link.shared.clock.lock().unwrap().round_trip());
        let Some(r) = r else { return Ok(None) };
        let mut s = Status::default();
        s.latency = Some(rtt);
        for (k, v) in [
            ("fps", r.fps as f64),
            ("watts", r.watts as f64),
            ("buffer_size", r.buffer_size as f64),
            ("buffer_used", r.buffer_pos as f64),
            ("brightness", r.brightness),
            ("wifi_rssi", r.wifi_signal),
            ("flash_version", r.flash_version as f64),
        ] {
            s.extra.insert(k.into(), v);
        }
        Ok(Some(s))
    }

    async fn disconnect(&mut self) {
        self.drop_link();
    }
}

/// Backend over a configured list of devices. The firmware does not advertise itself, so `auto` probes this machine's own subnets for
/// its web server and keeps the hosts that answer like NightDriver firmware.
#[derive(Default)]
pub struct NightDriverBackend {
    pub devices: Vec<NightDriverConfig>,
    pub auto: bool,
}

#[async_trait]
impl Backend for NightDriverBackend {
    fn name(&self) -> &'static str {
        "nightdriver"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut devices = self.devices.clone();
        if self.auto {
            for f in find().await {
                if !devices.iter().any(|d| d.host == f.host) {
                    devices.push(f);
                }
            }
        }
        Ok(devices.into_iter().map(|c| Box::new(NightDriver::new(c)) as Box<dyn Device>).collect())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_configured_led_count() {
        assert_eq!(super::parse_configured_leds(r#"{"COMPILED_NUM_LEDS":322,"CONFIGURED_NUM_LEDS":300,"ACTIVE_NUM_LEDS":300}"#), Some(300));
        assert_eq!(super::parse_configured_leds(r#"{"ACTIVE_NUM_LEDS":150}"#), Some(150));
        assert_eq!(super::parse_configured_leds("nope"), None);
    }

    #[test]
    fn a_static_statistics_document_becomes_a_device_config() {
        // what a real strip answers (trimmed)
        let real: serde_json::Value = serde_json::from_str(r#"{"MATRIX_WIDTH":322,"MATRIX_HEIGHT":1,"CONFIGURED_MATRIX_WIDTH":322,"CONFIGURED_MATRIX_HEIGHT":1,"CONFIGURED_NUM_LEDS":322,"COMPILED_NUM_LEDS":322}"#).unwrap();
        let c = super::config_from_static("192.168.1.198", &real).unwrap();
        assert_eq!((c.name.as_str(), c.channels.clone(), c.port), ("NightDriver 192.168.1.198", vec![(322, 1)], 49152));
        let panel: serde_json::Value = serde_json::from_str(r#"{"MATRIX_WIDTH":64,"MATRIX_HEIGHT":32,"CONFIGURED_MATRIX_WIDTH":64,"CONFIGURED_MATRIX_HEIGHT":32,"CONFIGURED_NUM_LEDS":2048}"#).unwrap();
        assert_eq!(super::config_from_static("h", &panel).unwrap().channels, vec![(64, 32)]);
        assert!(super::config_from_static("h", &serde_json::json!({"CONFIGURED_NUM_LEDS": 10})).is_none(), "some other device with a similar field");
        assert!(super::config_from_static("h", &serde_json::json!({})).is_none());
    }

    #[tokio::test]
    async fn probing_keeps_only_hosts_that_answer_like_nightdriver() {
        async fn serve(body: &'static str) -> u16 {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = l.local_addr().unwrap().port();
            tokio::spawn(async move {
                loop {
                    let (mut s, _) = l.accept().await.unwrap();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 512];
                        let _ = s.read(&mut buf).await;
                        let _ = s.write_all(format!("HTTP/1.0 200 OK\r\n\r\n{body}").as_bytes()).await;
                    });
                }
            });
            port
        }
        let nd = serve(r#"{"MATRIX_WIDTH":10,"MATRIX_HEIGHT":1,"CONFIGURED_NUM_LEDS":10}"#).await;
        let other = serve(r#"{"hello":"world"}"#).await;
        assert_eq!(super::find_among(vec!["127.0.0.1".into()], nd).await.len(), 1);
        assert!(super::find_among(vec!["127.0.0.1".into()], other).await.is_empty());
        assert!(super::find_among(vec!["127.0.0.1".into()], 1).await.is_empty(), "nothing listening");
    }

    use super::*;
    use rgb::{Color, Fixture, FixtureConfig, Frame};
    use std::time::UNIX_EPOCH;
    use tokio::net::TcpListener;

    /// What the fake firmware saw.
    #[derive(Debug, Clone, PartialEq)]
    struct Seen {
        cmd: u16,
        mask: u16,
        count: u32,
        stamp_us: u64,
        payload: Vec<u8>,
    }

    /// A tiny stand-in for the ESP32: parses packets like `socketserver.cpp`, answers every pixel frame with a
    /// 72-byte status record whose clock runs `offset` seconds ahead of ours.
    async fn fake_device(offset: f64) -> (u16, Arc<Mutex<Vec<Seen>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let s2 = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let seen = s2.clone();
                tokio::spawn(async move {
                    loop {
                        let mut h = [0u8; 24];
                        if sock.read_exact(&mut h).await.is_err() {
                            return;
                        }
                        let cmd = u16::from_le_bytes([h[0], h[1]]);
                        let mask = u16::from_le_bytes([h[2], h[3]]);
                        let count = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
                        let secs = u64::from_le_bytes(h[8..16].try_into().unwrap());
                        let micros = u64::from_le_bytes(h[16..24].try_into().unwrap());
                        let len = if cmd == 3 { count as usize * 3 } else { count as usize };
                        let mut payload = vec![0u8; len];
                        if sock.read_exact(&mut payload).await.is_err() {
                            return;
                        }
                        seen.lock().unwrap().push(Seen { cmd, mask, count, stamp_us: secs * 1_000_000 + micros, payload });
                        if cmd == 3 {
                            let mut r = [0u8; 72];
                            r[0..4].copy_from_slice(&72u32.to_le_bytes());
                            r[12..16].copy_from_slice(&7u32.to_le_bytes());
                            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() + offset;
                            r[16..24].copy_from_slice(&now.to_le_bytes());
                            r[40..48].copy_from_slice(&0.5f64.to_le_bytes());
                            r[56..60].copy_from_slice(&24u32.to_le_bytes());
                            r[64..68].copy_from_slice(&30u32.to_le_bytes());
                            r[68..72].copy_from_slice(&12u32.to_le_bytes());
                            if sock.write_all(&r).await.is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });
        (port, seen)
    }

    fn config(port: u16) -> NightDriverConfig {
        NightDriverConfig { port, ..NightDriverConfig::matrix("panel", "127.0.0.1", 8, 4) }
    }

    #[tokio::test]
    async fn any_frame_reaches_the_firmware_as_a_row_major_packet() {
        let (port, seen) = fake_device(0.0).await;
        let fx = Fixture::spawn(Box::new(NightDriver::new(config(port))), FixtureConfig::default());
        let mut f = Frame::strip(200); // not even the same shape
        f.gradient(Color::RED, Color::BLUE);
        fx.present(&f);
        tokio::time::sleep(Duration::from_millis(300)).await;
        let seen = seen.lock().unwrap();
        let p = seen.iter().find(|p| p.cmd == 3).expect("pixel packet");
        assert_eq!((p.mask, p.count, p.payload.len()), (1, 32, 96));
        assert_eq!(p.stamp_us, 0, "immediate");
        assert!(p.payload[0] > 225 && p.payload[2] < 30, "left edge red");
        assert!(p.payload[93] < 30 && p.payload[95] > 225, "right edge blue");
    }

    #[tokio::test]
    async fn scheduled_frames_are_stamped_on_the_device_clock() {
        let (port, seen) = fake_device(37.5).await;
        let cfg = FixtureConfig { lead: Duration::from_millis(200), ..Default::default() };
        let fx = Fixture::spawn(Box::new(NightDriver::new(config(port))), cfg);
        let mut f = Frame::matrix(8, 4);
        f.fill(Color::GREEN);
        // The first frames teach the clock offset; later ones must carry device-clock stamps.
        for _ in 0..12 {
            fx.present(&f);
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        let local_now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as u64;
        let seen = seen.lock().unwrap();
        let stamped = seen.iter().rev().find(|p| p.cmd == 3 && p.stamp_us != 0).expect("a stamped packet");
        let ahead = stamped.stamp_us as i64 - local_now as i64;
        assert!((37_500_000..38_300_000).contains(&ahead), "stamp is {ahead} us ahead of local");
    }

    #[tokio::test]
    async fn audio_bands_and_status_work_through_the_fixture() {
        let (port, seen) = fake_device(0.0).await;
        let fx = Fixture::spawn(Box::new(NightDriver::new(config(port))), FixtureConfig::default());
        let mut f = Frame::matrix(8, 4);
        f.fill(Color::WHITE);
        fx.present(&f);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut a = AudioFrame::silence(32);
        a.bands = (0..32).map(|i| i as f32 / 31.0).collect();
        fx.push_audio(&a);
        tokio::time::sleep(Duration::from_millis(1300)).await;
        let seen = seen.lock().unwrap();
        let audio = seen.iter().find(|p| p.cmd == 4).expect("audio packet");
        assert_eq!(audio.count, 64, "16 bands x 4 bytes, resampled from 32");
        let st = fx.status().borrow().clone();
        assert!(st.connected && st.frames_sent >= 1);
        assert_eq!(st.extra.get("watts"), Some(&12.0));
        assert_eq!(st.extra.get("buffer_size"), Some(&24.0));
    }

    #[tokio::test]
    async fn keepalive_keeps_the_device_from_timing_out() {
        let (port, seen) = fake_device(0.0).await;
        let fx = Fixture::spawn(Box::new(NightDriver::new(config(port))), FixtureConfig::default());
        let mut f = Frame::matrix(8, 4);
        f.fill(Color::BLUE);
        fx.present(&f);
        tokio::time::sleep(Duration::from_millis(1700)).await;
        assert!(seen.lock().unwrap().iter().filter(|p| p.cmd == 3).count() >= 3, "frame must be re-sent without any new present()");
    }

    #[tokio::test]
    async fn reconnects_after_the_device_drops_the_link() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let a2 = accepted.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else { return };
                let n = a2.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut b = [0u8; 4096];
                    if n == 0 {
                        let _ = sock.read(&mut b).await; // take one packet, then hang up like a firmware reset
                    } else {
                        while sock.read(&mut b).await.map(|n| n > 0).unwrap_or(false) {}
                    }
                });
            }
        });
        let cfg = FixtureConfig { reconnect_initial: Duration::from_millis(50), ..Default::default() };
        let fx = Fixture::spawn(Box::new(NightDriver::new(config(port))), cfg);
        let mut f = Frame::matrix(8, 4);
        f.fill(Color::RED);
        fx.present(&f);
        tokio::time::sleep(Duration::from_millis(3500)).await;
        assert!(accepted.load(Ordering::SeqCst) >= 2, "must reconnect");
        assert!(fx.status().borrow().connected);
    }
}
