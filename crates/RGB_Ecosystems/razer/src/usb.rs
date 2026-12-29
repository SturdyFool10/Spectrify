//! What is plugged in, from USB itself (Razer's vendor id, `0x1532`): works on every OS with no Razer software, and
//! says nothing about whether the device can be controlled (that is up to Synapse or the OpenRazer daemon).

use crate::class::Class;
use crate::{RazerDevice, Source};

pub const VENDOR_ID: u16 = 0x1532;

/// One USB interface as the HID layer reports it (a device shows up once per interface).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawUsb {
    pub product_id: u16,
    pub name: String,
    pub serial: Option<String>,
}

/// Collapses the many interfaces of one physical device into one entry.
pub fn dedupe(raw: Vec<RawUsb>) -> Vec<RazerDevice> {
    let mut seen: Vec<(u16, Option<String>)> = Vec::new();
    let mut out = Vec::new();
    for r in raw {
        let key = (r.product_id, r.serial.clone());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let name = if r.name.is_empty() { format!("Razer device {:04x}", r.product_id) } else { r.name.clone() };
        out.push(RazerDevice { class: Class::from_name(&name), name, pid: Some(r.product_id), serial: r.serial, firmware: None, grid: None, source: Source::Usb, controllable: false });
    }
    out
}

/// The Razer devices on USB right now. An unreadable bus (no permission, no HID support) is an empty list.
pub fn scan() -> Vec<RazerDevice> {
    let api = match hidapi::HidApi::new() {
        Ok(a) => a,
        Err(e) => {
            tracing::debug!(error = %e, "USB scan unavailable");
            return Vec::new();
        }
    };
    dedupe(
        api.device_list()
            .filter(|d| d.vendor_id() == VENDOR_ID)
            .map(|d| RawUsb { product_id: d.product_id(), name: d.product_string().unwrap_or("").to_string(), serial: d.serial_number().filter(|s| !s.is_empty()).map(str::to_string) })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interfaces_of_one_device_collapse_and_classes_are_guessed() {
        let raw = |pid, name: &str, serial: Option<&str>| RawUsb { product_id: pid, name: name.into(), serial: serial.map(str::to_string) };
        let found = dedupe(vec![
            raw(0x0517, "Razer Nommo Chroma", None),
            raw(0x0517, "Razer Nommo Chroma", None),
            raw(0x00a8, "Razer Naga V2 Pro", Some("XYZ")),
            raw(0x00a8, "Razer Naga V2 Pro", Some("XYZ")),
            raw(0x00a8, "Razer Naga V2 Pro", Some("ABC")),
            raw(0x9999, "", None),
        ]);
        assert_eq!(found.iter().map(|d| (d.name.as_str(), d.class)).collect::<Vec<_>>(), vec![("Razer Nommo Chroma", Class::Speakers), ("Razer Naga V2 Pro", Class::Mouse), ("Razer Naga V2 Pro", Class::Mouse), ("Razer device 9999", Class::Other)]);
        assert!(found.iter().all(|d| d.source == Source::Usb && !d.controllable));
    }
}
