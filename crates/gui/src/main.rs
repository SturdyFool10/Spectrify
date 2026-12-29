//! `spectrify-gui`: the editor window; `spectrify-gui --daemon` runs with no window (see `gui::daemon`).

use gui::app::{workspace_path, Gui};
use gui::settings::Settings;
use gui::workspace::Workspace;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use sturdy::prelude::*;

struct App {
    gui: Arc<Mutex<Gui>>,
    min_size: (u32, u32),
    /// Computes effects on the GPU for the editor's layers; its jobs are run from this window's frames.
    host: Arc<Mutex<runtime_gpu::GpuHost>>,
    gpu_live: Arc<AtomicBool>,
    /// The window's rate while the GPU computes effects (`live.gpu_frame_limit`, changeable while running; f32 bits).
    gpu_frame_limit: Arc<AtomicU32>,
    tuned_limit: f32,
    /// The window's presentation as it was, to go back to when effects leave the GPU.
    base: Option<sturdy::render::PresentationSettings>,
    tuned: bool,
}

impl App {
    /// While effects run on the GPU, the window is drawn without waiting for the display, since every GPU job waits for a frame.
    fn tune(&mut self, engine: &mut Engine<'_>, frame: &Frame) {
        let want = self.gpu_live.load(Ordering::Relaxed);
        let limit = f32::from_bits(self.gpu_frame_limit.load(Ordering::Relaxed));
        if want == self.tuned && self.base.is_some() && (!want || limit == self.tuned_limit) {
            return;
        }
        self.tuned = want;
        self.tuned_limit = limit;
        let surface = sturdy::render::SurfaceHandle::from_window_id(frame.window_id);
        // At rest the window is drawn once per refresh of the display, evenly: an unlimited rate would draw hundreds of frames nobody sees, and a
        // preview worked out for every one of them would be hundreds of times the work.
        let base = self
            .base
            .get_or_insert_with(|| {
                let mut s = engine.presentation_settings(surface);
                s.frame_rate_limit = sturdy::render::FrameRateLimit::MatchDisplay;
                s
            })
            .clone();
        let mut s = base;
        if want {
            s.vsync = sturdy::VSync::Off;
            s.variable_refresh = sturdy::VariableRefresh::Disabled;
            s.frame_rate_limit = sturdy::render::FrameRateLimit::Fps(limit as f64);
            s.latency = sturdy::LatencyMode::Low;
        }
        if let Err(e) = engine.set_presentation_settings(surface, s) {
            logger::engine_error("could not change the window's presentation", &format!("{e:?}"));
        }
    }
}

impl GameLogic for App {
    fn init(&mut self, engine: &mut Engine<'_>) -> Result<(), Error> {
        self.host.lock().unwrap().attach(engine);
        let gui = self.gui.clone();
        sturdy::ui::install_draw_hook(move |ui| gui.lock().unwrap().frame(ui));
        if let Some(mut w) = engine.primary_window_control() {
            let _ = w.set_minimum_size(sturdy::glam::UVec2::new(self.min_size.0, self.min_size.1));
        }
        Ok(())
    }

    fn frame(&mut self, engine: &mut Engine<'_>, frame: &Frame) -> Option<FrameDescription> {
        // a GPU chosen in the settings: the device is replaced between frames, here, and what was built on the old one is let go
        let switch = self.gui.lock().unwrap().take_gpu_switch();
        if let Some(adapter) = switch {
            let mut request = sturdy::device::DeviceRequest::new().preference(sturdy::device::DevicePreference::HighPerformance);
            if let Some(id) = adapter {
                request = request.adapter(id);
            }
            let result = engine.switch_device(&request);
            self.host.lock().unwrap().reset();
            self.base = None;
            self.tuned = false;
            let said = match result.outcome {
                sturdy::device::SwitchOutcome::Switched => format!("Now on {}.", result.adapter_name),
                sturdy::device::SwitchOutcome::SwitchedWithFallback(why) => format!("Now on {} ({why}).", result.adapter_name),
                sturdy::device::SwitchOutcome::Failed(why) => format!("Could not change the GPU: {why}. Still on {}.", result.adapter_name),
            };
            self.gui.lock().unwrap().gpu_switched(said);
        }
        self.host.lock().unwrap().service(engine, frame);
        self.tune(engine, frame);
        Some(FrameDescription::ui_only())
    }
}

fn main() -> std::process::ExitCode {
    logger::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("spectrify-gui                 the editor window\nspectrify-gui --daemon        no window: listens for another computer to take control of this computer's lights, and runs the saved layers on them\n                              when none has for a while (see Settings > Startup & Daemon)");
        return std::process::ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--daemon") {
        return gui::daemon::run_daemon();
    }
    let (settings, note) = Settings::load(&Settings::path());
    let path = workspace_path();
    // SPECTRIFY_GUI_DEMO=1 opens an example layout instead of the saved one (and never overwrites the saved one unless you press Save).
    let mut ws = if std::env::var_os("SPECTRIFY_GUI_DEMO").is_some() {
        Workspace::demo()
    } else {
        Workspace::load(&path).unwrap_or_else(|_| {
            let mut w = Workspace::default();
            w.snap = settings.canvas.snap;
            w.camera.zoom = settings.canvas.default_zoom;
            w
        })
    };
    ws.apply(&settings.canvas);
    // which GPU the window is drawn on: the one chosen in gui.json, else a discrete one if there is one (the effects have a GPU of their own)
    let gpus = gui::gpu::installed();
    let window_gpu = gui::gpu::window_gpu(&gpus, &settings.window.gpu).cloned();
    for (name, chosen) in [("window.gpu", &settings.window.gpu), ("live.gpu", &settings.live.gpu)] {
        if !chosen.trim().is_empty() && gui::gpu::find(&gpus, chosen).is_none() {
            tracing::warn!("gui.json {name} `{chosen}` matches none of: {}", gpus.iter().map(|g| g.name.as_str()).collect::<Vec<_>>().join(", "));
        }
    }
    let w = settings.window.clone();
    let host = Arc::new(Mutex::new(runtime_gpu::GpuHost::embedded()));
    let gpu_live = Arc::new(AtomicBool::new(false));
    let limit = Arc::new(AtomicU32::new(settings.live.gpu_frame_limit.max(30.0).to_bits()));
    let gui = Arc::new(Mutex::new(Gui::new(ws, path, settings, note, Some(host.clone()), gpu_live.clone(), gpus, limit.clone())));
    let mut config = RuntimeConfig::new(&w.title).app_id("spectrify").size(w.width, w.height).decorated(false);
    if let Some(g) = &window_gpu {
        config = config.device_request(sturdy::device::DeviceRequest::new().adapter(g.stable_id.clone()).preference(sturdy::device::DevicePreference::HighPerformance));
    }
    sturdy::run(config, App { gui, min_size: (w.min_width, w.min_height), host, gpu_live, gpu_frame_limit: limit, tuned_limit: 0.0, base: None, tuned: false })
}
