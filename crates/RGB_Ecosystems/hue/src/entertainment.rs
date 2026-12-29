//! The Hue **Entertainment API**: streaming colours to a bridge's entertainment *area* (a group of lights with known
//! positions) over DTLS at 25 to 60 frames a second, instead of one HTTP request per light. It is what makes fast
//! effects possible on Hue.
//!
//! How it works:
//!
//! 1. `GET /clip/v2/resource/entertainment_configuration` lists the areas set up in the Hue app, each with its
//!    channels and their positions (`x` left to right, `y` back to front, `z` bottom to top, each `-1..1`).
//! 2. `PUT .../entertainment_configuration/<id>` with `{"action":"start"}` makes the bridge listen for a stream.
//! 3. A **DTLS 1.2 pre-shared-key** connection to UDP port 2100 (`TLS_PSK_WITH_AES_128_GCM_SHA256`): the identity is
//!    the *application id* (from the `hue-application-id` header of `GET /auth/v1`), the key is the registration's
//!    `clientkey`.
//! 4. `HueStream` v2 packets: a header, the area's id, then 16-bit RGB per channel.
//!
//! Each area becomes one [`Shape::Points`] fixture with one point per channel, placed where the Hue app says the lamp
//! is, so an effect on the canvas lights each lamp with the colour at its position.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;
use webrtc_dtls::cipher_suite::CipherSuiteId;
use webrtc_dtls::config::Config as DtlsConfig;
use webrtc_dtls::conn::DTLSConn;
use webrtc_util::Conn;

pub const DTLS_PORT: u16 = 2100;
/// The bridge streams to at most this many channels per area.
pub const MAX_CHANNELS: usize = 20;

#[derive(Clone, Debug)]
pub struct HueEntertainmentConfig {
    pub host: String,
    /// The application key.
    pub key: String,
    /// The Entertainment client key from registration, as hex (32 characters).
    pub client_key: String,
    pub scheme: String,
    /// The bridge's REST port; the scheme's default (443 / 80) when `None`.
    pub rest_port: Option<u16>,
    pub dtls_port: u16,
    /// Frames a second; the bridge recommends 25 and accepts up to 60.
    pub fps: f32,
    /// Only these areas (by name or id); empty means every area.
    pub areas: Vec<String>,
}

impl HueEntertainmentConfig {
    pub fn new(host: impl Into<String>, key: impl Into<String>, client_key: impl Into<String>) -> Self {
        HueEntertainmentConfig { host: host.into(), key: key.into(), client_key: client_key.into(), scheme: "https".into(), rest_port: None, dtls_port: DTLS_PORT, fps: 25.0, areas: vec![] }
    }

    fn base(&self) -> String {
        match self.rest_port {
            Some(p) => format!("{}://{}:{p}", self.scheme, self.host),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }
}

/// Decodes the hex client key into the 16 pre-shared-key bytes.
pub fn parse_client_key(hex: &str) -> Result<Vec<u8>> {
    let hex = hex.trim();
    if hex.len() % 2 != 0 || hex.is_empty() {
        return Err(Error::Auth("the Hue client key must be hex digits (32 of them)".into()));
    }
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| Error::Auth("the Hue client key is not valid hex".into()))).collect()
}

/// One `HueStream` v2 packet: `channels` is `(channel id, rgb)`; colours are widened to 16 bits.
pub fn hue_stream_packet(config_id: &str, sequence: u8, channels: &[(u8, [u8; 3])]) -> Vec<u8> {
    let mut p = Vec::with_capacity(52 + channels.len() * 7);
    p.extend_from_slice(b"HueStream");
    p.extend_from_slice(&[0x02, 0x00]); // API version 2.0
    p.push(sequence);
    p.extend_from_slice(&[0x00, 0x00]); // reserved
    p.push(0x00); // colour space: RGB
    p.push(0x00); // reserved
    let mut id = [0u8; 36];
    let b = config_id.as_bytes();
    id[..b.len().min(36)].copy_from_slice(&b[..b.len().min(36)]);
    p.extend_from_slice(&id);
    for (ch, c) in channels.iter().take(MAX_CHANNELS) {
        p.push(*ch);
        for v in c {
            p.extend_from_slice(&(*v as u16 * 257).to_be_bytes()); // 0..=255 maps onto 0..=65535
        }
    }
    p
}

/// An entertainment area as the bridge describes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    pub id: String,
    pub name: String,
    /// `screen`, `monitor`, `music`, `3dspace` or `other`.
    pub kind: String,
    /// `(channel id, position in the unit cube: u = left to right, v = top to bottom, w = back to front)`.
    pub channels: Vec<(u8, [f32; 3])>,
}

pub fn parse_areas(v: &Value) -> Vec<Area> {
    v["data"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|c| {
                    let mut channels: Vec<(u8, [f32; 3])> = c["channels"]
                        .as_array()?
                        .iter()
                        .filter_map(|ch| {
                            let p = &ch["position"];
                            let n = |k: &str| p[k].as_f64().unwrap_or(0.0).clamp(-1.0, 1.0) as f32;
                            Some((ch["channel_id"].as_u64()? as u8, [(n("x") + 1.0) / 2.0, 1.0 - (n("z") + 1.0) / 2.0, (n("y") + 1.0) / 2.0]))
                        })
                        .collect();
                    channels.sort_by_key(|c| c.0);
                    Some(Area { id: c["id"].as_str()?.to_string(), name: c["metadata"]["name"].as_str().unwrap_or("Hue area").to_string(), kind: c["configuration_type"].as_str().unwrap_or("other").to_string(), channels })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub struct HueEntertainmentDevice {
    info: DeviceInfo,
    cfg: HueEntertainmentConfig,
    area: Area,
    http: reqwest::Client,
    dtls: Option<DTLSConn>,
    sequence: u8,
}

impl HueEntertainmentDevice {
    pub fn new(cfg: HueEntertainmentConfig, area: Area, http: reqwest::Client) -> Self {
        let caps = Capabilities { max_fps: cfg.fps, keepalive: Some(Duration::from_secs(1)), ..Default::default() };
        let points: Vec<[f32; 3]> = area.channels.iter().map(|c| c.1).collect();
        let mut info = DeviceInfo::new(format!("hue-entertainment:{}:{}", cfg.host, area.id), area.name.clone(), "hue", vec![ChannelDesc::new("lamps", Shape::Points(points)).caps(caps)]);
        info.model = Some(format!("Hue entertainment area ({})", area.kind));
        info.address = Some(cfg.host.clone());
        HueEntertainmentDevice { info, cfg, area, http, dtls: None, sequence: 0 }
    }

    async fn app_id(&self) -> Result<String> {
        let r = self.http.get(format!("{}/auth/v1", self.cfg.base())).header("hue-application-key", &self.cfg.key).send().await.map_err(|e| Error::Disconnected(e.to_string()))?;
        if r.status().as_u16() == 403 {
            return Err(Error::Auth("the Hue bridge rejected the application key".into()));
        }
        r.headers().get("hue-application-id").and_then(|v| v.to_str().ok()).map(str::to_string).ok_or_else(|| Error::Protocol("the bridge did not return a hue-application-id".into()))
    }

    async fn action(&self, action: &str) -> Result<()> {
        let url = format!("{}/clip/v2/resource/entertainment_configuration/{}", self.cfg.base(), self.area.id);
        let r = self.http.put(&url).header("hue-application-key", &self.cfg.key).json(&json!({"action": action})).send().await.map_err(|e| Error::Disconnected(e.to_string()))?;
        match r.status().as_u16() {
            200..=299 => Ok(()),
            409 => Err(Error::Protocol("another application is already streaming to this Hue area".into())),
            c => Err(Error::Protocol(format!("Hue entertainment '{action}': HTTP {c}"))),
        }
    }
}

#[async_trait]
impl Device for HueEntertainmentDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let psk = parse_client_key(&self.cfg.client_key)?;
        let identity = self.app_id().await?;
        self.action("start").await?;
        let socket = UdpSocket::bind("0.0.0.0:0").await?;
        socket.connect((self.cfg.host.as_str(), self.cfg.dtls_port)).await?;
        let config = DtlsConfig {
            psk: Some(Arc::new(move |_hint: &[u8]| Ok(psk.clone()))),
            psk_identity_hint: Some(identity.into_bytes()),
            cipher_suites: vec![CipherSuiteId::Tls_Psk_With_Aes_128_Gcm_Sha256],
            ..Default::default()
        };
        let conn: Arc<dyn Conn + Send + Sync> = Arc::new(socket);
        let dtls = tokio::time::timeout(Duration::from_secs(8), DTLSConn::new(conn, config, true, None))
            .await
            .map_err(|_| Error::Timeout("the DTLS handshake with the Hue bridge timed out (is the area still active? is the client key right?)".into()))?
            .map_err(|e| Error::Auth(format!("the DTLS handshake with the Hue bridge failed ({e}); check the client key")))?;
        self.dtls = Some(dtls);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let dtls = self.dtls.as_ref().ok_or_else(|| Error::Disconnected("not streaming".into()))?;
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("Hue entertainment takes RGB".into())) };
            self.sequence = self.sequence.wrapping_add(1);
            let channels: Vec<(u8, [u8; 3])> = self.area.channels.iter().map(|c| c.0).zip(px.iter().copied()).collect();
            dtls.send(&hue_stream_packet(&self.area.id, self.sequence, &channels)).await.map_err(|e| Error::Disconnected(e.to_string()))?;
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(d) = self.dtls.take() {
            let _ = d.close().await;
            let _ = self.action("stop").await;
        }
    }
}

/// Every entertainment area of the given bridges.
pub struct HueEntertainmentBackend {
    pub bridges: Vec<HueEntertainmentConfig>,
}

#[async_trait]
impl Backend for HueEntertainmentBackend {
    fn name(&self) -> &'static str {
        "hue-entertainment"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        for cfg in &self.bridges {
            let http = crate::client(&cfg.scheme)?;
            let url = format!("{}/clip/v2/resource/entertainment_configuration", cfg.base());
            let got = tokio::time::timeout(timeout, async { http.get(&url).header("hue-application-key", &cfg.key).send().await?.error_for_status()?.json::<Value>().await }).await;
            let list = match got {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => {
                    tracing::warn!(bridge = %cfg.host, error = %e, "Hue bridge not usable");
                    continue;
                }
                Err(_) => {
                    tracing::warn!(bridge = %cfg.host, "Hue bridge did not answer in time");
                    continue;
                }
            };
            for area in parse_areas(&list) {
                if area.channels.is_empty() || !(cfg.areas.is_empty() || cfg.areas.iter().any(|a| a == &area.id || a.eq_ignore_ascii_case(&area.name))) {
                    continue;
                }
                out.push(Box::new(HueEntertainmentDevice::new(cfg.clone(), area, http.clone())));
            }
        }
        Ok(out)
    }
}
