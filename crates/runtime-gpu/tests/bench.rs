//! Times a heavy user effect (a warped Julia set, hundreds of iterations per LED) on the real GPU and on the CPU runtime, over a
//! NightDriver-sized strip and over much bigger canvases, and checks the two agree.
//!
//! Needs a GPU and a display (custom harness, the engine owns the main thread). `SPECTRIFY_SKIP_GPU_TESTS=1` skips it.
//! `SPECTRIFY_BENCH_EFFECT=<file.slang>` times another effect.

use canvas::{Canvas, Object, Zone, ZoneLayout};
use effects::{AudioState, EffectSpec, FrameInputs, Program, Runtime};
use runtime_cpu::CpuRuntime;
use std::sync::{Arc, Mutex};
use std::time::Instant;

fn strips(n: usize) -> canvas::SamplePlan {
    let mut c = Canvas::new();
    for i in 0..n {
        c.place(Object::new(format!("strip{i}"), "s").placed(canvas::Transform::at(0.0, i as f32 * 2.0)).zone(Zone::new("z", 0, 0, ZoneLayout::Line { count: 322, length: 321.0 })));
    }
    c.plan()
}

fn bench(mut gpu: runtime_gpu::GpuRuntime) -> Result<String, String> {
    let path = std::env::var("SPECTRIFY_BENCH_EFFECT").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/effects/heavy_fractal.slang").to_string());
    let source = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    let program = Program::from_source("heavy_fractal", source).map_err(|e| e.to_string())?;
    let compiled = slang::Compiler::new().compile(&program).map_err(|e| e.to_string())?;
    let mut cpu = CpuRuntime::new(0);
    let (gh, ch) = (gpu.load(&compiled).map_err(|e| format!("GPU load: {e}"))?, cpu.load(&compiled).map_err(|e| format!("CPU load: {e}"))?);
    let mut report = format!("effect {path}\n  CPU runtime: {} ({} threads)\n", cpu.name(), std::thread::available_parallelism().map_or(1, |n| n.get()));
    report += &format!("  {:<28} {:>10} {:>12} {:>12} {:>9}\n", "case", "LEDs", "GPU ms/frame", "CPU ms/frame", "agree");
    let audio = AudioState::silent();
    for (iterations, octaves) in [(8, 2), (400, 5), (4000, 8)] {
        let mut spec = EffectSpec::new("heavy_fractal");
        spec = spec.float("iterations", iterations as f32).float("octaves", octaves as f32);
        let params = spec.pack(&program);
        for strips_n in [1usize, 10, 20, 40, 100] {
            let plan = strips(strips_n);
            let leds = plan.len();
            let mut time_of = |rt: &mut dyn Runtime, h: usize, frames: u32| -> Result<(f64, Vec<[f32; 4]>), String> {
                let mut out = Vec::new();
                // one warm-up frame (pipeline creation, buffer growth), then the timed ones
                rt.evaluate(h, &plan, &FrameInputs { time: 0.0, dt: 0.016, frame: 0, audio: audio.clone() , extras: Default::default() }, &params, &mut Vec::new(), &mut out).map_err(|e| e.to_string())?;
                let t = Instant::now();
                for f in 1..=frames {
                    rt.evaluate(h, &plan, &FrameInputs { time: 1.7 + f as f32 * 0.016, dt: 0.016, frame: f, audio: audio.clone() , extras: Default::default() }, &params, &mut Vec::new(), &mut out).map_err(|e| e.to_string())?;
                }
                let ms = t.elapsed().as_secs_f64() * 1000.0 / frames as f64;
                // one more frame at a fixed time, so the two runtimes can be compared on identical input
                rt.evaluate(h, &plan, &FrameInputs { time: 3.0, dt: 0.016, frame: 999, audio: audio.clone() , extras: Default::default() }, &params, &mut Vec::new(), &mut out).map_err(|e| e.to_string())?;
                Ok((ms, out))
            };
            // the CPU is slow on the big cases: fewer frames there
            let cpu_frames = if iterations as usize * leds > 4_000_000 { 2 } else { 6 };
            let (g_ms, g_out) = time_of(&mut gpu, gh, 30)?;
            let (c_ms, c_out) = time_of(&mut cpu, ch, cpu_frames)?;
            let bad = g_out.iter().zip(&c_out).filter(|(a, b)| (0..4).any(|k| (a[k] - b[k]).abs() > 5e-2)).count();
            report += &format!("  {:<28} {:>10} {:>12.3} {:>12.3} {:>9}\n", format!("{iterations} iter, {octaves} octaves"), leds, g_ms, c_ms, if bad == 0 { "yes".to_string() } else { format!("{bad} differ") });
        }
    }
    gpu.shutdown();
    Ok(report)
}

fn main() {
    if std::env::var_os("SPECTRIFY_SKIP_GPU_TESTS").is_some() {
        println!("gpu benchmark skipped (SPECTRIFY_SKIP_GPU_TESTS)");
        return;
    }
    let (gpu, host) = runtime_gpu::channel();
    let outcome: Arc<Mutex<Option<Result<String, String>>>> = Arc::default();
    let out = outcome.clone();
    let worker = std::thread::spawn(move || {
        *out.lock().unwrap() = Some(bench(gpu));
    });
    let _ = sturdy::run(runtime_gpu::GpuHost::config(), host);
    let _ = worker.join();
    match outcome.lock().unwrap().take() {
        Some(Ok(r)) => println!("{r}"),
        Some(Err(e)) => {
            eprintln!("benchmark failed: {e}");
            std::process::exit(1);
        }
        None => {
            eprintln!("benchmark did not finish");
            std::process::exit(1);
        }
    }
}
