//! Runs every standard effect on the real GPU and on the CPU runtime, over the same canvas, and compares.
//!
//! Needs a GPU and a display server (the engine opens a hidden window), so it is a custom-harness test: the
//! engine must own the main thread. Set `SPECTRIFY_SKIP_GPU_TESTS=1` to skip it (headless CI).

use canvas::{Canvas, Object, Transform, Zone, ZoneLayout};
use effects::{stdlib, AudioState, EffectSpec, FrameInputs, Runtime};
use runtime_cpu::CpuRuntime;
use std::sync::{Arc, Mutex};

fn plan() -> canvas::SamplePlan {
    let mut c = Canvas::new();
    c.place(Object::new("strip", "a").placed(Transform::at(-20.0, 5.0).rotated(30.0)).zone(Zone::new("s", 0, 0, ZoneLayout::Line { count: 30, length: 29.0 })));
    c.place(Object::new("panel", "b").placed(Transform::at(15.0, -4.0).rotated(-15.0)).zone(Zone::new("g", 0, 0, ZoneLayout::Grid { cols: 12, rows: 6, pitch_x: 1.0, pitch_y: 1.0 })));
    c.place(Object::new("fan", "c").placed(Transform::at(0.0, 20.0)).zone(Zone::new("r", 0, 0, ZoneLayout::Ring { count: 16, radius: 4.0, start_angle: 0.0, clockwise: false })));
    // enough samples to need several workgroups and a buffer regrow
    c.place(Object::new("wall", "d").placed(Transform::at(0.0, -30.0)).zone(Zone::new("w", 0, 0, ZoneLayout::Grid { cols: 50, rows: 20, pitch_x: 1.0, pitch_y: 1.0 })));
    c.plan()
}

fn audio() -> AudioState {
    AudioState { level: 0.7, peak: 0.85, beat: false, beat_env: 0.6, bass: 0.8, mids: 0.5, treble: 0.4, bands: std::array::from_fn(|i| 0.9 - i as f32 * 0.05), beat_count: 9, beat_times: [0.8, 0.5, 0.2, 0.0, -0.3, -0.8, -1.2, -2.0], beat_powers: [0.9, 0.7, 0.8, 0.6, 0.9, 0.7, 0.5, 0.8] }
}

fn compare(mut gpu: runtime_gpu::GpuRuntime) -> Result<String, String> {
    let compiler = slang::Compiler::new();
    let mut cpu = CpuRuntime::new(0);
    let plan = plan();
    let small = plan.filtered(|o, _| o == 0);
    let mut report = String::new();
    let only = std::env::var("SPECTRIFY_GPU_ONLY").ok();
    for program in stdlib::all().into_iter().filter(|p| only.as_deref().map_or(true, |o| o == p.id)) {
        let compiled = compiler.compile(&program).map_err(|e| e.to_string())?;
        let gh = gpu.load(&compiled).map_err(|e| format!("GPU load {}: {e}", program.id))?;
        let ch = cpu.load(&compiled).map_err(|e| format!("CPU load {}: {e}", program.id))?;
        let params = EffectSpec::new(&program.id).pack(&program);
        // small plan first, then the big one, so the scratch buffers regrow between them
        for (label, p) in [("small", &small), ("full", &plan)] {
            for time in [0.0f32, 1.7, 5.3] {
                let inputs = FrameInputs { time, dt: 0.016, frame: 3, audio: audio() , extras: Default::default() };
                let (mut g, mut c) = (Vec::new(), Vec::new());
                gpu.evaluate(gh, p, &inputs, &params, &mut Vec::new(), &mut g).map_err(|e| format!("GPU run {}: {e}", program.id))?;
                cpu.evaluate(ch, p, &inputs, &params, &mut Vec::new(), &mut c).map_err(|e| format!("CPU run {}: {e}", program.id))?;
                if g.len() != c.len() {
                    return Err(format!("{}: GPU gave {} samples, CPU {}", program.id, g.len(), c.len()));
                }
                let mut bad = 0;
                let mut worst = 0.0f32;
                for (a, b) in g.iter().zip(&c) {
                    let d = (0..4).map(|k| (a[k] - b[k]).abs()).fold(0.0, f32::max);
                    worst = worst.max(d);
                    bad += (d > 5e-3) as usize;
                }
                // Hashed/noise effects can legitimately differ by a rare floor() boundary; everything else must agree.
                let allowed = g.len() / 100;
                if bad > allowed || g.iter().all(|p| p[3] == 0.0) {
                    for (i, (a, b)) in g.iter().zip(&c).enumerate().filter(|(_, (a, b))| (0..4).any(|k| (a[k] - b[k]).abs() > 5e-3)).take(6) {
                        eprintln!("  sample {i}: pos {:?} uv {:?}\n    GPU {a:?}\n    CPU {b:?}", p.positions[i], p.uv[i]);
                    }
                    return Err(format!("{} ({label}, t={time}): {bad}/{} samples differ by more than 5e-3 (worst {worst}); GPU[0]={:?} CPU[0]={:?}", program.id, g.len(), g[0], c[0]));
                }
                if time == 1.7 && label == "full" {
                    report += &format!("  {:<14} ok  worst diff {worst:.2e}  ({} samples)\n", program.id, g.len());
                }
            }
        }
    }
    // Stateful effects: the memory lives on the host between frames and goes through the GPU each time.
    for id in ["meteor", "sound_trails"] {
        let program = stdlib::get(id).unwrap();
        let compiled = compiler.compile(&program).map_err(|e| e.to_string())?;
        let (gh, ch) = (gpu.load(&compiled).map_err(|e| e.to_string())?, cpu.load(&compiled).map_err(|e| e.to_string())?);
        let params = EffectSpec::new(id).pack(&program);
        let (mut gs, mut cs) = (Vec::new(), Vec::new());
        let (mut g, mut c) = (Vec::new(), Vec::new());
        for f in 0..25u32 {
            let a = if f % 7 < 2 { audio() } else { AudioState::silent() };
            let inputs = FrameInputs { time: f as f32 * 0.04, dt: 0.04, frame: f, audio: a , extras: Default::default() };
            gpu.evaluate(gh, &plan, &inputs, &params, &mut gs, &mut g).map_err(|e| format!("GPU run {id}: {e}"))?;
            cpu.evaluate(ch, &plan, &inputs, &params, &mut cs, &mut c).map_err(|e| format!("CPU run {id}: {e}"))?;
        }
        let worst = g.iter().zip(&c).map(|(a, b)| (0..4).map(|k| (a[k] - b[k]).abs()).fold(0.0f32, f32::max)).fold(0.0f32, f32::max);
        let state_worst = gs.iter().zip(&cs).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        if gs.len() != cs.len() || worst > 5e-3 || state_worst > 5e-3 || !gs.iter().any(|v| *v > 0.1) {
            return Err(format!("{id} over 25 frames: output differs by {worst}, state by {state_worst} (state sizes {} / {})", gs.len(), cs.len()));
        }
        report += &format!("  {id:<14} ok  25 frames of per-LED memory, worst diff {worst:.2e} (state {state_worst:.2e})\n");
    }
    gpu.shutdown();
    Ok(report)
}

fn main() {
    if std::env::var_os("SPECTRIFY_SKIP_GPU_TESTS").is_some() {
        println!("gpu tests skipped (SPECTRIFY_SKIP_GPU_TESTS)");
        return;
    }
    let (gpu, host) = runtime_gpu::channel();
    let outcome: Arc<Mutex<Option<Result<String, String>>>> = Arc::default();
    let out = outcome.clone();
    let worker = std::thread::spawn(move || {
        let r = compare(gpu);
        *out.lock().unwrap() = Some(r);
    });
    // watchdog: if the engine never comes up, the worker's requests time out and we fall through with an error
    let _ = sturdy::run(runtime_gpu::GpuHost::config(), host);
    let _ = worker.join();
    match outcome.lock().unwrap().take() {
        Some(Ok(report)) => println!("GPU matches CPU for every standard effect:\n{report}"),
        Some(Err(e)) => {
            eprintln!("GPU test failed: {e}");
            std::process::exit(1);
        }
        None => {
            eprintln!("GPU test did not finish");
            std::process::exit(1);
        }
    }
}
