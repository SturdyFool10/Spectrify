//! Driving the real lights from the editor.
//!
//! [`Live`] owns an effect engine and its frame clock. The editor hands it the canvas and the layers whenever they change (`sync`), and it
//! finds the devices on the canvas and connects them. What each LED is showing comes back through [`Live::colours`], so the canvas can draw what
//! the lights are doing. Devices that exist only in the editor (the virtual ones) are not connected to anything but are previewed the same way.

use crate::layers::Layers;
use canvas::Canvas;
use config::{Config, Devices};
use effects::Scene;
use rgb::FixtureConfig;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub type Colours = engine::Preview;

enum Cmd {
    Scene(Canvas, Scene),
    Register(String, String),
    Offline(HashSet<String>),
}

/// The effect engine and everything that talks to it. The window's thread never waits on the engine: when effects run on the GPU, the engine
/// waits for that very thread to service the GPU, so a wait the other way round would never end. Changes go to a worker thread through a
/// queue, and what the lights show comes back through [`Engine::colours`], which does not wait either.
pub struct Live {
    engine: engine::Engine,
    /// Asking the engine would wait for a frame in progress.
    runtime_name: &'static str,
    frames: Option<engine::EngineHandle>,
    runtime: Option<tokio::runtime::Runtime>,
    commands: std::sync::mpsc::Sender<Cmd>,
    /// What went wrong in the background (a shader that did not compile), until the window asks.
    errors: Arc<Mutex<Vec<String>>>,
    status: Arc<Mutex<String>>,
    /// Set when a device finished connecting: the engine's canvas should be written again.
    stale: Arc<AtomicBool>,
    synced: Option<(Canvas, Scene)>,
    connected: Arc<Mutex<HashSet<String>>>,
    connecting: HashSet<String>,
    scan_timeout: Duration,
    devices: Devices,
    /// How long after a frame is computed the devices show it (`live.lead_ms`).
    lead: Duration,
    /// The lengths of the strips whose length the user says, as each connected device was told them.
    applied: Arc<Mutex<std::collections::HashMap<String, Vec<(usize, usize)>>>>,
    /// Lengths that are not what a device was told, and since when: they are applied once they stop changing.
    resize_seen: Option<(std::collections::HashMap<String, Vec<(usize, usize)>>, std::time::Instant)>,
    /// How each connected device is doing, to tell which computers have gone away without asking the engine (which may be busy).
    statuses: Arc<Mutex<std::collections::HashMap<String, tokio::sync::watch::Receiver<rgb::Status>>>>,
    /// Devices wanted that were not found, when to look for the ones on other computers again, and what was last said to be away.
    missing: Arc<Mutex<HashSet<String>>>,
    retry_at: std::time::Instant,
    offline: HashSet<String>,
    /// Devices that were found under another of their ids than the one the layout has: `(the layout's, the device's own)`. The layout is to take the
    /// device's own from now on (see [`Live::take_renames`]).
    renames: Arc<Mutex<Vec<(String, String)>>>,
}

/// The devices on the canvas that belong to another computer and are not there: not connected, or connected and not answering. (Groups of LEDs
/// count a device through the LEDs they take from it.)
pub fn away_devices(canvas: &Canvas, connected: &HashSet<String>, statuses: &std::collections::HashMap<String, tokio::sync::watch::Receiver<rgb::Status>>) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut check = |f: &str| {
        if f.starts_with("remote:") {
            let up = connected.contains(f) && statuses.get(f).is_some_and(|s| s.borrow().connected);
            if !up {
                out.insert(f.to_string());
            }
        }
    };
    for o in canvas.objects.iter().filter(|o| o.enabled) {
        check(&o.fixture);
        for m in o.zones.iter().filter_map(|z| z.group.as_ref()).flat_map(|g| g.members.iter()) {
            check(&m.fixture);
        }
    }
    out
}

/// The `(channel, LEDs)` of every strip on the canvas whose length is the user's to say, by device.
pub fn user_sizes(canvas: &Canvas) -> std::collections::HashMap<String, Vec<(usize, usize)>> {
    let mut out: std::collections::HashMap<String, Vec<(usize, usize)>> = std::collections::HashMap::new();
    for o in canvas.objects.iter().filter(|o| o.enabled) {
        for z in o.zones.iter().filter(|z| z.resizable && z.group.is_none()) {
            out.entry(o.fixture.clone()).or_default().push((z.channel, z.layout.len()));
        }
    }
    out
}

fn scene_of(layers: &Layers) -> Scene {
    Scene { name: "editor".into(), default: None, overrides: Vec::new(), layers: layers.assignments() }
}

impl Live {
    /// Starts the engine. `devices` says where to look for hardware (the user's configuration plus the scan backends); `user_effects` are the
    /// `(id, source)` of effects the user wrote. Effects run on `gpu` when the settings ask for the GPU (or leave it to us and there is one),
    /// else on the CPU: the same Slang source either way.
    pub fn start(settings: &crate::settings::LiveSettings, sound: &crate::settings::SoundSettings, devices: Devices, scan_timeout: Duration, user_effects: &[(String, String)], gpu: Option<Box<dyn effects::Runtime>>) -> Result<Live, String> {
        let runtime: Box<dyn effects::Runtime> = match (settings.runtime, gpu) {
            (config::RuntimeChoice::Cpu, _) | (config::RuntimeChoice::Auto, None) => Box::new(runtime_cpu::CpuRuntime::new(0)),
            (_, Some(gpu)) => gpu,
            (config::RuntimeChoice::Gpu, None) => return Err("the GPU runtime is not available here".into()),
        };
        let engine = engine::Engine::new(runtime, settings.fps).map_err(|e| e.to_string())?;
        for (id, source) in user_effects {
            if let Err(e) = engine.register_program(id, source) {
                tracing::warn!(effect = %id, error = %e, "user effect rejected");
            }
        }
        let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).build().map_err(|e| e.to_string())?;
        let runtime_name = engine.runtime_name();
        let status = Arc::new(Mutex::new(format!("Running on the {}.", if runtime_name == "gpu" { "GPU" } else { "CPU" })));
        let frames = engine.spawn();
        let (commands, queue) = std::sync::mpsc::channel::<Cmd>();
        let errors: Arc<Mutex<Vec<String>>> = Arc::default();
        {
            let (engine, errors) = (engine.clone(), errors.clone());
            std::thread::Builder::new()
                .name("spectrify-live".into())
                .spawn(move || {
                    while let Ok(first) = queue.recv() {
                        // only the newest scene matters; everything else is applied in order
                        let mut batch = vec![first];
                        batch.extend(queue.try_iter());
                        let last_scene = batch.iter().rposition(|c| matches!(c, Cmd::Scene(..)));
                        for (i, cmd) in batch.into_iter().enumerate() {
                            match cmd {
                                Cmd::Scene(canvas, scene) if Some(i) == last_scene => {
                                    engine.edit_canvas(|c| *c = canvas);
                                    engine.set_scene(scene);
                                }
                                Cmd::Scene(..) => {}
                                Cmd::Offline(ids) => engine.set_offline(ids),
                                Cmd::Register(id, source) => {
                                    if let Err(e) = engine.register_program(&id, &source) {
                                        errors.lock().unwrap().push(format!("{id}: {e}"));
                                    }
                                }
                            }
                        }
                    }
                })
                .ok();
        }
        // sound for the sound effects: this computer's, other computers' (their slaves record, compress and send it), or several at once
        {
            let remotes: Vec<backends::remote::RemoteConfig> = devices.remote.iter().map(|e| backends::remote::RemoteConfig { host: e.host.clone(), port: e.port.unwrap_or(backends::remote::DEFAULT_PORT), token: e.token.clone(), name: e.name.clone() }).collect();
            let sources: Vec<backends::remote::AudioFrom> = sound
                .sources
                .iter()
                .filter_map(|s| backends::remote::AudioFrom::parse(s, &remotes, &devices.remote_token).or_else(|| { tracing::warn!(source = %s, "sound.sources: not a sound source (HOST[:PORT]=SOURCE or local=SOURCE)"); None }))
                .collect();
            if !sources.is_empty() {
                let (engine, rate) = (engine.clone(), sound.rate);
                runtime.spawn(async move {
                    // Sound is listened to only while an effect that reacts to it could change a light: no sound device is opened, and no
                    // other computer is asked to listen to its own, for lights that sound cannot touch.
                    let mut listening: Option<(backends::remote::AudioHub, tokio::task::JoinHandle<()>)> = None;
                    let mut unneeded_since: Option<std::time::Instant> = None;
                    loop {
                        if engine.needs_audio() {
                            unneeded_since = None;
                            if listening.is_none() {
                                tracing::info!("sound effects are in use: listening");
                                let (hub, mut frames) = backends::remote::AudioHub::start(sources.clone(), 16, rate);
                                let engine = engine.clone();
                                let feed = tokio::spawn(async move {
                                    while let Some(f) = frames.recv().await {
                                        engine.push_audio(f);
                                    }
                                });
                                listening = Some((hub, feed));
                            }
                        } else if listening.is_some() {
                            // not at the first moment: switching a layer off and on again should not hang up and call back
                            let since = *unneeded_since.get_or_insert_with(std::time::Instant::now);
                            if since.elapsed() >= Duration::from_secs(3) {
                                tracing::info!("no sound effect is in use: not listening");
                                if let Some((hub, feed)) = listening.take() {
                                    drop(hub);
                                    feed.abort();
                                }
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                });
            }
        }
        Ok(Live { engine, runtime_name, frames: Some(frames), runtime: Some(runtime), commands, errors, status, stale: Arc::default(), synced: None, connected: Arc::default(), connecting: HashSet::new(), scan_timeout, devices, lead: Duration::from_millis(settings.lead_ms as u64), applied: Arc::default(), resize_seen: None, statuses: Arc::default(), missing: Arc::default(), retry_at: std::time::Instant::now() + Duration::from_secs(4), offline: HashSet::new(), renames: Arc::default() })
    }

    /// How the frame clock is doing: frames per second achieved and how long a frame takes. Never waits.
    pub fn stats(&self) -> engine::Stats {
        self.engine.stats()
    }

    /// `"gpu"` or `"cpu"`: where the effects are being computed.
    pub fn runtime_name(&self) -> &'static str {
        self.runtime_name
    }

    /// Compiles (or recompiles) an effect while running: a layer using it changes at once. On error the previous version keeps running.
    /// Happens in the background; what went wrong comes back through [`Live::take_errors`].
    pub fn register(&self, id: &str, source: &str) {
        let _ = self.commands.send(Cmd::Register(id.to_string(), source.to_string()));
    }

    /// The problems found in the background since the last call.
    pub fn take_errors(&self) -> Vec<String> {
        std::mem::take(&mut *self.errors.lock().unwrap())
    }

    /// Where the pointer is on the canvas, for effects that follow it (`pointer()` in a shader).
    pub fn set_pointer(&self, at: Option<[f32; 2]>, down: bool) {
        self.engine.set_pointer(at, down);
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap().clone()
    }

    /// Hands the engine the current canvas and layers if they changed, and starts connecting any device on the canvas that is not yet.
    pub fn sync(&mut self, canvas: &Canvas, layers: &Layers) {
        let scene = scene_of(layers);
        let forced = self.stale.swap(false, Ordering::Relaxed);
        if forced || self.synced.as_ref().is_none_or(|(c, s)| c != canvas || *s != scene) {
            let _ = self.commands.send(Cmd::Scene(canvas.clone(), scene.clone()));
            self.synced = Some((canvas.clone(), scene));
        }
        // the devices of another computer that was not there when they were looked for are looked for again every few seconds
        if self.retry_at <= std::time::Instant::now() {
            self.retry_at = std::time::Instant::now() + Duration::from_secs(4);
            let again: Vec<String> = self.missing.lock().unwrap().iter().filter(|f| f.starts_with("remote:")).cloned().collect();
            for f in again {
                self.missing.lock().unwrap().remove(&f);
                self.connecting.remove(&f);
            }
        }
        let have = self.connected.lock().unwrap().clone();
        // every device that something on the canvas drives: the devices placed, and the devices the LEDs of a group came from
        let mut wanted: Vec<String> = Vec::new();
        for o in canvas.objects.iter().filter(|o| o.enabled) {
            let members = o.zones.iter().filter_map(|z| z.group.as_ref()).flat_map(|g| g.members.iter().map(|m| m.fixture.clone()));
            for f in std::iter::once(o.fixture.clone()).chain(members) {
                if !is_virtual(&f) && !have.contains(&f) && !self.connecting.contains(&f) && !wanted.contains(&f) {
                    wanted.push(f);
                }
            }
        }
        // the devices of computers that are away are not computed: found by what is on the canvas that is another computer's and not answering
        let away = away_devices(canvas, &have, &self.statuses.lock().unwrap());
        if away != self.offline {
            self.offline = away.clone();
            let _ = self.commands.send(Cmd::Offline(away));
        }
        // a strip whose length the user changed: the device is told the new one, which means connecting it again (once the number has stopped changing)
        let now = user_sizes(canvas);
        let applied = self.applied.lock().unwrap().clone();
        let differs: Vec<String> = have.iter().filter(|f| now.get(*f).cloned().unwrap_or_default() != applied.get(*f).cloned().unwrap_or_default()).cloned().collect();
        if differs.is_empty() {
            self.resize_seen = None;
        } else if self.resize_seen.as_ref().is_some_and(|(seen, since)| *seen == now && since.elapsed() >= Duration::from_millis(800)) {
            for f in differs {
                self.engine.remove_fixture(&f);
                self.statuses.lock().unwrap().remove(&f);
                self.connected.lock().unwrap().remove(&f);
                self.connecting.remove(&f);
                self.applied.lock().unwrap().remove(&f);
                wanted.push(f);
            }
            self.resize_seen = None;
        } else if self.resize_seen.as_ref().is_none_or(|(seen, _)| *seen != now) {
            self.resize_seen = Some((now, std::time::Instant::now()));
        }
        if !wanted.is_empty() {
            self.connect(wanted, user_sizes(canvas));
        }
    }

    /// The devices on another computer that are away: not connected, or connected and not answering.
    pub fn offline(&self) -> &HashSet<String> {
        &self.offline
    }

    fn connect(&mut self, wanted: Vec<String>, sizes: std::collections::HashMap<String, Vec<(usize, usize)>>) {
        self.connecting.extend(wanted.iter().cloned());
        *self.status.lock().unwrap() = format!("Connecting to {} device{}...", wanted.len(), if wanted.len() == 1 { "" } else { "s" });
        let (engine, status, stale, connected, devices, timeout, lead, applied, statuses, missing, renames) = (self.engine.clone(), self.status.clone(), self.stale.clone(), self.connected.clone(), self.devices.clone(), self.scan_timeout, self.lead, self.applied.clone(), self.statuses.clone(), self.missing.clone(), self.renames.clone());
        let Some(runtime) = &self.runtime else { return };
        runtime.spawn(async move {
            let mut devices = crate::add_device::with_saved(devices);
            // looking again for devices of other computers only asks the other computers, not every backend there is
            if wanted.iter().all(|w| w.starts_with("remote:")) {
                devices = Devices { remote: devices.remote, remote_auto: devices.remote_auto, remote_token: devices.remote_token, ..Default::default() };
            }
            let registry = registry::build(&devices);
            let config = FixtureConfig { lead, dither: true, ..Default::default() };
            // only what is on the canvas is connected: the rest of what discovery finds is looked at and left alone
            let mut found = registry.devices(timeout).await;
            let mut seen = HashSet::new();
            found.retain(|d| seen.insert(d.info().id.clone()));
            let mut got = 0;
            // a device the layout knows by an id it used to have: found by it, and the layout told what to call it from now on
            let known_as = |d: &Box<dyn rgb::Device>| -> Option<String> {
                let info = d.info();
                if wanted.iter().any(|w| *w == info.id) {
                    return None;
                }
                info.aliases.iter().find(|a| wanted.contains(a)).cloned()
            };
            let mut renamed: Vec<String> = Vec::new();
            for mut device in found.into_iter().filter(|d| wanted.iter().any(|w| *w == d.info().id) || known_as(d).is_some()) {
                // the strips whose length the controller cannot tell are told theirs before anything is shown on them
                let id = device.info().id.clone();
                let was = known_as(&device);
                if let Some(old) = &was {
                    tracing::info!(device = %id, was = %old, "found by an id it used to have: the layout will use the new one from now on");
                    renames.lock().unwrap().push((old.clone(), id.clone()));
                    renamed.push(old.clone());
                }
                let told = sizes.get(&id).or_else(|| was.as_ref().and_then(|o| sizes.get(o))).cloned().unwrap_or_default();
                for (channel, leds) in &told {
                    if let Err(e) = device.resize(*channel, *leds).await {
                        tracing::warn!(device = %id, channel, leds, "could not set the length of the strip: {e}");
                    }
                }
                applied.lock().unwrap().insert(id, told);
                let f = rgb::Fixture::spawn(device, config.clone());
                statuses.lock().unwrap().insert(f.id().to_string(), f.status());
                connected.lock().unwrap().insert(f.id().to_string());
                engine.add_fixture(f, 1.0);
                got += 1;
            }
            let missing_now: Vec<&String> = wanted.iter().filter(|w| !connected.lock().unwrap().contains(*w) && !renamed.contains(*w)).collect();
            missing.lock().unwrap().extend(missing_now.iter().map(|s| (*s).clone()));
            let missing = missing_now;
            *status.lock().unwrap() = if missing.is_empty() {
                format!("Running: {got} device{} connected.", if got == 1 { "" } else { "s" })
            } else {
                format!("Running. Not found: {}.", missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))
            };
            stale.store(true, Ordering::Relaxed);
        });
    }

    /// What every LED showed in the last frame, by `(device id, zone name)`.
    pub fn colours(&self) -> Colours {
        self.engine.colours()
    }

    /// Devices found under another id than the layout has, as `(the layout's id, the device's own)`, since the last call. The caller is to
    /// call the device by its own id in the layout from now on ([`canvas::Canvas::rename_fixture`], [`crate::layers::Layers::rename_fixture`]):
    /// the old id is one that will not be found next time.
    pub fn take_renames(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.renames.lock().unwrap())
    }

    pub fn connected_count(&self) -> usize {
        self.connected.lock().unwrap().len()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        // the frame clock may be in the middle of a wait for the thread that is dropping us: let go of it from another thread
        if let Some(frames) = self.frames.take() {
            std::thread::spawn(move || drop(frames));
        }
        if let Some(r) = self.runtime.take() {
            r.shutdown_background();
        }
    }
}

/// Editor-only stand-ins have no hardware behind them: the virtual devices, and groups (which are made of other devices' LEDs).
pub fn is_virtual(fixture: &str) -> bool {
    fixture.starts_with("virtual:") || fixture.starts_with("group:")
}

/// The devices to look for: what the user configured, plus the scan backends from the settings.
pub fn device_config(scan: &crate::settings::ScanSettings, remote: &crate::settings::RemoteControlSettings) -> Devices {
    let mut devices = Config::default_path().ok().and_then(|p| Config::load(&p).ok()).map(|c| c.devices).unwrap_or_default();
    scan.apply(&mut devices);
    // the computers this one controls: the ones listed in Settings > Remote Control that are switched on, and those that announce themselves
    for c in remote.computers.iter().filter(|c| c.enabled && !c.host.trim().is_empty()) {
        let entry = config::RemoteEntry { host: c.host.trim().to_string(), port: Some(c.port), name: Some(c.name.clone()).filter(|n| !n.is_empty()), token: Some(c.token.clone()).filter(|t| !t.is_empty()) };
        if !devices.remote.iter().any(|e| e.host == entry.host && e.port == entry.port) {
            devices.remote.push(entry);
        }
    }
    devices.remote_auto = remote.find_on_network;
    if remote.find_on_network && !remote.find_token.is_empty() {
        devices.remote_token = Some(remote.find_token.clone());
    }
    devices
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgb::Color;
    use crate::layers::EditorLayer;
    use canvas::{Object, Zone, ZoneLayout};
    use effects::EffectSpec;

    fn canvas_with(fixture: &str) -> Canvas {
        let mut c = Canvas::new();
        let mut o = Object::new("strip", fixture);
        o.zones.push(Zone::new("main", 0, 0, ZoneLayout::Line { count: 5, length: 4.0 }));
        c.place(o);
        c
    }

    /// Waits (the engine works in the background) until `ok` holds of the first LED of the test zone, or fails after a few seconds.
    fn eventually(live: &Live, what: &str, ok: impl Fn(Color) -> bool) -> Color {
        let key = ("virtual:strip:1".to_string(), "main".to_string());
        let mut last = None;
        for _ in 0..100 {
            if let Some(c) = live.colours().get(&key).and_then(|l| l.first().copied()) {
                last = Some(c);
                if ok(c) {
                    return c;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{what}: last seen {last:?}");
    }

    #[test]
    fn the_strips_whose_length_is_the_users_are_listed_by_device_and_channel() {
        let mut c = Canvas::new();
        let mut o = Object::new("board", "hid:aura");
        let mut header = Zone::new("ARGB header 1", 1, 0, ZoneLayout::Line { count: 144, length: 143.0 });
        header.resizable = true;
        o.zones.push(Zone::new("Onboard", 0, 0, ZoneLayout::Line { count: 8, length: 7.0 }));
        o.zones.push(header);
        c.place(o);
        c.place({
            let mut o = Object::new("strip", "nightdriver:x");
            o.zones.push(Zone::new("main", 0, 0, ZoneLayout::Line { count: 30, length: 29.0 }));
            o
        });
        let sizes = user_sizes(&c);
        assert_eq!(sizes.get("hid:aura"), Some(&vec![(1, 144)]));
        assert!(!sizes.contains_key("nightdriver:x"));
    }

    /// A device on a computer that allows Remote Control, remembering what it was shown.
    struct Lamp {
        info: rgb::DeviceInfo,
        shown: Arc<Mutex<usize>>,
    }

    #[async_trait::async_trait]
    impl rgb::Device for Lamp {
        fn info(&self) -> &rgb::DeviceInfo {
            &self.info
        }
        async fn submit(&mut self, _: &rgb::Submission) -> rgb::Result<()> {
            *self.shown.lock().unwrap() += 1;
            Ok(())
        }
    }

    fn lamp() -> (Box<dyn rgb::Device>, Arc<Mutex<usize>>) {
        let shown = Arc::new(Mutex::new(0));
        let info = rgb::DeviceInfo::new("strip", "Strip", "fake", vec![rgb::ChannelDesc::new("main", rgb::Shape::strip(5))]);
        (Box::new(Lamp { info, shown: shown.clone() }), shown)
    }

    fn lend(rt: &tokio::runtime::Runtime, port: u16) -> (backends::remote::Slave, Arc<Mutex<usize>>) {
        let (device, shown) = lamp();
        let mut cfg = backends::remote::SlaveConfig::new("pc");
        cfg.bind = ([127, 0, 0, 1], port).into();
        cfg.advertise = false;
        (rt.block_on(backends::remote::Slave::start(vec![device], cfg)).unwrap(), shown)
    }

    fn controlling(port: u16) -> Devices {
        Devices { remote: vec![config::RemoteEntry { host: "127.0.0.1".into(), port: Some(port), name: None, token: None }], ..Default::default() }
    }

    fn remote_canvas() -> Canvas {
        let mut c = Canvas::new();
        let mut o = Object::new("strip", "remote:pc:strip");
        o.zones.push(Zone::new("main", 0, 0, ZoneLayout::Line { count: 5, length: 4.0 }));
        c.place(o);
        c
    }

    fn wait(what: &str, mut ok: impl FnMut() -> bool) {
        for _ in 0..400 {
            if ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{what}");
    }

    #[test]
    fn a_light_found_by_an_id_it_used_to_have_is_renamed_in_the_layout_and_in_the_layers() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        // the computer that lends it now calls it "strip-v2", and remembers it was "strip"
        let shown = Arc::new(Mutex::new(0));
        let info = rgb::DeviceInfo::new("strip-v2", "Strip", "fake", vec![rgb::ChannelDesc::new("main", rgb::Shape::strip(5))]).with_aliases(["strip".to_string()]);
        let mut cfg = backends::remote::SlaveConfig::new("pc");
        cfg.bind = ([127, 0, 0, 1], 0).into();
        cfg.advertise = false;
        let slave = rt.block_on(backends::remote::Slave::start(vec![Box::new(Lamp { info, shown: shown.clone() })], cfg)).unwrap();
        let port = slave.local_addr().port();
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &Default::default(), controlling(port), Duration::from_millis(300), &[], None).unwrap();
        // a layout saved before: the light is "remote:pc:strip", and one layer covers just it
        let (mut layers, mut canvas) = (Layers::default(), remote_canvas());
        let mut layer = EditorLayer::new("base", EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0)));
        layer.targets = vec![crate::layers::ZoneKey::new("remote:pc:strip", "main")];
        layers.add(layer);
        let mut renames = Vec::new();
        wait("it is found by the old id", || {
            live.sync(&canvas, &layers);
            renames.extend(live.take_renames());
            !renames.is_empty()
        });
        assert_eq!(renames, vec![("remote:pc:strip".to_string(), "remote:pc:strip-v2".to_string())]);
        // what the editor does with it
        for (old, new) in &renames {
            assert!(canvas.rename_fixture(old, new));
            layers.rename_fixture(old, new);
        }
        assert_eq!(canvas.objects[0].fixture, "remote:pc:strip-v2");
        assert_eq!(layers.list[0].targets[0].fixture, "remote:pc:strip-v2");
        // and the light is driven, under the new id, with nothing missing
        let key = ("remote:pc:strip-v2".to_string(), "main".to_string());
        wait("the renamed light shows red", || {
            live.sync(&canvas, &layers);
            live.colours().get(&key).is_some_and(|l| l.first().is_some_and(|c| c.r > 0.5)) && *shown.lock().unwrap() > 0
        });
        assert!(live.take_renames().is_empty(), "it is only said once");
        drop(slave);
    }

    #[test]
    fn a_computer_that_goes_away_keeps_its_lights_in_the_layout_costs_nothing_and_comes_back() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let (slave, shown) = lend(&rt, 0);
        let port = slave.local_addr().port();
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &Default::default(), controlling(port), Duration::from_millis(300), &[], None).unwrap();
        let (mut layers, canvas) = (Layers::default(), remote_canvas());
        layers.add(EditorLayer::new("base", EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0))));
        let key = ("remote:pc:strip".to_string(), "main".to_string());
        // it is there: its lights are computed and shown on it
        wait("the remote strip shows red", || {
            live.sync(&canvas, &layers);
            live.colours().get(&key).is_some_and(|l| l.first().is_some_and(|c| c.r > 0.5)) && *shown.lock().unwrap() > 0
        });
        assert!(live.offline().is_empty());
        // it goes away
        drop(slave);
        wait("it is noticed to be away", || {
            live.sync(&canvas, &layers);
            live.offline().contains("remote:pc:strip")
        });
        wait("nothing is computed for it", || {
            live.sync(&canvas, &layers);
            !live.colours().contains_key(&key)
        });
        assert_eq!(canvas.objects.len(), 1, "and it is still in the layout");
        // it comes back, on the same address
        let (_again, shown_again) = lend(&rt, port);
        wait("it is back and shown red again", || {
            live.sync(&canvas, &layers);
            live.colours().get(&key).is_some_and(|l| l.first().is_some_and(|c| c.r > 0.5)) && *shown_again.lock().unwrap() > 0
        });
        assert!(live.offline().is_empty());
    }

    #[test]
    fn a_computer_that_is_off_when_the_lights_start_is_looked_for_again() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        // a free port, and nothing on it yet
        let port = {
            let (s, _) = lend(&rt, 0);
            s.local_addr().port()
        };
        std::thread::sleep(Duration::from_millis(300));
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &Default::default(), controlling(port), Duration::from_millis(300), &[], None).unwrap();
        let (mut layers, canvas) = (Layers::default(), remote_canvas());
        layers.add(EditorLayer::new("base", EffectSpec::new("solid").color("color", Color::new(0.0, 1.0, 0.0))));
        let key = ("remote:pc:strip".to_string(), "main".to_string());
        wait("it is known to be away", || {
            live.sync(&canvas, &layers);
            live.offline().contains("remote:pc:strip")
        });
        assert!(live.colours().get(&key).is_none());
        let (_slave, shown) = lend(&rt, port);
        wait("it is found when it turns up, and shown green", || {
            live.sync(&canvas, &layers);
            live.colours().get(&key).is_some_and(|l| l.first().is_some_and(|c| c.g > 0.5)) && *shown.lock().unwrap() > 0
        });
    }

    #[test]
    fn only_devices_of_other_computers_can_be_away() {
        let mut c = remote_canvas();
        let mut local = Object::new("strip", "nightdriver:1.2.3.4");
        local.zones.push(Zone::new("main", 0, 0, ZoneLayout::Line { count: 3, length: 2.0 }));
        c.place(local);
        let away = away_devices(&c, &HashSet::new(), &Default::default());
        assert_eq!(away.into_iter().collect::<Vec<_>>(), vec!["remote:pc:strip".to_string()], "a NightDriver that is not connected is not 'away': it is the user's to see");
    }

    #[test]
    fn a_virtual_device_is_previewed_with_its_layers_and_connects_to_nothing() {
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &Default::default(), Devices::default(), Duration::from_millis(200), &[], None).unwrap();
        let mut layers = Layers::default();
        layers.add(EditorLayer::new("base", EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0))));
        live.sync(&canvas_with("virtual:strip:1"), &layers);
        eventually(&live, "red", |c| c.r > 0.5);
        let colours = live.colours();
        let leds = colours.get(&("virtual:strip:1".to_string(), "main".to_string())).expect("the zone is previewed");
        assert_eq!(leds.len(), 5);
        assert!(leds.iter().all(|c| c.r > 0.5 && c.g < 0.1), "{leds:?}");
        assert_eq!(live.connected_count(), 0);
        assert!(live.connecting.is_empty());
    }

    #[test]
    fn sound_from_the_chosen_sources_reaches_the_sound_effects() {
        // a slave that plays a tone, standing in for another computer's sound
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let mut cfg = backends::remote::SlaveConfig::new("tone");
        cfg.bind = ([127, 0, 0, 1], 0).into();
        cfg.advertise = false;
        let slave = rt.block_on(backends::remote::Slave::start(vec![], cfg)).unwrap();
        let sound = crate::settings::SoundSettings { sources: vec![format!("127.0.0.1:{}={}", slave.local_addr().port(), backends::remote::server::TEST_TONE)], ..Default::default() };
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &sound, Devices::default(), Duration::from_millis(200), &[], None).unwrap();
        let mut layers = Layers::default();
        layers.add(EditorLayer::new("meter", EffectSpec::new("vu_meter")));
        live.sync(&canvas_with("virtual:strip:1"), &layers);
        let lit = eventually(&live, "the meter fills with the tone's loudness", |c| c.g > 0.3 || c.r > 0.3);
        assert!(lit.g + lit.r > 0.3);
    }

    #[test]
    fn sound_is_only_listened_to_while_a_sound_effect_could_change_a_light() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let mut cfg = backends::remote::SlaveConfig::new("tone");
        cfg.bind = ([127, 0, 0, 1], 0).into();
        cfg.advertise = false;
        let slave = rt.block_on(backends::remote::Slave::start(vec![], cfg)).unwrap();
        let sound = crate::settings::SoundSettings { sources: vec![format!("127.0.0.1:{}={}", slave.local_addr().port(), backends::remote::server::TEST_TONE)], ..Default::default() };
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &sound, Devices::default(), Duration::from_millis(200), &[], None).unwrap();
        let canvas = canvas_with("virtual:strip:1");
        // layers that do not react to sound, and a sound layer that is switched off: the other computer is not asked to listen
        let mut layers = Layers::default();
        layers.add(EditorLayer::new("plain", EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0))));
        let mut meter = EditorLayer::new("meter", EffectSpec::new("vu_meter"));
        meter.visible = false;
        layers.add(meter);
        live.sync(&canvas, &layers);
        std::thread::sleep(Duration::from_millis(1800));
        assert_eq!(slave.state().masters, 0, "nothing needs sound: nobody was asked for any");
        // the sound layer is switched on: now it is asked for
        layers.list[1].visible = true;
        wait("the other computer is asked to listen", || {
            live.sync(&canvas, &layers);
            slave.state().masters > 0
        });
        // and off again: it stops being asked, after a few seconds
        layers.list[1].visible = false;
        wait("the other computer is let go", || {
            live.sync(&canvas, &layers);
            slave.state().masters == 0
        });
    }

    #[test]
    fn a_sound_layer_with_an_ease_that_has_heard_nothing_yet_is_given_the_sound_and_comes_in() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let mut cfg = backends::remote::SlaveConfig::new("tone");
        cfg.bind = ([127, 0, 0, 1], 0).into();
        cfg.advertise = false;
        let slave = rt.block_on(backends::remote::Slave::start(vec![], cfg)).unwrap();
        let sound = crate::settings::SoundSettings { sources: vec![format!("127.0.0.1:{}={}", slave.local_addr().port(), backends::remote::server::TEST_TONE)], ..Default::default() };
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &sound, Devices::default(), Duration::from_millis(200), &[], None).unwrap();
        // on from the start, easing in over a second, a meter that starts at nothing because it has heard nothing
        let mut layers = Layers::default();
        let mut meter = EditorLayer::new("meter", EffectSpec::new("vu_meter"));
        meter.ease_secs = 1.0;
        layers.add(meter);
        live.sync(&canvas_with("virtual:strip:1"), &layers);
        let lit = eventually(&live, "the meter comes in with the tone", |c| c.g > 0.3 || c.r > 0.3);
        assert!(lit.g + lit.r > 0.3);
        assert!(slave.state().masters > 0, "the other computer was asked to listen");
    }

    #[test]
    fn without_sources_the_sound_effects_stay_dark() {
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &Default::default(), Devices::default(), Duration::from_millis(200), &[], None).unwrap();
        let mut layers = Layers::default();
        layers.add(EditorLayer::new("meter", EffectSpec::new("vu_meter")));
        live.sync(&canvas_with("virtual:strip:1"), &layers);
        let key = ("virtual:strip:1".to_string(), "main".to_string());
        // wait until the first frames are drawn, then give silence a moment to show itself
        for _ in 0..100 {
            if live.colours().get(&key).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(300));
        // the meter fills from the first LED with the loudness: silence leaves the rest dark
        let c = live.colours().get(&key).and_then(|l| l.last().copied()).expect("drawn");
        assert!(c.r < 0.05 && c.g < 0.05 && c.b < 0.05, "{c:?}");
    }

    #[test]
    fn an_effect_registered_while_running_is_used_and_a_broken_one_is_refused() {
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &Default::default(), Devices::default(), Duration::from_millis(200), &[], None).unwrap();
        let canvas = canvas_with("virtual:strip:1");
        let mut layers = Layers::default();
        layers.add(EditorLayer::new("mine", EffectSpec::new("mine")));
        live.sync(&canvas, &layers);
        live.register("mine", "float4 effect(Sample s) { return float4(0, 1, 0, 1); }");
        eventually(&live, "green", |c| c.g > 0.5);
        assert!(live.take_errors().is_empty());
        live.register("mine", "float4 effect(Sample s) { return nope; }");
        let mut errors = Vec::new();
        for _ in 0..100 {
            errors = live.take_errors();
            if !errors.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(errors.len() == 1 && errors[0].contains("nope"), "{errors:?}");
        eventually(&live, "the working version keeps running", |c| c.g > 0.5);
        live.set_pointer(Some([1.0, 2.0]), true);
        assert_eq!(live.runtime_name(), "cpu");
    }

    #[test]
    fn changing_a_layer_reaches_the_lights() {
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &Default::default(), Devices::default(), Duration::from_millis(200), &[], None).unwrap();
        let canvas = canvas_with("virtual:strip:1");
        let mut layers = Layers::default();
        layers.add(EditorLayer::new("base", EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0))));
        live.sync(&canvas, &layers);
        eventually(&live, "red first", |c| c.r > 0.5);
        layers.list[0].effect = EffectSpec::new("solid").color("color", Color::new(0.0, 0.0, 1.0));
        live.sync(&canvas, &layers);
        let led = eventually(&live, "then blue", |c| c.b > 0.5);
        assert!(led.r < 0.1, "{led:?}");
    }

    #[test]
    fn the_devices_behind_a_groups_leds_are_wanted_and_the_group_itself_is_not() {
        use canvas::{Group, GroupShape, LedRef};
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &Default::default(), Devices::default(), Duration::from_millis(200), &[], None).unwrap();
        let mut c = Canvas::new();
        let led = |f: &str, p: usize| LedRef { fixture: f.into(), channel: 0, pixel: p, at: [0.0, 0.0] };
        let group = Group { members: vec![led("nightdriver:203.0.113.9:49152", 0), led("nightdriver:203.0.113.9:49152", 1)], shape: GroupShape::Strip { spacing: 1.0 } };
        let mut z = Zone::new("group", 0, 0, group.layout());
        z.group = Some(group);
        let mut o = Object::new("Group 1", "group:1");
        o.zones.push(z);
        c.place(o);
        live.sync(&c, &Layers::default());
        for _ in 0..50 {
            if live.status().contains("Not found") {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let status = live.status();
        assert!(status.contains("Not found: nightdriver:203.0.113.9:49152"), "{status}");
        assert!(!status.contains("group:1"), "a group is not a device to look for: {status}");
    }

    #[test]
    fn a_device_that_is_not_there_is_reported_not_fatal() {
        let mut live = Live::start(&crate::settings::LiveSettings { runtime: config::RuntimeChoice::Cpu, ..Default::default() }, &Default::default(), Devices::default(), Duration::from_millis(200), &[], None).unwrap();
        live.sync(&canvas_with("nightdriver:203.0.113.1:49152"), &Layers::default());
        for _ in 0..50 {
            if live.status().contains("Not found") {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(live.status().contains("Not found: nightdriver:203.0.113.1:49152"), "{}", live.status());
    }
}
