//! LIFX bulbs, strips and beams over the LAN protocol (UDP 56700, binary), using `lifx-core` for the message formats.
//!
//! A bulb is one colour ([`Shape::Single`]). Multizone devices (Z strips, Beams) are detected by asking for their
//! extended zone state: those that answer become a strip with one LED per zone, updated 82 zones to a message with
//! the "apply" flag only on the last, so the whole strip changes at once.

use async_trait::async_trait;
use lifx_core::{ApplicationRequest, BuildOptions, Message, RawMessage, HSBK};
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Color, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::net::UdpSocket;

pub const PORT: u16 = 56700;
const SOURCE: u32 = 0x5350_4543; // "SPEC": identifies our requests in replies
const KELVIN: u16 = 3500;

pub fn to_hsbk(c: [u8; 3]) -> HSBK {
    let (h, s, v) = Color::from_u8(c[0], c[1], c[2]).to_hsv();
    let q = |x: f32| (x.clamp(0.0, 1.0) * 65535.0).round() as u16;
    HSBK { hue: q(h), saturation: q(s), brightness: q(v), kelvin: KELVIN }
}

#[derive(Clone, Debug)]
pub struct LifxConfig {
    pub name: Option<String>,
    pub addr: SocketAddr,
    /// The device's 6-byte id (from discovery); `None` addresses whatever answers at `addr`.
    pub target: Option<u64>,
}

impl LifxConfig {
    pub fn new(ip: IpAddr) -> Self {
        LifxConfig { name: None, addr: SocketAddr::new(ip, PORT), target: None }
    }
}

fn packet(target: Option<u64>, sequence: u8, res_required: bool, msg: Message) -> Result<Vec<u8>> {
    let opts = BuildOptions { target, ack_required: false, res_required, sequence, source: SOURCE };
    RawMessage::build(&opts, msg).and_then(|m| m.pack()).map_err(|e| Error::Protocol(format!("{e:?}")))
}

pub struct LifxDevice {
    info: DeviceInfo,
    addr: SocketAddr,
    target: Option<u64>,
    zones: Option<usize>,
    socket: Option<UdpSocket>,
    sequence: u8,
}

impl LifxDevice {
    /// Contacts the device to see whether it has zones, then describes it.
    pub async fn from_config(cfg: LifxConfig) -> Result<LifxDevice> {
        let socket = UdpSocket::bind("0.0.0.0:0").await?;
        socket.connect(cfg.addr).await?;
        socket.send(&packet(cfg.target, 1, true, Message::GetExtendedColorZone)?).await?;
        let mut zones = None;
        let mut buf = [0u8; 2048];
        if let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(600), socket.recv(&mut buf)).await {
            if let Ok(raw) = RawMessage::unpack(&buf[..n]) {
                if let Ok(Message::StateExtendedColorZones { zones_count, .. }) = Message::from_raw(&raw) {
                    zones = Some(zones_count as usize);
                }
            }
        }
        let shape = zones.map_or(Shape::Single, Shape::strip);
        let caps = Capabilities { max_fps: 20.0, ..Default::default() };
        let name = cfg.name.unwrap_or_else(|| format!("LIFX {}", cfg.addr.ip()));
        let id = match cfg.target {
            Some(t) => format!("lifx:{:012x}", t & 0xFFFF_FFFF_FFFF),
            None => format!("lifx:{}", cfg.addr.ip()),
        };
        let mut info = DeviceInfo::new(id, name, "lifx", vec![ChannelDesc::new(if zones.is_some() { "zones" } else { "light" }, shape).caps(caps)]);
        info.address = Some(cfg.addr.to_string());
        Ok(LifxDevice { info, addr: cfg.addr, target: cfg.target, zones, socket: None, sequence: 1 })
    }

    fn next(&mut self) -> u8 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }
}

#[async_trait]
impl Device for LifxDevice {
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
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("LIFX takes RGB".into())) };
            let mut datagrams = Vec::new();
            match self.zones {
                None => datagrams.push((self.next(), Message::LightSetColor { reserved: 0, color: to_hsbk(px[0]), duration: 0 })),
                Some(_) => {
                    let chunks: Vec<_> = px.chunks(82).collect();
                    let last = chunks.len().saturating_sub(1);
                    for (i, chunk) in chunks.iter().enumerate() {
                        let mut colors = Box::new([HSBK { hue: 0, saturation: 0, brightness: 0, kelvin: KELVIN }; 82]);
                        for (slot, c) in colors.iter_mut().zip(chunk.iter()) {
                            *slot = to_hsbk(*c);
                        }
                        let apply = if i == last { ApplicationRequest::Apply } else { ApplicationRequest::NoApply };
                        datagrams.push((self.next(), Message::SetExtendedColorZones { duration: 0, apply, zone_index: (i * 82) as u16, colors_count: chunk.len() as u8, colors }));
                    }
                }
            }
            let socket = self.socket.as_ref().ok_or_else(|| Error::Disconnected("not connected".into()))?;
            for (seq, msg) in datagrams {
                socket.send(&packet(self.target, seq, false, msg)?).await?;
            }
        }
        Ok(())
    }
}

/// Configured bulbs plus broadcast discovery (`GetService`; every LIFX device answers with its id).
pub struct LifxBackend {
    pub devices: Vec<LifxConfig>,
    /// Where to send the discovery probe; `None` skips it.
    pub broadcast: Option<SocketAddr>,
}

impl Default for LifxBackend {
    fn default() -> Self {
        LifxBackend { devices: vec![], broadcast: Some(SocketAddr::from(([255, 255, 255, 255], PORT))) }
    }
}

#[async_trait]
impl Backend for LifxBackend {
    fn name(&self) -> &'static str {
        "lifx"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut found = self.devices.clone();
        if let Some(target) = self.broadcast {
            let socket = UdpSocket::bind("0.0.0.0:0").await?;
            socket.set_broadcast(true)?;
            socket.send_to(&packet(None, 0, true, Message::GetService)?, target).await?;
            let mut buf = [0u8; 2048];
            let deadline = tokio::time::Instant::now() + timeout;
            while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await {
                let Ok(raw) = RawMessage::unpack(&buf[..n]) else { continue };
                if let Ok(Message::StateService { service: lifx_core::Service::UDP, port }) = Message::from_raw(&raw) {
                    if !found.iter().any(|c| c.addr.ip() == from.ip()) {
                        found.push(LifxConfig { name: None, addr: SocketAddr::new(from.ip(), if port == 0 { PORT } else { port as u16 }), target: Some(raw.frame_addr.target) });
                    }
                }
            }
        }
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        for cfg in found {
            match LifxDevice::from_config(cfg.clone()).await {
                Ok(d) => out.push(Box::new(d)),
                Err(e) => tracing::warn!(addr = %cfg.addr, error = %e, "LIFX device not usable"),
            }
        }
        Ok(out)
    }
}
