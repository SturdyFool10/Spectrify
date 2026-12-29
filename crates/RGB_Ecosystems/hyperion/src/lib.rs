//! Hyperion (and HyperHDR) ambient-lighting servers as an output: Spectrify renders a small picture of what the canvas
//! shows and sends it as an `image` command over Hyperion's JSON server (TCP, port 19444); Hyperion samples that
//! picture at the edges where its LEDs are, exactly as it would a TV capture. That makes every Hyperion-driven strip
//! (WS281x on a Pi, ESP-based controllers, ...) a [`Shape::Matrix`] fixture you can place on the canvas.
//!
//! Hyperion shows the image at the priority given (default 50) until it is cleared or a higher-priority source takes
//! over; the device clears its priority when it disconnects.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::json;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub const PORT: u16 = 19444;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding.
pub fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

#[derive(Clone, Debug)]
pub struct HyperionConfig {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub priority: u8,
    /// Size of the picture sent; Hyperion rescales it to its own grid, so modest is fine.
    pub width: usize,
    pub height: usize,
}

impl HyperionConfig {
    pub fn new(name: impl Into<String>, host: impl Into<String>) -> Self {
        HyperionConfig { name: name.into(), host: host.into(), port: PORT, priority: 50, width: 64, height: 36 }
    }
}

/// The `image` command for one frame of RGB pixels.
pub fn image_command(cfg: &HyperionConfig, rgb: &[u8]) -> String {
    json!({"command": "image", "priority": cfg.priority, "origin": "Spectrify", "format": "auto", "imagewidth": cfg.width, "imageheight": cfg.height, "imagedata": base64(rgb)}).to_string()
}

pub struct HyperionDevice {
    info: DeviceInfo,
    cfg: HyperionConfig,
    stream: Option<tokio::net::tcp::OwnedWriteHalf>,
    drain: Option<tokio::task::JoinHandle<()>>,
}

impl HyperionDevice {
    pub fn new(cfg: HyperionConfig) -> Self {
        let caps = Capabilities { max_fps: 30.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("hyperion:{}:{}", cfg.host, cfg.port), cfg.name.clone(), "hyperion", vec![ChannelDesc::new("picture", Shape::matrix(cfg.width, cfg.height)).caps(caps)]);
        info.address = Some(format!("{}:{}", cfg.host, cfg.port));
        HyperionDevice { info, cfg, stream: None, drain: None }
    }
}

#[async_trait]
impl Device for HyperionDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let s = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect((self.cfg.host.as_str(), self.cfg.port)))
            .await
            .map_err(|_| Error::Timeout(format!("connecting to Hyperion at {}", self.cfg.host)))?
            .map_err(|e| Error::Disconnected(e.to_string()))?;
        s.set_nodelay(true).ok();
        let (mut read, write) = s.into_split();
        // Hyperion answers every command; read the replies so the connection never stalls, and notice when it closes.
        self.drain = Some(tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            while matches!(read.read(&mut buf).await, Ok(n) if n > 0) {}
        }));
        self.stream = Some(write);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        if self.drain.as_ref().is_some_and(|d| d.is_finished()) {
            self.stream = None;
            return Err(Error::Disconnected("Hyperion closed the connection".into()));
        }
        let stream = self.stream.as_mut().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("Hyperion takes RGB".into())) };
            let flat: Vec<u8> = px.iter().flatten().copied().collect();
            let line = image_command(&self.cfg, &flat) + "\n";
            stream.write_all(line.as_bytes()).await.map_err(|e| Error::Disconnected(e.to_string()))?;
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(mut s) = self.stream.take() {
            let _ = s.write_all(format!("{}\n", json!({"command": "clear", "priority": self.cfg.priority})).as_bytes()).await;
        }
        if let Some(d) = self.drain.take() {
            d.abort();
        }
    }
}

pub struct HyperionBackend {
    pub devices: Vec<HyperionConfig>,
}

#[async_trait]
impl Backend for HyperionBackend {
    fn name(&self) -> &'static str {
        "hyperion"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        Ok(self.devices.iter().cloned().map(|c| Box::new(HyperionDevice::new(c)) as Box<dyn Device>).collect())
    }
}
