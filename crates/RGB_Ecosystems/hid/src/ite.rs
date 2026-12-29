//! ITE RGB Fusion 2 controllers (`048d:5702` and `048d:8297`): the lighting chip on Gigabyte and many other motherboards.
//!
//! The protocol is the one liquidctl documents (its `rgb_fusion2` driver). Every message is a 64-byte HID *feature* report with id
//! `0xCC`. `cc 60` asks for the controller's information; a header is set with a "fixed colour" record addressed by register
//! (`0x20..0x27`) and one-hot mask, and `cc 28 ff` makes the pending changes visible. Each of the eight headers takes one colour,
//! so the controller is eight single-colour lights. The controller cannot be asked what it was showing, so the lights stay on the last
//! colour when the application stops.

use crate::transport::{Link, Opener, Transport};
use async_trait::async_trait;
use rgb::{Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};

pub const VENDOR_ID: u16 = 0x048D;
pub const PRODUCT_IDS: [u16; 2] = [0x5702, 0x8297];
pub const USAGE_PAGE: u16 = 0xFF89;
const REPORT_ID: u8 = 0xCC;
const REPORT_LEN: usize = 64;
const INIT: u8 = 0x60;
const APPLY: u8 = 0x28;
const MODE_FIXED: u8 = 0x01;
/// The brightness liquidctl sends for the fixed mode.
const BRIGHTNESS: u8 = 90;
pub const HEADERS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IteInfo {
    pub firmware: [u8; 4],
    pub hardware: String,
}

impl IteInfo {
    pub fn firmware_string(&self) -> String {
        self.firmware.iter().map(u8::to_string).collect::<Vec<_>>().join(".")
    }
}

fn padded(bytes: &[u8]) -> Vec<u8> {
    let mut v = bytes.to_vec();
    v.resize(REPORT_LEN, 0);
    v
}

/// The report that makes `colour` the fixed colour of header `header` (0-7).
pub fn colour_packet(header: usize, colour: [u8; 3]) -> Vec<u8> {
    let mut p = vec![0u8; REPORT_LEN];
    p[0] = REPORT_ID;
    p[1] = 0x20 + header as u8;
    p[2] = 1 << header;
    p[11] = MODE_FIXED;
    // the controller wants blue, green, red; black is "off"
    let off = colour == [0, 0, 0];
    p[12] = if off { 0 } else { BRIGHTNESS };
    p[14..17].copy_from_slice(&[colour[2], colour[1], colour[0]]);
    p
}

pub fn apply_packet() -> Vec<u8> {
    padded(&[REPORT_ID, APPLY, 0xFF])
}

pub fn parse_info(reply: &[u8]) -> Option<IteInfo> {
    if reply.len() < 13 || !matches!(reply[0], REPORT_ID | 0) || reply[1] != 0x01 {
        return None;
    }
    let end = reply[12..].iter().position(|&b| b == 0).map_or(reply.len(), |n| 12 + n);
    Some(IteInfo { firmware: [reply[4], reply[5], reply[6], reply[7]], hardware: String::from_utf8_lossy(&reply[12..end]).into_owned() })
}

/// Asks the controller who it is (`cc 60`). `None` when whatever answered is not one of these.
pub fn probe(t: &mut dyn Transport) -> Result<Option<IteInfo>> {
    t.send_feature(&padded(&[REPORT_ID, INIT]))?;
    Ok(parse_info(&t.get_feature(REPORT_ID, REPORT_LEN)?))
}

pub struct IteDevice {
    info: DeviceInfo,
    open: Opener,
    link: Link,
    shown: [Option<[u8; 3]>; HEADERS],
}

impl IteDevice {
    pub fn new(id: String, name: String, open: Opener, found: &IteInfo) -> IteDevice {
        let caps = Capabilities { max_fps: 20.0, ..Default::default() };
        let channels = (0..HEADERS).map(|i| ChannelDesc::new(format!("LED{}", i + 1), Shape::Single).caps(caps.clone())).collect();
        let mut info = DeviceInfo::new(id, name, "hid", channels);
        info.model = Some(format!("ITE RGB Fusion 2 {} firmware {}", found.hardware, found.firmware_string()));
        IteDevice { info, open, link: Link::new(), shown: [None; HEADERS] }
    }
}

#[async_trait]
impl Device for IteDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        self.link.set((self.open)()?);
        self.shown = [None; HEADERS];
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let mut changed = Vec::new();
        for ChannelFrame { channel, pixels } in &s.frames {
            let Pixels::Rgb(p) = pixels else { return Err(Error::Protocol("an RGB header takes RGB pixels".into())) };
            let c = p.first().copied().unwrap_or([0; 3]);
            if *channel < HEADERS && self.shown[*channel] != Some(c) {
                changed.push((*channel, c));
            }
        }
        if changed.is_empty() {
            return Ok(());
        }
        let packets: Vec<Vec<u8>> = changed.iter().map(|&(h, c)| colour_packet(h, c)).collect();
        self.link
            .with(move |t| {
                for p in &packets {
                    t.send_feature(p)?;
                }
                t.send_feature(&apply_packet())
            })
            .await?;
        for (h, c) in changed {
            self.shown[h] = Some(c);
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
    use rgb::Submission;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<Vec<Vec<u8>>>>);

    impl Transport for Fake {
        fn write(&mut self, _: &[u8]) -> Result<()> {
            unreachable!()
        }
        fn read(&mut self, _: i32) -> Result<Option<Vec<u8>>> {
            Ok(None)
        }
        fn send_feature(&mut self, d: &[u8]) -> Result<()> {
            self.0.lock().unwrap().push(d.to_vec());
            Ok(())
        }
        fn get_feature(&mut self, _: u8, _: usize) -> Result<Vec<u8>> {
            let mut r = vec![0u8; REPORT_LEN];
            r[0] = REPORT_ID;
            r[1] = 1;
            r[4..8].copy_from_slice(&[1, 0, 3, 7]);
            r[12..21].copy_from_slice(b"IT5702-GI");
            Ok(r)
        }
        fn descriptor(&mut self) -> Result<Vec<u8>> {
            unreachable!()
        }
    }

    #[test]
    fn packets_match_liquidctls_layout() {
        let p = colour_packet(2, [10, 20, 30]);
        assert_eq!(p.len(), 64);
        assert_eq!((p[0], p[1], p[2]), (0xCC, 0x22, 0x04), "register 0x20 + header, one-hot mask");
        assert_eq!((p[11], p[12]), (1, 90), "fixed mode at its brightness");
        assert_eq!(p[14..17], [30, 20, 10], "blue, green, red");
        assert_eq!(colour_packet(0, [0, 0, 0])[12], 0, "black switches the header off");
        assert_eq!(apply_packet()[..4], [0xCC, 0x28, 0xFF, 0]);
    }

    #[test]
    fn the_info_reply_is_decoded_and_strangers_are_refused() {
        let info = probe(&mut Fake::default()).unwrap().unwrap();
        assert_eq!((info.firmware_string().as_str(), info.hardware.as_str()), ("1.0.3.7", "IT5702-GI"));
        assert!(parse_info(&[0x55; 64]).is_none());
    }

    #[tokio::test]
    async fn only_changed_headers_are_written_then_applied_once() {
        let fake = Fake::default();
        let opener: Opener = {
            let f = fake.clone();
            Arc::new(move || Ok(Box::new(f.clone()) as Box<dyn Transport>))
        };
        let mut dev = IteDevice::new("hid:ite".into(), "board".into(), opener, &IteInfo { firmware: [1, 0, 0, 0], hardware: "x".into() });
        assert_eq!(dev.info().channels.len(), 8);
        dev.connect().await.unwrap();
        let frame = |a: [u8; 3], b: [u8; 3]| Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![a]) }, ChannelFrame { channel: 3, pixels: Pixels::Rgb(vec![b]) }], at: None };
        dev.submit(&frame([255, 0, 0], [0, 0, 255])).await.unwrap();
        {
            let sent = fake.0.lock().unwrap();
            assert_eq!(sent.len(), 3);
            assert_eq!((sent[0][1], sent[1][1], sent[2][1]), (0x20, 0x23, 0x28));
        }
        fake.0.lock().unwrap().clear();
        dev.submit(&frame([255, 0, 0], [0, 255, 0])).await.unwrap();
        let sent = fake.0.lock().unwrap();
        assert_eq!(sent.len(), 2, "header 0 is unchanged, so header 3 and the apply only");
        assert_eq!((sent[0][1], sent[0][14..17].to_vec()), (0x23, vec![0, 255, 0]));
    }
}
