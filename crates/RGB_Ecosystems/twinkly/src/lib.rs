//! Twinkly string lights (xled): the local REST API for setup and the real-time UDP stream for frames.
//!
//! Connecting logs in (`POST /xled/v1/login`, then `/verify` with the token), reads the string's size, colour type and layout, and
//! switches it to *real-time* mode, restoring whatever mode it was in on disconnect. Frames go to UDP port 7777 in the packet
//! version the firmware needs (1 for gen I, 2 up to 2.4.6, 3 from 2.4.14 with 900-byte fragments); the device falls back to its own
//! effect if the stream stops, so frames are repeated as a keepalive.
//!
//! The layout the app stored on the lights (`/xled/v1/led/layout/full`) places each LED, so a string is a point cloud on the canvas
//! when it has one.

use async_trait::async_trait;
use base64::Engine;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, ColorModel, Device, DeviceInfo, Error, Features, Pixels, Result, Shape, Submission};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::net::UdpSocket;

pub const RT_PORT: u16 = 7777;
/// LED data bytes per version-3 fragment.
pub const FRAGMENT: usize = 900;
const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

#[derive(Clone, Debug)]
pub struct TwinklyConfig {
    pub host: String,
    pub name: Option<String>,
    /// HTTP port (80) and the real-time UDP port (7777); only tests change them.
    pub http_port: u16,
    pub rt_port: u16,
}

impl TwinklyConfig {
    pub fn new(host: impl Into<String>) -> Self {
        TwinklyConfig { host: host.into(), name: None, http_port: 80, rt_port: RT_PORT }
    }
}

/// The real-time packet version for a firmware version string.
pub fn packet_version(firmware: &str) -> u8 {
    let n: Vec<u32> = firmware.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect();
    let v = |i| n.get(i).copied().unwrap_or(0);
    match (v(0), v(1), v(2)) {
        (0 | 1, ..) => 1,
        (2, minor, patch) if (minor, patch) < (4, 7) => 2,
        _ => 3,
    }
}

/// The datagrams that show one frame (`rgb` or `rgbw` bytes already in the string's order).
pub fn rt_packets(version: u8, token: &[u8; 8], leds: usize, frame: &[u8]) -> Vec<Vec<u8>> {
    let head = |v: u8| {
        let mut p = vec![v];
        p.extend_from_slice(token);
        p
    };
    match version {
        1 => {
            let mut p = head(1);
            p.push(leds.min(255) as u8);
            p.extend_from_slice(frame);
            vec![p]
        }
        2 => {
            let mut p = head(2);
            p.push(0);
            p.extend_from_slice(frame);
            vec![p]
        }
        _ => frame
            .chunks(FRAGMENT)
            .enumerate()
            .map(|(i, chunk)| {
                let mut p = head(3);
                p.extend_from_slice(&[0, 0, i as u8]);
                p.extend_from_slice(chunk);
                p
            })
            .collect(),
    }
}

/// The layout coordinates scaled into the unit cube, in LED order. `None` when there are none or they do not cover every LED.
pub fn layout_points(layout: &Value, leds: usize) -> Option<Vec<[f32; 3]>> {
    let c = layout["coordinates"].as_array()?;
    if c.len() != leds || leds == 0 {
        return None;
    }
    let p: Vec<[f32; 3]> = c.iter().map(|o| [o["x"].as_f64().unwrap_or(0.0) as f32, o["y"].as_f64().unwrap_or(0.0) as f32, o["z"].as_f64().unwrap_or(0.0) as f32]).collect();
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for q in &p {
        for a in 0..3 {
            lo[a] = lo[a].min(q[a]);
            hi[a] = hi[a].max(q[a]);
        }
    }
    let unit = |v: f32, a: usize| if hi[a] > lo[a] { (v - lo[a]) / (hi[a] - lo[a]) } else { 0.5 };
    // the app's y grows upward; the canvas's grows downward
    Some(p.iter().map(|q| [unit(q[0], 0), 1.0 - unit(q[1], 1), unit(q[2], 2)]).collect())
}

fn challenge() -> String {
    // the challenge only has to be unpredictable enough not to repeat; the device does not rely on it for security
    let mut x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
    let bytes: Vec<u8> = (0..32)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect();
    B64.encode(bytes)
}

pub struct TwinklyDevice {
    cfg: TwinklyConfig,
    info: DeviceInfo,
    http: reqwest::Client,
    base: String,
    leds: usize,
    rgbw: bool,
    version: u8,
    token: [u8; 8],
    token_text: String,
    previous_mode: String,
    socket: Option<UdpSocket>,
}

impl TwinklyDevice {
    /// Reads what the string is (no login needed for its size and type; the layout needs one).
    pub async fn from_config(cfg: TwinklyConfig) -> Result<TwinklyDevice> {
        let http = reqwest::Client::builder().timeout(Duration::from_secs(4)).build().map_err(|e| Error::Other(e.to_string()))?;
        let base = format!("http://{}:{}/xled/v1", cfg.host, cfg.http_port);
        let get = |path: &str| {
            let (http, url) = (http.clone(), format!("{base}{path}"));
            async move { http.get(&url).send().await.map_err(|e| Error::Disconnected(format!("{url}: {e}")))?.json::<Value>().await.map_err(|e| Error::Protocol(format!("{url}: {e}"))) }
        };
        let gestalt = get("/gestalt").await?;
        let leds = gestalt["number_of_led"].as_u64().ok_or_else(|| Error::Protocol("not a Twinkly: no number_of_led".into()))? as usize;
        let rgbw = gestalt["led_profile"].as_str() == Some("RGBW") || gestalt["bytes_per_led"].as_u64() == Some(4);
        let firmware = get("/fw/version").await.ok().and_then(|v| v["version"].as_str().map(str::to_string)).unwrap_or_default();
        let mac = gestalt["mac"].as_str().unwrap_or(&cfg.host).to_string();
        let name = cfg.name.clone().or_else(|| gestalt["device_name"].as_str().map(str::to_string)).unwrap_or_else(|| "Twinkly".into());
        let caps = Capabilities { color: if rgbw { ColorModel::Rgbw } else { ColorModel::Rgb }, max_fps: 30.0, keepalive: Some(Duration::from_secs(1)), features: Features::NONE, ..Default::default() };
        let mut dev = TwinklyDevice {
            info: DeviceInfo::new(format!("twinkly:{mac}"), name, "twinkly", vec![ChannelDesc::new("lights", Shape::strip(leds)).caps(caps)]),
            cfg,
            http,
            base,
            leds,
            rgbw,
            version: packet_version(&firmware),
            token: [0; 8],
            token_text: String::new(),
            previous_mode: "movie".into(),
            socket: None,
        };
        dev.info.model = Some(format!("{} firmware {firmware}", gestalt["product_code"].as_str().or(gestalt["product_name"].as_str()).unwrap_or("Twinkly")));
        dev.info.address = Some(dev.cfg.host.clone());
        // the layout needs a token; without one (or without a stored layout) the string is just a strip
        if dev.login().await.is_ok() {
            if let Ok(layout) = dev.authed(reqwest::Method::GET, "/led/layout/full", None).await {
                if let Some(points) = layout_points(&layout, leds) {
                    dev.info.channels[0].shape = Shape::Points(points);
                }
            }
        }
        Ok(dev)
    }

    async fn login(&mut self) -> Result<()> {
        let challenge = challenge();
        let r: Value = self.http.post(format!("{}/login", self.base)).json(&json!({ "challenge": challenge })).send().await.map_err(|e| Error::Disconnected(e.to_string()))?.json().await.map_err(|e| Error::Protocol(e.to_string()))?;
        let token = r["authentication_token"].as_str().ok_or_else(|| Error::Auth("the lights did not give a token".into()))?.to_string();
        let bytes = B64.decode(&token).map_err(|e| Error::Protocol(format!("token: {e}")))?;
        self.token = bytes.try_into().map_err(|_| Error::Protocol("the token is not 8 bytes".into()))?;
        self.token_text = token;
        // the first call with a token must be verify; the challenge-response is echoed back (the device only uses it to prove itself to us)
        let v = self.authed(reqwest::Method::POST, "/verify", Some(json!({ "challenge-response": r["challenge-response"] }))).await?;
        if v["code"].as_i64().is_some_and(|c| c != 1000) {
            return Err(Error::Auth("the lights refused the login".into()));
        }
        Ok(())
    }

    async fn authed(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value> {
        let mut req = self.http.request(method, format!("{}{path}", self.base)).header("X-Auth-Token", &self.token_text);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.map_err(|e| Error::Disconnected(e.to_string()))?;
        if resp.status().as_u16() == 401 {
            return Err(Error::Auth("the token was refused (it expires after a few hours)".into()));
        }
        resp.json().await.map_err(|e| Error::Protocol(format!("{path}: {e}")))
    }

    pub fn packet_version(&self) -> u8 {
        self.version
    }
}

#[async_trait]
impl Device for TwinklyDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        self.login().await?;
        if let Some(m) = self.authed(reqwest::Method::GET, "/led/mode", None).await?["mode"].as_str() {
            if m != "rt" {
                self.previous_mode = m.to_string();
            }
        }
        self.authed(reqwest::Method::POST, "/led/mode", Some(json!({ "mode": "rt" }))).await?;
        let s = UdpSocket::bind("0.0.0.0:0").await?;
        s.connect((self.cfg.host.as_str(), self.cfg.rt_port)).await?;
        self.socket = Some(s);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(socket) = &self.socket else { return Err(Error::Disconnected("not connected".into())) };
        let Some(ChannelFrame { pixels, .. }) = s.frames.first() else { return Ok(()) };
        let mut frame = Vec::with_capacity(self.leds * 4);
        match pixels {
            Pixels::Rgb(p) if !self.rgbw => p.iter().for_each(|c| frame.extend_from_slice(c)),
            Pixels::Rgbw(p) if self.rgbw => p.iter().for_each(|c| frame.extend_from_slice(&[c[3], c[0], c[1], c[2]])), // the string wants white first
            _ => return Err(Error::Protocol("the string was sent the wrong pixel format".into())),
        }
        frame.resize(self.leds * if self.rgbw { 4 } else { 3 }, 0);
        for packet in rt_packets(self.version, &self.token, self.leds, &frame) {
            socket.send(&packet).await?;
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.socket = None;
        let mode = self.previous_mode.clone();
        let _ = self.authed(reqwest::Method::POST, "/led/mode", Some(json!({ "mode": mode }))).await;
    }
}

/// Twinkly strings answer a UDP broadcast to port 5555.
pub const DISCOVERY_PORT: u16 = 5555;

/// The discovery request: `0x01` and `discover`.
pub const DISCOVERY_REQUEST: &[u8] = b"\x01discover";

/// A discovery reply: the address with its octets reversed, a two-byte marker (the docs print it two different ways, so it is not
/// checked), then the device id (`Twinkly_AABBCC`) and a zero.
pub fn parse_discovery_reply(reply: &[u8]) -> Option<(std::net::Ipv4Addr, String)> {
    if reply.len() < 7 {
        return None;
    }
    let ip = std::net::Ipv4Addr::new(reply[3], reply[2], reply[1], reply[0]);
    let id = String::from_utf8_lossy(&reply[6..]).split('\0').next().unwrap_or("").to_string();
    Some((ip, id))
}

/// The strings that answer a discovery request sent to `dests`.
pub async fn find_at(dests: &[std::net::SocketAddr], timeout: Duration) -> Vec<TwinklyConfig> {
    discovery::udp_discover(dests, DISCOVERY_REQUEST, timeout)
        .await
        .into_iter()
        .filter_map(|(from, bytes)| {
            let (ip, id) = parse_discovery_reply(&bytes)?;
            // the address in the reply is the device's own; fall back to where it came from
            let host = if ip.is_unspecified() { from.ip().to_string() } else { ip.to_string() };
            Some(TwinklyConfig { name: (!id.is_empty()).then_some(id), ..TwinklyConfig::new(host) })
        })
        .collect()
}

/// The strings on the network.
pub async fn find(timeout: Duration) -> Vec<TwinklyConfig> {
    let dests: Vec<_> = discovery::broadcast_addrs().into_iter().map(|b| std::net::SocketAddr::new(b.into(), DISCOVERY_PORT)).collect();
    find_at(&dests, timeout).await
}

/// Configured strings, and (with `auto`) every one that answers the broadcast.
#[derive(Default)]
pub struct TwinklyBackend {
    pub devices: Vec<TwinklyConfig>,
    pub auto: bool,
}

#[async_trait]
impl Backend for TwinklyBackend {
    fn name(&self) -> &'static str {
        "twinkly"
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
            match tokio::time::timeout(timeout, TwinklyDevice::from_config(cfg.clone())).await {
                Ok(Ok(d)) => out.push(Box::new(d)),
                Ok(Err(e)) => tracing::warn!(host = %cfg.host, error = %e, "Twinkly lights not usable"),
                Err(_) => tracing::warn!(host = %cfg.host, "Twinkly lights did not answer in time"),
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_replies_carry_a_reversed_address_and_the_device_id() {
        let mut reply = vec![3, 2, 168, 192, b'O', b'K'];
        reply.extend_from_slice(b"Twinkly_AABBCC\0");
        assert_eq!(parse_discovery_reply(&reply), Some(("192.168.2.3".parse().unwrap(), "Twinkly_AABBCC".to_string())));
        assert!(parse_discovery_reply(&[1, 2, 3]).is_none());
    }

    #[tokio::test]
    async fn strings_that_answer_the_broadcast_are_found() {
        let dev = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dest = dev.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0u8; 32];
            let (n, from) = dev.recv_from(&mut buf).await.unwrap();
            assert_eq!(&buf[..n], DISCOVERY_REQUEST);
            let mut reply = vec![5, 0, 0, 10, 0x79, 0x75];
            reply.extend_from_slice(b"Twinkly_112233\0");
            dev.send_to(&reply, from).await.unwrap();
        });
        let found = find_at(&[dest], Duration::from_millis(400)).await;
        assert_eq!((found[0].host.as_str(), found[0].name.as_deref()), ("10.0.0.5", Some("Twinkly_112233")));
    }

    #[test]
    fn firmware_picks_the_packet_version() {
        let v = packet_version;
        assert_eq!((v("1.99.24"), v("2.4.6"), v("2.4.7"), v("2.4.14"), v("2.8.0"), v("3.0.1"), v(""), v("2.3.5")), (1, 2, 3, 3, 3, 3, 1, 2));
    }

    #[test]
    fn packets_follow_the_documented_layouts() {
        let token = [1, 2, 3, 4, 5, 6, 7, 8];
        let frame: Vec<u8> = (0..30).collect();
        let v1 = &rt_packets(1, &token, 10, &frame)[0];
        assert_eq!((v1[..10].to_vec(), v1.len()), (vec![1, 1, 2, 3, 4, 5, 6, 7, 8, 10], 40), "version, token, LED count");
        let v2 = &rt_packets(2, &token, 10, &frame)[0];
        assert_eq!(v2[..10], [2, 1, 2, 3, 4, 5, 6, 7, 8, 0]);
        let big: Vec<u8> = vec![7; 2250]; // 750 RGB LEDs, the documented example
        let v3 = rt_packets(3, &token, 750, &big);
        assert_eq!(v3.iter().map(|p| p.len() - 12).collect::<Vec<_>>(), vec![900, 900, 450]);
        assert_eq!(v3.iter().map(|p| p[11]).collect::<Vec<_>>(), vec![0, 1, 2], "fragment numbers");
        assert_eq!(v3[1][..12], [3, 1, 2, 3, 4, 5, 6, 7, 8, 0, 0, 1]);
    }

    #[test]
    fn layout_becomes_unit_coordinates_with_y_flipped() {
        let layout = json!({"coordinates": [{"x": -1.0, "y": 0.0, "z": 0.0}, {"x": 1.0, "y": 2.0, "z": 0.0}]});
        assert_eq!(layout_points(&layout, 2).unwrap(), vec![[0.0, 1.0, 0.5], [1.0, 0.0, 0.5]]);
        assert!(layout_points(&layout, 3).is_none(), "a layout that misses LEDs is ignored");
        assert!(layout_points(&json!({}), 2).is_none());
    }
}
