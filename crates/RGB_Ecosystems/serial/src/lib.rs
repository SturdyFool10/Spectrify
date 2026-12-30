//! Serial-attached LED controllers: **Adalight** (Arduino/Teensy/ESP32 running the Adalight sketch or its clones;
//! a 6-byte header then RGB pixels) and the **Enttec DMX USB Pro** (a USB-to-DMX interface; one universe of 512
//! channels framed with its widget protocol).
//!
//! The link speed bounds the frame rate, and the capability says so: at 115200 baud a 60-LED Adalight strip tops
//! out near 50 fps, a 300-LED one near 12 fps. Choose the baud rate accordingly (1 Mbaud and up is common).

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, ColorOrder, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One Adalight frame: `Ada`, the LED count minus one (big-endian), a checksum, then RGB triples.
pub fn adalight_frame(pixels: &[[u8; 3]]) -> Vec<u8> {
    let n = pixels.len().saturating_sub(1) as u16;
    let (hi, lo) = ((n >> 8) as u8, n as u8);
    let mut f = Vec::with_capacity(6 + pixels.len() * 3);
    f.extend_from_slice(&[b'A', b'd', b'a', hi, lo, hi ^ lo ^ 0x55]);
    f.extend(pixels.iter().flatten());
    f
}

/// One Enttec DMX USB Pro "output only DMX" packet (label 6): start byte, label, length (LE), start code 0 and the
/// channel data, end byte.
pub fn enttec_frame(channels: &[u8]) -> Vec<u8> {
    let data = &channels[..channels.len().min(512)];
    let len = (data.len() + 1) as u16;
    let mut f = vec![0x7E, 6, len as u8, (len >> 8) as u8, 0];
    f.extend_from_slice(data);
    f.push(0xE7);
    f
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Adalight,
    EnttecDmxPro,
}

#[derive(Clone, Debug)]
pub struct SerialConfig {
    pub name: String,
    /// `/dev/ttyUSB0`, `/dev/cu.usbmodem1101`, `COM3`...
    pub path: String,
    pub baud: u32,
    pub protocol: Protocol,
    pub leds: usize,
    pub order: ColorOrder,
}

impl SerialConfig {
    pub fn adalight(name: impl Into<String>, path: impl Into<String>, baud: u32, leds: usize) -> Self {
        SerialConfig { name: name.into(), path: path.into(), baud, protocol: Protocol::Adalight, leds, order: ColorOrder::Rgb }
    }
}

type Port = Arc<Mutex<Box<dyn Write + Send>>>;

pub struct SerialDevice {
    info: DeviceInfo,
    cfg: SerialConfig,
    port: Option<Port>,
}

impl SerialDevice {
    pub fn new(cfg: SerialConfig) -> Self {
        // a byte takes 10 bit times on the wire (start, 8 data, stop)
        let frame_bytes = match cfg.protocol {
            Protocol::Adalight => 6 + 3 * cfg.leds,
            Protocol::EnttecDmxPro => 6 + 3 * cfg.leds.min(170),
        };
        let max_fps = (cfg.baud as f32 / 10.0 / frame_bytes as f32).clamp(1.0, 60.0);
        let caps = Capabilities { max_fps, order: cfg.order, ..Default::default() };
        // `/dev/ttyUSB0` is whichever the system found first this time: the same board is called by what it is where the system says so
        let mut info = DeviceInfo::new(format!("serial:{}", stable_port(&cfg.path)), cfg.name.clone(), "serial", vec![ChannelDesc::new("leds", Shape::strip(cfg.leds)).caps(caps)]).with_aliases([format!("serial:{}", cfg.path)]);
        info.address = Some(format!("{} @ {} baud", cfg.path, cfg.baud));
        SerialDevice { info, cfg, port: None }
    }

    /// For tests and unusual transports: write frames to any `Write`.
    pub fn with_writer(cfg: SerialConfig, writer: Box<dyn Write + Send>) -> Self {
        let mut d = Self::new(cfg);
        d.port = Some(Arc::new(Mutex::new(writer)));
        d
    }
}

#[async_trait]
impl Device for SerialDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        if self.port.is_some() {
            return Ok(());
        }
        let (path, baud) = (self.cfg.path.clone(), self.cfg.baud);
        let port = tokio::task::spawn_blocking(move || serialport::new(&path, baud).timeout(Duration::from_millis(500)).open())
            .await
            .map_err(|e| Error::Other(e.to_string()))?
            .map_err(|e| match e.kind() {
                serialport::ErrorKind::Io(std::io::ErrorKind::PermissionDenied) => Error::Auth(format!("no permission to open {}: add your user to the `dialout`/`uucp` group", self.cfg.path)),
                _ => Error::Disconnected(format!("{}: {e}", self.cfg.path)),
            })?;
        self.port = Some(Arc::new(Mutex::new(port)));
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let port = self.port.clone().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("serial LEDs take RGB".into())) };
            let frame = match self.cfg.protocol {
                Protocol::Adalight => adalight_frame(px),
                Protocol::EnttecDmxPro => enttec_frame(&px.iter().flatten().copied().collect::<Vec<u8>>()),
            };
            let port = port.clone();
            // serial writes block until the bytes are out: keep them off the async threads
            tokio::task::spawn_blocking(move || port.lock().unwrap().write_all(&frame))
                .await
                .map_err(|e| Error::Other(e.to_string()))?
                .map_err(|e| Error::Disconnected(e.to_string()))?;
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.port = None;
    }
}

/// Configured ports (a serial port does not say what is plugged into it, so there is no discovery).
pub struct SerialBackend {
    pub devices: Vec<SerialConfig>,
}

#[async_trait]
impl Backend for SerialBackend {
    fn name(&self) -> &'static str {
        "serial"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        Ok(self.devices.iter().cloned().map(|c| Box::new(SerialDevice::new(c)) as Box<dyn Device>).collect())
    }
}

/// A name for a serial port that is the same after a reboot or another plug: on Linux the link under `/dev/serial/by-id` that points at it
/// (it names the maker, the product and the serial number of the adapter), else the path as given.
pub fn stable_port(path: &str) -> String {
    #[cfg(target_os = "linux")]
    if let (Ok(real), Ok(links)) = (std::fs::canonicalize(path), std::fs::read_dir("/dev/serial/by-id")) {
        let mut names: Vec<String> = links
            .flatten()
            .filter(|l| std::fs::canonicalize(l.path()).is_ok_and(|p| p == real))
            .map(|l| l.path().display().to_string())
            .collect();
        names.sort();
        if let Some(first) = names.into_iter().next() {
            return first;
        }
    }
    path.to_string()
}
