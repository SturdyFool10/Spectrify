//! Every standard effect against the 60 fps budget: a frame is 16.7 ms, and the lights get a frame's worth of colours from every layer in it.

use canvas::{Canvas, Object, SamplePlan, Transform, Zone, ZoneLayout};
use effects::{stdlib, AudioState, EffectSpec, FrameInputs, Runtime};
use runtime_cpu::CpuRuntime;
use std::time::Instant;

/// 2000 LEDs of every shape: a 600 LED strip, a 40 x 25 matrix and a ring, all turned a little.
fn busy_canvas() -> SamplePlan {
    let mut c = Canvas::new();
    c.place(Object::new("strip", "a").placed(Transform::at(-20.0, 5.0).rotated(30.0)).zone(Zone::new("s", 0, 0, ZoneLayout::Line { count: 600, length: 120.0 })));
    c.place(Object::new("wall", "b").placed(Transform::at(15.0, -4.0).rotated(-15.0)).zone(Zone::new("g", 0, 0, ZoneLayout::Grid { cols: 40, rows: 25, pitch_x: 1.0, pitch_y: 1.0 })));
    c.place(Object::new("fan", "c").placed(Transform::at(0.0, 40.0)).zone(Zone::new("r", 0, 0, ZoneLayout::Ring { count: 400, radius: 20.0, start_angle: 0.0, clockwise: false })));
    c.plan()
}

fn audio() -> AudioState {
    AudioState { level: 0.7, peak: 0.85, beat: false, beat_env: 0.6, bass: 0.8, mids: 0.5, treble: 0.4, bands: std::array::from_fn(|i| 0.9 - i as f32 * 0.05), beat_count: 9, beat_times: [0.8, 0.5, 0.2, 0.0, -0.3, -0.8, -1.2, -2.0], beat_powers: [0.9, 0.7, 0.8, 0.6, 0.9, 0.7, 0.5, 0.8] }
}

#[test]
fn every_standard_effect_leaves_room_in_a_60_fps_frame_for_two_thousand_leds() {
    if !slang::cpu_jit_available() {
        eprintln!("no native CPU back-end on this machine: the interpreter is not held to this budget");
        return;
    }
    let plan = busy_canvas();
    assert_eq!(plan.len(), 2000);
    let compiler = slang::Compiler::new();
    let mut rt = CpuRuntime::new(0);
    let mut report = Vec::new();
    for program in stdlib::all() {
        let compiled = compiler.compile(&program).unwrap_or_else(|e| panic!("{e}"));
        let h = rt.load(&compiled).unwrap();
        let params = EffectSpec::new(&program.id).pack(&program);
        let (mut state, mut out) = (Vec::new(), Vec::new());
        let mut frame = |t: f32| {
            let inputs = FrameInputs { time: t, dt: 1.0 / 60.0, frame: 1, audio: audio(), extras: Default::default() };
            rt.evaluate(h, &plan, &inputs, &params, &mut state, &mut out).unwrap();
        };
        // the first frames load and warm things up
        for i in 0..3 {
            frame(i as f32 / 60.0);
        }
        let n = 40;
        let start = Instant::now();
        for i in 0..n {
            frame(1.0 + i as f32 / 60.0);
        }
        let ms = start.elapsed().as_secs_f64() * 1000.0 / n as f64;
        report.push((program.id.clone(), ms));
    }
    report.sort_by(|a, b| b.1.total_cmp(&a.1));
    eprintln!("slowest first, ms per frame for 2000 LEDs: {report:.2?}");
    // a few layers share a frame, and the fixtures and everything else need theirs: no single effect may take more than a third of it
    let slow: Vec<_> = report.iter().filter(|(_, ms)| *ms > 5.5).collect();
    assert!(slow.is_empty(), "too slow for 60 fps on 2000 LEDs (budget 5.5 ms): {slow:?}");
}
