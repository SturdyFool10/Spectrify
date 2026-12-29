//! Open Sound Control output: the lights are sent as OSC messages over UDP to whatever listens (TouchDesigner, Resolume, Max, a
//! lighting console, an Arduino with an OSC library...).
//!
//! OSC has no standard for lights, so the address and layout are configured to match the receiver:
//! * [`Layout::PerPixel`]: one message per LED, `<address>/<index>` with three arguments (red, green, blue), bundled so a frame is a
//!   few datagrams;
//! * [`Layout::Blob`]: one message to `<address>` carrying every LED as `r g b` bytes in a single blob;
//! * [`Layout::Single`]: one light, one message to `<address>` with three arguments.
//!
//! Arguments are floats 0-1 by default, or integers 0-255 with [`Arguments::Int`].

use async_trait::async_trait;
use rosc::{encoder, OscBundle, OscMessage, OscPacket, OscTime, OscType};
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::time::Duration;
use tokio::net::UdpSocket;

pub const DEFAULT_PORT: u16 = 9000;
/// Messages per bundle: a message is about 40 bytes, and a datagram should stay under a typical MTU.
const BUNDLE: usize = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Layout {
    #[default]
    PerPixel,
    Blob,
    Single,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Arguments {
    /// Floats 0.0-1.0.
    #[default]
    Float,
    /// Integers 0-255.
    Int,
}

#[derive(Clone, Debug)]
pub struct OscConfig {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub address: String,
    pub leds: usize,
    pub layout: Layout,
    pub arguments: Arguments,
}

impl OscConfig {
    pub fn new(name: impl Into<String>, host: impl Into<String>, address: impl Into<String>, leds: usize) -> Self {
        OscConfig { name: name.into(), host: host.into(), port: DEFAULT_PORT, address: address.into(), leds, layout: if leds == 1 { Layout::Single } else { Layout::PerPixel }, arguments: Arguments::Float }
    }
}

fn colour_args(c: [u8; 3], a: Arguments) -> Vec<OscType> {
    c.iter().map(|&v| if a == Arguments::Int { OscType::Int(v as i32) } else { OscType::Float(v as f32 / 255.0) }).collect()
}

/// The OSC packets that show `pixels`.
pub fn packets(cfg: &OscConfig, pixels: &[[u8; 3]]) -> Vec<OscPacket> {
    let msg = |addr: String, args| OscPacket::Message(OscMessage { addr, args });
    match cfg.layout {
        Layout::Single => vec![msg(cfg.address.clone(), colour_args(pixels.first().copied().unwrap_or([0; 3]), cfg.arguments))],
        Layout::Blob => vec![msg(cfg.address.clone(), vec![OscType::Blob(pixels.iter().flatten().copied().collect())])],
        Layout::PerPixel => pixels
            .chunks(BUNDLE)
            .enumerate()
            .map(|(n, chunk)| {
                let content = chunk.iter().enumerate().map(|(i, &c)| msg(format!("{}/{}", cfg.address, n * BUNDLE + i), colour_args(c, cfg.arguments))).collect();
                OscPacket::Bundle(OscBundle { timetag: OscTime { seconds: 0, fractional: 1 }, content })
            })
            .collect(),
    }
}

pub struct OscDevice {
    cfg: OscConfig,
    info: DeviceInfo,
    socket: Option<UdpSocket>,
}

impl OscDevice {
    pub fn new(cfg: OscConfig) -> OscDevice {
        let shape = if cfg.layout == Layout::Single { Shape::Single } else { Shape::strip(cfg.leds) };
        let caps = Capabilities { max_fps: 60.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("osc:{}:{}{}", cfg.host, cfg.port, cfg.address), cfg.name.clone(), "osc", vec![ChannelDesc::new("lights", shape).caps(caps)]);
        info.address = Some(format!("{}:{}", cfg.host, cfg.port));
        OscDevice { cfg, info, socket: None }
    }
}

#[async_trait]
impl Device for OscDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let s = UdpSocket::bind("0.0.0.0:0").await?;
        s.connect((self.cfg.host.as_str(), self.cfg.port)).await?;
        self.socket = Some(s);
        Ok(())
    }

    async fn submit(&mut self, sub: &Submission) -> Result<()> {
        let Some(socket) = &self.socket else { return Err(Error::Disconnected("not connected".into())) };
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = sub.frames.first() else { return Err(Error::Protocol("OSC lights take RGB pixels".into())) };
        for packet in packets(&self.cfg, p) {
            let bytes = encoder::encode(&packet).map_err(|e| Error::Protocol(format!("{e:?}")))?;
            socket.send(&bytes).await?;
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.socket = None;
    }
}

pub struct OscBackend {
    pub devices: Vec<OscConfig>,
}

#[async_trait]
impl Backend for OscBackend {
    fn name(&self) -> &'static str {
        "osc"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        Ok(self.devices.iter().cloned().map(|c| Box::new(OscDevice::new(c)) as Box<dyn Device>).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rosc::decoder;

    fn sub(p: Vec<[u8; 3]>) -> Submission {
        Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(p) }], at: None }
    }

    /// Everything a receiver gets for one submission, flattened to messages.
    async fn receive(cfg: OscConfig, frame: Vec<[u8; 3]>) -> Vec<OscMessage> {
        let rx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let cfg = OscConfig { host: "127.0.0.1".into(), port: rx.local_addr().unwrap().port(), ..cfg };
        let mut dev = OscDevice::new(cfg);
        dev.connect().await.unwrap();
        dev.submit(&sub(frame)).await.unwrap();
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(200), rx.recv(&mut buf)).await {
            let (_, packet) = decoder::decode_udp(&buf[..n]).unwrap();
            fn flatten(p: OscPacket, out: &mut Vec<OscMessage>) {
                match p {
                    OscPacket::Message(m) => out.push(m),
                    OscPacket::Bundle(b) => b.content.into_iter().for_each(|p| flatten(p, out)),
                }
            }
            flatten(packet, &mut out);
        }
        out
    }

    #[tokio::test]
    async fn per_pixel_sends_one_indexed_message_per_led_in_bundles() {
        let frame: Vec<[u8; 3]> = (0..70).map(|i| [i as u8, 255, 0]).collect();
        let msgs = receive(OscConfig::new("strip", "x", "/spectrify/led", 70), frame).await;
        assert_eq!(msgs.len(), 70, "three bundles: 30 + 30 + 10");
        assert_eq!(msgs[0].addr, "/spectrify/led/0");
        assert_eq!(msgs[69].addr, "/spectrify/led/69");
        assert_eq!(msgs[2].args, vec![OscType::Float(2.0 / 255.0), OscType::Float(1.0), OscType::Float(0.0)]);
    }

    #[tokio::test]
    async fn blob_and_single_and_integer_layouts() {
        let blob = receive(OscConfig { layout: Layout::Blob, ..OscConfig::new("b", "x", "/leds", 3) }, vec![[1, 2, 3], [4, 5, 6], [7, 8, 9]]).await;
        assert_eq!(blob.len(), 1);
        assert_eq!(blob[0].args, vec![OscType::Blob(vec![1, 2, 3, 4, 5, 6, 7, 8, 9])]);
        let single = receive(OscConfig { arguments: Arguments::Int, ..OscConfig::new("s", "x", "/light", 1) }, vec![[255, 128, 0]]).await;
        assert_eq!((single[0].addr.as_str(), single[0].args.clone()), ("/light", vec![OscType::Int(255), OscType::Int(128), OscType::Int(0)]));
    }
}
