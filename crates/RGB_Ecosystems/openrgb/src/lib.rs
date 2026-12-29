//! OpenRGB SDK client: the broadest device catalogue there is (motherboards, RAM, GPUs, coolers, keyboards, mice,
//! LED strips ...) on Windows, macOS and Linux, through the OpenRGB application's network server (default port 6742).
//!
//! The binary protocol is implemented here directly: protocol version 3, which every OpenRGB release since 0.7
//! speaks. Each *zone* of each controller becomes a channel (linear zones are strips, matrix zones are grids, single
//! zones are one light), so a keyboard, its logo and its underglow are separate channels of one fixture.

mod protocol;

use async_trait::async_trait;
use protocol::{Controller, ZoneKind};
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;

pub use protocol::{Controller as ControllerInfo, Zone, DEFAULT_PORT};

#[derive(Clone, Debug)]
pub struct OpenRgbConfig {
    pub host: String,
    pub port: u16,
    pub client_name: String,
}

impl Default for OpenRgbConfig {
    fn default() -> Self {
        OpenRgbConfig { host: "127.0.0.1".into(), port: DEFAULT_PORT, client_name: "Spectrify".into() }
    }
}

struct Connection {
    stream: TcpStream,
}

impl Connection {
    async fn open(cfg: &OpenRgbConfig) -> Result<Connection> {
        let stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect((cfg.host.as_str(), cfg.port)))
            .await
            .map_err(|_| Error::Timeout(format!("connecting to OpenRGB at {}:{}", cfg.host, cfg.port)))?
            .map_err(|e| Error::Disconnected(format!("OpenRGB at {}:{}: {e}", cfg.host, cfg.port)))?;
        stream.set_nodelay(true).ok();
        let mut c = Connection { stream };
        c.send(0, protocol::SET_CLIENT_NAME, &protocol::cstring(&cfg.client_name)).await?;
        // negotiate: we speak up to protocol 3; the server answers with the highest it supports
        let reply = c.request(0, protocol::REQUEST_PROTOCOL_VERSION, &protocol::VERSION.to_le_bytes()).await?;
        let server = u32::from_le_bytes(reply.get(..4).and_then(|b| b.try_into().ok()).ok_or_else(|| Error::Protocol("short protocol version reply".into()))?);
        if server < protocol::VERSION {
            return Err(Error::Protocol(format!("OpenRGB server speaks protocol {server}; protocol {} is needed (update OpenRGB)", protocol::VERSION)));
        }
        Ok(c)
    }

    async fn send(&mut self, device: u32, id: u32, payload: &[u8]) -> Result<()> {
        let mut packet = protocol::header(device, id, payload.len() as u32);
        packet.extend_from_slice(payload);
        self.stream.write_all(&packet).await.map_err(|e| Error::Disconnected(e.to_string()))
    }

    /// Reads packets until the reply to `id` arrives; the server may interleave notifications (device list updated).
    async fn request(&mut self, device: u32, id: u32, payload: &[u8]) -> Result<Vec<u8>> {
        self.send(device, id, payload).await?;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let mut h = [0u8; 16];
                self.stream.read_exact(&mut h).await.map_err(|e| Error::Disconnected(e.to_string()))?;
                let (reply_id, size) = protocol::parse_header(&h)?;
                let mut body = vec![0u8; size as usize];
                self.stream.read_exact(&mut body).await.map_err(|e| Error::Disconnected(e.to_string()))?;
                if reply_id == id {
                    return Ok(body);
                }
            }
        })
        .await
        .map_err(|_| Error::Timeout(format!("OpenRGB did not answer request {id}")))?
    }

    async fn controllers(&mut self) -> Result<Vec<Controller>> {
        let count = self.request(0, protocol::REQUEST_CONTROLLER_COUNT, &[]).await?;
        let count = u32::from_le_bytes(count.get(..4).and_then(|b| b.try_into().ok()).ok_or_else(|| Error::Protocol("short controller count".into()))?);
        let mut out = Vec::new();
        for i in 0..count {
            let data = self.request(i, protocol::REQUEST_CONTROLLER_DATA, &protocol::VERSION.to_le_bytes()).await?;
            out.push(Controller::parse(&data, protocol::VERSION).map_err(|e| Error::Protocol(format!("controller {i}: {e}")))?);
        }
        Ok(out)
    }
}

/// One OpenRGB controller (a device) over the shared connection.
pub struct OpenRgbDevice {
    cfg: OpenRgbConfig,
    conn: Arc<Mutex<Option<Connection>>>,
    index: u32,
    controller: Controller,
    info: DeviceInfo,
}

impl OpenRgbDevice {
    fn new(cfg: OpenRgbConfig, conn: Arc<Mutex<Option<Connection>>>, index: u32, controller: Controller) -> Self {
        let channels = controller
            .zones
            .iter()
            .map(|z| {
                let shape = match (z.kind, z.matrix.as_ref()) {
                    (ZoneKind::Matrix, Some(m)) => Shape::matrix(m.width, m.height),
                    (_, _) if z.leds == 1 => Shape::Single,
                    _ => Shape::strip(z.leds),
                };
                ChannelDesc::new(z.name.clone(), shape).caps(Capabilities { max_fps: 60.0, ..Default::default() })
            })
            .collect();
        let mut info = DeviceInfo::new(format!("openrgb:{}:{}:{}:{}", cfg.host, cfg.port, controller.serial_or_location(), index), controller.name.clone(), "openrgb", channels);
        info.model = Some(controller.description.clone()).filter(|d| !d.is_empty());
        info.address = Some(format!("{}:{}", cfg.host, cfg.port));
        OpenRgbDevice { cfg, conn, index, controller, info }
    }
}

#[async_trait]
impl Device for OpenRgbDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let mut guard = self.conn.lock().await;
        if guard.is_none() {
            *guard = Some(Connection::open(&self.cfg).await?);
        }
        // zone colours only show in the "direct"/custom mode
        guard.as_mut().unwrap().send(self.index, protocol::SET_CUSTOM_MODE, &[]).await
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let mut guard = self.conn.lock().await;
        let Some(conn) = guard.as_mut() else { return Err(Error::Disconnected("not connected".into())) };
        for ChannelFrame { channel, pixels } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("OpenRGB takes RGB pixels".into())) };
            let zone = &self.controller.zones[*channel];
            let ordered = match &zone.matrix {
                // our matrix frames are logical row-major; the device wants LED order, which the zone's map gives
                Some(m) if zone.kind == ZoneKind::Matrix => m.to_led_order(px, zone.leds),
                _ => px.clone(),
            };
            let payload = protocol::update_zone_leds(*channel as u32, &ordered);
            if let Err(e) = conn.send(self.index, protocol::UPDATE_ZONE_LEDS, &payload).await {
                *guard = None; // the shared link is dead: every device reconnects
                return Err(e);
            }
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        *self.conn.lock().await = None;
    }
}

/// Finds every controller the OpenRGB server at `config` knows.
pub struct OpenRgbBackend {
    pub servers: Vec<OpenRgbConfig>,
}

impl Default for OpenRgbBackend {
    fn default() -> Self {
        OpenRgbBackend { servers: vec![OpenRgbConfig::default()] }
    }
}

#[async_trait]
impl Backend for OpenRgbBackend {
    fn name(&self) -> &'static str {
        "openrgb"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        for cfg in &self.servers {
            let found = tokio::time::timeout(timeout, async {
                let mut c = Connection::open(cfg).await?;
                let controllers = c.controllers().await?;
                Ok::<_, Error>((c, controllers))
            })
            .await;
            match found {
                Ok(Ok((conn, controllers))) => {
                    let shared = Arc::new(Mutex::new(Some(conn)));
                    for (i, c) in controllers.into_iter().enumerate().filter(|(_, c)| !c.zones.is_empty()) {
                        out.push(Box::new(OpenRgbDevice::new(cfg.clone(), shared.clone(), i as u32, c)));
                    }
                }
                Ok(Err(e)) => tracing::warn!(host = %cfg.host, error = %e, "OpenRGB server not usable"),
                Err(_) => tracing::warn!(host = %cfg.host, "OpenRGB server did not answer in time"),
            }
        }
        Ok(out)
    }
}
