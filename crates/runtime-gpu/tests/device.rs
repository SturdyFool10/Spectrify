//! Effects on compute devices: no window, any thread, more than one GPU at a time. Needs a GPU that can make a device without a window; says so
//! and passes where there is none.

use canvas::{Canvas, Object, Zone, ZoneLayout};
use effects::{stdlib, AudioState, EffectSpec, FrameInputs, Runtime};
use runtime_cpu::CpuRuntime;
use runtime_gpu::device::DeviceRuntime;
use std::sync::Arc;
use sturdy::compute::{Access, Arg, Binding, ComputeDevice, ComputeRequest};

fn plan() -> canvas::SamplePlan {
    let mut c = Canvas::new();
    c.place(Object::new("strip", "a").zone(Zone::new("s", 0, 0, ZoneLayout::Line { count: 200, length: 100.0 })));
    c.place(Object::new("panel", "b").zone(Zone::new("g", 0, 0, ZoneLayout::Grid { cols: 20, rows: 10, pitch_x: 1.0, pitch_y: 1.0 })));
    c.plan()
}

fn inputs(t: f32) -> FrameInputs {
    FrameInputs { time: t, dt: 0.016, frame: 1, audio: AudioState::silent(), extras: Default::default() }
}

fn compile(id: &str) -> (effects::Compiled, Vec<f32>) {
    let program = stdlib::get(id).unwrap();
    let compiled = slang::Compiler::new().compile(&program).unwrap_or_else(|e| panic!("{e}"));
    (compiled.as_ref().clone(), EffectSpec::new(id).pack(&program))
}

fn adapters() -> Vec<sturdy::device::Adapter> {
    sturdy::device::enumerate_adapters()
}

/// A device on the first adapter that can make one, or none (and why) on a machine that cannot.
fn any_device() -> Option<ComputeDevice> {
    for a in adapters() {
        match ComputeDevice::open_adapter(&a) {
            Ok(d) => return Some(d),
            Err(e) => eprintln!("no compute device on {}: {e}", a.name),
        }
    }
    None
}

fn close(a: &[[f32; 4]], b: &[[f32; 4]], tolerance: f32) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.iter().zip(y).all(|(p, q)| (p - q).abs() <= tolerance))
}

#[test]
fn an_effect_runs_on_a_device_with_no_window_and_agrees_with_the_cpu() {
    let Some(device) = any_device() else { return eprintln!("skipped: no GPU can make a device without a window") };
    eprintln!("on {} ({})", device.name(), if device.is_queued() { "queued to the device's thread" } else { "on the caller's thread" });
    let plan = plan();
    let mut cpu = CpuRuntime::new(1);
    let mut gpu = DeviceRuntime::new(device);
    for id in ["rainbow", "plasma", "fire", "meteor", "voronoi", "swirl"] {
        let (compiled, params) = compile(id);
        let (hc, hg) = (cpu.load(&compiled).unwrap(), gpu.load(&compiled).unwrap());
        let (mut sc, mut sg) = (Vec::new(), Vec::new());
        let (mut oc, mut og) = (Vec::new(), Vec::new());
        // a few frames, so an effect with memory (meteor) shows that its state survives the trip
        for f in 0..4 {
            let inp = inputs(0.4 + f as f32 * 0.05);
            cpu.evaluate(hc, &plan, &inp, &params, &mut sc, &mut oc).unwrap();
            gpu.evaluate(hg, &plan, &inp, &params, &mut sg, &mut og).unwrap();
        }
        assert_eq!(og.len(), plan.len());
        assert!(close(&oc, &og, 2e-3), "{id}: the GPU and the CPU disagree: {:?} vs {:?}", oc[3], og[3]);
    }
}

#[test]
fn a_shader_can_be_run_from_many_threads_at_once() {
    let Some(device) = any_device() else { return eprintln!("skipped: no GPU can make a device without a window") };
    let plan = plan();
    let (compiled, params) = compile("rainbow");
    let shader = Arc::new(
        device
            .shader(
                &compiled.spirv,
                effects::contract::ENTRY_POINT,
                "rainbow",
                &[Binding::new(0, Access::Read), Binding::new(1, Access::Read), Binding::new(2, Access::Read), Binding::new(3, Access::Write), Binding::new(4, Access::Scratch)],
            )
            .unwrap(),
    );
    let (a, b) = effects::sample_buffers(&plan);
    let bytes = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
    let n = plan.len();
    // the same frame from eight threads, each several times, and different times from different threads: every result is right for its own time
    let results: Vec<(f32, Vec<u8>)> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..8)
            .map(|t| {
                let (shader, plan, params, a, b) = (shader.clone(), &plan, &params, bytes(&a), bytes(&b));
                s.spawn(move || {
                    let time = 0.1 * t as f32;
                    let globals = bytes(&inputs(time).globals(plan, params));
                    let mut out = vec![0u8; n * 16];
                    for _ in 0..5 {
                        shader.run([(n as u32).div_ceil(64), 1, 1], &mut [Arg::In(&a), Arg::In(&b), Arg::In(&globals), Arg::Out(&mut out), Arg::Scratch(n * 16)]).unwrap();
                    }
                    (time, out)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut cpu = CpuRuntime::new(1);
    let hc = cpu.load(&compiled).unwrap();
    for (time, bytes) in results {
        let got: Vec<[f32; 4]> = bytes.chunks_exact(16).map(|c| std::array::from_fn(|i| f32::from_le_bytes(c[i * 4..i * 4 + 4].try_into().unwrap()))).collect();
        let mut want = Vec::new();
        cpu.evaluate(hc, &plan, &inputs(time), &params, &mut Vec::new(), &mut want).unwrap();
        assert!(close(&want, &got, 2e-3), "the picture for t={time} came back wrong");
    }
}

#[test]
fn two_gpus_compute_at_the_same_time() {
    let all = adapters();
    let mut devices = Vec::new();
    for a in &all {
        match ComputeDevice::open_adapter(a) {
            Ok(d) => devices.push(d),
            Err(e) => eprintln!("no compute device on {}: {e}", a.name),
        }
    }
    if devices.len() < 2 {
        return eprintln!("skipped: {} GPU(s) can make a device without a window; this needs two", devices.len());
    }
    let names: Vec<&str> = devices.iter().map(|d| d.name()).collect();
    eprintln!("running on {names:?} together");
    assert_ne!(devices[0].adapter().physical_device_id, devices[1].adapter().physical_device_id, "two different GPUs");
    let plan = plan();
    let (compiled, params) = compile("plasma");
    let started = std::time::Instant::now();
    let frames: Vec<Vec<[f32; 4]>> = std::thread::scope(|s| {
        let handles: Vec<_> = devices
            .iter()
            .map(|d| {
                let (plan, compiled, params) = (&plan, &compiled, &params);
                s.spawn(move || {
                    let mut rt = DeviceRuntime::new(d.clone());
                    let h = rt.load(compiled).unwrap();
                    let mut out = Vec::new();
                    for f in 0..30 {
                        rt.evaluate(h, plan, &inputs(f as f32 * 0.02), params, &mut Vec::new(), &mut out).unwrap();
                    }
                    out
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    eprintln!("30 frames on each in {:?}", started.elapsed());
    assert!(close(&frames[0], &frames[1], 2e-3), "two different GPUs gave different pictures");
    // and a request names one: the one that was asked for is the one that is used
    let wanted = &all[all.len() - 1];
    if let Ok(d) = ComputeDevice::open(&ComputeRequest::adapter(wanted.stable_id.clone())) {
        assert_eq!(d.adapter().stable_id, wanted.stable_id);
    }
}

#[test]
fn work_queued_from_one_thread_runs_in_order_and_a_panic_comes_back_to_the_caller() {
    let Some(device) = any_device() else { return eprintln!("skipped: no GPU can make a device without a window") };
    let order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let pending: Vec<_> = (0..20)
        .map(|i| {
            let order = order.clone();
            device.submit(move |_| {
                order.lock().unwrap().push(i);
                i * 2
            })
        })
        .collect();
    let doubled: Vec<i32> = pending.into_iter().map(|p| p.wait()).collect();
    assert_eq!(doubled, (0..20).map(|i| i * 2).collect::<Vec<_>>());
    assert_eq!(*order.lock().unwrap(), (0..20).collect::<Vec<_>>(), "in the order queued");
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| device.with(|_| -> () { panic!("boom") })));
    assert!(r.is_err(), "a panic on the device's thread reaches the thread that asked");
    // and the device still works afterwards
    assert_eq!(device.with(|rhi| rhi.limits().max_compute_workgroup_size_x > 0), true);
}

#[test]
fn sound_effects_hear_the_sound_on_a_device_as_on_the_cpu() {
    let Some(device) = any_device() else { return eprintln!("skipped: no GPU can make a device without a window") };
    let plan = plan();
    let mut cpu = CpuRuntime::new(1);
    let mut gpu = DeviceRuntime::new(device);
    let mut loud = AudioState::silent();
    loud.level = 0.6;
    loud.peak = 0.8;
    loud.bass = 0.7;
    loud.mids = 0.4;
    loud.treble = 0.2;
    loud.beat = true;
    loud.beat_env = 1.0;
    loud.beat_count = 12;
    loud.beat_times = [0.45, 0.3, 0.2, 0.1, 0.0, -0.4, -0.9, -1.5];
    loud.beat_powers = [0.9, 0.8, 0.7, 0.9, 0.6, 0.8, 0.7, 0.5];
    for (i, b) in loud.bands.iter_mut().enumerate() {
        *b = 1.0 - i as f32 / 20.0;
    }
    for id in ["vu_meter", "spectrum", "equalizer", "beat_pulse", "beat_ripple", "sound_rainbow"] {
        let (compiled, params) = compile(id);
        let (hc, hg) = (cpu.load(&compiled).unwrap(), gpu.load(&compiled).unwrap());
        let (mut sc, mut sg, mut oc, mut og) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let quiet = inputs(0.5);
        let heard = FrameInputs { audio: loud.clone(), ..inputs(0.5) };
        cpu.evaluate(hc, &plan, &quiet, &params, &mut sc, &mut oc).unwrap();
        let silent_out = oc.clone();
        cpu.evaluate(hc, &plan, &heard, &params, &mut sc, &mut oc).unwrap();
        gpu.evaluate(hg, &plan, &heard, &params, &mut sg, &mut og).unwrap();
        assert_ne!(silent_out, oc, "{id}: the sound changes nothing on the CPU");
        assert!(close(&oc, &og, 2e-3), "{id}: the device does not hear what the CPU hears: {:?} vs {:?}", oc[10], og[10]);
    }
}

/// What the process holds, in kB (Linux; 0 elsewhere, which skips the check).
fn resident_kb() -> u64 {
    std::fs::read_to_string("/proc/self/statm").ok().and_then(|s| s.split_whitespace().nth(1).and_then(|n| n.parse::<u64>().ok())).map_or(0, |pages| pages * 4)
}

#[test]
fn running_an_effect_for_tens_of_thousands_of_frames_does_not_grow_the_process() {
    let Some(device) = any_device() else { return eprintln!("skipped: no GPU can make a device without a window") };
    let plan = plan();
    let mut gpu = DeviceRuntime::new(device);
    let (compiled, params) = compile("meteor");
    let handle = gpu.load(&compiled).unwrap();
    let (mut state, mut out) = (Vec::new(), Vec::new());
    let mut run = |frames: usize| {
        for f in 0..frames {
            gpu.evaluate(handle, &plan, &inputs(f as f32 * 0.016), &params, &mut state, &mut out).unwrap();
        }
    };
    // the first frames set up buffers, pipelines and caches: let those settle before looking
    run(300);
    let before = resident_kb();
    run(20_000);
    let after = resident_kb();
    // This measures the whole test process, and the other tests of this file run beside it, so it looks for what they cannot add: a command
    // buffer left behind by every frame was about 25 kB each, half a gigabyte over this run.
    assert!(before == 0 || after < before + 150_000, "20000 frames grew the process from {before} kB to {after} kB");
}
