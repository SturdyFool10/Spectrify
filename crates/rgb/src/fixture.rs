//! [`Fixture`]: one device as the rest of the app sees it. Present a [`Frame`] of *any* shape and it is shown on
//! whatever the device is: resampled to the channel, converted to its colour model, gamma/dither/brightness
//! applied, paced to its frame rate, scheduled in software when the device cannot hold a timestamp, kept alive,
//! reconnected, and reported on. The caller never learns which backend is behind it.

use crate::audio::AudioFrame;
use crate::color::Color;
use crate::convert::Encoder;
use crate::device::{ChannelFrame, Device, DeviceInfo, Status, Submission};
use crate::fit::Fit;
use crate::format::{Capabilities, Features};
use crate::frame::Frame;
use crate::shape::Shape;
use core::time::Duration;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};
use tokio::sync::{mpsc, oneshot, watch, Notify};

#[derive(Clone, Debug)]
pub struct FixtureConfig {
    /// Master brightness `0..=1`.
    pub brightness: f32,
    /// Output gamma (`1.0` none; `2.2` for bare LEDs that otherwise look washed out at low levels).
    pub gamma: f32,
    /// Tint correction for emitter sets whose "white" is off.
    pub white_balance: Color,
    /// How frames of a different shape are mapped onto a channel.
    pub fit: Fit,
    /// Temporal dithering: keeps dim colours and slow fades smooth on 8-bit (or lower) outputs.
    pub dither: bool,
    /// When non-zero, every [`Fixture::present`] is stamped `now + lead` and played back on a steady clock,
    /// absorbing network and render jitter (NightDriver's recommended 100-200 ms). Works on every device: held in
    /// the device's buffer if it can, else by the fixture.
    pub lead: Duration,
    pub reconnect_initial: Duration,
    pub reconnect_max: Duration,
    pub status_interval: Duration,
}

impl Default for FixtureConfig {
    fn default() -> Self {
        FixtureConfig {
            brightness: 1.0,
            gamma: 1.0,
            white_balance: Color::WHITE,
            fit: Fit::Stretch,
            dither: false,
            lead: Duration::ZERO,
            reconnect_initial: Duration::from_millis(500),
            reconnect_max: Duration::from_secs(10),
            status_interval: Duration::from_secs(1),
        }
    }
}

/// Maximum frames queued for future playback per fixture.
const MAX_SCHEDULED: usize = 256;

struct Pending {
    immediate: Vec<Option<Frame>>,
    scheduled: BTreeMap<SystemTime, Vec<Option<Frame>>>,
    audio: Option<AudioFrame>,
}

struct Shared {
    info: DeviceInfo,
    cfg: Mutex<FixtureConfig>,
    pending: Mutex<Pending>,
    brightness: AtomicU32,
    power: AtomicBool,
    notify: Notify,
    status: watch::Sender<Status>,
}

enum Command {
    Readback { channel: usize, reply: oneshot::Sender<Option<Frame>> },
    Reconfigure,
}

/// Cheap to clone; the device link closes when the last clone is dropped.
#[derive(Clone)]
pub struct Fixture {
    shared: Arc<Shared>,
    tx: mpsc::UnboundedSender<Command>,
}

impl Fixture {
    /// Starts the worker task. Needs a running tokio runtime.
    pub fn spawn(device: Box<dyn Device>, config: FixtureConfig) -> Fixture {
        let info = device.info().clone();
        let n = info.channels.len();
        let (status, _) = watch::channel(Status::default());
        let shared = Arc::new(Shared {
            info,
            brightness: AtomicU32::new(config.brightness.to_bits()),
            cfg: Mutex::new(config),
            pending: Mutex::new(Pending { immediate: vec![None; n], scheduled: BTreeMap::new(), audio: None }),
            power: AtomicBool::new(true),
            notify: Notify::new(),
            status,
        });
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(worker(device, shared.clone(), rx));
        Fixture { shared, tx }
    }

    pub fn info(&self) -> &DeviceInfo {
        &self.shared.info
    }

    pub fn id(&self) -> &str {
        &self.shared.info.id
    }

    pub fn channel_count(&self) -> usize {
        self.shared.info.channels.len()
    }

    pub fn shape(&self, channel: usize) -> Option<&Shape> {
        self.shared.info.channels.get(channel).map(|c| &c.shape)
    }

    pub fn caps(&self, channel: usize) -> Option<&Capabilities> {
        self.shared.info.channels.get(channel).map(|c| &c.caps)
    }

    /// An empty frame in channel `channel`'s native shape, to draw into and [`present`](Self::present).
    pub fn blank_frame(&self, channel: usize) -> Option<Frame> {
        self.shape(channel).map(|s| Frame::new(s.clone()))
    }

    /// Show `frame` on channel 0, replacing any frame not yet sent.
    pub fn present(&self, frame: &Frame) {
        self.present_channel(0, frame);
    }

    pub fn present_channel(&self, channel: usize, frame: &Frame) {
        let lead = self.shared.cfg.lock().unwrap().lead;
        if lead.is_zero() {
            self.queue(channel, frame, None);
        } else {
            self.queue(channel, frame, Some(SystemTime::now() + lead));
        }
    }

    /// Show `frame` on channel 0 at `at`. A second frame with the same stamp replaces the first.
    pub fn present_at(&self, frame: &Frame, at: SystemTime) {
        self.queue(0, frame, Some(at));
    }

    pub fn present_channel_at(&self, channel: usize, frame: &Frame, at: SystemTime) {
        self.queue(channel, frame, Some(at));
    }

    /// One frame per channel, shown together (one wire write on backends that batch channels).
    pub fn present_all<'a>(&self, frames: impl IntoIterator<Item = &'a Frame>) {
        let lead = self.shared.cfg.lock().unwrap().lead;
        let at = (!lead.is_zero()).then(|| SystemTime::now() + lead);
        {
            let mut p = self.shared.pending.lock().unwrap();
            for (ch, f) in frames.into_iter().enumerate().take(self.channel_count()) {
                Self::store(&mut p, ch, f, at);
            }
        }
        self.shared.notify.notify_one();
    }

    /// [`present_all`](Self::present_all) for frames computed at `rendered_at`: with a lead they are shown `lead` after that moment, not after the
    /// moment they were handed over. The time a frame took to compute then does not move it, so frames reach the display evenly spaced in
    /// the picture's own time however long each one took.
    pub fn present_all_rendered<'a>(&self, frames: impl IntoIterator<Item = &'a Frame>, rendered_at: SystemTime) {
        let lead = self.shared.cfg.lock().unwrap().lead;
        let at = (!lead.is_zero()).then(|| rendered_at + lead);
        {
            let mut p = self.shared.pending.lock().unwrap();
            for (ch, f) in frames.into_iter().enumerate().take(self.channel_count()) {
                Self::store(&mut p, ch, f, at);
            }
        }
        self.shared.notify.notify_one();
    }

    fn queue(&self, channel: usize, frame: &Frame, at: Option<SystemTime>) {
        if channel >= self.channel_count() {
            return;
        }
        Self::store(&mut self.shared.pending.lock().unwrap(), channel, frame, at);
        self.shared.notify.notify_one();
    }

    fn store(p: &mut Pending, channel: usize, frame: &Frame, at: Option<SystemTime>) {
        let n = p.immediate.len();
        match at {
            None => p.immediate[channel] = Some(frame.clone()),
            Some(t) => {
                p.scheduled.entry(t).or_insert_with(|| vec![None; n])[channel] = Some(frame.clone());
                while p.scheduled.len() > MAX_SCHEDULED {
                    p.scheduled.pop_first();
                }
            }
        }
    }

    /// Latest audio analysis. Devices with native audio get the band data. Every other device gets sound through
    /// sound *effects*, which the engine renders into ordinary frames, so this is a no-op for them.
    pub fn push_audio(&self, audio: &AudioFrame) {
        if self.shared.info.features().contains(Features::NATIVE_AUDIO) {
            self.shared.pending.lock().unwrap().audio = Some(audio.clone());
            self.shared.notify.notify_one();
        }
    }

    pub fn set_brightness(&self, brightness: f32) {
        self.shared.brightness.store(brightness.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        let _ = self.tx.send(Command::Reconfigure);
        self.shared.notify.notify_one();
    }

    pub fn brightness(&self) -> f32 {
        f32::from_bits(self.shared.brightness.load(Ordering::Relaxed))
    }

    /// Off is black on devices without a real power state.
    pub fn set_power(&self, on: bool) {
        self.shared.power.store(on, Ordering::Relaxed);
        let _ = self.tx.send(Command::Reconfigure);
        self.shared.notify.notify_one();
    }

    pub fn is_on(&self) -> bool {
        self.shared.power.load(Ordering::Relaxed)
    }

    /// Change gamma, fit, dithering, lead, ... on the fly.
    pub fn configure(&self, f: impl FnOnce(&mut FixtureConfig)) {
        f(&mut self.shared.cfg.lock().unwrap());
        let _ = self.tx.send(Command::Reconfigure);
        self.shared.notify.notify_one();
    }

    pub fn config(&self) -> FixtureConfig {
        self.shared.cfg.lock().unwrap().clone()
    }

    pub fn status(&self) -> watch::Receiver<Status> {
        self.shared.status.subscribe()
    }

    /// What the device reports it is showing (devices with [`Features::READBACK`]).
    pub async fn readback(&self, channel: usize) -> Option<Frame> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(Command::Readback { channel, reply }).ok()?;
        rx.await.ok().flatten()
    }
}

// ------------------------------------------------------------------ worker

struct Batch {
    at: Option<SystemTime>,
    frames: Vec<Option<Frame>>,
}

/// Frames due now. `native` devices get future-stamped frames straight away (in stamp order, each its own batch);
/// others get one merged batch of everything already due, newest winning per channel. `ready` is whether pacing
/// allows an immediate frame.
fn take_due(p: &mut Pending, native: bool, ready: bool, now: SystemTime) -> Vec<Batch> {
    let n = p.immediate.len();
    let mut out = Vec::new();
    if native {
        out.extend(std::mem::take(&mut p.scheduled).into_iter().map(|(t, frames)| Batch { at: Some(t), frames }));
        if ready && p.immediate.iter().any(Option::is_some) {
            out.push(Batch { at: None, frames: std::mem::replace(&mut p.immediate, vec![None; n]) });
        }
        return out;
    }
    if !ready {
        return out;
    }
    let mut merged: Vec<Option<Frame>> = vec![None; n];
    let mut any = false;
    while let Some(entry) = p.scheduled.first_entry() {
        if *entry.key() > now {
            break;
        }
        for (slot, f) in merged.iter_mut().zip(entry.remove()) {
            if f.is_some() {
                *slot = f;
                any = true;
            }
        }
    }
    for (slot, f) in merged.iter_mut().zip(std::mem::replace(&mut p.immediate, vec![None; n])) {
        if f.is_some() {
            *slot = f;
            any = true;
        }
    }
    if any {
        out.push(Batch { at: None, frames: merged });
    }
    out
}

async fn worker(mut dev: Box<dyn Device>, sh: Arc<Shared>, mut cmds: mpsc::UnboundedReceiver<Command>) {
    let chans = sh.info.channels.clone();
    let n = chans.len();
    let features = sh.info.features();
    let native_sched = n > 0 && chans.iter().all(|c| c.caps.features.contains(Features::SCHEDULING));
    let min_interval = chans.iter().map(|c| c.caps.min_interval()).max().unwrap_or_default();
    let keepalive = chans.iter().filter_map(|c| c.caps.keepalive).min();
    let mut encoders: Vec<Encoder> = chans.iter().map(|c| Encoder::new(c.caps.color, c.caps.order, c.caps.bit_depth)).collect();

    let mut shown: Vec<Option<Frame>> = vec![None; n]; // newest raw frame per channel, for re-sends
    let mut dirty = false; // re-encode and send everything in `shown`
    let mut last_sent: Option<Instant> = None;
    let mut connected = false;
    let mut backoff = sh.cfg.lock().unwrap().reconnect_initial;
    let mut retry_at = Instant::now();
    let mut applied_power = true;
    let mut next_status = Instant::now();
    let mut status = Status::default();

    macro_rules! publish {
        () => {
            sh.status.send_replace(status.clone());
        };
    }
    macro_rules! on_error {
        ($e:expr) => {{
            let e: crate::Error = $e;
            status.last_error = Some(e.to_string());
            if e.is_transient() {
                tracing::warn!(device = %sh.info.id, error = %e, "link lost");
                connected = false;
                status.connected = false;
                retry_at = Instant::now() + backoff;
                backoff = (backoff * 2).min(sh.cfg.lock().unwrap().reconnect_max);
                let _ = dev.disconnect().await;
            } else {
                tracing::warn!(device = %sh.info.id, error = %e, "device error");
            }
            publish!();
        }};
    }

    loop {
        let now = Instant::now();
        let now_sys = SystemTime::now();
        let cfg = sh.cfg.lock().unwrap().clone();

        if !connected && now >= retry_at {
            match dev.connect().await {
                Ok(()) => {
                    tracing::info!(device = %sh.info.id, "connected");
                    connected = true;
                    backoff = cfg.reconnect_initial;
                    status.connected = true;
                    status.last_error = None;
                    dirty = true;
                    publish!();
                }
                Err(e) => {
                    status.last_error = Some(e.to_string());
                    retry_at = now + backoff;
                    backoff = (backoff * 2).min(cfg.reconnect_max);
                    publish!();
                }
            }
        }

        let mut wake = now + Duration::from_secs(3600);
        if !connected {
            wake = wake.min(retry_at);
        } else {
            // ---- audio
            let audio = sh.pending.lock().unwrap().audio.take();
            if let Some(a) = audio {
                if let Err(e) = dev.audio(&a).await {
                    on_error!(e);
                }
            }

            // ---- power
            let on = sh.power.load(Ordering::Relaxed);
            if on != applied_power {
                applied_power = on;
                if features.contains(Features::POWER) {
                    if let Err(e) = dev.set_power(on).await {
                        on_error!(e);
                    }
                }
                dirty = true;
            }
            let software_off = !on && !features.contains(Features::POWER);
            let brightness = if software_off { 0.0 } else { f32::from_bits(sh.brightness.load(Ordering::Relaxed)) };

            // ---- frames
            if connected {
                let ready_at = last_sent.map(|t| t + min_interval);
                let ready = ready_at.map_or(true, |t| now >= t);
                let batches = {
                    let mut p = sh.pending.lock().unwrap();
                    take_due(&mut p, native_sched, ready, now_sys)
                };
                let mut submissions: Vec<Submission> = Vec::new();
                let mut resend_all = dirty && ready;
                for b in batches {
                    let mut changed = Vec::new();
                    for (ch, f) in b.frames.into_iter().enumerate() {
                        if let Some(f) = f {
                            shown[ch] = Some(f);
                            changed.push(ch);
                        }
                    }
                    if b.at.is_none() {
                        resend_all = false; // this batch is the update; unchanged channels need no re-send
                    }
                    submissions.push(Submission { frames: encode(&mut encoders, &chans, &shown, &changed, &cfg, brightness), at: b.at });
                }
                if submissions.is_empty() {
                    let keepalive_due = keepalive.is_some_and(|k| last_sent.is_some_and(|t| now.duration_since(t) >= k / 2));
                    if (resend_all || (keepalive_due && ready)) && shown.iter().any(Option::is_some) {
                        let all: Vec<usize> = (0..n).filter(|c| shown[*c].is_some()).collect();
                        submissions.push(Submission { frames: encode(&mut encoders, &chans, &shown, &all, &cfg, brightness), at: None });
                    }
                }
                if !submissions.is_empty() {
                    dirty = false;
                }
                for s in submissions {
                    match dev.submit(&s).await {
                        Ok(()) => {
                            let t = Instant::now();
                            if let Some(prev) = last_sent {
                                let inst = 1.0 / t.duration_since(prev).as_secs_f32().max(1e-4);
                                status.fps = if status.fps == 0.0 { inst } else { status.fps * 0.9 + inst * 0.1 };
                            }
                            last_sent = Some(t);
                            status.frames_sent += 1;
                        }
                        Err(e) => {
                            // Put the data back so it is sent after reconnecting.
                            dirty = true;
                            on_error!(e);
                            break;
                        }
                    }
                }

                // ---- telemetry
                if connected && features.contains(Features::STATUS) && now >= next_status {
                    next_status = now + cfg.status_interval;
                    match dev.poll_status().await {
                        Ok(Some(s)) => {
                            status.extra = s.extra;
                            status.latency = s.latency;
                        }
                        Ok(None) => {}
                        Err(e) => on_error!(e),
                    }
                }
                publish!();

                // ---- when to look again
                let (pending_immediate, next_sched) = {
                    let p = sh.pending.lock().unwrap();
                    (p.immediate.iter().any(Option::is_some) || (native_sched && !p.scheduled.is_empty()), p.scheduled.keys().next().copied())
                };
                if pending_immediate || dirty {
                    wake = wake.min(ready_at_after(last_sent, min_interval, now));
                }
                if !native_sched {
                    if let Some(t) = next_sched {
                        let in_ = t.duration_since(SystemTime::now()).unwrap_or_default();
                        wake = wake.min(Instant::now() + in_.max(Duration::from_micros(200)));
                    }
                }
                if let (Some(k), Some(t)) = (keepalive, last_sent) {
                    wake = wake.min(t + k / 2);
                }
                if features.contains(Features::STATUS) {
                    wake = wake.min(next_status);
                }
            }
        }

        tokio::select! {
            _ = sh.notify.notified() => {}
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {}
            cmd = cmds.recv() => match cmd {
                None => break,
                Some(Command::Reconfigure) => dirty = true,
                Some(Command::Readback { channel, reply }) => {
                    let r = if connected && features.contains(Features::READBACK) { dev.readback(channel).await.ok().flatten() } else { None };
                    let _ = reply.send(r);
                }
            },
        }
    }
    dev.disconnect().await;
}

fn ready_at_after(last: Option<Instant>, interval: Duration, now: Instant) -> Instant {
    last.map_or(now, |t| (t + interval).max(now))
}

/// Resample, convert and order the `changed` channels.
fn encode(encoders: &mut [Encoder], chans: &[crate::ChannelDesc], shown: &[Option<Frame>], changed: &[usize], cfg: &FixtureConfig, brightness: f32) -> Vec<ChannelFrame> {
    changed
        .iter()
        .filter_map(|&ch| {
            let frame = shown[ch].as_ref()?;
            let desc = &chans[ch];
            let enc = &mut encoders[ch];
            enc.gamma = cfg.gamma;
            enc.white_balance = cfg.white_balance;
            enc.dither = cfg.dither;
            let fitted = frame.resampled(&desc.shape, cfg.fit);
            Some(ChannelFrame { channel: ch, pixels: enc.encode(&fitted, brightness, desc.wiring) })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::Pixels;
    use crate::device::ChannelDesc;
    use crate::format::ColorModel;
    use async_trait::async_trait;

    type Log = Arc<Mutex<Vec<(Instant, Submission)>>>;

    struct Mock {
        info: DeviceInfo,
        log: Log,
        fail_connects: u32,
        connects: Arc<AtomicU32>,
    }

    #[async_trait]
    impl Device for Mock {
        fn info(&self) -> &DeviceInfo {
            &self.info
        }
        async fn connect(&mut self) -> crate::Result<()> {
            self.connects.fetch_add(1, Ordering::SeqCst);
            if self.fail_connects > 0 {
                self.fail_connects -= 1;
                return Err(crate::Error::Disconnected("refused".into()));
            }
            Ok(())
        }
        async fn submit(&mut self, s: &Submission) -> crate::Result<()> {
            self.log.lock().unwrap().push((Instant::now(), s.clone()));
            Ok(())
        }
    }

    fn mock(caps: Capabilities, shape: Shape, fail_connects: u32) -> (Box<dyn Device>, Log, Arc<AtomicU32>) {
        let log: Log = Arc::default();
        let connects = Arc::new(AtomicU32::new(0));
        let info = DeviceInfo::new("mock", "Mock", "test", vec![ChannelDesc::new("main", shape).caps(caps)]);
        (Box::new(Mock { info, log: log.clone(), fail_connects, connects: connects.clone() }), log, connects)
    }

    fn red(len: usize) -> Frame {
        let mut f = Frame::strip(len);
        f.fill(Color::RED);
        f
    }

    #[tokio::test]
    async fn frame_of_another_shape_is_fitted_and_converted() {
        let caps = Capabilities { color: ColorModel::Rgbw, ..Default::default() };
        let (dev, log, _) = mock(caps, Shape::strip(10), 0);
        let fx = Fixture::spawn(dev, FixtureConfig::default());
        let mut f = Frame::matrix(40, 8);
        f.fill(Color::new(1.0, 0.5, 0.5));
        fx.present(&f);
        tokio::time::sleep(Duration::from_millis(100)).await;
        let log = log.lock().unwrap();
        let Pixels::Rgbw(p) = &log[0].1.frames[0].pixels else { panic!() };
        assert_eq!(p.len(), 10);
        assert_eq!(p[0], [128, 0, 0, 128]);
    }

    #[tokio::test]
    async fn bursts_are_coalesced_to_the_device_rate_and_newest_wins() {
        let caps = Capabilities { max_fps: 20.0, ..Default::default() };
        let (dev, log, _) = mock(caps, Shape::strip(4), 0);
        let fx = Fixture::spawn(dev, FixtureConfig::default());
        for i in 0..30 {
            let mut f = Frame::strip(4);
            f.fill(Color::gray(i as f32 / 29.0));
            fx.present(&f);
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        let log = log.lock().unwrap();
        assert!(log.len() >= 2 && log.len() <= 6, "{} submissions", log.len());
        let Pixels::Rgb(p) = &log.last().unwrap().1.frames[0].pixels else { panic!() };
        assert_eq!(p[0], [255, 255, 255], "the newest frame must be the one that ends up shown");
        for w in log.windows(2) {
            assert!(w[1].0 - w[0].0 >= Duration::from_millis(45), "paced to ~20 fps");
        }
    }

    #[tokio::test]
    async fn software_scheduling_holds_frames_until_due() {
        let (dev, log, _) = mock(Capabilities::default(), Shape::strip(2), 0);
        let fx = Fixture::spawn(dev, FixtureConfig::default());
        let start = Instant::now();
        fx.present_at(&red(2), SystemTime::now() + Duration::from_millis(120));
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(log.lock().unwrap().is_empty(), "must not be shown early");
        tokio::time::sleep(Duration::from_millis(120)).await;
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 1);
        assert!(log[0].0 - start >= Duration::from_millis(115));
        assert_eq!(log[0].1.at, None);
    }

    #[tokio::test]
    async fn scheduling_devices_get_the_stamp() {
        let caps = Capabilities { features: Features::SCHEDULING, ..Default::default() };
        let (dev, log, _) = mock(caps, Shape::strip(2), 0);
        let fx = Fixture::spawn(dev, FixtureConfig::default());
        let at = SystemTime::now() + Duration::from_secs(5);
        fx.present_at(&red(2), at);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(log.lock().unwrap()[0].1.at, Some(at));
    }

    #[tokio::test]
    async fn lead_smooths_every_present_on_any_device() {
        let (dev, log, _) = mock(Capabilities::default(), Shape::strip(2), 0);
        let cfg = FixtureConfig { lead: Duration::from_millis(80), ..Default::default() };
        let fx = Fixture::spawn(dev, cfg);
        let start = Instant::now();
        fx.present(&red(2));
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(log.lock().unwrap().is_empty());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(log.lock().unwrap()[0].0 - start >= Duration::from_millis(75));
    }

    #[tokio::test]
    async fn a_frame_is_shown_a_lead_after_the_moment_it_was_rendered_not_the_moment_it_was_handed_over() {
        let (dev, log, _) = mock(Capabilities::default(), Shape::strip(2), 0);
        let fx = Fixture::spawn(dev, FixtureConfig { lead: Duration::from_millis(120), ..Default::default() });
        let start = Instant::now();
        // computing the frame took 70 ms: it was rendered 70 ms before it is handed over
        let rendered = SystemTime::now() - Duration::from_millis(70);
        fx.present_all_rendered([&red(2)], rendered);
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(log.lock().unwrap().is_empty(), "not yet: 50 ms are left of the lead");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let shown = log.lock().unwrap()[0].0 - start;
        assert!(shown >= Duration::from_millis(45) && shown < Duration::from_millis(100), "shown after {shown:?}, a lead after the render, not after the handover (that would be 120 ms)");
    }

    #[tokio::test]
    async fn reconnects_with_backoff_then_delivers() {
        let (dev, log, connects) = mock(Capabilities::default(), Shape::strip(2), 2);
        let cfg = FixtureConfig { reconnect_initial: Duration::from_millis(20), ..Default::default() };
        let fx = Fixture::spawn(dev, cfg);
        fx.present(&red(2));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(connects.load(Ordering::SeqCst), 3);
        assert_eq!(log.lock().unwrap().len(), 1, "the frame presented while down is delivered once connected");
        assert!(fx.status().borrow().connected);
    }

    #[tokio::test]
    async fn keepalive_resends_the_last_frame() {
        let caps = Capabilities { keepalive: Some(Duration::from_millis(100)), ..Default::default() };
        let (dev, log, _) = mock(caps, Shape::strip(2), 0);
        let fx = Fixture::spawn(dev, FixtureConfig::default());
        fx.present(&red(2));
        tokio::time::sleep(Duration::from_millis(280)).await;
        assert!(log.lock().unwrap().len() >= 4, "{}", log.lock().unwrap().len());
    }

    #[tokio::test]
    async fn power_off_sends_black_and_on_restores() {
        let (dev, log, _) = mock(Capabilities::default(), Shape::strip(2), 0);
        let fx = Fixture::spawn(dev, FixtureConfig::default());
        fx.present(&red(2));
        tokio::time::sleep(Duration::from_millis(60)).await;
        fx.set_power(false);
        tokio::time::sleep(Duration::from_millis(60)).await;
        fx.set_power(true);
        tokio::time::sleep(Duration::from_millis(60)).await;
        let log = log.lock().unwrap();
        let first = |s: &Submission| match &s.frames[0].pixels { Pixels::Rgb(p) => p[0], _ => panic!() };
        assert_eq!(first(&log[0].1), [255, 0, 0]);
        assert!(log.iter().any(|(_, s)| first(s) == [0, 0, 0]));
        assert_eq!(first(&log.last().unwrap().1), [255, 0, 0]);
    }
}
