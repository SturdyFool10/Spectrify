//! Philips Hue lights through the bridge's CLIP v2 API (HTTPS, JSON, application key). Each light is a one-colour
//! fixture: colour lights take xy + brightness, tunable-white lights a colour temperature.
//!
//! The bridge accepts roughly ten light commands a second *in total*, so lights here update at a few frames a
//! second. For fast effects use [`entertainment`]: DTLS streaming to an entertainment area at 25+ fps. The bridge's certificate is signed by Signify's private CA, which is not in any trust
//! store, so certificate checks are off for `https` (the bridge is on your LAN); use `scheme: "http"` only for tests.

pub mod entertainment;

use async_trait::async_trait;
use rgb::{Backend, Capabilities, CctPixel, ChannelDesc, ChannelFrame, ColorModel, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct HueConfig {
    pub host: String,
    /// The application key from [`register`].
    pub key: String,
    /// `https` for a real bridge.
    pub scheme: String,
}

impl HueConfig {
    pub fn new(host: impl Into<String>, key: impl Into<String>) -> Self {
        HueConfig { host: host.into(), key: key.into(), scheme: "https".into() }
    }

    fn base(&self) -> String {
        format!("{}://{}", self.scheme, self.host)
    }
}

pub(crate) fn client(scheme: &str) -> Result<reqwest::Client> {
    reqwest::Client::builder().timeout(Duration::from_secs(5)).danger_accept_invalid_certs(scheme == "https").build().map_err(|e| Error::Other(e.to_string()))
}

/// What registering with a bridge yields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registration {
    /// The application key (REST authentication).
    pub key: String,
    /// The Entertainment client key: the pre-shared key of the streaming connection (hex).
    pub client_key: Option<String>,
}

/// Press the bridge's link button, then call this within 30 seconds: it returns the keys to put in the configuration.
pub async fn register(host: &str, scheme: &str, app_name: &str) -> Result<Registration> {
    let resp: Value = client(scheme)?
        .post(format!("{scheme}://{host}/api"))
        .json(&json!({"devicetype": format!("{app_name}#spectrify"), "generateclientkey": true}))
        .send()
        .await
        .map_err(|e| Error::Disconnected(e.to_string()))?
        .json()
        .await
        .map_err(|e| Error::Protocol(e.to_string()))?;
    if let Some(key) = resp[0]["success"]["username"].as_str() {
        return Ok(Registration { key: key.to_string(), client_key: resp[0]["success"]["clientkey"].as_str().map(str::to_string) });
    }
    Err(Error::Auth(resp[0]["error"]["description"].as_str().unwrap_or("the bridge refused to register the app").to_string()))
}

/// RGB to CIE xy in Hue's wide gamut, as Philips documents it (gamma-expanded sRGB through their matrix).
pub fn rgb_to_xy(c: [u8; 3]) -> (f32, f32) {
    let lin = |v: u8| {
        let v = v as f32 / 255.0;
        if v > 0.04045 { ((v + 0.055) / 1.055).powf(2.4) } else { v / 12.92 }
    };
    let (r, g, b) = (lin(c[0]), lin(c[1]), lin(c[2]));
    let x = r * 0.664511 + g * 0.154324 + b * 0.162028;
    let y = r * 0.283881 + g * 0.668433 + b * 0.047685;
    let z = r * 0.000088 + g * 0.072310 + b * 0.986039;
    let sum = x + y + z;
    if sum <= 0.0 { (0.3127, 0.3290) } else { (x / sum, y / sum) }
}

/// The body of a light update for one pixel.
pub fn light_update(px: &Pixels) -> Result<Value> {
    let off = || json!({"on": {"on": false}, "dynamics": {"duration": 0}});
    Ok(match px {
        Pixels::Rgb(p) => {
            let c = p[0];
            let max = c.iter().copied().max().unwrap_or(0);
            if max == 0 {
                return Ok(off());
            }
            let k = 255.0 / max as f32;
            let (x, y) = rgb_to_xy(c.map(|v| (v as f32 * k).round().min(255.0) as u8));
            json!({"on": {"on": true}, "dimming": {"brightness": ((max as f32 / 255.0) * 100.0).max(1.0)}, "color": {"xy": {"x": x, "y": y}}, "dynamics": {"duration": 0}})
        }
        Pixels::Cct(p) => {
            let CctPixel { kelvin, level } = p[0];
            if level == 0 {
                off()
            } else {
                json!({"on": {"on": true}, "dimming": {"brightness": ((level as f32 / 255.0) * 100.0).max(1.0)}, "color_temperature": {"mirek": (1_000_000.0 / kelvin.max(1) as f32).round()}, "dynamics": {"duration": 0}})
            }
        }
        Pixels::Mono(p) => {
            if p[0] == 0 { off() } else { json!({"on": {"on": true}, "dimming": {"brightness": ((p[0] as f32 / 255.0) * 100.0).max(1.0)}, "dynamics": {"duration": 0}}) }
        }
        _ => return Err(Error::Protocol("unexpected pixel format for a Hue light".into())),
    })
}

pub struct HueLight {
    info: DeviceInfo,
    http: reqwest::Client,
    url: String,
    key: String,
}

#[async_trait]
impl Device for HueLight {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        for ChannelFrame { pixels, .. } in &s.frames {
            let body = light_update(pixels)?;
            let resp = self.http.put(&self.url).header("hue-application-key", &self.key).json(&body).send().await.map_err(|e| Error::Disconnected(e.to_string()))?;
            match resp.status().as_u16() {
                200..=299 => {}
                403 => return Err(Error::Auth("the Hue bridge rejected the application key".into())),
                429 => return Err(Error::Protocol("the Hue bridge is rate limiting: too many lights updating too fast".into())),
                code => return Err(Error::Protocol(format!("Hue bridge answered HTTP {code}"))),
            }
        }
        Ok(())
    }
}

pub struct HueBackend {
    pub bridges: Vec<HueConfig>,
}

fn model_of(light: &Value) -> ColorModel {
    if !light["color"].is_null() {
        return ColorModel::Rgb;
    }
    let schema = &light["color_temperature"]["mirek_schema"];
    if !light["color_temperature"].is_null() {
        let (lo, hi) = (schema["mirek_minimum"].as_f64().unwrap_or(153.0), schema["mirek_maximum"].as_f64().unwrap_or(500.0));
        return ColorModel::Cct { min_k: (1_000_000.0 / hi) as u16, max_k: (1_000_000.0 / lo) as u16 };
    }
    ColorModel::Mono
}

#[async_trait]
impl Backend for HueBackend {
    fn name(&self) -> &'static str {
        "hue"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        for cfg in &self.bridges {
            let http = client(&cfg.scheme)?;
            let url = format!("{}/clip/v2/resource/light", cfg.base());
            let got = tokio::time::timeout(timeout, async { http.get(&url).header("hue-application-key", &cfg.key).send().await?.error_for_status()?.json::<Value>().await }).await;
            let lights = match got {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => {
                    tracing::warn!(bridge = %cfg.host, error = %e, "Hue bridge not usable (is the application key right?)");
                    continue;
                }
                Err(_) => {
                    tracing::warn!(bridge = %cfg.host, "Hue bridge did not answer in time");
                    continue;
                }
            };
            for l in lights["data"].as_array().cloned().unwrap_or_default() {
                let Some(id) = l["id"].as_str() else { continue };
                let name = l["metadata"]["name"].as_str().unwrap_or("Hue light").to_string();
                // ~10 commands a second for the whole bridge: a few per light
                let caps = Capabilities { color: model_of(&l), max_fps: 3.0, ..Default::default() };
                let mut info = DeviceInfo::new(format!("hue:{}:{id}", cfg.host), name, "hue", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]);
                info.address = Some(cfg.host.clone());
                out.push(Box::new(HueLight { info, http: http.clone(), url: format!("{}/{id}", url), key: cfg.key.clone() }));
            }
        }
        Ok(out)
    }
}

/// The Philips Hue bridges on the network, found by mDNS: they still have to be paired before they can be driven.
pub async fn find(timeout: std::time::Duration) -> Vec<discovery::Candidate> {
    discovery::candidates("_hue._tcp.local.", "Philips Hue bridge", "press the link button on the bridge, then run `hue::register` to get an application key (and a client key for entertainment streaming)", timeout).await
}
