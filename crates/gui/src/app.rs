//! The editor window: a title bar (after Cryptiom's), a toolbar, the dot-grid canvas, and a side panel for the selection and the layers.
//!
//! Everything is rebuilt every frame (the engine's UI is immediate-mode). What the user has done lives in [`Workspace`]; this file only draws
//! it and turns pointer and key input into calls on it. Every size, colour, key and list comes from [`Settings`]. The panel is in
//! [`crate::panel`], the "Add device" window in [`crate::dialog`].

use crate::camera::Camera;
use crate::chrome;
use crate::dialog::Dialog;
use crate::edit::{Hit, ZoneId};
use crate::grid::{self, GridSpec};
use crate::keymap;
use crate::dialog::ImportDialog;
use crate::live::{self, Colours, Live};
use crate::panel::Tab;
use crate::rail::Screen;
use crate::shaders::Library;
use crate::settings::{Settings, VirtualShape};
use crate::style::{alpha, c, mix, Colour, Palette};
use crate::widgets::*;
use crate::workspace::{Pressed, Tool, Workspace};
use rgb::{ChannelDesc, DeviceInfo, Shape};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sturdy::glam::Vec2;
use sturdy::prelude::*;
use sturdy::ui::{AlignX, AlignY, Border, ChildAlignment, Clip, CornerRadius, Cursor, Direction, ElementDesc, FillQuad, FloatTarget, Floating, Padding, Sizing, StrokeStyle, Ui};

pub(crate) const CANVAS_ID: &str = "canvas";
/// The font id shader source is drawn with (0 is the interface font).
const CODE_FONT: u16 = 1;

/// What the background discovery found.
#[derive(Default)]
pub struct Found {
    pub devices: Vec<DeviceInfo>,
    pub scanning: bool,
    pub note: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Menu {
    None,
    Devices,
}

pub struct Gui {
    pub ws: Workspace,
    pub settings: Settings,
    /// Where the settings are saved as they change.
    pub settings_path: PathBuf,
    /// When the file was last written (by us or by someone else) and when it was last looked at: an edit made in a text editor is picked up too.
    settings_stamp: Option<std::time::SystemTime>,
    settings_checked: std::time::Instant,
    pub(crate) pal: Palette,
    pub(crate) found: Arc<Mutex<Found>>,
    pub(crate) menu: Menu,
    /// The "Add" flyout of the Devices menu is open.
    pub(crate) add_open: bool,
    pub(crate) panel_open: bool,
    pub(crate) status: String,
    last_mouse: Vec2,
    fonts_ready: bool,
    last_regions: Option<sturdy::window::HitTestRegions>,
    save_path: PathBuf,
    /// Where the inspector's "cut after LED" stepper is.
    pub(crate) cut_at: usize,
    /// Scale X and Y move together (the default) or apart.
    pub(crate) scale_linked: bool,
    /// Where the matrix cut steppers are: columns (x) and rows (y) kept on the first side.
    pub(crate) cut_x: usize,
    pub(crate) cut_y: usize,
    pub(crate) cut_input: crate::panel::CutInput,
    pub(crate) fields: crate::panel::Fields,
    /// How much of a circle "Make ring" covers.
    pub(crate) sweep: f32,
    /// Radius for "Make ring"; 0 keeps the strip's own LED spacing.
    pub(crate) ring_radius: f32,
    pub(crate) library: Library,
    /// The built-in effects, parsed once.
    pub(crate) std_programs: Vec<effects::Program>,
    /// The shaders folder as of this version has been handed to the running engine.
    lib_seen: u64,
    pub(crate) tab: Tab,
    pub(crate) screen: Screen,
    /// The columns "Matrix" makes when joining LEDs (0: as square as it comes).
    pub(crate) join_cols: usize,
    /// The point parameters (`center` of a ripple...) of every effect, by effect id, and the shaders version they were read at.
    point_defs: std::collections::HashMap<String, Vec<(String, [f32; 2])>>,
    /// The effects that have point parameters, to tell which of them are in use (`//! when`).
    point_programs: std::collections::HashMap<String, effects::Program>,
    point_defs_seen: u64,
    /// The monospace font for shader source, if one is installed.
    pub(crate) code_font: Option<u16>,
    pub(crate) settings_section: String,
    /// Why the last settings change was refused.
    pub(crate) settings_error: Option<String>,
    /// The effects studio: the effect open, the settings tried on it, the stage showing it and the source beside it.
    pub(crate) studio_sel: String,
    pub(crate) studio_spec: effects::EffectSpec,
    pub(crate) studio_source: crate::studio::SourceView,
    /// A shader just written to the folder, to select once the folder shows it.
    pub(crate) studio_pending: Option<String>,
    pub(crate) preview: Option<crate::preview::Preview>,
    /// When the stage opened, and when it was last drawn.
    pub(crate) stage_fps: f32,
    pub(crate) stage_clock: (std::time::Instant, std::time::Instant),
    pub(crate) preview_seen: u64,
    pub(crate) icons: crate::icons::Icons,
    /// The layer open in the Layers tab.
    pub(crate) sel_layer: usize,
    /// The layer whose effect list is open, and how far it is scrolled.
    pub(crate) picker: Option<usize>,
    pub(crate) picker_scroll: usize,
    pub(crate) import: Option<ImportDialog>,
    /// Hands out GPU runtimes; serviced from this window's frames (see `main`).
    host: Option<Arc<Mutex<runtime_gpu::GpuHost>>>,
    /// The machine's GPUs, looked up once at start.
    pub(crate) gpus: Vec<crate::gpu::Gpu>,
    /// The sound devices this computer can record (looked up when Settings > Sound is first opened, and on Refresh).
    pub(crate) sound_devices: Option<Vec<audio::SourceInfo>>,
    /// How each computer that is controlled from here answered the last time it was looked at, by `host:port`: how many devices it has, or why not.
    pub(crate) remote_status: Arc<Mutex<std::collections::HashMap<String, Result<usize, String>>>>,
    /// What each of them said about itself when it last answered, kept on disk: a computer that is off is still known by its devices.
    pub(crate) remote_memory: Arc<Mutex<std::collections::HashMap<String, backends::remote::Probed>>>,
    pub(crate) remote_polled: std::time::Instant,
    /// The preview stage: the last beat of the stand-in sound announced, and whether it is the stand-in that is playing.
    pub(crate) stage_beat: i64,
    pub(crate) stage_demo: bool,
    /// While Settings > Sound is open: the chosen sources being listened to, so the level of what they hear can be shown. (The sources, what keeps them recording, the last frame.)
    pub(crate) sound_monitor: Option<(Vec<String>, backends::remote::AudioHub, Arc<Mutex<Option<(std::time::Instant, rgb::AudioFrame)>>>)>,
    /// The sound devices of the other computers (`devices.remote`), asked for in the background: `(host:port, name, devices or what went wrong)`.
    pub(crate) sound_slaves: Arc<Mutex<Vec<(String, String, Result<Vec<backends::remote::proto::WireAudio>, String>)>>>,
    /// Set while effects run on the GPU, so the window can be drawn as often as the GPU needs it to be.
    pub(crate) gpu_live: Arc<AtomicBool>,
    /// Shared with the window loop: how often it draws while the GPU computes effects.
    gpu_frame_limit: Arc<std::sync::atomic::AtomicU32>,
    /// A change of GPU was asked for and the window loop has not made it yet; whether the lights were running, to start them again after.
    gpu_switch_wanted: bool,
    /// A device without a window could not be made on this machine: the effects use the window's GPU instead.
    device_unavailable: bool,
    /// The GPU device the effects run on, once started, and the one being started (it takes a moment, so the window does not wait for it).
    gpu_device: Option<(Option<String>, sturdy::compute::ComputeDevice)>,
    device_starting: Option<std::sync::mpsc::Receiver<Result<(Option<String>, sturdy::compute::ComputeDevice), String>>>,
    resume_live: bool,
    /// Remote Control: the server that lets another Spectrify drive this computer's lights, once it is up, and the one being started.
    slave: Option<backends::remote::Slave>,
    slave_starting: Option<std::sync::mpsc::Receiver<Result<backends::remote::Slave, String>>>,
    slave_checked: std::time::Instant,
    /// The window's title and sizes were changed and the OS window has not been told yet.
    window_dirty: bool,
    /// ... and the size in particular: it is only set when the setting changes, not each time the title does.
    window_resize: bool,
    virtual_count: usize,
    canvas_down: bool,
    /// Runs the background work (scans, adding a device) that must not stall a frame.
    pub(crate) tasks: tokio::runtime::Runtime,
    pub(crate) live: Option<Live>,
    pub(crate) colours: Colours,
    pub(crate) dialog: Option<Dialog>,
    metrics: chrome::Metrics,
    scan_devices: config::Devices,
}

fn file_stamp(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Where the user's shaders live: the folder in the settings, else `effects` next to the configuration.
pub(crate) fn shaders_dir(settings: &Settings) -> PathBuf {
    if settings.shaders.folder.trim().is_empty() {
        config::Config::default_path().ok().and_then(|p| config::Config::load(&p).ok()).and_then(|c| c.user_effects_dir().ok()).unwrap_or_else(|| PathBuf::from("effects"))
    } else {
        crate::shaders::expand_home(&settings.shaders.folder)
    }
}

pub fn workspace_path() -> PathBuf {
    config::Config::dir().map(|d| d.join("workspace.json")).unwrap_or_else(|_| PathBuf::from("workspace.json"))
}

fn virtual_device(v: &crate::settings::VirtualDevice, n: usize) -> DeviceInfo {
    let (shape, channel) = match v.shape {
        VirtualShape::Strip { leds } => (Shape::strip(leds), "strip"),
        VirtualShape::Matrix { width, height } => (Shape::matrix(width, height), "panel"),
    };
    DeviceInfo::new(format!("virtual:{n}"), v.name.clone(), "virtual", vec![ChannelDesc::new(channel, shape)])
}

impl Gui {
    pub fn new(mut ws: Workspace, save_path: PathBuf, settings: Settings, note: Option<String>, host: Option<Arc<Mutex<runtime_gpu::GpuHost>>>, gpu_live: Arc<AtomicBool>, gpus: Vec<crate::gpu::Gpu>, gpu_frame_limit: Arc<std::sync::atomic::AtomicU32>) -> Gui {
        ws.apply(&settings.canvas);
        let tasks = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(2).build().expect("a background runtime");
        let library = Library::new(shaders_dir(&settings));
        library.watch(Duration::from_secs_f32(settings.shaders.watch_secs.max(0.1)));
        let mut devices = live::device_config(&settings.scan, &settings.remote_control);
        let unknown = settings.scan.apply(&mut devices);
        let mut problems: Vec<String> = note.into_iter().collect();
        if !unknown.is_empty() {
            problems.push(format!("gui.json: unknown scan backends: {}", unknown.join(", ")));
        }
        let keys = keymap::unknown_keys(&settings.keys);
        if !keys.is_empty() {
            problems.push(format!("gui.json: unknown keys: {}", keys.join(", ")));
        }
        let mut gui = Gui {
            ws,
            settings_path: Settings::path(),
            settings_stamp: None,
            settings_checked: std::time::Instant::now(),
            pal: settings.theme.palette(),
            found: Arc::default(),
            menu: Menu::None,
            add_open: false,
            panel_open: settings.layout.panel_open,
            status: problems.first().cloned().unwrap_or_else(|| format!("Devices > Add puts hardware on the canvas. Drag to move, {} then click a strip to cut it.", settings.keys.split.label())),
            last_mouse: Vec2::ZERO,
            fonts_ready: false,
            last_regions: None,
            save_path,
            cut_at: 1,
            scale_linked: true,
            cut_x: 1,
            cut_y: 1,
            cut_input: Default::default(),
            fields: Default::default(),
            sweep: 360.0,
            ring_radius: 0.0,
            library,
            std_programs: effects::stdlib::all(),
            lib_seen: 0,
            // SPECTRIFY_GUI_TAB=layers opens on the layers (for screenshots and tests of the window)
            // SPECTRIFY_GUI_EFFECT=<id> opens the studio on that effect (for screenshots and tests of the window)
            studio_sel: String::new(),
            studio_spec: effects::EffectSpec::new(""),
            studio_source: Default::default(),
            studio_pending: std::env::var("SPECTRIFY_GUI_EFFECT").ok(),
            preview: None,
            stage_fps: 0.0,
            stage_clock: (std::time::Instant::now(), std::time::Instant::now()),
            preview_seen: 0,
            // SPECTRIFY_GUI_SECTION=remote_control opens Settings on that section (for screenshots and tests of the window)
            settings_section: std::env::var("SPECTRIFY_GUI_SECTION").unwrap_or_default(),
            settings_error: None,
            code_font: None,
            join_cols: 0,
            point_defs: Default::default(),
            point_programs: Default::default(),
            point_defs_seen: u64::MAX,
            screen: std::env::var("SPECTRIFY_GUI_SCREEN").ok().and_then(|s| Screen::from_name(&s)).unwrap_or_default(),
            icons: Default::default(),
            tab: if std::env::var("SPECTRIFY_GUI_TAB").is_ok_and(|t| t.eq_ignore_ascii_case("layers")) { Tab::Layers } else { Tab::default() },
            sel_layer: 0,
            picker: None,
            picker_scroll: 0,
            import: None,
            host,
            gpus,
            sound_devices: None,
            remote_status: Arc::default(),
            remote_memory: Arc::new(Mutex::new(crate::remote_ui::load_memory())),
            remote_polled: std::time::Instant::now() - Duration::from_secs(60),
            stage_beat: -1,
            stage_demo: true,
            sound_monitor: None,
            sound_slaves: Arc::default(),
            gpu_live,
            gpu_frame_limit,
            gpu_switch_wanted: false,
            device_unavailable: false,
            gpu_device: None,
            device_starting: None,
            resume_live: false,
            slave: None,
            slave_starting: None,
            slave_checked: std::time::Instant::now(),
            window_dirty: false,
            window_resize: false,
            virtual_count: 0,
            canvas_down: false,
            tasks,
            live: None,
            colours: Colours::default(),
            dialog: None,
            metrics: chrome::Metrics::from(&settings.layout),
            scan_devices: devices,
            settings,
        };
        for p in &problems {
            tracing::warn!("{p}");
        }
        // the start-up entry is put right if the program was moved since it was written
        if gui.settings.startup.launch_at_login && !crate::startup::is_current(&gui.settings.startup) {
            match crate::startup::apply(&gui.settings.startup) {
                Ok(said) => tracing::info!("{said}"),
                Err(e) => tracing::warn!("{e}"),
            }
        }
        gui.scan();
        if gui.settings.remote_control.allow_control {
            gui.start_slave();
        } else if gui.settings.live.start_running {
            gui.start_live();
        }
        gui
    }

    /// Lists what can be added without connecting to any of it: the configured devices plus a read-only look at everything discoverable.
    pub(crate) fn scan(&self) {
        let (found, devices, timeout) = (self.found.clone(), self.scan_devices.clone(), Duration::from_secs_f32(self.settings.scan.timeout_secs.max(0.1)));
        found.lock().unwrap().scanning = true;
        self.tasks.spawn(async move {
            // the saved configuration may have changed (a device was just added)
            let devices = crate::add_device::with_saved(devices);
            let mut list: Vec<DeviceInfo> = registry::build(&devices).devices(timeout).await.iter().map(|d| d.info().clone()).collect();
            // two backends can find the same hardware (the HID one and the motherboard one both see an ITE controller)
            let mut seen = std::collections::HashSet::new();
            list.retain(|d| seen.insert(d.id.clone()));
            let mut f = found.lock().unwrap();
            f.scanning = false;
            f.note = format!("{} device{} found", list.len(), if list.len() == 1 { "" } else { "s" });
            f.devices = list;
        });
    }

    pub(crate) fn start_live(&mut self) {
        if self.settings.remote_control.allow_control {
            self.status = "Remote Control is on: another computer controls these lights. Turn it off in Settings to run effects here.".into();
            return;
        }
        let resolved = self.resolved_runtime();
        if !resolved.gpu {
            self.start_live_on(None, &resolved);
            return;
        }
        // The effects' GPU is a compute device of its own, made here without a window on the GPU chosen for it, and driven from any thread: it need
        // not be the window's GPU and does not wait for the window's frames. Only where that cannot be made (a graphics API with no windowless
        // device yet) does the window's own GPU compute them. It is all one process.
        let adapter = crate::gpu::effects_gpu(&self.gpus, &self.settings.live.gpu).map(|g| g.stable_id.clone());
        if self.gpu_device.as_ref().is_some_and(|(a, _)| *a != adapter) {
            self.gpu_device = None;
        }
        if !self.device_unavailable {
            if let Some((_, device)) = &self.gpu_device {
                let runtime = runtime_gpu::device::DeviceRuntime::new(device.clone());
                self.start_live_on(Some(Box::new(runtime)), &resolved);
                return;
            }
            if self.device_starting.is_none() {
                let (tx, rx) = std::sync::mpsc::channel();
                self.device_starting = Some(rx);
                self.status = "Starting the GPU for the effects...".into();
                let wanted = adapter.clone();
                std::thread::spawn(move || {
                    let request = sturdy::compute::ComputeRequest { adapter: wanted.clone() };
                    let _ = tx.send(sturdy::compute::ComputeDevice::open(&request).map(|d| (wanted, d)).map_err(|e| e.to_string()));
                });
            }
            return;
        }
        self.start_live_on_window_gpu(&resolved);
    }

    /// Where a graphics API cannot make a device without a window, the effects use the window's own GPU.
    fn start_live_on_window_gpu(&mut self, resolved: &crate::gpu::Resolved) {
        let gpu = self.host.as_ref().map(|h| Box::new(h.lock().unwrap().runtime()) as Box<dyn effects::Runtime>);
        self.start_live_on(gpu, resolved);
    }

    /// Looks whether the GPU device for the effects has come up, and if it has, starts the lights on it. If it could not be made, the window's own GPU
    /// computes them instead.
    fn advance_helper(&mut self) {
        if let Some(rx) = &self.device_starting {
            match rx.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.device_starting = None,
                Ok(Ok((adapter, device))) => {
                    self.device_starting = None;
                    tracing::info!(gpu = device.name(), queued = device.is_queued(), "compute device for the effects");
                    self.gpu_device = Some((adapter, device));
                    self.start_live();
                }
                Ok(Err(e)) => {
                    self.device_starting = None;
                    tracing::warn!("no windowless GPU device ({e}); using the window's GPU");
                    self.device_unavailable = true;
                    self.start_live();
                }
            }
        }
    }

    fn start_live_on(&mut self, gpu: Option<Box<dyn effects::Runtime>>, resolved: &crate::gpu::Resolved) {
        let mut devices = live::device_config(&self.settings.scan, &self.settings.remote_control);
        self.settings.scan.apply(&mut devices);
        // "Auto" that came to the CPU says so: the settings still ask for whatever is best
        let mut live_settings = self.settings.live.clone();
        if gpu.is_none() && live_settings.runtime != config::RuntimeChoice::Cpu {
            live_settings.runtime = config::RuntimeChoice::Cpu;
        }
        match Live::start(&live_settings, &self.settings.sound, devices, Duration::from_secs_f32(self.settings.scan.timeout_secs.max(0.1)), &[], gpu) {
            Ok(l) => {
                self.status = format!("Effects on the {}.", resolved.reason);
                // only effects computed in this window's own frames tie the window to them
                self.gpu_live.store(l.runtime_name() == "gpu", Ordering::Relaxed);
                self.live = Some(l);
                // the engine does not know the user's shaders yet
                self.lib_seen = u64::MAX;
            }
            Err(e) => self.status = format!("Could not start: {e}"),
        }
    }

    /// Keeps `ws.points` up to date: a marker for every point parameter of every visible layer's effect.
    fn refresh_points(&mut self) {
        let version = self.library.version();
        if version != self.point_defs_seen {
            self.point_defs_seen = version;
            let mut map = std::collections::HashMap::new();
            let mut programs = std::collections::HashMap::new();
            for p in self.std_programs.iter().cloned().chain(self.library.snapshot().effects.into_iter().filter_map(|e| e.program.ok())) {
                let points = crate::params_ui::points_of(&p);
                if !points.is_empty() {
                    map.insert(p.id.clone(), points);
                    programs.insert(p.id.clone(), p.clone());
                }
            }
            self.point_defs = map;
            self.point_programs = programs;
        }
        // not while one is being dragged: it already says where it is
        let moving = self.ws.moving_point().map(|(l, n)| (l, n.to_string()));
        let mut handles = Vec::new();
        for (i, l) in self.ws.layers.list.iter().enumerate().filter(|(_, l)| l.visible) {
            for (name, default) in self.point_defs.get(&l.effect.program).into_iter().flatten() {
                // a centre that the effect is not using (it picks its own places) has no marker to drag
                let in_use = self.point_programs.get(&l.effect.program).and_then(|p| p.params.iter().find(|d| d.name == *name).map(|d| crate::params_ui::is_active(p, &l.effect, d))).unwrap_or(true);
                if !in_use {
                    continue;
                }
                let at = match l.effect.params.get(name) {
                    Some(effects::ParamValue::Vec2(v)) => *v,
                    _ => *default,
                };
                handles.push(crate::workspace::PointHandle { layer: i, name: name.clone(), at });
            }
        }
        if moving.is_none() {
            self.ws.points = handles;
        }
    }

    /// A new spec for effect `id` with its point parameters where the canvas is being looked at, so a new layer's markers are not off at the origin.
    pub(crate) fn fresh_effect(&self, id: &str) -> effects::EffectSpec {
        let at = self.ws.editor.canvas.bounds().map(|b| b.center()).unwrap_or(self.ws.camera.center);
        let mut spec = effects::EffectSpec::new(id);
        for (name, _) in self.point_defs.get(id).into_iter().flatten() {
            spec.params.insert(name.clone(), effects::ParamValue::Vec2(at));
        }
        spec
    }

    /// Hands changed shaders to the running engine, so a layer using one changes as the file is saved.
    fn sync_shaders(&mut self) {
        let version = self.library.version();
        if version == self.lib_seen {
            return;
        }
        let first = self.lib_seen == u64::MAX;
        self.lib_seen = version;
        let Some(live) = &self.live else { return };
        for e in self.library.snapshot().effects {
            if let Ok(program) = &e.program {
                live.register(&e.id, &program.source);
            }
        }
        if !first {
            self.status = "Shaders reloaded.".into();
        }
    }

    /// Takes new settings: the palette, the canvas limits and the window's sizes follow at once; the file is saved.
    pub(crate) fn use_settings(&mut self, s: Settings) {
        if s == self.settings {
            return;
        }
        self.pal = s.theme.palette();
        self.metrics = chrome::Metrics::from(&s.layout);
        self.ws.apply(&s.canvas);
        let old = std::mem::replace(&mut self.settings, s);
        let new = self.settings.clone();
        // everything takes effect now; what the window or the lights were built from is rebuilt
        if old.window != new.window {
            self.window_dirty = true;
            self.window_resize = old.window.width != new.window.width || old.window.height != new.window.height;
        }
        if old.fonts != new.fonts || old.studio.code_fonts != new.studio.code_fonts {
            self.fonts_ready = false;
            self.code_font = None;
        }
        if old.shaders != new.shaders {
            self.library.set_dir(shaders_dir(&new));
            self.library.set_interval(Duration::from_secs_f32(new.shaders.watch_secs.max(0.1)));
        }
        if old.studio.columns != new.studio.columns || old.studio.width_units != new.studio.width_units || old.studio.height_units != new.studio.height_units {
            self.preview = None;
        }
        let controlled = |s: &Settings| (s.remote_control.computers.clone(), s.remote_control.find_on_network, s.remote_control.find_token.clone());
        let controlled_changed = controlled(&old) != controlled(&new);
        if old.scan != new.scan || controlled_changed {
            let mut devices = live::device_config(&new.scan, &new.remote_control);
            let unknown = new.scan.apply(&mut devices);
            if !unknown.is_empty() {
                self.status = format!("Unknown scan backends: {}", unknown.join(", "));
            }
            self.scan_devices = devices;
            self.scan();
        }
        self.gpu_frame_limit.store(new.live.gpu_frame_limit.max(30.0).to_bits(), std::sync::atomic::Ordering::Relaxed);
        // the window moves to its GPU on the spot; the effects' GPU is a process of its own, so choosing another only restarts the lights
        if old.window.gpu != new.window.gpu {
            self.gpu_switch_wanted = true;
        }
        if self.live.is_some() && (controlled_changed || old.live.runtime != new.live.runtime || old.live.fps != new.live.fps || old.live.gpu != new.live.gpu || old.live.lead_ms != new.live.lead_ms || old.sound != new.sound) {
            self.stop_live();
            self.start_live();
        }
        // starting with the computer: the system's own list is written or cleared to match, now
        if old.startup != new.startup {
            self.status = crate::startup::apply(&new.startup).unwrap_or_else(|e| e);
        }
        // what is lent to others: only a change there (not to the computers that are controlled from here) restarts it
        let lent = |s: &Settings| {
            let r = &s.remote_control;
            (r.allow_control, r.name.clone(), r.port, r.token.clone(), r.advertise, r.audio)
        };
        if lent(&old) != lent(&new) || (old.scan != new.scan && new.remote_control.allow_control) {
            self.stop_slave();
            if new.remote_control.allow_control {
                self.start_slave();
            }
        }
        if let Err(e) = self.settings.save(&self.settings_path) {
            self.status = format!("Could not save gui.json: {e}");
        }
        self.settings_stamp = file_stamp(&self.settings_path);
    }

    /// Looks at `gui.json` twice a second: if it was changed by something else (an editor) it is read and applied like a change made here.
    fn follow_settings_file(&mut self) {
        if self.settings_checked.elapsed() < Duration::from_millis(500) {
            return;
        }
        self.settings_checked = std::time::Instant::now();
        let stamp = file_stamp(&self.settings_path);
        if self.settings_stamp.is_none() {
            self.settings_stamp = stamp;
            return;
        }
        if stamp == self.settings_stamp {
            return;
        }
        self.settings_stamp = stamp;
        let (loaded, problem) = Settings::load(&self.settings_path);
        match problem {
            // half-typed, or not valid: say so and keep what is running
            Some(p) => self.status = p,
            None => {
                self.use_settings(loaded);
                self.status = "gui.json changed: settings reloaded.".into();
            }
        }
    }

    /// For the window loop, between frames: whether the GPU has to be changed, and to which (`None`: whichever the engine picks). The lights
    /// are stopped first, since what they built on the old GPU goes with it.
    pub fn take_gpu_switch(&mut self) -> Option<Option<String>> {
        if !self.gpu_switch_wanted {
            return None;
        }
        self.gpu_switch_wanted = false;
        self.resume_live = self.live.is_some();
        if self.live.is_some() {
            self.stop_live();
        }
        Some(crate::gpu::window_gpu(&self.gpus, &self.settings.window.gpu).map(|g| g.stable_id.clone()))
    }

    /// The window loop changed the GPU: say how it went, and start the lights again if they were running.
    pub fn gpu_switched(&mut self, said: String) {
        self.status = said;
        if std::mem::take(&mut self.resume_live) {
            self.start_live();
        }
    }

    /// Tells the OS window about a changed title or size.
    fn apply_window(&mut self, ui: &mut Ui<'_>) {
        if !std::mem::take(&mut self.window_dirty) {
            return;
        }
        let w = self.settings.window.clone();
        if let Some(mut win) = ui.engine().primary_window_control() {
            let _ = win.set_title(&w.title);
            let _ = win.set_minimum_size(sturdy::glam::UVec2::new(w.min_width, w.min_height));
            if std::mem::take(&mut self.window_resize) && win.size() != Some(sturdy::glam::UVec2::new(w.width, w.height)) {
                let _ = win.set_size(sturdy::glam::UVec2::new(w.width, w.height));
            }
        }
    }

    /// What the runtime setting comes to on this machine (see [`crate::gpu`]).
    pub(crate) fn resolved_runtime(&self) -> crate::gpu::Resolved {
        let on = crate::gpu::effects_gpu(&self.gpus, &self.settings.live.gpu);
        crate::gpu::resolve(self.settings.live.runtime, on, !self.gpus.is_empty())
    }

    /// Cycles what computes the effects: whichever is best (the GPU if there is one), the CPU, the GPU.
    pub(crate) fn cycle_runtime(&mut self) {
        use config::RuntimeChoice::*;
        let have_gpu = self.host.is_some() && !self.gpus.is_empty();
        self.settings.live.runtime = match (self.settings.live.runtime, have_gpu) {
            (Auto, _) => Cpu,
            (Cpu, true) => Gpu,
            (Cpu, false) | (Gpu, _) => Auto,
        };
        if let Err(e) = self.settings.save(&self.settings_path) {
            tracing::warn!("could not save gui.json: {e}");
        }
        if self.live.is_some() {
            self.stop_live();
            self.start_live();
        }
    }

    /// Remote Control on: the effects stop (the lights are another computer's now) and the devices this computer can see are offered over the network.
    fn start_slave(&mut self) {
        if self.live.is_some() || self.device_starting.is_some() {
            self.device_starting = None;
            self.stop_live();
        }
        if self.slave.is_some() || self.slave_starting.is_some() {
            return;
        }
        let (s, scan_timeout) = (self.settings.remote_control.clone(), Duration::from_secs_f32(self.settings.scan.timeout_secs.max(0.1)));
        let mut devices = live::device_config(&self.settings.scan, &self.settings.remote_control);
        self.settings.scan.apply(&mut devices);
        // what another computer lends is this one's own hardware: never the lights it borrows itself
        devices.remote.clear();
        devices.remote_auto = false;
        devices.remote_token = None;
        let name = if s.name.trim().is_empty() { computer_name() } else { s.name.trim().to_string() };
        let mut config = backends::remote::SlaveConfig::new(name.clone());
        let mut s = s;
        if self.settings.remote_control.ensure_id(&name) {
            if let Err(e) = self.settings.save(&self.settings_path) {
                tracing::warn!("could not save gui.json: {e}");
            }
            s.id = self.settings.remote_control.id.clone();
        }
        config.id = s.id.trim().to_string();
        config.bind = ([0, 0, 0, 0], s.port).into();
        config.token = Some(s.token.clone()).filter(|t| !t.is_empty());
        config.advertise = s.advertise;
        config.allow_audio = s.audio;
        let (tx, rx) = std::sync::mpsc::channel();
        self.slave_starting = Some(rx);
        self.status = "Remote Control: starting...".into();
        self.tasks.spawn(async move {
            let found = registry::build(&devices).devices(scan_timeout).await;
            let started = backends::remote::Slave::start(found, config).await;
            // what was not there yet when this looked (a graphics card OpenRGB finds a minute after it starts, a bus that is not ready) is lent when it is
            if let Ok(slave) = &started {
                slave.keep_looking(Duration::from_secs(5), Duration::from_secs(60), move || {
                    let devices = devices.clone();
                    async move { registry::build(&devices).devices(scan_timeout).await }
                });
            }
            let _ = tx.send(started.map_err(|e| e.to_string()));
        });
    }

    /// What the lights another computer is driving show now, laid out as the canvas draws them, by `(fixture, zone name)` like [`Live::colours`].
    /// Lights that have not been told anything yet are left out and so keep their plain colour.
    fn driven_colours(&self) -> Colours {
        let Some(slave) = &self.slave else { return Colours::default() };
        let looks: std::collections::HashMap<String, backends::remote::DeviceLook> = slave.looks().into_iter().map(|l| (l.device.clone(), l)).collect();
        let pixel = |fixture: &str, channel: usize, pixel: usize| looks.get(fixture).and_then(|l| l.channels.get(&channel)).and_then(|c| c.get(pixel)).copied();
        let mut out = Colours::default();
        for object in &self.ws.editor.canvas.objects {
            for zone in &object.zones {
                let leds: Vec<Option<rgb::Color>> = match &zone.group {
                    Some(g) => g.members.iter().map(|m| pixel(&m.fixture, m.channel, m.pixel)).collect(),
                    None => (0..zone.layout.len()).map(|i| pixel(&object.fixture, zone.channel, zone.pixel(i))).collect(),
                };
                if leds.iter().any(Option::is_some) {
                    out.insert((object.fixture.clone(), zone.name.clone()), leds.into_iter().map(|c| c.unwrap_or(rgb::Color::BLACK)).collect());
                }
            }
        }
        out
    }

    fn stop_slave(&mut self) {
        self.slave_starting = None;
        if self.slave.take().is_some() {
            self.colours.clear();
            self.status = "Remote Control is off.".into();
        }
    }

    /// Looks whether Remote Control has come up, and says who is driving what.
    fn advance_slave(&mut self) {
        if let Some(rx) = &self.slave_starting {
            match rx.try_recv() {
                Ok(Ok(slave)) => {
                    self.slave_starting = None;
                    self.status = format!("Remote Control: listening on port {}.", slave.local_addr().port());
                    self.slave = Some(slave);
                }
                Ok(Err(e)) => {
                    self.slave_starting = None;
                    self.status = format!("Remote Control could not start: {e}");
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.slave_starting = None,
            }
        }
        let Some(slave) = &self.slave else { return };
        if self.slave_checked.elapsed() >= Duration::from_secs(1) && (self.status.starts_with("Remote Control") || self.status.is_empty()) {
            self.slave_checked = std::time::Instant::now();
            let state = slave.state();
            self.status = match state.driven.len() {
                0 => format!("Remote Control: listening on port {}, nothing is driving these lights yet.", slave.local_addr().port()),
                n => format!("Remote Control: {n} device{} driven from {}.", if n == 1 { "" } else { "s" }, state.driven[0].1.ip()),
            };
        }
    }

    pub(crate) fn stop_live(&mut self) {
        self.live = None;
        self.gpu_live.store(false, Ordering::Relaxed);
        self.colours.clear();
        self.status = "Stopped. The lights keep their last colours until something else drives them.".into();
    }

    fn ensure_fonts(&mut self, ui: &mut Ui<'_>) {
        if self.fonts_ready {
            return;
        }
        self.fonts_ready = true;
        let installed = sturdy::ui::system_font_families();
        let family = self.settings.fonts.iter().find(|f| installed.iter().any(|i| i.eq_ignore_ascii_case(f))).cloned().or_else(|| installed.first().cloned());
        if let Some(family) = family {
            let stack = sturdy::ui::FontStack::new(sturdy::ui::FontSource::system(family.as_str()));
            if let Err(e) = ui.register_font_stack(0, &stack) {
                tracing::warn!(error = %e, family, "could not register the interface font");
            }
        }
        // a monospace face for shader source, so columns line up
        let mono = self.settings.studio.code_fonts.iter().find(|f| installed.iter().any(|i| i.eq_ignore_ascii_case(f))).cloned();
        if let Some(family) = mono {
            let stack = sturdy::ui::FontStack::new(sturdy::ui::FontSource::system(family.as_str()));
            match ui.register_font_stack(CODE_FONT, &stack) {
                Ok(()) => self.code_font = Some(CODE_FONT),
                Err(e) => tracing::warn!(error = %e, family, "could not register the code font"),
            }
        }
    }

    /// Draws one frame and handles its input.
    pub fn frame(&mut self, ui: &mut Ui<'_>) {
        self.ensure_fonts(ui);
        if let Some(live) = &mut self.live {
            live.sync(&self.ws.editor.canvas, &self.ws.layers);
            self.colours = live.colours();
            // a device found by an id it used to have: the layout takes the one it has now, which is the one that will be found again
            let renames = live.take_renames();
            if !renames.is_empty() {
                for (old, new) in &renames {
                    self.ws.editor.canvas.rename_fixture(old, new);
                    self.ws.layers.rename_fixture(old, new);
                }
                self.save();
                self.status = format!("{} device{} found under a new id: the layout now uses it.", renames.len(), if renames.len() == 1 { "" } else { "s" });
            }
            // the lights move on their own: keep drawing them
            ui.engine().request_redraw();
        } else if self.slave.is_some() {
            // the lights are another computer's: draw what it is showing on them
            self.colours = self.driven_colours();
            if !self.colours.is_empty() {
                ui.engine().request_redraw();
            }
        }
        self.advance_helper();
        self.advance_slave();
        self.poll_remote_computers();
        self.follow_settings_file();
        self.apply_window(ui);
        self.sync_shaders();
        self.refresh_points();
        if self.screen != Screen::Studio {
            // the stage only runs while it is on screen
            self.preview = None;
            if !(self.screen == Screen::Settings && self.settings_section == "sound") {
                self.sound_monitor = None;
            }
            self.stage_clock = (std::time::Instant::now(), std::time::Instant::now());
        }
        if let Some(first) = self.live.as_ref().and_then(|l| l.take_errors().into_iter().next()) {
            self.status = format!("A shader could not be loaded: {first}");
        }
        let p = self.pal.clone();
        let _root = ui.element(&ElementDesc::new().id("root".into()).width(Sizing::Grow).height(Sizing::Grow).direction(Direction::TopToBottom).background(c(p.bar)));
        self.title_bar(ui);
        {
            let _main = ui.element(&ElementDesc::new().id("main".into()).width(Sizing::Grow).height(Sizing::Grow).direction(Direction::LeftToRight));
            self.rail(ui);
            let frame = self.content_frame();
            let _content = ui.element(&frame);
            match self.screen {
                Screen::Canvas => {
                    self.toolbar(ui);
                    // exactly what is left under the toolbar: an element that is only told to grow takes the height of its contents, and a panel with a lot in it
                    // would then make everything taller than the window and scroll it all with the wheel
                    let body_h = self.body_height(ui);
                    let _body = ui.element(&ElementDesc::new().id("body".into()).width(Sizing::Grow).height(body_h.map_or(Sizing::Grow, Sizing::Fixed)).direction(Direction::LeftToRight));
                    self.canvas(ui);
                    if self.panel_open {
                        self.side_panel(ui);
                    }
                }
                Screen::Studio => self.studio_screen(ui),
                Screen::Settings => self.settings_screen(ui),
            }
        }
        self.status_bar(ui);
        self.menus(ui);
        self.effect_picker(ui);
        self.dialog(ui);
        self.import_dialog(ui);
        self.sync_window_regions(ui);
        self.keys(ui);
    }

    // ------------------------------------------------------------------------------------------------------------ chrome

    fn title_bar(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        let m = self.metrics;
        let maximized = ui.engine().primary_window_control().is_some_and(|mut w| w.is_maximized());
        let _bar = ui.element(&ElementDesc::new().id(chrome::BAR_ID.into()).width(Sizing::Grow).height(Sizing::Fixed(m.bar_height)).direction(Direction::LeftToRight).align(ChildAlignment::new(AlignX::Left, AlignY::Center)));
        {
            // Not a drag region, so the app sees clicks here: double-click maximizes.
            let _t = ui.element(&ElementDesc::new().id(chrome::TITLE_ID.into()).width(Sizing::Fixed(m.title_zone_width)).height(Sizing::Grow).direction(Direction::LeftToRight).padding(Padding::symmetric(14, 0)).child_gap(8).align(ChildAlignment::new(AlignX::Left, AlignY::Center)));
            {
                let _dot = ui.element(&ElementDesc::new().width(Sizing::Fixed(10.0)).height(Sizing::Fixed(10.0)).background(c(p.accent)).corner_radius(CornerRadius::all(5.0)));
            }
            label(ui, &self.settings.window.title, 13, p.text_muted);
        }
        if ui.double_clicked(chrome::TITLE_ID) {
            if let Some(mut w) = ui.engine().primary_window_control() {
                let _ = w.toggle_maximized();
            }
        }
        {
            let _fill = ui.element(&ElementDesc::new().id("chrome.fill".into()).width(Sizing::Grow).height(Sizing::Grow));
        }
        if self.window_button(ui, chrome::MINIMIZE_ID, Glyph::Minimize, false) {
            if let Some(mut w) = ui.engine().primary_window_control() {
                let _ = w.minimize();
            }
        }
        if self.window_button(ui, chrome::MAXIMIZE_ID, if maximized { Glyph::Restore } else { Glyph::Maximize }, false) {
            if let Some(mut w) = ui.engine().primary_window_control() {
                let _ = w.toggle_maximized();
            }
        }
        if self.window_button(ui, chrome::CLOSE_ID, Glyph::Close, true) {
            if let Some(mut w) = ui.engine().primary_window_control() {
                w.request_close();
            }
        }
    }

    /// One of the three window buttons, its glyph drawn as strokes so no icon font is needed.
    fn window_button(&mut self, ui: &mut Ui<'_>, id: &str, glyph: Glyph, is_close: bool) -> bool {
        let p = &self.pal;
        let hot = ui.hovered(id);
        let bg = if hot && is_close { p.danger } else if hot { p.hover } else { [0.0; 4] };
        let fg = if hot && is_close { [1.0; 4] } else { p.text };
        {
            let _b = ui.element(&ElementDesc::new().id(id.to_owned()).width(Sizing::Fixed(self.metrics.button_width)).height(Sizing::Grow).background(c(bg)).align(ChildAlignment::center()));
            let _g = ui.element(&ElementDesc::new().id(format!("{id}.glyph")).width(Sizing::Fixed(12.0)).height(Sizing::Fixed(12.0)));
            let d = ElementDesc::new().id(format!("{id}.strokes")).width(Sizing::Fixed(12.0)).height(Sizing::Fixed(12.0));
            let v = Vec2::new;
            let paths: Vec<Vec<Vec2>> = match glyph {
                Glyph::Minimize => vec![vec![v(0.0, 6.5), v(12.0, 6.5)]],
                Glyph::Maximize => vec![vec![v(0.5, 0.5), v(11.5, 0.5), v(11.5, 11.5), v(0.5, 11.5), v(0.5, 0.5)]],
                Glyph::Restore => vec![vec![v(0.5, 3.5), v(8.5, 3.5), v(8.5, 11.5), v(0.5, 11.5), v(0.5, 3.5)], vec![v(3.5, 3.5), v(3.5, 0.5), v(11.5, 0.5), v(11.5, 8.5), v(8.5, 8.5)]],
                Glyph::Close => vec![vec![v(0.5, 0.5), v(11.5, 11.5)], vec![v(11.5, 0.5), v(0.5, 11.5)]],
            };
            let strokes: Vec<sturdy::ui::StrokePath> = paths.into_iter().map(|points| sturdy::ui::StrokePath { points, style: line(1.3, fg) }).collect();
            ui.stroke_paths(&d, &strokes);
        }
        ui.clicked(id)
    }

    /// Tells the OS where the title bar and its buttons are (so it can drag and resize the window). Runs every frame; the OS is only told when
    /// something changed.
    fn sync_window_regions(&mut self, ui: &mut Ui<'_>) {
        let rect = |ui: &Ui<'_>, id: &str| ui.element_bounds(id).map(|(p, s)| chrome::Rect::new(p.x, p.y, s.x, s.y));
        let bar = rect(ui, chrome::BAR_ID);
        let controls: Vec<chrome::Rect> = chrome::CONTROL_IDS.iter().filter_map(|id| rect(ui, id)).collect();
        let viewport = ui.viewport_size();
        let mut e = ui.engine();
        let Some(mut w) = e.primary_window_control() else { return };
        let regions = chrome::hit_test_regions(bar, &controls, w.is_maximized(), (viewport.x, viewport.y), &self.metrics);
        if self.last_regions.as_ref() != Some(&regions) {
            if let Err(err) = w.set_hit_test_regions(&regions) {
                tracing::warn!(error = %err, "could not set the window drag regions");
            }
            self.last_regions = Some(regions);
        }
    }

    // ------------------------------------------------------------------------------------------------------------ toolbar

    fn toolbar(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        let k = self.settings.keys.clone();
        let _bar = ui.element(&ElementDesc::new().id("toolbar".into()).width(Sizing::Grow).height(Sizing::Fixed(self.settings.layout.toolbar_height)).direction(Direction::LeftToRight).padding(Padding::symmetric(10, 6)).child_gap(6).border(Border { color: c(p.divider), bottom: 1, ..Border::default() }).align(ChildAlignment::new(AlignX::Left, AlignY::Center)));
        if button(ui, &p, "tb.devices", "Devices  v", self.menu == Menu::Devices) {
            self.menu = if self.menu == Menu::Devices { Menu::None } else { Menu::Devices };
            self.add_open = false;
        }
        divider(ui, &p);
        if button(ui, &p, "tb.select", &format!("Select  {}", k.select.label()), self.ws.tool == Tool::Select) {
            self.ws.tool = Tool::Select;
        }
        if button(ui, &p, "tb.split", &format!("Split  {}", k.split.label()), self.ws.tool == Tool::Split) {
            self.ws.tool = Tool::Split;
        }
        if button(ui, &p, "tb.leds", &format!("LEDs  {}", k.leds.label()), self.ws.tool == Tool::Leds) {
            self.ws.tool = Tool::Leds;
        }
        divider(ui, &p);
        if button(ui, &p, "tb.snap", if self.ws.snap { "Snap  on" } else { "Snap  off" }, self.ws.snap) {
            self.ws.snap = !self.ws.snap;
        }
        if button(ui, &p, "tb.fit", &format!("Fit  {}", k.fit.label()), false) {
            self.fit(ui);
        }
        spacer(ui);
        {
            use config::RuntimeChoice::*;
            let name = match self.settings.live.runtime {
                Auto => format!("Auto ({})", if self.resolved_runtime().gpu { "GPU" } else { "CPU" }),
                Cpu => "CPU".to_string(),
                Gpu => "GPU".to_string(),
            };
            if button(ui, &p, "tb.runtime", &format!("Effects on: {name}"), false) {
                self.cycle_runtime();
            }
        }
        if button(ui, &p, "tb.live", if self.live.is_some() { "Stop" } else { "Run on lights" }, self.live.is_some()) {
            self.toggle_live();
        }
        if button(ui, &p, "tb.save", "Save", false) {
            self.save();
        }
        if button(ui, &p, "tb.panel", if self.panel_open { "Panel  >" } else { "Panel  <" }, self.panel_open) {
            self.panel_open = !self.panel_open;
        }
    }

    pub(crate) fn toggle_live(&mut self) {
        if self.device_starting.is_some() {
            // still starting: Run again cancels
            self.device_starting = None;
            self.status = "Stopped.".into();
        } else if self.live.is_some() {
            self.stop_live();
        } else {
            self.start_live();
        }
    }

    pub(crate) fn save(&mut self) {
        self.status = match self.ws.save(&self.save_path) {
            Ok(()) => format!("Saved to {}", self.save_path.display()),
            Err(e) => format!("Could not save: {e}"),
        };
    }

    fn fit(&mut self, ui: &Ui<'_>) {
        let viewport = self.canvas_size(ui);
        let cs = &self.settings.canvas;
        self.ws.camera = match self.ws.editor.canvas.bounds() {
            Some(b) => self.ws.camera.fitted(b.min, b.max, viewport, cs.fit_margin_px, cs.fit_max_zoom),
            None => Camera { min_zoom: cs.min_zoom, max_zoom: cs.max_zoom, zoom: cs.default_zoom.clamp(cs.min_zoom, cs.max_zoom), ..Camera::default() },
        };
    }

    /// Brings the selection into view.
    pub(crate) fn fit_selection(&mut self, ui: &Ui<'_>) {
        let viewport = self.canvas_size(ui);
        let cs = &self.settings.canvas;
        if let Some(b) = self.ws.selection_bounds() {
            self.ws.camera = self.ws.camera.fitted(b.min, b.max, viewport, cs.fit_margin_px, cs.fit_max_zoom);
        }
    }

    /// The height under the toolbar, as the window left it last frame (`None` on the very first, before anything has been laid out).
    pub(crate) fn body_height(&self, ui: &Ui<'_>) -> Option<f32> {
        let (_, size) = ui.element_bounds("content")?;
        let h = size.y - self.settings.layout.toolbar_height;
        (h > 50.0).then_some(h.floor())
    }

    pub(crate) fn canvas_size(&self, ui: &Ui<'_>) -> [f32; 2] {
        ui.element_bounds(CANVAS_ID).map(|(_, s)| [s.x, s.y]).unwrap_or([1000.0, 600.0])
    }

    // ------------------------------------------------------------------------------------------------------------ menus

    fn menus(&mut self, ui: &mut Ui<'_>) {
        if self.menu != Menu::Devices {
            return;
        }
        let p = self.pal.clone();
        let (devices, scanning, note) = {
            let f = self.found.lock().unwrap();
            (f.devices.clone(), f.scanning, f.note.clone())
        };
        let mut chosen: Option<DeviceInfo> = None;
        let mut close = false;
        {
            let _menu = ui.element(&popup(&p, "menu.devices", FloatTarget::Element("tb.devices".into()), true, 250.0));
            if menu_row(ui, &p, "menu.add", "Add", true, true) {
                self.add_open = !self.add_open;
            }
            if ui.hovered("menu.add") {
                self.add_open = true;
            }
            if menu_row(ui, &p, "menu.address", &format!("Add by address...  {}", self.settings.keys.add_device.label()), false, true) {
                self.open_dialog();
                close = true;
            }
            if menu_row(ui, &p, "menu.rescan", if scanning { "Scanning..." } else { "Rescan devices" }, false, !scanning) {
                self.scan();
            }
            let selected_device = self.ws.selection.first().map(|z| z.object);
            if menu_row(ui, &p, "menu.remove", "Remove selected device", false, selected_device.is_some()) {
                if let Some(o) = selected_device {
                    self.ws.remove_device(o);
                    self.status = "Device removed from the canvas.".into();
                }
                close = true;
            }
            label(ui, &note, 11, p.text_muted);
        }
        if self.add_open {
            let _flyout = ui.element(&popup(&p, "menu.add.list", FloatTarget::Element("menu.add".into()), false, 330.0));
            if devices.is_empty() {
                label(ui, if scanning { "Looking for devices..." } else { "No devices found. Use \"Add by address\" for one on the network." }, 12, p.text_muted);
            }
            for (i, d) in devices.iter().enumerate() {
                let placed = self.ws.editor.object_of(&d.id).is_some();
                let name = format!("{}{}", d.name, if placed { "  (on canvas)" } else { "" });
                if menu_row(ui, &p, &format!("menu.add.{i}"), &name, false, !placed) {
                    chosen = Some(d.clone());
                }
            }
            if !self.settings.virtual_devices.is_empty() {
                label(ui, "VIRTUAL (for trying things out)", 10, p.text_muted);
            }
            for (i, v) in self.settings.virtual_devices.clone().iter().enumerate() {
                if menu_row(ui, &p, &format!("menu.virtual.{i}"), &v.name, false, true) {
                    self.virtual_count += 1;
                    chosen = Some(virtual_device(v, self.virtual_count));
                }
            }
        }
        if let Some(info) = chosen {
            self.place(&info);
            close = true;
        }
        if close || (ui.clicked_outside("menu.devices") && !ui.hovered("menu.add.list") && !ui.hovered("tb.devices")) {
            self.menu = Menu::None;
            self.add_open = false;
        }
    }

    /// Puts a device on the canvas at the middle of the view.
    pub(crate) fn place(&mut self, info: &DeviceInfo) {
        let at = self.ws.camera.center;
        self.ws.add_device(info, at);
        self.status = format!("Added {}. Drag it where you want it.", info.name);
    }

    // ------------------------------------------------------------------------------------------------------------ canvas

    fn canvas(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        let body_h = self.body_height(ui);
        let _canvas = ui.element(&ElementDesc::new().id(CANVAS_ID.into()).width(Sizing::Grow).height(body_h.map_or(Sizing::Grow, Sizing::Fixed)).clip(Clip::both()).cursor(if self.ws.tool == Tool::Split { Cursor::Default } else { Cursor::Auto }));
        let Some((origin, size)) = ui.element_bounds(CANVAS_ID) else { return };
        let viewport = [size.x, size.y];
        if self.menu == Menu::None && self.dialog.is_none() && self.import.is_none() {
            self.canvas_input(ui, origin, viewport);
        }
        self.draw_grid(ui, viewport);
        self.draw_zones(ui, viewport);
        self.draw_overlays(ui, viewport);
        self.draw_handle(ui, viewport);
        self.draw_points(ui, viewport);
    }

    fn canvas_input(&mut self, ui: &mut Ui<'_>, origin: Vec2, viewport: [f32; 2]) {
        let cs = self.settings.canvas.clone();
        let e = ui.engine();
        let input = e.input();
        let mouse = input.mouse_position();
        let local = mouse - origin;
        let inside = local.x >= 0.0 && local.y >= 0.0 && local.x <= viewport[0] && local.y <= viewport[1];
        let (wheel, left_pressed, left_down, left_released, middle_down) = (input.wheel_delta().y, input.mouse_just_pressed(MouseButton::Left), input.mouse_down(MouseButton::Left), input.mouse_just_released(MouseButton::Left), input.mouse_down(MouseButton::Middle));
        let mods = input.modifiers();
        let delta = mouse - self.last_mouse;
        self.last_mouse = mouse;
        drop(e);

        let local = [local.x, local.y];
        let world = self.ws.camera.screen_to_world(local, viewport);
        // shaders can follow the pointer
        if let Some(live) = &self.live {
            live.set_pointer(inside.then_some(world), left_down);
        }
        let radius = cs.pick_radius_px / self.ws.camera.zoom;
        if inside && wheel != 0.0 {
            self.ws.camera.zoom_at(local, viewport, cs.wheel_zoom_step.powf(wheel));
            // the wheel is the canvas's now: nothing else under the pointer (a scrolling panel) should move with it
            ui.clear_pointer_scroll_delta();
        }
        if middle_down && (inside || self.canvas_down) {
            self.ws.camera.pan_by_pixels(delta.x, delta.y);
        }
        self.ws.angle_snap = mods.shift.then_some(cs.rotate_step_degrees);
        let lift = cs.handle_offset_px / self.ws.camera.zoom;
        if left_pressed && inside && self.ws.press_handle(world, (cs.handle_px + 3.0) / self.ws.camera.zoom, lift) {
            self.canvas_down = true;
        } else if left_pressed && inside && self.ws.press_point(world, (cs.handle_px + 5.0) / self.ws.camera.zoom) {
            self.canvas_down = true;
        } else if left_pressed && inside {
            self.canvas_down = true;
            match self.ws.press(world, radius, mods.shift, mods.control) {
                Pressed::Cut(a, b) => {
                    let (la, lb) = (self.ws.editor.zone(a).map_or(0, |z| z.1.len()), self.ws.editor.zone(b).map_or(0, |z| z.1.len()));
                    self.status = format!("Cut into {la} + {lb} LEDs. Drag either piece on its own.");
                }
                Pressed::Refused(why) => self.status = why,
                Pressed::Selected(id) => {
                    if let Some((o, z)) = self.ws.editor.zone(id) {
                        self.status = format!("{} / {}: {} of channel {}", o.name, z.name, crate::panel::pixel_text(z), z.channel);
                    }
                    self.cut_at = (self.ws.editor.zone(id).map_or(2, |z| z.1.len()) / 2).max(1);
                }
                _ => {}
            }
        }
        if left_down && self.canvas_down {
            self.ws.drag(world, [delta.x, delta.y]);
        }
        if left_released {
            self.canvas_down = false;
            self.ws.release();
        }
        if inside && !self.ws.dragging() {
            self.ws.hover_at(world, radius);
        }
    }

    fn draw_grid(&self, ui: &mut Ui<'_>, viewport: [f32; 2]) {
        let (cs, p) = (&self.settings.canvas, &self.pal);
        let spec = GridSpec { unit: cs.grid_unit, min_spacing_px: cs.grid_min_spacing_px, major_every: cs.grid_major_every };
        let quads: Vec<FillQuad> = grid::dots(&self.ws.camera, viewport, cs.max_dots, &spec).iter().map(|d| if d.major { quad(d.screen, cs.dot_major_px, p.dot_major, true) } else { quad(d.screen, cs.dot_px, p.dot, true) }).collect();
        ui.fill_quads(&layer("canvas.grid", 1, viewport), &quads);
    }

    fn draw_zones(&self, ui: &mut Ui<'_>, viewport: [f32; 2]) {
        let (cs, p, cam) = (&self.settings.canvas, &self.pal, &self.ws.camera);
        let led_size = (cam.zoom * cs.led_size_ratio).clamp(cs.led_min_px, cs.led_max_px);
        let mut bodies: Vec<sturdy::ui::StrokePath> = Vec::new();
        let mut leds: Vec<FillQuad> = Vec::new();
        let mut outlines: Vec<sturdy::ui::StrokePath> = Vec::new();
        // LEDs that groups have taken over are drawn by the groups, not where they were
        let claimed = self.ws.editor.claimed();
        let away = self.live.as_ref().map(|l| l.offline().clone()).unwrap_or_default();
        for id in self.ws.editor.zone_ids() {
            let Some((object, zone)) = self.ws.editor.zone(id) else { continue };
            if !object.enabled || !zone.enabled {
                continue;
            }
            let all_pts: Vec<[f32; 2]> = self.ws.editor.leds(id).into_iter().map(|q| cam.world_to_screen(q, viewport)).collect();
            let shown: Vec<usize> = (0..all_pts.len()).filter(|i| !self.ws.editor.is_claimed(id, *i, &claimed)).collect();
            if shown.is_empty() {
                continue;
            }
            let whole = shown.len() == all_pts.len();
            let pts: Vec<[f32; 2]> = shown.iter().map(|i| all_pts[*i]).collect();
            let selected = self.ws.selection.contains(&id);
            let hovered = self.ws.hover.map(Hit::zone) == Some(id);
            // blocks of one strip are told apart by colour
            let base = p.block(id.zone + id.object);
            let is_away = away.contains(&object.fixture);
            let tint = if is_away { alpha(base, 0.3) } else if selected { mix(base, [1.0; 4], 0.25) } else if hovered { mix(base, [1.0; 4], 0.12) } else { base };
            if whole && matches!(zone.layout, canvas::ZoneLayout::Line { .. }) && pts.len() > 1 {
                bodies.push(sturdy::ui::StrokePath { points: pts.iter().map(|q| Vec2::new(q[0], q[1])).collect(), style: line(if selected { 3.0 } else { 2.0 }, alpha(tint, 0.45)) });
            }
            let hot_led = match self.ws.hover {
                Some(Hit::Led { zone: z, led }) if z == id => Some(led),
                _ => None,
            };
            // while the lights run, each LED is drawn in the colour it is showing
            let showing = if is_away { None } else { self.colours.get(&(object.fixture.clone(), zone.name.clone())) };
            for (&i, q) in shown.iter().zip(pts.iter()) {
                let col = showing.and_then(|s| s.get(i)).map_or(tint, |c| [c.r.clamp(0.0, 1.0), c.g.clamp(0.0, 1.0), c.b.clamp(0.0, 1.0), 1.0]);
                leds.push(quad(*q, if hot_led == Some(i) { led_size * 1.5 } else { led_size }, col, true));
            }
            if selected {
                if let Some(r) = canvas::Rect::from_points(pts.iter().copied()) {
                    let pad = led_size * 0.5 + 6.0;
                    let (a, b) = ([r.min[0] - pad, r.min[1] - pad], [r.max[0] + pad, r.max[1] + pad]);
                    outlines.push(sturdy::ui::StrokePath { points: [a, [b[0], a[1]], b, [a[0], b[1]], a].iter().map(|q| Vec2::new(q[0], q[1])).collect(), style: StrokeStyle { dash_length: 6.0, dash_gap: 4.0, ..line(1.2, alpha(p.accent, 0.9)) } });
                }
            }
        }
        // the LEDs picked with the LED tool: a halo round each, behind it, and a line through them in the order they were picked
        if !self.ws.led_sel.is_empty() {
            let picked: Vec<[f32; 2]> = self.ws.led_sel.iter().filter_map(|(z, i)| self.ws.editor.leds(*z).get(*i).map(|w| cam.world_to_screen(*w, viewport))).collect();
            let halos: Vec<FillQuad> = picked.iter().map(|q| quad(*q, led_size * 2.0, p.accent, true)).collect();
            ui.fill_quads(&layer("canvas.picks", 2, viewport), &halos);
            if picked.len() > 1 {
                ui.stroke_polyline(&layer("canvas.pickpath", 4, viewport), &picked.iter().map(|q| Vec2::new(q[0], q[1])).collect::<Vec<_>>(), line(1.5, alpha(p.accent, 0.85)));
            }
        }
        if let Some((a, b)) = self.ws.band() {
            let (sa, sb) = (cam.world_to_screen(a, viewport), cam.world_to_screen(b, viewport));
            let corners = [sa, [sb[0], sa[1]], sb, [sa[0], sb[1]], sa];
            outlines.push(sturdy::ui::StrokePath { points: corners.iter().map(|q| Vec2::new(q[0], q[1])).collect(), style: StrokeStyle { dash_length: 5.0, dash_gap: 4.0, ..line(1.3, alpha(p.accent, 0.95)) } });
        }
        if !bodies.is_empty() {
            ui.stroke_paths(&layer("canvas.bodies", 2, viewport), &bodies);
        }
        if !leds.is_empty() {
            ui.fill_quads(&layer("canvas.leds", 3, viewport), &leds);
        }
        if !outlines.is_empty() {
            ui.stroke_paths(&layer("canvas.selection", 4, viewport), &outlines);
        }
    }

    /// The markers of the effects' points (the middle of a ripple, of a swirl): drag one to move that centre, say onto the middle of a fan.
    fn draw_points(&mut self, ui: &mut Ui<'_>, viewport: [f32; 2]) {
        let (p, cam) = (self.pal.clone(), self.ws.camera);
        let size = 26.0;
        let moving = self.ws.moving_point().map(|(l, n)| (l, n.to_string()));
        let on_layers_tab = self.screen == Screen::Canvas && self.tab == Tab::Layers;
        for h in self.ws.points.clone() {
            let s = cam.world_to_screen(h.at, viewport);
            if s[0] < -size || s[1] < -size || s[0] > viewport[0] + size || s[1] > viewport[1] + size {
                continue;
            }
            let active = moving.as_ref().is_some_and(|(l, n)| *l == h.layer && *n == h.name) || (on_layers_tab && self.sel_layer == h.layer);
            let colour = if active { p.accent } else { p.text };
            let id = format!("point.{}.{}", h.layer, h.name);
            let mut f = Floating::new(FloatTarget::Parent);
            f.clip_to_target = true;
            f.z_index = 9;
            f.capture_pointer = false;
            f.element_attach_point = sturdy::ui::AttachPoint::LeftTop;
            f.parent_attach_point = sturdy::ui::AttachPoint::LeftTop;
            f.offset = Vec2::new(s[0] - size * 0.5, s[1] - size * 0.5);
            {
                let _m = ui.element(&ElementDesc::new().id(id.clone()).width(Sizing::Fixed(size)).height(Sizing::Fixed(size)).floating(Some(f)));
                if !self.icons.draw(ui, &format!("{id}.icon"), crate::icons::Icon::Center, colour, size) {
                    label(ui, "+", 16, colour);
                }
            }
            let layer_name = self.ws.layers.list.get(h.layer).map(|l| l.name.clone()).unwrap_or_default();
            self.float_label(ui, format!("{id}.name"), s[0] + size * 0.5 + 2.0, s[1] - 8.0, &format!("{layer_name}: {}", h.name), colour, 11);
        }
    }

    /// The rotation handle: a knob on a stalk above the selection, as in a CAD program. Drag it to turn what is selected about its middle;
    /// hold Shift to turn in steps.
    fn draw_handle(&self, ui: &mut Ui<'_>, viewport: [f32; 2]) {
        let (cs, p, cam) = (&self.settings.canvas, &self.pal, &self.ws.camera);
        if self.ws.tool != Tool::Select || self.ws.selection.is_empty() {
            return;
        }
        let lift = cs.handle_offset_px / cam.zoom;
        let (Some(h), Some(top)) = (self.ws.handle_position(lift), self.ws.handle_position(0.0)) else { return };
        let (hs, ts) = (cam.world_to_screen(h, viewport), cam.world_to_screen(top, viewport));
        let turning = self.ws.turning();
        let mouse = self.last_mouse - ui.element_bounds(CANVAS_ID).map_or(Vec2::ZERO, |(o, _)| o);
        let hot = turning.is_some() || (mouse.x - hs[0]).hypot(mouse.y - hs[1]) <= cs.handle_px + 3.0;
        ui.stroke_polyline(&layer("canvas.handle.stalk", 7, viewport), &[Vec2::new(ts[0], ts[1]), Vec2::new(hs[0], hs[1])], line(1.5, alpha(p.accent, 0.8)));
        let ring = quad(hs, cs.handle_px * 2.0 + 2.0, p.accent, true);
        let fill = quad(hs, cs.handle_px * 2.0 - 2.0, if hot { p.accent } else { p.canvas }, true);
        ui.fill_quads(&layer("canvas.handle.dot", 8, viewport), &[ring, fill]);
        if let Some(deg) = turning {
            self.float_label(ui, "handle.angle".into(), hs[0] + cs.handle_px + 8.0, hs[1] - 8.0, &format!("{deg:.1} deg"), p.text, 12);
        }
    }

    /// Labels, and the cut preview of the split tool.
    fn draw_overlays(&self, ui: &mut Ui<'_>, viewport: [f32; 2]) {
        let (cam, p) = (&self.ws.camera, &self.pal);
        if self.ws.tool == Tool::Split && !self.ws.dragging() {
            if let Some(h) = self.ws.hover {
                let id = h.zone();
                let leds = self.ws.editor.leds(id);
                let Some(world) = self.cursor_world(ui, viewport) else { return };
                if let Some(cut) = self.ws.editor.grid_cut(id, world) {
                    if let Some((p0, p1)) = self.ws.editor.grid_cut_line(id, cut) {
                        let (s0, s1) = (cam.world_to_screen(p0, viewport), cam.world_to_screen(p1, viewport));
                        ui.stroke_polyline(&layer("canvas.cut", 5, viewport), &[Vec2::new(s0[0], s0[1]), Vec2::new(s1[0], s1[1])], line(2.5, p.danger));
                    }
                } else if let Some(cut) = self.ws.editor.cut_index(id, world) {
                    let (a, b) = (leds[cut - 1], leds[cut]);
                    let mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
                    let dir = [b[0] - a[0], b[1] - a[1]];
                    let len = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt().max(1e-6);
                    let normal = [-dir[1] / len, dir[0] / len];
                    // the cut mark reaches about a LED-width either side
                    let reach = len * 0.9;
                    let p0 = cam.world_to_screen([mid[0] + normal[0] * reach, mid[1] + normal[1] * reach], viewport);
                    let p1 = cam.world_to_screen([mid[0] - normal[0] * reach, mid[1] - normal[1] * reach], viewport);
                    ui.stroke_polyline(&layer("canvas.cut", 5, viewport), &[Vec2::new(p0[0], p0[1]), Vec2::new(p1[0], p1[1])], line(2.5, p.danger));
                }
            }
        }
        if cam.zoom < self.settings.canvas.label_min_zoom {
            return;
        }
        // one title per device, above everything it has; and a small tag on each block of a split device, at the block's first LED
        for (oi, object) in self.ws.editor.canvas.objects.iter().enumerate() {
            let ids: Vec<ZoneId> = (0..object.zones.len()).map(|zone| ZoneId { object: oi, zone }).collect();
            let all: Vec<[f32; 2]> = ids.iter().flat_map(|id| self.ws.editor.leds(*id)).collect();
            let Some(r) = canvas::Rect::from_points(all.iter().copied()) else { continue };
            let total: usize = object.zones.iter().map(|z| z.len()).sum();
            let at = cam.world_to_screen([r.min[0], r.max[1]], viewport);
            self.float_label(ui, format!("title.{oi}"), at[0], at[1] - 26.0, &format!("{}  ({} LEDs){}", object.name, total, if self.live.as_ref().is_some_and(|l| l.offline().contains(&object.fixture)) { "  - offline" } else { "" }), p.text, 12);
            if object.zones.len() > 1 {
                for id in ids {
                    let Some((_, zone)) = self.ws.editor.zone(id) else { continue };
                    let Some(first) = self.ws.editor.leds(id).first().copied() else { continue };
                    let q = cam.world_to_screen(first, viewport);
                    let tag = format!("{}  {}", zone.name, crate::panel::pixel_text(zone));
                    self.float_label(ui, format!("tag.{}.{}", id.object, id.zone), q[0] - 4.0, q[1] + 10.0, &tag, p.block(id.zone + id.object), 11);
                }
            }
        }
    }

    /// A text label at canvas-local pixel `(x, y)` (its top-left), drawn above the grid and shapes.
    fn float_label(&self, ui: &mut Ui<'_>, id: String, x: f32, y: f32, text: &str, col: Colour, size: u16) {
        let mut f = Floating::new(FloatTarget::Parent);
        f.clip_to_target = true;
        f.z_index = 6;
        f.capture_pointer = false;
        f.element_attach_point = sturdy::ui::AttachPoint::LeftTop;
        f.parent_attach_point = sturdy::ui::AttachPoint::LeftTop;
        f.offset = Vec2::new(x, y);
        let _l = ui.element(&ElementDesc::new().id(id).width(Sizing::Fit).height(Sizing::Fit).floating(Some(f)));
        label(ui, text, size, col);
    }

    fn cursor_world(&self, ui: &Ui<'_>, viewport: [f32; 2]) -> Option<[f32; 2]> {
        let (origin, _) = ui.element_bounds(CANVAS_ID)?;
        let m = self.last_mouse - origin;
        Some(self.ws.camera.screen_to_world([m.x, m.y], viewport))
    }

    // ------------------------------------------------------------------------------------------------------------ status, keys

    fn status_bar(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        let viewport = self.canvas_size(ui);
        let world = self.cursor_world(ui, viewport).unwrap_or([0.0, 0.0]);
        let live = self.live.as_ref().map(|l| (l.status(), l.stats()));
        let _bar = ui.element(&ElementDesc::new().id("status".into()).width(Sizing::Grow).height(Sizing::Fixed(self.settings.layout.status_height)).direction(Direction::LeftToRight).padding(Padding::symmetric(12, 0)).child_gap(16).background(c(p.bar)).border(Border { color: c(p.divider), top: 1, ..Border::default() }).align(ChildAlignment::new(AlignX::Left, AlignY::Center)));
        label(ui, &self.status, 12, p.text_muted);
        if let Some((status, st)) = live {
            label(ui, &status, 12, p.accent);
            // the lights have their own clock: this is what they are getting, whatever the window is doing
            let text = format!("Lights {:.0} fps ({:.1} ms a frame)", st.fps, st.frame_ms);
            label(ui, &text, 12, if st.on_target() { p.text_muted } else { p.danger });
        }
        spacer(ui);
        let n = self.ws.editor.canvas.objects.len();
        label(ui, &format!("({:.1}, {:.1})   {:.0}%   {} device{}", world[0], world[1], self.ws.camera.zoom / self.settings.canvas.default_zoom * 100.0, n, if n == 1 { "" } else { "s" }), 12, p.text_muted);
    }

    pub(crate) fn open_dialog(&mut self) {
        if self.dialog.is_none() {
            self.dialog = Some(Dialog::new());
        }
    }

    fn keys(&mut self, ui: &mut Ui<'_>) {
        if self.screen != Screen::Canvas || ui.text_input().composing || ui.focused() || self.dialog.is_some() || self.import.is_some() {
            return;
        }
        let k = self.settings.keys.clone();
        let hit = {
            let e = ui.engine();
            let i = e.input();
            [&k.select, &k.split, &k.leds, &k.fit, &k.snap, &k.rotate, &k.rotate_back, &k.merge, &k.delete, &k.cancel, &k.save, &k.live, &k.add_device].map(|b| keymap::pressed(&i, b))
        };
        let [select, split, leds_key, fit, snap, rotate, rotate_back, merge, delete, cancel, save, live, add] = hit;
        let step = self.settings.canvas.rotate_step_degrees;
        if save {
            self.save();
        }
        if split {
            self.ws.tool = Tool::Split;
        }
        if select {
            self.ws.tool = Tool::Select;
        }
        if leds_key {
            self.ws.tool = Tool::Leds;
        }
        if fit {
            self.fit(ui);
        }
        if snap {
            self.ws.snap = !self.ws.snap;
        }
        if rotate {
            self.ws.rotate_selected(step);
        }
        if rotate_back {
            self.ws.rotate_selected(-step);
        }
        if merge && self.ws.selection.len() == 2 {
            self.status = match self.ws.merge_selected() {
                Ok(_) => "Joined back into one strip.".into(),
                Err(e) => e.to_string(),
            };
        }
        if delete {
            if let Some(o) = self.ws.selection.first().map(|z| z.object) {
                self.ws.remove_device(o);
            }
        }
        if live {
            self.toggle_live();
        }
        if add {
            self.open_dialog();
        }
        if cancel {
            self.menu = Menu::None;
            self.ws.selection.clear();
            self.ws.tool = Tool::Select;
        }
    }
}

#[derive(Clone, Copy)]
enum Glyph {
    Minimize,
    Maximize,
    Restore,
    Close,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::{Gpu, Kind};

    fn gui(settings: Settings) -> Gui {
        let gpus = vec![
            Gpu { name: "Card".into(), stable_id: "id-card".into(), physical_device_id: "u1".into(), kind: Kind::Discrete },
            Gpu { name: "Integrated".into(), stable_id: "id-igpu".into(), physical_device_id: "u2".into(), kind: Kind::Integrated },
        ];
        let mut g = Gui::new(Workspace::default(), std::env::temp_dir().join("spectrify-test-ws.json"), settings, None, None, Arc::default(), gpus, Arc::default());
        // never the user's own file
        g.settings_path = std::env::temp_dir().join(format!("spectrify-gui-test-{}-{:?}.json", std::process::id(), std::thread::current().id()));
        g
    }

    fn changed(g: &Gui, f: impl FnOnce(&mut Settings)) -> Settings {
        let mut s = g.settings.clone();
        f(&mut s);
        s
    }

    #[test]
    fn a_change_of_gpu_is_a_request_to_the_window_loop_not_a_restart() {
        let mut g = gui(Settings::default());
        assert_eq!(g.take_gpu_switch(), None, "nothing asked");
        // the effects' GPU is a process of its own: choosing it does not touch the window
        let s = changed(&g, |s| s.live.gpu = "integrated".into());
        g.use_settings(s);
        assert_eq!(g.take_gpu_switch(), None, "the window stays where it is");
        let s = changed(&g, |s| s.window.gpu = "integrated".into());
        g.use_settings(s);
        assert_eq!(g.take_gpu_switch(), Some(Some("id-igpu".to_string())), "the window goes to the GPU that was chosen for it");
        assert_eq!(g.take_gpu_switch(), None, "asked once");
        let s = changed(&g, |s| s.window.gpu = String::new());
        g.use_settings(s);
        assert_eq!(g.take_gpu_switch(), Some(Some("id-card".to_string())), "automatic is the discrete GPU");
        g.gpu_switched("Now on Card.".into());
        assert_eq!(g.status, "Now on Card.");
        std::fs::remove_file(&g.settings_path).ok();
    }

    #[test]
    fn the_window_the_fonts_the_shaders_folder_and_the_scan_follow_their_settings_at_once() {
        let mut g = gui(Settings::default());
        g.fonts_ready = true;
        g.window_dirty = false;
        let dir = std::env::temp_dir().join(format!("spectrify-gui-shaders-{}", std::process::id()));
        let s = changed(&g, |s| {
            s.window.title = "Renamed".into();
            s.window.width = 1000;
            s.fonts = vec!["Some Font".into()];
            s.shaders.folder = dir.display().to_string();
            s.scan.backends = vec!["lan".into()];
        });
        g.use_settings(s);
        assert!(g.window_dirty && g.window_resize, "the OS window is told its title and size");
        assert!(!g.fonts_ready, "the fonts are looked up again");
        assert_eq!(g.library.dir(), dir);
        assert!(g.scan_devices.discover_lan && !g.scan_devices.gpu && !g.scan_devices.linux_leds, "the next scan looks only where it was told to");
        // a title alone does not resize the window again
        g.window_resize = false;
        let s = changed(&g, |s| s.window.title = "Again".into());
        g.use_settings(s);
        assert!(g.window_dirty && !g.window_resize);
        std::fs::remove_file(&g.settings_path).ok();
    }

    #[test]
    fn the_limit_the_window_loop_reads_follows_the_setting() {
        let mut g = gui(Settings::default());
        let s = changed(&g, |s| s.live.gpu_frame_limit = 144.0);
        g.use_settings(s);
        assert_eq!(f32::from_bits(g.gpu_frame_limit.load(std::sync::atomic::Ordering::Relaxed)), 144.0);
        std::fs::remove_file(&g.settings_path).ok();
    }
}

/// What this computer calls itself on the network.
fn computer_name() -> String {
    std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")).ok().filter(|n| !n.is_empty()).or_else(|| std::fs::read_to_string("/etc/hostname").ok().map(|n| n.trim().to_string()).filter(|n| !n.is_empty())).unwrap_or_else(|| "Spectrify".into())
}
