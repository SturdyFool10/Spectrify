//! Razer lighting: **find** what is plugged in and **describe** it, then drive it through whatever the OS offers.
//!
//! * [`enumerate`] lists Razer devices with their name, class (keyboard, mouse, speakers...), firmware and, where it can
//!   be known, the size of the lighting grid. Sources, merged: the OpenRazer daemon on Linux (authoritative: it lists
//!   what it controls and how each is laid out) and a USB scan on every OS (Razer's vendor id; it finds the device
//!   even where nothing can control it, so a UI can say so).
//! * [`RazerBackend`] turns the controllable ones into fixtures: OpenRazer on Linux (per-key matrices), the Chroma REST
//!   SDK through Synapse on Windows, driving the *kinds* of device the USB scan found. macOS has no supported control
//!   path; devices are listed but not driven.
//!
//! The Chroma REST SDK cannot list devices at all, which is why Windows leans on the USB scan.

pub mod chroma;
pub mod class;
#[cfg(target_os = "linux")]
pub mod openrazer;
pub mod usb;

pub use chroma::{bgr, effect_body, ChromaBackend, Kind, RazerConfig, DEFAULT_URL};
pub use class::Class;
#[cfg(target_os = "linux")]
pub use openrazer::Bus;

use async_trait::async_trait;
use rgb::{Backend, Device, Result};
use std::fmt;
use std::time::Duration;

/// Where we learned about a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    OpenRazer,
    Usb,
}

/// A Razer device as discovered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RazerDevice {
    pub name: String,
    pub class: Class,
    /// USB product id, when the source knows it.
    pub pid: Option<u16>,
    pub serial: Option<String>,
    pub firmware: Option<String>,
    /// `(columns, rows)` of the lighting grid, when the source knows it.
    pub grid: Option<(usize, usize)>,
    pub source: Source,
    /// Something installed here can drive it.
    pub controllable: bool,
}

impl fmt::Display for RazerDevice {
    /// One line for a UI: `Razer Nommo Chroma - speakers - 24x2 grid - firmware v1.1 - controllable via OpenRazer`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} - {}", self.name, self.class.label())?;
        match self.grid {
            Some((c, r)) => write!(f, " - {c}x{r} grid")?,
            None if self.source == Source::OpenRazer => write!(f, " - one colour")?,
            None => {}
        }
        if let Some(v) = &self.firmware {
            write!(f, " - firmware {v}")?;
        }
        match (self.source, self.controllable) {
            (Source::OpenRazer, _) => write!(f, " - controllable via OpenRazer"),
            (Source::Usb, _) => write!(f, " - found on USB, not controllable here"),
        }
    }
}

/// Same device seen by two sources: compare names loosely (OpenRazer and USB name the same product slightly differently).
fn same_device(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.to_lowercase().replace("razer", "").split_whitespace().collect::<String>();
    let (a, b) = (norm(a), norm(b));
    !a.is_empty() && (a == b || a.contains(&b) || b.contains(&a))
}

/// Every Razer device that can be found, described. Controllable devices from the OpenRazer daemon come first with the
/// full description; USB-only ones follow, marked as not controllable.
pub async fn enumerate(#[cfg(target_os = "linux")] bus: &Bus) -> Vec<RazerDevice> {
    let mut out: Vec<RazerDevice> = Vec::new();
    #[cfg(target_os = "linux")]
    match bus.connect().await {
        Ok(conn) => match openrazer::describe(&conn).await {
            Ok(list) => out.extend(list),
            Err(e) => tracing::debug!(error = %e, "OpenRazer daemon not answering"),
        },
        Err(e) => tracing::debug!(error = %e, "no D-Bus"),
    }
    let usb = tokio::task::spawn_blocking(usb::scan).await.unwrap_or_default();
    for u in usb {
        if !out.iter().any(|d| same_device(&d.name, &u.name)) {
            out.push(u);
        }
    }
    out
}

/// Razer fixtures: see the crate docs for what drives what on each OS.
pub struct RazerBackend {
    pub config: RazerConfig,
    #[cfg(target_os = "linux")]
    pub bus: Bus,
}

impl Default for RazerBackend {
    fn default() -> Self {
        RazerBackend { config: RazerConfig::default(), #[cfg(target_os = "linux")] bus: Bus::Session }
    }
}

impl RazerBackend {
    pub fn new(config: RazerConfig) -> Self {
        RazerBackend { config, ..Default::default() }
    }
}

#[async_trait]
impl Backend for RazerBackend {
    fn name(&self) -> &'static str {
        "razer"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        #[cfg(windows)]
        {
            return ChromaBackend::new(self.config.clone()).discover(timeout).await;
        }
        #[cfg(target_os = "linux")]
        {
            let _ = timeout;
            let found = enumerate(&self.bus).await;
            let mut out: Vec<Box<dyn Device>> = Vec::new();
            if let Ok(conn) = self.bus.connect().await {
                for d in found.iter().filter(|d| d.source == Source::OpenRazer) {
                    tracing::info!(device = %d, "Razer device");
                    out.push(Box::new(openrazer::OpenRazerDevice::new(conn.clone(), d)));
                }
            }
            for d in found.iter().filter(|d| d.source == Source::Usb) {
                tracing::warn!(device = %d, "found a Razer device that cannot be driven: install and start the OpenRazer daemon (openrazer-daemon) and add your user to the `plugdev` group");
            }
            return Ok(out);
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = timeout;
            for d in tokio::task::spawn_blocking(usb::scan).await.unwrap_or_default() {
                tracing::warn!(device = %d, "Razer devices cannot be driven on this operating system");
            }
            Ok(Vec::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_sources_naming_one_product_loosely_are_the_same_device() {
        assert!(same_device("Razer Naga V2 Pro (Wireless)", "Razer Naga V2 Pro"));
        assert!(same_device("Razer Nommo Chroma", "Nommo Chroma"));
        assert!(!same_device("Razer Viper 8KHz", "Razer Naga V2 Pro"));
        assert!(!same_device("", "Razer X"));
    }

    #[test]
    fn a_description_reads_as_one_line() {
        let d = RazerDevice { name: "Razer Nommo Chroma".into(), class: Class::Speakers, pid: None, serial: Some("S".into()), firmware: Some("v1.1".into()), grid: Some((24, 2)), source: Source::OpenRazer, controllable: true };
        assert_eq!(d.to_string(), "Razer Nommo Chroma - speakers - 24x2 grid - firmware v1.1 - controllable via OpenRazer");
        let u = RazerDevice { source: Source::Usb, controllable: false, grid: None, firmware: None, ..d };
        assert_eq!(u.to_string(), "Razer Nommo Chroma - speakers - found on USB, not controllable here");
    }
}
