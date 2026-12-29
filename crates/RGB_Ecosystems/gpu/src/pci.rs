//! Display adapters and their I2C buses, read from sysfs.

use std::path::{Path, PathBuf};

pub const AMD: u16 = 0x1002;
pub const NVIDIA: u16 = 0x10DE;
pub const ASUS: u16 = 0x1043;

/// One I2C adapter that hangs off a graphics card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bus {
    pub index: u32,
    /// The adapter's kernel name, for example `AMDGPU DM i2c OEM bus`.
    pub name: String,
    pub dev: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    /// `0000:03:00.0`.
    pub slot: String,
    pub vendor: u16,
    pub device: u16,
    pub subsystem_vendor: u16,
    pub subsystem_device: u16,
    pub buses: Vec<Bus>,
}

impl Card {
    pub fn ids(&self) -> String {
        format!("{:04x}:{:04x} sub {:04x}:{:04x}", self.vendor, self.device, self.subsystem_vendor, self.subsystem_device)
    }

    /// The buses a lighting chip can be on: the vendor's own board-level bus, never a display's DDC channel (writing to those talks to a monitor).
    pub fn lighting_buses(&self) -> Vec<&Bus> {
        const AMD_BUSES: [&str; 2] = ["AMDGPU DM i2c OEM bus", "AMDGPU i2c bit bus OEM 0x97"];
        self.buses
            .iter()
            .filter(|b| match self.vendor {
                AMD => AMD_BUSES.iter().any(|n| b.name.starts_with(n)),
                NVIDIA => b.name.starts_with("NVIDIA i2c adapter"),
                _ => false,
            })
            .collect()
    }
}

fn hex(path: &Path) -> Option<u32> {
    u32::from_str_radix(std::fs::read_to_string(path).ok()?.trim().trim_start_matches("0x"), 16).ok()
}

/// Every display adapter under `sysfs` (`/sys`), with its I2C adapters. `dev_root` is where the `i2c-N` device nodes live (`/dev`).
pub fn scan(sysfs: &Path, dev_root: &Path) -> Vec<Card> {
    let Ok(rd) = std::fs::read_dir(sysfs.join("bus/pci/devices")) else { return Vec::new() };
    let mut cards: Vec<Card> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            // class 0x03xxxx: display controllers
            if hex(&p.join("class"))? >> 16 != 0x03 {
                return None;
            }
            let mut buses: Vec<Bus> = std::fs::read_dir(&p)
                .ok()?
                .flatten()
                .filter_map(|d| {
                    let name = d.file_name().to_string_lossy().into_owned();
                    let index: u32 = name.strip_prefix("i2c-")?.parse().ok()?;
                    let adapter = std::fs::read_to_string(d.path().join("name")).ok()?.trim().to_string();
                    Some(Bus { index, name: adapter, dev: dev_root.join(format!("i2c-{index}")) })
                })
                .collect();
            buses.sort_by_key(|b| b.index);
            Some(Card {
                slot: e.file_name().to_string_lossy().into_owned(),
                vendor: hex(&p.join("vendor"))? as u16,
                device: hex(&p.join("device"))? as u16,
                subsystem_vendor: hex(&p.join("subsystem_vendor")).unwrap_or(0) as u16,
                subsystem_device: hex(&p.join("subsystem_device")).unwrap_or(0) as u16,
                buses,
            })
        })
        .collect();
    cards.sort_by(|a, b| a.slot.cmp(&b.slot));
    cards
}

#[cfg(test)]
pub(crate) fn fake_sysfs(root: &Path, slot: &str, vendor: &str, device: &str, sub_vendor: &str, sub_device: &str, buses: &[(u32, &str)]) {
    let d = root.join("bus/pci/devices").join(slot);
    std::fs::create_dir_all(&d).unwrap();
    for (f, v) in [("class", "0x030000"), ("vendor", vendor), ("device", device), ("subsystem_vendor", sub_vendor), ("subsystem_device", sub_device)] {
        std::fs::write(d.join(f), format!("{v}\n")).unwrap();
    }
    for (n, name) in buses {
        std::fs::create_dir_all(d.join(format!("i2c-{n}"))).unwrap();
        std::fs::write(d.join(format!("i2c-{n}/name")), format!("{name}\n")).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_and_their_lighting_buses_are_read_from_sysfs() {
        let root = std::env::temp_dir().join(format!("gpu-sysfs-{}", std::process::id()));
        fake_sysfs(&root, "0000:03:00.0", "0x1002", "0x7550", "0x1043", "0x0614", &[(2, "AMDGPU SMU 0"), (4, "AMDGPU DM i2c hw bus 0"), (8, "AMDGPU DM i2c OEM bus")]);
        fake_sysfs(&root, "0000:13:00.0", "0x1002", "0x13c0", "0x1043", "0x8877", &[(12, "AMDGPU DM i2c hw bus 0")]);
        // not a display controller
        let nic = root.join("bus/pci/devices/0000:0a:00.0");
        std::fs::create_dir_all(&nic).unwrap();
        std::fs::write(nic.join("class"), "0x020000\n").unwrap();
        let cards = scan(&root, Path::new("/dev"));
        assert_eq!(cards.len(), 2);
        assert_eq!((cards[0].slot.as_str(), cards[0].ids()), ("0000:03:00.0", "1002:7550 sub 1043:0614".to_string()));
        let lighting: Vec<_> = cards[0].lighting_buses().iter().map(|b| (b.index, b.dev.to_string_lossy().into_owned())).collect();
        assert_eq!(lighting, vec![(8, "/dev/i2c-8".to_string())], "only the OEM bus, never the display channels");
        assert!(cards[1].lighting_buses().is_empty(), "an iGPU with only display buses has nothing to probe");
        std::fs::remove_dir_all(&root).ok();
    }
}
