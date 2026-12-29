//! Lighting-console protocols for pixel controllers and DMX fixtures: **sACN** (ANSI E1.31, UDP 5568) and **Art-Net**
//! (UDP 6454). Both carry 512 channels per universe; RGB pixels take three, so 170 pixels fill a universe (510
//! channels) and longer strips continue in the next universe, as pixel controllers expect.
//!
//! The packets are built here directly (they are fixed-layout and short) and checked against independent decoders in
//! the tests.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, ColorOrder, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::UdpSocket;

pub const SACN_PORT: u16 = 5568;
pub const ARTNET_PORT: u16 = 6454;
/// Whole pixels that fit one universe.
pub const PIXELS_PER_UNIVERSE: usize = 170;

/// One sACN data packet: `data` (up to 512 channels) for `universe`.
pub fn sacn_packet(cid: [u8; 16], source: &str, priority: u8, universe: u16, sequence: u8, data: &[u8]) -> Vec<u8> {
    let data = &data[..data.len().min(512)];
    let total = 126 + data.len();
    let mut p = Vec::with_capacity(total);
    // root layer
    p.extend_from_slice(&0x0010u16.to_be_bytes()); // preamble size
    p.extend_from_slice(&0u16.to_be_bytes()); // post-amble size
    p.extend_from_slice(b"ASC-E1.17\0\0\0");
    p.extend_from_slice(&(0x7000 | (total - 16) as u16).to_be_bytes());
    p.extend_from_slice(&4u32.to_be_bytes()); // VECTOR_ROOT_E131_DATA
    p.extend_from_slice(&cid);
    // framing layer
    p.extend_from_slice(&(0x7000 | (total - 38) as u16).to_be_bytes());
    p.extend_from_slice(&2u32.to_be_bytes()); // VECTOR_E131_DATA_PACKET
    let mut name = [0u8; 64];
    let n = source.len().min(63);
    name[..n].copy_from_slice(&source.as_bytes()[..n]);
    p.extend_from_slice(&name);
    p.push(priority);
    p.extend_from_slice(&0u16.to_be_bytes()); // synchronisation address
    p.push(sequence);
    p.push(0); // options
    p.extend_from_slice(&universe.to_be_bytes());
    // DMP layer
    p.extend_from_slice(&(0x7000 | (total - 115) as u16).to_be_bytes());
    p.push(0x02); // VECTOR_DMP_SET_PROPERTY
    p.push(0xA1); // address and data type
    p.extend_from_slice(&0u16.to_be_bytes()); // first property address
    p.extend_from_slice(&1u16.to_be_bytes()); // address increment
    p.extend_from_slice(&((data.len() + 1) as u16).to_be_bytes());
    p.push(0); // DMX start code
    p.extend_from_slice(data);
    debug_assert_eq!(p.len(), total);
    p
}

/// The multicast group a universe is sent to when no unicast destination is given: `239.255.<hi>.<lo>`.
pub fn sacn_multicast(universe: u16) -> SocketAddr {
    SocketAddr::from(([239, 255, (universe >> 8) as u8, universe as u8], SACN_PORT))
}

/// One Art-Net `ArtDmx` packet. `universe` is the 15-bit port address (net, sub-net, universe).
pub fn artnet_packet(universe: u16, sequence: u8, data: &[u8]) -> Vec<u8> {
    let mut data = data[..data.len().min(512)].to_vec();
    if data.len() % 2 == 1 {
        data.push(0); // Art-Net lengths are even
    }
    let mut p = Vec::with_capacity(18 + data.len());
    p.extend_from_slice(b"Art-Net\0");
    p.extend_from_slice(&0x5000u16.to_le_bytes()); // OpDmx
    p.extend_from_slice(&14u16.to_be_bytes()); // protocol version
    p.push(sequence);
    p.push(0); // physical port
    p.push(universe as u8); // sub-net and universe
    p.push((universe >> 8) as u8 & 0x7F); // net
    p.extend_from_slice(&(data.len() as u16).to_be_bytes());
    p.extend_from_slice(&data);
    p
}

#[derive(Clone, Debug)]
pub enum Protocol {
    Sacn { source_name: String, priority: u8, cid: [u8; 16] },
    ArtNet,
}

#[derive(Clone, Debug)]
pub struct DmxConfig {
    pub name: String,
    pub protocol: Protocol,
    /// Unicast destination; `None` is sACN multicast (Art-Net always needs one: its broadcast address works).
    pub dest: Option<SocketAddr>,
    pub first_universe: u16,
    pub pixels: usize,
    /// `(width, height)` when the pixels form a matrix (row-major, `width * height == pixels`).
    pub matrix: Option<(usize, usize)>,
    pub order: ColorOrder,
}

impl DmxConfig {
    pub fn sacn(name: impl Into<String>, first_universe: u16, pixels: usize) -> Self {
        let name = name.into();
        let mut cid = [0u8; 16];
        for (i, b) in name.bytes().cycle().take(16).enumerate() {
            cid[i] = b ^ 0x5A; // a stable id per fixture name
        }
        DmxConfig { protocol: Protocol::Sacn { source_name: "Spectrify".into(), priority: 100, cid }, name, dest: None, first_universe, pixels, matrix: None, order: ColorOrder::Rgb }
    }

    pub fn artnet(name: impl Into<String>, dest: SocketAddr, first_universe: u16, pixels: usize) -> Self {
        DmxConfig { protocol: Protocol::ArtNet, name: name.into(), dest: Some(dest), first_universe, pixels, matrix: None, order: ColorOrder::Rgb }
    }
}

pub struct DmxDevice {
    info: DeviceInfo,
    cfg: DmxConfig,
    socket: Option<UdpSocket>,
    sequence: u8,
}

impl DmxDevice {
    pub fn new(cfg: DmxConfig) -> Self {
        let shape = match cfg.matrix {
            Some((w, h)) if w * h == cfg.pixels => Shape::matrix(w, h),
            _ => Shape::strip(cfg.pixels),
        };
        let proto = match cfg.protocol {
            Protocol::Sacn { .. } => "sacn",
            Protocol::ArtNet => "artnet",
        };
        let caps = Capabilities { max_fps: 44.0, order: cfg.order, keepalive: Some(Duration::from_secs(1)), ..Default::default() };
        let mut info = DeviceInfo::new(format!("dmx:{proto}:{}:{}", cfg.first_universe, cfg.name), cfg.name.clone(), "dmx", vec![ChannelDesc::new("pixels", shape).caps(caps)]);
        info.address = cfg.dest.map(|d| d.to_string());
        DmxDevice { info, cfg, socket: None, sequence: 0 }
    }
}

#[async_trait]
impl Device for DmxDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let socket = UdpSocket::bind("0.0.0.0:0").await?;
        socket.set_broadcast(true)?;
        self.socket = Some(socket);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let socket = self.socket.as_ref().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        for ChannelFrame { pixels, .. } in &s.frames {
            // the fixture already applied the colour order (Capabilities::order), so bytes go out as they are
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("DMX pixels are RGB".into())) };
            self.sequence = self.sequence.wrapping_add(1);
            for (i, chunk) in px.chunks(PIXELS_PER_UNIVERSE).enumerate() {
                let universe = self.cfg.first_universe + i as u16;
                let data: Vec<u8> = chunk.iter().flatten().copied().collect();
                let (packet, default_dest) = match &self.cfg.protocol {
                    Protocol::Sacn { source_name, priority, cid } => (sacn_packet(*cid, source_name, *priority, universe, self.sequence, &data), sacn_multicast(universe)),
                    Protocol::ArtNet => (artnet_packet(universe, self.sequence, &data), SocketAddr::from(([255, 255, 255, 255], ARTNET_PORT))),
                };
                socket.send_to(&packet, self.cfg.dest.unwrap_or(default_dest)).await?;
            }
        }
        Ok(())
    }
}

/// Configured outputs (these protocols have no discovery a pixel controller answers to).
pub struct DmxBackend {
    pub devices: Vec<DmxConfig>,
}

#[async_trait]
impl Backend for DmxBackend {
    fn name(&self) -> &'static str {
        "dmx"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        Ok(self.devices.iter().cloned().map(|c| Box::new(DmxDevice::new(c)) as Box<dyn Device>).collect())
    }
}
