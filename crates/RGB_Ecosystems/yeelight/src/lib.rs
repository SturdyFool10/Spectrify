//! Yeelight bulbs and strips over their LAN protocol (TCP, JSON lines, port 55443; "LAN Control" must be enabled in
//! the Yeelight app).
//!
//! Plain commands are limited to 60 a minute, far too slow for animation, so the device is switched into **music
//! mode**: we listen on a local port, tell the bulb to connect back (`set_music`), and over that second connection it
//! accepts commands without the limit. If the bulb cannot reach us the device falls back to the limited control
//! connection and sends at most one command a second.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::json;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

pub const PORT: u16 = 55443;

#[derive(Clone, Debug)]
pub struct YeelightConfig {
    pub name: String,
    pub addr: SocketAddr,
    /// Use music mode (recommended).
    pub music_mode: bool,
}

impl YeelightConfig {
    pub fn new(name: impl Into<String>, addr: SocketAddr) -> Self {
        YeelightConfig { name: name.into(), addr, music_mode: true }
    }
}

/// `set_scene ["color", rgb, brightness]`: colour and brightness in one command, and it switches the light on.
pub fn scene(id: u64, c: [u8; 3]) -> String {
    let max = c.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return json!({"id": id, "method": "set_power", "params": ["off", "sudden"]}).to_string();
    }
    let k = 255.0 / max as f32;
    let [r, g, b] = c.map(|v| (v as f32 * k).round().min(255.0) as u32);
    let level = ((max as f32 / 255.0) * 100.0).round().clamp(1.0, 100.0) as u32;
    json!({"id": id, "method": "set_scene", "params": ["color", (r << 16) | (g << 8) | b, level]}).to_string()
}

pub struct YeelightDevice {
    info: DeviceInfo,
    cfg: YeelightConfig,
    control: Option<TcpStream>,
    music: Option<TcpStream>,
    next_id: u64,
    last_plain: Option<Instant>,
}

impl YeelightDevice {
    pub fn new(cfg: YeelightConfig) -> Self {
        let caps = Capabilities { max_fps: if cfg.music_mode { 20.0 } else { 1.0 }, ..Default::default() };
        let mut info = DeviceInfo::new(format!("yeelight:{}", cfg.addr.ip()), cfg.name.clone(), "yeelight", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]);
        info.address = Some(cfg.addr.to_string());
        YeelightDevice { info, cfg, control: None, music: None, next_id: 1, last_plain: None }
    }

    async fn start_music_mode(&mut self) -> Result<TcpStream> {
        let control = self.control.as_mut().ok_or_else(|| Error::Disconnected("no control connection".into()))?;
        let local = control.local_addr()?;
        let listener = TcpListener::bind((local.ip(), 0)).await?;
        let port = listener.local_addr()?.port();
        let request = json!({"id": 0, "method": "set_music", "params": [1, local.ip().to_string(), port]}).to_string() + "\r\n";
        control.write_all(request.as_bytes()).await?;
        let (stream, _) = tokio::time::timeout(Duration::from_secs(3), listener.accept()).await.map_err(|_| Error::Timeout("the bulb did not connect back for music mode".into()))??;
        stream.set_nodelay(true).ok();
        Ok(stream)
    }
}

#[async_trait]
impl Device for YeelightDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(self.cfg.addr))
            .await
            .map_err(|_| Error::Timeout(format!("connecting to {}", self.cfg.addr)))?
            .map_err(|e| Error::Disconnected(e.to_string()))?;
        stream.set_nodelay(true).ok();
        self.control = Some(stream);
        self.music = None;
        if self.cfg.music_mode {
            match self.start_music_mode().await {
                Ok(m) => self.music = Some(m),
                Err(e) => tracing::warn!(device = %self.cfg.name, error = %e, "music mode unavailable; limited to one command a second"),
            }
        }
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("Yeelight takes RGB".into())) };
            self.next_id += 1;
            let line = scene(self.next_id, px[0]) + "\r\n";
            let stream = match (&mut self.music, &mut self.control) {
                (Some(m), _) => m,
                (None, Some(c)) => {
                    // without music mode the bulb enforces its command limit: stay under it
                    if self.last_plain.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
                        continue;
                    }
                    self.last_plain = Some(Instant::now());
                    c
                }
                (None, None) => return Err(Error::Disconnected("not connected".into())),
            };
            stream.write_all(line.as_bytes()).await.map_err(|e| Error::Disconnected(e.to_string()))?;
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.music = None;
        self.control = None;
    }
}

/// Yeelight bulbs answer an SSDP search on port 1982 (not the usual 1900) for `wifi_bulb`.
pub const SSDP_PORT: u16 = 1982;

/// A bulb from an SSDP reply: its `Location` is `yeelight://<ip>:<port>`.
pub fn from_reply(headers: &std::collections::HashMap<String, String>) -> Option<YeelightConfig> {
    let addr: SocketAddr = headers.get("location")?.strip_prefix("yeelight://")?.parse().ok()?;
    let name = headers.get("name").filter(|n| !n.is_empty()).cloned().or_else(|| headers.get("model").map(|m| format!("Yeelight {m}"))).unwrap_or_else(|| "Yeelight".into());
    Some(YeelightConfig::new(name, addr))
}

/// The bulbs that answer an SSDP search sent to `dest`.
pub async fn find_at(dest: SocketAddr, timeout: Duration) -> Vec<YeelightConfig> {
    discovery::ssdp_search(dest, "wifi_bulb", timeout).await.iter().filter_map(|r| from_reply(&r.headers)).collect()
}

/// The bulbs on the network.
pub async fn find(timeout: Duration) -> Vec<YeelightConfig> {
    find_at(SocketAddr::new(discovery::SSDP_ADDR.ip(), SSDP_PORT), timeout).await
}

/// Configured bulbs, and (with `auto`) every one that answers the SSDP search. Turn "LAN Control" on in the Yeelight app first.
#[derive(Default)]
pub struct YeelightBackend {
    pub devices: Vec<YeelightConfig>,
    pub auto: bool,
}

#[async_trait]
impl Backend for YeelightBackend {
    fn name(&self) -> &'static str {
        "yeelight"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut devices = self.devices.clone();
        if self.auto {
            for f in find(timeout).await {
                if !devices.iter().any(|d| d.addr.ip() == f.addr.ip()) {
                    devices.push(f);
                }
            }
        }
        Ok(devices.into_iter().map(|c| Box::new(YeelightDevice::new(c)) as Box<dyn Device>).collect())
    }
}
