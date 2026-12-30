//! The master side: a [`Backend`] whose devices are another Spectrify's. They look like any other device to the rest of the app (the canvas, the
//! effects, the fixture's conversion and pacing), and what they show is computed here.

use crate::proto::*;
use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ClockSync, Device, DeviceInfo, Error, Features, Result, Status, Submission};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::io::AsyncWriteExt;
use tokio::net::tcp::OwnedWriteHalf;
use tokio::net::TcpStream;
use tracing::{debug, warn};

/// One slave to connect to.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteConfig {
    pub host: String,
    pub port: u16,
    pub token: Option<String>,
    /// Only for the log and the device list; the slave's own name is used when empty.
    pub name: Option<String>,
}

impl RemoteConfig {
    pub fn new(host: impl Into<String>) -> Self {
        RemoteConfig { host: host.into(), port: DEFAULT_PORT, token: None, name: None }
    }
}

pub struct RemoteBackend {
    pub hosts: Vec<RemoteConfig>,
    /// Also look for slaves that announce themselves on the local network (those need no address; they use `token`).
    pub auto: bool,
    /// The token to try on a slave found by announcement.
    pub token: Option<String>,
}

/// The connection to one slave, shared by all of its devices.
struct Link {
    writer: tokio::sync::Mutex<OwnedWriteHalf>,
    alive: Arc<AtomicBool>,
    /// `(connected, error)` per device, as the slave last said.
    states: Arc<Mutex<HashMap<usize, (bool, Option<String>)>>>,
    /// The slave's clock against this one, from the pings.
    clock: Arc<Mutex<ClockSync>>,
    reader: tokio::task::JoinHandle<()>,
    pinger: tokio::task::JoinHandle<()>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.reader.abort();
        self.pinger.abort();
    }
}

impl Link {
    async fn send(&self, kind: u8, payload: &[u8]) -> Result<()> {
        if !self.alive.load(Ordering::Relaxed) {
            return Err(Error::Disconnected("the link to the slave is closed".into()));
        }
        let mut w = self.writer.lock().await;
        match tokio::time::timeout(Duration::from_secs(2), write_message(&mut *w, kind, payload)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => {
                self.alive.store(false, Ordering::Relaxed);
                Err(Error::Disconnected(e.to_string()))
            }
            Err(_) => {
                self.alive.store(false, Ordering::Relaxed);
                let _ = w.shutdown().await;
                Err(Error::Timeout("the slave did not take a frame in 2 s".into()))
            }
        }
    }
}

pub(crate) struct Welcome {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) devices: Vec<WireDevice>,
    pub(crate) audio: Vec<WireAudio>,
}

pub(crate) type Reader = tokio::net::tcp::OwnedReadHalf;

/// Connects, says hello and reads who answered.
pub(crate) async fn handshake(cfg: &RemoteConfig) -> Result<(Reader, OwnedWriteHalf, Welcome)> {
    let addr = format!("{}:{}", cfg.host, cfg.port);
    let socket = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&addr)).await.map_err(|_| Error::Timeout(format!("{addr} did not answer")))?.map_err(|e| Error::Disconnected(format!("{addr}: {e}")))?;
    let _ = socket.set_nodelay(true);
    let (mut rd, mut wr) = socket.into_split();
    write_message(&mut wr, KIND_CONTROL, &json(&Control::Hello { version: VERSION, token: cfg.token.clone() })).await?;
    let (kind, body) = tokio::time::timeout(Duration::from_secs(5), read_message(&mut rd)).await.map_err(|_| Error::Timeout(format!("{addr} did not answer the hello")))??;
    if kind != KIND_REPLY {
        return Err(Error::Protocol(format!("{addr} is not a Spectrify slave")));
    }
    let welcome = match parse::<Reply>(&body)? {
        Reply::Welcome { id, name, devices, audio } => Welcome { id, name, devices, audio },
        Reply::Denied { reason } => return Err(Error::Auth(format!("{addr}: {reason}"))),
        _ => return Err(Error::Protocol("something else before the welcome".into())),
    };
    Ok((rd, wr, welcome))
}

/// What a computer that allows Remote Control said about itself.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Probed {
    pub id: String,
    pub name: String,
    pub devices: Vec<WireDevice>,
}

/// Looks at a computer without controlling anything: connects, reads its device list and lets go.
pub async fn probe(cfg: &RemoteConfig) -> Result<Probed> {
    let (_, _, welcome) = handshake(cfg).await?;
    Ok(Probed { id: welcome.id, name: welcome.name, devices: welcome.devices })
}

/// Connects and asks for the device list.
async fn dial(cfg: &RemoteConfig) -> Result<(Arc<Link>, Welcome)> {
    let (mut rd, wr, welcome) = handshake(cfg).await?;
    let alive = Arc::new(AtomicBool::new(true));
    let states: Arc<Mutex<HashMap<usize, (bool, Option<String>)>>> = Arc::default();
    let clock: Arc<Mutex<ClockSync>> = Arc::default();
    let reader = {
        let (alive, states, clock, slave) = (alive.clone(), states.clone(), clock.clone(), welcome.name.clone());
        tokio::spawn(async move {
            while let Ok((kind, body)) = read_message(&mut rd).await {
                if kind != KIND_REPLY {
                    continue;
                }
                match parse::<Reply>(&body) {
                    Ok(Reply::State { device, connected, error }) => {
                        let mut states = states.lock().unwrap();
                        if let Some(e) = &error {
                            if states.get(&device).and_then(|s| s.1.as_ref()) != Some(e) {
                                warn!(%slave, device, "the slave reports: {e}");
                            }
                        }
                        states.insert(device, (connected, error));
                    }
                    Ok(Reply::Pong { id, clock_micros }) => clock.lock().unwrap().observe(from_micros(id), SystemTime::now(), clock_micros as f64 / 1e6),
                    _ => {}
                }
            }
            alive.store(false, Ordering::Relaxed);
        })
    };
    let link = Arc::new_cyclic(|weak: &std::sync::Weak<Link>| {
        let weak = weak.clone();
        // a few quick pings at the start to know the clock soon, then one a second to follow drift
        let pinger = tokio::spawn(async move {
            let mut n = 0u32;
            loop {
                let Some(link) = weak.upgrade() else { break };
                if link.send(KIND_CONTROL, &json(&Control::Ping { id: micros(SystemTime::now()) })).await.is_err() {
                    break;
                }
                drop(link);
                n += 1;
                tokio::time::sleep(if n < 8 { Duration::from_millis(60) } else { Duration::from_secs(1) }).await;
            }
        });
        Link { writer: tokio::sync::Mutex::new(wr), alive, states, clock, reader, pinger }
    });
    Ok((link, welcome))
}

fn what_crosses(caps: &Capabilities) -> Capabilities {
    let mut caps = caps.clone();
    // Frames are stamped for a moment: the slave holds them until then, on its own clock, so devices on several computers change together.
    // (A device that schedules by itself is handed the stamp and does it.) Audio bands and read-back would have to cross the other way.
    let mut keep = Features::SCHEDULING;
    if caps.features.contains(Features::POWER) {
        keep = keep.with(Features::POWER);
    }
    caps.features = keep;
    caps.max_lead = Some(Duration::from_secs(5));
    caps
}

struct RemoteDevice {
    cfg: RemoteConfig,
    slave_id: String,
    /// The id the slave knows it by, to find it again after a reconnect.
    remote_id: String,
    index: usize,
    link: Arc<Link>,
    info: DeviceInfo,
}

fn local_info(cfg: &RemoteConfig, slave_id: &str, slave_name: &str, d: &WireDevice) -> DeviceInfo {
    let channels: Vec<ChannelDesc> = d.channel_descs().into_iter().map(|mut c| {
        c.caps = what_crosses(&c.caps);
        c
    }).collect();
    let mut info = DeviceInfo::new(format!("remote:{slave_id}:{}", d.id), format!("{} ({})", d.name, cfg.name.as_deref().unwrap_or(slave_name)), "remote", channels);
    info.model = d.model.clone().or_else(|| Some(d.backend.clone()));
    info.address = Some(format!("{}:{}", cfg.host, cfg.port));
    // a layout that has the light under an id it had on its own computer finds it by that one
    info.aliases = d.aliases.iter().map(|a| format!("remote:{slave_id}:{a}")).collect();
    info
}

#[async_trait]
impl Device for RemoteDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        if !self.link.alive.load(Ordering::Relaxed) {
            let (link, welcome) = dial(&self.cfg).await?;
            let index = welcome.devices.iter().position(|d| d.id == self.remote_id).ok_or_else(|| Error::Disconnected(format!("{} no longer has {}", welcome.name, self.remote_id)))?;
            self.link = link;
            self.index = index;
            debug!(slave = %self.slave_id, "reconnected to the slave");
        }
        self.link.send(KIND_CONTROL, &json(&Control::Claim { device: self.index })).await
    }

    async fn submit(&mut self, submission: &Submission) -> Result<()> {
        // the stamp is on this computer's clock; the slave reads its own
        let at = {
            let clock = self.link.clock.lock().unwrap();
            submission.at.and_then(|t| clock.device_clock_set().then(|| clock.to_device(t)))
        };
        self.link.send(KIND_SUBMIT, &encode_submit(self.index, &Submission { frames: submission.frames.clone(), at })).await
    }

    async fn poll_status(&mut self) -> Result<Option<Status>> {
        Ok(None)
    }

    async fn resize(&mut self, channel: usize, leds: usize) -> Result<()> {
        if !self.link.alive.load(Ordering::Relaxed) {
            self.connect().await?;
        } else {
            self.link.send(KIND_CONTROL, &json(&Control::Claim { device: self.index })).await?;
        }
        self.link.send(KIND_CONTROL, &json(&Control::Resize { device: self.index, channel, leds })).await?;
        if let Some(c) = self.info.channels.get_mut(channel) {
            c.shape = rgb::Shape::strip(leds);
        }
        Ok(())
    }

    async fn set_power(&mut self, on: bool) -> Result<()> {
        self.link.send(KIND_CONTROL, &json(&Control::Power { device: self.index, on })).await
    }

    async fn disconnect(&mut self) {}
}

impl RemoteDevice {
    /// What the slave last said about this device (`connected`, and the last error).
    #[allow(dead_code)]
    fn slave_state(&self) -> Option<(bool, Option<String>)> {
        self.link.states.lock().unwrap().get(&self.index).cloned()
    }
}

/// The devices of one slave as local ones.
async fn devices_of(cfg: &RemoteConfig) -> Result<Vec<Box<dyn Device>>> {
    let (link, welcome) = dial(cfg).await?;
    Ok(welcome
        .devices
        .iter()
        .enumerate()
        // (the numbers are the slave's: skipped ones leave gaps). A computer that still lends a NightDriver strip is not believed: this one reaches it.
        .filter(|(_, d)| !crate::server::NOT_LENT.contains(&d.backend.as_str()))
        .map(|(index, d)| {
            Box::new(RemoteDevice { cfg: cfg.clone(), slave_id: welcome.id.clone(), remote_id: d.id.clone(), index, link: link.clone(), info: local_info(cfg, &welcome.id, &welcome.name, d) }) as Box<dyn Device>
        })
        .collect())
}

#[async_trait]
impl Backend for RemoteBackend {
    fn name(&self) -> &'static str {
        "remote"
    }

    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut hosts = self.hosts.clone();
        if self.auto {
            for s in discovery::mdns_browse(SERVICE, timeout.min(Duration::from_secs(3))).await {
                let Some(ip) = s.address() else { continue };
                let host = ip.to_string();
                if !hosts.iter().any(|h| h.host == host && h.port == s.port) {
                    hosts.push(RemoteConfig { host, port: s.port, token: self.token.clone(), name: Some(s.name.clone()) });
                }
            }
        }
        let tasks: Vec<_> = hosts.into_iter().map(|h| tokio::spawn(async move { (h.clone(), devices_of(&h).await) })).collect();
        let mut out = Vec::new();
        for t in tasks {
            match t.await {
                Ok((_, Ok(devices))) => out.extend(devices),
                Ok((h, Err(e))) => warn!(slave = %format!("{}:{}", h.host, h.port), "no slave devices: {e}"),
                Err(_) => {}
            }
        }
        Ok(out)
    }
}
