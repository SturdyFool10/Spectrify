//! Philips WiZ bulbs and strips over their local UDP protocol (port 38899, JSON).
//!
//! A WiZ light is one colour, so it is a [`Shape::Single`] fixture: whatever the canvas shows at its position (or the
//! average of the frame) becomes its colour. WiZ takes a hue and a separate `dimming` percentage (10-100), so the
//! colour is split into full-brightness RGB plus a level.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::json;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::UdpSocket;

pub const PORT: u16 = 38899;

/// The `setPilot` request for an 8-bit colour. Black switches the light off.
pub fn set_pilot(c: [u8; 3]) -> serde_json::Value {
    let max = c.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return json!({"method": "setPilot", "params": {"state": false}});
    }
    // normalise to full brightness and carry the level in `dimming` (the bulb refuses below 10 %)
    let k = 255.0 / max as f32;
    let [r, g, b] = c.map(|v| (v as f32 * k).round().min(255.0) as u8);
    let dimming = ((max as f32 / 255.0) * 100.0).round().clamp(10.0, 100.0) as u8;
    json!({"method": "setPilot", "params": {"state": true, "r": r, "g": g, "b": b, "dimming": dimming}})
}

#[derive(Clone, Debug)]
pub struct WizConfig {
    pub name: String,
    pub addr: SocketAddr,
}

pub struct WizDevice {
    info: DeviceInfo,
    addr: SocketAddr,
    socket: Option<UdpSocket>,
}

impl WizDevice {
    pub fn new(cfg: WizConfig) -> Self {
        // the bulb handles about ten commands a second
        let caps = Capabilities { max_fps: 10.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("wiz:{}", cfg.addr.ip()), cfg.name, "wiz", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]);
        info.address = Some(cfg.addr.to_string());
        WizDevice { info, addr: cfg.addr, socket: None }
    }
}

#[async_trait]
impl Device for WizDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let socket = UdpSocket::bind("0.0.0.0:0").await?;
        socket.connect(self.addr).await?;
        self.socket = Some(socket);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let socket = self.socket.as_ref().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("WiZ takes RGB".into())) };
            let msg = set_pilot(px[0]);
            socket.send(msg.to_string().as_bytes()).await?;
        }
        Ok(())
    }
}

/// Configured bulbs plus broadcast discovery (`getPilot` to the broadcast address; every bulb answers).
pub struct WizBackend {
    pub devices: Vec<WizConfig>,
    /// Where to broadcast the discovery probe; `None` skips discovery.
    pub broadcast: Option<SocketAddr>,
}

impl Default for WizBackend {
    fn default() -> Self {
        WizBackend { devices: vec![], broadcast: Some(SocketAddr::from(([255, 255, 255, 255], PORT))) }
    }
}

#[async_trait]
impl Backend for WizBackend {
    fn name(&self) -> &'static str {
        "wiz"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut found: Vec<WizConfig> = self.devices.clone();
        if let Some(target) = self.broadcast {
            let socket = UdpSocket::bind("0.0.0.0:0").await?;
            socket.set_broadcast(true)?;
            socket.send_to(br#"{"method":"getPilot","params":{}}"#, target).await?;
            let mut buf = [0u8; 1024];
            let deadline = tokio::time::Instant::now() + timeout;
            while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await {
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) else { continue };
                if v.get("result").is_some() && !found.iter().any(|c| c.addr.ip() == from.ip()) {
                    let mac = v["result"]["mac"].as_str().unwrap_or("");
                    found.push(WizConfig { name: format!("WiZ {}", if mac.is_empty() { from.ip().to_string() } else { mac.to_string() }), addr: SocketAddr::new(from.ip(), PORT) });
                }
            }
        }
        Ok(found.into_iter().map(|c| Box::new(WizDevice::new(c)) as Box<dyn Device>).collect())
    }
}
