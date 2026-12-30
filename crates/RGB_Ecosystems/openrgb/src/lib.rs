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
    /// How often (seconds) a device looks up where it is in OpenRGB's list again.
    pub relocate_secs: f32,
}

impl Default for OpenRgbConfig {
    fn default() -> Self {
        OpenRgbConfig { host: "127.0.0.1".into(), port: DEFAULT_PORT, client_name: "Spectrify".into(), relocate_secs: 10.0 }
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
    /// Where the controller is in OpenRGB's list now. The list is in the order OpenRGB found things, which changes (a wireless mouse that went to
    /// sleep and woke, a device plugged in): it is looked up again by what the controller is, never trusted for long.
    index: u32,
    controller: Controller,
    info: DeviceInfo,
    /// The last colours of each zone, so one update can carry every zone: a frame only has the zones that changed.
    zones: Vec<Vec<[u8; 3]>>,
    located: std::time::Instant,
}

impl OpenRgbDevice {
    fn new(cfg: OpenRgbConfig, conn: Arc<Mutex<Option<Connection>>>, index: u32, id: String, controller: Controller) -> Self {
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
        // what this was called while its place in the list was part of its id: layouts saved then find it by this and move to the new one
        let old = format!("openrgb:{}:{}:{}:{}", cfg.host, cfg.port, controller.serial_or_location(), index);
        let mut info = DeviceInfo::new(id, controller.name.clone(), "openrgb", channels).with_aliases([old]);
        info.model = Some(controller.description.clone()).filter(|d| !d.is_empty());
        info.address = Some(format!("{}:{}", cfg.host, cfg.port));
        let zones = controller.zones.iter().map(|z| vec![[0u8; 3]; z.leds]).collect();
        OpenRgbDevice { cfg, conn, index, controller, info, zones, located: std::time::Instant::now() }
    }
}

/// Finds the controller with id `id` in OpenRGB's list as it is now.
async fn locate(conn: &mut Connection, cfg: &OpenRgbConfig, id: &str) -> Result<(u32, Controller)> {
    let controllers = conn.controllers().await?;
    let ids = protocol::stable_ids(&cfg.host, cfg.port, &controllers);
    let at = ids.iter().position(|i| i == id).ok_or_else(|| Error::Disconnected(format!("{id} is not in OpenRGB's list (is it plugged in and awake?)")))?;
    Ok((at as u32, controllers.into_iter().nth(at).expect("found by position")))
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
        // the list may be other than it was when this was found: find this again, then put it in the mode where colours show at once
        let conn = guard.as_mut().unwrap();
        let (index, controller) = locate(conn, &self.cfg, &self.info.id).await?;
        self.index = index;
        if controller.zones.iter().map(|z| z.leds).ne(self.controller.zones.iter().map(|z| z.leds)) {
            return Err(Error::Protocol(format!("{} has other zones than it had: look for it again", self.info.name)));
        }
        self.located = std::time::Instant::now();
        conn.send(self.index, protocol::SET_CUSTOM_MODE, &[]).await
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let mut guard = self.conn.lock().await;
        let Some(conn) = guard.as_mut() else { return Err(Error::Disconnected("not connected".into())) };
        // every few seconds: is it still where it was in the list? (it is the controller's number that colours are sent by)
        if self.located.elapsed() >= Duration::from_secs_f32(self.cfg.relocate_secs.max(0.05)) {
            match locate(conn, &self.cfg, &self.info.id).await {
                Ok((index, _)) => {
                    if index != self.index {
                        tracing::info!(device = %self.info.name, from = self.index, to = index, "OpenRGB's list changed: this controller moved in it");
                        self.index = index;
                    }
                    self.located = std::time::Instant::now();
                }
                Err(e @ Error::Disconnected(_)) | Err(e @ Error::Timeout(_)) => {
                    // gone from the list, or the link is: colours would go to whatever is at that number now
                    *guard = None;
                    return Err(e);
                }
                Err(e) => return Err(e),
            }
        }
        for ChannelFrame { channel, pixels } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("OpenRGB takes RGB pixels".into())) };
            let Some(zone) = self.controller.zones.get(*channel) else { continue };
            let ordered = match &zone.matrix {
                // our matrix frames are logical row-major; the device wants LED order, which the zone's map gives
                Some(m) if zone.kind == ZoneKind::Matrix => m.to_led_order(px, zone.leds),
                _ => px.clone(),
            };
            let mut ordered = ordered;
            ordered.resize(zone.leds, [0, 0, 0]);
            self.zones[*channel] = ordered;
        }
        // one packet with every LED of the controller: one write to the device however many zones it has, and the zones that did not change
        // keep what they had (a controller that is only given one zone's colours may not look at the rest)
        let mut all: Vec<[u8; 3]> = self.zones.iter().flatten().copied().collect();
        // LEDs that belong to no zone are sent dark: the controller takes the whole list
        if self.controller.led_count > all.len() {
            all.resize(self.controller.led_count, [0, 0, 0]);
        }
        if let Err(e) = conn.send(self.index, protocol::UPDATE_LEDS, &protocol::update_leds(&all)).await {
            *guard = None; // the shared link is dead: every device reconnects
            return Err(e);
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
                    let ids = protocol::stable_ids(&cfg.host, cfg.port, &controllers);
                    for ((i, c), id) in controllers.into_iter().enumerate().zip(ids).filter(|((_, c), _)| !c.zones.is_empty()) {
                        out.push(Box::new(OpenRgbDevice::new(cfg.clone(), shared.clone(), i as u32, id, c)));
                    }
                }
                Ok(Err(e)) => tracing::warn!(host = %cfg.host, error = %e, "OpenRGB server not usable"),
                Err(_) => tracing::warn!(host = %cfg.host, "OpenRGB server did not answer in time"),
            }
        }
        Ok(out)
    }
}
