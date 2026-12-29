//! Laptop lighting on Linux: keyboards whose backlight the kernel splits into **zones**, each its own LED class device
//! (`/sys/class/leds/rgb:kbd_zoned_backlight-main`, `-left`, `-right`, `-corner`, `-extra`, and the zone LEDs of Dell/Alienware, TUXEDO
//! and similar drivers). [`linux_leds`] drives each LED on its own; this backend groups the sibling zones of one keyboard into a single
//! device whose channel is a strip of those zones, so the canvas can put a gradient across the keyboard.
//!
//! Laptops whose lighting is a USB HID device are covered elsewhere: ASUS ROG, Razer Blade and others show up in OpenRGB, the HID LampArray
//! driver (`hid`) and the Razer/OpenRazer backends. Single-zone backlights are plain `linux-leds` devices. Apple, Framework and most
//! Windows laptops have no zoned RGB keyboard to find here.
//!
//! Like all sysfs LED writes these need permission; see `linux-leds` for the udev rule.

use async_trait::async_trait;
use linux_leds::LinuxLed;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The marker the kernel's zoned-keyboard drivers put in each zone LED's name, before `-<zone>`.
const MARKER: &str = "kbd_zoned_backlight";

/// The zone order along the keyboard: left to right, then the extras.
fn zone_rank(zone: &str) -> usize {
    ["left", "main", "center", "right", "corner", "extra"].iter().position(|z| *z == zone).unwrap_or(usize::MAX)
}

/// Groups LED directory names (`<prefix>kbd_zoned_backlight-<zone>`) by keyboard, zones in keyboard order.
pub fn group_zones(names: &[String]) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for n in names {
        let Some((head, zone)) = n.split_once(&format!("{MARKER}-")) else { continue };
        let prefix = format!("{head}{MARKER}");
        match groups.iter_mut().find(|g| g.0 == prefix) {
            Some(g) => g.1.push((zone.to_string(), n.clone())),
            None => groups.push((prefix, vec![(zone.to_string(), n.clone())])),
        }
    }
    groups
        .into_iter()
        .map(|(prefix, mut zones)| {
            zones.sort_by(|a, b| zone_rank(&a.0).cmp(&zone_rank(&b.0)).then(a.0.cmp(&b.0)));
            (prefix, zones.into_iter().map(|z| z.1).collect())
        })
        .collect()
}

pub struct ZonedKeyboard {
    info: DeviceInfo,
    zones: Vec<LinuxLed>,
}

impl ZonedKeyboard {
    pub async fn open(root: &Path, prefix: &str, names: &[String]) -> Option<ZonedKeyboard> {
        let mut zones = Vec::new();
        for n in names {
            zones.push(LinuxLed::open(&root.join(n)).await?);
        }
        let caps = Capabilities { max_fps: 20.0, ..Default::default() };
        let label = prefix.trim_end_matches(MARKER).trim_end_matches([':', '_']).to_string();
        let name = if label.is_empty() { "Laptop keyboard".to_string() } else { format!("Laptop keyboard ({label})") };
        let mut info = DeviceInfo::new(format!("laptop:{prefix}"), name, "laptops", vec![ChannelDesc::new("zones", Shape::strip(zones.len())).caps(caps)]);
        info.model = Some(format!("{} zones: {}", zones.len(), names.join(", ")));
        Some(ZonedKeyboard { info, zones })
    }
}

#[async_trait]
impl Device for ZonedKeyboard {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("keyboard zones take RGB pixels".into())) };
        for (zone, c) in self.zones.iter_mut().zip(p) {
            zone.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![*c]) }], at: None }).await?;
        }
        Ok(())
    }
}

pub struct LaptopsBackend {
    pub root: PathBuf,
}

impl Default for LaptopsBackend {
    fn default() -> Self {
        LaptopsBackend { root: PathBuf::from(linux_leds::SYSFS) }
    }
}

#[async_trait]
impl Backend for LaptopsBackend {
    fn name(&self) -> &'static str {
        "laptops"
    }

    fn platforms(&self) -> rgb::Platforms {
        rgb::Platforms::LINUX
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let Ok(mut entries) = tokio::fs::read_dir(&self.root).await else { return Ok(Vec::new()) };
        let mut names = Vec::new();
        while let Ok(Some(e)) = entries.next_entry().await {
            names.push(e.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        for (prefix, zones) in group_zones(&names) {
            match ZonedKeyboard::open(&self.root, &prefix, &zones).await {
                Some(k) if zones.len() > 1 => out.push(Box::new(k)),
                Some(_) => {} // one zone is just a backlight: linux-leds has it
                None => tracing::warn!(keyboard = %prefix, "a keyboard zone could not be read"),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn zones_group_by_keyboard_and_sort_left_to_right() {
        let g = group_zones(&names(&["rgb:kbd_zoned_backlight-right", "input3::capslock", "rgb:kbd_zoned_backlight-left", "rgb:kbd_zoned_backlight-main", "rgb:kbd_zoned_backlight-extra", "alienware::kbd_zoned_backlight-main"]));
        assert_eq!(g.len(), 2);
        assert_eq!(g[0], ("rgb:kbd_zoned_backlight".to_string(), names(&["rgb:kbd_zoned_backlight-left", "rgb:kbd_zoned_backlight-main", "rgb:kbd_zoned_backlight-right", "rgb:kbd_zoned_backlight-extra"])));
        assert_eq!(g[1].1.len(), 1);
    }

    fn make_led(root: &Path, name: &str) -> PathBuf {
        let d = root.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("max_brightness"), "255\n").unwrap();
        std::fs::write(d.join("brightness"), "0\n").unwrap();
        std::fs::write(d.join("multi_index"), "red green blue\n").unwrap();
        std::fs::write(d.join("multi_intensity"), "0 0 0\n").unwrap();
        d
    }

    #[tokio::test]
    async fn a_zoned_keyboard_is_one_strip_and_each_zone_gets_its_colour() {
        let root = std::env::temp_dir().join(format!("laptops-test-{}", std::process::id()));
        let dirs: Vec<PathBuf> = ["left", "main", "right"].iter().map(|z| make_led(&root, &format!("rgb:kbd_zoned_backlight-{z}"))).collect();
        make_led(&root, "tpacpi::kbd_backlight"); // a plain backlight is not part of any keyboard group
        let backend = LaptopsBackend { root: root.clone() };
        let mut devices = backend.discover(Duration::from_secs(1)).await.unwrap();
        assert_eq!(devices.len(), 1);
        let kb = &mut devices[0];
        assert_eq!(kb.info().channels[0].shape, Shape::strip(3));
        assert_eq!(kb.info().name, "Laptop keyboard (rgb)");
        kb.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[255, 0, 0], [0, 255, 0], [0, 0, 255]]) }], at: None }).await.unwrap();
        let intensity = |d: &PathBuf| std::fs::read_to_string(d.join("multi_intensity")).unwrap().trim().to_string();
        assert_eq!([intensity(&dirs[0]), intensity(&dirs[1]), intensity(&dirs[2])], ["255 0 0", "0 255 0", "0 0 255"]);
        assert_eq!(std::fs::read_to_string(dirs[1].join("brightness")).unwrap().trim(), "255");
        std::fs::remove_dir_all(&root).ok();
    }
}
