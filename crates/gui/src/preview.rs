//! A small stage for trying an effect: a grid of LEDs in the continuous space the effects work in, computed by the same engine the lights use.
//!
//! The preview always computes on the CPU: it is a few thousand points, and the GPU belongs to the layers that run on the lights.
//!
//! It has no clock of its own. The window asks for a frame each time it draws, with that moment's time, so what is on screen is always the
//! effect at the instant of the screen's own frame, whatever rate the window runs at: a clock of its own would beat against the display's and
//! drop or repeat frames. Changes of effect go to a worker thread, because compiling takes a moment, and a frame asked for while one is
//! compiling is skipped rather than waited for.

use canvas::{Canvas, Object, Zone, ZoneLayout};
use effects::{EffectSpec, Layer, LayerAssignment, Scene};
use rgb::Color;
use std::sync::{Arc, Mutex};

/// The fixture and zone the stage is made of.
pub const FIXTURE: &str = "preview";
pub const ZONE: &str = "stage";

enum Cmd {
    Show(EffectSpec),
    Register(String, String),
}

pub struct Preview {
    engine: engine::Engine,
    commands: std::sync::mpsc::Sender<Cmd>,
    errors: Arc<Mutex<Vec<String>>>,
    shown: Option<EffectSpec>,
    pub cols: usize,
    pub rows: usize,
    /// The stretch of canvas the stage covers, in canvas units.
    pub extent: [f32; 2],
}

impl Preview {
    /// A stage of `cols` x `rows` samples covering `extent` canvas units: the effect is worked out at the middle of each cell, so a fine grid
    /// is a picture and a coarse one is a mosaic, of the same space either way.
    pub fn start(cols: usize, rows: usize, extent: [f32; 2]) -> Result<Preview, String> {
        let engine = engine::Engine::new(Box::new(runtime_cpu::CpuRuntime::new(0)), 60.0).map_err(|e| e.to_string())?;
        engine.edit_canvas(|c: &mut Canvas| {
            let mut o = Object::new("Preview", FIXTURE);
            o.zones.push(Zone::new(ZONE, 0, 0, ZoneLayout::Grid { cols, rows, pitch_x: extent[0] / cols as f32, pitch_y: extent[1] / rows as f32 }));
            c.place(o);
        });
        let (commands, queue) = std::sync::mpsc::channel::<Cmd>();
        let errors: Arc<Mutex<Vec<String>>> = Arc::default();
        {
            let (engine, errors) = (engine.clone(), errors.clone());
            std::thread::Builder::new()
                .name("spectrify-preview".into())
                .spawn(move || {
                    while let Ok(first) = queue.recv() {
                        let mut batch = vec![first];
                        batch.extend(queue.try_iter());
                        // registering first, then only the newest thing to show
                        let last_show = batch.iter().rposition(|c| matches!(c, Cmd::Show(_)));
                        for (i, cmd) in batch.into_iter().enumerate() {
                            match cmd {
                                Cmd::Register(id, source) => {
                                    if let Err(e) = engine.register_program(&id, &source) {
                                        errors.lock().unwrap().push(format!("{id}: {e}"));
                                    }
                                }
                                Cmd::Show(spec) if Some(i) == last_show => {
                                    engine.set_scene(Scene { name: "preview".into(), default: None, overrides: Vec::new(), layers: vec![LayerAssignment { fixture: None, zone: None, layer: Layer::new(spec) }] });
                                }
                                Cmd::Show(_) => {}
                            }
                        }
                    }
                })
                .ok();
        }
        Ok(Preview { engine, commands, errors, shown: None, cols, rows, extent })
    }

    /// Shows `spec` (only does anything when it differs from what is shown).
    pub fn show(&mut self, spec: &EffectSpec) {
        if self.shown.as_ref() != Some(spec) {
            self.shown = Some(spec.clone());
            let _ = self.commands.send(Cmd::Show(spec.clone()));
        }
    }

    /// Makes a user's effect known (or replaces its previous version).
    pub fn register(&self, id: &str, source: &str) {
        let _ = self.commands.send(Cmd::Register(id.to_string(), source.to_string()));
    }

    /// Works out the frame for the moment `time` (seconds since the stage opened), `dt` after the last one. False if the engine was busy
    /// (an effect compiling): the picture then stays as it was.
    pub fn tick(&self, time: f32, dt: f32) -> bool {
        self.engine.try_tick(time, dt)
    }

    /// [`tick`](Self::tick) at a moment of the effects' clock, which fades across each turn of it.
    pub fn tick_at(&self, clock: effects::Clock, dt: f32) -> bool {
        self.engine.try_tick_at(clock, dt)
    }

    /// Whether the effect on the stage reacts to sound.
    pub fn needs_audio(&self) -> bool {
        self.engine.needs_audio()
    }

    /// Gives the effects this frame's sound.
    pub fn push_audio(&self, frame: rgb::AudioFrame) {
        self.engine.push_audio(frame);
    }

    pub fn set_pointer(&self, at: Option<[f32; 2]>, down: bool) {
        self.engine.set_pointer(at, down);
    }

    pub fn take_errors(&self) -> Vec<String> {
        std::mem::take(&mut *self.errors.lock().unwrap())
    }

    /// The colour of every LED, row by row from the top, as of the last frame (empty before the first).
    pub fn leds(&self) -> Vec<Color> {
        self.engine.colours().remove(&(FIXTURE.to_string(), ZONE.to_string())).unwrap_or_default()
    }
}

/// A stand-in for sound, for trying a sound effect when nothing is playing (or no device is chosen): a steady 120 beats a minute with a kick on
/// each beat and a spectrum that drifts about, so every part of a sound effect has something to react to. `last_beat` remembers which beat was
/// last announced.
pub fn demo_audio(time: f32, last_beat: &mut i64) -> rgb::AudioFrame {
    const BANDS: usize = 16;
    let beat_index = (time * 2.0).floor() as i64;
    let phase = (time * 2.0).fract();
    let kick = (-phase * 5.0).exp();
    let mut f = rgb::AudioFrame::silence(BANDS);
    for (i, b) in f.bands.iter_mut().enumerate() {
        let x = i as f32 / (BANDS - 1) as f32;
        // a hump that wanders along the spectrum, a strong bass on the kick, a little shimmer up high
        let wander = 0.5 + 0.5 * (time * 0.7).sin();
        let hump = (-((x - wander).powi(2)) * 18.0).exp();
        let bass = if x < 0.25 { kick } else { 0.0 };
        let shimmer = 0.15 * (0.5 + 0.5 * (time * 9.0 + i as f32 * 1.7).sin()) * x;
        *b = (0.55 * hump + 0.6 * bass + shimmer).clamp(0.0, 1.0);
    }
    f.level = (0.25 + 0.45 * kick + 0.15 * (time * 1.3).sin().abs()).clamp(0.0, 1.0);
    f.peak = (f.level + 0.15).clamp(0.0, 1.0);
    if beat_index != *last_beat {
        *last_beat = beat_index;
        f.beat = true;
        f.beat_strength = 0.9;
    }
    f
}

/// Where world point `(x, y)` is in a stage box of `w` x `h` pixels, from the box's top left (the stage is centred on the origin, y up).
pub fn world_to_box(extent: [f32; 2], w: f32, h: f32, x: f32, y: f32) -> [f32; 2] {
    [(x / extent[0] + 0.5) * w, (0.5 - y / extent[1]) * h]
}

/// The inverse of [`world_to_box`]: the world point under pixel `(px, py)` of the box.
pub fn box_to_world(extent: [f32; 2], w: f32, h: f32, px: f32, py: f32) -> [f32; 2] {
    [(px / w - 0.5) * extent[0], (0.5 - py / h) * extent[1]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_sound_effect_shows_something_with_the_demo_signal() {
        let mut p = Preview::start(8, 2, [8.0, 2.0]).unwrap();
        p.show(&EffectSpec::new("vu_meter"));
        let mut last = -1;
        let mut lit = false;
        for i in 0..200 {
            let t = i as f32 * 0.016;
            p.push_audio(demo_audio(t, &mut last));
            if p.tick(t, 0.016) && p.leds().iter().any(|c| c.g + c.r > 0.3) {
                lit = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(lit, "the meter lights with the demo sound");
    }

    #[test]
    fn the_demo_signal_has_beats_and_a_moving_spectrum() {
        let mut last = -1;
        let frames: Vec<_> = (0..180).map(|i| demo_audio(i as f32 / 60.0, &mut last)).collect();
        let beats = frames.iter().filter(|f| f.beat).count();
        assert!((5..=7).contains(&beats), "six beats in three seconds, not {beats}");
        assert!(frames.iter().all(|f| f.level > 0.0 && f.bands.iter().all(|b| (0.0..=1.0).contains(b))));
        assert_ne!(frames[0].bands, frames[100].bands);
    }

    #[test]
    fn a_frame_is_the_effect_at_the_moment_it_was_asked_for() {
        // a position-independent effect that changes with time: red grows with the time given, whatever the real time
        let mut p = Preview::start(4, 2, [4.0, 2.0]).unwrap();
        p.show(&EffectSpec::new("rainbow"));
        let mut at = |t: f32| {
            for _ in 0..200 {
                if p.tick(t, 1.0 / 60.0) && p.leds().first().is_some_and(|c| c.r + c.g + c.b > 0.0) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            p.leds()[0]
        };
        let (a, b, a2) = (at(0.0), at(3.0), at(0.0));
        assert_ne!((a.r, a.g, a.b), (b.r, b.g, b.b), "different moments, different pictures");
        assert_eq!((a.r, a.g, a.b), (a2.r, a2.g, a2.b), "the same moment, the same picture");
    }

    #[test]
    fn the_stage_runs_an_effect_and_a_changed_setting_reaches_it() {
        let mut p = Preview::start(8, 4, [8.0, 4.0]).unwrap();
        p.show(&EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0)));
        let mut leds = Vec::new();
        for i in 0..100 {
            p.tick(i as f32 / 60.0, 1.0 / 60.0);
            leds = p.leds();
            if leds.len() == 32 && leds[0].r > 0.5 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(leds.len(), 32);
        assert!(leds.iter().all(|c| c.r > 0.9 && c.g < 0.1), "{:?}", leds[0]);
        p.show(&EffectSpec::new("solid").color("color", Color::new(0.0, 0.0, 1.0)));
        for i in 0..100 {
            p.tick(2.0 + i as f32 / 60.0, 1.0 / 60.0);
            leds = p.leds();
            if leds.first().is_some_and(|c| c.b > 0.5) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(leds[31].b > 0.9 && leds[31].r < 0.1);
        p.register("mine", "float4 effect(Sample s) { return nope; }");
        let mut errors = Vec::new();
        for _ in 0..100 {
            errors = p.take_errors();
            if !errors.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(errors.iter().any(|e| e.contains("nope")), "{errors:?}");
    }

    #[test]
    fn the_stage_and_its_box_agree_about_where_things_are() {
        let (extent, w, h) = ([64.0, 36.0], 640.0, 360.0);
        // the top left corner of the box is the top left of the stage, the middle is the origin
        assert_eq!(box_to_world(extent, w, h, 0.0, 0.0), [-32.0, 18.0]);
        assert_eq!(box_to_world(extent, w, h, 320.0, 180.0), [0.0, 0.0]);
        for (x, y) in [(0.0, 0.0), (12.3, -7.7), (-31.5, 17.5)] {
            let b = world_to_box(extent, w, h, x, y);
            let q = box_to_world(extent, w, h, b[0], b[1]);
            assert!((q[0] - x).abs() < 1e-3 && (q[1] - y).abs() < 1e-3);
        }
    }

    #[test]
    fn a_fine_stage_samples_the_same_space_as_a_coarse_one() {
        // an effect that is a function of position gives the same picture at any resolution: sample a gradient across 16 and across 64 columns
        let run = |cols: usize| {
            let rows = cols / 4;
            let p = Preview::start(cols, rows, [64.0, 16.0]).unwrap();
            let mut p = p;
            p.show(&EffectSpec::new("gradient"));
            for i in 0..100 {
                p.tick(i as f32 / 60.0, 1.0 / 60.0);
                if p.leds().len() == cols * rows {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            let l = p.leds();
            (l[0], l[cols - 1])
        };
        let (a0, a1) = run(16);
        let (b0, b1) = run(64);
        for (x, y) in [(a0, b0), (a1, b1)] {
            assert!((x.r - y.r).abs() < 0.08 && (x.g - y.g).abs() < 0.08 && (x.b - y.b).abs() < 0.08, "{x:?} vs {y:?}");
        }
    }
}
