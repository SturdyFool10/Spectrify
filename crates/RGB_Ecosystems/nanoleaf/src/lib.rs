//! Nanoleaf panels (Light Panels, Canvas, Shapes, Elements, Lines) through the local API on port 16021: the panel
//! layout and the switch to "external control" over HTTP, then colours streamed to the controller over UDP.
//!
//! The panels are a point cloud (each panel's position from the layout), so the fixture is a [`Shape::Points`] one:
//! whatever the canvas shows where each panel sits is what that panel shows. Pair first by holding the controller's
//! power button for 5-7 seconds and calling [`pair`]; the token it returns goes in the configuration.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::UdpSocket;

pub const PORT: u16 = 16021;
/// Shape types that carry no light: controllers, caps and connectors.
const NOT_PANELS: [u64; 4] = [12, 16, 19, 20];

#[derive(Clone, Debug)]
pub struct NanoleafConfig {
    pub host: String,
    pub port: u16,
    pub token: String,
    pub name: Option<String>,
}

impl NanoleafConfig {
    pub fn new(host: impl Into<String>, token: impl Into<String>) -> Self {
        NanoleafConfig { host: host.into(), port: PORT, token: token.into(), name: None }
    }
}

fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder().timeout(Duration::from_secs(4)).build().map_err(|e| Error::Other(e.to_string()))
}

/// Hold the power button 5-7 seconds first; returns the authorisation token.
pub async fn pair(host: &str, port: u16) -> Result<String> {
    let resp = client()?.post(format!("http://{host}:{port}/api/v1/new")).send().await.map_err(|e| Error::Disconnected(e.to_string()))?;
    if resp.status().as_u16() == 403 {
        return Err(Error::Auth("the controller is not in pairing mode: hold its power button for 5-7 seconds first".into()));
    }
    let v: Value = resp.json().await.map_err(|e| Error::Protocol(e.to_string()))?;
    v["auth_token"].as_str().map(str::to_string).ok_or_else(|| Error::Protocol("no auth_token in the reply".into()))
}

/// One UDP "extControl v2" frame: panel count, then `(panel id, r, g, b, w, transition)` per panel.
pub fn stream_frame(panels: &[(u16, [u8; 3])]) -> Vec<u8> {
    let mut f = Vec::with_capacity(2 + panels.len() * 8);
    f.extend_from_slice(&(panels.len() as u16).to_be_bytes());
    for (id, c) in panels {
        f.extend_from_slice(&id.to_be_bytes());
        f.extend_from_slice(&[c[0], c[1], c[2], 0]);
        f.extend_from_slice(&0u16.to_be_bytes()); // transition time (units of 100 ms): none, we send every frame
    }
    f
}

/// Panel ids and positions from `panelLayout/layout`, light-emitting panels only, in layout order, with positions
/// normalised into the unit square (`y` flipped, since the layout's `y` points up and shape coordinates point down).
pub fn parse_layout(layout: &Value) -> Vec<(u16, [f32; 3])> {
    let panels: Vec<(u16, f32, f32)> = layout["positionData"]
        .as_array()
        .map(|a| a.iter().filter(|p| !NOT_PANELS.contains(&p["shapeType"].as_u64().unwrap_or(0))).filter_map(|p| Some((p["panelId"].as_u64()? as u16, p["x"].as_f64()? as f32, p["y"].as_f64()? as f32))).collect())
        .unwrap_or_default();
    let (min_x, max_x) = panels.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
    let (min_y, max_y) = panels.iter().fold((f32::MAX, f32::MIN), |(a, b), p| (a.min(p.2), b.max(p.2)));
    let norm = |v: f32, lo: f32, hi: f32| if hi - lo < 1e-3 { 0.5 } else { 0.05 + 0.9 * (v - lo) / (hi - lo) };
    panels.into_iter().map(|(id, x, y)| (id, [norm(x, min_x, max_x), 1.0 - norm(y, min_y, max_y), 0.5])).collect()
}

pub struct NanoleafDevice {
    info: DeviceInfo,
    cfg: NanoleafConfig,
    ids: Vec<u16>,
    http: reqwest::Client,
    socket: Option<UdpSocket>,
    target: Option<SocketAddr>,
}

impl NanoleafDevice {
    pub async fn from_config(cfg: NanoleafConfig) -> Result<NanoleafDevice> {
        let http = client()?;
        let base = format!("http://{}:{}/api/v1/{}", cfg.host, cfg.port, cfg.token);
        let layout = Self::get(&http, &format!("{base}/panelLayout/layout")).await?;
        let panels = parse_layout(&layout);
        if panels.is_empty() {
            return Err(Error::Protocol("the controller reports no light panels".into()));
        }
        let name = match &cfg.name {
            Some(n) => n.clone(),
            None => Self::get(&http, &base).await.ok().and_then(|v| v["name"].as_str().map(str::to_string)).unwrap_or_else(|| format!("Nanoleaf {}", cfg.host)),
        };
        let caps = Capabilities { max_fps: 30.0, keepalive: Some(Duration::from_secs(1)), ..Default::default() };
        let (ids, points): (Vec<u16>, Vec<[f32; 3]>) = panels.into_iter().unzip();
        let mut info = DeviceInfo::new(format!("nanoleaf:{}", cfg.host), name, "nanoleaf", vec![ChannelDesc::new("panels", Shape::Points(points)).caps(caps)]);
        info.address = Some(format!("{}:{}", cfg.host, cfg.port));
        Ok(NanoleafDevice { info, cfg, ids, http, socket: None, target: None })
    }

    async fn get(http: &reqwest::Client, url: &str) -> Result<Value> {
        let r = http.get(url).send().await.map_err(|e| Error::Disconnected(format!("{url}: {e}")))?;
        match r.status().as_u16() {
            200..=299 => r.json().await.map_err(|e| Error::Protocol(e.to_string())),
            401 | 403 => Err(Error::Auth("the Nanoleaf token was rejected: pair again".into())),
            c => Err(Error::Protocol(format!("{url}: HTTP {c}"))),
        }
    }
}

#[async_trait]
impl Device for NanoleafDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        // ask the controller to listen for streamed colours and tell us where
        let url = format!("http://{}:{}/api/v1/{}/effects", self.cfg.host, self.cfg.port, self.cfg.token);
        let resp = self
            .http
            .put(&url)
            .json(&json!({"write": {"command": "display", "animType": "extControl", "extControlVersion": "v2"}}))
            .send()
            .await
            .map_err(|e| Error::Disconnected(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(Error::Protocol(format!("starting external control: HTTP {}", resp.status())));
        }
        let v: Value = resp.json().await.map_err(|e| Error::Protocol(e.to_string()))?;
        let port = v["streamControlPort"].as_u64().unwrap_or(60222) as u16;
        let ip = v["streamControlIpAddr"].as_str().filter(|s| !s.is_empty()).unwrap_or(&self.cfg.host).to_string();
        let target = tokio::net::lookup_host((ip.as_str(), port)).await?.next().ok_or_else(|| Error::Disconnected(format!("cannot resolve {ip}")))?;
        let socket = UdpSocket::bind("0.0.0.0:0").await?;
        socket.connect(target).await?;
        self.target = Some(target);
        self.socket = Some(socket);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let socket = self.socket.as_ref().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("Nanoleaf takes RGB".into())) };
            let panels: Vec<(u16, [u8; 3])> = self.ids.iter().copied().zip(px.iter().copied()).collect();
            socket.send(&stream_frame(&panels)).await?;
        }
        Ok(())
    }
}

pub struct NanoleafBackend {
    pub devices: Vec<NanoleafConfig>,
}

#[async_trait]
impl Backend for NanoleafBackend {
    fn name(&self) -> &'static str {
        "nanoleaf"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        for cfg in &self.devices {
            match tokio::time::timeout(timeout, NanoleafDevice::from_config(cfg.clone())).await {
                Ok(Ok(d)) => out.push(Box::new(d)),
                Ok(Err(e)) => tracing::warn!(host = %cfg.host, error = %e, "Nanoleaf not usable"),
                Err(_) => tracing::warn!(host = %cfg.host, "Nanoleaf did not answer in time"),
            }
        }
        Ok(out)
    }
}

/// The Nanoleaf controllers on the network, found by mDNS: they still have to be paired before they can be driven.
pub async fn find(timeout: std::time::Duration) -> Vec<discovery::Candidate> {
    discovery::candidates("_nanoleafapi._tcp.local.", "Nanoleaf controller", "hold its power button for 5-7 seconds, then run `nanoleaf::pair` for an auth token", timeout).await
}
