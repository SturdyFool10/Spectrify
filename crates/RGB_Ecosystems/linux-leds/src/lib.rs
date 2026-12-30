//! Linux kernel LED class devices (`/sys/class/leds/*`): keyboard backlights, laptop logos and lightbars, case LEDs,
//! anything an in-kernel driver exposes. RGB ones use the multicolor class (`multi_intensity` / `multi_index`); the
//! rest are single-intensity (mono) lights.
//!
//! Writing needs permission: the files are root-only by default. A udev rule granting your user (or an `input`/`leds`
//! group) write access to `/sys/class/leds/<name>/brightness` and `multi_intensity` is the usual fix, and this backend
//! says so when a write is refused.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, ColorModel, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const SYSFS: &str = "/sys/class/leds";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `multi_index` lists the channel order, e.g. `red green blue`.
    Multicolor { order: Vec<String> },
    Mono,
}

pub struct LinuxLed {
    info: DeviceInfo,
    dir: PathBuf,
    kind: Kind,
    max: u32,
    last: Option<Vec<u8>>,
}

impl LinuxLed {
    pub async fn open(dir: &Path) -> Option<LinuxLed> {
        let name = dir.file_name()?.to_str()?.to_string();
        let max: u32 = tokio::fs::read_to_string(dir.join("max_brightness")).await.ok()?.trim().parse().ok()?;
        tokio::fs::metadata(dir.join("brightness")).await.ok()?;
        let kind = match (tokio::fs::read_to_string(dir.join("multi_index")).await, tokio::fs::metadata(dir.join("multi_intensity")).await) {
            (Ok(index), Ok(_)) => Kind::Multicolor { order: index.split_whitespace().map(str::to_string).collect() },
            _ => Kind::Mono,
        };
        let model = match &kind {
            Kind::Multicolor { order } if order.len() == 3 => ColorModel::Rgb,
            Kind::Multicolor { .. } => return None, // RGBW etc.: not mapped yet
            Kind::Mono => ColorModel::Mono,
        };
        let caps = Capabilities { color: model, max_fps: 20.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("linux-led:{}", stable_led_name(&name)), name.clone(), "linux-leds", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]).with_aliases([format!("linux-led:{name}")]);
        info.address = Some(dir.display().to_string());
        Some(LinuxLed { info, dir: dir.to_path_buf(), kind, max, last: None })
    }

    async fn write(&self, file: &str, value: String) -> Result<()> {
        tokio::fs::write(self.dir.join(file), value).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                Error::Auth(format!("{}: permission denied. Grant write access to `{}` with a udev rule (e.g. `ACTION==\"add\", SUBSYSTEM==\"leds\", RUN+=\"/bin/chmod g+w /sys/class/leds/%k/brightness /sys/class/leds/%k/multi_intensity\"` and `/bin/chgrp leds ...`)", self.dir.display(), file))
            } else {
                Error::Io(e)
            }
        })
    }

    fn scale(&self, v: u8) -> u32 {
        (v as u32 * self.max + 127) / 255
    }
}

#[async_trait]
impl Device for LinuxLed {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        for ChannelFrame { pixels, .. } in &s.frames {
            let bytes = pixels.to_bytes();
            if self.last.as_deref() == Some(&bytes) {
                continue; // sysfs writes are not free: only send changes
            }
            match (&self.kind, pixels) {
                (Kind::Mono, Pixels::Mono(v)) => self.write("brightness", self.scale(v[0]).to_string()).await?,
                (Kind::Multicolor { order }, Pixels::Rgb(px)) => {
                    let c = px[0];
                    // intensities per channel in the device's order, and the overall brightness at maximum
                    let value = |name: &str| match name {
                        "red" => self.scale(c[0]),
                        "green" => self.scale(c[1]),
                        _ => self.scale(c[2]),
                    };
                    let line = order.iter().map(|n| value(n).to_string()).collect::<Vec<_>>().join(" ");
                    self.write("multi_intensity", line).await?;
                    self.write("brightness", self.max.to_string()).await?;
                }
                _ => return Err(Error::Protocol("pixel format does not match the LED".into())),
            }
            self.last = Some(bytes);
        }
        Ok(())
    }
}

/// Every LED class device under `root`.
pub struct LinuxLedsBackend {
    pub root: PathBuf,
}

impl Default for LinuxLedsBackend {
    fn default() -> Self {
        LinuxLedsBackend { root: PathBuf::from(SYSFS) }
    }
}

#[async_trait]
impl Backend for LinuxLedsBackend {
    fn name(&self) -> &'static str {
        "linux-leds"
    }

    fn platforms(&self) -> rgb::Platforms {
        rgb::Platforms::LINUX
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let Ok(mut entries) = tokio::fs::read_dir(&self.root).await else { return Ok(Vec::new()) };
        let mut dirs = Vec::new();
        while let Ok(Some(e)) = entries.next_entry().await {
            dirs.push(e.path());
        }
        dirs.sort();
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for d in dirs {
            // plain indicators (caps lock, disk activity, ...) are not lighting: keep backlights, RGB and anything multicolor
            let name = d.file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
            let lighting = ["kbd_backlight", "backlight", "rgb", "multicolor", "lightbar", "logo", "mood"].iter().any(|k| name.contains(k));
            if let Some(mut led) = LinuxLed::open(&d).await {
                if lighting || matches!(led.kind, Kind::Multicolor { .. }) {
                    // two that look alike after their numbers are taken out are told apart by their order
                    let id = led.info.id.clone();
                    let n = seen.entry(id.clone()).or_insert(0);
                    *n += 1;
                    if *n > 1 {
                        led.info.id = format!("{id}#{n}");
                    }
                    out.push(Box::new(led));
                }
            }
        }
        Ok(out)
    }
}

/// An LED's name without the numbers the system counts things by: `input12::capslock` is `input::capslock` (the number is how many input
/// devices came before it), and a HID device's `0003:1532:0091.0004::...` is without its `.0004`.
pub fn stable_led_name(name: &str) -> String {
    if let Some(rest) = name.strip_prefix("input") {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && rest[digits..].starts_with("::") {
            return format!("input{}", &rest[digits..]);
        }
    }
    let b = name.as_bytes();
    // bus:vendor:product.counter, four hex digits each
    if b.len() >= 19 && b[4] == b':' && b[9] == b':' && b[14] == b'.' && b[..14].iter().enumerate().all(|(i, c)| matches!(i, 4 | 9) || c.is_ascii_hexdigit()) && b[15..19].iter().all(u8::is_ascii_hexdigit) {
        return format!("{}{}", &name[..14], &name[19..]);
    }
    name.to_string()
}

#[cfg(test)]
mod stable_name_tests {
    use super::stable_led_name;

    #[test]
    fn the_counts_the_system_keeps_are_left_out_of_an_leds_name() {
        assert_eq!(stable_led_name("input12::capslock"), "input::capslock");
        assert_eq!(stable_led_name("input5::capslock"), stable_led_name("input17::capslock"));
        assert_eq!(stable_led_name("0003:1532:0091.0004::kbd_backlight"), "0003:1532:0091::kbd_backlight");
        assert_eq!(stable_led_name("asus::kbd_backlight"), "asus::kbd_backlight");
        assert_eq!(stable_led_name("rgb:kbd_backlight_1"), "rgb:kbd_backlight_1");
    }
}
