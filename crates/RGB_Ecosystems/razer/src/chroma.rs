//! Razer Chroma through Synapse's local REST SDK (Windows; Synapse must be running, with "Chroma Connect" apps
//! enabled). The app registers a session, keeps it alive with a heartbeat (it expires after 15 seconds of silence)
//! and sends each device a grid of colours:
//!
//! | device | grid (rows x columns) |
//! |---|---|
//! | keyboard | 6 x 22 |
//! | mouse | 9 x 7 |
//! | keypad | 4 x 5 |
//! | mousepad | 1 x 15 |
//! | headset | 1 x 5 |
//! | Chroma Link | 1 x 5 |
//!
//! so each is a [`Shape::Matrix`] fixture and an effect lays out over a keyboard exactly as it does over a panel.
//! The SDK cannot say which devices are plugged in; asking for one that is absent is harmless, so the configuration
//! lists the kinds to drive. (Linux's OpenRazer daemon is a different interface, implemented in `openrazer.rs`.)

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Platforms, Result, Shape, Submission};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

pub const DEFAULT_URL: &str = "http://localhost:54235";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Keyboard,
    Mouse,
    Keypad,
    Mousepad,
    Headset,
    ChromaLink,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Keyboard, Kind::Mouse, Kind::Keypad, Kind::Mousepad, Kind::Headset, Kind::ChromaLink];

    /// `(columns, rows)`
    pub fn grid(self) -> (usize, usize) {
        match self {
            Kind::Keyboard => (22, 6),
            Kind::Mouse => (7, 9),
            Kind::Keypad => (5, 4),
            Kind::Mousepad => (15, 1),
            Kind::Headset | Kind::ChromaLink => (5, 1),
        }
    }

    /// `"keyboard"`, `"mouse"`, `"keypad"`, `"mousepad"`, `"headset"`, `"chromalink"` (case-insensitive).
    pub fn parse(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.path().eq_ignore_ascii_case(name.trim()))
    }

    pub fn path(self) -> &'static str {
        match self {
            Kind::Keyboard => "keyboard",
            Kind::Mouse => "mouse",
            Kind::Keypad => "keypad",
            Kind::Mousepad => "mousepad",
            Kind::Headset => "headset",
            Kind::ChromaLink => "chromalink",
        }
    }

    fn effect(self) -> &'static str {
        if self == Kind::Mouse { "CHROMA_CUSTOM2" } else { "CHROMA_CUSTOM" }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Keyboard => "Razer keyboard",
            Kind::Mouse => "Razer mouse",
            Kind::Keypad => "Razer keypad",
            Kind::Mousepad => "Razer mousepad",
            Kind::Headset => "Razer headset",
            Kind::ChromaLink => "Razer Chroma Link",
        }
    }
}

/// Chroma colours are `0x00BBGGRR` integers.
pub fn bgr(c: [u8; 3]) -> u32 {
    (c[2] as u32) << 16 | (c[1] as u32) << 8 | c[0] as u32
}

/// The request body for a device: its grid as rows of colours (a 1-row device is a flat list).
pub fn effect_body(kind: Kind, rgb: &[[u8; 3]]) -> Value {
    let (cols, rows) = kind.grid();
    let grid: Vec<Vec<u32>> = (0..rows).map(|y| (0..cols).map(|x| rgb.get(y * cols + x).map_or(0, |c| bgr(*c))).collect()).collect();
    let param = if rows == 1 { json!(grid[0]) } else { json!(grid) };
    json!({"effect": kind.effect(), "param": param})
}

#[derive(Clone, Debug)]
pub struct RazerConfig {
    pub url: String,
    pub devices: Vec<Kind>,
}

impl Default for RazerConfig {
    fn default() -> Self {
        // no kinds named: find out what is plugged in
        RazerConfig { url: DEFAULT_URL.into(), devices: vec![] }
    }
}

struct Session {
    uri: String,
    heartbeat: tokio::task::JoinHandle<()>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.heartbeat.abort();
    }
}

type Shared = Arc<Mutex<Option<Session>>>;

async fn open_session(http: &reqwest::Client, url: &str) -> Result<Session> {
    let body = json!({
        "title": "Spectrify",
        "description": "Universal RGB lighting",
        "author": {"name": "Spectrify", "contact": "https://example.invalid"},
        "device_supported": ["keyboard", "mouse", "headset", "mousepad", "keypad", "chromalink"],
        "category": "application",
    });
    let v: Value = http
        .post(format!("{}/razer/chromasdk", url.trim_end_matches('/')))
        .json(&body)
        .send()
        .await
        .map_err(|e| Error::Disconnected(format!("Razer Synapse is not reachable at {url} (is it running?): {e}")))?
        .json()
        .await
        .map_err(|e| Error::Protocol(format!("unexpected Chroma reply: {e}")))?;
    let uri = v["uri"].as_str().ok_or_else(|| Error::Protocol("the Chroma SDK gave no session uri".into()))?.to_string();
    // the session dies after 15 s without a heartbeat
    let (h, u) = (http.clone(), uri.clone());
    let heartbeat = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if h.put(format!("{u}/heartbeat")).send().await.is_err() {
                tracing::debug!("Chroma heartbeat failed");
            }
        }
    });
    Ok(Session { uri, heartbeat })
}

pub struct ChromaDevice {
    info: DeviceInfo,
    kind: Kind,
    url: String,
    http: reqwest::Client,
    session: Shared,
}

#[async_trait]
impl Device for ChromaDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let mut s = self.session.lock().await;
        if s.is_none() {
            *s = Some(open_session(&self.http, &self.url).await?);
        }
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let uri = self.session.lock().await.as_ref().map(|s| s.uri.clone()).ok_or_else(|| Error::Disconnected("no Chroma session".into()))?;
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("Chroma takes RGB".into())) };
            let resp = self.http.put(format!("{uri}/{}", self.kind.path())).json(&effect_body(self.kind, px)).send().await.map_err(|e| Error::Disconnected(e.to_string()))?;
            if !resp.status().is_success() {
                // the session expired or Synapse restarted: start over
                *self.session.lock().await = None;
                return Err(Error::Disconnected(format!("Chroma answered HTTP {}", resp.status())));
            }
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(s) = self.session.lock().await.take() {
            let _ = self.http.delete(&s.uri).send().await;
        }
    }
}

/// The Chroma REST side of Razer support. With `config.devices` empty, the kinds to drive are the ones the USB scan finds
/// plugged in (the SDK itself cannot list devices); otherwise exactly the kinds named.
pub struct ChromaBackend {
    pub config: RazerConfig,
    /// What is plugged in; `None` scans USB.
    pub detected: Option<Vec<crate::RazerDevice>>,
}

impl ChromaBackend {
    pub fn new(config: RazerConfig) -> Self {
        ChromaBackend { config, detected: None }
    }

    /// `(kind, name)` of each device to create.
    fn plan(&self) -> Vec<(Kind, String)> {
        if !self.config.devices.is_empty() {
            return self.config.devices.iter().map(|k| (*k, k.label().to_string())).collect();
        }
        let found = self.detected.clone().unwrap_or_else(crate::usb::scan);
        let mut out: Vec<(Kind, String)> = Vec::new();
        for kind in Kind::ALL {
            let names: Vec<&str> = found.iter().filter(|d| d.class.chroma_kind() == Some(kind)).map(|d| d.name.as_str()).collect();
            if !names.is_empty() {
                // several devices of one kind share one REST endpoint (Chroma lights them all alike)
                out.push((kind, if names.len() == 1 { names[0].to_string() } else { format!("{} ({} devices)", kind.label(), names.len()) }));
            }
        }
        out
    }
}

#[async_trait]
impl Backend for ChromaBackend {
    fn name(&self) -> &'static str {
        "razer"
    }

    fn platforms(&self) -> Platforms {
        Platforms::WINDOWS
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(3)).build().map_err(|e| Error::Other(e.to_string()))?;
        let session: Shared = Arc::default();
        Ok(self
            .plan()
            .into_iter()
            .map(|(kind, name)| {
                let (w, h) = kind.grid();
                let shape = if h == 1 { Shape::strip(w) } else { Shape::matrix(w, h) };
                let caps = Capabilities { max_fps: 20.0, ..Default::default() };
                let mut info = DeviceInfo::new(format!("razer:{}", kind.path()), name, "razer", vec![ChannelDesc::new("lighting", shape).caps(caps)]);
                info.model = Some(format!("Chroma {} ({}x{} grid)", kind.path(), w, h));
                info.address = Some(self.config.url.clone());
                Box::new(ChromaDevice { info, kind, url: self.config.url.clone(), http: http.clone(), session: session.clone() }) as Box<dyn Device>
            })
            .collect())
    }
}
