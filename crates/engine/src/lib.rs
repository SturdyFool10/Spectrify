//! The runtime that ties everything together.
//!
//! * [`rgb::Fixture`]s (a device of any backend) are placed on the [`canvas::Canvas`].
//! * A [`Scene`] says which [`effects::EffectSpec`] runs where: a default, and overrides per object or zone.
//! * Every frame the engine groups zones by effect, evaluates each effect **only at the LED positions of its
//!   zones** on the chosen [`effects::Runtime`] (CPU or GPU, same Slang source), and hands each fixture the colours
//!   for its LEDs. Fixtures do the rest (resampling, colour model, pacing, scheduling...).

pub use effects::{Override, Scene};

use canvas::{Canvas, Object, SamplePlan};
use effects::{stdlib, AudioTracker, Compiled, EffectSpec, FrameInputs, Layer, Program, Runtime};
use rgb::{AudioFrame, Color, Fixture, Frame};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("{0}")]
    Compile(#[from] slang::CompileError),
    #[error("{0}")]
    Runtime(#[from] effects::RuntimeError),
    #[error("effect program: {0}")]
    Program(#[from] effects::ParamError),
}

struct Loaded {
    program: Program,
    /// The runtime's handle once the effect has been compiled and loaded; standard effects wait until a scene needs them.
    handle: Option<usize>,
}

/// Zones that share an effect, ready to evaluate.
struct Group {
    spec: EffectSpec,
    plan: SamplePlan,
    /// The effect's per-LED memory (`//! state`), kept between frames; fresh whenever the groups are rebuilt.
    state: Vec<f32>,
}

fn offline_zone(canvas: &Canvas, offline: &HashSet<String>, object: usize, zone: usize) -> bool {
    let o = &canvas.objects[object];
    if offline.contains(&o.fixture) {
        return true;
    }
    match &o.zones[zone].group {
        Some(g) => !g.members.is_empty() && g.members.iter().all(|m| offline.contains(&m.fixture)),
        None => false,
    }
}

/// How long after the sound stops (or before any has been heard) the layers that react to it keep showing.
pub const SOUND_TIMEOUT: f32 = 1.0;

/// What counts as sound in a frame of audio rather than the hiss of a quiet input.
fn is_sound(f: &AudioFrame) -> bool {
    f.level > 0.004 || f.peak > 0.02
}

/// A layer and the samples it covers, composited over the base colours after them.
struct LayerGroup {
    layer: Layer,
    plan: SamplePlan,
    state: Vec<f32>,
}

struct State {
    runtime: Box<dyn Runtime>,
    compiler: slang::Compiler,
    programs: HashMap<String, Loaded>,
    canvas: Canvas,
    scene: Scene,
    fixtures: HashMap<String, Fixture>,
    tracker: AudioTracker,
    pending_audio: Option<AudioFrame>,
    /// Seconds since sound was last heard (a frame with something in it). Layers that react to sound step aside once this passes
    /// [`SOUND_TIMEOUT`]: with the sound off they act as though they were not there, and the layers under them show.
    since_sound: f32,
    /// Devices that are not there (a computer that is off): their lights are not computed. The canvas keeps them, and what the others see of it.
    offline: HashSet<String>,
    plan: SamplePlan,
    groups: Vec<Group>,
    layers: Vec<LayerGroup>,
    /// Canvas or scene changed since `groups` was built.
    dirty: bool,
    frame: u32,
    out: Vec<[f32; 4]>,
    /// What the last frame computed for every LED of the canvas, by (fixture, zone): shared so a UI can read it without waiting for the frame clock.
    preview: Arc<Mutex<Preview>>,
    /// Where the editor's pointer is, for effects that follow it (also shared, for the same reason).
    pointer: Arc<Mutex<(Option<[f32; 2]>, bool)>>,
    warned: std::collections::HashSet<String>,
    /// Effects that failed to compile when first used: not tried again every frame (a compile is slow and costs memory) until a new version is registered.
    failed: std::collections::HashSet<String>,
}

#[derive(Clone)]
pub struct Engine {
    state: Arc<Mutex<State>>,
    fps: f32,
    stats: Arc<Mutex<Stats>>,
    preview: Arc<Mutex<Preview>>,
    pointer: Arc<Mutex<(Option<[f32; 2]>, bool)>>,
}

/// How the frame clock is doing, as of its last frames (see [`Engine::stats`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    /// Frames per second actually produced (smoothed over the last few dozen).
    pub fps: f32,
    /// What the clock is aiming for.
    pub target_fps: f32,
    /// How long a frame takes to compute and hand to the fixtures, milliseconds (smoothed), and the worst of the last second.
    pub frame_ms: f32,
    pub worst_ms: f32,
    /// Frames that took longer than their slot, so the next started late.
    pub late: u64,
    pub frames: u64,
}

impl Stats {
    /// Whether the clock is keeping up: within a few percent of its target, once it has had time to settle.
    pub fn on_target(&self) -> bool {
        self.frames < 30 || self.fps >= self.target_fps * 0.95
    }
}

/// Colours of every LED by `(fixture id, zone name)`.
pub type Preview = HashMap<(String, String), Vec<Color>>;

impl Engine {
    /// Standard effects are compiled and loaded up front, so a bad runtime shows up here, not mid-show.
    pub fn new(runtime: Box<dyn Runtime>, fps: f32) -> Result<Engine, EngineError> {
        let mut state = State {
            runtime,
            compiler: slang::Compiler::new(),
            programs: HashMap::new(),
            canvas: Canvas::new(),
            scene: Scene::default(),
            fixtures: HashMap::new(),
            tracker: AudioTracker::default(),
            pending_audio: None,
            since_sound: f32::INFINITY,
            offline: HashSet::new(),
            plan: Canvas::new().plan(),
            groups: Vec::new(),
            layers: Vec::new(),
            dirty: true,
            frame: 0,
            out: Vec::new(),
            preview: Arc::default(),
            pointer: Arc::default(),
            warned: Default::default(),
            failed: Default::default(),
        };
        // The standard effects are listed now and compiled the first time a scene uses them (each one is a Slang compile
        // plus a JIT, so doing all of them up front would cost seconds of start-up for effects nobody asked for).
        for p in stdlib::all() {
            state.programs.insert(p.id.clone(), Loaded { program: p, handle: None });
        }
        let (preview, pointer) = (state.preview.clone(), state.pointer.clone());
        let fps = fps.clamp(1.0, 240.0);
        Ok(Engine { state: Arc::new(Mutex::new(state)), fps, stats: Arc::new(Mutex::new(Stats { target_fps: fps, ..Stats::default() })), preview, pointer })
    }

    pub fn runtime_name(&self) -> &'static str {
        self.state.lock().unwrap().runtime.name()
    }

    /// Adds a device. If the canvas has no object for it yet, one is placed with a default layout (one zone per
    /// channel, `pitch` units between LEDs) to the right of everything already there.
    pub fn add_fixture(&self, fixture: Fixture, pitch: f32) {
        let mut s = self.state.lock().unwrap();
        let id = fixture.id().to_string();
        if !s.canvas.objects.iter().any(|o| o.fixture == id) {
            let mut object = Object::from_device(fixture.info(), pitch);
            if let Some(b) = s.canvas.bounds() {
                object.transform.x = b.max[0] + 10.0 * pitch + object_half_width(&object);
            }
            s.canvas.place(object);
        }
        s.fixtures.insert(id, fixture);
        s.dirty = true;
    }

    /// Says which devices are away. Nothing is worked out for their LEDs (a computer that is off costs no time), and they come back the moment they are
    /// taken off the list. They stay on the canvas, so the picture the other lights are part of does not move.
    pub fn set_offline(&self, ids: HashSet<String>) {
        let mut s = self.state.lock().unwrap();
        if s.offline != ids {
            s.offline = ids;
            s.dirty = true;
        }
    }

    /// Lets go of a device (its fixture stops once nothing else holds it). The canvas keeps its object, so it can be added again.
    pub fn remove_fixture(&self, id: &str) {
        let mut s = self.state.lock().unwrap();
        s.fixtures.remove(id);
        s.dirty = true;
    }

    pub fn fixtures(&self) -> Vec<Fixture> {
        self.state.lock().unwrap().fixtures.values().cloned().collect()
    }

    pub fn canvas(&self) -> Canvas {
        self.state.lock().unwrap().canvas.clone()
    }

    /// Edit the canvas (move, rotate, add zones...). Takes effect on the next frame.
    pub fn edit_canvas<R>(&self, f: impl FnOnce(&mut Canvas) -> R) -> R {
        let mut s = self.state.lock().unwrap();
        s.dirty = true;
        f(&mut s.canvas)
    }

    /// Replaces the scene. Effects it uses are compiled now, so the next frame does not stall; one that fails to
    /// compile is reported and its zones stay dark.
    pub fn set_scene(&self, scene: Scene) {
        let mut s = self.state.lock().unwrap();
        let wanted: Vec<String> = scene.all_specs().map(|e| e.program.clone()).collect();
        s.scene = scene;
        s.dirty = true;
        for id in wanted {
            if let Err(e) = s.ensure_loaded(&id) {
                tracing::warn!(effect = %id, error = %e, "effect could not be loaded");
            }
        }
    }

    pub fn scene(&self) -> Scene {
        self.state.lock().unwrap().scene.clone()
    }

    /// Compile and load a user-written effect (or replace one with the same id). On error the previous version, if
    /// any, keeps running.
    pub fn register_program(&self, id: &str, source: &str) -> Result<Program, EngineError> {
        let program = Program::from_source(id, source)?;
        let mut s = self.state.lock().unwrap();
        // compile first, replace only on success: a broken edit leaves the running version alone
        let handle = s.compile_and_load(&program)?;
        s.failed.remove(&program.id);
        s.programs.insert(program.id.clone(), Loaded { program: program.clone(), handle: Some(handle) });
        s.dirty = true;
        Ok(program)
    }

    /// Every effect currently available (standard and user), for building a picker.
    pub fn programs(&self) -> Vec<Program> {
        let mut v: Vec<_> = self.state.lock().unwrap().programs.values().map(|l| l.program.clone()).collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }

    /// True if any assigned effect reacts to sound, so the app only opens an audio device when it matters.
    pub fn needs_audio(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.scene.all_specs().any(|spec| s.programs.get(&spec.program).is_some_and(|l| l.program.audio_reactive))
    }

    pub fn push_audio(&self, audio: AudioFrame) {
        let mut s = self.state.lock().unwrap();
        for f in s.fixtures.values() {
            f.push_audio(&audio);
        }
        s.pending_audio = Some(audio);
    }

    /// The colour of every LED as of the last frame, by `(fixture id, zone name)`, in the zone's LED order: what an editor draws on the
    /// canvas so the screen shows what the lights are doing. Empty before the first frame. Never waits for a frame in progress, so it is safe
    /// to call from a thread that the frame itself may be waiting on (a UI thread, when effects run on a GPU it services).
    pub fn colours(&self) -> Preview {
        self.preview.lock().unwrap().clone()
    }

    /// Tells effects where the pointer is (canvas units; `None` when it is not over the canvas) and whether it is pressed. Does not wait for
    /// a frame in progress.
    pub fn set_pointer(&self, at: Option<[f32; 2]>, down: bool) {
        *self.pointer.lock().unwrap() = (at, down);
    }

    /// How the frame clock is doing. Never waits for a frame in progress.
    pub fn stats(&self) -> Stats {
        *self.stats.lock().unwrap()
    }

    /// Render one frame.
    pub fn tick(&self, time: f32, dt: f32) {
        self.state.lock().unwrap().tick(time, dt);
    }

    /// [`tick`](Self::tick) for a caller that must not wait (a window drawing a preview): `false`, and no frame, if the engine is busy (an
    /// effect is being compiled).
    pub fn try_tick(&self, time: f32, dt: f32) -> bool {
        match self.state.try_lock() {
            Ok(mut s) => {
                s.tick(time, dt);
                true
            }
            Err(_) => false,
        }
    }

    /// Runs the frame clock on its own thread (evaluation may block on the GPU, which must not stall an async
    /// executor). Dropping the handle stops it.
    pub fn spawn(&self) -> EngineHandle {
        let engine = self.clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::Builder::new()
            .name("spectrify-frames".into())
            .spawn(move || {
                let period = Duration::from_secs_f32(1.0 / engine.fps);
                let (start, mut last, mut next) = (Instant::now(), Instant::now(), Instant::now());
                let (mut window_start, mut window_worst) = (Instant::now(), 0.0f32);
                let mut first = true;
                while !flag.load(std::sync::atomic::Ordering::Relaxed) {
                    let now = Instant::now();
                    let interval = now.duration_since(last).as_secs_f32();
                    engine.tick(now.duration_since(start).as_secs_f32(), interval);
                    last = now;
                    next += period;
                    let after = Instant::now();
                    let took = after.duration_since(now).as_secs_f32() * 1000.0;
                    {
                        let mut st = engine.stats.lock().unwrap();
                        st.frames += 1;
                        // smoothed over about the last thirty frames
                        let a = 0.08;
                        if !first && interval > 0.0 {
                            st.fps = if st.fps == 0.0 { 1.0 / interval } else { st.fps + (1.0 / interval - st.fps) * a };
                        }
                        st.frame_ms = if st.frame_ms == 0.0 { took } else { st.frame_ms + (took - st.frame_ms) * a };
                        window_worst = window_worst.max(took);
                        if window_start.elapsed() >= Duration::from_secs(1) {
                            st.worst_ms = window_worst;
                            window_worst = 0.0;
                            window_start = Instant::now();
                        }
                        if next <= after {
                            st.late += 1;
                        }
                    }
                    first = false;
                    if next > after {
                        sleep_until(next);
                    } else {
                        next = after; // running behind: do not try to catch up
                    }
                }
            })
            .expect("spawn frame thread");
        EngineHandle { stop, thread: Some(thread) }
    }
}

/// Sleeps until `t`: most of the wait asleep, the last stretch spinning, because a sleep alone wakes up a fraction of a millisecond to a
/// millisecond late and a 60 fps frame is only 16.7 ms.
fn sleep_until(t: Instant) {
    const SPIN: Duration = Duration::from_micros(1500);
    let now = Instant::now();
    if t > now + SPIN {
        std::thread::sleep(t - now - SPIN);
    }
    while Instant::now() < t {
        std::thread::yield_now();
    }
}

fn object_half_width(o: &Object) -> f32 {
    let pts: Vec<[f32; 2]> = o.zones.iter().flat_map(|z| Canvas::zone_world_positions(&Object::new("", ""), z)).collect();
    canvas::Rect::from_points(pts).map(|r| r.size()[0] * 0.5).unwrap_or(0.0)
}

pub struct EngineHandle {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl EngineHandle {
    pub fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.halt();
    }
}

impl State {
    fn compile_and_load(&mut self, program: &Program) -> Result<usize, EngineError> {
        let compiled: Arc<Compiled> = self.compiler.compile(program)?;
        let handle = self.runtime.load(&compiled)?;
        tracing::debug!(effect = %program.id, runtime = self.runtime.name(), native = compiled.host.is_some(), "effect loaded");
        Ok(handle)
    }

    /// Compile and load a known effect that has not been used yet.
    fn ensure_loaded(&mut self, id: &str) -> Result<(), EngineError> {
        let Some(loaded) = self.programs.get(id) else { return Ok(()) };
        if loaded.handle.is_some() || self.failed.contains(id) {
            return Ok(());
        }
        let program = loaded.program.clone();
        let handle = match self.compile_and_load(&program) {
            Ok(h) => h,
            Err(e) => {
                self.failed.insert(id.to_string());
                return Err(e);
            }
        };
        if let Some(l) = self.programs.get_mut(id) {
            l.handle = Some(handle);
        }
        Ok(())
    }

    /// Group the canvas's zones by the effect they run, and collect the layers over them.
    /// Whether the LEDs of a block are away: its device is offline, or it is a group and every device it takes LEDs from is.
    fn zone_offline(&self, object: usize, zone: usize) -> bool {
        offline_zone(&self.canvas, &self.offline, object, zone)
    }

    fn rebuild(&mut self) {
        self.dirty = false;
        let plan = self.canvas.plan();
        let mut keys: HashMap<(usize, usize), usize> = HashMap::new();
        let mut specs: Vec<EffectSpec> = Vec::new();
        for r in &plan.ranges {
            let object = &self.canvas.objects[r.object];
            let zone = &object.zones[r.zone];
            if self.zone_offline(r.object, r.zone) {
                continue;
            }
            let Some(spec) = self.scene.effect_for(&object.fixture, &zone.name) else { continue };
            let key = specs.iter().position(|s| s == spec).unwrap_or_else(|| {
                specs.push(spec.clone());
                specs.len() - 1
            });
            keys.insert((r.object, r.zone), key);
        }
        self.groups = specs
            .into_iter()
            .enumerate()
            .map(|(k, spec)| Group { plan: plan.filtered(|o, z| keys.get(&(o, z)) == Some(&k)), spec, state: Vec::new() })
            .filter(|g| !g.plan.is_empty())
            .collect();
        let canvas = &self.canvas;
        self.layers = self
            .scene
            .layers
            .iter()
            .map(|a| LayerGroup {
                plan: plan.filtered(|o, z| {
                    let object = &canvas.objects[o];
                    a.applies_to(&object.fixture, &object.zones[z].name) && !offline_zone(canvas, &self.offline, o, z)
                }),
                layer: a.layer.clone(),
                state: Vec::new(),
            })
            .filter(|l| !l.plan.is_empty())
            .collect();
        self.plan = plan;
    }

    /// Whether the effect `program` reacts to sound. (Loads it if it was not yet, so the first frame knows.)
    fn reacts_to_sound(&mut self, program: &str) -> bool {
        let _ = self.ensure_loaded(program);
        self.programs.get(program).is_some_and(|l| l.program.audio_reactive)
    }

    /// Evaluate `spec` over `plan`; `None` (reported once) if it cannot run, so its samples are left alone.
    fn evaluate(&mut self, spec: &EffectSpec, plan: &SamplePlan, state: &mut Vec<f32>, inputs: &FrameInputs) -> Option<Vec<[f32; 4]>> {
        if let Err(e) = self.ensure_loaded(&spec.program) {
            if self.warned.insert(format!("{}: {e}", spec.program)) {
                tracing::warn!(effect = %spec.program, error = %e, "effect could not be loaded; its zones stay dark");
            }
            return None;
        }
        let Some(loaded) = self.programs.get(&spec.program) else {
            if self.warned.insert(spec.program.clone()) {
                tracing::warn!(effect = %spec.program, "no such effect; its zones stay dark");
            }
            return None;
        };
        let Some(handle) = loaded.handle else { return None };
        let params = spec.pack(&loaded.program);
        let mut out = std::mem::take(&mut self.out);
        let result = self.runtime.evaluate(handle, plan, inputs, &params, state, &mut out);
        let colors = out.clone();
        self.out = out;
        match result {
            Ok(()) => Some(colors),
            Err(e) => {
                if self.warned.insert(format!("{}: {e}", spec.program)) {
                    tracing::warn!(effect = %spec.program, error = %e, "effect failed");
                }
                None
            }
        }
    }

    /// Makes what this frame gave every LED readable by `Engine::colours`.
    fn publish_preview(&self, colors: &[Color]) {
        let mut out = Preview::new();
        for r in &self.plan.ranges {
            // a device that is away shows nothing: the picture of it is not a black one
            if self.zone_offline(r.object, r.zone) {
                continue;
            }
            let (Some(object), Some(slice)) = (self.canvas.objects.get(r.object), colors.get(r.sample_start..r.sample_start + r.len)) else { continue };
            if let Some(zone) = object.zones.get(r.zone) {
                // a zone made of LEDs from several devices has a range for each run of them: they follow each other in the zone's own order
                out.entry((object.fixture.clone(), zone.name.clone())).or_default().extend_from_slice(slice);
            }
        }
        *self.preview.lock().unwrap() = out;
    }

    fn tick(&mut self, time: f32, dt: f32) {
        // when this frame's picture is of: lights are stamped with it, not with the moment the frame finished computing
        let rendered_at = std::time::SystemTime::now();
        if self.dirty {
            self.rebuild();
        }
        let audio = self.pending_audio.take();
        if audio.as_ref().is_some_and(is_sound) {
            self.since_sound = 0.0;
        } else {
            self.since_sound = (self.since_sound + dt).min(1.0e6);
        }
        let state = self.tracker.update_at(audio.as_ref(), dt, time).clone();
        let (pointer, pointer_down) = *self.pointer.lock().unwrap();
        let inputs = FrameInputs { time, dt, frame: self.frame, audio: state, extras: effects::Extras { date: effects::local_date_now(), pointer, pointer_down } };
        self.frame = self.frame.wrapping_add(1);

        // One colour per LED of the whole canvas: base effects write it, layers composite over it.
        let mut colors = vec![Color::BLACK; self.plan.len()];
        let mut groups = std::mem::take(&mut self.groups);
        for g in &mut groups {
            if let Some(out) = self.evaluate(&g.spec, &g.plan, &mut g.state, &inputs) {
                for (p, id) in out.iter().zip(&g.plan.origin) {
                    colors[*id] = Color::new(p[0], p[1], p[2]) * p[3];
                }
            }
        }
        self.groups = groups;
        let mut layers = std::mem::take(&mut self.layers);
        let sound_off = self.since_sound > SOUND_TIMEOUT;
        for l in &mut layers {
            // a layer made of sound has nothing to show while there is none: it steps aside for the layers under it
            if sound_off && self.reacts_to_sound(&l.layer.effect.program) {
                continue;
            }
            if let Some(out) = self.evaluate(&l.layer.effect, &l.plan, &mut l.state, &inputs) {
                for (p, id) in out.iter().zip(&l.plan.origin) {
                    colors[*id] = colors[*id].blend(Color::new(p[0], p[1], p[2]), l.layer.blend, l.layer.opacity * p[3]);
                }
            }
        }
        self.layers = layers;
        self.publish_preview(&colors);

        let mut frames: HashMap<(String, usize), Frame> = HashMap::new();
        let fixtures = &self.fixtures;
        self.plan.scatter(&colors, &mut frames, |fixture, channel| fixtures.get(fixture).and_then(|f| f.blank_frame(channel)));

        // One present per fixture, all its channels together; channels no zone covers go dark.
        let mut by_fixture: HashMap<&str, Vec<Option<&Frame>>> = HashMap::new();
        for ((id, ch), frame) in &frames {
            let slot = by_fixture.entry(id.as_str()).or_insert_with(|| vec![None; self.fixtures.get(id.as_str()).map_or(0, Fixture::channel_count)]);
            if let Some(s) = slot.get_mut(*ch) {
                *s = Some(frame);
            }
        }
        for (id, slots) in by_fixture {
            let Some(fixture) = self.fixtures.get(id) else { continue };
            let blanks: Vec<Frame> = (0..fixture.channel_count()).filter_map(|c| fixture.blank_frame(c)).collect();
            fixture.present_all_rendered(slots.iter().enumerate().map(|(c, f)| f.unwrap_or(&blanks[c])), rendered_at);
        }
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn colours_reports_what_the_last_frame_gave_each_zone() {
        let engine = Engine::new(Box::new(runtime_cpu::CpuRuntime::new(0)), 30.0).unwrap();
        assert!(engine.colours().is_empty());
        engine.edit_canvas(|c| {
            let mut o = canvas::Object::new("strip", "dev:1");
            o.zones.push(canvas::Zone::new("main", 0, 0, canvas::ZoneLayout::Line { count: 4, length: 3.0 }));
            c.place(o);
        });
        engine.set_scene(Scene::all(EffectSpec::new("solid").float("r", 1.0)));
        engine.tick(0.0, 0.016);
        let got = engine.colours();
        assert_eq!(got.get(&("dev:1".to_string(), "main".to_string())).map(Vec::len), Some(4));
    }

    fn loud() -> AudioFrame {
        let mut f = AudioFrame::silence(16);
        f.level = 0.7;
        f.peak = 0.9;
        f.bands = vec![0.7; 16];
        f
    }

    fn first(engine: &Engine) -> Color {
        engine.colours().get(&("dev:1".to_string(), "main".to_string())).and_then(|l| l.first().copied()).expect("drawn")
    }

    /// A blue base with a VU meter over it.
    fn blue_with_a_meter() -> Engine {
        let engine = Engine::new(Box::new(runtime_cpu::CpuRuntime::new(0)), 30.0).unwrap();
        engine.edit_canvas(|c| {
            let mut o = canvas::Object::new("strip", "dev:1");
            o.zones.push(canvas::Zone::new("main", 0, 0, canvas::ZoneLayout::Line { count: 4, length: 3.0 }));
            c.place(o);
        });
        let mut scene = Scene::all(EffectSpec::new("solid").color("color", Color::new(0.0, 0.0, 1.0)));
        scene.layers.push(effects::LayerAssignment { fixture: None, zone: None, layer: Layer::new(EffectSpec::new("vu_meter")) });
        engine.set_scene(scene);
        engine
    }

    #[test]
    fn a_device_that_is_away_is_not_computed_and_does_not_move_the_picture_of_the_others() {
        let engine = Engine::new(Box::new(runtime_cpu::CpuRuntime::new(0)), 30.0).unwrap();
        engine.edit_canvas(|c| {
            for (name, x) in [("dev:1", 0.0), ("remote:pc:strip", 10.0)] {
                let mut o = canvas::Object::new("strip", name);
                o.transform.x = x;
                o.zones.push(canvas::Zone::new("main", 0, 0, canvas::ZoneLayout::Line { count: 4, length: 3.0 }));
                c.place(o);
            }
        });
        engine.set_scene(Scene::all(EffectSpec::new("rainbow")));
        engine.tick(1.0, 0.016);
        let here = ("dev:1".to_string(), "main".to_string());
        let there = ("remote:pc:strip".to_string(), "main".to_string());
        let before = engine.colours();
        assert!(before.contains_key(&here) && before.contains_key(&there));
        engine.set_offline(["remote:pc:strip".to_string()].into());
        engine.tick(1.0, 0.016);
        let away = engine.colours();
        assert!(!away.contains_key(&there), "nothing is worked out for a device that is away");
        assert_eq!(away.get(&here), before.get(&here), "and the other device shows what it did: the canvas did not shrink");
        assert_eq!(engine.canvas().objects.len(), 2, "the device stays in the layout");
        engine.set_offline(HashSet::new());
        engine.tick(1.0, 0.016);
        assert_eq!(engine.colours().get(&there), before.get(&there), "and it is back, as it was, when it returns");
    }

    #[test]
    fn a_sound_layer_steps_aside_a_second_after_the_sound_stops() {
        let engine = blue_with_a_meter();
        // no sound has ever been heard: the meter is not there, the base shows
        engine.tick(0.0, 0.016);
        let c = first(&engine);
        assert!(c.b > 0.9 && c.g < 0.1, "base only: {c:?}");
        // sound: the meter is over it (green at the start of the meter)
        engine.push_audio(loud());
        engine.tick(0.1, 0.016);
        let c = first(&engine);
        assert!(c.g > 0.5, "the meter shows while there is sound: {c:?}");
        // it goes quiet: the meter still holds for the second
        let mut t = 0.2;
        for _ in 0..30 {
            engine.push_audio(AudioFrame::silence(16));
            engine.tick(t, 0.016);
            t += 0.016;
        }
        // (a meter with no level is a green first LED: it is still there)
        assert!(first(&engine).g > 0.5, "still within the second");
        // more than a second of silence: gone, and the base is what shows
        for _ in 0..80 {
            engine.push_audio(AudioFrame::silence(16));
            engine.tick(t, 0.016);
            t += 0.016;
        }
        let c = first(&engine);
        assert!(c.b > 0.9 && c.g < 0.1, "after a second of silence the layer is not there: {c:?}");
        // and it is back as soon as there is sound again
        engine.push_audio(loud());
        engine.tick(t, 0.016);
        assert!(first(&engine).g > 0.5);
    }

    #[test]
    fn layers_that_do_not_react_to_sound_are_not_affected() {
        let engine = Engine::new(Box::new(runtime_cpu::CpuRuntime::new(0)), 30.0).unwrap();
        engine.edit_canvas(|c| {
            let mut o = canvas::Object::new("strip", "dev:1");
            o.zones.push(canvas::Zone::new("main", 0, 0, canvas::ZoneLayout::Line { count: 4, length: 3.0 }));
            c.place(o);
        });
        let mut scene = Scene::all(EffectSpec::new("solid").color("color", Color::new(0.0, 0.0, 1.0)));
        scene.layers.push(effects::LayerAssignment { fixture: None, zone: None, layer: Layer::new(EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0))) });
        engine.set_scene(scene);
        for i in 0..100 {
            engine.tick(i as f32 * 0.02, 0.02);
        }
        assert!(first(&engine).r > 0.9, "a plain layer shows with no sound at all");
    }
}
