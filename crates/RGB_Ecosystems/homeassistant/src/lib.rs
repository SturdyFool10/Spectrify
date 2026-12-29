//! Home Assistant as a gateway to every light it already knows (Zigbee, Z-Wave, Matter, IKEA, Lutron, Hue, cloud
//! lights...), through its REST API with a long-lived access token. Each `light.*` entity becomes a one-colour
//! fixture whose abilities follow the entity's `supported_color_modes`: colour lights take RGB, tunable-white lights a
//! colour temperature, the rest brightness only.
//!
//! This goes through Home Assistant over HTTP, so it is slow (a handful of updates a second per light); for lights
//! with a faster native backend (WiZ, Yeelight, Hue entertainment, ...) use that one.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, CctPixel, ChannelDesc, ChannelFrame, ColorModel, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct HomeAssistantConfig {
    /// `http://homeassistant.local:8123` (no trailing slash).
    pub url: String,
    /// A long-lived access token (profile page of your Home Assistant user).
    pub token: String,
    /// `light.desk_lamp` ...; empty means every light entity.
    pub entities: Vec<String>,
}

fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder().timeout(Duration::from_secs(5)).build().map_err(|e| Error::Other(e.to_string()))
}

/// The `light.turn_on` / `light.turn_off` request for one entity and one pixel.
pub fn service_call(entity: &str, px: &Pixels) -> Result<(&'static str, Value)> {
    let off = || ("turn_off", json!({"entity_id": entity, "transition": 0}));
    Ok(match px {
        Pixels::Rgb(p) => {
            let c = p[0];
            let max = c.iter().copied().max().unwrap_or(0);
            if max == 0 {
                return Ok(off());
            }
            let k = 255.0 / max as f32;
            ("turn_on", json!({"entity_id": entity, "rgb_color": c.map(|v| (v as f32 * k).round().min(255.0) as u8), "brightness": max, "transition": 0}))
        }
        Pixels::Cct(p) => {
            let CctPixel { kelvin, level } = p[0];
            if level == 0 { off() } else { ("turn_on", json!({"entity_id": entity, "color_temp_kelvin": kelvin, "brightness": level, "transition": 0})) }
        }
        Pixels::Mono(p) => {
            if p[0] == 0 { off() } else { ("turn_on", json!({"entity_id": entity, "brightness": p[0], "transition": 0})) }
        }
        _ => return Err(Error::Protocol("unexpected pixel format for a Home Assistant light".into())),
    })
}

pub struct HaLight {
    info: DeviceInfo,
    http: reqwest::Client,
    base: String,
    token: String,
    entity: String,
}

#[async_trait]
impl Device for HaLight {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        for ChannelFrame { pixels, .. } in &s.frames {
            let (service, body) = service_call(&self.entity, pixels)?;
            let resp = self.http.post(format!("{}/api/services/light/{service}", self.base)).bearer_auth(&self.token).json(&body).send().await.map_err(|e| Error::Disconnected(e.to_string()))?;
            match resp.status().as_u16() {
                200..=299 => {}
                401 | 403 => return Err(Error::Auth("Home Assistant rejected the access token".into())),
                code => return Err(Error::Protocol(format!("Home Assistant answered HTTP {code}"))),
            }
        }
        Ok(())
    }
}

pub struct HomeAssistantBackend {
    pub servers: Vec<HomeAssistantConfig>,
}

fn model_of(attrs: &Value) -> ColorModel {
    let modes: Vec<&str> = attrs["supported_color_modes"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if modes.iter().any(|m| matches!(*m, "rgb" | "rgbw" | "rgbww" | "hs" | "xy")) {
        ColorModel::Rgb
    } else if modes.contains(&"color_temp") {
        let k = |key: &str, d: u64| attrs[key].as_u64().unwrap_or(d) as u16;
        ColorModel::Cct { min_k: k("min_color_temp_kelvin", 2000), max_k: k("max_color_temp_kelvin", 6500) }
    } else {
        ColorModel::Mono
    }
}

#[async_trait]
impl Backend for HomeAssistantBackend {
    fn name(&self) -> &'static str {
        "homeassistant"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        for cfg in &self.servers {
            let http = client()?;
            let url = format!("{}/api/states", cfg.url.trim_end_matches('/'));
            let states = tokio::time::timeout(timeout, async { http.get(&url).bearer_auth(&cfg.token).send().await?.error_for_status()?.json::<Vec<Value>>().await }).await;
            let states = match states {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    tracing::warn!(url = %url, error = %e, "Home Assistant not usable");
                    continue;
                }
                Err(_) => {
                    tracing::warn!(url = %url, "Home Assistant did not answer in time");
                    continue;
                }
            };
            for st in states {
                let Some(id) = st["entity_id"].as_str().filter(|i| i.starts_with("light.")) else { continue };
                if !cfg.entities.is_empty() && !cfg.entities.iter().any(|e| e == id) {
                    continue;
                }
                let attrs = &st["attributes"];
                let caps = Capabilities { color: model_of(attrs), max_fps: 5.0, ..Default::default() };
                let name = attrs["friendly_name"].as_str().unwrap_or(id).to_string();
                let mut info = DeviceInfo::new(format!("homeassistant:{}:{id}", cfg.url), name, "homeassistant", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]);
                info.address = Some(cfg.url.clone());
                out.push(Box::new(HaLight { info, http: http.clone(), base: cfg.url.trim_end_matches('/').to_string(), token: cfg.token.clone(), entity: id.to_string() }));
            }
        }
        Ok(out)
    }
}

/// The Home Assistant servers on the network, found by mDNS: each needs a long-lived access token (profile page > security).
pub async fn find(timeout: std::time::Duration) -> Vec<discovery::Candidate> {
    discovery::candidates("_home-assistant._tcp.local.", "Home Assistant", "create a long-lived access token on your profile page and add it under `devices.homeassistant`", timeout).await
}
