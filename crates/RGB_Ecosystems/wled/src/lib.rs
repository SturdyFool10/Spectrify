//! WLED controllers: pixels stream over **DDP** (UDP port 4048; far lighter than HTTP and no per-frame JSON), and
//! the LED count and name come from WLED's JSON API (`/json/info`) unless given. A strip is a strip; a 2D matrix is a
//! matrix in logical row-major order (WLED applies its own panel wiring to realtime data).
//!
//! WLED drops back to its own effect when no realtime data arrives for its timeout (2.5 s by default), so the fixture
//! keeps re-sending the last frame once a second.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::UdpSocket;

pub const DDP_PORT: u16 = 4048;
/// Pixels per DDP packet: 1440 data bytes keeps the datagram under a typical MTU.
const MAX_DATA: usize = 1440;

/// Splits `rgb` into DDP packets (10-byte header, RGB 8-bit, destination 1). The push flag is set on the last one, so
/// the controller shows the whole frame at once.
pub fn ddp_packets(rgb: &[u8], sequence: u8) -> Vec<Vec<u8>> {
    let chunks: Vec<&[u8]> = if rgb.is_empty() { vec![rgb] } else { rgb.chunks(MAX_DATA).collect() };
    let last = chunks.len() - 1;
    chunks
        .iter()
        .enumerate()
        .map(|(i, data)| {
            let mut p = Vec::with_capacity(10 + data.len());
            p.push(0x40 | u8::from(i == last)); // version 1, push on the last packet
            p.push(1 + (sequence % 15)); // 1..=15; 0 would mean "no sequence"
            p.push(0x0B); // data type: RGB, 8 bits per channel
            p.push(1); // destination: the default output
            p.extend_from_slice(&((i * MAX_DATA) as u32).to_be_bytes());
            p.extend_from_slice(&(data.len() as u16).to_be_bytes());
            p.extend_from_slice(data);
            p
        })
        .collect()
}

#[derive(Clone, Debug)]
pub struct WledConfig {
    pub name: Option<String>,
    pub host: String,
    pub http_port: u16,
    pub ddp_port: u16,
    /// LED count; read from the controller when `None`.
    pub leds: Option<usize>,
    /// `(width, height)` of a 2D matrix; `leds` then must equal `width * height`.
    pub matrix: Option<(usize, usize)>,
}

impl WledConfig {
    pub fn new(host: impl Into<String>) -> Self {
        WledConfig { name: None, host: host.into(), http_port: 80, ddp_port: DDP_PORT, leds: None, matrix: None }
    }
}

pub struct WledDevice {
    info: DeviceInfo,
    target: SocketAddr,
    socket: Option<UdpSocket>,
    sequence: u8,
}

impl WledDevice {
    pub async fn from_config(cfg: WledConfig) -> Result<WledDevice> {
        let (mut name, mut id, mut leds) = (cfg.name.clone(), format!("wled:{}", cfg.host), cfg.leds);
        if leds.is_none() || name.is_none() {
            let url = format!("http://{}:{}/json/info", cfg.host, cfg.http_port);
            let info: serde_json::Value = reqwest::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()
                .map_err(|e| Error::Other(e.to_string()))?
                .get(&url)
                .send()
                .await
                .map_err(|e| Error::Disconnected(format!("{url}: {e}")))?
                .json()
                .await
                .map_err(|e| Error::Protocol(format!("{url}: {e}")))?;
            leds = leds.or(info["leds"]["count"].as_u64().map(|n| n as usize));
            name = name.or(info["name"].as_str().map(str::to_string));
            if let Some(mac) = info["mac"].as_str() {
                id = format!("wled:{mac}");
            }
        }
        let leds = leds.ok_or_else(|| Error::Protocol("WLED did not report an LED count".into()))?;
        let shape = match cfg.matrix {
            Some((w, h)) if w * h == leds => Shape::matrix(w, h),
            _ => Shape::strip(leds),
        };
        let caps = Capabilities { max_fps: 60.0, keepalive: Some(Duration::from_secs(1)), ..Default::default() };
        let mut info = DeviceInfo::new(id, name.unwrap_or_else(|| cfg.host.clone()), "wled", vec![ChannelDesc::new("leds", shape).caps(caps)]);
        info.address = Some(cfg.host.clone());
        let target = tokio::net::lookup_host((cfg.host.as_str(), cfg.ddp_port)).await?.next().ok_or_else(|| Error::Disconnected(format!("cannot resolve {}", cfg.host)))?;
        Ok(WledDevice { info, target, socket: None, sequence: 0 })
    }
}

#[async_trait]
impl Device for WledDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let socket = UdpSocket::bind(if self.target.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).await?;
        socket.connect(self.target).await?;
        self.socket = Some(socket);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let socket = self.socket.as_ref().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("WLED takes RGB".into())) };
            self.sequence = self.sequence.wrapping_add(1);
            let flat: Vec<u8> = px.iter().flatten().copied().collect();
            for packet in ddp_packets(&flat, self.sequence) {
                socket.send(&packet).await?;
            }
        }
        Ok(())
    }
}

/// WLED controllers at known addresses, and (with `auto`) every one on the network.
#[derive(Default)]
pub struct WledBackend {
    pub devices: Vec<WledConfig>,
    /// Also use every WLED controller that announces itself over mDNS (`_wled._tcp`).
    pub auto: bool,
}

/// The WLED controllers on the network, found by mDNS.
pub async fn find(timeout: Duration) -> Vec<WledConfig> {
    discovery::mdns_browse("_wled._tcp.local.", timeout)
        .await
        .into_iter()
        .filter_map(|s| {
            let ip = s.address()?;
            Some(WledConfig { name: Some(s.name.clone()), http_port: s.port, ..WledConfig::new(ip.to_string()) })
        })
        .collect()
}

#[async_trait]
impl Backend for WledBackend {
    fn name(&self) -> &'static str {
        "wled"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        let mut devices = self.devices.clone();
        if self.auto {
            for f in find(timeout).await {
                if !devices.iter().any(|d| d.host == f.host) {
                    devices.push(f);
                }
            }
        }
        for cfg in &devices {
            match tokio::time::timeout(timeout, WledDevice::from_config(cfg.clone())).await {
                Ok(Ok(d)) => out.push(Box::new(d)),
                Ok(Err(e)) => tracing::warn!(host = %cfg.host, error = %e, "WLED not usable"),
                Err(_) => tracing::warn!(host = %cfg.host, "WLED did not answer in time"),
            }
        }
        Ok(out)
    }
}
