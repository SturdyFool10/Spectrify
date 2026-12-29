//! Every standard effect, compiled by Slang and run on the CPU runtime, on canvases with rotated objects.

use canvas::{Canvas, Object, SamplePlan, Transform, Zone, ZoneLayout};
use effects::{stdlib, AudioState, EffectSpec, FrameInputs, ParamValue, Runtime};
use runtime_cpu::CpuRuntime;
use std::sync::OnceLock;

fn compiler() -> &'static slang::Compiler {
    static C: OnceLock<slang::Compiler> = OnceLock::new();
    C.get_or_init(slang::Compiler::new)
}

fn eval(spec: &EffectSpec, plan: &SamplePlan, time: f32, audio: AudioState, threads: usize) -> Vec<[f32; 4]> {
    let program = stdlib::get(&spec.program).unwrap_or_else(|| panic!("no effect {}", spec.program));
    let compiled = compiler().compile(&program).unwrap_or_else(|e| panic!("{e}"));
    let mut rt = CpuRuntime::new(threads);
    let h = rt.load(&compiled).unwrap_or_else(|e| panic!("{e}"));
    let mut out = Vec::new();
    rt.evaluate(h, plan, &FrameInputs { time, dt: 0.016, frame: 0, audio , extras: Default::default() }, &spec.pack(&program), &mut Vec::new(), &mut out).unwrap_or_else(|e| panic!("{}: {e}", spec.program));
    assert_eq!(out.len(), plan.len());
    out
}

fn strip(deg: f32) -> SamplePlan {
    let mut c = Canvas::new();
    c.place(Object::new("s", "f").placed(Transform::default().rotated(deg)).zone(Zone::new("z", 0, 0, ZoneLayout::Line { count: 20, length: 19.0 })));
    // a fixed view, so rotating the strip changes where it sits in it
    c.view = Some(canvas::Rect::new([-10.0, -10.0], [10.0, 10.0]));
    c.plan()
}

fn mixed_canvas() -> SamplePlan {
    let mut c = Canvas::new();
    c.place(Object::new("strip", "a").placed(Transform::at(-20.0, 5.0).rotated(30.0)).zone(Zone::new("s", 0, 0, ZoneLayout::Line { count: 30, length: 29.0 })));
    c.place(Object::new("panel", "b").placed(Transform::at(15.0, -4.0).rotated(-15.0)).zone(Zone::new("g", 0, 0, ZoneLayout::Grid { cols: 12, rows: 6, pitch_x: 1.0, pitch_y: 1.0 })));
    c.place(Object::new("fan", "c").placed(Transform::at(0.0, 20.0)).zone(Zone::new("r", 0, 0, ZoneLayout::Ring { count: 16, radius: 4.0, start_angle: 0.0, clockwise: false })));
    c.place(Object::new("lamp", "d").placed(Transform::at(30.0, 20.0)).zone(Zone::new("p", 0, 0, ZoneLayout::Point)));
    c.plan()
}

fn loud() -> AudioState {
    AudioState { level: 0.8, peak: 0.9, beat: true, beat_env: 1.0, bass: 0.9, mids: 0.6, treble: 0.5, bands: std::array::from_fn(|i| 0.9 - i as f32 * 0.04), beat_count: 20, beat_times: [1.1, 0.9, 0.7, 0.55, 0.4, 0.25, 0.1, -0.2], beat_powers: [0.9, 0.8, 0.9, 0.7, 0.8, 0.9, 0.6, 0.9] }
}

fn luma(p: &[f32; 4]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

#[test]
fn every_standard_effect_compiles_and_runs_on_the_cpu_over_every_kind_of_zone() {
    let plan = mixed_canvas();
    assert_eq!(plan.len(), 30 + 72 + 16 + 1);
    for program in stdlib::all() {
        let spec = EffectSpec::new(&program.id);
        let mut ever_lit = false;
        for step in 0..6 {
            let audio = if step % 2 == 0 { loud() } else { AudioState::silent() };
            for px in eval(&spec, &plan, step as f32 * 0.37, audio, 1) {
                assert!(px.iter().all(|c| c.is_finite() && *c > -1e-4 && *c < 1.0001), "{} gave {px:?}", program.id);
                assert!((px[3] - 1.0).abs() < 1e-6, "{} alpha {}", program.id, px[3]);
                ever_lit |= luma(&px) > 0.02;
            }
        }
        assert!(ever_lit, "{} never lit anything", program.id);
    }
}

#[test]
fn audio_effects_are_dark_in_silence_and_react_to_sound() {
    let plan = mixed_canvas();
    for program in stdlib::all().into_iter().filter(|p| p.audio_reactive) {
        let spec = EffectSpec::new(&program.id);
        let mean = |audio: AudioState| {
            let out = eval(&spec, &plan, 1.0, audio, 1);
            out.iter().map(luma).sum::<f32>() / out.len() as f32
        };
        let (quiet, noisy) = (mean(AudioState::silent()), mean(loud()));
        assert!(noisy > quiet + 0.05, "{}: silence {quiet}, loud {noisy}", program.id);
    }
}

#[test]
fn solid_and_gradient_are_exact() {
    let plan = strip(0.0);
    let solid = eval(&EffectSpec::new("solid").color("color", rgb::Color::new(0.25, 0.5, 0.75)), &plan, 0.0, AudioState::silent(), 1);
    assert!(solid.iter().all(|p| (p[0] - 0.25).abs() < 1e-6 && (p[1] - 0.5).abs() < 1e-6 && (p[2] - 0.75).abs() < 1e-6));
    // a canvas-wide view of x from -9.5..9.5 so the end LEDs sit at uv 0 and 1
    let mut c = Canvas::new();
    c.place(Object::new("s", "f").zone(Zone::new("z", 0, 0, ZoneLayout::Line { count: 11, length: 10.0 })));
    let g = eval(&EffectSpec::new("gradient").color("from", rgb::Color::RED).color("to", rgb::Color::BLUE).with("mirror", ParamValue::Bool(false)), &c.plan(), 0.0, AudioState::silent(), 1);
    assert!((g[0][0] - 1.0).abs() < 1e-5 && g[0][2] < 1e-5, "{:?}", g[0]);
    assert!((g[5][0] - 0.5).abs() < 1e-5 && (g[5][2] - 0.5).abs() < 1e-5);
    assert!(g[10][0] < 1e-5 && (g[10][2] - 1.0).abs() < 1e-5, "a still gradient holds at its end: {:?}", g[10]);
}

#[test]
fn the_pattern_belongs_to_the_canvas_not_to_the_object() {
    // rainbow travelling along +x: a horizontal strip sees every hue, a vertical one sees a single hue
    let spec = EffectSpec::new("rainbow").float("angle", 0.0).float("scale", 1.0);
    let spread = |deg: f32| {
        let out = eval(&spec, &strip(deg), 0.0, AudioState::silent(), 1);
        let hue = |p: &[f32; 4]| rgb::Color::new(p[0], p[1], p[2]).to_hsv().0;
        let hs: Vec<f32> = out.iter().map(hue).collect();
        hs.iter().cloned().fold(0.0, f32::max) - hs.iter().cloned().fold(1.0, f32::min)
    };
    assert!(spread(0.0) > 0.6, "horizontal strip should span the hues");
    assert!(spread(90.0) < 0.02, "vertical strip sits at one x, so one hue: {}", spread(90.0));
    // and the same strip turned 180 degrees runs the hues backwards
    let fwd = eval(&spec, &strip(0.0), 0.0, AudioState::silent(), 1);
    let back = eval(&spec, &strip(180.0), 0.0, AudioState::silent(), 1);
    for i in 0..20 {
        for k in 0..3 {
            assert!((fwd[i][k] - back[19 - i][k]).abs() < 1e-3, "led {i}");
        }
    }
}

#[test]
fn time_moves_effects_and_params_steer_them() {
    let plan = strip(0.0);
    let spec = EffectSpec::new("rainbow").float("speed", 0.25);
    let (a, b) = (eval(&spec, &plan, 0.0, AudioState::silent(), 1), eval(&spec, &plan, 1.0, AudioState::silent(), 1));
    assert_ne!(a, b);
    // a quarter cycle per second for 4 s is a whole cycle: back where it started
    let c = eval(&spec, &plan, 4.0, AudioState::silent(), 1);
    for (p, q) in a.iter().zip(&c) {
        for k in 0..3 {
            assert!((p[k] - q[k]).abs() < 1e-3);
        }
    }
    let scanner = EffectSpec::new("scanner").color("color", rgb::Color::WHITE).float("speed", 0.5);
    let at0 = eval(&scanner, &plan, 0.0, AudioState::silent(), 1);
    let at1 = eval(&scanner, &plan, 2.0, AudioState::silent(), 1); // 0.5 sweeps/s: the far end after 2 s
    let brightest = |v: &Vec<[f32; 4]>| v.iter().enumerate().max_by(|a, b| luma(a.1).partial_cmp(&luma(b.1)).unwrap()).unwrap().0;
    assert!(brightest(&at0) <= 1 && brightest(&at1) >= 18, "head at the start, then at the far end after one sweep: {} {}", brightest(&at0), brightest(&at1));
}

#[test]
fn audio_effects_respond_in_the_right_places() {
    let plan = strip(0.0);
    // spectrum: only the lowest bands loud -> the left end is bright, the right end dark
    let mut bass_only = AudioState::silent();
    bass_only.bands[..4].fill(1.0);
    let sp = eval(&EffectSpec::new("spectrum"), &plan, 0.0, bass_only, 1);
    assert!(luma(&sp[0]) > 0.1 && luma(&sp[19]) < 0.01, "{:?} {:?}", sp[0], sp[19]);
    // vu meter: lit length grows with loudness
    let lit = |level: f32| {
        let mut a = AudioState::silent();
        a.level = level;
        eval(&EffectSpec::new("vu_meter").float("gain", 1.0), &plan, 0.0, a, 1).iter().filter(|p| luma(p) > 0.2).count()
    };
    assert!(lit(0.9) > lit(0.4) + 5 && lit(0.1) < lit(0.4));
    // beat pulse: bright at the beat, gone once the envelope has decayed
    let at = |env: f32| {
        let mut a = AudioState::silent();
        a.beat_env = env;
        eval(&EffectSpec::new("beat_pulse"), &plan, 0.0, a, 1).iter().map(luma).sum::<f32>()
    };
    assert!(at(1.0) > 0.5 && at(0.0) < 1e-4);
}

#[test]
fn threads_do_not_change_the_result() {
    let mut c = Canvas::new();
    c.place(Object::new("big", "f").zone(Zone::new("g", 0, 0, ZoneLayout::Grid { cols: 40, rows: 25, pitch_x: 1.0, pitch_y: 1.0 })));
    let plan = c.plan();
    assert_eq!(plan.len(), 1000);
    for id in ["fire", "plasma", "twinkle"] {
        let spec = EffectSpec::new(id);
        assert_eq!(eval(&spec, &plan, 2.5, AudioState::silent(), 1), eval(&spec, &plan, 2.5, AudioState::silent(), 4), "{id}");
    }
}

fn run_frames(rt: &mut CpuRuntime, h: usize, params: &[f32], plan: &SamplePlan, frames: usize, dt: f32, audio_of: impl Fn(usize) -> AudioState) -> (Vec<[f32; 4]>, Vec<f32>) {
    let (mut state, mut out) = (Vec::new(), Vec::new());
    for f in 0..frames {
        let inputs = FrameInputs { time: f as f32 * dt, dt, frame: f as u32, audio: audio_of(f) , extras: Default::default() };
        rt.evaluate(h, plan, &inputs, params, &mut state, &mut out).unwrap();
    }
    (out, state)
}

#[test]
fn stateful_effects_remember_between_frames() {
    let plan = strip(0.0);
    let program = stdlib::get("meteor").unwrap();
    let compiled = compiler().compile(&program).unwrap();
    let params = EffectSpec::new("meteor").float("speed", 1.0).float("width", 0.05).float("decay", 3.0).pack(&program);
    let mut rt = CpuRuntime::new(1);
    let h = rt.load(&compiled).unwrap();
    // 20 frames at 20 ms: the head has moved 40% of the way across
    let (with_memory, state) = run_frames(&mut rt, h, &params, &plan, 20, 0.02, |_| AudioState::silent());
    // the same final instant evaluated cold (no history) shows only the head
    let mut cold_state = Vec::new();
    let mut cold = Vec::new();
    rt.evaluate(h, &plan, &FrameInputs { time: 19.0 * 0.02, dt: 0.02, frame: 19, audio: AudioState::silent() , extras: Default::default() }, &params, &mut cold_state, &mut cold).unwrap();
    let lit = |v: &[[f32; 4]]| v.iter().filter(|p| p[2] > 0.3).count();
    assert!(lit(&with_memory) > lit(&cold) + 3, "a trail behind the head: {} vs {} lit", lit(&with_memory), lit(&cold));
    assert_eq!(state.len(), plan.len() * 4, "the effect's memory is one float4 per LED");
    // and the trail fades: with the head parked (speed 0) and no new light, memory decays towards nothing
    let still = EffectSpec::new("meteor").float("speed", 0.0).float("decay", 6.0).pack(&program);
    let (mut st, mut o) = (state.clone(), Vec::new());
    for f in 0..60 {
        rt.evaluate(h, &plan, &FrameInputs { time: 0.4, dt: 0.02, frame: f, audio: AudioState::silent() , extras: Default::default() }, &still, &mut st, &mut o).unwrap();
    }
    let peak_before = state.iter().step_by(4).cloned().fold(0.0, f32::max);
    assert!(peak_before > 0.5);
    // the head is parked at x = 0 (and the canvas wraps, so x = 1 is the head too): the middle of the strip is far from
    // it, and what the earlier pass left there must have decayed to nothing
    assert!(st[10 * 4] < 0.01, "far from the head the trail has faded: {}", st[10 * 4]);
}

#[test]
fn sound_trails_hold_peaks_then_fall() {
    let plan = strip(0.0);
    let program = stdlib::get("sound_trails").unwrap();
    let compiled = compiler().compile(&program).unwrap();
    let params = EffectSpec::new("sound_trails").float("decay", 3.0).pack(&program);
    let mut rt = CpuRuntime::new(1);
    let h = rt.load(&compiled).unwrap();
    let burst = |f: usize| if f < 3 { loud() } else { AudioState::silent() };
    let (during, _) = run_frames(&mut rt, h, &params, &plan, 3, 0.02, burst);
    let (after, _) = run_frames(&mut rt, h, &params, &plan, 8, 0.02, burst); // 5 silent frames after the burst
    let (later, _) = run_frames(&mut rt, h, &params, &plan, 80, 0.02, burst);
    let total = |v: &[[f32; 4]]| v.iter().map(luma).sum::<f32>();
    assert!(total(&during) > 1.0, "lit during the burst");
    assert!(total(&after) > 0.2 * total(&during), "peaks are held after the sound stops: {} vs {}", total(&after), total(&during));
    assert!(total(&later) < 0.1 * total(&during), "and fall away: {}", total(&later));
}

/// A beat ripple spec with everything fixed, centred on the middle of the strip.
fn fixed_ripple() -> EffectSpec {
    EffectSpec::new("beat_ripple")
        .float("random_origin", 0.0)
        .float("color_mode", 2.0)
        .float("thickness_mode", 1.0)
        .float("thickness", 0.1)
        .float("decay_mode", 1.0)
        .float("decay", 0.05)
        .float("speed_mode", 1.0)
        .float("speed", 0.1)
        .float("resistance_mode", 2.0)
}

fn one_beat(at: f32) -> AudioState {
    let mut a = AudioState::silent();
    a.beat_count = 1;
    a.beat_times[0] = at;
    a.beat_powers[0] = 1.0;
    a
}

/// Where along the strip (distance from the middle, in LEDs) the ring is brightest.
fn ring_at(spec: &EffectSpec, time: f32, audio: AudioState) -> Option<f32> {
    let out = eval(spec, &strip(0.0), time, audio, 1);
    let (i, best) = out.iter().enumerate().map(|(i, p)| (i, luma(p))).fold((0, 0.0), |m, x| if x.1 > m.1 { x } else { m });
    (best > 0.05).then(|| (i as f32 - 9.5).abs())
}

#[test]
fn a_beat_ripple_spreads_from_each_beat_at_its_speed_and_fades() {
    // speed 0.1 of the 20-unit canvas a second: two seconds after the beat the ring is 4 units out
    let at = ring_at(&fixed_ripple(), 3.0, one_beat(1.0)).expect("a ring");
    assert!((at - 4.0).abs() < 1.1, "the ring is {at} out");
    // later it is further out
    let later = ring_at(&fixed_ripple(), 4.0, one_beat(1.0)).expect("a ring");
    assert!(later > at + 1.5, "{later} vs {at}");
    // before the beat, and with no beats at all, there is nothing
    assert!(ring_at(&fixed_ripple(), 0.5, one_beat(1.0)).is_none());
    assert!(ring_at(&fixed_ripple(), 3.0, AudioState::silent()).is_none());
    // and it fades: a fast fade leaves nothing after a few seconds
    let fast = fixed_ripple().float("decay", 6.0);
    assert!(ring_at(&fast, 3.0, one_beat(1.0)).is_none());
}

#[test]
fn resistance_slows_a_ring_and_the_other_setting_speeds_it_up() {
    let off = ring_at(&fixed_ripple(), 3.0, one_beat(1.0)).unwrap();
    let slowed = ring_at(&fixed_ripple().float("resistance_mode", 0.0).float("resistance", 1.2), 3.0, one_beat(1.0)).unwrap();
    let pushed = ring_at(&fixed_ripple().float("resistance_mode", 1.0).float("resistance_push", 0.4), 3.0, one_beat(1.0)).unwrap();
    assert!(slowed < off - 1.5, "slowed {slowed}, off {off}");
    assert!(pushed > off + 1.0, "pushed {pushed}, off {off}");
}

#[test]
fn random_settings_give_every_beat_its_own_look_and_stay_the_same_between_frames() {
    let plan = strip(0.0);
    let spec = EffectSpec::new("beat_ripple");
    let mut a = AudioState::silent();
    a.beat_count = 5;
    for i in 0..3 {
        a.beat_times[i] = 1.0 - i as f32 * 0.1;
        a.beat_powers[i] = 1.0;
    }
    let first = eval(&spec, &plan, 1.2, a.clone(), 1);
    assert_eq!(first, eval(&spec, &plan, 1.2, a.clone(), 1), "no flicker: the same beats give the same picture");
    // a different beat number is a different ring
    let mut b = a.clone();
    b.beat_count = 9;
    assert_ne!(first, eval(&spec, &plan, 1.2, b, 1));
    // random colours: different beats do not all share a hue
    let colours: Vec<[f32; 4]> = (1..=6)
        .map(|n| {
            let mut x = one_beat(1.0);
            x.beat_count = n;
            let out = eval(&spec.clone().float("random_origin", 0.0).float("thickness_mode", 1.0).float("thickness", 0.5).float("speed_mode", 1.0).float("speed", 0.01), &plan, 1.05, x, 1);
            out[10]
        })
        .collect();
    assert!(colours.iter().any(|c| (c[0] - colours[0][0]).abs() > 0.1 || (c[1] - colours[0][1]).abs() > 0.1), "{colours:?}");
}

#[test]
fn a_palette_colours_a_ring_with_one_of_its_colours_and_a_static_ring_with_its_colour() {
    let plan = strip(0.0);
    let mut x = one_beat(1.0);
    x.beat_count = 3;
    let wide = |spec: EffectSpec| spec.float("random_origin", 0.0).float("thickness_mode", 1.0).float("thickness", 0.6).float("speed_mode", 1.0).float("speed", 0.01).float("decay_mode", 1.0).float("decay", 0.05);
    let pal = wide(EffectSpec::new("beat_ripple").float("color_mode", 1.0).float("palette_size", 1.0));
    let got = eval(&pal, &plan, 1.05, x.clone(), 1)[10];
    // palette size 1: always the first palette colour (1, 0.15, 0.35), scaled by the ring's brightness
    assert!(got[0] > 0.3 && (got[1] / got[0] - 0.15).abs() < 0.03 && (got[2] / got[0] - 0.35).abs() < 0.03, "{got:?}");
    let stat = wide(EffectSpec::new("beat_ripple").float("color_mode", 2.0).color("color", rgb::Color::new(0.0, 1.0, 0.0)));
    let g = eval(&stat, &plan, 1.05, x, 1)[10];
    assert!(g[1] > 0.3 && g[0] < 0.01 && g[2] < 0.01, "{g:?}");
}
