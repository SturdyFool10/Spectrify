//! The runtime that ties everything together.
//!
//! * [`rgb::Fixture`]s (a device of any backend) are placed on the [`canvas::Canvas`].
//! * A [`Scene`] says which [`effects::EffectSpec`] runs where: a default, and overrides per object or zone.
//! * Every frame the engine groups zones by effect, evaluates each effect **only at the LED positions of its
//!   zones** on the chosen [`effects::Runtime`] (CPU or GPU, same Slang source), and hands each fixture the colours
//!   for its LEDs. Fixtures do the rest (resampling, colour model, pacing, scheduling...).

pub use effects::{Override, Scene};

use canvas::{Canvas, Object, SamplePlan};
use effects::{stdlib, Clock, AudioTracker, Compiled, EffectSpec, FrameInputs, Layer, Program, Runtime};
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
    /// The effect's per-LED memory (`//! state`), kept between frames and across a rebuild of the groups (the same effect keeps its memory).
    state: Vec<f32>,
    warp: Warp,
}

/// Keeps an effect's motion continuous when its speed is changed.
///
/// Effects move by `time() * speed`: change the speed at ten minutes and the product jumps by `600 * (new - old)`, an arbitrary amount, which
/// is the picture skipping to somewhere else. An effect with a `speed`, `rate` or `scroll` (or `period`, which divides) is instead given a
/// clock of its own: `time() + offset`, where `offset` is changed at the moment the setting changes so that the product stays where it was.
#[derive(Clone, Copy, Debug, Default)]
struct Warp {
    offset: f32,
    /// The setting's value at the last frame.
    last: Option<f32>,
}

/// Where in the packed parameters an effect's speed is, and whether it divides time (a `period`) rather than multiplies it.
fn warp_param(program: &Program) -> Option<(usize, bool)> {
    let find = |names: &[&str]| program.params.iter().find(|p| p.ty == effects::ParamType::Float && names.contains(&p.name.as_str())).map(|p| p.offset);
    find(&["speed", "rate", "scroll"]).map(|o| (o, false)).or_else(|| find(&["period"]).map(|o| (o, true)))
}

impl Warp {
    /// Follows the setting: when it has changed, picks the offset that keeps `time * setting` (or `time / period`) where it was at `time`.
    fn follow(&mut self, value: f32, divides: bool, time: f32) {
        let Some(last) = self.last.replace(value) else { return };
        if (value - last).abs() <= f32::EPSILON * last.abs().max(1.0) {
            return;
        }
        const TINY: f32 = 1.0e-4;
        let now = time + self.offset;
        let (from, to) = if divides { (value, last) } else { (last, value) };
        // a setting that is, or was, nothing has no phase to keep: from nothing the clock starts over with it
        let kept = if to.abs() < TINY {
            now
        } else if from.abs() < TINY {
            0.0
        } else {
            (now * from / to).clamp(-effects::CLOCK_WRAP, effects::CLOCK_WRAP)
        };
        self.offset = kept - time;
    }
}

/// `inputs` for an effect that has a clock of its own.
fn warped(inputs: &FrameInputs, offset: f32) -> std::borrow::Cow<'_, FrameInputs> {
    if offset == 0.0 {
        return std::borrow::Cow::Borrowed(inputs);
    }
    let mut i = inputs.clone();
    i.time += offset;
    // beats are stamped on the effects' clock: they move with it, so how long ago one was stays the same
    for t in i.audio.beat_times.iter_mut().filter(|t| **t > effects::NO_BEAT * 0.5) {
        *t += offset;
    }
    std::borrow::Cow::Owned(i)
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
    warp: Warp,
    key: LayerKey,
    /// How far on the layer is (`0..=1`, before its ease curve): moves towards 1 while it is enabled and 0 while not, at the pace of its ease.
    level: f32,
    /// Not yet seen by a frame: it starts as it should be, with nothing to fade from.
    fresh: bool,
}

/// What tells one layer from another when the scene is replaced, so a layer that is part-way through a fade keeps going.
type LayerKey = (Option<String>, Option<String>, String);

fn layer_key(a: &effects::LayerAssignment) -> LayerKey {
    (a.fixture.clone(), a.zone.clone(), a.layer.effect.program.clone())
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
    /// The clock at the last frame, to see it start over.
    clock_seen: f32,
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
            clock_seen: 0.0,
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

    /// True if sound could change a colour on a light: an effect that reacts to it is running on some zone that is there, and (for a layer) is
    /// switched on, or still fading out, and not fully transparent. The app only listens to a sound device while this is so.
    pub fn needs_audio(&self) -> bool {
        self.state.lock().unwrap().sound_could_matter()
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
        self.state.lock().unwrap().tick(Clock::plain(time), dt);
    }

    /// [`tick`](Self::tick) at a moment of the effects' clock, which for a few seconds after each turn of it fades from the clock before the turn.
    pub fn tick_at(&self, clock: Clock, dt: f32) {
        self.state.lock().unwrap().tick(clock, dt);
    }

    /// [`tick`](Self::tick) for a caller that must not wait (a window drawing a preview): `false`, and no frame, if the engine is busy (an
    /// effect is being compiled).
    pub fn try_tick(&self, time: f32, dt: f32) -> bool {
        self.try_tick_at(Clock::plain(time), dt)
    }

    /// [`try_tick`](Self::try_tick) at a moment of the effects' clock (see [`tick_at`](Self::tick_at)).
    pub fn try_tick_at(&self, clock: Clock, dt: f32) -> bool {
        match self.state.try_lock() {
            Ok(mut s) => {
                s.tick(clock, dt);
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
                    engine.tick_at(effects::clock_at(now.duration_since(start)), interval);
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
        // an effect that was running keeps what it remembers (a meteor's trail) and its clock, whatever else about the scene changed
        let mut old_groups: Vec<Option<Group>> = std::mem::take(&mut self.groups).into_iter().map(Some).collect();
        self.groups = specs
            .into_iter()
            .enumerate()
            .map(|(k, spec)| {
                let old = old_groups.iter_mut().find(|g| g.as_ref().is_some_and(|g| g.spec.program == spec.program)).and_then(Option::take);
                let (state, warp) = old.map(|g| (g.state, g.warp)).unwrap_or_default();
                Group { plan: plan.filtered(|o, z| keys.get(&(o, z)) == Some(&k)), spec, state, warp }
            })
            .filter(|g| !g.plan.is_empty())
            .collect();
        let canvas = &self.canvas;
        // how far on each layer was, to carry over to its replacement: a layer switched off a moment ago is still fading
        let mut before: Vec<Option<LayerGroup>> = std::mem::take(&mut self.layers).into_iter().map(Some).collect();
        self.layers = self
            .scene
            .layers
            .iter()
            .map(|a| {
                let key = layer_key(a);
                let old = before.iter_mut().find(|b| b.as_ref().is_some_and(|l| l.key == key)).and_then(Option::take);
                let fresh = old.is_none();
                let (level, state, warp) = old.map(|l| (l.level, l.state, l.warp)).unwrap_or_default();
                LayerGroup {
                    plan: plan.filtered(|o, z| {
                        let object = &canvas.objects[o];
                        a.applies_to(&object.fixture, &object.zones[z].name) && !offline_zone(canvas, &self.offline, o, z)
                    }),
                    layer: a.layer.clone(),
                    state,
                    warp,
                    key,
                    fresh,
                    level,
                }
            })
            .filter(|l| !l.plan.is_empty())
            .collect();
        self.plan = plan;
    }

    /// Whether sound could change a colour. This looks only at what the user has chosen (which effects run, whether a layer is switched on, its
    /// opacity setting), never at anything that is the result of there being no sound: a sound layer steps aside when it hears nothing, fades
    /// in from nothing, and may draw nothing at all until the sound arrives. If those counted as "nothing to hear", a sound effect could never
    /// start, because it would be waiting for sound that nothing listens for.
    fn sound_could_matter(&self) -> bool {
        let reactive = |program: &str| self.programs.get(program).is_some_and(|l| l.program.audio_reactive);
        if self.dirty {
            // not yet worked out which zones run what: by the scene
            let base = self.scene.default.iter().chain(self.scene.overrides.iter().map(|o| &o.effect)).any(|e| reactive(&e.program));
            return base || self.scene.layers.iter().any(|a| a.layer.enabled && a.layer.opacity > 0.0 && reactive(&a.layer.effect.program));
        }
        self.groups.iter().any(|g| reactive(&g.spec.program)) || self.layers.iter().any(|l| (l.layer.enabled || l.level > 0.0) && l.layer.opacity > 0.0 && reactive(&l.layer.effect.program))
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

    /// The inputs an effect sees: the frame's, with its own clock if it has a speed setting that may have been changed (see [`Warp`]).
    fn clock_of_effect<'a>(&self, spec: &EffectSpec, warp: &mut Warp, inputs: &'a FrameInputs, advance: bool) -> std::borrow::Cow<'a, FrameInputs> {
        if let Some(program) = self.programs.get(&spec.program).map(|l| &l.program) {
            if let Some((at, divides)) = warp_param(program) {
                if advance {
                    if let Some(value) = spec.pack(program).get(at).copied() {
                        warp.follow(value, divides, inputs.time);
                    }
                }
            }
        }
        warped(inputs, warp.offset)
    }

    /// One colour per LED of the whole canvas for `inputs`: base effects write it, layers composite over it. `advance` says this is the frame
    /// itself, whose effects keep what they remember and whose layers fade on; if not, it is a second look at the same moment (see the turn of
    /// the clock) that changes nothing.
    fn compose(&mut self, inputs: &FrameInputs, advance: bool) -> Vec<Color> {
        let mut colors = vec![Color::BLACK; self.plan.len()];
        let mut groups = std::mem::take(&mut self.groups);
        for g in &mut groups {
            let mut scratch;
            let state = if advance {
                &mut g.state
            } else {
                scratch = g.state.clone();
                &mut scratch
            };
            let at = self.clock_of_effect(&g.spec, &mut g.warp, inputs, advance);
            if let Some(out) = self.evaluate(&g.spec, &g.plan, state, &at) {
                for (p, id) in out.iter().zip(&g.plan.origin) {
                    colors[*id] = Color::new(p[0], p[1], p[2]) * p[3];
                }
            }
        }
        self.groups = groups;
        let mut layers = std::mem::take(&mut self.layers);
        let sound_off = self.since_sound > SOUND_TIMEOUT;
        for l in &mut layers {
            // A layer made of sound has nothing to show while there is none: it steps aside for the layers under it. Stepping aside and coming
            // back, like being switched off and on, fades at the layer's own pace.
            let aside = sound_off && self.reacts_to_sound(&l.layer.effect.program);
            let target = if l.layer.enabled && !aside { 1.0 } else { 0.0 };
            if advance {
                l.level = if std::mem::take(&mut l.fresh) { target } else { l.layer.ease.step(l.level, target, inputs.dt) };
            }
            if l.level <= 0.0 {
                continue;
            }
            let mut scratch;
            let state = if advance {
                &mut l.state
            } else {
                scratch = l.state.clone();
                &mut scratch
            };
            let at = self.clock_of_effect(&l.layer.effect, &mut l.warp, inputs, advance);
            if let Some(out) = self.evaluate(&l.layer.effect, &l.plan, state, &at) {
                let shown = l.layer.ease.shown(l.level);
                for (p, id) in out.iter().zip(&l.plan.origin) {
                    colors[*id] = colors[*id].blend(Color::new(p[0], p[1], p[2]), l.layer.blend, l.layer.opacity * shown * p[3]);
                }
            }
        }
        self.layers = layers;
        colors
    }

    fn tick(&mut self, clock: Clock, dt: f32) {
        let time = clock.time;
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
        // the clock started over (see `effects::CLOCK_WRAP`): what was stamped on it moves back with it
        if time + 1.0 < self.clock_seen {
            self.tracker.rewind(effects::CLOCK_WRAP);
        }
        self.clock_seen = time;
        let state = self.tracker.update_at(audio.as_ref(), dt, time).clone();
        let (pointer, pointer_down) = *self.pointer.lock().unwrap();
        let extras = effects::Extras { date: effects::local_date_now(), pointer, pointer_down };
        let inputs = FrameInputs { time, dt, frame: self.frame, audio: state.clone(), extras: extras.clone() };
        self.frame = self.frame.wrapping_add(1);

        let mut colors = self.compose(&inputs, true);
        // just after a turn of the clock: the picture the clock before it would have made, mixed in, fading out
        if let Some((old_time, weight)) = clock.before.filter(|(_, w)| *w > 0.0) {
            let mut old_audio = state;
            for t in old_audio.beat_times.iter_mut().filter(|t| **t > effects::NO_BEAT * 0.5) {
                *t += effects::CLOCK_WRAP;
            }
            let old = self.compose(&FrameInputs { time: old_time, dt, frame: inputs.frame, audio: old_audio, extras }, false);
            for (c, o) in colors.iter_mut().zip(old) {
                *c = Color::new(c.r + (o.r - c.r) * weight, c.g + (o.g - c.g) * weight, c.b + (o.b - c.b) * weight);
            }
        }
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

    fn strip_engine() -> Engine {
        let engine = Engine::new(Box::new(runtime_cpu::CpuRuntime::new(0)), 30.0).unwrap();
        engine.edit_canvas(|c| {
            let mut o = canvas::Object::new("strip", "dev:1");
            o.zones.push(canvas::Zone::new("main", 0, 0, canvas::ZoneLayout::Line { count: 4, length: 3.0 }));
            c.place(o);
        });
        engine
    }

    fn red_layer(enabled: bool, secs: f32, curve: effects::EaseCurve) -> effects::LayerAssignment {
        let mut layer = Layer::new(EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0)));
        layer.enabled = enabled;
        layer.ease = effects::Ease { secs, curve };
        effects::LayerAssignment { fixture: None, zone: None, layer }
    }

    fn blue_with(layer: effects::LayerAssignment) -> Scene {
        let mut scene = Scene::all(EffectSpec::new("solid").color("color", Color::new(0.0, 0.0, 1.0)));
        scene.layers.push(layer);
        scene
    }

    #[test]
    fn a_layer_switched_on_fades_in_over_its_ease_time_and_off_again_the_same_way() {
        let engine = strip_engine();
        engine.set_scene(blue_with(red_layer(false, 2.0, effects::EaseCurve::Linear)));
        engine.tick(0.0, 0.0);
        assert!(first(&engine).r < 0.01, "off to begin with");
        // switched on: half way after a second of two
        engine.set_scene(blue_with(red_layer(true, 2.0, effects::EaseCurve::Linear)));
        let mut t = 0.0;
        for _ in 0..100 {
            engine.tick(t, 0.01);
            t += 0.01;
        }
        let half = first(&engine);
        assert!((half.r - 0.5).abs() < 0.03 && (half.b - 0.5).abs() < 0.03, "half way: {half:?}");
        for _ in 0..150 {
            engine.tick(t, 0.01);
            t += 0.01;
        }
        assert!(first(&engine).r > 0.99, "all the way");
        // switched off again: the fade out starts from where it is, not from nothing
        engine.set_scene(blue_with(red_layer(false, 2.0, effects::EaseCurve::Linear)));
        for _ in 0..100 {
            engine.tick(t, 0.01);
            t += 0.01;
        }
        let half = first(&engine);
        assert!((half.r - 0.5).abs() < 0.03, "half way out: {half:?}");
        for _ in 0..150 {
            engine.tick(t, 0.01);
            t += 0.01;
        }
        assert!(first(&engine).r < 0.01 && first(&engine).b > 0.99, "gone");
    }

    #[test]
    fn the_ease_curve_shapes_the_fade_and_no_ease_is_at_once() {
        let at_a_quarter = |curve| {
            let engine = strip_engine();
            engine.set_scene(blue_with(red_layer(false, 1.0, curve)));
            engine.tick(0.0, 0.0);
            engine.set_scene(blue_with(red_layer(true, 1.0, curve)));
            for i in 0..25 {
                engine.tick(i as f32 * 0.01, 0.01);
            }
            first(&engine).r
        };
        let (slow_start, linear, quick_start) = (at_a_quarter(effects::EaseCurve::EaseIn), at_a_quarter(effects::EaseCurve::Linear), at_a_quarter(effects::EaseCurve::EaseOut));
        assert!(slow_start < linear && linear < quick_start, "{slow_start} {linear} {quick_start}");

        let engine = strip_engine();
        engine.set_scene(blue_with(red_layer(false, 0.0, effects::EaseCurve::Linear)));
        engine.tick(0.0, 0.0);
        engine.set_scene(blue_with(red_layer(true, 0.0, effects::EaseCurve::Linear)));
        engine.tick(0.01, 0.01);
        assert!(first(&engine).r > 0.99, "no ease time: on in the first frame");
    }

    #[test]
    fn the_picture_fades_across_a_turn_of_the_clock_instead_of_jumping() {
        let engine = strip_engine();
        engine.set_scene(Scene::all(EffectSpec::new("rainbow")));
        let at = |clock: Clock| {
            engine.tick_at(clock, 0.016);
            first(&engine)
        };
        let new = at(Clock { time: 0.4, before: None });
        let old = at(Clock { time: 0.4, before: Some((3600.9, 1.0)) });
        let mid = at(Clock { time: 0.4, before: Some((3600.9, 0.5)) });
        assert!((new.r - old.r).abs() + (new.g - old.g).abs() + (new.b - old.b).abs() > 0.05, "the clock before the turn shows something else: {new:?} {old:?}");
        for (m, (a, b)) in [(mid.r, (new.r, old.r)), (mid.g, (new.g, old.g)), (mid.b, (new.b, old.b))] {
            assert!((m - (a + b) / 2.0).abs() < 0.01, "half way between the two: {mid:?} from {new:?} and {old:?}");
        }
        // when the fade is over the picture is the new clock's alone
        assert_eq!(at(Clock { time: 0.4, before: Some((3600.9, 0.0)) }), new);
    }

    #[test]
    fn a_sound_layer_eases_out_when_the_sound_stops_and_in_when_it_returns_at_the_pace_of_its_ease() {
        let engine = Engine::new(Box::new(runtime_cpu::CpuRuntime::new(0)), 30.0).unwrap();
        engine.edit_canvas(|c| {
            let mut o = canvas::Object::new("strip", "dev:1");
            o.zones.push(canvas::Zone::new("main", 0, 0, canvas::ZoneLayout::Line { count: 4, length: 3.0 }));
            c.place(o);
        });
        let mut meter = Layer::new(EffectSpec::new("vu_meter"));
        meter.ease = effects::Ease { secs: 2.0, curve: effects::EaseCurve::Linear };
        let mut scene = Scene::all(EffectSpec::new("solid").color("color", Color::new(0.0, 0.0, 1.0)));
        scene.layers.push(effects::LayerAssignment { fixture: None, zone: None, layer: meter });
        engine.set_scene(scene);
        // started in silence: the meter is simply not there, it does not fade out from being there
        engine.tick(0.0, 0.016);
        let c = first(&engine);
        assert!(c.b > 0.99 && c.g < 0.01, "no flash of the meter at the start: {c:?}");
        // sound: it fades in over its two seconds, not at once
        let mut t = 0.0;
        for _ in 0..62 {
            engine.push_audio(loud());
            engine.tick(t, 0.016);
            t += 0.016;
        }
        let c = first(&engine);
        assert!(c.g > 0.35 && c.g < 0.65, "about half in after a second: {c:?}");
        for _ in 0..80 {
            engine.push_audio(loud());
            engine.tick(t, 0.016);
            t += 0.016;
        }
        assert!(first(&engine).g > 0.99, "all in");
        // silence: held for the second, then it fades out over two more
        for _ in 0..(SOUND_TIMEOUT / 0.016) as usize + 2 {
            engine.push_audio(AudioFrame::silence(16));
            engine.tick(t, 0.016);
            t += 0.016;
        }
        assert!(first(&engine).g > 0.95, "still there at the end of the second");
        for _ in 0..62 {
            engine.push_audio(AudioFrame::silence(16));
            engine.tick(t, 0.016);
            t += 0.016;
        }
        let c = first(&engine);
        assert!(c.g > 0.35 && c.g < 0.65, "about half out a second later: {c:?}");
        for _ in 0..100 {
            engine.push_audio(AudioFrame::silence(16));
            engine.tick(t, 0.016);
            t += 0.016;
        }
        let c = first(&engine);
        assert!(c.b > 0.99 && c.g < 0.01, "gone: {c:?}");
        // and back with the sound, easing in again
        for _ in 0..62 {
            engine.push_audio(loud());
            engine.tick(t, 0.016);
            t += 0.016;
        }
        let c = first(&engine);
        assert!(c.g > 0.35 && c.g < 0.65, "easing in again: {c:?}");
    }

    fn long_strip_engine(n: usize) -> Engine {
        let engine = Engine::new(Box::new(runtime_cpu::CpuRuntime::new(0)), 30.0).unwrap();
        engine.edit_canvas(|c| {
            let mut o = canvas::Object::new("strip", "dev:1");
            o.zones.push(canvas::Zone::new("main", 0, 0, canvas::ZoneLayout::Line { count: n, length: (n - 1) as f32 }));
            c.place(o);
        });
        engine
    }

    fn all_colours(engine: &Engine) -> Vec<Color> {
        engine.colours().get(&("dev:1".to_string(), "main".to_string())).cloned().expect("drawn")
    }

    fn near(a: &[Color], b: &[Color], by: f32) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x.r - y.r).abs() <= by && (x.g - y.g).abs() <= by && (x.b - y.b).abs() <= by)
    }

    #[test]
    fn changing_a_speed_does_not_move_the_picture() {
        for program in ["rainbow", "plasma", "wave", "stripes", "meteor"] {
            let engine = long_strip_engine(40);
            let run = |speed: f32, t: f32, dt: f32| {
                engine.set_scene(Scene::all(EffectSpec::new(program).float("speed", speed)));
                engine.tick(t, dt);
                all_colours(&engine)
            };
            // ten minutes in, so that a change of speed would move the phase by hundreds of cycles
            let before = run(0.5, 600.0, 0.0);
            let after = run(0.8, 600.0, 0.0);
            assert!(near(&before, &after, 0.02), "{program}: the picture moved when the speed changed");
            // and from there it goes at the new speed
            let later = run(0.8, 601.0, 0.0);
            assert!(!near(&after, &later, 0.02), "{program}: it does not move at all");
            // back through nothing: still no jump
            let still = run(0.0, 601.0, 0.0);
            let moving = run(0.6, 601.0, 0.0);
            assert!(near(&still, &moving, 0.02) || program == "meteor", "{program}: moved when it was started from standing still");
        }
    }

    #[test]
    fn an_effect_keeps_what_it_remembers_when_the_scene_changes_around_it() {
        let engine = long_strip_engine(60);
        let meteor = |decay: f32| Scene::all(EffectSpec::new("meteor").float("speed", 0.25).float("decay", decay).float("width", 0.03));
        engine.set_scene(meteor(0.3));
        let mut t = 0.0;
        for _ in 0..90 {
            engine.tick(t, 0.016);
            t += 0.016;
        }
        let before = all_colours(&engine);
        assert!(before.iter().filter(|c| c.r + c.g + c.b > 0.2).count() > 4, "there is a trail to keep");
        // the canvas is touched, a setting changes, a device comes and goes: all of them rebuild the scene
        engine.edit_canvas(|c| c.objects[0].transform.x += 0.0);
        engine.set_scene(meteor(0.35));
        engine.set_offline(["somewhere:else".to_string()].into());
        engine.tick(t, 0.0001);
        let after = all_colours(&engine);
        // (the head itself has moved on a little between the two frames: a wiped trail would differ by half or more)
        assert!(near(&before, &after, 0.2), "the trail was wiped by the rebuild");
    }

    #[test]
    fn the_meteors_head_leaves_no_gaps_however_far_apart_the_frames_are() {
        let lit = |dt: f32| {
            let engine = long_strip_engine(100);
            engine.set_scene(Scene::all(EffectSpec::new("meteor").float("speed", 1.0).float("width", 0.02).float("decay", 12.0)));
            // one frame, a long one: the head moved a tenth of the way round since the last
            let mut t = 5.0;
            engine.tick(t - dt, dt);
            t += 0.0;
            engine.tick(t, dt);
            all_colours(&engine).iter().filter(|c| c.r + c.g + c.b > 0.3).count()
        };
        assert!(lit(0.1) >= 10, "a tenth of the strip was covered by the head in that frame: {}", lit(0.1));
        assert!(lit(0.1) > lit(0.016), "a slow frame lights the stretch the head crossed, not one spot");
        let flash = lit(30.0);
        assert!(flash <= 40, "a long stall must not light the whole strip: {flash}");
    }

    #[test]
    fn sound_is_needed_only_by_a_sound_effect_that_is_on_and_could_show() {
        let engine = strip_engine();
        let meter = |enabled: bool, opacity: f32| {
            let mut layer = Layer::new(EffectSpec::new("vu_meter"));
            layer.enabled = enabled;
            layer.opacity = opacity;
            let mut scene = Scene::all(EffectSpec::new("solid"));
            scene.layers.push(effects::LayerAssignment { fixture: None, zone: None, layer });
            scene
        };
        for (scene, needed, why) in [(meter(true, 1.0), true, "a meter that is on"), (meter(false, 1.0), false, "switched off"), (meter(true, 0.0), false, "fully transparent"), (Scene::all(EffectSpec::new("solid")), false, "no sound effect at all")] {
            engine.set_scene(scene);
            assert_eq!(engine.needs_audio(), needed, "{why}, before the frame");
            engine.tick(0.0, 0.016);
            assert_eq!(engine.needs_audio(), needed, "{why}, after it");
        }
        // a sound effect for a light that is not there (away) changes no colour
        engine.set_scene(meter(true, 1.0));
        engine.set_offline(["dev:1".to_string()].into());
        engine.tick(0.0, 0.016);
        assert!(!engine.needs_audio(), "its only light is away");
        engine.set_offline(HashSet::new());
        engine.tick(0.0, 0.016);
        assert!(engine.needs_audio());
        // and an effect that is fading out still counts, until it has gone
        let mut fading = meter(true, 1.0);
        fading.layers[0].layer.ease = effects::Ease { secs: 1.0, curve: effects::EaseCurve::Linear };
        engine.set_scene(fading.clone());
        // (with sound playing: with none a sound layer is already out of the way, and has nothing left to fade)
        for i in 0..12 {
            engine.push_audio(loud());
            engine.tick(i as f32 * 0.1, 0.1);
        }
        fading.layers[0].layer.enabled = false;
        engine.set_scene(fading);
        engine.push_audio(loud());
        engine.tick(1.3, 0.1);
        assert!(engine.needs_audio(), "still on its way out");
        for i in 0..14 {
            engine.push_audio(loud());
            engine.tick(1.4 + i as f32 * 0.1, 0.1);
        }
        assert!(!engine.needs_audio(), "gone");
    }

    #[test]
    fn a_sound_effect_that_is_out_of_the_way_because_it_has_heard_nothing_still_asks_for_sound_and_starts_when_it_comes() {
        let engine = strip_engine();
        // an effect that draws nothing at all (fully transparent) until it hears something, with an ease on top
        engine
            .register_program("shy", "//! audio\nfloat4 effect(Sample s) { Audio a = audio(); return float4(0.0, 1.0, 0.0, a.level > 0.05 ? 1.0 : 0.0); }")
            .unwrap();
        let mut layer = Layer::new(EffectSpec::new("shy"));
        layer.ease = effects::Ease { secs: 1.0, curve: effects::EaseCurve::Linear };
        let mut scene = Scene::all(EffectSpec::new("solid").color("color", Color::new(0.0, 0.0, 1.0)));
        scene.layers.push(effects::LayerAssignment { fixture: None, zone: None, layer });
        engine.set_scene(scene);
        assert!(engine.needs_audio(), "before the first frame");
        // minutes of silence: it is aside, at nothing, drawing nothing, and still it is waiting for sound
        for i in 0..400 {
            engine.tick(i as f32 * 0.1, 0.1);
        }
        assert!(engine.needs_audio(), "silent for a long time, and still asking: otherwise sound could never start it");
        assert!(first(&engine).b > 0.99 && first(&engine).g < 0.01, "and it shows nothing yet");
        // the sound arrives (the listening that was asked for starts): it shows, easing in
        let mut t = 40.0;
        for _ in 0..60 {
            engine.push_audio(loud());
            engine.tick(t, 0.1);
            t += 0.1;
        }
        assert!(first(&engine).g > 0.99, "it came in: {:?}", first(&engine));
    }
}
