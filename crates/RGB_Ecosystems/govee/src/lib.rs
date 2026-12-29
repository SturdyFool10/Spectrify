//! Govee lights over the LAN control API (UDP, JSON). The API must be switched on per device in the Govee Home app
//! ("LAN Control"); supported models are listed by Govee. Devices answer a multicast scan on port 4002 and take
//! commands on port 4003. A light is one colour: a [`Shape::Single`] fixture.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::json;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::net::UdpSocket;

pub const CONTROL_PORT: u16 = 4003;
pub const SCAN_PORT: u16 = 4001;
pub const REPLY_PORT: u16 = 4002;
pub const MULTICAST: [u8; 4] = [239, 255, 250, 250];

#[derive(Clone, Debug)]
pub struct GoveeConfig {
    pub name: String,
    pub ip: IpAddr,
    pub control_port: u16,
}

impl GoveeConfig {
    pub fn new(name: impl Into<String>, ip: IpAddr) -> Self {
        GoveeConfig { name: name.into(), ip, control_port: CONTROL_PORT }
    }
}

fn message(cmd: &str, data: serde_json::Value) -> Vec<u8> {
    json!({"msg": {"cmd": cmd, "data": data}}).to_string().into_bytes()
}

pub struct GoveeDevice {
    info: DeviceInfo,
    target: SocketAddr,
    socket: Option<UdpSocket>,
    on: bool,
    brightness: u8,
}

impl GoveeDevice {
    pub fn new(cfg: GoveeConfig) -> Self {
        let caps = Capabilities { max_fps: 10.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("govee:{}", cfg.ip), cfg.name, "govee", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]);
        info.address = Some(cfg.ip.to_string());
        GoveeDevice { info, target: SocketAddr::new(cfg.ip, cfg.control_port), socket: None, on: true, brightness: 0 }
    }

    /// The datagrams that show colour `c`: on/off, brightness when it changed, and the colour at full brightness.
    fn commands(&mut self, c: [u8; 3]) -> Vec<Vec<u8>> {
        let max = c.iter().copied().max().unwrap_or(0);
        if max == 0 {
            if self.on {
                self.on = false;
                return vec![message("turn", json!({"value": 0}))];
            }
            return vec![];
        }
        let mut out = Vec::new();
        if !self.on {
            self.on = true;
            out.push(message("turn", json!({"value": 1})));
        }
        let level = ((max as f32 / 255.0) * 100.0).round().clamp(1.0, 100.0) as u8;
        if level != self.brightness {
            self.brightness = level;
            out.push(message("brightness", json!({"value": level})));
        }
        let k = 255.0 / max as f32;
        let [r, g, b] = c.map(|v| (v as f32 * k).round().min(255.0) as u8);
        out.push(message("colorwc", json!({"color": {"r": r, "g": g, "b": b}, "colorTemInKelvin": 0})));
        out
    }
}

#[async_trait]
impl Device for GoveeDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let socket = UdpSocket::bind("0.0.0.0:0").await?;
        socket.connect(self.target).await?;
        self.socket = Some(socket);
        self.brightness = 0; // unknown: send it again
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("Govee takes RGB".into())) };
            for datagram in self.commands(px[0]) {
                self.socket.as_ref().ok_or_else(|| Error::Disconnected("not connected".into()))?.send(&datagram).await?;
            }
        }
        Ok(())
    }
}

pub struct GoveeBackend {
    pub devices: Vec<GoveeConfig>,
    /// Where to send the scan (`239.255.250.250:4001` on a real network); `None` skips scanning.
    pub scan_target: Option<SocketAddr>,
    /// The local address replies come back to (devices answer to port 4002).
    pub listen: SocketAddr,
}

impl Default for GoveeBackend {
    fn default() -> Self {
        GoveeBackend { devices: vec![], scan_target: Some(SocketAddr::from((MULTICAST, SCAN_PORT))), listen: SocketAddr::from(([0, 0, 0, 0], REPLY_PORT)) }
    }
}

#[async_trait]
impl Backend for GoveeBackend {
    fn name(&self) -> &'static str {
        "govee"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut found = self.devices.clone();
        if let Some(target) = self.scan_target {
            let socket = UdpSocket::bind(self.listen).await?;
            socket.send_to(&message("scan", json!({"account_topic": "reserve"})), target).await?;
            let mut buf = [0u8; 2048];
            let deadline = tokio::time::Instant::now() + timeout;
            while let Ok(Ok((n, _))) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await {
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&buf[..n]) else { continue };
                let data = &v["msg"]["data"];
                let (Some(ip), true) = (data["ip"].as_str().and_then(|s| s.parse::<IpAddr>().ok()), v["msg"]["cmd"] == "scan") else { continue };
                if !found.iter().any(|c| c.ip == ip) {
                    found.push(GoveeConfig::new(format!("Govee {}", data["sku"].as_str().unwrap_or("light")), ip));
                }
            }
        }
        Ok(found.into_iter().map(|c| Box::new(GoveeDevice::new(c)) as Box<dyn Device>).collect())
    }
}
