//! The HID LampArray standard (usage page `0x59`): one protocol for any device that declares itself a lamp array, keyboards and
//! motherboard controllers included.
//!
//! Report ids and field widths are the device's to choose, so nothing is hard-coded: [`parse_descriptor`] reads the report descriptor
//! into [`Report`]s, [`LampArrayReports::find`] picks out the ones LampArray defines by the usages they carry, and [`Report::pack`] and
//! [`Report::unpack`] move values in and out of the right bits.

use crate::transport::{Link, Opener, Transport};
use async_trait::async_trait;
use rgb::{Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};

pub const USAGE_PAGE: u16 = 0x59;
pub const USAGE: u16 = 0x01;

const fn u(usage: u32) -> u32 {
    (USAGE_PAGE as u32) << 16 | usage
}
const LAMP_COUNT: u32 = u(0x03);
const BOUNDING_WIDTH: u32 = u(0x04);
const BOUNDING_HEIGHT: u32 = u(0x05);
const BOUNDING_DEPTH: u32 = u(0x06);
const KIND: u32 = u(0x07);
const MIN_UPDATE_INTERVAL: u32 = u(0x08);
const LAMP_ID: u32 = u(0x21);
const POSITION_X: u32 = u(0x23);
const POSITION_Y: u32 = u(0x24);
const POSITION_Z: u32 = u(0x25);
const RED: u32 = u(0x51);
const GREEN: u32 = u(0x52);
const BLUE: u32 = u(0x53);
const INTENSITY: u32 = u(0x54);
const UPDATE_FLAGS: u32 = u(0x55);
const RANGE_START: u32 = u(0x61);
const AUTONOMOUS: u32 = u(0x71);
/// `LampUpdateComplete`: the device shows the lamps once it has the report that carries this bit.
const UPDATE_COMPLETE: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Input,
    Output,
    Feature,
}

/// One value in a report: `bits` wide, carrying `usage` (`page << 16 | id`), or padding when `usage` is `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub usage: Option<u32>,
    pub bits: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub id: u8,
    pub kind: Kind,
    pub fields: Vec<Field>,
}

impl Report {
    pub fn has(&self, usage: u32) -> bool {
        self.fields.iter().any(|f| f.usage == Some(usage))
    }

    /// How many times the report repeats `usage` (an 8-lamp update has eight `LampId`s).
    pub fn count(&self, usage: u32) -> usize {
        self.fields.iter().filter(|f| f.usage == Some(usage)).count()
    }

    /// Bytes on the wire, including the report id when the device numbers its reports.
    pub fn len(&self) -> usize {
        let bits: usize = self.fields.iter().map(|f| f.bits).sum();
        bits.div_ceil(8) + usize::from(self.id != 0)
    }

    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Builds the report: `value(usage, n)` is the value of the `n`th field carrying `usage` (0-based).
    pub fn pack(&self, value: &dyn Fn(u32, usize) -> u32) -> Vec<u8> {
        let mut out = vec![0u8; self.len()];
        out[0] = self.id;
        let base = usize::from(self.id != 0);
        let mut seen = std::collections::HashMap::<u32, usize>::new();
        let mut at = 0usize;
        for f in &self.fields {
            if let Some(usage) = f.usage {
                let n = seen.entry(usage).or_insert(0);
                let v = value(usage, *n) as u64;
                *n += 1;
                for bit in 0..f.bits {
                    if v >> bit & 1 == 1 {
                        out[base + (at + bit) / 8] |= 1 << ((at + bit) % 8);
                    }
                }
            }
            at += f.bits;
        }
        out
    }

    /// The reverse of [`Report::pack`]: `(usage, occurrence, value)` for every field.
    pub fn unpack(&self, bytes: &[u8]) -> Vec<(u32, usize, u32)> {
        let base = usize::from(self.id != 0);
        let mut seen = std::collections::HashMap::<u32, usize>::new();
        let mut at = 0usize;
        let mut out = Vec::new();
        for f in &self.fields {
            if let Some(usage) = f.usage {
                let mut v = 0u64;
                for bit in 0..f.bits.min(32) {
                    if bytes.get(base + (at + bit) / 8).is_some_and(|b| b >> ((at + bit) % 8) & 1 == 1) {
                        v |= 1 << bit;
                    }
                }
                let n = seen.entry(usage).or_insert(0);
                out.push((usage, *n, v as u32));
                *n += 1;
            }
            at += f.bits;
        }
        out
    }
}

/// Every Input/Output/Feature report a descriptor declares, with its fields in wire order.
pub fn parse_descriptor(d: &[u8]) -> Vec<Report> {
    let mut reports: Vec<Report> = Vec::new();
    let (mut page, mut size, mut count, mut id) = (0u32, 0usize, 0usize, 0u8);
    let (mut usages, mut min, mut max): (Vec<u32>, Option<u32>, Option<u32>) = (Vec::new(), None, None);
    let mut i = 0;
    while i < d.len() {
        let b = d[i];
        if b == 0xFE {
            // long item: skip it whole
            i += 3 + d.get(i + 1).copied().unwrap_or(0) as usize;
            continue;
        }
        let n = match b & 3 {
            3 => 4,
            n => n as usize,
        };
        let v = d.get(i + 1..i + 1 + n).map(|s| s.iter().rev().fold(0u32, |a, &x| a << 8 | x as u32)).unwrap_or(0);
        let full = |v: u32| if n == 4 { v } else { page << 16 | v };
        match b & 0xFC {
            0x04 => page = v,
            0x74 => size = v as usize,
            0x94 => count = v as usize,
            0x84 => id = v as u8,
            0x08 => usages.push(full(v)),
            0x18 => min = Some(full(v)),
            0x28 => max = Some(full(v)),
            tag @ (0x80 | 0x90 | 0xB0) => {
                let kind = match tag {
                    0x80 => Kind::Input,
                    0x90 => Kind::Output,
                    _ => Kind::Feature,
                };
                if let (Some(a), Some(z)) = (min, max) {
                    usages.extend(a..=z.max(a));
                }
                let constant = v & 1 == 1;
                let fields: Vec<Field> = (0..count).map(|k| Field { usage: if constant { None } else { usages.get(k).or(usages.last()).copied() }, bits: size }).collect();
                match reports.iter_mut().find(|r| r.id == id && r.kind == kind) {
                    Some(r) => r.fields.extend(fields),
                    None => reports.push(Report { id, kind, fields }),
                }
                usages.clear();
                (min, max) = (None, None);
            }
            // collections end local state too
            0xA0 | 0xC0 => {
                usages.clear();
                (min, max) = (None, None);
            }
            _ => {}
        }
        i += 1 + n;
    }
    reports
}

/// The reports LampArray defines, found by what they carry.
#[derive(Clone, Debug)]
pub struct LampArrayReports {
    pub attributes: Report,
    pub request: Option<Report>,
    pub response: Option<Report>,
    pub multi_update: Report,
    pub range_update: Option<Report>,
    pub control: Option<Report>,
}

impl LampArrayReports {
    pub fn find(reports: &[Report]) -> Option<LampArrayReports> {
        let pick = |pred: &dyn Fn(&Report) -> bool| reports.iter().find(|r| pred(r)).cloned();
        Some(LampArrayReports {
            attributes: pick(&|r| r.kind == Kind::Feature && r.has(BOUNDING_WIDTH))?,
            request: pick(&|r| r.kind == Kind::Feature && r.has(LAMP_ID) && !r.has(POSITION_X) && !r.has(RED) && !r.has(RANGE_START)),
            response: pick(&|r| r.kind == Kind::Feature && r.has(POSITION_X)),
            multi_update: pick(&|r| r.kind != Kind::Input && r.has(RED) && r.has(LAMP_ID) && !r.has(RANGE_START))?,
            range_update: pick(&|r| r.kind != Kind::Input && r.has(RANGE_START)),
            control: pick(&|r| r.kind != Kind::Input && r.has(AUTONOMOUS)),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attributes {
    pub lamps: usize,
    /// The bounding box in micrometres.
    pub size: [u32; 3],
    pub kind: u32,
    pub min_update_interval_us: u32,
}

fn lookup(values: &[(u32, usize, u32)], usage: u32) -> u32 {
    values.iter().find(|(u, n, _)| *u == usage && *n == 0).map(|v| v.2).unwrap_or(0)
}

fn send(t: &mut dyn Transport, r: &Report, bytes: &[u8]) -> Result<()> {
    match r.kind {
        Kind::Feature => t.send_feature(bytes),
        _ => t.write(bytes),
    }
}

pub fn read_attributes(t: &mut dyn Transport, r: &LampArrayReports) -> Result<Attributes> {
    let bytes = t.get_feature(r.attributes.id, r.attributes.len())?;
    let v = r.attributes.unpack(&bytes);
    Ok(Attributes { lamps: lookup(&v, LAMP_COUNT) as usize, size: [lookup(&v, BOUNDING_WIDTH), lookup(&v, BOUNDING_HEIGHT), lookup(&v, BOUNDING_DEPTH)], kind: lookup(&v, KIND), min_update_interval_us: lookup(&v, MIN_UPDATE_INTERVAL) })
}

/// Where each lamp is, as a fraction of the bounding box; `None` when the device will not say.
pub fn read_positions(t: &mut dyn Transport, r: &LampArrayReports, a: &Attributes) -> Result<Option<Vec<[f32; 3]>>> {
    let (Some(req), Some(resp)) = (&r.request, &r.response) else { return Ok(None) };
    let mut out = Vec::with_capacity(a.lamps);
    for lamp in 0..a.lamps {
        let packet = req.pack(&|usage, _| if usage == LAMP_ID { lamp as u32 } else { 0 });
        t.send_feature(&packet)?;
        let v = resp.unpack(&t.get_feature(resp.id, resp.len())?);
        let unit = |value: u32, size: u32| if size == 0 { 0.5 } else { (value as f32 / size as f32).clamp(0.0, 1.0) };
        out.push([unit(lookup(&v, POSITION_X), a.size[0]), unit(lookup(&v, POSITION_Y), a.size[1]), unit(lookup(&v, POSITION_Z), a.size[2])]);
    }
    Ok(Some(out))
}

/// Takes the lamps from the device's own effects (`autonomous`) or for the host.
pub fn set_autonomous(t: &mut dyn Transport, r: &LampArrayReports, autonomous: bool) -> Result<()> {
    if let Some(c) = &r.control {
        send(t, c, &c.pack(&|usage, _| u32::from(usage == AUTONOMOUS && autonomous)))?;
    }
    Ok(())
}

/// The reports that show `frame` (lamp `i` = `frame[i]`): up to a multi-update's capacity of lamps each, the last one marked complete.
pub fn frame_reports(r: &LampArrayReports, frame: &[[u8; 3]]) -> Vec<Vec<u8>> {
    let per = r.multi_update.count(LAMP_ID).max(1);
    let chunks = frame.len().div_ceil(per);
    frame
        .chunks(per)
        .enumerate()
        .map(|(c, chunk)| {
            r.multi_update.pack(&|usage, n| {
                let lamp = c * per + n;
                let colour = chunk.get(n);
                match usage {
                    LAMP_COUNT => chunk.len() as u32,
                    UPDATE_FLAGS => u32::from(c + 1 == chunks) * UPDATE_COMPLETE,
                    // a short last report repeats its final lamp rather than naming one that does not exist
                    LAMP_ID => (if colour.is_some() { lamp } else { c * per + chunk.len() - 1 }) as u32,
                    RED => colour.map_or(chunk[chunk.len() - 1][0], |c| c[0]) as u32,
                    GREEN => colour.map_or(chunk[chunk.len() - 1][1], |c| c[1]) as u32,
                    BLUE => colour.map_or(chunk[chunk.len() - 1][2], |c| c[2]) as u32,
                    INTENSITY => 255,
                    _ => 0,
                }
            })
        })
        .collect()
}

pub struct LampArrayDevice {
    info: DeviceInfo,
    open: Opener,
    link: Link,
    reports: LampArrayReports,
    lamps: usize,
}

impl LampArrayDevice {
    /// Opens the device once to read its descriptor and attributes. `Ok(None)` when it declares no usable LampArray.
    pub fn probe(id: String, name: String, open: Opener) -> Result<Option<LampArrayDevice>> {
        let mut t = open()?;
        let Some(reports) = LampArrayReports::find(&parse_descriptor(&t.descriptor()?)) else { return Ok(None) };
        let attrs = read_attributes(t.as_mut(), &reports)?;
        if attrs.lamps == 0 {
            return Ok(None);
        }
        let positions = read_positions(t.as_mut(), &reports, &attrs).unwrap_or(None);
        let shape = match positions {
            Some(p) if p.len() == attrs.lamps => Shape::Points(p),
            _ => Shape::strip(attrs.lamps),
        };
        let min_interval = attrs.min_update_interval_us.max(1) as f32 / 1_000_000.0;
        let caps = Capabilities { max_fps: (1.0 / min_interval).clamp(1.0, 60.0), ..Default::default() };
        let mut info = DeviceInfo::new(id, name, "hid", vec![ChannelDesc::new("lamps", shape).caps(caps)]);
        info.model = Some(format!("HID LampArray, {} lamps", attrs.lamps));
        Ok(Some(LampArrayDevice { info, open, link: Link::new(), reports, lamps: attrs.lamps }))
    }
}

#[async_trait]
impl Device for LampArrayDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        self.link.set((self.open)()?);
        let r = self.reports.clone();
        self.link.with(move |t| set_autonomous(t, &r, false)).await
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else {
            return Err(Error::Protocol("a lamp array takes RGB pixels".into()));
        };
        let mut frame = p.clone();
        frame.resize(self.lamps, [0; 3]);
        let r = self.reports.clone();
        self.link
            .with(move |t| {
                for bytes in frame_reports(&r, &frame) {
                    send(t, &r.multi_update, &bytes)?;
                }
                Ok(())
            })
            .await
    }

    async fn disconnect(&mut self) {
        let r = self.reports.clone();
        let _ = self.link.with(move |t| set_autonomous(t, &r, true)).await;
        self.link.close();
    }
}
