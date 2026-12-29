//! Lights on an MQTT broker: **Zigbee2MQTT** (every Zigbee bulb it manages) and **Tasmota** (flashed smart bulbs and
//! controllers). A light is one colour; an update is a single QoS 0 publish, so it is as fast as the broker and the
//! light's radio allow. Zigbee bulbs in practice take a few updates a second.
//!
//! One connection per broker is shared by all its lights. While the broker is unreachable the lights report
//! themselves disconnected, and the fixtures reconnect with backoff.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// Publishes JSON to `<base>/<friendly name>/set`.
    Zigbee2Mqtt,
    /// Publishes `Color` / `Power` commands to `cmnd/<topic>/...`.
    Tasmota,
}

#[derive(Clone, Debug)]
pub struct MqttLight {
    pub name: String,
    /// The Zigbee2MQTT friendly name, or the Tasmota device topic.
    pub topic: String,
    pub dialect: Dialect,
}

#[derive(Clone, Debug)]
pub struct MqttConfig {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub client_id: String,
    /// Zigbee2MQTT's base topic.
    pub base_topic: String,
    pub lights: Vec<MqttLight>,
}

impl MqttConfig {
    pub fn new(host: impl Into<String>, lights: Vec<MqttLight>) -> Self {
        MqttConfig { host: host.into(), port: 1883, username: None, password: None, client_id: "spectrify".into(), base_topic: "zigbee2mqtt".into(), lights }
    }
}

/// Topic and payload that show colour `c` on a light.
pub fn message(base: &str, light: &MqttLight, c: [u8; 3]) -> (String, Vec<u8>) {
    let max = c.iter().copied().max().unwrap_or(0);
    match light.dialect {
        Dialect::Zigbee2Mqtt => {
            let topic = format!("{base}/{}/set", light.topic);
            if max == 0 {
                return (topic, json!({"state": "OFF", "transition": 0}).to_string().into_bytes());
            }
            let k = 255.0 / max as f32;
            let [r, g, b] = c.map(|v| (v as f32 * k).round().min(255.0) as u8);
            (topic, json!({"state": "ON", "brightness": max.clamp(1, 254), "color": {"r": r, "g": g, "b": b}, "transition": 0}).to_string().into_bytes())
        }
        Dialect::Tasmota => {
            if max == 0 {
                (format!("cmnd/{}/Power", light.topic), b"OFF".to_vec())
            } else {
                (format!("cmnd/{}/Color", light.topic), format!("{:02X}{:02X}{:02X}", c[0], c[1], c[2]).into_bytes())
            }
        }
    }
}

pub struct MqttLightDevice {
    info: DeviceInfo,
    client: AsyncClient,
    up: Arc<AtomicBool>,
    base: String,
    light: MqttLight,
}

#[async_trait]
impl Device for MqttLightDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        for _ in 0..30 {
            if self.up.load(Ordering::Relaxed) {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(Error::Disconnected("the MQTT broker is not reachable".into()))
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        if !self.up.load(Ordering::Relaxed) {
            return Err(Error::Disconnected("the MQTT broker is not reachable".into()));
        }
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("MQTT lights take RGB".into())) };
            let (topic, payload) = message(&self.base, &self.light, px[0]);
            // never block on a full queue: a stalled broker must show up as an error, not a frozen worker
            self.client.try_publish(topic, QoS::AtMostOnce, false, payload).map_err(|e| Error::Disconnected(e.to_string()))?;
        }
        Ok(())
    }
}

pub struct MqttBackend {
    pub brokers: Vec<MqttConfig>,
}

#[async_trait]
impl Backend for MqttBackend {
    fn name(&self) -> &'static str {
        "mqtt"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        for cfg in &self.brokers {
            let mut opts = MqttOptions::new(cfg.client_id.clone(), cfg.host.clone(), cfg.port);
            opts.set_keep_alive(Duration::from_secs(20));
            if let (Some(u), Some(p)) = (&cfg.username, &cfg.password) {
                opts.set_credentials(u.clone(), p.clone());
            }
            let (client, mut eventloop) = AsyncClient::new(opts, 64);
            let up = Arc::new(AtomicBool::new(false));
            let flag = up.clone();
            let host = cfg.host.clone();
            // The event loop must be polled for anything to be sent or received; it reconnects on its own.
            tokio::spawn(async move {
                loop {
                    match eventloop.poll().await {
                        Ok(Event::Incoming(Packet::ConnAck(_))) => {
                            tracing::info!(broker = %host, "MQTT connected");
                            flag.store(true, Ordering::Relaxed);
                        }
                        Ok(_) => {}
                        Err(e) => {
                            if flag.swap(false, Ordering::Relaxed) {
                                tracing::warn!(broker = %host, error = %e, "MQTT connection lost");
                            }
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    }
                }
            });
            for light in &cfg.lights {
                let caps = Capabilities { max_fps: 8.0, ..Default::default() };
                let mut info = DeviceInfo::new(format!("mqtt:{}:{}", cfg.host, light.topic), light.name.clone(), "mqtt", vec![ChannelDesc::new("light", Shape::Single).caps(caps)]);
                info.address = Some(format!("{}:{}", cfg.host, cfg.port));
                out.push(Box::new(MqttLightDevice { info, client: client.clone(), up: up.clone(), base: cfg.base_topic.clone(), light: light.clone() }));
            }
        }
        Ok(out)
    }
}
