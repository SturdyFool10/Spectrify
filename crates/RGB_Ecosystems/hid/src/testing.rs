use crate::lamparray::{self, LampArrayDevice, LampArrayReports};
use crate::transport::{Opener, Transport};
use crate::via::{self, Driver, ViaDevice};
use rgb::{ChannelFrame, Device, Pixels, Result, Submission};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// A QMK keyboard's raw-HID side, answering the way VIA and VialRGB do.
#[derive(Default)]
struct Qmk {
    matrix: [u8; 5], // brightness, effect, speed, hue, sat
    vial: bool,
    leds: u16,
    vmode: (u16, u8, u8, u8, u8),
    direct: Vec<Vec<u8>>,
    writes: Vec<Vec<u8>>,
    reply: VecDeque<Vec<u8>>,
    no_via: bool,
}

#[derive(Clone, Default)]
struct FakeQmk(Arc<Mutex<Qmk>>);

impl Transport for FakeQmk {
    fn write(&mut self, data: &[u8]) -> Result<()> {
        let mut s = self.0.lock().unwrap();
        let q = data[1..].to_vec();
        s.writes.push(q.clone());
        let mut r = vec![0u8; 32];
        r[..q.len().min(32)].copy_from_slice(&q[..q.len().min(32)]);
        let unhandled = |r: &mut Vec<u8>| r[0] = 0xFF;
        match q[0] {
            _ if s.no_via => unhandled(&mut r),
            0x01 => r[..3].copy_from_slice(&[1, 0, 9]),
            0xFE if s.vial => r[..4].copy_from_slice(&[6, 0, 0, 0]),
            0xFE => unhandled(&mut r),
            0x08 if q[1] == 3 => match q[2] {
                1 => r[3] = s.matrix[0],
                2 => r[3] = s.matrix[1],
                3 => r[3] = s.matrix[2],
                _ => (r[3], r[4]) = (s.matrix[3], s.matrix[4]),
            },
            0x08 if s.vial && q[1] == 0x40 => r[2..5].copy_from_slice(&[1, 0, 255]),
            0x08 if s.vial && q[1] == 0x43 => r[2..4].copy_from_slice(&s.leds.to_le_bytes()),
            0x08 if s.vial && q[1] == 0x41 => {
                let (m, sp, h, sa, v) = s.vmode;
                r[2..4].copy_from_slice(&m.to_le_bytes());
                r[4..8].copy_from_slice(&[sp, h, sa, v]);
            }
            0x08 => {}
            0x07 if q[1] == 3 => match q[2] {
                1 => s.matrix[0] = q[3],
                2 => s.matrix[1] = q[3],
                3 => s.matrix[2] = q[3],
                _ => (s.matrix[3], s.matrix[4]) = (q[3], q[4]),
            },
            0x07 if q[1] == 0x41 => s.vmode = (u16::from_le_bytes([q[2], q[3]]), q[4], q[5], q[6], q[7]),
            0x07 if q[1] == 0x42 => s.direct.push(q.clone()),
            _ => unhandled(&mut r),
        }
        s.reply.push_back(r);
        Ok(())
    }
    fn read(&mut self, _t: i32) -> Result<Option<Vec<u8>>> {
        Ok(self.0.lock().unwrap().reply.pop_front())
    }
    fn send_feature(&mut self, _d: &[u8]) -> Result<()> {
        unreachable!()
    }
    fn get_feature(&mut self, _i: u8, _l: usize) -> Result<Vec<u8>> {
        unreachable!()
    }
    fn descriptor(&mut self) -> Result<Vec<u8>> {
        unreachable!()
    }
}

fn opener<T: Transport + Clone + Sync + 'static>(t: &T) -> Opener {
    let t = t.clone();
    Arc::new(move || Ok(Box::new(t.clone()) as Box<dyn Transport>))
}

fn submission(pixels: Vec<[u8; 3]>) -> Submission {
    Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(pixels) }], at: None }
}

#[test]
fn firmware_without_rgb_is_described_but_not_driven() {
    // what the real KBDFANS boards do: VIA answers, every lighting value is zero
    let fake = FakeQmk::default();
    let info = via::probe(&mut fake.clone()).unwrap().unwrap();
    assert_eq!((info.protocol, info.vial, info.vialrgb.is_none(), info.driver()), (9, None, true, None));
    assert!(ViaDevice::new("x".into(), "board".into(), opener(&fake), info).is_none());
}

#[test]
fn a_device_that_is_not_via_is_not_a_keyboard() {
    let fake = FakeQmk::default();
    fake.0.lock().unwrap().no_via = true;
    assert!(via::probe(&mut fake.clone()).unwrap().is_none());
}

#[tokio::test]
async fn via_keyboard_follows_one_colour_and_gets_its_own_lighting_back() {
    let fake = FakeQmk::default();
    fake.0.lock().unwrap().matrix = [120, 7, 60, 33, 200];
    let info = via::probe(&mut fake.clone()).unwrap().unwrap();
    assert_eq!(info.driver(), Some(Driver::Matrix));
    let mut dev = ViaDevice::new("hid:1".into(), "board".into(), opener(&fake), info).unwrap();
    dev.connect().await.unwrap();
    dev.submit(&submission(vec![[255, 0, 0]])).await.unwrap();
    assert_eq!(fake.0.lock().unwrap().matrix, [255, 1, 60, 0, 255], "solid colour effect, red at full brightness");
    dev.submit(&submission(vec![[0, 0, 255]])).await.unwrap();
    assert_eq!(fake.0.lock().unwrap().matrix[3..], [170, 255], "blue is two thirds round the hue wheel");
    // reconnecting must not mistake our own colour for the keyboard's own
    dev.connect().await.unwrap();
    dev.disconnect().await;
    assert_eq!(fake.0.lock().unwrap().matrix, [120, 7, 60, 33, 200]);
}

#[tokio::test]
async fn vial_keyboard_is_a_strip_written_in_chunks_of_nine() {
    let fake = FakeQmk::default();
    {
        let mut s = fake.0.lock().unwrap();
        (s.vial, s.leds, s.vmode, s.matrix) = (true, 12, (9, 40, 1, 2, 3), [200, 9, 40, 1, 2]);
    }
    let info = via::probe(&mut fake.clone()).unwrap().unwrap();
    assert_eq!(info.vial, Some(6));
    assert_eq!(info.driver(), Some(Driver::Direct { leds: 12 }));
    let mut dev = ViaDevice::new("hid:2".into(), "vial".into(), opener(&fake), info).unwrap();
    assert_eq!(dev.info().channels[0].shape, rgb::Shape::strip(12));
    dev.connect().await.unwrap();
    assert_eq!(fake.0.lock().unwrap().vmode.0, 1, "direct mode");
    let mut leds = vec![[0, 0, 0]; 12];
    leds[0] = [0, 255, 0];
    leds[11] = [255, 0, 0];
    dev.submit(&submission(leds)).await.unwrap();
    {
        let s = fake.0.lock().unwrap();
        assert_eq!(s.direct.len(), 2);
        assert_eq!(s.direct[0][2..5], [0, 0, 9], "first LED 0, nine of them");
        assert_eq!(s.direct[0][5..8], [85, 255, 255], "green");
        assert_eq!(s.direct[1][2..5], [9, 0, 3], "then LED 9, three of them");
        assert_eq!(s.direct[1][11..14], [0, 255, 255], "LED 11 is red");
    }
    dev.disconnect().await;
    assert_eq!(fake.0.lock().unwrap().vmode, (9, 40, 1, 2, 3), "the keyboard's own effect is back");
}

#[test]
fn direct_packet_layout() {
    assert_eq!(via::direct_packet(300, &[[255, 255, 255]]), vec![0x07, 0x42, 0x2C, 0x01, 1, 0, 0, 255]);
}

// ---- LampArray ----

/// A descriptor written out byte by byte: attributes (id 1), request (2), response (3), a four-lamp multi-update (4), control (5).
fn descriptor() -> Vec<u8> {
    let mut d = vec![0x05, 0x59, 0x09, 0x01, 0xA1, 0x01];
    let feat = |d: &mut Vec<u8>, usage: u8, bits: u8, count: u8| d.extend_from_slice(&[0x09, usage, 0x75, bits, 0x95, count, 0xB1, 0x02]);
    d.extend_from_slice(&[0x85, 1, 0x09, 0x02, 0xA1, 0x02]);
    feat(&mut d, 0x03, 16, 1);
    for u in [0x04, 0x05, 0x06, 0x07, 0x08] {
        feat(&mut d, u, 32, 1);
    }
    d.push(0xC0);
    d.extend_from_slice(&[0x85, 2, 0x09, 0x20, 0xA1, 0x02]);
    feat(&mut d, 0x21, 16, 1);
    d.push(0xC0);
    d.extend_from_slice(&[0x85, 3, 0x09, 0x22, 0xA1, 0x02]);
    feat(&mut d, 0x21, 16, 1);
    for u in [0x23, 0x24, 0x25] {
        feat(&mut d, u, 32, 1);
    }
    d.push(0xC0);
    d.extend_from_slice(&[0x85, 4, 0x09, 0x50, 0xA1, 0x02]);
    feat(&mut d, 0x03, 8, 1);
    feat(&mut d, 0x55, 8, 1);
    feat(&mut d, 0x21, 16, 4);
    for u in [0x51, 0x52, 0x53, 0x54] {
        feat(&mut d, u, 8, 4);
    }
    d.push(0xC0);
    d.extend_from_slice(&[0x85, 5, 0x09, 0x70, 0xA1, 0x02]);
    feat(&mut d, 0x71, 8, 1);
    d.extend_from_slice(&[0xC0, 0xC0]);
    d
}

#[derive(Default)]
struct Lamp {
    sent: Vec<Vec<u8>>,
    current: u16,
}

#[derive(Clone, Default)]
struct FakeLampArray(Arc<Mutex<Lamp>>);

const LAMPS: u32 = 6;
const WIDTH: u32 = 50_000;

impl Transport for FakeLampArray {
    fn write(&mut self, _d: &[u8]) -> Result<()> {
        unreachable!()
    }
    fn read(&mut self, _t: i32) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }
    fn send_feature(&mut self, d: &[u8]) -> Result<()> {
        let mut s = self.0.lock().unwrap();
        if d[0] == 2 {
            s.current = u16::from_le_bytes([d[1], d[2]]);
        }
        s.sent.push(d.to_vec());
        Ok(())
    }
    fn get_feature(&mut self, id: u8, _l: usize) -> Result<Vec<u8>> {
        let lamp = self.0.lock().unwrap().current as u32;
        let le = |v: u32| v.to_le_bytes();
        Ok(match id {
            1 => [vec![1], (LAMPS as u16).to_le_bytes().to_vec(), le(WIDTH).to_vec(), le(10_000).to_vec(), le(0).to_vec(), le(1).to_vec(), le(33_000).to_vec()].concat(),
            3 => [vec![3], (lamp as u16).to_le_bytes().to_vec(), le(lamp * 10_000).to_vec(), le(5_000).to_vec(), le(0).to_vec()].concat(),
            _ => unreachable!(),
        })
    }
    fn descriptor(&mut self) -> Result<Vec<u8>> {
        Ok(descriptor())
    }
}

#[test]
fn the_descriptor_parser_finds_every_report_and_its_width() {
    let reports = lamparray::parse_descriptor(&descriptor());
    assert_eq!(reports.iter().map(|r| (r.id, r.len())).collect::<Vec<_>>(), vec![(1, 23), (2, 3), (3, 15), (4, 27), (5, 2)]);
    let found = LampArrayReports::find(&reports).unwrap();
    assert_eq!((found.attributes.id, found.request.unwrap().id, found.response.unwrap().id, found.multi_update.id, found.control.unwrap().id), (1, 2, 3, 4, 5));
    assert!(found.range_update.is_none());
}

#[test]
fn a_frame_becomes_multi_update_reports_with_the_last_one_complete() {
    let found = LampArrayReports::find(&lamparray::parse_descriptor(&descriptor())).unwrap();
    let frame: Vec<[u8; 3]> = (0..6u8).map(|i| [i, 10 + i, 20 + i]).collect();
    let reports = lamparray::frame_reports(&found, &frame);
    assert_eq!(reports.len(), 2, "four lamps per report");
    // id 4, count 4, flags 0, ids 0..3 (u16 LE), red x4, green x4, blue x4, intensity x4
    assert_eq!(reports[0], [vec![4, 4, 0, 0, 0, 1, 0, 2, 0, 3, 0], vec![0, 1, 2, 3], vec![10, 11, 12, 13], vec![20, 21, 22, 23], vec![255; 4]].concat());
    // the short last report: two lamps, complete, the spare slots repeat the final lamp
    assert_eq!(reports[1][..3], [4, 2, 1]);
    assert_eq!(reports[1][3..11], [4, 0, 5, 0, 5, 0, 5, 0]);
    assert_eq!(reports[1][11..15], [4, 5, 5, 5]);
}

#[tokio::test]
async fn lamp_array_device_reads_positions_and_takes_and_gives_back_the_lamps() {
    let fake = FakeLampArray::default();
    let mut dev = LampArrayDevice::probe("hid:la".into(), "board".into(), opener(&fake)).unwrap().unwrap();
    match &dev.info().channels[0].shape {
        rgb::Shape::Points(p) => {
            assert_eq!(p.len(), LAMPS as usize);
            assert_eq!(p[0], [0.0, 0.5, 0.5]);
            assert!((p[5][0] - 1.0).abs() < 1e-6, "{:?}", p[5]);
        }
        other => panic!("{other:?}"),
    }
    fake.0.lock().unwrap().sent.clear();
    dev.connect().await.unwrap();
    assert_eq!(fake.0.lock().unwrap().sent, vec![vec![5, 0]], "host control: autonomous mode off");
    dev.submit(&submission(vec![[1, 2, 3]; 6])).await.unwrap();
    assert_eq!(fake.0.lock().unwrap().sent.iter().filter(|r| r[0] == 4).count(), 2);
    dev.disconnect().await;
    assert_eq!(fake.0.lock().unwrap().sent.last().unwrap(), &vec![5, 1], "the device's own effects are back");
}
