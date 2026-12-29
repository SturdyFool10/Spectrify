//! TP-Link **Kasa** smart bulbs and light strips (KL1xx, KL4xx, LB1xx) over their local protocol: JSON obfuscated with
//! a rolling XOR, on TCP port 9999 (length-prefixed) or UDP port 9999 for discovery. Colour bulbs take hue, saturation
//! and brightness; tunable-white and dimmable bulbs take what they support.
//!
//! **Tapo** devices use a different, encrypted protocol that needs the `tapo` crate; it is behind the opt-in `tapo`
//! feature (it pulls in a TLS stack that needs a C toolchain on Windows) and is not wired up yet.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, CctPixel, ChannelDesc, ChannelFrame, Color, ColorModel, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

pub const PORT: u16 = 9999;

/// Kasa's "autokey XOR": each byte is XORed with the previous *ciphertext* byte, starting from 171.
pub fn encrypt(plain: &[u8]) -> Vec<u8> {
    let mut key = 171u8;
    plain.iter().map(|b| { key ^= b; key }).collect()
}

pub fn decrypt(cipher: &[u8]) -> Vec<u8> {
    let mut key = 171u8;
    cipher.iter().map(|c| { let p = key ^ c; key = *c; p }).collect()
}

/// TCP framing: 4-byte big-endian length, then the encrypted JSON.
pub fn tcp_frame(json: &str) -> Vec<u8> {
    let mut f = (json.len() as u32).to_be_bytes().to_vec();
    f.extend(encrypt(json.as_bytes()));
    f
}

/// The `transition_light_state` request for one pixel.
pub fn light_state(px: &Pixels) -> Result<String> {
    let state = match px {
        Pixels::Rgb(p) => {
            let (h, s, v) = Color::from_u8(p[0][0], p[0][1], p[0][2]).to_hsv();
            if v <= 0.0 {
                json!({"on_off": 0})
            } else {
                json!({"on_off": 1, "mode": "normal", "hue": (h * 360.0).round() as u32 % 360, "saturation": (s * 100.0).round() as u32, "brightness": ((v * 100.0).round() as u32).clamp(1, 100), "color_temp": 0})
            }
        }
        Pixels::Cct(p) => {
            let CctPixel { kelvin, level } = p[0];
            if level == 0 { json!({"on_off": 0}) } else { json!({"on_off": 1, "mode": "normal", "color_temp": kelvin, "brightness": ((level as f32 / 255.0) * 100.0).round().clamp(1.0, 100.0) as u32}) }
        }
        Pixels::Mono(p) => {
            if p[0] == 0 { json!({"on_off": 0}) } else { json!({"on_off": 1, "mode": "normal", "brightness": ((p[0] as f32 / 255.0) * 100.0).round().clamp(1.0, 100.0) as u32}) }
        }
        _ => return Err(Error::Protocol("unexpected pixel format for a Kasa bulb".into())),
    };
    let mut state = state;
    state["transition_period"] = json!(0);
    state["ignore_default"] = json!(1);
    Ok(json!({"smartlife.iot.smartbulb.lightingservice": {"transition_light_state": state}}).to_string())
}

#[derive(Clone, Debug)]
pub struct KasaConfig {
    pub name: String,
    pub addr: SocketAddr,
    /// What the bulb can do; filled in from its system info during discovery, defaults to colour.
    pub model: ColorModel,
}

impl KasaConfig {
    pub fn new(name: impl Into<String>, addr: SocketAddr) -> Self {
        KasaConfig { name: name.into(), addr, model: ColorModel::Rgb }
    }
}

pub struct KasaBulb {
    info: DeviceInfo,
    addr: SocketAddr,
    stream: Option<TcpStream>,
}

impl KasaBulb {
    pub fn new(cfg: KasaConfig) -> Self {
        let caps = Capabilities { color: cfg.model, max_fps: 8.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("kasa:{}", cfg.addr.ip()), cfg.name, "tplink", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]);
        info.address = Some(cfg.addr.to_string());
        KasaBulb { info, addr: cfg.addr, stream: None }
    }
}

#[async_trait]
impl Device for KasaBulb {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let s = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(self.addr)).await.map_err(|_| Error::Timeout(format!("connecting to {}", self.addr)))?.map_err(|e| Error::Disconnected(e.to_string()))?;
        s.set_nodelay(true).ok();
        self.stream = Some(s);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let stream = self.stream.as_mut().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        for ChannelFrame { pixels, .. } in &s.frames {
            stream.write_all(&tcp_frame(&light_state(pixels)?)).await.map_err(|e| Error::Disconnected(e.to_string()))?;
            // the bulb answers every command; read it so the connection never backs up
            let mut len = [0u8; 4];
            tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut len)).await.map_err(|_| Error::Timeout("the bulb did not answer".into()))?.map_err(|e| Error::Disconnected(e.to_string()))?;
            let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
            stream.read_exact(&mut body).await.map_err(|e| Error::Disconnected(e.to_string()))?;
            let reply: Value = serde_json::from_slice(&decrypt(&body)).map_err(|e| Error::Protocol(e.to_string()))?;
            if let Some(code) = reply.pointer("/smartlife.iot.smartbulb.lightingservice/transition_light_state/err_code").and_then(Value::as_i64) {
                if code != 0 {
                    return Err(Error::Protocol(format!("the bulb refused the command (err_code {code})")));
                }
            }
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        self.stream = None;
    }
}

fn model_from_sysinfo(info: &Value) -> Option<ColorModel> {
    if info["mic_type"].as_str().is_some_and(|t| !t.to_uppercase().contains("BULB")) && info["mic_type"] != Value::Null {
        return None; // a plug or switch
    }
    Some(if info["is_color"].as_i64() == Some(1) {
        ColorModel::Rgb
    } else if info["is_variable_color_temp"].as_i64() == Some(1) {
        let r = &info["valid_temperature_range"];
        ColorModel::Cct { min_k: r[0].as_u64().unwrap_or(2500) as u16, max_k: r[1].as_u64().unwrap_or(6500) as u16 }
    } else {
        ColorModel::Mono
    })
}

/// Configured bulbs plus UDP broadcast discovery (`get_sysinfo`).
pub struct TpLinkBackend {
    pub devices: Vec<KasaConfig>,
    /// Where to send the discovery probe; `None` skips it.
    pub broadcast: Option<SocketAddr>,
}

impl Default for TpLinkBackend {
    fn default() -> Self {
        TpLinkBackend { devices: vec![], broadcast: Some(SocketAddr::from(([255, 255, 255, 255], PORT))) }
    }
}

#[async_trait]
impl Backend for TpLinkBackend {
    fn name(&self) -> &'static str {
        "tplink"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut found = self.devices.clone();
        if let Some(target) = self.broadcast {
            let socket = UdpSocket::bind("0.0.0.0:0").await?;
            socket.set_broadcast(true)?;
            socket.send_to(&encrypt(br#"{"system":{"get_sysinfo":{}}}"#), target).await?;
            let mut buf = [0u8; 4096];
            let deadline = tokio::time::Instant::now() + timeout;
            while let Ok(Ok((n, from))) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await {
                let Ok(v) = serde_json::from_slice::<Value>(&decrypt(&buf[..n])) else { continue };
                let info = &v["system"]["get_sysinfo"];
                let Some(model) = model_from_sysinfo(info) else { continue };
                if !found.iter().any(|c| c.addr.ip() == from.ip()) {
                    found.push(KasaConfig { name: info["alias"].as_str().unwrap_or("Kasa bulb").to_string(), addr: SocketAddr::new(from.ip(), PORT), model });
                }
            }
        }
        Ok(found.into_iter().map(|c| Box::new(KasaBulb::new(c)) as Box<dyn Device>).collect())
    }
}
