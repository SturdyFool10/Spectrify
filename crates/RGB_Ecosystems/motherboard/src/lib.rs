//! Motherboard lighting (RGB headers, chipset and I/O-shield LEDs).
//!
//! **Driven:** ITE RGB Fusion 2 controllers (`048d:5702`, `048d:8297`), used by Gigabyte boards and many others, with every header a
//! single-colour light ([`hid::ite`]); ASUS Aura USB controllers, with the onboard LEDs and every addressable header a strip
//! ([`hid::aura`]); and ASRock Polychrome USB controllers, one colour per zone ([`hid::polychrome`]). Both run over USB HID on Windows, macOS and Linux with no vendor software.
//!
//! **Reported, not driven:** MSI Mystic Light and the ASUS addressable-only controllers. MSI's controller has bricked boards when written
//! with a wrong packet (OpenRGB disables it for boards it has not tested), so it is detected and left alone. [`scan`] lists them so the
//! application can say what is on the board and why it stays dark; OpenRGB (the `openrgb` backend) drives most of them.

use async_trait::async_trait;
use rgb::{Backend, Device, Result};
use std::time::Duration;

/// A motherboard lighting controller that is present.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Controller {
    pub vendor: &'static str,
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    /// Whether this crate drives it.
    pub driven: bool,
}

/// Recognises a motherboard lighting controller from its USB ids and name.
pub fn classify(vendor_id: u16, product_id: u16, name: &str) -> Option<Controller> {
    let lower = name.to_lowercase();
    let controller = |vendor, driven| Some(Controller { vendor, name: name.to_string(), vendor_id, product_id, driven });
    match vendor_id {
        0x048D if hid::ite::PRODUCT_IDS.contains(&product_id) => controller("ITE (Gigabyte and others)", true),
        0x0B05 if hid::aura::MAINBOARD_PIDS.contains(&product_id) => controller("ASUS Aura", true),
        0x0B05 if hid::aura::ADDRESSABLE_ONLY_PIDS.contains(&product_id) => controller("ASUS Aura (addressable headers only)", false),
        0x0B05 if lower.contains("aura") || lower.contains("led controller") => controller("ASUS Aura", false),
        0x1462 if lower.contains("mystic") || lower.contains("led") || lower.contains("msi") => controller("MSI Mystic Light", false),
        0x26CE if hid::polychrome::PRODUCT_IDS.contains(&product_id) => controller("ASRock Polychrome", true),
        0x26CE => controller("ASRock Polychrome", false),
        _ => None,
    }
}

/// The motherboard lighting controllers on USB right now.
pub fn scan() -> Vec<Controller> {
    let Ok(api) = hidapi::HidApi::new() else { return Vec::new() };
    let mut out: Vec<Controller> = Vec::new();
    for d in api.device_list() {
        if let Some(c) = classify(d.vendor_id(), d.product_id(), d.product_string().unwrap_or("")) {
            if !out.iter().any(|o| (o.vendor_id, o.product_id) == (c.vendor_id, c.product_id)) {
                out.push(c);
            }
        }
    }
    out
}

/// Drives the ITE controllers and reports the rest.
#[derive(Default)]
pub struct MotherboardBackend;

#[async_trait]
impl Backend for MotherboardBackend {
    fn name(&self) -> &'static str {
        "motherboard"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        for c in tokio::task::spawn_blocking(scan).await.unwrap_or_default().into_iter().filter(|c| !c.driven) {
            tracing::info!(controller = %c.name, vendor = c.vendor, ids = format!("{:04x}:{:04x}", c.vendor_id, c.product_id), "motherboard lighting found but not driven here; the openrgb backend can drive it");
        }
        // only the ITE controllers: other HID lights are the `hid` backend's business
        let mut devices = Vec::new();
        for d in hid::HidBackend::default().discover(timeout).await? {
            if d.info().model.as_deref().is_some_and(|m| m.starts_with("ITE RGB Fusion") || m.starts_with("ASUS Aura USB") || m.starts_with("ASRock Polychrome")) {
                devices.push(d);
            }
        }
        Ok(devices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controllers_are_recognised_by_ids_and_names() {
        assert!(classify(0x048D, 0x5702, "ITE Device").unwrap().driven);
        assert!(classify(0x048D, 0x8297, "ITE Device").unwrap().driven);
        assert!(classify(0x048D, 0x5702 + 1, "ITE Device").is_none(), "other ITE chips are keyboards and the like");
        let aura = classify(0x0B05, 0x19AF, "AURA LED Controller").unwrap();
        assert_eq!((aura.vendor, aura.driven), ("ASUS Aura", true));
        assert!(classify(0x0B05, 0x19AF, "AURA LED Controller").unwrap().driven, "ASUS mainboard controllers are driven");
        assert!(!classify(0x0B05, 0x1867, "").unwrap().driven, "addressable-only controllers are recognised, not driven");
        assert!(classify(0x0B05, 0x1234, "ASUS ROG Gladius mouse").is_none());
        assert_eq!(classify(0x1462, 0x7C80, "MSI Mystic Light MS_1562").unwrap().vendor, "MSI Mystic Light");
        assert_eq!(classify(0x26CE, 0x01A2, "").unwrap().vendor, "ASRock Polychrome");
        assert!(classify(0x26CE, 0x01A2, "").unwrap().driven);
        assert!(classify(0x1532, 0x0517, "Razer Nommo Chroma").is_none());
    }
}
