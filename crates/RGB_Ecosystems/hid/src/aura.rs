//! ASUS Aura USB mainboard controllers (`0b05:18f3`, `1939`, `19af`, `1aa6`, `1bed`, and the ROG Strix LC III pump `1b29`, which speaks
//! the same protocol): the lighting chip on ASUS, ROG and TUF boards, over USB HID on every OS with no ASUS software.
//!
//! The protocol is the one OpenRGB's `AsusAuraUSBController` implements. Every message is a 65-byte HID report with report id `0xEC`:
//! `82` reads the firmware name, `B0` the configuration table (how many onboard LEDs and addressable headers there are), `31`/`B1` describe
//! each *effect channel*, `35` puts a channel in a mode (here: direct), and `40` writes colours (20 LEDs per report, `0x80` on the last one
//! to apply). The board's onboard LEDs are one strip; each addressable header is another, and its length is whatever is plugged in, which
//! the controller cannot report, so it is configured ([`crate::HidConfig::aura_header_leds`]).
//!
//! The controller cannot be asked what it was showing, so the lights stay on the last colour when the application stops.

use crate::transport::{Link, Opener, Transport};
use async_trait::async_trait;
use rgb::{Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::time::Duration;

pub const VENDOR_ID: u16 = 0x0B05;
/// Mainboard (and pump) controllers: the ones this module drives.
pub const MAINBOARD_PIDS: [u16; 6] = [0x18F3, 0x1939, 0x19AF, 0x1AA6, 0x1BED, 0x1B29];
/// Controllers that only have addressable headers (a different effect command): recognised, not driven.
pub const ADDRESSABLE_ONLY_PIDS: [u16; 4] = [0x1867, 0x1872, 0x18A3, 0x18A5];
/// `0b05:19af` shares its USB device with other interfaces; the lighting one is this usage.
pub const USAGE_PAGE_19AF: u16 = 0xFF72;
pub const USAGE_19AF: u16 = 0x00A1;

const REPORT_ID: u8 = 0xEC;
const REPORT_LEN: usize = 65;
const REQUEST_FIRMWARE: u8 = 0x82;
const REPLY_FIRMWARE: u8 = 0x02;
const REQUEST_CONFIG: u8 = 0xB0;
const REPLY_CONFIG: u8 = 0x30;
const SELECT_CHANNEL_INFO: u8 = 0x31;
const REQUEST_CHANNEL_INFO: u8 = 0xB1;
const CONTROL_EFFECT: u8 = 0x35;
const CONTROL_DIRECT: u8 = 0x40;
const MODE_DIRECT: u8 = 0xFF;
const DIRECT_APPLY: u8 = 0x80;
const DIRECT_OVERFLOW: u8 = 0x10;
const LEDS_PER_PACKET: usize = 0x14;
const MAX_EFFECT_CHANNELS: u8 = 16;
const CHANNEL_TYPE_MASK: u8 = 0xF0;
const CHANNEL_FIXED: u8 = 0x10;
const CHANNEL_ADDRESSABLE: u8 = 0x20;
/// The direct-mode device number of the board's onboard LEDs; addressable header `i` is device `i`.
const DIRECT_ONBOARD: u8 = 0x04;
const READ_MS: i32 = 500;

pub fn packet(bytes: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; REPORT_LEN];
    p[0] = REPORT_ID;
    p[1..1 + bytes.len()].copy_from_slice(bytes);
    p
}

/// What the controller said about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuraInfo {
    /// The firmware name, for example `AULA3-AR32-0107`.
    pub firmware: String,
    pub config: [u8; 60],
    /// `(effect channel, type)` for each channel the controller describes.
    pub channels: Vec<(u8, u8)>,
}

impl AuraInfo {
    pub fn onboard_leds(&self) -> usize {
        self.config[0x1B] as usize
    }

    pub fn addressable_headers(&self) -> usize {
        self.config[0x02] as usize
    }
}

fn drain(t: &mut dyn Transport) {
    for _ in 0..64 {
        if !matches!(t.read(10), Ok(Some(_))) {
            break;
        }
    }
}

fn ask(t: &mut dyn Transport, request: &[u8]) -> Result<Option<Vec<u8>>> {
    drain(t);
    t.write(&packet(request))?;
    t.read(READ_MS)
}

/// Asks a controller who it is. `None` when whatever answered is not an Aura controller (the configuration table has its own reply id).
pub fn probe(t: &mut dyn Transport) -> Result<Option<AuraInfo>> {
    let firmware = match ask(t, &[REQUEST_FIRMWARE])? {
        Some(r) if r.len() >= 18 && r[1] == REPLY_FIRMWARE => String::from_utf8_lossy(&r[2..18]).trim_end_matches('\0').trim().to_string(),
        _ => String::new(),
    };
    let Some(r) = ask(t, &[REQUEST_CONFIG])? else { return Ok(None) };
    if r.len() < 64 || r[1] != REPLY_CONFIG {
        return Ok(None);
    }
    let mut config = [0u8; 60];
    config.copy_from_slice(&r[4..64]);
    let mut channels = Vec::new();
    for channel in 0..MAX_EFFECT_CHANNELS {
        drain(t);
        t.write(&packet(&[SELECT_CHANNEL_INFO, channel]))?;
        t.write(&packet(&[REQUEST_CHANNEL_INFO]))?;
        match t.read(READ_MS)? {
            Some(r) if r.len() > 5 && r[1] == SELECT_CHANNEL_INFO && r[2] == channel && r[3] != 0 => channels.push((channel, r[3])),
            _ => break, // a type of 0 (or silence) ends the list
        }
    }
    Ok(Some(AuraInfo { firmware, config, channels }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Onboard,
    Header,
}

/// One independently written group of LEDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Zone {
    pub kind: Kind,
    /// The channel `35` puts into direct mode.
    pub effect_channel: u8,
    /// The device number `40` writes to.
    pub direct_channel: u8,
    pub leds: usize,
}

/// The onboard strip and each addressable header, with the effect channel that drives each (a port of OpenRGB's rules: the controller's
/// own channel list when it is complete, otherwise the firmware-family fallbacks).
pub fn layout(info: &AuraInfo, header_leds: usize) -> Vec<Zone> {
    let onboard = info.onboard_leds();
    let headers = info.addressable_headers();
    let mut fixed = Vec::new();
    let mut argb: Vec<Option<u8>> = vec![None; headers];
    for &(channel, kind) in &info.channels {
        let idx = (kind & 0x0F) as usize;
        match kind & CHANNEL_TYPE_MASK {
            CHANNEL_FIXED => fixed.push(channel),
            CHANNEL_ADDRESSABLE if idx < headers => argb[idx] = Some(channel),
            _ => {}
        }
    }
    let complete = !info.channels.is_empty() && (onboard == 0 || !fixed.is_empty()) && argb.iter().all(Option::is_some);
    let from_zero = info.firmware.starts_with("AULA3-AR32");
    let mut zones = Vec::new();
    let mut next = 0u8;
    if onboard > 0 {
        let effect = if complete {
            fixed[0]
        } else if from_zero {
            headers as u8
        } else {
            next += 1;
            next - 1
        };
        zones.push(Zone { kind: Kind::Onboard, effect_channel: effect, direct_channel: DIRECT_ONBOARD, leds: onboard });
    }
    for i in 0..headers {
        let effect = if complete { argb[i].unwrap() } else { next };
        next += 1;
        zones.push(Zone { kind: Kind::Header, effect_channel: effect, direct_channel: i as u8, leds: header_leds });
    }
    zones
}

/// The `35` report that puts an effect channel in direct mode.
pub fn direct_mode_packet(effect_channel: u8) -> Vec<u8> {
    packet(&[CONTROL_EFFECT, effect_channel, 0, 0, MODE_DIRECT])
}

/// The reports that colour `colors` on direct device `device`: 20 LEDs each, the last marked "apply".
pub fn direct_packets(device: u8, colors: &[[u8; 3]]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let (mut command, mut offset, mut in_packet, mut configured) = (device, 0u8, LEDS_PER_PACKET, 0usize);
    while configured < colors.len() {
        if configured + in_packet < colors.len() {
            configured += in_packet;
        } else {
            command |= DIRECT_APPLY;
            in_packet = colors.len() - configured;
            configured = colors.len();
        }
        let mut p = packet(&[CONTROL_DIRECT, command, offset, in_packet as u8]);
        for (i, c) in colors[configured - in_packet..configured].iter().enumerate() {
            p[5 + i * 3..8 + i * 3].copy_from_slice(c);
        }
        out.push(p);
        offset = offset.wrapping_add(in_packet as u8);
        if configured > 255 {
            command |= DIRECT_OVERFLOW;
            offset = (configured - 256) as u8;
        }
    }
    out
}

pub struct AuraDevice {
    info: DeviceInfo,
    open: Opener,
    link: Link,
    zones: Vec<Zone>,
    shown: Vec<Option<Vec<[u8; 3]>>>,
}

impl AuraDevice {
    pub fn new(id: String, name: String, open: Opener, info: &AuraInfo, header_leds: usize) -> AuraDevice {
        let zones = layout(info, header_leds);
        let caps = Capabilities { max_fps: 30.0, ..Default::default() };
        let mut header = 0;
        let channels = zones
            .iter()
            .map(|z| {
                let label = match z.kind {
                    Kind::Onboard => "Onboard".to_string(),
                    Kind::Header => {
                        header += 1;
                        format!("ARGB header {header}")
                    }
                };
                let desc = ChannelDesc::new(label, Shape::strip(z.leds)).caps(caps.clone());
                // a header's strip is whatever is plugged in: the controller cannot say
                if z.kind == Kind::Header { desc.resizable() } else { desc }
            })
            .collect();
        let mut dev = DeviceInfo::new(id, name, "hid", channels);
        dev.model = Some(format!("ASUS Aura USB {}", info.firmware));
        AuraDevice { info: dev, open, link: Link::new(), shown: vec![None; zones.len()], zones }
    }
}

#[async_trait]
impl Device for AuraDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        self.link.set((self.open)()?);
        self.shown.iter_mut().for_each(|s| *s = None);
        let channels: Vec<u8> = self.zones.iter().map(|z| z.effect_channel).collect();
        self.link
            .with(move |t| {
                // switch the controller to its first-generation protocol, give it time, then put every channel in direct mode
                t.write(&packet(&[0x52, 0x53, 0x00, 0x01]))?;
                let _ = t.read(100);
                std::thread::sleep(Duration::from_millis(50));
                for c in channels {
                    t.write(&direct_mode_packet(c))?;
                }
                Ok(())
            })
            .await
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let mut writes: Vec<Vec<u8>> = Vec::new();
        let mut changed = Vec::new();
        for ChannelFrame { channel, pixels } in &s.frames {
            let Pixels::Rgb(p) = pixels else { return Err(Error::Protocol("Aura zones take RGB pixels".into())) };
            let Some(zone) = self.zones.get(*channel) else { continue };
            let mut colours = p.clone();
            colours.resize(zone.leds, [0; 3]);
            if self.shown[*channel].as_ref() != Some(&colours) {
                writes.extend(direct_packets(zone.direct_channel, &colours));
                changed.push((*channel, colours));
            }
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.link
            .with(move |t| {
                for w in &writes {
                    t.write(w)?;
                }
                Ok(())
            })
            .await?;
        for (c, colours) in changed {
            self.shown[c] = Some(colours);
        }
        Ok(())
    }

    async fn resize(&mut self, channel: usize, leds: usize) -> Result<()> {
        let zone = self.zones.get_mut(channel).filter(|z| z.kind == Kind::Header).ok_or(Error::Unsupported("resizing this channel"))?;
        zone.leds = leds.clamp(1, 1024);
        self.shown[channel] = None;
        if let Some(c) = self.info.channels.get_mut(channel) {
            c.shape = Shape::strip(zone.leds);
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.link.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A fake controller: answers the firmware, config-table and channel-info requests like the real one, records writes.
    #[derive(Clone)]
    struct Fake {
        writes: Arc<Mutex<Vec<Vec<u8>>>>,
        reply: Arc<Mutex<std::collections::VecDeque<Vec<u8>>>>,
        onboard: u8,
        headers: u8,
        channels: Vec<(u8, u8)>,
    }

    impl Fake {
        fn new(onboard: u8, headers: u8, channels: Vec<(u8, u8)>) -> Fake {
            Fake { writes: Default::default(), reply: Default::default(), onboard, headers, channels }
        }
    }

    impl Transport for Fake {
        fn write(&mut self, d: &[u8]) -> Result<()> {
            assert_eq!((d.len(), d[0]), (65, 0xEC));
            self.writes.lock().unwrap().push(d.to_vec());
            let mut r = vec![0u8; 65];
            r[0] = 0xEC;
            match d[1] {
                0x82 => {
                    r[1] = 0x02;
                    r[2..18].copy_from_slice(b"AULA3-AR32-0107\0");
                }
                0xB0 => {
                    r[1] = 0x30;
                    r[4 + 0x1B] = self.onboard;
                    r[4 + 0x02] = self.headers;
                }
                0x31 => {
                    let ch = d[2];
                    let kind = self.channels.iter().find(|c| c.0 == ch).map_or(0, |c| c.1);
                    r[1] = 0x31;
                    r[2] = ch;
                    r[3] = kind;
                    r[5] = 60;
                    self.reply.lock().unwrap().push_back(r);
                    return Ok(());
                }
                0xB1 => return Ok(()),
                _ => return Ok(()),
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
    fn colours_are_split_into_20_led_reports_with_the_last_one_applying() {
        let colours: Vec<[u8; 3]> = (0..45u8).map(|i| [i, i + 1, i + 2]).collect();
        let p = direct_packets(0x01, &colours);
        assert_eq!(p.len(), 3);
        assert_eq!((p[0][1], p[0][2], p[0][3], p[0][4]), (0x40, 0x01, 0, 20), "direct, device 1, offset 0, twenty LEDs");
        assert_eq!(p[0][5..8], [0, 1, 2]);
        assert_eq!((p[1][2], p[1][3], p[1][4]), (0x01, 20, 20), "no apply yet");
        assert_eq!((p[2][2], p[2][3], p[2][4]), (0x81, 40, 5), "the last report applies");
        assert_eq!(p[2][5..8], [40, 41, 42]);
        assert!(direct_packets(0, &[]).is_empty());
    }

    #[test]
    fn strips_past_255_leds_set_the_overflow_flag_and_restart_the_offset() {
        let colours = vec![[1, 1, 1]; 300];
        let p = direct_packets(0x04, &colours);
        assert_eq!(p.len(), 15);
        // OpenRGB sets the flag once `configured` passes 255, which is after the packet that crosses it
        let first_overflow = p.iter().position(|q| q[2] & 0x10 != 0).unwrap();
        assert_eq!(first_overflow, 13, "the packet after the one that reached 260 LEDs");
        assert_eq!(p[13][3], (260 - 256) as u8, "offset restarts from the wrapped count");
        assert_eq!(p[14][2], 0x04 | 0x80 | 0x10);
    }

    #[test]
    fn the_layout_follows_the_controllers_own_channel_list_when_it_has_one() {
        let mut config = [0u8; 60];
        config[0x1B] = 8;
        config[0x02] = 2;
        let info = AuraInfo { firmware: "AULA3-AR32-0304".into(), config, channels: vec![(0, 0x10), (1, 0x10), (2, 0x10), (3, 0x20), (4, 0x21)] };
        let z = layout(&info, 60);
        assert_eq!(z.iter().map(|z| (z.kind, z.effect_channel, z.direct_channel, z.leds)).collect::<Vec<_>>(), vec![(Kind::Onboard, 0, 4, 8), (Kind::Header, 3, 0, 60), (Kind::Header, 4, 1, 60)]);
    }

    #[test]
    fn without_a_channel_list_aula3_firmware_counts_headers_from_zero() {
        let mut config = [0u8; 60];
        config[0x1B] = 3;
        config[0x02] = 2;
        let z = layout(&AuraInfo { firmware: "AULA3-AR32-0107".into(), config, channels: vec![] }, 30);
        assert_eq!(z.iter().map(|z| z.effect_channel).collect::<Vec<_>>(), vec![2, 0, 1], "onboard after the headers on AULA3-AR32");
        let z = layout(&AuraInfo { firmware: "AUMA0-E6K5-0106".into(), config, channels: vec![] }, 30);
        assert_eq!(z.iter().map(|z| z.effect_channel).collect::<Vec<_>>(), vec![0, 1, 2], "other firmware starts at 0 for onboard");
    }

    #[test]
    fn a_controller_is_probed_for_firmware_config_and_channels() {
        let mut fake = Fake::new(8, 2, vec![(0, 0x10), (1, 0x20), (2, 0x21)]);
        let info = probe(&mut fake).unwrap().unwrap();
        assert_eq!(info.firmware, "AULA3-AR32-0107");
        assert_eq!((info.onboard_leds(), info.addressable_headers()), (8, 2));
        assert_eq!(info.channels, vec![(0, 0x10), (1, 0x20), (2, 0x21)]);
    }

    #[tokio::test]
    async fn the_device_enters_direct_mode_writes_only_changed_zones_and_names_its_channels() {
        let fake = Fake::new(8, 1, vec![(0, 0x10), (1, 0x20)]);
        let info = probe(&mut fake.clone()).unwrap().unwrap();
        let f = fake.clone();
        let mut dev = AuraDevice::new("hid:aura".into(), "ASUS board".into(), Arc::new(move || Ok(Box::new(f.clone()) as Box<dyn Transport>)), &info, 30);
        assert_eq!(dev.info().channels.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Onboard", "ARGB header 1"]);
        dev.connect().await.unwrap();
        let gen1 = fake.writes.lock().unwrap().iter().position(|w| w[1..5] == [0x52, 0x53, 0x00, 0x01]).expect("switched to the first-generation protocol");
        let modes: Vec<_> = fake.writes.lock().unwrap()[gen1 + 1..].iter().map(|w| (w[1], w[2], w[5])).collect();
        assert_eq!(modes, vec![(0x35, 0, 0xFF), (0x35, 1, 0xFF)], "every effect channel in direct mode");
        fake.writes.lock().unwrap().clear();
        let sub = |a: [u8; 3], b: [u8; 3]| Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![a; 8]) }, ChannelFrame { channel: 1, pixels: Pixels::Rgb(vec![b; 30]) }], at: None };
        dev.submit(&sub([255, 0, 0], [0, 255, 0])).await.unwrap();
        assert_eq!(fake.writes.lock().unwrap().len(), 1 + 2, "one report for 8 LEDs, two for 30");
        fake.writes.lock().unwrap().clear();
        dev.submit(&sub([255, 0, 0], [0, 0, 255])).await.unwrap();
        let w = fake.writes.lock().unwrap().clone();
        assert!(w.iter().all(|r| r[2] & 0x7F == 0), "only header 1 (device 0) changed");
    }

    #[tokio::test]
    async fn the_length_of_an_addressable_header_is_the_users_to_say_the_onboard_strip_is_not() {
        let fake = Fake::new(8, 1, vec![(0, 0x10), (1, 0x20)]);
        let info = probe(&mut fake.clone()).unwrap().unwrap();
        let f = fake.clone();
        let mut dev = AuraDevice::new("hid:aura".into(), "ASUS board".into(), Arc::new(move || Ok(Box::new(f.clone()) as Box<dyn Transport>)), &info, 30);
        assert_eq!(dev.info().channels.iter().map(|c| c.resizable).collect::<Vec<_>>(), vec![false, true]);
        assert!(dev.resize(0, 40).await.is_err(), "the onboard LEDs are a known number");
        dev.resize(1, 144).await.unwrap();
        assert_eq!(dev.info().channels[1].shape, Shape::strip(144));
        dev.connect().await.unwrap();
        fake.writes.lock().unwrap().clear();
        dev.submit(&Submission { frames: vec![ChannelFrame { channel: 1, pixels: Pixels::Rgb(vec![[1, 2, 3]; 144]) }], at: None }).await.unwrap();
        assert_eq!(fake.writes.lock().unwrap().len(), 8, "144 LEDs are eight reports of 20");
    }
}
