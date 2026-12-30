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
    /// A master that has said nothing for this long is dropped (every master says something at least every few seconds).
    pub master_idle: Duration,
}

impl SlaveConfig {
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();
        SlaveConfig { id: name.to_lowercase().replace(' ', "-"), name, token: None, bind: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PORT)), advertise: true, allow_audio: true, clock_skew_micros: 0, master_idle: MASTER_IDLE }
    }
}

/// What the slave is doing, for a status line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlaveState {
    pub listening: Option<SocketAddr>,
    /// Devices that have been claimed by a master, and where from.
    pub driven: Vec<(String, SocketAddr)>,
    pub masters: usize,
    /// How long since a master last told it to do anything with a light (claim one, show something, switch it): since it started if none has.
    /// A master that is only looking at the list, or recording sound, is not a command.
    pub idle: Duration,
    /// How many such commands there have been.
    pub commands: u64,
}

enum Job {
    Show(Submission),
    Power(bool),
    Resize(usize, usize),
}

struct Worker {
    info: WireDevice,
    jobs: mpsc::Sender<Job>,
    /// Which connection drives it: `(connection id, its address)`.
    owner: Mutex<Option<(u64, SocketAddr)>>,
    state: Arc<Mutex<(bool, Option<String>)>>,
    shown: Arc<Mutex<Shown>>,
}

/// What a light was last told to show: kept so the machine it is plugged into can draw it.
#[derive(Default)]
struct Shown {
    /// Switched off by a master: it shows nothing whatever it was last given.
    off: bool,
    channels: std::collections::HashMap<usize, Vec<rgb::Color>>,
}

/// What one of the slave's devices is showing now, as colours in the order of each channel's LEDs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceLook {
    pub device: String,
    /// Channels that have been shown something since the slave started; the others are absent.
    pub channels: std::collections::HashMap<usize, Vec<rgb::Color>>,
}

/// The colours that `pixels` stand for: byte order and the chain order of a matrix undone.
fn colours_of(pixels: &rgb::Pixels, desc: Option<&rgb::ChannelDesc>) -> Vec<rgb::Color> {
    use rgb::{Color, ColorOrder, Pixels};
    let order = desc.map_or(ColorOrder::Rgb, |d| d.caps.order);
    // where each of r, g, b went when the bytes were put in the device's order
    let slot = order.apply([0usize, 1, 2]);
    let at = |v: [u8; 3], c: usize| v[slot.iter().position(|s| *s == c).unwrap_or(c)] as f32 / 255.0;
    let mut out: Vec<Color> = match pixels {
        Pixels::Rgb(v) => v.iter().map(|p| Color::new(at(*p, 0), at(*p, 1), at(*p, 2))).collect(),
        Pixels::Rgbw(v) => v.iter().map(|p| { let w = p[3] as f32 / 255.0; Color::new(at([p[0], p[1], p[2]], 0) + w, at([p[0], p[1], p[2]], 1) + w, at([p[0], p[1], p[2]], 2) + w) }).collect(),
        Pixels::Rgbww(v) => v.iter().map(|p| { let w = (p[3] as f32 + p[4] as f32) / 255.0; Color::new(at([p[0], p[1], p[2]], 0) + w, at([p[0], p[1], p[2]], 1) + w, at([p[0], p[1], p[2]], 2) + w) }).collect(),
        Pixels::Cct(v) => v.iter().map(|p| { let l = p.level as f32 / 255.0; Color::new(l, l, l) }).collect(),
        Pixels::Mono(v) => v.iter().map(|p| { let l = *p as f32 / 255.0; Color::new(l, l, l) }).collect(),
    };
    if let Some(d) = desc {
        if let rgb::Shape::Matrix { width, height } = d.shape {
            if d.wiring != rgb::Layout::RowMajor && out.len() == width * height {
                let wired = out.clone();
                for y in 0..height {
                    for x in 0..width {
                        out[y * width + x] = wired[d.wiring.index(x, y, width, height)];
                    }
                }
            }
        }
    }
    for c in &mut out {
        *c = Color::new(c.r.min(1.0), c.g.min(1.0), c.b.min(1.0));
    }
    out
}

struct Shared {
    config: SlaveConfig,
    /// The devices lent, in the order the masters know them by (a master names a device by its place in this list, so devices are only ever
    /// added at the end).
    workers: std::sync::RwLock<Vec<Arc<Worker>>>,
    next_conn: AtomicU64,
    masters: Mutex<Vec<u64>>,
    last_command: Mutex<std::time::Instant>,
    commands: AtomicU64,
    /// Connections open now, masters or not.
    open: std::sync::atomic::AtomicUsize,
}

impl Shared {
    fn workers(&self) -> Vec<Arc<Worker>> {
        self.workers.read().unwrap().clone()
    }

    fn worker(&self, i: usize) -> Option<Arc<Worker>> {
        self.workers.read().unwrap().get(i).cloned()
    }

    /// A master has told a light what to do.
    fn commanded(&self) {
        *self.last_command.lock().unwrap() = std::time::Instant::now();
        self.commands.fetch_add(1, Ordering::Relaxed);
    }
}

/// A running slave. Dropping it (or calling [`stop`](Self::stop)) closes the port and stops advertising.
/// Backends whose devices are not lent. A NightDriver strip is on the network and is spoken to directly, so the computer that controls this one
/// reaches it with no help from this one (lent, it would go over the network twice, and be driven from two places); lights that are another
/// computer's own are never passed on a second time.
pub const NOT_LENT: [&str; 2] = ["nightdriver", "remote"];

/// `devices` without the ones that are not to be lent (see [`NOT_LENT`]).
pub fn lendable(devices: Vec<Box<dyn Device>>) -> Vec<Box<dyn Device>> {
    devices
        .into_iter()
        .filter(|d| {
            let keep = !NOT_LENT.contains(&d.info().backend);
            if !keep {
                debug!(device = %d.info().name, backend = d.info().backend, "remote control: not lent: the other computer reaches it itself");
            }
            keep
        })
        .collect()
}

fn worker_for(d: Box<dyn Device>, skew: i64) -> Arc<Worker> {
    let info = WireDevice::from(d.info());
    let (tx, rx) = mpsc::channel(JOBS_QUEUED);
    let state = Arc::new(Mutex::new((false, None)));
    let shown = Arc::new(Mutex::new(Shown::default()));
    tokio::spawn(run_device(d, rx, state.clone(), shown.clone(), skew));
    Arc::new(Worker { info, jobs: tx, owner: Mutex::new(None), state, shown })
}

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
        let workers: Vec<Arc<Worker>> = lendable(devices).into_iter().map(|d| worker_for(d, config.clock_skew_micros)).collect();
        info!(name = %config.name, %local, devices = workers.len(), auth = config.token.is_some(), "remote control: listening");
        if config.token.is_none() {
            warn!("remote control has no token: anything that can reach {local} can drive these lights");
        }
        let mdns = config.advertise.then(|| advertise(&config, local.port())).flatten();
        let shared = Arc::new(Shared { config, workers: std::sync::RwLock::new(workers), next_conn: AtomicU64::new(1), masters: Mutex::new(Vec::new()), last_command: Mutex::new(std::time::Instant::now()), commands: AtomicU64::new(0), open: std::sync::atomic::AtomicUsize::new(0) });
        let (stop, stopped) = watch::channel(false);
        tokio::spawn(accept(listener, shared.clone(), stopped));
        Ok(Slave { shared, local, stop, _mdns: mdns })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Lends more devices, found after the start. Devices this one already lends (by id, or by an id it used to have) are left as they are; the new
    /// ones go on the end of the list, so a master that is connected keeps the numbers it knows the others by, and a master that connects
    /// (or looks again) from now on sees them. Returns how many were added. Needs a running tokio runtime.
    pub fn add_devices(&self, devices: Vec<Box<dyn Device>>) -> usize {
        add_devices(&self.shared, devices)
    }

    /// Looks for devices again, now and then, for as long as this runs: whatever `scan` finds that is not lent yet is lent. Devices that are not
    /// there when this starts (a graphics card that OpenRGB finds a minute after it starts, a keyboard plugged in later, a bus that is not ready yet)
    /// appear without anything being restarted. The first look is after `first`, and each is twice as long after the one before, up to `at_most`.
    /// Needs a running tokio runtime.
    pub fn keep_looking<F, Fut>(&self, first: Duration, at_most: Duration, scan: F)
    where
        F: Fn() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Vec<Box<dyn Device>>> + Send + 'static,
    {
        let shared = self.shared.clone();
        let mut stopped = self.stop.subscribe();
        tokio::spawn(async move {
            let mut wait = first;
            loop {
                tokio::select! {
                    _ = stopped.changed() => return,
                    _ = tokio::time::sleep(wait) => {}
                }
                let found = scan().await;
                let added = add_devices(&shared, found);
                if added > 0 {
                    info!(added, "remote control: found more devices to lend");
                }
                wait = (wait * 2).min(at_most);
            }
        });
    }

    pub fn state(&self) -> SlaveState {
        let driven = self.shared.workers().iter().filter_map(|w| w.owner.lock().unwrap().map(|(_, a)| (w.info.name.clone(), a))).collect();
        SlaveState { listening: Some(self.local), driven, masters: self.shared.masters.lock().unwrap().len(), idle: self.shared.last_command.lock().unwrap().elapsed(), commands: self.shared.commands.load(Ordering::Relaxed) }
    }

    /// What each device was last told to show (a device switched off by a master shows nothing). For an editor to draw on its canvas.
    pub fn looks(&self) -> Vec<DeviceLook> {
        self.shared
            .workers()
            .iter()
            .map(|w| {
                let shown = w.shown.lock().unwrap();
                let channels = if shown.off { shown.channels.iter().map(|(c, v)| (*c, vec![rgb::Color::BLACK; v.len()])).collect() } else { shown.channels.clone() };
                DeviceLook { device: w.info.id.clone(), channels }
            })
            .collect()
    }

    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

fn add_devices(shared: &Arc<Shared>, devices: Vec<Box<dyn Device>>) -> usize {
    let mut added = 0;
    for d in lendable(devices) {
        let mut workers = shared.workers.write().unwrap();
        let known = workers.iter().any(|w| w.info.id == d.info().id || d.info().aliases.contains(&w.info.id) || w.info.aliases.contains(&d.info().id));
        if known {
            continue;
        }
        info!(device = %d.info().name, id = %d.info().id, "remote control: lending a device found since the start");
        workers.push(worker_for(d, shared.config.clock_skew_micros));
        added += 1;
    }
    added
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
                    if shared.open.fetch_add(1, Ordering::Relaxed) >= MAX_CONNECTIONS {
                        shared.open.fetch_sub(1, Ordering::Relaxed);
                        debug!(%peer, "remote control: too many connections; refused");
                        continue;
                    }
                    let (shared, stopped) = (shared.clone(), stopped.clone());
                    tokio::spawn(async move {
                        connection(socket, peer, shared.clone(), stopped).await;
                        shared.open.fetch_sub(1, Ordering::Relaxed);
                    });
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

/// How many jobs one device may have waiting for it. A device that has stopped answering (a hung USB controller, a lamp that fell off the network)
/// must not make the slave's memory grow with every frame a master keeps sending: frames past this are dropped, and the newer ones that follow
/// replace them anyway.
const JOBS_QUEUED: usize = 64;

/// How many messages for one master may wait to be written. Past this the master is not reading and what is sent to it is dropped.
const OUT_QUEUED: usize = 256;

/// A master that has said nothing for this long is gone (it pings every second), whether or not the connection says so: a computer that lost
/// power or its network never closes it.
const MASTER_IDLE: Duration = Duration::from_secs(20);

/// The longest a message to a master may take to write before the master is given up on.
const WRITE_LIMIT: Duration = Duration::from_secs(10);

/// The longest one call to a device may take.
const DEVICE_LIMIT: Duration = Duration::from_secs(10);

/// How many masters at once. Every one costs a task and buffers; a port scanner or a loop of reconnects must not add them without end.
const MAX_CONNECTIONS: usize = 32;

async fn limited(call: impl std::future::Future<Output = rgb::Result<()>>) -> rgb::Result<()> {
    tokio::time::timeout(DEVICE_LIMIT, call).await.unwrap_or_else(|_| Err(Error::Timeout("the device did not answer in time".into())))
}

/// Puts a job on a device's queue unless that is full, when the job is dropped (frames are the only thing sent at a rate that could fill it).
fn queue(w: &Worker, job: Job) {
    if let Err(mpsc::error::TrySendError::Full(_)) = w.jobs.try_send(job) {
        debug!(device = %w.info.name, "remote control: the device is not keeping up; a message was dropped");
    }
}

/// Puts a message on a master's queue. False once the master is gone; a message that finds the queue full is dropped (the master is not reading).
fn tell(out: &mpsc::Sender<Outgoing>, message: Outgoing) -> bool {
    !matches!(out.try_send(message), Err(mpsc::error::TrySendError::Closed(_)))
}

/// How many frames waiting for their moment one device keeps: more than a master is ever ahead by, so a flood cannot grow without bound.
const MAX_WAITING: usize = 256;

/// One device's own task: connects it when something is first to be shown, shows frames at the moment they are stamped for (so devices on
/// several computers change together), shows only the newest of whatever is due at once, and reconnects after a failure. Devices that hold
/// frames until a stamp themselves (NightDriver) are given the stamp and left to it.
async fn run_device(mut device: Box<dyn Device>, mut jobs: mpsc::Receiver<Job>, state: Arc<Mutex<(bool, Option<String>)>>, shown: Arc<Mutex<Shown>>, skew: i64) {
    let descs = device.info().channels.clone();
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
            match &j {
                Job::Show(s) => {
                    let mut shown = shown.lock().unwrap();
                    shown.off = false;
                    for f in &s.frames {
                        shown.channels.insert(f.channel, colours_of(&f.pixels, descs.get(f.channel)));
                    }
                }
                Job::Power(on) => shown.lock().unwrap().off = !*on,
                Job::Resize(..) => {}
            }
            let result = match j {
                Job::Show(s) => limited(device.submit(&s)).await,
                Job::Power(on) => limited(device.set_power(on)).await,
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
    Analysis(Vec<u8>),
}

/// A source that is no device: a steady 440 Hz tone, to try the whole path (a master's sound effects, the codec, the network) on a machine with
/// no sound hardware, or to tell a network problem from a sound-device one.
pub const TEST_TONE: &str = "test-tone";

async fn test_tone(stream: u16, rate: u32, wanted: audio::Codec, out: mpsc::Sender<Outgoing>) {
    let rate = rate.clamp(4_000, 48_000);
    let _ = tell(&out, Outgoing::Reply(Reply::AudioStarted { stream, rate, codec: wanted as u8 }));
    let per_packet = (rate as usize * AUDIO_PACKET_MS / 1000).max(1);
    let mut tick = tokio::time::interval(Duration::from_millis(AUDIO_PACKET_MS as u64));
    let (mut sequence, mut n) = (0u32, 0usize);
    loop {
        tick.tick().await;
        let samples: Vec<f32> = (0..per_packet).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * (n + i) as f32 / rate as f32).sin()).collect();
        n += per_packet;
        let packet = AudioPacket { stream, sequence, captured_micros: micros(SystemTime::now()), samples: per_packet as u32, codec: wanted as u8, data: audio::codec::encode(wanted, &samples) };
        sequence = sequence.wrapping_add(1);
        if !tell(&out, Outgoing::Audio(packet.encode())) {
            return;
        }
    }
}

/// Listens to `source` here and sends what it makes of it: the bands, level and beat of each slice, worked out on this computer. The sound itself is
/// not sent anywhere, and is not kept: only the numbers the effects react to cross the network, a few kilobytes a second.
async fn analyse(stream: u16, source: String, bands: usize, out: mpsc::Sender<Outgoing>) {
    let bands = bands.clamp(1, 64);
    if source == TEST_TONE {
        return analyse_tone(stream, bands, out).await;
    }
    let parsed = audio::Source::parse(&source);
    let started = tokio::task::spawn_blocking(move || audio::Capture::start(parsed, move |c| c.bands = bands)).await;
    let mut capture = match started {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            let _ = tell(&out, Outgoing::Reply(Reply::AudioFailed { stream, reason: e.to_string() }));
            return;
        }
        Err(_) => return,
    };
    let _ = tell(&out, Outgoing::Reply(Reply::AudioStarted { stream, rate: capture.sample_rate, codec: 0 }));
    while let Some(frame) = capture.frames.recv().await {
        if !tell(&out, Outgoing::Analysis(AnalysisPacket::of(stream, &frame).encode())) {
            return;
        }
    }
}

/// [`analyse`] of the test tone: what a 440 Hz tone is made of, with no sound hardware needed.
async fn analyse_tone(stream: u16, bands: usize, out: mpsc::Sender<Outgoing>) {
    const RATE: u32 = 16_000;
    let mut analyzer = audio::Analyzer::new({
        let mut c = audio::AnalyzerConfig::new(RATE);
        c.bands = bands;
        c
    });
    let _ = tell(&out, Outgoing::Reply(Reply::AudioStarted { stream, rate: RATE, codec: 0 }));
    let per_packet = (RATE as usize * AUDIO_PACKET_MS / 1000).max(1);
    let mut tick = tokio::time::interval(Duration::from_millis(AUDIO_PACKET_MS as u64));
    let mut n = 0usize;
    loop {
        tick.tick().await;
        let samples: Vec<f32> = (0..per_packet).map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * (n + i) as f32 / RATE as f32).sin()).collect();
        n += per_packet;
        for frame in analyzer.push(&samples) {
            if !tell(&out, Outgoing::Analysis(AnalysisPacket::of(stream, &frame).encode())) {
                return;
            }
        }
    }
}

/// How much sound goes in a packet.
const AUDIO_PACKET_MS: usize = 20;

/// One recording: from the device to packets. Ends when its task is aborted (the master stopped it or left), which drops the recorder.
async fn record(stream: u16, source: String, rate: u32, wanted: audio::Codec, out: mpsc::Sender<Outgoing>) {
    if source == TEST_TONE {
        return test_tone(stream, rate, wanted, out).await;
    }
    let parsed = audio::Source::parse(&source);
    let recorder = tokio::task::spawn_blocking(move || audio::Recorder::start(parsed)).await;
    let mut recorder = match recorder {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            let _ = tell(&out, Outgoing::Reply(Reply::AudioFailed { stream, reason: e.to_string() }));
            return;
        }
        Err(_) => return,
    };
    let target = rate.clamp(4_000, recorder.sample_rate);
    let mut resampler = audio::Resampler::new(recorder.sample_rate, target);
    let _ = tell(&out, Outgoing::Reply(Reply::AudioStarted { stream, rate: target, codec: wanted as u8 }));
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
            if !tell(&out, Outgoing::Audio(packet.encode())) {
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
    let welcome = Reply::Welcome { id: shared.config.id.clone(), name: shared.config.name.clone(), devices: shared.workers().iter().map(|w| w.info.clone()).collect(), audio: sounds };
    if write_message(&mut wr, KIND_REPLY, &json(&welcome)).await.is_err() {
        return;
    }
    shared.masters.lock().unwrap().push(id);
    debug!(%peer, "remote control: a master connected");

    let (out, mut out_rx) = mpsc::channel::<Outgoing>(OUT_QUEUED);
    let writer = tokio::spawn(async move {
        while let Some(r) = out_rx.recv().await {
            let write = async {
                match r {
                    Outgoing::Reply(r) => write_message(&mut wr, KIND_REPLY, &json(&r)).await,
                    Outgoing::Audio(bytes) => write_message(&mut wr, KIND_AUDIO, &bytes).await,
                    Outgoing::Analysis(bytes) => write_message(&mut wr, KIND_ANALYSIS, &bytes).await,
                }
            };
            // a master that stopped reading would otherwise hold this connection (and what is recorded for it) for ever
            if !matches!(tokio::time::timeout(WRITE_LIMIT, write).await, Ok(Ok(()))) {
                break;
            }
        }
        let _ = tokio::time::timeout(WRITE_LIMIT, wr.shutdown()).await;
    });
    // Messages are read on a task of their own: a read cut short because something else in the loop was ready would lose what it had already
    // taken of a message and leave the rest of the stream misaligned.
    let (incoming_tx, mut incoming) = mpsc::channel::<std::io::Result<(u8, Vec<u8>)>>(64);
    let reader = tokio::spawn(async move {
        loop {
            let msg = read_message(&mut rd).await;
            let failed = msg.is_err();
            if incoming_tx.send(msg).await.is_err() || failed {
                break;
            }
        }
    });
    let mut last_heard = tokio::time::Instant::now();
    // what this master was last told about each device
    let mut told: Vec<Option<(bool, Option<String>)>> = vec![None; shared.workers().len()];
    let mut recordings: std::collections::HashMap<u16, tokio::task::JoinHandle<()>> = std::collections::HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            _ = stopped.changed() => break,
            _ = tick.tick() => {
                if last_heard.elapsed() > shared.config.master_idle {
                    info!(%peer, "remote control: a master said nothing for {} s; dropped", shared.config.master_idle.as_secs_f32());
                    break;
                }
                let workers = shared.workers();
                if told.len() < workers.len() {
                    told.resize(workers.len(), None);
                }
                for (i, w) in workers.iter().enumerate() {
                    let mine = w.owner.lock().unwrap().is_some_and(|(o, _)| o == id);
                    let now = if mine { w.state.lock().unwrap().clone() } else if told[i].is_some() { (false, Some("another master took this device".to_string())) } else { continue };
                    if told[i].as_ref() != Some(&now) {
                        told[i] = Some(now.clone());
                        let _ = tell(&out, Outgoing::Reply(Reply::State { device: i, connected: now.0, error: now.1 }));
                    }
                }
            }
            msg = incoming.recv() => {
                let Some(Ok((kind, body))) = msg else { break };
                last_heard = tokio::time::Instant::now();
                match kind {
                    KIND_SUBMIT => {
                        shared.commanded();
                        let Ok((device, submission)) = decode_submit(&body) else { break };
                        let Some(w) = shared.worker(device) else { continue };
                        if w.owner.lock().unwrap().is_some_and(|(o, _)| o == id) {
                            queue(&w, Job::Show(submission));
                        }
                    }
                    KIND_CONTROL => match parse::<Control>(&body) {
                        Ok(Control::Claim { device }) => {
                            shared.commanded();
                            if let Some(w) = shared.worker(device) {
                                let previous = w.owner.lock().unwrap().replace((id, peer));
                                if previous.is_some_and(|(o, _)| o != id) {
                                    info!(%peer, device = %w.info.name, "remote control: a master took over");
                                }
                                told[device] = None;
                            }
                        }
                        Ok(Control::Power { device, on }) => {
                            shared.commanded();
                            if let Some(w) = shared.worker(device) {
                                if w.owner.lock().unwrap().is_some_and(|(o, _)| o == id) {
                                    queue(&w, Job::Power(on));
                                }
                            }
                        }
                        Ok(Control::Resize { device, channel, leds }) => {
                            shared.commanded();
                            if let Some(w) = shared.worker(device) {
                                if w.owner.lock().unwrap().is_some_and(|(o, _)| o == id) {
                                    queue(&w, Job::Resize(channel, leds));
                                }
                            }
                        }
                        Ok(Control::Ping { id }) => {
                            let _ = tell(&out, Outgoing::Reply(Reply::Pong { id, clock_micros: micros(SystemTime::now()) + shared.config.clock_skew_micros }));
                        }
                        Ok(Control::AudioStart { stream, source, rate, codec }) => {
                            if let Some(old) = recordings.remove(&stream) {
                                old.abort();
                            }
                            if !shared.config.allow_audio {
                                let _ = tell(&out, Outgoing::Reply(Reply::AudioFailed { stream, reason: "this slave does not share its sound".into() }));
                            } else {
                                // the master's choice if this slave knows it, else the smallest one it does
                                let codec = audio::Codec::from_byte(codec).unwrap_or(audio::Codec::Adpcm);
                                info!(%peer, source = %source, rate, "remote control: recording for a master");
                                recordings.insert(stream, tokio::spawn(record(stream, source, rate, codec, out.clone())));
                            }
                        }
                        Ok(Control::AnalyseStart { stream, source, bands }) => {
                            if let Some(old) = recordings.remove(&stream) {
                                old.abort();
                            }
                            if !shared.config.allow_audio {
                                let _ = tell(&out, Outgoing::Reply(Reply::AudioFailed { stream, reason: "this slave does not share its sound".into() }));
                            } else {
                                info!(%peer, source = %source, bands, "remote control: analysing sound for a master");
                                recordings.insert(stream, tokio::spawn(analyse(stream, source, bands, out.clone())));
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
    for w in shared.workers() {
        let mut owner = w.owner.lock().unwrap();
        if owner.is_some_and(|(o, _)| o == id) {
            *owner = None;
        }
    }
    shared.masters.lock().unwrap().retain(|m| *m != id);
    reader.abort();
    drop(out);
    let _ = writer.await;
    debug!(%peer, "remote control: a master left");
}
