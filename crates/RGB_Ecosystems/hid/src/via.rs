//! QMK keyboards over the raw-HID interface (usage page `0xFF60`, usage `0x61`, 32-byte reports).
//!
//! * **VIA** (protocol 9+) exposes the RGB matrix as a few values: brightness, effect, speed and one hue/saturation. That is a whole-keyboard
//!   colour, so the device is a single light: the solid-colour effect is selected and its colour follows the canvas. The previous
//!   brightness, effect, speed and colour are read first and restored on disconnect; nothing is written to the EEPROM.
//! * **VialRGB** (Vial builds) adds a *direct* mode and a per-LED write, so the keyboard becomes a strip of its LEDs.
//!
//! Firmware without RGB answers the lighting queries with zeros; such a keyboard is described but is not driveable.

use crate::transport::{Link, Opener, Transport};
use async_trait::async_trait;
use rgb::{Capabilities, ChannelDesc, ChannelFrame, Color, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};

pub const USAGE_PAGE: u16 = 0xFF60;
pub const USAGE: u16 = 0x61;
const GET_VALUE: u8 = 0x08;
const SET_VALUE: u8 = 0x07;
const PROTOCOL_VERSION: u8 = 0x01;
const VIAL_PREFIX: u8 = 0xFE;
/// The channel id VIA gives the QMK RGB matrix; its values are brightness 1, effect 2, speed 3, colour 4.
const CH_RGB_MATRIX: u8 = 3;
const VIALRGB_INFO: u8 = 0x40;
const VIALRGB_MODE: u8 = 0x41;
const VIALRGB_DIRECT: u8 = 0x42;
const VIALRGB_LEDS: u8 = 0x43;
/// The effect id of "solid colour" in QMK's RGB matrix, and of the direct mode in VialRGB.
const MATRIX_SOLID: u8 = 1;
const VIALRGB_DIRECT_MODE: u16 = 1;
/// LEDs per direct write: 32 bytes minus the 5-byte header, 3 bytes (h, s, v) each.
pub const DIRECT_CHUNK: usize = 9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatrixState {
    pub brightness: u8,
    pub effect: u8,
    pub speed: u8,
    pub hue: u8,
    pub sat: u8,
}

impl MatrixState {
    /// Firmware without RGB answers every query with zeros.
    pub fn is_blank(&self) -> bool {
        *self == MatrixState { brightness: 0, effect: 0, speed: 0, hue: 0, sat: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VialMode {
    pub mode: u16,
    pub speed: u8,
    pub hue: u8,
    pub sat: u8,
    pub val: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VialRgb {
    pub version: u16,
    pub max_brightness: u8,
    pub leds: u16,
    pub mode: VialMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViaInfo {
    pub protocol: u16,
    /// The Vial protocol version, on Vial firmware.
    pub vial: Option<u32>,
    pub vialrgb: Option<VialRgb>,
    pub matrix: MatrixState,
}

impl ViaInfo {
    /// How this keyboard can be driven, if it can.
    pub fn driver(&self) -> Option<Driver> {
        match &self.vialrgb {
            Some(v) if v.leds > 0 => Some(Driver::Direct { leds: v.leds as usize }),
            _ if !self.matrix.is_blank() => Some(Driver::Matrix),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    Matrix,
    Direct { leds: usize },
}

/// One request/reply on the raw-HID endpoint. `0xFF` as the first reply byte is VIA's "not handled".
pub fn exchange(t: &mut dyn Transport, request: &[u8]) -> Result<[u8; 32]> {
    let mut out = [0u8; 33];
    out[1..1 + request.len()].copy_from_slice(request);
    t.write(&out)?;
    let reply = t.read(500)?.ok_or_else(|| Error::Timeout("the keyboard did not answer".into()))?;
    let mut r = [0u8; 32];
    let n = reply.len().min(32);
    r[..n].copy_from_slice(&reply[..n]);
    Ok(r)
}

fn matrix_get(t: &mut dyn Transport, id: u8) -> Result<[u8; 32]> {
    exchange(t, &[GET_VALUE, CH_RGB_MATRIX, id])
}

pub fn read_matrix(t: &mut dyn Transport) -> Result<MatrixState> {
    let b = matrix_get(t, 1)?[3];
    let e = matrix_get(t, 2)?[3];
    let s = matrix_get(t, 3)?[3];
    let c = matrix_get(t, 4)?;
    Ok(MatrixState { brightness: b, effect: e, speed: s, hue: c[3], sat: c[4] })
}

pub fn write_matrix(t: &mut dyn Transport, s: &MatrixState) -> Result<()> {
    exchange(t, &[SET_VALUE, CH_RGB_MATRIX, 2, s.effect])?;
    exchange(t, &[SET_VALUE, CH_RGB_MATRIX, 3, s.speed])?;
    exchange(t, &[SET_VALUE, CH_RGB_MATRIX, 4, s.hue, s.sat])?;
    exchange(t, &[SET_VALUE, CH_RGB_MATRIX, 1, s.brightness])?;
    Ok(())
}

fn read_vialrgb(t: &mut dyn Transport) -> Result<Option<VialRgb>> {
    let info = exchange(t, &[GET_VALUE, VIALRGB_INFO])?;
    let version = u16::from_le_bytes([info[2], info[3]]);
    if info[0] == 0xFF || version == 0 {
        return Ok(None);
    }
    let leds = exchange(t, &[GET_VALUE, VIALRGB_LEDS])?;
    let mode = exchange(t, &[GET_VALUE, VIALRGB_MODE])?;
    Ok(Some(VialRgb {
        version,
        max_brightness: info[4],
        leds: u16::from_le_bytes([leds[2], leds[3]]),
        mode: VialMode { mode: u16::from_le_bytes([mode[2], mode[3]]), speed: mode[4], hue: mode[5], sat: mode[6], val: mode[7] },
    }))
}

/// Asks a raw-HID endpoint what it is. `None` is "not a VIA keyboard".
pub fn probe(t: &mut dyn Transport) -> Result<Option<ViaInfo>> {
    let v = exchange(t, &[PROTOCOL_VERSION])?;
    let protocol = u16::from_be_bytes([v[1], v[2]]);
    if v[0] != PROTOCOL_VERSION || protocol == 0 {
        return Ok(None);
    }
    let vial = exchange(t, &[VIAL_PREFIX, 0x00])?;
    let vial = (vial[0] != 0xFF).then(|| u32::from_le_bytes([vial[0], vial[1], vial[2], vial[3]])).filter(|&n| n != 0);
    let vialrgb = if vial.is_some() { read_vialrgb(t)? } else { None };
    let matrix = read_matrix(t)?;
    Ok(Some(ViaInfo { protocol, vial, vialrgb, matrix }))
}

/// QMK's hue/saturation/value, each 0-255.
pub fn hsv8(c: [u8; 3]) -> (u8, u8, u8) {
    let (h, s, v) = Color::from_u8(c[0], c[1], c[2]).to_hsv();
    let q = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
    (q(h), q(s), q(v))
}

/// The packet that writes `leds.len()` (at most [`DIRECT_CHUNK`]) LEDs starting at `first` in VialRGB's direct mode.
pub fn direct_packet(first: u16, leds: &[[u8; 3]]) -> Vec<u8> {
    let mut p = vec![SET_VALUE, VIALRGB_DIRECT];
    p.extend_from_slice(&first.to_le_bytes());
    p.push(leds.len() as u8);
    for &c in leds {
        let (h, s, v) = hsv8(c);
        p.extend_from_slice(&[h, s, v]);
    }
    p
}

fn set_vial_mode(t: &mut dyn Transport, m: &VialMode) -> Result<()> {
    let mode = m.mode.to_le_bytes();
    exchange(t, &[SET_VALUE, VIALRGB_MODE, mode[0], mode[1], m.speed, m.hue, m.sat, m.val])?;
    Ok(())
}

pub struct ViaDevice {
    info: DeviceInfo,
    open: Opener,
    link: Link,
    driver: Driver,
    via: ViaInfo,
    saved: Option<(MatrixState, Option<VialMode>)>,
    shown: Option<(u8, u8, u8)>,
}

impl ViaDevice {
    /// `id` and `name` come from the USB descriptor; `via` from [`probe`]. `None` when the keyboard has no lighting to drive.
    pub fn new(id: String, name: String, open: Opener, via: ViaInfo) -> Option<ViaDevice> {
        let driver = via.driver()?;
        let shape = match driver {
            Driver::Matrix => Shape::Single,
            Driver::Direct { leds } => Shape::strip(leds),
        };
        let caps = Capabilities { max_fps: 30.0, ..Default::default() };
        let mut info = DeviceInfo::new(id, name, "hid", vec![ChannelDesc::new("lighting", shape).caps(caps)]);
        info.model = Some(match via.vial {
            Some(_) => format!("QMK Vial (VIA protocol {})", via.protocol),
            None => format!("QMK VIA (protocol {})", via.protocol),
        });
        Some(ViaDevice { info, open, link: Link::new(), driver, via, saved: None, shown: None })
    }
}

#[async_trait]
impl Device for ViaDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        self.link.set((self.open)()?);
        self.shown = None;
        let driver = self.driver;
        let saved = self
            .link
            .with(move |t| {
                let matrix = read_matrix(t)?;
                let vial = if matches!(driver, Driver::Direct { .. }) { read_vialrgb(t)?.map(|v| v.mode) } else { None };
                if matches!(driver, Driver::Direct { .. }) {
                    set_vial_mode(t, &VialMode { mode: VIALRGB_DIRECT_MODE, speed: 0, hue: 0, sat: 0, val: 255 })?;
                } else {
                    exchange(t, &[SET_VALUE, CH_RGB_MATRIX, 2, MATRIX_SOLID])?;
                }
                Ok((matrix, vial))
            })
            .await?;
        // keep what the keyboard was doing the first time only: a reconnect must not save our own colour
        self.saved.get_or_insert(saved);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else {
            return Err(Error::Protocol("a keyboard takes RGB pixels".into()));
        };
        match self.driver {
            Driver::Matrix => {
                let hsv = hsv8(p.first().copied().unwrap_or([0; 3]));
                if self.shown == Some(hsv) {
                    return Ok(());
                }
                self.link
                    .with(move |t| {
                        exchange(t, &[SET_VALUE, CH_RGB_MATRIX, 4, hsv.0, hsv.1])?;
                        exchange(t, &[SET_VALUE, CH_RGB_MATRIX, 1, hsv.2])?;
                        Ok(())
                    })
                    .await?;
                self.shown = Some(hsv);
            }
            Driver::Direct { leds } => {
                let mut frame = p.clone();
                frame.resize(leds, [0; 3]);
                self.link
                    .with(move |t| {
                        for (i, chunk) in frame.chunks(DIRECT_CHUNK).enumerate() {
                            exchange(t, &direct_packet((i * DIRECT_CHUNK) as u16, chunk))?;
                        }
                        Ok(())
                    })
                    .await?;
            }
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some((matrix, vial)) = self.saved.take() {
            let _ = self
                .link
                .with(move |t| {
                    if let Some(m) = vial {
                        set_vial_mode(t, &m)?;
                    }
                    write_matrix(t, &matrix)
                })
                .await;
        }
        self.link.close();
    }
}

impl ViaDevice {
    pub fn probe_info(&self) -> &ViaInfo {
        &self.via
    }
}
