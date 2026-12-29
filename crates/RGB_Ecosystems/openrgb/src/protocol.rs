//! The OpenRGB SDK wire format (protocol version 3).

use rgb::{Error, Result};

pub const DEFAULT_PORT: u16 = 6742;
pub const VERSION: u32 = 3;
const MAGIC: &[u8; 4] = b"ORGB";

pub const REQUEST_CONTROLLER_COUNT: u32 = 0;
pub const REQUEST_CONTROLLER_DATA: u32 = 1;
pub const REQUEST_PROTOCOL_VERSION: u32 = 40;
pub const SET_CLIENT_NAME: u32 = 50;
pub const UPDATE_ZONE_LEDS: u32 = 1051;
pub const SET_CUSTOM_MODE: u32 = 1100;

pub fn header(device: u32, id: u32, size: u32) -> Vec<u8> {
    let mut h = Vec::with_capacity(16 + size as usize);
    h.extend_from_slice(MAGIC);
    h.extend_from_slice(&device.to_le_bytes());
    h.extend_from_slice(&id.to_le_bytes());
    h.extend_from_slice(&size.to_le_bytes());
    h
}

/// `(packet id, payload size)` of a packet header.
pub fn parse_header(h: &[u8; 16]) -> Result<(u32, u32)> {
    if &h[..4] != MAGIC {
        return Err(Error::Protocol("not an OpenRGB packet (bad magic)".into()));
    }
    let u = |o: usize| u32::from_le_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
    Ok((u(8), u(12)))
}

pub fn cstring(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

/// `UPDATEZONELEDS`: `u32 total size, u32 zone, u16 count, count * (r g b 0)`.
pub fn update_zone_leds(zone: u32, colors: &[[u8; 3]]) -> Vec<u8> {
    let size = 4 + 4 + 2 + 4 * colors.len() as u32;
    let mut p = Vec::with_capacity(size as usize);
    p.extend_from_slice(&size.to_le_bytes());
    p.extend_from_slice(&zone.to_le_bytes());
    p.extend_from_slice(&(colors.len() as u16).to_le_bytes());
    for c in colors {
        p.extend_from_slice(&[c[0], c[1], c[2], 0]);
    }
    p
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoneKind {
    Single,
    Linear,
    Matrix,
}

/// A matrix zone's LED map: `map[y * width + x]` is the LED index at that cell, or `u32::MAX` for none.
#[derive(Clone, Debug, PartialEq)]
pub struct MatrixMap {
    pub width: usize,
    pub height: usize,
    pub map: Vec<u32>,
}

impl MatrixMap {
    /// Row-major cell colours -> colours in LED order (LEDs no cell maps to stay black).
    pub fn to_led_order(&self, cells: &[[u8; 3]], leds: usize) -> Vec<[u8; 3]> {
        let mut out = vec![[0u8; 3]; leds];
        for (cell, led) in self.map.iter().enumerate() {
            if let (Some(slot), Some(c)) = (out.get_mut(*led as usize), cells.get(cell)) {
                *slot = *c;
            }
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Zone {
    pub name: String,
    pub kind: ZoneKind,
    pub leds: usize,
    pub matrix: Option<MatrixMap>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Controller {
    pub name: String,
    pub vendor: String,
    pub description: String,
    pub serial: String,
    pub location: String,
    pub zones: Vec<Zone>,
    pub led_count: usize,
}

impl Controller {
    pub fn serial_or_location(&self) -> &str {
        if self.serial.is_empty() { &self.location } else { &self.serial }
    }

    pub fn parse(data: &[u8], version: u32) -> std::result::Result<Controller, String> {
        let mut r = Reader { d: data, at: 0 };
        let _size = r.u32()?;
        let _kind = r.u32()?;
        let name = r.string()?;
        let vendor = if version >= 1 { r.string()? } else { String::new() };
        let description = r.string()?;
        let _version = r.string()?;
        let serial = r.string()?;
        let location = r.string()?;
        let modes = r.u16()?;
        let _active = r.u32()?;
        for _ in 0..modes {
            r.string()?; // name
            r.skip(4 + 4 + 4 + 4)?; // value, flags, speed min/max
            if version >= 3 {
                r.skip(8)?; // brightness min/max
            }
            r.skip(4 + 4 + 4)?; // colors min/max, speed
            if version >= 3 {
                r.skip(4)?; // brightness
            }
            r.skip(4 + 4)?; // direction, colour mode
            let colors = r.u16()? as usize;
            r.skip(colors * 4)?;
        }
        let zone_count = r.u16()?;
        let mut zones = Vec::new();
        for _ in 0..zone_count {
            let name = r.string()?;
            let kind = match r.u32()? {
                0 => ZoneKind::Single,
                2 => ZoneKind::Matrix,
                _ => ZoneKind::Linear,
            };
            r.skip(8)?; // leds min/max
            let leds = r.u32()? as usize;
            let matrix_bytes = r.u16()? as usize;
            let matrix = if matrix_bytes > 0 {
                let (height, width) = (r.u32()? as usize, r.u32()? as usize);
                let mut map = Vec::with_capacity(height * width);
                for _ in 0..height * width {
                    map.push(r.u32()?);
                }
                Some(MatrixMap { width, height, map })
            } else {
                None
            };
            zones.push(Zone { name, kind, leds, matrix });
        }
        let led_count = r.u16()? as usize;
        Ok(Controller { name, vendor, description, serial, location, zones, led_count })
    }
}

struct Reader<'a> {
    d: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> std::result::Result<&[u8], String> {
        let s = self.d.get(self.at..self.at + n).ok_or_else(|| format!("controller data ends early at byte {}", self.at))?;
        self.at += n;
        Ok(s)
    }
    fn skip(&mut self, n: usize) -> std::result::Result<(), String> {
        self.take(n).map(|_| ())
    }
    fn u16(&mut self) -> std::result::Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> std::result::Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    /// `u16 length (including the terminating NUL)` then the bytes.
    fn string(&mut self) -> std::result::Result<String, String> {
        let n = self.u16()? as usize;
        let b = self.take(n)?;
        Ok(String::from_utf8_lossy(b.strip_suffix(&[0]).unwrap_or(b)).into_owned())
    }
}
