//! Pixelblaze LED controllers over their websocket API (port 81).
//!
//! **What is possible.** A Pixelblaze computes its pixels itself, from a pattern stored on the device, and its API has no way for a client
//! to push per-pixel colours (preview frames only flow *from* the device). What a client can do is set a pattern's exported variables
//! (`{"setVars": {...}}`, not saved to flash). So a Pixelblaze here is a set of colour **zones**: the strip is divided evenly into
//! `zones` runs, and each zone's colour is three exported variables the pattern reads.
//!
//! **What you install once.** [`pattern_source`] gives the pattern for a zone count: paste it into the Pixelblaze editor, save it as a
//! pattern, and make it the active one (or name its id in [`PixelblazeConfig::pattern_id`] and Spectrify activates it, without saving
//! that choice to flash).

use async_trait::async_trait;
use futures_util::SinkExt;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub const PORT: u16 = 81;
pub const MAX_ZONES: usize = 32;

#[derive(Clone, Debug)]
pub struct PixelblazeConfig {
    pub name: String,
    pub host: String,
    pub port: u16,
    /// How many colour zones the pattern has (1 is a single colour for the whole strip).
    pub zones: usize,
    /// The id of the zone pattern on the device, activated on connect when set.
    pub pattern_id: Option<String>,
}

impl PixelblazeConfig {
    pub fn new(name: impl Into<String>, host: impl Into<String>, zones: usize) -> Self {
        PixelblazeConfig { name: name.into(), host: host.into(), port: PORT, zones: zones.clamp(1, MAX_ZONES), pattern_id: None }
    }
}

/// The variable names zone `i` is set through.
pub fn zone_vars(i: usize) -> [String; 3] {
    [format!("z{i}r"), format!("z{i}g"), format!("z{i}b")]
}

/// The `setVars` message for the zones' colours (each channel 0-1, which is what `rgb()` takes in a pattern).
pub fn set_vars(colours: &[[u8; 3]]) -> Value {
    let mut vars = serde_json::Map::new();
    for (i, c) in colours.iter().enumerate() {
        for (name, v) in zone_vars(i).into_iter().zip(c) {
            vars.insert(name, json!((*v as f64 / 255.0 * 1000.0).round() / 1000.0));
        }
    }
    json!({ "setVars": vars })
}

/// The Pixelblaze pattern that shows `zones` colour zones: pixel `index` belongs to zone `floor(index * zones / pixelCount)`.
pub fn pattern_source(zones: usize) -> String {
    let zones = zones.clamp(1, MAX_ZONES);
    let mut s = String::from("// Spectrify zones: each zone's colour arrives through these variables (setVars).\n");
    for i in 0..zones {
        let [r, g, b] = zone_vars(i);
        s += &format!("export var {r} = 0\nexport var {g} = 0\nexport var {b} = 0\n");
    }
    s += &format!("\nexport function render(index) {{\n  zone = floor(index * {zones} / pixelCount)\n");
    for i in 0..zones {
        let [r, g, b] = zone_vars(i);
        let kw = if i == 0 { "if" } else { "else if" };
        s += &format!("  {kw} (zone == {i}) rgb({r}, {g}, {b})\n");
    }
    s += "}\n";
    s
}

/// The average colour of each of `zones` equal runs of `pixels`.
pub fn zone_colours(pixels: &[[u8; 3]], zones: usize) -> Vec<[u8; 3]> {
    (0..zones)
        .map(|z| {
            let (a, b) = (z * pixels.len() / zones, ((z + 1) * pixels.len() / zones).max(z * pixels.len() / zones + 1).min(pixels.len()));
            let run = &pixels[a.min(pixels.len())..b];
            if run.is_empty() {
                return [0; 3];
            }
            let sum = run.iter().fold([0u32; 3], |s, c| [s[0] + c[0] as u32, s[1] + c[1] as u32, s[2] + c[2] as u32]);
            sum.map(|v| (v / run.len() as u32) as u8)
        })
        .collect()
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct PixelblazeDevice {
    cfg: PixelblazeConfig,
    info: DeviceInfo,
    ws: Option<Socket>,
    shown: Option<Vec<[u8; 3]>>,
}

impl PixelblazeDevice {
    pub fn new(cfg: PixelblazeConfig) -> PixelblazeDevice {
        let caps = Capabilities { max_fps: 20.0, ..Default::default() };
        let shape = if cfg.zones == 1 { Shape::Single } else { Shape::strip(cfg.zones) };
        let mut info = DeviceInfo::new(format!("pixelblaze:{}", cfg.host), cfg.name.clone(), "pixelblaze", vec![ChannelDesc::new("zones", shape).caps(caps)]);
        info.address = Some(format!("{}:{}", cfg.host, cfg.port));
        PixelblazeDevice { cfg, info, ws: None, shown: None }
    }

    async fn send(&mut self, v: Value) -> Result<()> {
        let ws = self.ws.as_mut().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        ws.send(Message::text(v.to_string())).await.map_err(|e| Error::Disconnected(e.to_string()))
    }
}

#[async_trait]
impl Device for PixelblazeDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let url = format!("ws://{}:{}", self.cfg.host, self.cfg.port);
        let (ws, _) = tokio::time::timeout(Duration::from_secs(4), tokio_tungstenite::connect_async(&url))
            .await
            .map_err(|_| Error::Timeout(format!("connecting to {url}")))?
            .map_err(|e| Error::Disconnected(format!("{url}: {e}")))?;
        self.ws = Some(ws);
        self.shown = None;
        // the device streams preview frames and status unless asked not to; nothing here reads them
        self.send(json!({"sendUpdates": false})).await?;
        if let Some(id) = self.cfg.pattern_id.clone() {
            self.send(json!({"activeProgramId": id, "save": false})).await?;
        }
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("a Pixelblaze takes RGB pixels".into())) };
        let colours = if self.cfg.zones == 1 { vec![p.first().copied().unwrap_or([0; 3])] } else { p.iter().copied().take(self.cfg.zones).collect() };
        if self.shown.as_ref() == Some(&colours) {
            return Ok(());
        }
        self.send(set_vars(&colours)).await?;
        self.shown = Some(colours);
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(mut ws) = self.ws.take() {
            let _ = ws.close(None).await;
        }
    }
}

pub struct PixelblazeBackend {
    pub devices: Vec<PixelblazeConfig>,
}

#[async_trait]
impl Backend for PixelblazeBackend {
    fn name(&self) -> &'static str {
        "pixelblaze"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        Ok(self.devices.iter().cloned().map(|c| Box::new(PixelblazeDevice::new(c)) as Box<dyn Device>).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use tokio::net::TcpListener;

    #[test]
    fn zone_colours_average_equal_runs() {
        let px = [[0, 0, 0], [100, 0, 0], [200, 0, 0], [40, 0, 0]];
        assert_eq!(zone_colours(&px, 2), vec![[50, 0, 0], [120, 0, 0]]);
        assert_eq!(zone_colours(&px, 1), vec![[85, 0, 0]]);
        assert_eq!(zone_colours(&[[9, 9, 9]], 3).len(), 3, "more zones than pixels still gives every zone a colour");
    }

    #[test]
    fn set_vars_uses_zero_to_one_floats() {
        let v = set_vars(&[[255, 0, 51], [0, 255, 0]]);
        assert_eq!(v, json!({"setVars": {"z0r": 1.0, "z0g": 0.0, "z0b": 0.2, "z1r": 0.0, "z1g": 1.0, "z1b": 0.0}}));
    }

    #[test]
    fn the_pattern_declares_every_variable_the_messages_set() {
        let p = pattern_source(3);
        for i in 0..3 {
            for v in zone_vars(i) {
                assert!(p.contains(&format!("export var {v} = 0")), "{v}");
            }
        }
        assert!(p.contains("zone = floor(index * 3 / pixelCount)"));
        assert!(p.contains("else if (zone == 2) rgb(z2r, z2g, z2b)"));
        assert!(!p.contains("z3r"));
    }

    #[tokio::test]
    async fn a_pixelblaze_gets_only_changed_zone_variables_and_never_saves() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(sock).await.unwrap();
            while let Some(Ok(m)) = ws.next().await {
                if let Message::Text(t) = m {
                    tx.send(serde_json::from_str(&t).unwrap()).unwrap();
                }
            }
        });
        let mut dev = PixelblazeDevice::new(PixelblazeConfig { port, pattern_id: Some("abc123".into()), ..PixelblazeConfig::new("strip", "127.0.0.1", 2) });
        assert_eq!(dev.info().channels[0].shape, Shape::strip(2));
        dev.connect().await.unwrap();
        let sub = |p: Vec<[u8; 3]>| Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(p) }], at: None };
        dev.submit(&sub(vec![[255, 0, 0], [0, 0, 255]])).await.unwrap();
        dev.submit(&sub(vec![[255, 0, 0], [0, 0, 255]])).await.unwrap();
        dev.submit(&sub(vec![[255, 0, 0], [0, 255, 0]])).await.unwrap();
        dev.disconnect().await;
        let mut got = Vec::new();
        while let Ok(Some(v)) = tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
            got.push(v);
        }
        assert_eq!(got[0], json!({"sendUpdates": false}));
        assert_eq!(got[1], json!({"activeProgramId": "abc123", "save": false}), "activated without writing the choice to flash");
        assert_eq!(got[2]["setVars"]["z1b"], 1.0);
        assert_eq!(got.len(), 4, "the repeated frame is not resent");
        assert_eq!(got[3]["setVars"]["z1g"], 1.0);
    }
}
