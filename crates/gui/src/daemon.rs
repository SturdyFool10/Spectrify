//! The daemon: Spectrify with no window (`spectrify-gui --daemon`), for a computer that is only there to carry lights.
//!
//! It reads the same files the editor does (`gui.json` for the settings, `workspace.json` for the layout and its layers) and does two jobs.
//!
//! * **Listening.** It lists this computer's lights to the computers that control it (Remote Control, with the name, port and token from the
//!   settings) and shows what they send. It starts doing this when it starts, whatever is or is not connected.
//! * **Running alone.** When no computer has told a light anything for `daemon.run_alone_after_secs`, it runs the layers on the lights itself, the
//!   way the editor's Run does. The moment a computer takes control again it stops and hands the lights over, and it takes them back after the same
//!   wait once that computer is gone.
//!
//! The effects run on the GPU or the CPU as `live.runtime` says, with no window: the GPU is a compute device of its own.

use crate::live::{self, Live};
use crate::settings::Settings;
use crate::workspace::Workspace;
use canvas::Canvas;
use config::Devices;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tracing::{info, warn};

/// What the daemon is doing for the lights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Just started: listening, and counting the wait.
    Listening,
    /// A computer is in control, or none has been for less than the wait: the lights are theirs.
    Controlled,
    /// No computer has told the lights anything for the wait: the layers run here.
    Alone,
}

type Lend = Box<dyn FnMut(&Settings) -> Vec<Box<dyn rgb::Device>> + Send>;

pub struct Daemon {
    settings_path: PathBuf,
    workspace_path: PathBuf,
    pub settings: Settings,
    canvas: Canvas,
    layers: crate::layers::Layers,
    tokio: tokio::runtime::Runtime,
    gpus: Vec<crate::gpu::Gpu>,
    gpu_device: Option<(Option<String>, sturdy::compute::ComputeDevice)>,
    slave: Option<backends::remote::Slave>,
    slave_retry: Instant,
    live: Option<Live>,
    alone_retry: Instant,
    library: crate::shaders::Library,
    lib_seen: u64,
    mode: Mode,
    commands_seen: u64,
    files: (Option<(SystemTime, u64)>, Option<(SystemTime, u64)>),
    files_checked: Instant,
    /// Where the devices to run come from (the settings' scan and the configuration), and the lights to lend: replaceable, so it can be tried with none.
    devices_for: fn(&Settings) -> Devices,
    lend: Lend,
    /// Whether the lights to lend are looked for again now and then (not when they are made up for a test).
    rescan: bool,
    status: String,
}

fn stamp(path: &std::path::Path) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok()?, m.len()))
}

fn real_devices(s: &Settings) -> Devices {
    live::device_config(&s.scan, &s.remote_control)
}

impl Daemon {
    /// A daemon for the settings at `settings_path` and the layout at `workspace_path`. `gpus` is what this machine has (empty runs on the CPU).
    pub fn new(settings_path: PathBuf, workspace_path: PathBuf, gpus: Vec<crate::gpu::Gpu>) -> anyhow::Result<Daemon> {
        let (mut settings, note) = Settings::load(&settings_path);
        if let Some(n) = note {
            warn!("{n}");
        }
        // the id the other computers know this one by is made once and kept, so the settings are saved if it had to be made
        let own_name = if settings.remote_control.name.trim().is_empty() { computer_name() } else { settings.remote_control.name.trim().to_string() };
        if settings.remote_control.ensure_id(&own_name) && settings_path.exists() {
            if let Err(e) = settings.save(&settings_path) {
                warn!("could not save the computer's id in {}: {e}", settings_path.display());
            }
        }
        let tokio = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).build()?;
        let library = crate::shaders::Library::new(crate::app::shaders_dir(&settings));
        let mut d = Daemon {
            settings_path: settings_path.clone(),
            workspace_path: workspace_path.clone(),
            settings,
            canvas: Canvas::new(),
            layers: Default::default(),
            tokio,
            gpus,
            gpu_device: None,
            slave: None,
            slave_retry: Instant::now(),
            live: None,
            alone_retry: Instant::now(),
            library,
            lib_seen: u64::MAX,
            mode: Mode::Listening,
            commands_seen: 0,
            files: (stamp(&settings_path), stamp(&workspace_path)),
            files_checked: Instant::now(),
            devices_for: real_devices,
            lend: Box::new(|_| Vec::new()),
            rescan: true,
            status: String::new(),
        };
        d.lend = {
            let handle = d.tokio.handle().clone();
            Box::new(move |s: &Settings| handle.block_on(scan_lights(s.clone())))
        };
        d.load_layout();
        Ok(d)
    }

    /// For trying it: the devices to run and the lights to lend come from these instead of the settings' scan and the configuration.
    pub fn with_devices(mut self, devices_for: fn(&Settings) -> Devices, lend: impl FnMut(&Settings) -> Vec<Box<dyn rgb::Device>> + Send + 'static) -> Daemon {
        self.devices_for = devices_for;
        self.lend = Box::new(lend);
        self.rescan = false;
        self
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The effects' own engine, while the layers run here.
    pub fn live(&self) -> Option<&Live> {
        self.live.as_ref()
    }

    /// Where the lend-and-listen side is, while it is up.
    pub fn listening_on(&self) -> Option<std::net::SocketAddr> {
        self.slave.as_ref().map(|s| s.local_addr())
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    /// Writes the layout (what the editor saved, with this daemon's canvas and layers in it) back, after a device was renamed in it.
    fn write_layout(&mut self) {
        let saved = Workspace::load(&self.workspace_path).and_then(|mut w| {
            w.editor.canvas = self.canvas.clone();
            w.layers = self.layers.clone();
            w.save(&self.workspace_path)
        });
        match saved {
            // what was just written is not a change to read again
            Ok(()) => self.files.1 = stamp(&self.workspace_path),
            Err(e) => warn!("could not save the new device ids in {}: {e}", self.workspace_path.display()),
        }
    }

    fn load_layout(&mut self) {
        match Workspace::load(&self.workspace_path) {
            Ok(w) => {
                self.canvas = w.editor.canvas;
                self.layers = w.layers;
            }
            Err(e) => {
                if self.workspace_path.exists() {
                    warn!("{}: {e}; keeping the layout it had", self.workspace_path.display());
                } else {
                    info!("no layout saved yet ({}): nothing to run until the editor saves one", self.workspace_path.display());
                }
            }
        }
    }

    /// Reads `gui.json` and the layout again if either changed (`daemon.follow_files`), and applies what changed without a restart.
    fn follow_files(&mut self) {
        if !self.settings.daemon.follow_files || self.files_checked.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.files_checked = Instant::now();
        let now = (stamp(&self.settings_path), stamp(&self.workspace_path));
        if now.1 != self.files.1 {
            self.files.1 = now.1;
            self.load_layout();
            info!("the layout changed: read again");
        }
        if now.0 != self.files.0 {
            self.files.0 = now.0;
            let (loaded, note) = Settings::load(&self.settings_path);
            match note {
                Some(n) => warn!("{n}"),
                None => self.use_settings(loaded),
            }
        }
    }

    /// New settings: what they changed is rebuilt (the listener, the lights), the rest is left alone.
    pub fn use_settings(&mut self, new: Settings) {
        if new == self.settings {
            return;
        }
        let old = std::mem::replace(&mut self.settings, new);
        let lent = |s: &Settings| {
            let r = &s.remote_control;
            (s.daemon.listen_for_control, r.name.clone(), r.port, r.token.clone(), r.advertise, r.audio, s.scan.clone())
        };
        if lent(&old) != lent(&self.settings) {
            self.slave = None;
            self.slave_retry = Instant::now();
        }
        let runs = |s: &Settings| (s.live.clone(), s.sound.clone(), s.scan.clone(), s.remote_control.computers.clone(), s.remote_control.find_on_network, s.remote_control.find_token.clone());
        if runs(&old) != runs(&self.settings) && self.live.is_some() {
            info!("settings changed: the lights are set up again");
            self.stop_alone();
        }
        if old.shaders != self.settings.shaders {
            self.library.set_dir(crate::app::shaders_dir(&self.settings));
        }
        if old.startup != self.settings.startup {
            self.status = crate::startup::apply(&self.settings.startup).unwrap_or_else(|e| e);
            info!("{}", self.status);
        }
        info!("settings applied");
    }

    fn start_listening(&mut self) {
        if self.slave.is_some() || !self.settings.daemon.listen_for_control || self.slave_retry > Instant::now() {
            return;
        }
        let s = self.settings.remote_control.clone();
        let found = (self.lend)(&self.settings);
        let mut config = backends::remote::SlaveConfig::new(if s.name.trim().is_empty() { computer_name() } else { s.name.trim().to_string() });
        if !s.id.trim().is_empty() {
            config.id = s.id.trim().to_string();
        }
        config.bind = ([0, 0, 0, 0], s.port).into();
        config.token = Some(s.token.clone()).filter(|t| !t.is_empty());
        config.advertise = s.advertise;
        config.allow_audio = s.audio;
        let lights = found.len();
        let (rescan, settings) = (self.rescan, self.settings.clone());
        let started = self.tokio.block_on(async move {
            let slave = backends::remote::Slave::start(found, config).await?;
            // what was not there yet when this looked (a graphics card OpenRGB finds a minute after it starts, a bus that is not ready) is lent when it is
            if rescan {
                slave.keep_looking(Duration::from_secs(5), Duration::from_secs(60), move || scan_lights(settings.clone()));
            }
            Ok::<_, std::io::Error>(slave)
        });
        match started {
            Ok(slave) => {
                info!(port = slave.local_addr().port(), lights, "daemon: listening for a computer to take control");
                self.commands_seen = slave.state().commands;
                self.slave = Some(slave);
            }
            Err(e) => {
                warn!("daemon: could not listen on port {}: {e}; trying again in 10 s", s.port);
                self.slave_retry = Instant::now() + Duration::from_secs(10);
            }
        }
    }

    /// The effects' runtime, from `live.runtime` and the GPU chosen for them: a compute device (no window) when it comes to the GPU.
    fn effects_runtime(&mut self) -> Option<Box<dyn effects::Runtime>> {
        let chosen = crate::gpu::effects_gpu(&self.gpus, &self.settings.live.gpu).cloned();
        let resolved = crate::gpu::resolve(self.settings.live.runtime, chosen.as_ref(), !self.gpus.is_empty());
        info!("daemon: effects on the {}", resolved.reason);
        if !resolved.gpu {
            return None;
        }
        let adapter = chosen.map(|g| g.stable_id);
        if self.gpu_device.as_ref().is_some_and(|(a, _)| *a != adapter) {
            self.gpu_device = None;
        }
        if self.gpu_device.is_none() {
            match sturdy::compute::ComputeDevice::open(&sturdy::compute::ComputeRequest { adapter: adapter.clone() }) {
                Ok(d) => {
                    info!(gpu = d.name(), queued = d.is_queued(), "daemon: compute device for the effects");
                    self.gpu_device = Some((adapter, d));
                }
                Err(e) => {
                    warn!("daemon: no GPU device for the effects ({e}); using the CPU");
                    return None;
                }
            }
        }
        self.gpu_device.as_ref().map(|(_, d)| Box::new(runtime_gpu::device::DeviceRuntime::new(d.clone())) as Box<dyn effects::Runtime>)
    }

    fn start_alone(&mut self) {
        if self.live.is_some() || self.alone_retry > Instant::now() {
            return;
        }
        let gpu = self.effects_runtime();
        let mut live_settings = self.settings.live.clone();
        if gpu.is_none() && live_settings.runtime != config::RuntimeChoice::Cpu {
            live_settings.runtime = config::RuntimeChoice::Cpu;
        }
        let devices = (self.devices_for)(&self.settings);
        let timeout = Duration::from_secs_f32(self.settings.scan.timeout_secs.max(0.1));
        match Live::start(&live_settings, &self.settings.sound, devices, timeout, &[], gpu) {
            Ok(l) => {
                info!("daemon: no computer is in control: running the layers on the lights here");
                self.live = Some(l);
                // the engine does not know the user's shaders yet
                self.library.refresh();
                self.library.watch(Duration::from_secs_f32(self.settings.shaders.watch_secs.max(0.1)));
                self.lib_seen = u64::MAX;
            }
            Err(e) => {
                warn!("daemon: could not run the layers: {e}; trying again in 10 s");
                self.alone_retry = Instant::now() + Duration::from_secs(10);
            }
        }
    }

    fn stop_alone(&mut self) {
        if self.live.take().is_some() {
            info!("daemon: layers stopped here");
        }
    }

    /// One look at what is going on, then whatever it calls for. Call it a few times a second.
    pub fn tick(&mut self) {
        self.follow_files();
        self.start_listening();
        let alone_after = self.settings.daemon.run_alone_after_secs.max(0.0);
        let listening = self.slave.is_some();
        let (idle, commands) = match &self.slave {
            Some(s) => {
                let st = s.state();
                (st.idle, st.commands)
            }
            None => (Duration::MAX, self.commands_seen),
        };
        // a computer told a light something: the lights are its, from now
        let commanded = commands != self.commands_seen;
        self.commands_seen = commands;
        if commanded && self.live.is_some() {
            info!("daemon: a computer took control: the lights are handed over");
            self.stop_alone();
        }
        let want_alone = if listening { alone_after > 0.0 && idle >= Duration::from_secs_f32(alone_after) } else { true };
        if want_alone {
            self.start_alone();
        }
        self.mode = if self.live.is_some() {
            Mode::Alone
        } else if commands > 0 {
            Mode::Controlled
        } else {
            Mode::Listening
        };
        let mut renamed = false;
        if let Some(live) = &mut self.live {
            live.sync(&self.canvas, &self.layers);
            // a device found by an id it used to have: the layout takes the one it has now, which is the one that will be found again
            for (old, new) in live.take_renames() {
                info!("daemon: {old} is now {new}");
                self.canvas.rename_fixture(&old, &new);
                self.layers.rename_fixture(&old, &new);
                renamed = true;
            }
            for e in live.take_errors() {
                warn!("daemon: a shader could not be loaded: {e}");
            }
            let version = self.library.version();
            if version != self.lib_seen {
                self.lib_seen = version;
                for e in self.library.snapshot().effects {
                    if let Ok(p) = &e.program {
                        live.register(&e.id, &p.source);
                    }
                }
            }
        }
        if renamed {
            self.write_layout();
        }
        self.status = match (self.mode, listening) {
            (Mode::Alone, true) => format!("running the layers here; listening on port {}", self.settings.remote_control.port),
            (Mode::Alone, false) => "running the layers here".into(),
            (Mode::Controlled, _) => "a computer is in control".into(),
            (Mode::Listening, _) => format!("listening on port {}, waiting for a computer to take control", self.settings.remote_control.port),
        };
    }

    /// Runs until `stop` is set: a look every quarter second.
    pub fn run(&mut self, stop: &AtomicBool) {
        while !stop.load(Ordering::Relaxed) {
            self.tick();
            std::thread::sleep(Duration::from_millis(250));
        }
        info!("daemon: stopping");
        self.stop_alone();
        self.slave = None;
    }
}

/// The lights on this computer, to lend to another that controls it.
async fn scan_lights(s: Settings) -> Vec<Box<dyn rgb::Device>> {
    let mut devices = live::device_config(&s.scan, &s.remote_control);
    devices.remote.clear();
    devices.remote_auto = false;
    let timeout = Duration::from_secs_f32(s.scan.timeout_secs.max(0.1));
    registry::build(&crate::add_device::with_saved(devices)).devices(timeout).await
}

/// What this computer calls itself on the network.
fn computer_name() -> String {
    std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")).ok().filter(|n| !n.is_empty()).or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|n| n.trim().to_string()).filter(|n| !n.is_empty())).unwrap_or_else(|| "Spectrify".into())
}

/// Sets `stop` on Ctrl+C and on SIGTERM (what a service manager sends).
fn stop_on_signals(stop: Arc<AtomicBool>) {
    std::thread::Builder::new()
        .name("spectrify-signals".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            rt.block_on(async move {
                #[cfg(unix)]
                {
                    use tokio::signal::unix::{signal, SignalKind};
                    if let Ok(mut term) = signal(SignalKind::terminate()) {
                        tokio::select! {
                            _ = tokio::signal::ctrl_c() => {}
                            _ = term.recv() => {}
                        }
                    } else {
                        let _ = tokio::signal::ctrl_c().await;
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = tokio::signal::ctrl_c().await;
                }
                stop.store(true, Ordering::Relaxed);
            });
        })
        .ok();
}

/// `spectrify-gui --daemon`: runs until it is told to stop. Its exit code is for the shell or the service manager.
pub fn run_daemon() -> std::process::ExitCode {
    let gpus = crate::gpu::installed();
    let mut daemon = match Daemon::new(Settings::path(), crate::app::workspace_path(), gpus) {
        Ok(d) => d,
        Err(e) => {
            tracing::error!("daemon: could not start: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    // the start-up entry is put right if the program was moved since it was written
    if daemon.settings.startup.launch_at_login && !crate::startup::is_current(&daemon.settings.startup) {
        match crate::startup::apply(&daemon.settings.startup) {
            Ok(said) => info!("{said}"),
            Err(e) => warn!("{e}"),
        }
    }
    info!("daemon: started (settings {}, layout {})", Settings::path().display(), crate::app::workspace_path().display());
    let stop = Arc::new(AtomicBool::new(false));
    stop_on_signals(stop.clone());
    daemon.run(&stop);
    std::process::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers::EditorLayer;
    use canvas::{Object, Zone, ZoneLayout};
    use effects::EffectSpec;
    use rgb::Color;
    use std::sync::Mutex;

    /// A light on this computer: remembers that it was shown something.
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

    fn lamp() -> Vec<Box<dyn rgb::Device>> {
        let info = rgb::DeviceInfo::new("strip", "Strip", "fake", vec![rgb::ChannelDesc::new("main", rgb::Shape::strip(5))]);
        vec![Box::new(Lamp { info, shown: Arc::default() })]
    }

    fn no_devices(_: &Settings) -> Devices {
        Devices::default()
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    struct Files {
        dir: PathBuf,
    }

    impl Files {
        fn new(name: &str, alone_after: f32, listen: bool) -> Files {
            let dir = std::env::temp_dir().join(format!("spectrify-daemon-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut s = Settings::default();
            s.live.runtime = config::RuntimeChoice::Cpu;
            s.daemon.run_alone_after_secs = alone_after;
            s.daemon.listen_for_control = listen;
            s.daemon.follow_files = false;
            s.remote_control.port = free_port();
            s.remote_control.advertise = false;
            s.remote_control.find_on_network = false;
            s.scan.backends.clear();
            s.shaders.folder = dir.join("effects").to_string_lossy().into_owned();
            s.save(&dir.join("gui.json")).unwrap();
            // a layout: one virtual strip and a red layer over it
            let mut ws = Workspace::default();
            let mut o = Object::new("strip", "virtual:strip:1");
            o.zones.push(Zone::new("main", 0, 0, ZoneLayout::Line { count: 5, length: 4.0 }));
            ws.editor.canvas.place(o);
            ws.layers.add(EditorLayer::new("base", EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0))));
            ws.save(&dir.join("workspace.json")).unwrap();
            Files { dir }
        }

        fn daemon(&self) -> Daemon {
            Daemon::new(self.dir.join("gui.json"), self.dir.join("workspace.json"), Vec::new()).unwrap().with_devices(no_devices, |_| lamp())
        }
    }

    impl Drop for Files {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn until(d: &mut Daemon, what: &str, mut ok: impl FnMut(&Daemon) -> bool) {
        for _ in 0..200 {
            d.tick();
            if ok(d) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{what}: mode {:?}, {}", d.mode(), d.status());
    }

    fn red_on_the_strip(d: &Daemon) -> bool {
        d.live().is_some_and(|l| l.colours().get(&("virtual:strip:1".to_string(), "main".to_string())).is_some_and(|c| c.first().is_some_and(|c| c.r > 0.5)))
    }

    #[test]
    fn it_listens_at_once_runs_the_layers_when_nobody_commands_and_hands_the_lights_over_when_somebody_does() {
        let files = Files::new("flow", 0.8, true);
        let mut d = files.daemon();
        d.tick();
        let port = d.listening_on().expect("it listens from the start").port();
        assert_eq!(d.mode(), Mode::Listening, "not yet alone: it waits first");
        assert!(d.live().is_none());
        until(&mut d, "nobody commanded: the layers run here", |d| d.mode() == Mode::Alone && red_on_the_strip(d));

        // a computer takes control of a light
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let backend = backends::remote::RemoteBackend { hosts: vec![backends::remote::RemoteConfig { host: "127.0.0.1".into(), port, token: None, name: None }], auto: false, token: None };
        let mut devices = rt.block_on(rgb::Backend::discover(&backend, Duration::from_secs(2))).unwrap();
        assert_eq!(devices.len(), 1, "it lends its lights to the computer that asks");
        rt.block_on(rgb::Device::connect(&mut *devices[0])).unwrap();
        until(&mut d, "the lights are handed over", |d| d.mode() == Mode::Controlled && d.live().is_none());

        // it keeps sending: the lights stay with it
        for _ in 0..12 {
            let frame = rgb::Submission { frames: vec![rgb::ChannelFrame { channel: 0, pixels: rgb::Pixels::Rgb(vec![[1, 2, 3]; 5]) }], at: None };
            rt.block_on(rgb::Device::submit(&mut *devices[0], &frame)).unwrap();
            d.tick();
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(d.mode(), Mode::Controlled);

        // it goes quiet and then away: after the wait the layers run here again
        drop(devices);
        until(&mut d, "the layers run here again", |d| d.mode() == Mode::Alone && red_on_the_strip(d));
    }

    fn rss_kb() -> u64 {
        std::fs::read_to_string("/proc/self/statm").ok().and_then(|s| s.split_whitespace().nth(1).and_then(|n| n.parse::<u64>().ok())).map_or(0, |pages| pages * 4)
    }

    /// A long run of a computer taking the lights and giving them back: what the process holds must level off, not climb with every round.
    /// Slow, so it only runs when asked for (`cargo test -p gui --release soak -- --ignored --nocapture`).
    #[test]
    #[ignore]
    fn soak_a_computer_that_keeps_taking_and_giving_back_the_lights_does_not_grow_the_process() {
        let rounds: usize = std::env::var("SOAK_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(30);
        let files = Files::new("soak", 0.5, true);
        let mut d = files.daemon();
        d.tick();
        let port = d.listening_on().unwrap().port();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let mut seen = Vec::new();
        for round in 0..rounds {
            until(&mut d, "alone", |d| d.mode() == Mode::Alone && red_on_the_strip(d));
            let backend = backends::remote::RemoteBackend { hosts: vec![backends::remote::RemoteConfig { host: "127.0.0.1".into(), port, token: None, name: None }], auto: false, token: None };
            let mut devices = rt.block_on(rgb::Backend::discover(&backend, Duration::from_secs(2))).unwrap();
            rt.block_on(rgb::Device::connect(&mut *devices[0])).unwrap();
            until(&mut d, "handed over", |d| d.mode() == Mode::Controlled && d.live().is_none());
            for _ in 0..40 {
                let frame = rgb::Submission { frames: vec![rgb::ChannelFrame { channel: 0, pixels: rgb::Pixels::Rgb(vec![[1, 2, 3]; 5]) }], at: None };
                rt.block_on(rgb::Device::submit(&mut *devices[0], &frame)).unwrap();
                d.tick();
                std::thread::sleep(Duration::from_millis(20));
            }
            drop(devices);
            seen.push(rss_kb());
            println!("round {round}: {} kB", seen[round]);
        }
        let (early, late) = (seen[seen.len() / 3], *seen.last().unwrap());
        assert!(late < early + 40_000, "the process grew from {early} kB to {late} kB over {rounds} rounds");
    }

    #[test]
    fn a_wait_of_zero_never_runs_the_layers_alone() {
        let files = Files::new("never", 0.0, true);
        let mut d = files.daemon();
        for _ in 0..30 {
            d.tick();
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!((d.mode(), d.live().is_none()), (Mode::Listening, true));
        assert!(d.listening_on().is_some());
    }

    #[test]
    fn without_listening_it_runs_the_layers_at_once() {
        let files = Files::new("deaf", 20.0, false);
        let mut d = files.daemon();
        until(&mut d, "alone from the start", |d| red_on_the_strip(d));
        assert!(d.listening_on().is_none() && d.mode() == Mode::Alone);
    }

    #[test]
    fn changing_the_settings_applies_without_a_restart() {
        let files = Files::new("settings", 20.0, true);
        let mut d = files.daemon();
        d.tick();
        let first = d.listening_on().unwrap();
        // a different port: the listener is made again on it; a shorter wait: it runs alone soon
        let mut s = d.settings.clone();
        s.remote_control.port = free_port();
        s.daemon.run_alone_after_secs = 0.3;
        let port = s.remote_control.port;
        d.use_settings(s);
        assert!(d.listening_on().is_none(), "the old listener is let go");
        until(&mut d, "listening on the new port and running alone", |d| d.listening_on().is_some_and(|a| a.port() == port) && red_on_the_strip(d));
        assert_ne!(first.port(), port);
    }

    #[test]
    fn a_missing_layout_is_not_an_error() {
        let files = Files::new("nolayout", 0.2, true);
        std::fs::remove_file(files.dir.join("workspace.json")).unwrap();
        let mut d = files.daemon();
        for _ in 0..12 {
            d.tick();
            std::thread::sleep(Duration::from_millis(60));
        }
        assert_eq!(d.mode(), Mode::Alone, "it runs (nothing)");
    }
}
