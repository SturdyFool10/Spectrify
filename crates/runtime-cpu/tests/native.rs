//! Native machine code (Slang -> LLVM JIT) against the interpreter, for every standard effect.

use canvas::{Canvas, Object, SamplePlan, Transform, Zone, ZoneLayout};
use effects::{stdlib, AudioState, EffectSpec, FrameInputs, Runtime};
use runtime_cpu::{CpuMode, CpuRuntime};
use std::time::Instant;

fn mixed() -> SamplePlan {
    let mut c = Canvas::new();
    c.place(Object::new("strip", "a").placed(Transform::at(-20.0, 5.0).rotated(30.0)).zone(Zone::new("s", 0, 0, ZoneLayout::Line { count: 30, length: 29.0 })));
    c.place(Object::new("panel", "b").placed(Transform::at(15.0, -4.0).rotated(-15.0)).zone(Zone::new("g", 0, 0, ZoneLayout::Grid { cols: 12, rows: 6, pitch_x: 1.0, pitch_y: 1.0 })));
    c.place(Object::new("fan", "c").placed(Transform::at(0.0, 20.0)).zone(Zone::new("r", 0, 0, ZoneLayout::Ring { count: 16, radius: 4.0, start_angle: 0.0, clockwise: false })));
    c.place(Object::new("lamp", "d").placed(Transform::at(30.0, 20.0)).zone(Zone::new("p", 0, 0, ZoneLayout::Point)));
    c.plan()
}

fn big(cols: usize, rows: usize) -> SamplePlan {
    let mut c = Canvas::new();
    c.place(Object::new("wall", "w").placed(Transform::default().rotated(7.0)).zone(Zone::new("w", 0, 0, ZoneLayout::Grid { cols, rows, pitch_x: 1.0, pitch_y: 1.0 })));
    c.plan()
}

fn audio() -> AudioState {
    AudioState { level: 0.7, peak: 0.85, beat: false, beat_env: 0.6, bass: 0.8, mids: 0.5, treble: 0.4, bands: std::array::from_fn(|i| 0.9 - i as f32 * 0.05), beat_count: 9, beat_times: [0.8, 0.5, 0.2, 0.0, -0.3, -0.8, -1.2, -2.0], beat_powers: [0.9, 0.7, 0.8, 0.6, 0.9, 0.7, 0.5, 0.8] }
}

fn inputs(time: f32) -> FrameInputs {
    FrameInputs { time, dt: 0.016, frame: 1, audio: audio(), extras: Default::default() }
}

fn load(rt: &mut CpuRuntime, id: &str) -> (usize, Vec<f32>) {
    let program = stdlib::get(id).unwrap();
    let compiled = slang::Compiler::new().compile(&program).unwrap_or_else(|e| panic!("{e}"));
    (rt.load(&compiled).unwrap_or_else(|e| panic!("{e}")), EffectSpec::new(id).pack(&program))
}

fn jit_available() -> bool {
    slang::cpu_jit_available()
}

#[test]
fn native_code_agrees_with_the_interpreter_for_every_standard_effect() {
    if !jit_available() {
        eprintln!("no CPU shader back-end: skipping");
        return;
    }
    let (small, large) = (mixed(), big(60, 40));
    for program in stdlib::all() {
        let (mut native, mut interp) = (CpuRuntime::with_mode(4, CpuMode::Native), CpuRuntime::with_mode(4, CpuMode::Interpreter));
        let (hn, params) = load(&mut native, &program.id);
        let (hi, _) = load(&mut interp, &program.id);
        assert!(native.is_native(hn) && !interp.is_native(hi), "{}", program.id);
        for (label, plan) in [("small", &small), ("large", &large)] {
            for time in [0.0f32, 1.7, 5.3] {
                let (mut a, mut b) = (Vec::new(), Vec::new());
                native.evaluate(hn, plan, &inputs(time), &params, &mut Vec::new(), &mut a).unwrap();
                interp.evaluate(hi, plan, &inputs(time), &params, &mut Vec::new(), &mut b).unwrap();
                assert_eq!(a.len(), plan.len());
                let bad = a.iter().zip(&b).filter(|(x, y)| (0..4).any(|k| (x[k] - y[k]).abs() > 5e-3)).count();
                let worst = a.iter().zip(&b).map(|(x, y)| (0..4).map(|k| (x[k] - y[k]).abs()).fold(0.0f32, f32::max)).fold(0.0f32, f32::max);
                assert!(bad <= a.len() / 100, "{} ({label}, t={time}): {bad}/{} differ (worst {worst})", program.id, a.len());
            }
        }
    }
}

#[test]
fn native_code_is_much_faster_than_the_interpreter() {
    if !jit_available() {
        return;
    }
    let plan = big(100, 50); // 5000 LEDs
    let mut report = String::new();
    for id in ["rainbow", "plasma", "fire"] {
        let (mut native, mut interp) = (CpuRuntime::with_mode(1, CpuMode::Native), CpuRuntime::with_mode(1, CpuMode::Interpreter));
        let (hn, params) = load(&mut native, id);
        let (hi, _) = load(&mut interp, id);
        let mut out = Vec::new();
        let time = |rt: &mut CpuRuntime, h: usize, reps: u32, out: &mut Vec<[f32; 4]>| {
            rt.evaluate(h, &plan, &inputs(0.0), &params, &mut Vec::new(), out).unwrap(); // warm up
            let t = Instant::now();
            for i in 0..reps {
                rt.evaluate(h, &plan, &inputs(i as f32 * 0.1), &params, &mut Vec::new(), out).unwrap();
            }
            t.elapsed().as_secs_f64() * 1000.0 / reps as f64
        };
        let (n, i) = (time(&mut native, hn, 20, &mut out), time(&mut interp, hi, 3, &mut out));
        report += &format!("  {id:<8} 5000 LEDs, one thread: native {n:7.3} ms/frame   interpreter {i:8.2} ms/frame   ({:.0}x)\n", i / n);
        assert!(i / n > 5.0, "{id}: native {n} ms vs interpreter {i} ms");
    }
    println!("{report}");
}

#[test]
fn stateful_effects_agree_between_native_code_and_the_interpreter_over_many_frames() {
    if !jit_available() {
        return;
    }
    let plan = mixed();
    for id in ["meteor", "sound_trails"] {
        let (mut native, mut interp) = (CpuRuntime::with_mode(2, CpuMode::Native), CpuRuntime::with_mode(2, CpuMode::Interpreter));
        let (hn, params) = load(&mut native, id);
        let (hi, _) = load(&mut interp, id);
        let (mut sn, mut si) = (Vec::new(), Vec::new());
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for f in 0..40 {
            let inp = FrameInputs { time: f as f32 * 0.03, dt: 0.03, frame: f, audio: if f % 9 < 3 { audio() } else { AudioState::silent() } , extras: Default::default() };
            native.evaluate(hn, &plan, &inp, &params, &mut sn, &mut a).unwrap();
            interp.evaluate(hi, &plan, &inp, &params, &mut si, &mut b).unwrap();
        }
        let worst = a.iter().zip(&b).map(|(x, y)| (0..4).map(|k| (x[k] - y[k]).abs()).fold(0.0f32, f32::max)).fold(0.0f32, f32::max);
        let state_worst = sn.iter().zip(&si).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        assert_eq!(sn.len(), plan.len() * 4);
        assert!(worst < 1e-3 && state_worst < 1e-3, "{id}: output differs by {worst}, state by {state_worst}");
        assert!(sn.iter().any(|v| *v > 0.1), "{id}: the effect never remembered anything");
    }
}
