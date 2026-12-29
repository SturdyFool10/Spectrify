//! Scratch probe: compare GPU and CPU on a hand-written effect. SPECTRIFY_PROBE_SRC=<file with an effect>.
use canvas::{Canvas, Object, Zone, ZoneLayout};
use effects::{AudioState, FrameInputs, Program, Runtime};
use std::sync::{Arc, Mutex};

fn main() {
    let Some(path) = std::env::var_os("SPECTRIFY_PROBE_SRC") else { return };
    let src = std::fs::read_to_string(path).unwrap();
    let (gpu, host) = runtime_gpu::channel();
    let out: Arc<Mutex<String>> = Arc::default();
    let o2 = out.clone();
    let t = std::thread::spawn(move || {
        let mut gpu = gpu;
        let p = Program::from_source("probe", src).unwrap();
        let c = slang::Compiler::new().compile(&p).unwrap_or_else(|e| panic!("{e}"));
        let mut cv = Canvas::new();
        cv.place(Object::new("s", "f").zone(Zone::new("z", 0, 0, ZoneLayout::Line { count: 5, length: 4.0 })));
        let plan = cv.plan();
        let mut cpu = runtime_cpu::CpuRuntime::new(1);
        let (gh, ch) = (gpu.load(&c).unwrap(), cpu.load(&c).unwrap());
        let inputs = FrameInputs { time: 0.0, dt: 0.0, frame: 0, audio: AudioState::silent() , extras: Default::default() };
        let (mut g, mut cc) = (vec![], vec![]);
        let params: Vec<f32> = p.params.iter().flat_map(|d| d.default.clone()).collect();
        gpu.evaluate(gh, &plan, &inputs, &params, &mut vec![], &mut g).unwrap();
        cpu.evaluate(ch, &plan, &inputs, &params, &mut vec![], &mut cc).unwrap();
        let mut s = String::new();
        for i in 0..5 {
            s += &format!("  {i}: GPU {:?}\n     CPU {:?}\n", g[i], cc[i]);
        }
        *o2.lock().unwrap() = s;
        gpu.shutdown();
    });
    let _ = sturdy::run(runtime_gpu::GpuHost::config(), host);
    t.join().unwrap();
    println!("{}", out.lock().unwrap());
}
