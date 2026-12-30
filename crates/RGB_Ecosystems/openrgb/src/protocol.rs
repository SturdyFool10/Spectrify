//! The OpenRGB SDK wire format (protocol version 3).

use rgb::{Error, Result};

pub const DEFAULT_PORT: u16 = 6742;
pub const VERSION: u32 = 3;
const MAGIC: &[u8; 4] = b"ORGB";

pub const REQUEST_CONTROLLER_COUNT: u32 = 0;
pub const REQUEST_CONTROLLER_DATA: u32 = 1;
pub const REQUEST_PROTOCOL_VERSION: u32 = 40;
pub const SET_CLIENT_NAME: u32 = 50;
pub const UPDATE_LEDS: u32 = 1050;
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

/// `UPDATELEDS`: `u32 total size, u16 count, count * (r g b 0)`: every LED of the controller in one packet (one write to the device, whatever
/// number of zones it has).
pub fn update_leds(colors: &[[u8; 3]]) -> Vec<u8> {
    let size = 4 + 2 + 4 * colors.len() as u32;
    let mut p = Vec::with_capacity(size as usize);
    p.extend_from_slice(&size.to_le_bytes());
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

/// A location from OpenRGB without the device numbers that change from one boot to the next: `PCI: /dev/i2c-5, address 0x67` is
/// `PCI: /dev/i2c-, address 0x67` (the bus number depends on what was found first; the address on it does not).
pub fn stable_location(location: &str) -> String {
    const NUMBERED: [&str; 6] = ["/dev/hidraw", "/dev/i2c-", "/dev/ttyUSB", "/dev/ttyACM", "/dev/usb/hiddev", "/dev/hiddev"];
    let mut out = String::with_capacity(location.len());
    let mut rest = location;
    while !rest.is_empty() {
        match NUMBERED.iter().find(|p| rest.starts_with(**p)) {
            Some(prefix) => {
                out.push_str(prefix);
                rest = rest[prefix.len()..].trim_start_matches(|c: char| c.is_ascii_digit());
            }
            None => {
                let c = rest.chars().next().unwrap();
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    out
}

/// The ids of `controllers`, in their order: the same controller gets the same id whatever its place in the list, and two that look alike (same
/// name, no serial, same kind of place) are told apart by the order they come in.
pub fn stable_ids(host: &str, port: u16, controllers: &[Controller]) -> Vec<String> {
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    controllers
        .iter()
        .map(|c| {
            let base = format!("openrgb:{host}:{port}:{}:{}", c.name.trim(), c.stable_part());
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            if *n == 1 { base } else { format!("{base}#{n}") }
        })
        .collect()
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

    /// What tells this controller from the others and stays the same: its serial number, or else where it is plugged in with the numbers the
    /// system hands out in the order it finds things (`/dev/hidraw3`, `/dev/i2c-5`) taken out.
    pub fn stable_part(&self) -> String {
        if self.serial.trim().is_empty() { stable_location(&self.location) } else { self.serial.trim().to_string() }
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

#[cfg(test)]
mod id_tests {
    use super::*;

    fn controller(name: &str, serial: &str, location: &str) -> Controller {
        Controller { name: name.into(), vendor: String::new(), description: String::new(), serial: serial.into(), location: location.into(), zones: Vec::new(), led_count: 0 }
    }

    #[test]
    fn the_numbers_the_system_hands_out_are_not_part_of_where_a_device_is() {
        assert_eq!(stable_location("PCI: /dev/i2c-5, address 0x67"), stable_location("PCI: /dev/i2c-11, address 0x67"));
        assert_eq!(stable_location("HID: /dev/hidraw3"), stable_location("HID: /dev/hidraw12"));
        assert_ne!(stable_location("PCI: /dev/i2c-5, address 0x67"), stable_location("PCI: /dev/i2c-5, address 0x68"), "the address on the bus still tells them apart");
        assert_eq!(stable_location("HID: \\\\?\\HID#VID_1532&PID_0091#7&2"), "HID: \\\\?\\HID#VID_1532&PID_0091#7&2", "nothing to take out");
    }

    #[test]
    fn a_controller_has_the_same_id_wherever_it_is_in_the_list_and_whatever_its_device_number() {
        let naga = controller("Razer Naga Pro (Wired)", "PM2105H12345678", "HID: /dev/hidraw3");
        let gpu = controller("ASUS Radeon RX 9070", "", "PCI: /dev/i2c-5, address 0x67");
        let one = stable_ids("127.0.0.1", 6742, &[naga.clone(), gpu.clone()]);
        // another boot: the order is other, and the numbers
        let mut gpu2 = gpu.clone();
        gpu2.location = "PCI: /dev/i2c-9, address 0x67".into();
        let mut naga2 = naga.clone();
        naga2.location = "HID: /dev/hidraw7".into();
        let two = stable_ids("127.0.0.1", 6742, &[gpu2, controller("Something New", "X", ""), naga2]);
        assert_eq!(one[0], two[2]);
        assert_eq!(one[1], two[0]);
    }

    #[test]
    fn two_alike_controllers_are_told_apart_by_their_order() {
        let a = controller("Razer Viper", "", "HID: /dev/hidraw2");
        let ids = stable_ids("h", 1, &[a.clone(), a]);
        assert_ne!(ids[0], ids[1]);
        assert!(ids[1].ends_with("#2"));
    }
}
