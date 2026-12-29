//! The slave side: owns the local devices and lets another Spectrify drive them over TCP.
//!
//! The slave computes nothing. A master connects, is told what devices there are (with their real channels and capabilities), claims the ones
//! it wants and sends them finished pixels. Several masters may look at the list at once; a device is driven by whichever one claimed it last.

use crate::proto::*;
use rgb::{Device, Error, Features, Submission};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

#[derive(Clone, Debug)]
pub struct SlaveConfig {
    /// Shown to masters (`Desktop PC`).
    pub name: String,
    /// Stable across runs, so a master can tell it is the same slave after the address changed.
    pub id: String,
    /// A master must send this to connect. `None` lets anything on the network drive the lights.
    pub token: Option<String>,
    pub bind: SocketAddr,
    /// Announce on the local network so masters find this one without an address.
    pub advertise: bool,
    /// Let a master record this computer's sound devices (its microphone, what it is playing) and receive them.
    pub allow_audio: bool,
    /// Pretend this computer's clock is this far off (microseconds, either way). For tests and for trying the clock sync; leave it at zero.
    pub clock_skew_micros: i64,
}

impl SlaveConfig {
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();
        SlaveConfig { id: name.to_lowercase().replace(' ', "-"), name, token: None, bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)), advertise: true, allow_audio: true, clock_skew_micros: 0 }
    }
}

/// What the slave is doing, for a status line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlaveState {
    pub listening: Option<SocketAddr>,
    /// Devices that have been claimed by a master, and where from.
    pub driven: Vec<(String, SocketAddr)>,
    pub masters: usize,
}

enum Job {
    Show(Submission),
    Power(bool),
    Resize(usize, usize),
}

struct Worker {
    info: WireDevice,
    jobs: mpsc::UnboundedSender<Job>,
    /// Which connection drives it: `(connection id, its address)`.
    owner: Mutex<Option<(u64, SocketAddr)>>,
    state: Arc<Mutex<(bool, Option<String>)>>,
}

struct Shared {
    config: SlaveConfig,
    workers: Vec<Worker>,
    next_conn: AtomicU64,
    masters: Mutex<Vec<u64>>,
}

/// A running slave. Dropping it (or calling [`stop`](Self::stop)) closes the port and stops advertising.
pub struct Slave {
    shared: Arc<Shared>,
    local: SocketAddr,
    stop: watch::Sender<bool>,
    _mdns: Option<mdns_sd::ServiceDaemon>,
}

impl Slave {
    /// Takes the devices (not yet connected: that happens when a master first shows something), starts listening and, if asked, advertising.
    pub async fn start(devices: Vec<Box<dyn Device>>, config: SlaveConfig) -> std::io::Result<Slave> {
        let listener = TcpListener::bind(config.bind).await?;
        let local = listener.local_addr()?;
        let workers: Vec<Worker> = devices
            .into_iter()
            .map(|d| {
                let info = WireDevice::from(d.info());
                let (tx, rx) = mpsc::unbounded_channel();
                let state = Arc::new(Mutex::new((false, None)));
                tokio::spawn(run_device(d, rx, state.clone(), config.clock_skew_micros));
                Worker { info, jobs: tx, owner: Mutex::new(None), state }
            })
            .collect();
        info!(name = %config.name, %local, devices = workers.len(), auth = config.token.is_some(), "remote control: listening");
        if config.token.is_none() {
            warn!("remote control has no token: anything that can reach {local} can drive these lights");
        }
        let mdns = config.advertise.then(|| advertise(&config, local.port())).flatten();
        let shared = Arc::new(Shared { config, workers, next_conn: AtomicU64::new(1), masters: Mutex::new(Vec::new()) });
        let (stop, stopped) = watch::channel(false);
        tokio::spawn(accept(listener, shared.clone(), stopped));
        Ok(Slave { shared, local, stop, _mdns: mdns })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    pub fn state(&self) -> SlaveState {
        let driven = self.shared.workers.iter().filter_map(|w| w.owner.lock().unwrap().map(|(_, a)| (w.info.name.clone(), a))).collect();
        SlaveState { listening: Some(self.local), driven, masters: self.shared.masters.lock().unwrap().len() }
    }

    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Slave {
    fn drop(&mut self) {
        self.stop();
    }
}

fn advertise(config: &SlaveConfig, port: u16) -> Option<mdns_sd::ServiceDaemon> {
    let daemon = mdns_sd::ServiceDaemon::new().map_err(|e| warn!("could not announce this slave: {e}")).ok()?;
    let host: String = config.id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let mut txt = std::collections::HashMap::new();
    txt.insert("id".to_string(), config.id.clone());
    txt.insert("auth".to_string(), config.token.is_some().to_string());
    txt.insert("v".to_string(), VERSION.to_string());
    let info = mdns_sd::ServiceInfo::new(SERVICE, &config.name, &format!("{host}.local."), "", port, txt).map_err(|e| warn!("could not announce this slave: {e}")).ok()?.enable_addr_auto();
    daemon.register(info).map_err(|e| warn!("could not announce this slave: {e}")).ok()?;
    Some(daemon)
}

async fn accept(listener: TcpListener, shared: Arc<Shared>, mut stopped: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _ = stopped.changed() => break,
            accepted = listener.accept() => match accepted {
                Ok((socket, peer)) => {
                    tokio::spawn(connection(socket, peer, shared.clone(), stopped.clone()));
                }
                Err(e) => {
                    warn!("remote control: accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            }
        }
    }
    debug!("remote control: stopped listening");
}

/// Newer frames of a channel replace older ones.
fn merge_into(into: &mut Submission, frames: Vec<rgb::ChannelFrame>) {
    for f in frames {
        into.frames.retain(|x| x.channel != f.channel);
        into.frames.push(f);
    }
}

/// How many frames waiting for their moment one device keeps: more than a master is ever ahead by, so a flood cannot grow without bound.
const MAX_WAITING: usize = 256;

/// One device's own task: connects it when something is first to be shown, shows frames at the moment they are stamped for (so devices on
/// several computers change together), shows only the newest of whatever is due at once, and reconnects after a failure. Devices that hold
/// frames until a stamp themselves (NightDriver) are given the stamp and left to it.
async fn run_device(mut device: Box<dyn Device>, mut jobs: mpsc::UnboundedReceiver<Job>, state: Arc<Mutex<(bool, Option<String>)>>, skew: i64) {
    let clock = move || from_micros(micros(SystemTime::now()) + skew);
    let native = {
        let info = device.info();
        !info.channels.is_empty() && info.channels.iter().all(|c| c.caps.features.contains(Features::SCHEDULING))
    };
    let mut connected = false;
    let mut retry_after = tokio::time::Instant::now();
    // frames waiting for their moment, oldest first
    let mut waiting: Vec<(SystemTime, Submission)> = Vec::new();
    let mut open = true;
    while open || !waiting.is_empty() {
        let now = clock();
        let wait = waiting.first().map(|(t, _)| t.duration_since(now).unwrap_or(Duration::ZERO));
        let mut todo: Vec<Job> = Vec::new();
        tokio::select! {
            job = jobs.recv(), if open => match job {
                Some(j) => todo.push(j),
                None => open = false,
            },
            _ = tokio::time::sleep(wait.unwrap_or(Duration::from_secs(3600))), if wait.is_some() => {}
        }
        // frames that pile up while a device is slow: only the newest of each channel matters
        while let Ok(next) = jobs.try_recv() {
            todo.push(next);
        }
        let now = clock();
        let mut show: Vec<Job> = Vec::new();
        for job in todo {
            match job {
                Job::Show(s) => match s.at {
                    Some(at) if !native && at > now + Duration::from_millis(1) && at < now + Duration::from_secs(10) => {
                        let i = waiting.partition_point(|(t, _)| *t <= at);
                        waiting.insert(i, (at, s));
                        if waiting.len() > MAX_WAITING {
                            waiting.remove(0);
                        }
                    }
                    _ => match show.last_mut() {
                        // two frames for now in a row: the newer wins
                        Some(Job::Show(prev)) if prev.at.is_none() && s.at.is_none() => merge_into(prev, s.frames),
                        _ => show.push(Job::Show(s)),
                    },
                },
                other => show.push(other),
            }
        }
        // what has come due, in order, as one update: the newest of each channel
        let due = waiting.partition_point(|(t, _)| *t <= now + Duration::from_micros(500));
        if due > 0 {
            let mut merged = Submission { frames: Vec::new(), at: None };
            for (_, s) in waiting.drain(..due) {
                merge_into(&mut merged, s.frames);
            }
            show.insert(0, Job::Show(merged));
        }
        for j in show {
            // the length of a strip is set before the device is used, connected or not
            if let Job::Resize(channel, leds) = j {
                if let Err(e) = device.resize(channel, leds).await {
                    warn!(device = %device.info().name, "remote control: could not resize: {e}");
                }
                continue;
            }
            if !connected {
                if tokio::time::Instant::now() < retry_after {
                    continue;
                }
                match device.connect().await {
                    Ok(()) => {
                        connected = true;
                        *state.lock().unwrap() = (true, None);
                    }
                    Err(e) => {
                        warn!(device = %device.info().name, "remote control: could not connect: {e}");
                        *state.lock().unwrap() = (false, Some(e.to_string()));
                        retry_after = tokio::time::Instant::now() + Duration::from_secs(1);
                        continue;
                    }
                }
            }
            let result = match j {
                Job::Show(s) => device.submit(&s).await,
                Job::Power(on) => device.set_power(on).await,
                Job::Resize(..) => Ok(()),
            };
            match result {
                Ok(()) => {}
                Err(Error::Unsupported(_)) => {}
                Err(e) => {
                    warn!(device = %device.info().name, "remote control: {e}");
                    *state.lock().unwrap() = (!e.is_transient(), Some(e.to_string()));
                    if e.is_transient() {
                        device.disconnect().await;
                        connected = false;
                        retry_after = tokio::time::Instant::now() + Duration::from_secs(1);
                    }
                }
            }
        }
    }
    device.disconnect().await;
}

/// Anything the writer task sends to a master.
enum Outgoing {
    Reply(Reply),
    Audio(Vec<u8>),
}

/// A source that is no device: a steady 440 Hz tone, to try the whole path (a master's sound effects, the codec, the network) on a machine with
/// no sound hardware, or to tell a network problem from a sound-device one.
pub const TEST_TONE: &str = "test-tone";

async fn test_tone(stream: u16, rate: u32, wanted: audio::Codec, out: mpsc::UnboundedSender<Outgoing>) {
    let rate = rate.clamp(4_000, 48_000);
    let _ = out.send(Outgoing::Reply(Reply::AudioStarted { stream, rate, codec: wanted as u8 }));
    let per_packet = (rate as usize * AUDIO_PACKET_MS / 1000).max(1);
    let mut tick = tokio::time::interval(Duration::from_millis(AUDIO_PACKET_MS as u64));
    let (mut sequence, mut n) = (0u32, 0usize);
    loop {
        tick.tick().await;
        let samples: Vec<f32> = (0..per_packet).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * (n + i) as f32 / rate as f32).sin()).collect();
        n += per_packet;
        let packet = AudioPacket { stream, sequence, captured_micros: micros(SystemTime::now()), samples: per_packet as u32, codec: wanted as u8, data: audio::codec::encode(wanted, &samples) };
        sequence = sequence.wrapping_add(1);
        if out.send(Outgoing::Audio(packet.encode())).is_err() {
            return;
        }
    }
}

/// How much sound goes in a packet.
const AUDIO_PACKET_MS: usize = 20;

/// One recording: from the device to packets. Ends when its task is aborted (the master stopped it or left), which drops the recorder.
async fn record(stream: u16, source: String, rate: u32, wanted: audio::Codec, out: mpsc::UnboundedSender<Outgoing>) {
    if source == TEST_TONE {
        return test_tone(stream, rate, wanted, out).await;
    }
    let parsed = audio::Source::parse(&source);
    let recorder = tokio::task::spawn_blocking(move || audio::Recorder::start(parsed)).await;
    let mut recorder = match recorder {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            let _ = out.send(Outgoing::Reply(Reply::AudioFailed { stream, reason: e.to_string() }));
            return;
        }
        Err(_) => return,
    };
    let target = rate.clamp(4_000, recorder.sample_rate);
    let mut resampler = audio::Resampler::new(recorder.sample_rate, target);
    let _ = out.send(Outgoing::Reply(Reply::AudioStarted { stream, rate: target, codec: wanted as u8 }));
    let per_packet = (target as usize * AUDIO_PACKET_MS / 1000).max(1);
    let mut pending: Vec<f32> = Vec::new();
    let mut sequence = 0u32;
    let mut started = SystemTime::now();
    while let Some(chunk) = recorder.chunks.recv().await {
        if pending.is_empty() {
            started = SystemTime::now();
        }
        pending.extend(resampler.push(&chunk));
        while pending.len() >= per_packet {
            let samples: Vec<f32> = pending.drain(..per_packet).collect();
            let packet = AudioPacket { stream, sequence, captured_micros: micros(started), samples: samples.len() as u32, codec: wanted as u8, data: audio::codec::encode(wanted, &samples) };
            sequence = sequence.wrapping_add(1);
            started += Duration::from_micros(samples.len() as u64 * 1_000_000 / target as u64);
            if out.send(Outgoing::Audio(packet.encode())).is_err() {
                return;
            }
        }
    }
}

async fn connection(socket: TcpStream, peer: SocketAddr, shared: Arc<Shared>, mut stopped: watch::Receiver<bool>) {
    let _ = socket.set_nodelay(true);
    let id = shared.next_conn.fetch_add(1, Ordering::Relaxed);
    let (mut rd, mut wr) = socket.into_split();
    // the first message must be a good Hello, soon
    let hello = tokio::time::timeout(Duration::from_secs(5), read_message(&mut rd)).await;
    let denied = |reason: &str| json(&Reply::Denied { reason: reason.into() });
    match hello {
        Ok(Ok((KIND_CONTROL, body))) => match parse::<Control>(&body) {
            Ok(Control::Hello { version, token }) => {
                let reason = if version != VERSION {
                    Some(format!("this slave speaks version {VERSION}, not {version}"))
                } else if shared.config.token.as_ref().is_some_and(|want| token.as_ref() != Some(want)) {
                    Some("the token is wrong or missing".to_string())
                } else {
                    None
                };
                if let Some(reason) = reason {
                    info!(%peer, "remote control: refused: {reason}");
                    let _ = write_message(&mut wr, KIND_REPLY, &denied(&reason)).await;
                    return;
                }
            }
            _ => return,
        },
        _ => return,
    }
    let sounds = if shared.config.allow_audio {
        tokio::task::spawn_blocking(|| audio::list_sources().into_iter().map(|s| WireAudio { name: s.name, input: s.input, output: s.output }).collect()).await.unwrap_or_default()
    } else {
        Vec::new()
    };
    let welcome = Reply::Welcome { id: shared.config.id.clone(), name: shared.config.name.clone(), devices: shared.workers.iter().map(|w| w.info.clone()).collect(), audio: sounds };
    if write_message(&mut wr, KIND_REPLY, &json(&welcome)).await.is_err() {
        return;
    }
    shared.masters.lock().unwrap().push(id);
    debug!(%peer, "remote control: a master connected");

    let (out, mut out_rx) = mpsc::unbounded_channel::<Outgoing>();
    let writer = tokio::spawn(async move {
        while let Some(r) = out_rx.recv().await {
            let sent = match r {
                Outgoing::Reply(r) => write_message(&mut wr, KIND_REPLY, &json(&r)).await,
                Outgoing::Audio(bytes) => write_message(&mut wr, KIND_AUDIO, &bytes).await,
            };
            if sent.is_err() {
                break;
            }
        }
        let _ = wr.shutdown().await;
    });
    // what this master was last told about each device
    let mut told: Vec<Option<(bool, Option<String>)>> = vec![None; shared.workers.len()];
    let mut recordings: std::collections::HashMap<u16, tokio::task::JoinHandle<()>> = std::collections::HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            _ = stopped.changed() => break,
            _ = tick.tick() => {
                for (i, w) in shared.workers.iter().enumerate() {
                    let mine = w.owner.lock().unwrap().is_some_and(|(o, _)| o == id);
                    let now = if mine { w.state.lock().unwrap().clone() } else if told[i].is_some() { (false, Some("another master took this device".to_string())) } else { continue };
                    if told[i].as_ref() != Some(&now) {
                        told[i] = Some(now.clone());
                        let _ = out.send(Outgoing::Reply(Reply::State { device: i, connected: now.0, error: now.1 }));
                    }
                }
            }
            msg = read_message(&mut rd) => {
                let Ok((kind, body)) = msg else { break };
                match kind {
                    KIND_SUBMIT => {
                        let Ok((device, submission)) = decode_submit(&body) else { break };
                        let Some(w) = shared.workers.get(device) else { continue };
                        if w.owner.lock().unwrap().is_some_and(|(o, _)| o == id) {
                            let _ = w.jobs.send(Job::Show(submission));
                        }
                    }
                    KIND_CONTROL => match parse::<Control>(&body) {
                        Ok(Control::Claim { device }) => {
                            if let Some(w) = shared.workers.get(device) {
                                let previous = w.owner.lock().unwrap().replace((id, peer));
                                if previous.is_some_and(|(o, _)| o != id) {
                                    info!(%peer, device = %w.info.name, "remote control: a master took over");
                                }
                                told[device] = None;
                            }
                        }
                        Ok(Control::Power { device, on }) => {
                            if let Some(w) = shared.workers.get(device) {
                                if w.owner.lock().unwrap().is_some_and(|(o, _)| o == id) {
                                    let _ = w.jobs.send(Job::Power(on));
                                }
                            }
                        }
                        Ok(Control::Resize { device, channel, leds }) => {
                            if let Some(w) = shared.workers.get(device) {
                                if w.owner.lock().unwrap().is_some_and(|(o, _)| o == id) {
                                    let _ = w.jobs.send(Job::Resize(channel, leds));
                                }
                            }
                        }
                        Ok(Control::Ping { id }) => {
                            let _ = out.send(Outgoing::Reply(Reply::Pong { id, clock_micros: micros(SystemTime::now()) + shared.config.clock_skew_micros }));
                        }
                        Ok(Control::AudioStart { stream, source, rate, codec }) => {
                            if let Some(old) = recordings.remove(&stream) {
                                old.abort();
                            }
                            if !shared.config.allow_audio {
                                let _ = out.send(Outgoing::Reply(Reply::AudioFailed { stream, reason: "this slave does not share its sound".into() }));
                            } else {
                                // the master's choice if this slave knows it, else the smallest one it does
                                let codec = audio::Codec::from_byte(codec).unwrap_or(audio::Codec::Adpcm);
                                info!(%peer, source = %source, rate, "remote control: recording for a master");
                                recordings.insert(stream, tokio::spawn(record(stream, source, rate, codec, out.clone())));
                            }
                        }
                        Ok(Control::AudioStop { stream }) => {
                            if let Some(old) = recordings.remove(&stream) {
                                old.abort();
                            }
                        }
                        Ok(Control::Hello { .. }) => {}
                        Err(_) => break,
                    },
                    _ => break,
                }
            }
        }
    }
    for (_, r) in recordings.drain() {
        r.abort();
    }
    for w in &shared.workers {
        let mut owner = w.owner.lock().unwrap();
        if owner.is_some_and(|(o, _)| o == id) {
            *owner = None;
        }
    }
    shared.masters.lock().unwrap().retain(|m| *m != id);
    drop(out);
    let _ = writer.await;
    debug!(%peer, "remote control: a master left");
}
