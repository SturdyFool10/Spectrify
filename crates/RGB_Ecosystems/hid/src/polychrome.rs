//! ASRock Polychrome USB controllers (`26ce:01a2` boards, `26ce:01a6` Deskmini LED strip), over USB HID on every OS.
//!
//! The protocol is the one OpenRGB's `ASRockPolychromeUSBController` implements: 64-byte reports without a report id. `14` reads the
//! controller's configuration (which zones exist, which have their red and green swapped), `11` reads a zone's current mode, colour
//! and speed, and `10` writes one. Each zone (the RGB headers, the addressable headers, PCH, I/O cover, PCB and audio LEDs) is driven as
//! **one colour** in static mode.
//!
//! Nothing here writes the controller's configuration (LED counts, red/green swap): the swap is taken as the controller reports it. Each
//! zone is **read before it is changed and written back on disconnect**, so quitting gives the board its own lighting back exactly.

use crate::transport::{Link, Opener, Transport};
use async_trait::async_trait;
use rgb::{Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};

pub const VENDOR_ID: u16 = 0x26CE;
pub const PRODUCT_IDS: [u16; 2] = [0x01A2, 0x01A6];

const READ_ZONE: u8 = 0x11;
const READ_HEADER: u8 = 0x14;
const SET_ZONE: u8 = 0x10;
const CFG_LED_COUNT: u8 = 0x02;
const CFG_RGSWAP: u8 = 0x03;
const CFG_ZONES: u8 = 0x01;
const ZONE_UNAVAILABLE: u8 = 0x1E;
const MODE_STATIC: u8 = 0x01;
const SPEED_DEFAULT: u8 = 0xE0;
const READ_MS: i32 = 500;

pub const ZONE_NAMES: [&str; 8] = ["RGB LED 1 Header", "RGB LED 2 Header", "Addressable Header 1", "Addressable Header 2", "PCH", "IO Cover", "PCB", "Addressable Header 3/Audio"];

/// A 65-byte write: the report id (none, so 0), the command and its arguments.
fn packet(cmd: u8, args: &[(usize, u8)]) -> Vec<u8> {
    let mut p = vec![0u8; 65];
    p[1] = cmd;
    for &(at, v) in args {
        p[at] = v;
    }
    p
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolychromeInfo {
    /// The zone numbers (index into [`ZONE_NAMES`]) this board has.
    pub zones: Vec<u8>,
    /// Bit `n` set: zone `n`'s red and green are swapped on the wire.
    pub rgswap: u8,
}

/// What a zone is showing: the raw bytes of the zone report, so they can be written back unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZoneState {
    pub mode: u8,
    pub colour: [u8; 3],
    pub speed: u8,
}

fn ask(t: &mut dyn Transport, request: Vec<u8>) -> Result<Vec<u8>> {
    t.write(&request)?;
    t.read(READ_MS)?.ok_or_else(|| Error::Timeout("the ASRock controller did not answer".into()))
}

/// Reads which zones the controller has. `None` when it reports none.
pub fn probe(t: &mut dyn Transport) -> Result<Option<PolychromeInfo>> {
    let leds = ask(t, packet(READ_HEADER, &[(3, CFG_LED_COUNT)]))?;
    let swap = ask(t, packet(READ_HEADER, &[(3, CFG_RGSWAP)]))?;
    let present = ask(t, packet(READ_HEADER, &[(3, CFG_ZONES)]))?;
    if leds.len() < 12 || swap.len() < 5 || present.len() < 5 {
        return Ok(None);
    }
    let zones: Vec<u8> = (0..8u8).filter(|&z| leds[4 + z as usize] != ZONE_UNAVAILABLE && (present[4] >> z) & 1 == 1).collect();
    Ok(if zones.is_empty() { None } else { Some(PolychromeInfo { zones, rgswap: swap[4] }) })
}

pub fn read_zone(t: &mut dyn Transport, zone: u8) -> Result<ZoneState> {
    let r = ask(t, packet(READ_ZONE, &[(3, zone)]))?;
    if r.len() < 9 {
        return Err(Error::Protocol("short zone report".into()));
    }
    // the controller's own direct-mode markers are not a mode a zone can be left in
    let mode = if matches!(r[4], 0xE2 | 0xE3) || r[4] > 0x0F { MODE_STATIC } else { r[4] };
    Ok(ZoneState { mode, colour: [r[5], r[6], r[7]], speed: r[8] })
}

/// The report that sets `zone` to `state`; the colour bytes go out exactly as given.
pub fn write_zone_packet(zone: u8, state: ZoneState) -> Vec<u8> {
    packet(SET_ZONE, &[(3, zone), (4, state.mode), (5, state.colour[0]), (6, state.colour[1]), (7, state.colour[2]), (8, state.speed), (9, 0xFF)])
}

/// The wire colour bytes for `rgb` on a zone whose red and green are swapped or not.
pub fn wire_colour(rgb: [u8; 3], swapped: bool) -> [u8; 3] {
    if swapped {
        rgb
    } else {
        [rgb[1], rgb[0], rgb[2]]
    }
}

pub struct PolychromeDevice {
    info: DeviceInfo,
    open: Opener,
    link: Link,
    zones: Vec<u8>,
    rgswap: u8,
    saved: Vec<Option<ZoneState>>,
    shown: Vec<Option<[u8; 3]>>,
}

impl PolychromeDevice {
    pub fn new(id: String, name: String, open: Opener, info: &PolychromeInfo) -> PolychromeDevice {
        let caps = Capabilities { max_fps: 20.0, ..Default::default() };
        let channels = info.zones.iter().map(|&z| ChannelDesc::new(ZONE_NAMES[z as usize], Shape::Single).caps(caps.clone())).collect();
        let mut dev = DeviceInfo::new(id, name, "hid", channels);
        dev.model = Some("ASRock Polychrome USB".into());
        PolychromeDevice { info: dev, open, link: Link::new(), zones: info.zones.clone(), rgswap: info.rgswap, saved: vec![None; info.zones.len()], shown: vec![None; info.zones.len()] }
    }
}

#[async_trait]
impl Device for PolychromeDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        self.link.set((self.open)()?);
        self.shown.iter_mut().for_each(|s| *s = None);
        let zones = self.zones.clone();
        let read = self.link.with(move |t| zones.iter().map(|&z| read_zone(t, z)).collect::<Result<Vec<_>>>()).await?;
        // the board's own lighting is remembered the first time only, so a reconnect cannot save our colour as if it were the board's
        for (slot, state) in self.saved.iter_mut().zip(read) {
            slot.get_or_insert(state);
        }
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let mut writes = Vec::new();
        let mut changed = Vec::new();
        for ChannelFrame { channel, pixels } in &s.frames {
            let Pixels::Rgb(p) = pixels else { return Err(Error::Protocol("Polychrome zones take RGB pixels".into())) };
            let Some(&zone) = self.zones.get(*channel) else { continue };
            let c = p.first().copied().unwrap_or([0; 3]);
            if self.shown[*channel] != Some(c) {
                let state = ZoneState { mode: MODE_STATIC, colour: wire_colour(c, (self.rgswap >> zone) & 1 == 1), speed: SPEED_DEFAULT };
                writes.push(write_zone_packet(zone, state));
                changed.push((*channel, c));
            }
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.link
            .with(move |t| {
                for w in writes {
                    t.write(&w)?;
                    let _ = t.read(READ_MS)?; // every write is acknowledged
                }
                Ok(())
            })
            .await?;
        for (c, colour) in changed {
            self.shown[c] = Some(colour);
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        let restore: Vec<(u8, ZoneState)> = self.zones.iter().zip(self.saved.iter()).filter_map(|(&z, s)| s.map(|s| (z, s))).collect();
        let _ = self
            .link
            .with(move |t| {
                for (z, s) in restore {
                    t.write(&write_zone_packet(z, s))?;
                    let _ = t.read(READ_MS)?;
                }
                Ok(())
            })
            .await;
        self.saved.iter_mut().for_each(|s| *s = None);
        self.link.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A fake controller with three zones (RGB header 1, ARGB header 1, PCH) and a stored lighting.
    #[derive(Clone, Default)]
    struct Fake {
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
        reply: Arc<Mutex<std::collections::VecDeque<Vec<u8>>>>,
        zones: Arc<Mutex<[[u8; 5]; 8]>>, // mode, c1, c2, c3, speed
    }

    impl Transport for Fake {
        fn write(&mut self, d: &[u8]) -> Result<()> {
            assert_eq!((d.len(), d[0]), (65, 0));
            self.writes.lock().unwrap().push(d.to_vec());
            let mut r = vec![0u8; 64];
            match (d[1], d[3]) {
                (0x14, 0x02) => {
                    r[4..12].copy_from_slice(&[10, 0x1E, 60, 0x1E, 1, 0x1E, 0x1E, 0x1E]);
                }
                (0x14, 0x03) => r[4] = 0b0001_0000, // PCH is swapped
                (0x14, 0x01) => r[4] = 0b0001_0101, // zones 0, 2, 4 present
                (0x11, z) => {
                    let s = self.zones.lock().unwrap()[z as usize];
                    r[3] = z;
                    r[4..9].copy_from_slice(&s);
                }
                (0x10, z) => self.zones.lock().unwrap()[z as usize] = [d[4], d[5], d[6], d[7], d[8]],
                _ => {}
            }
            self.reply.lock().unwrap().push_back(r);
            Ok(())
        }
        fn read(&mut self, _t: i32) -> Result<Option<Vec<u8>>> {
            Ok(self.reply.lock().unwrap().pop_front())
        }
        fn send_feature(&mut self, _: &[u8]) -> Result<()> {
            unreachable!()
        }
        fn get_feature(&mut self, _: u8, _: usize) -> Result<Vec<u8>> {
            unreachable!()
        }
        fn descriptor(&mut self) -> Result<Vec<u8>> {
            unreachable!()
        }
    }

    #[test]
    fn the_config_tables_say_which_zones_exist_and_which_are_swapped() {
        let info = probe(&mut Fake::default()).unwrap().unwrap();
        assert_eq!(info.zones, vec![0, 2, 4], "present in the zone mask and not marked unavailable");
        assert_eq!(info.rgswap, 0b0001_0000);
    }

    #[test]
    fn zone_packets_and_colour_order_follow_the_reference() {
        let p = write_zone_packet(2, ZoneState { mode: 1, colour: [0xAA, 0xBB, 0xCC], speed: 0xE0 });
        assert_eq!((p.len(), p[0], p[1], p[3], p[4]), (65, 0, 0x10, 2, 1));
        assert_eq!(p[5..10], [0xAA, 0xBB, 0xCC, 0xE0, 0xFF]);
        assert_eq!(wire_colour([1, 2, 3], false), [2, 1, 3], "most zones take green, red, blue");
        assert_eq!(wire_colour([1, 2, 3], true), [1, 2, 3], "swapped zones take red, green, blue");
    }

    #[tokio::test]
    async fn zones_are_one_colour_each_and_the_boards_own_lighting_comes_back() {
        let fake = Fake::default();
        fake.zones.lock().unwrap()[0] = [4, 10, 20, 30, 0x40]; // the board is running spectrum cycle on header 1
        fake.zones.lock().unwrap()[4] = [0xE3, 1, 2, 3, 0x10]; // PCH is mid direct-mode chunk
        let info = probe(&mut fake.clone()).unwrap().unwrap();
        let f = fake.clone();
        let mut dev = PolychromeDevice::new("hid:asrock".into(), "ASRock board".into(), Arc::new(move || Ok(Box::new(f.clone()) as Box<dyn Transport>)), &info);
        assert_eq!(dev.info().channels.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["RGB LED 1 Header", "Addressable Header 1", "PCH"]);
        dev.connect().await.unwrap();
        let sub = |c: [u8; 3]| Submission { frames: (0..3).map(|channel| ChannelFrame { channel, pixels: Pixels::Rgb(vec![c]) }).collect(), at: None };
        dev.submit(&sub([255, 0, 0])).await.unwrap();
        {
            let z = fake.zones.lock().unwrap();
            assert_eq!(z[0], [1, 0, 255, 0, 0xE0], "static, green and red swapped on a normal zone");
            assert_eq!(z[4], [1, 255, 0, 0, 0xE0], "PCH is swapped, so red stays first");
        }
        let writes_before = fake.writes.lock().unwrap().len();
        dev.submit(&sub([255, 0, 0])).await.unwrap();
        assert_eq!(fake.writes.lock().unwrap().len(), writes_before, "an unchanged frame writes nothing");
        dev.disconnect().await;
        let z = fake.zones.lock().unwrap();
        assert_eq!(z[0], [4, 10, 20, 30, 0x40], "spectrum cycle is back, byte for byte");
        assert_eq!(z[4][0], 1, "a half-finished direct-mode marker is restored as static, not as a mode a zone cannot stay in");
    }

    #[test]
    fn nothing_here_writes_the_controllers_configuration() {
        // the config command (0x15) writes LED counts and the red/green swap; this crate only ever reads them (0x14)
        let src = include_str!("polychrome.rs");
        let body = &src[..src.find("#[cfg(test)]").unwrap()];
        assert!(!body.contains("0x15"), "no configuration writes");
    }
}
