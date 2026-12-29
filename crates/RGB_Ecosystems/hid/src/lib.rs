//! Direct USB HID lighting: the vendor-neutral HID LampArray standard (usage page 0x59) and QMK keyboards (VIA / VialRGB over raw HID),
//! over hidapi on every OS.
//!
//! [`enumerate`] lists every HID interface that could carry lighting and says what was found on it; [`HidBackend`] turns the ones that
//! can be driven into devices.

pub mod aura;
pub mod ite;
pub mod lamparray;
pub mod polychrome;
pub mod transport;
pub mod via;

use async_trait::async_trait;
use rgb::{Backend, Device, Result};
use std::ffi::CString;
use std::sync::Arc;
use std::time::Duration;
use transport::{HidTransport, Opener, Transport};

/// What an interface turned out to be.
#[derive(Clone, Debug, PartialEq)]
pub enum Protocol {
    /// A QMK keyboard on the VIA/Vial raw-HID interface.
    Via(via::ViaInfo),
    LampArray { lamps: usize },
    /// An ITE RGB Fusion 2 motherboard lighting controller.
    Ite(ite::IteInfo),
    /// An ASUS Aura USB mainboard controller.
    Aura(aura::AuraInfo),
    /// An ASRock Polychrome USB controller.
    Polychrome(polychrome::PolychromeInfo),
}

#[derive(Clone, Debug)]
pub struct HidLight {
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial: Option<String>,
    pub path: CString,
    pub protocol: Protocol,
    /// `None` when it can be driven; otherwise why not.
    pub problem: Option<String>,
}

impl HidLight {
    pub fn id(&self) -> String {
        // a serial number is the same wherever it is plugged in; without one, the USB port is as close as there is
        let place = self.serial.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| location(&self.path.to_string_lossy()));
        format!("hid:{:04x}:{:04x}:{}", self.vendor_id, self.product_id, place)
    }

    pub fn describe(&self) -> String {
        let what = match &self.protocol {
            Protocol::Via(v) => match v.driver() {
                Some(via::Driver::Direct { leds }) => format!("QMK Vial keyboard, {leds} LEDs"),
                Some(via::Driver::Matrix) => "QMK VIA keyboard, one colour".to_string(),
                None => format!("QMK VIA keyboard (protocol {}), no RGB reported", v.protocol),
            },
            Protocol::LampArray { lamps } => format!("HID LampArray, {lamps} lamps"),
            Protocol::Polychrome(p) => format!("ASRock Polychrome USB, {} single-colour zones", p.zones.len()),
            Protocol::Aura(a) => format!("ASUS Aura USB {}, {} onboard LEDs, {} addressable headers", a.firmware, a.onboard_leds(), a.addressable_headers()),
            Protocol::Ite(i) => format!("ITE RGB Fusion 2 motherboard lighting {}, firmware {}, {} single-colour headers", i.hardware, i.firmware_string(), ite::HEADERS),
        };
        format!("{} [{:04x}:{:04x}] {}", self.name, self.vendor_id, self.product_id, what)
    }
}

/// Where a device without a serial number is plugged in, in a form that is the same after a reboot. `/dev/hidraw3` is numbered in the order the
/// system happened to find things, so on Linux the USB port and interface (`1-3:1.0`) are used instead; elsewhere, and if that cannot be found,
/// the path is as good as there is.
pub fn location(path: &str) -> String {
    #[cfg(target_os = "linux")]
    if let Some(name) = path.strip_prefix("/dev/hidraw") {
        if let Ok(real) = std::fs::canonicalize(format!("/sys/class/hidraw/hidraw{name}/device")) {
            if let Some(port) = usb_port_of(&real.to_string_lossy()) {
                return port.to_string();
            }
        }
    }
    path.to_string()
}

/// The `bus-port.port:config.interface` part of a sysfs path (`.../usb1/1-3/1-3.2:1.0/0003:0B05:19AF.0004` gives `1-3.2:1.0`).
pub fn usb_port_of(sysfs: &str) -> Option<&str> {
    sysfs.split('/').rev().find(|part| {
        let Some((port, interface)) = part.split_once(':') else { return false };
        let numbers = |s: &str, sep: char| !s.is_empty() && s.split(sep).all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        port.split_once('-').is_some_and(|(bus, ports)| numbers(bus, '.') && numbers(ports, '.')) && numbers(interface, '.')
    })
}

pub fn opener(path: CString) -> Opener {
    Arc::new(move || {
        let api = hidapi::HidApi::new().map_err(|e| rgb::Error::Other(e.to_string()))?;
        let dev = api.open_path(&path).map_err(|e| rgb::Error::Disconnected(format!("{}: {e}", path.to_string_lossy())))?;
        Ok(Box::new(HidTransport(dev)) as Box<dyn Transport>)
    })
}

/// Every HID interface that speaks one of the lighting protocols here, probed read-only. Nothing is written to a device that is not
/// a QMK raw-HID endpoint or a LampArray, and the probes only read.
pub fn enumerate() -> Vec<HidLight> {
    let Ok(api) = hidapi::HidApi::new() else { return Vec::new() };
    let mut out = Vec::new();
    for d in api.device_list() {
        let (page, usage) = (d.usage_page(), d.usage());
        let is_ite = d.vendor_id() == ite::VENDOR_ID && ite::PRODUCT_IDS.contains(&d.product_id()) && page == ite::USAGE_PAGE;
        let is_aura = d.vendor_id() == aura::VENDOR_ID && aura::MAINBOARD_PIDS.contains(&d.product_id()) && (d.product_id() != 0x19AF || (page, usage) == (aura::USAGE_PAGE_19AF, aura::USAGE_19AF));
        let is_polychrome = d.vendor_id() == polychrome::VENDOR_ID && polychrome::PRODUCT_IDS.contains(&d.product_id());
        let candidate = is_ite || is_aura || is_polychrome || (page == via::USAGE_PAGE && usage == via::USAGE) || (page == lamparray::USAGE_PAGE && usage == lamparray::USAGE);
        // one interface can be listed once per top-level usage
        if !candidate || out.iter().any(|l: &HidLight| l.path.as_c_str() == d.path()) {
            continue;
        }
        let light = |protocol, problem| HidLight {
            name: match (&protocol, d.product_string().unwrap_or("HID device")) {
                // the controller's own USB name is just "ITE Device"
                (Protocol::Ite(i), name) if name.starts_with("ITE") => format!("Motherboard lighting ({})", i.hardware),
                (Protocol::Polychrome(_), _) => "ASRock motherboard lighting".to_string(),
                (Protocol::Aura(a), _) => format!("ASUS motherboard lighting ({})", a.firmware),
                (_, name) => name.to_string(),
            },
            vendor_id: d.vendor_id(),
            product_id: d.product_id(),
            serial: d.serial_number().filter(|s| !s.is_empty()).map(str::to_string),
            path: d.path().to_owned(),
            protocol,
            problem,
        };
        let open = opener(d.path().to_owned());
        let probed = open().and_then(|mut t| match page {
            _ if is_ite => Ok(ite::probe(t.as_mut())?.map(Protocol::Ite)),
            _ if is_aura => Ok(aura::probe(t.as_mut())?.map(Protocol::Aura)),
            _ if is_polychrome => Ok(polychrome::probe(t.as_mut())?.map(Protocol::Polychrome)),
            via::USAGE_PAGE => Ok(via::probe(t.as_mut())?.map(Protocol::Via)),
            _ => {
                let lamps = lamparray::LampArrayReports::find(&lamparray::parse_descriptor(&t.descriptor()?)).map(|r| lamparray::read_attributes(t.as_mut(), &r)).transpose()?;
                Ok(lamps.filter(|a| a.lamps > 0).map(|a| Protocol::LampArray { lamps: a.lamps }))
            }
        });
        match probed {
            Ok(Some(p)) => {
                let problem = match &p {
                    Protocol::Via(v) if v.driver().is_none() => Some("the firmware reports no RGB lighting".to_string()),
                    _ => None,
                };
                out.push(light(p, problem));
            }
            Ok(None) => {}
            Err(e) => tracing::debug!(error = %e, path = ?d.path(), "HID lighting probe failed"),
        }
    }
    out
}

/// Builds the device for something [`enumerate`] found, or `None` when it cannot be driven.
pub fn device_for(l: &HidLight, config: &HidConfig) -> Result<Option<Box<dyn Device>>> {
    if l.problem.is_some() {
        return Ok(None);
    }
    let open = opener(l.path.clone());
    Ok(match &l.protocol {
        Protocol::Via(v) => via::ViaDevice::new(l.id(), l.name.clone(), open, v.clone()).map(|d| Box::new(d) as Box<dyn Device>),
        Protocol::Polychrome(p) => Some(Box::new(polychrome::PolychromeDevice::new(l.id(), l.name.clone(), open, p)) as Box<dyn Device>),
        Protocol::Aura(a) => Some(Box::new(aura::AuraDevice::new(l.id(), l.name.clone(), open, a, if config.aura_header_leds == 0 { 60 } else { config.aura_header_leds })) as Box<dyn Device>),
        Protocol::Ite(i) => Some(Box::new(ite::IteDevice::new(l.id(), l.name.clone(), open, i)) as Box<dyn Device>),
        Protocol::LampArray { .. } => lamparray::LampArrayDevice::probe(l.id(), l.name.clone(), open)?.map(|d| Box::new(d) as Box<dyn Device>),
    })
}

/// Which lights to take: everything found, optionally limited to USB vendor ids.
#[derive(Clone, Debug, Default)]
pub struct HidConfig {
    pub vendors: Vec<u16>,
    /// LEDs to write to each ASUS Aura addressable header (the controller cannot say how long the strip on it is); 60 when 0.
    pub aura_header_leds: usize,
}

#[derive(Default)]
pub struct HidBackend {
    pub config: HidConfig,
}

#[async_trait]
impl Backend for HidBackend {
    fn name(&self) -> &'static str {
        "hid"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let vendors = self.config.vendors.clone();
        let found = tokio::task::spawn_blocking(enumerate).await.map_err(|e| rgb::Error::Other(e.to_string()))?;
        let mut out = Vec::new();
        for l in found.into_iter().filter(|l| vendors.is_empty() || vendors.contains(&l.vendor_id)) {
            match device_for(&l, &self.config) {
                Ok(Some(d)) => out.push(d),
                Ok(None) => tracing::info!(device = %l.describe(), why = l.problem.as_deref().unwrap_or("not usable"), "HID light skipped"),
                Err(e) => tracing::warn!(device = %l.describe(), error = %e, "HID light not usable"),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod testing;

#[cfg(test)]
mod location_tests {
    use super::*;

    #[test]
    fn the_usb_port_is_found_in_a_sysfs_path() {
        assert_eq!(usb_port_of("/sys/devices/pci0000:00/0000:00:14.0/usb1/1-3/1-3.2:1.0/0003:0B05:19AF.0004"), Some("1-3.2:1.0"));
        assert_eq!(usb_port_of("/sys/devices/pci0000:00/0000:00:14.0/usb1/1-3/1-3:1.1/0003:0B05:19AF.0005"), Some("1-3:1.1"));
        assert_eq!(usb_port_of("/sys/devices/virtual/misc/uhid/0005:046D:B34E.0001"), None);
    }

    #[test]
    fn a_path_that_is_not_hidraw_is_kept_as_it_is() {
        assert_eq!(location("DevSrvsID:4294967296"), "DevSrvsID:4294967296");
    }
}
