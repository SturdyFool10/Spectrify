//! Elgato Key Lights and Light Strips over their local HTTP API (port 9123, JSON). A **Key Light** is tunable white
//! (colour temperature and brightness), so it is a colour-temperature fixture and the fixture converts whatever the
//! canvas shows into a temperature and a level; a **Light Strip** takes hue, saturation and brightness.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, CctPixel, ChannelDesc, ChannelFrame, Color, ColorModel, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::json;
use std::time::Duration;

pub const PORT: u16 = 9123;
/// The Key Light's range in kelvin (143-344 mireds).
pub const MIN_K: u16 = 2900;
pub const MAX_K: u16 = 7000;

#[derive(Clone, Debug)]
pub struct ElgatoConfig {
    pub host: String,
    pub port: u16,
    pub name: Option<String>,
}

impl ElgatoConfig {
    pub fn new(host: impl Into<String>) -> Self {
        ElgatoConfig { host: host.into(), port: PORT, name: None }
    }
}

/// The request body for a colour-temperature light: `level` is 0-255.
pub fn key_light_state(p: CctPixel) -> serde_json::Value {
    if p.level == 0 {
        return json!({"numberOfLights": 1, "lights": [{"on": 0}]});
    }
    let mireds = (1_000_000.0 / p.kelvin.clamp(MIN_K, MAX_K) as f32).round() as u32;
    let brightness = ((p.level as f32 / 255.0) * 100.0).round().clamp(1.0, 100.0) as u32;
    json!({"numberOfLights": 1, "lights": [{"on": 1, "brightness": brightness, "temperature": mireds}]})
}

/// The request body for an RGB light strip.
pub fn strip_state(c: [u8; 3]) -> serde_json::Value {
    let (h, s, v) = Color::from_u8(c[0], c[1], c[2]).to_hsv();
    if v <= 0.0 {
        return json!({"numberOfLights": 1, "lights": [{"on": 0}]});
    }
    json!({"numberOfLights": 1, "lights": [{"on": 1, "hue": (h * 360.0 * 100.0).round() / 100.0, "saturation": (s * 100.0 * 100.0).round() / 100.0, "brightness": ((v * 100.0).round() as u32).clamp(1, 100)}]})
}

pub struct ElgatoDevice {
    info: DeviceInfo,
    url: String,
    http: reqwest::Client,
}

impl ElgatoDevice {
    pub async fn from_config(cfg: ElgatoConfig) -> Result<ElgatoDevice> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(3)).build().map_err(|e| Error::Other(e.to_string()))?;
        let base = format!("http://{}:{}", cfg.host, cfg.port);
        let about: serde_json::Value = http
            .get(format!("{base}/elgato/accessory-info"))
            .send()
            .await
            .map_err(|e| Error::Disconnected(format!("{base}: {e}")))?
            .json()
            .await
            .map_err(|e| Error::Protocol(format!("{base}: {e}")))?;
        let product = about["productName"].as_str().unwrap_or("Elgato light").to_string();
        let model = if product.to_lowercase().contains("strip") { ColorModel::Rgb } else { ColorModel::Cct { min_k: MIN_K, max_k: MAX_K } };
        let caps = Capabilities { color: model, max_fps: 10.0, ..Default::default() };
        let serial = about["serialNumber"].as_str().unwrap_or(&cfg.host).to_string();
        let name = cfg.name.or_else(|| about["displayName"].as_str().filter(|s| !s.is_empty()).map(str::to_string)).unwrap_or_else(|| product.clone());
        let mut info = DeviceInfo::new(format!("elgato:{serial}"), name, "elgato", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]);
        info.model = Some(product);
        info.address = Some(format!("{}:{}", cfg.host, cfg.port));
        Ok(ElgatoDevice { info, url: format!("{base}/elgato/lights"), http })
    }
}

#[async_trait]
impl Device for ElgatoDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        for ChannelFrame { pixels, .. } in &s.frames {
            let body = match pixels {
                Pixels::Cct(p) => key_light_state(p[0]),
                Pixels::Rgb(p) => strip_state(p[0]),
                _ => return Err(Error::Protocol("unexpected pixel format for an Elgato light".into())),
            };
            let resp = self.http.put(&self.url).json(&body).send().await.map_err(|e| Error::Disconnected(e.to_string()))?;
            if !resp.status().is_success() {
                return Err(Error::Protocol(format!("{}: HTTP {}", self.url, resp.status())));
            }
        }
        Ok(())
    }
}

/// Lights at known addresses, and (with `auto`) every one on the network.
#[derive(Default)]
pub struct ElgatoBackend {
    pub devices: Vec<ElgatoConfig>,
    /// Also use every light that announces itself over mDNS (`_elg._tcp`).
    pub auto: bool,
}

/// The Elgato lights on the network, found by mDNS.
pub async fn find(timeout: Duration) -> Vec<ElgatoConfig> {
    discovery::mdns_browse("_elg._tcp.local.", timeout)
        .await
        .into_iter()
        .filter_map(|s| {
            let ip = s.address()?;
            Some(ElgatoConfig { port: s.port, ..ElgatoConfig::new(ip.to_string()) })
        })
        .collect()
}

#[async_trait]
impl Backend for ElgatoBackend {
    fn name(&self) -> &'static str {
        "elgato"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        let mut devices = self.devices.clone();
        if self.auto {
            for f in find(timeout).await {
                if !devices.iter().any(|d| d.host == f.host) {
                    devices.push(f);
                }
            }
        }
        for cfg in &devices {
            match tokio::time::timeout(timeout, ElgatoDevice::from_config(cfg.clone())).await {
                Ok(Ok(d)) => out.push(Box::new(d)),
                Ok(Err(e)) => tracing::warn!(host = %cfg.host, error = %e, "Elgato light not usable"),
                Err(_) => tracing::warn!(host = %cfg.host, "Elgato light did not answer in time"),
            }
        }
        Ok(out)
    }
}
