use async_trait::async_trait;
use canvas::Transform;
use effects::EffectSpec;
use engine::{Engine, Override, Scene};
use rgb::{AudioFrame, Capabilities, ChannelDesc, Color, ColorModel, Device, DeviceInfo, Fixture, Pixels, Shape, Submission};
use runtime_cpu::CpuRuntime;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Log = Arc<Mutex<Vec<Submission>>>;

struct Recorder(DeviceInfo, Log);

#[async_trait]
impl Device for Recorder {
    fn info(&self) -> &DeviceInfo {
        &self.0
    }
    async fn submit(&mut self, s: &Submission) -> rgb::Result<()> {
        self.1.lock().unwrap().push(s.clone());
        Ok(())
    }
}

fn fixture(id: &str, channels: Vec<(&str, Shape)>, model: ColorModel) -> (Fixture, Log) {
    let log: Log = Arc::default();
    let caps = Capabilities { color: model, max_fps: 200.0, ..Default::default() };
    let info = DeviceInfo::new(id, id, "test", channels.into_iter().map(|(n, s)| ChannelDesc::new(n, s).caps(caps.clone())).collect());
    (Fixture::spawn(Box::new(Recorder(info, log.clone())), Default::default()), log)
}

fn last_rgb(log: &Log, channel: usize) -> Vec<[u8; 3]> {
    let log = log.lock().unwrap();
    for s in log.iter().rev() {
        if let Some(f) = s.frames.iter().find(|f| f.channel == channel) {
            if let Pixels::Rgb(p) = &f.pixels {
                return p.clone();
            }
        }
    }
    panic!("nothing submitted for channel {channel}")
}

fn engine() -> Engine {
    Engine::new(Box::new(CpuRuntime::new(1)), 60.0).unwrap_or_else(|e| panic!("{e}"))
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

fn hue(p: [u8; 3]) -> f32 {
    Color::from_u8(p[0], p[1], p[2]).to_hsv().0
}

#[tokio::test]
async fn one_rainbow_spans_two_devices_because_they_share_the_canvas() {
    let e = engine();
    let (left, llog) = fixture("left", vec![("s", Shape::strip(20))], ColorModel::Rgb);
    let (right, rlog) = fixture("right", vec![("s", Shape::strip(20))], ColorModel::Rgb);
    e.add_fixture(left, 1.0);
    e.add_fixture(right, 1.0);
    // place them far apart: left at x = -50, right at x = +50
    e.edit_canvas(|c| {
        c.object_mut("left").unwrap().transform = Transform::at(-50.0, 0.0);
        c.object_mut("right").unwrap().transform = Transform::at(50.0, 0.0);
    });
    e.set_scene(Scene::all(EffectSpec::new("rainbow").float("speed", 0.0).float("scale", 0.8)));
    e.tick(0.0, 0.016);
    settle().await;
    let (l, r) = (last_rgb(&llog, 0), last_rgb(&rlog, 0));
    // each strip is a short slice of one canvas-wide rainbow: the left one is all the early hues, the right one all the late ones
    let spread = |s: &[[u8; 3]]| s.iter().map(|p| hue(*p)).fold(0.0f32, f32::max) - s.iter().map(|p| hue(*p)).fold(1.0f32, f32::min);
    assert!(spread(&l) < 0.25 && spread(&r) < 0.25, "a 19cm strip on a ~120cm canvas sees a fraction of the hues");
    assert!(hue(r[0]) > hue(l[19]) + 0.4, "right strip is further along the rainbow: {} vs {}", hue(r[0]), hue(l[19]));
}

#[tokio::test]
async fn rotating_an_object_changes_what_it_shows_without_touching_the_effect() {
    let e = engine();
    let (f, log) = fixture("strip", vec![("s", Shape::strip(30))], ColorModel::Rgb);
    e.add_fixture(f, 1.0);
    e.edit_canvas(|c| c.view = Some(canvas::Rect::new([-20.0, -20.0], [20.0, 20.0])));
    e.set_scene(Scene::all(EffectSpec::new("rainbow").float("speed", 0.0).float("angle", 0.0)));
    e.tick(0.0, 0.016);
    settle().await;
    let flat = last_rgb(&log, 0);
    e.edit_canvas(|c| c.object_mut("strip").unwrap().transform = Transform::default().rotated(90.0));
    e.tick(0.0, 0.016);
    settle().await;
    let upright = last_rgb(&log, 0);
    let spread = |s: &[[u8; 3]]| s.iter().map(|p| hue(*p)).fold(0.0f32, f32::max) - s.iter().map(|p| hue(*p)).fold(1.0f32, f32::min);
    assert!(spread(&flat) > 0.3, "lying along x it sees many hues: {}", spread(&flat));
    assert!(spread(&upright) < 0.02, "standing along y it sits at one x: {}", spread(&upright));
}

#[tokio::test]
async fn zones_run_their_own_effects_and_uncovered_leds_stay_dark() {
    let e = engine();
    let (f, log) = fixture("desk", vec![("main", Shape::strip(30))], ColorModel::Rgb);
    e.add_fixture(f, 1.0);
    // split the strip into two zones, leaving pixels 10..20 uncovered
    e.edit_canvas(|c| {
        let o = c.object_mut("desk").unwrap();
        o.zones.clear();
        o.zones.push(canvas::Zone::new("head", 0, 0, canvas::ZoneLayout::Line { count: 10, length: 9.0 }).placed(Transform::at(-15.0, 0.0)));
        o.zones.push(canvas::Zone::new("tail", 0, 20, canvas::ZoneLayout::Line { count: 10, length: 9.0 }).placed(Transform::at(15.0, 0.0)));
    });
    e.set_scene(Scene {
        name: "split".into(),
        default: Some(EffectSpec::new("solid").color("color", Color::RED)),
        overrides: vec![Override { fixture: "desk".into(), zone: Some("tail".into()), effect: EffectSpec::new("solid").color("color", Color::BLUE) }],
        layers: vec![],
    });
    e.tick(0.0, 0.016);
    settle().await;
    let p = last_rgb(&log, 0);
    assert!(p[..10].iter().all(|c| *c == [255, 0, 0]), "head is red");
    assert!(p[10..20].iter().all(|c| *c == [0, 0, 0]), "no zone covers the middle");
    assert!(p[20..].iter().all(|c| *c == [0, 0, 255]), "tail override is blue");
}

#[tokio::test]
async fn unlike_devices_all_get_the_same_scene_in_their_own_colour_model() {
    let e = engine();
    let (strip, slog) = fixture("strip", vec![("s", Shape::strip(8))], ColorModel::Rgb);
    let (panel, plog) = fixture("panel", vec![("p", Shape::matrix(8, 4))], ColorModel::Rgb);
    let (bulb, blog) = fixture("bulb", vec![("b", Shape::Single)], ColorModel::Rgbw);
    for f in [strip, panel, bulb] {
        e.add_fixture(f, 1.0);
    }
    e.set_scene(Scene::all(EffectSpec::new("solid").color("color", Color::new(1.0, 0.5, 0.5))));
    e.tick(0.0, 0.016);
    settle().await;
    assert!(last_rgb(&slog, 0).iter().all(|c| *c == [255, 128, 128]));
    assert_eq!(last_rgb(&plog, 0).len(), 32);
    let log = blog.lock().unwrap();
    let Pixels::Rgbw(w) = &log.last().unwrap().frames[0].pixels else { panic!() };
    assert_eq!(w[0], [128, 0, 0, 128], "the bulb received the same colour as red + white");
}

#[tokio::test]
async fn user_effects_compile_run_and_bad_ones_are_rejected_without_breaking_the_old_one() {
    let e = engine();
    let (f, log) = fixture("strip", vec![("s", Shape::strip(4))], ColorModel::Rgb);
    e.add_fixture(f, 1.0);
    let src = "//! name Mine\n//! param level float 0.5 0 1\nfloat4 effect(Sample s) { return float4(p_level(), 0, 0, 1); }";
    e.register_program("mine", src).unwrap();
    assert!(e.programs().iter().any(|p| p.id == "mine") && e.programs().len() == 36);
    e.set_scene(Scene::all(EffectSpec::new("mine").float("level", 1.0)));
    e.tick(0.0, 0.016);
    settle().await;
    assert!(last_rgb(&log, 0).iter().all(|c| *c == [255, 0, 0]));
    let err = e.register_program("mine", "float4 effect(Sample s) { return nonsense; }").unwrap_err().to_string();
    assert!(err.contains("nonsense"), "{err}");
    e.tick(0.1, 0.016);
    settle().await;
    assert!(last_rgb(&log, 0).iter().all(|c| *c == [255, 0, 0]), "the previous version keeps running");
}

#[tokio::test]
async fn audio_effects_react_and_only_they_ask_for_audio() {
    let e = engine();
    let (f, log) = fixture("strip", vec![("s", Shape::strip(40))], ColorModel::Rgb);
    e.add_fixture(f, 1.0);
    e.set_scene(Scene::all(EffectSpec::new("rainbow")));
    assert!(!e.needs_audio());
    e.set_scene(Scene::all(EffectSpec::new("vu_meter").float("gain", 1.0)));
    assert!(e.needs_audio());
    let lit = |log: &Log| last_rgb(log, 0).iter().filter(|c| c.iter().any(|v| *v > 128)).count();
    e.tick(0.0, 0.016);
    settle().await;
    let quiet = lit(&log);
    let mut loud = AudioFrame::silence(16);
    loud.level = 0.9;
    e.push_audio(loud);
    e.tick(0.016, 0.016);
    settle().await;
    assert!(lit(&log) > quiet + 20, "{quiet} -> {}", lit(&log));
}

#[tokio::test]
async fn the_frame_clock_runs_on_its_own_thread() {
    let e = engine();
    let (f, log) = fixture("strip", vec![("s", Shape::strip(8))], ColorModel::Rgb);
    e.add_fixture(f, 1.0);
    e.set_scene(Scene::all(EffectSpec::new("rainbow")));
    let h = e.spawn();
    tokio::time::sleep(Duration::from_millis(400)).await;
    h.stop();
    let n = log.lock().unwrap().len();
    assert!((8..=30).contains(&n), "{n} frames in 0.4 s at 60 fps");
}

fn px(log: &Log, channel: usize) -> Vec<[u8; 3]> {
    last_rgb(log, channel)
}

#[tokio::test]
async fn layers_composite_over_the_base_effect_with_their_blend_mode() {
    use effects::{Layer, LayerAssignment};
    let e = engine();
    let (f, log) = fixture("strip", vec![("s", Shape::strip(4))], ColorModel::Rgb);
    e.add_fixture(f, 1.0);
    let red = || EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0));
    let blue = || EffectSpec::new("solid").color("color", Color::new(0.0, 0.0, 1.0));
    let scene = |blend, opacity| Scene { name: "l".into(), default: Some(red()), overrides: vec![], layers: vec![LayerAssignment { fixture: None, zone: None, layer: Layer::new(blue()).blend(blend, opacity) }] };

    e.set_scene(scene(rgb::BlendMode::Normal, 0.5));
    e.tick(0.0, 0.016);
    settle().await;
    assert!(px(&log, 0).iter().all(|c| c[0].abs_diff(128) <= 1 && c[1] == 0 && c[2].abs_diff(128) <= 1), "half-blue over red is purple: {:?}", px(&log, 0));

    e.set_scene(scene(rgb::BlendMode::Add, 1.0));
    e.tick(0.1, 0.016);
    settle().await;
    assert!(px(&log, 0).iter().all(|c| *c == [255, 0, 255]), "add blue to red: {:?}", px(&log, 0));

    e.set_scene(scene(rgb::BlendMode::Multiply, 1.0));
    e.tick(0.2, 0.016);
    settle().await;
    assert!(px(&log, 0).iter().all(|c| *c == [0, 0, 0]), "red times blue is black");

    e.set_scene(scene(rgb::BlendMode::Normal, 0.0));
    e.tick(0.3, 0.016);
    settle().await;
    assert!(px(&log, 0).iter().all(|c| *c == [255, 0, 0]), "an invisible layer changes nothing");
}

#[tokio::test]
async fn a_layer_can_target_one_zone_and_uses_the_effects_own_alpha() {
    use effects::{Layer, LayerAssignment};
    let e = engine();
    let (f, log) = fixture("desk", vec![("main", Shape::strip(20))], ColorModel::Rgb);
    e.add_fixture(f, 1.0);
    e.edit_canvas(|c| {
        let o = c.object_mut("desk").unwrap();
        o.zones.clear();
        o.zones.push(canvas::Zone::new("left", 0, 0, canvas::ZoneLayout::Line { count: 10, length: 9.0 }).placed(Transform::at(-10.0, 0.0)));
        o.zones.push(canvas::Zone::new("right", 0, 10, canvas::ZoneLayout::Line { count: 10, length: 9.0 }).placed(Transform::at(10.0, 0.0)));
    });
    e.register_program("half", "float4 effect(Sample s) { return float4(0.0, 1.0, 0.0, 0.5); }").unwrap();
    e.set_scene(Scene {
        name: "t".into(),
        default: Some(EffectSpec::new("solid").color("color", Color::WHITE)),
        overrides: vec![],
        layers: vec![LayerAssignment { fixture: Some("desk".into()), zone: Some("right".into()), layer: Layer::new(EffectSpec::new("half")) }],
    });
    e.tick(0.0, 0.016);
    settle().await;
    let p = px(&log, 0);
    assert!(p[..10].iter().all(|c| *c == [255, 255, 255]), "the left zone has no layer");
    // green at alpha 0.5 over white: half way to green
    assert!(p[10..].iter().all(|c| c[0].abs_diff(128) <= 1 && c[1] == 255 && c[2].abs_diff(128) <= 1), "{:?}", &p[10..12]);
}

#[tokio::test]
async fn stateful_effects_keep_their_memory_across_engine_frames() {
    let e = engine();
    let (f, log) = fixture("strip", vec![("s", Shape::strip(40))], ColorModel::Rgb);
    e.add_fixture(f, 1.0);
    e.set_scene(Scene::all(EffectSpec::new("meteor").float("speed", 1.0).float("width", 0.05).float("decay", 3.0).color("color", Color::WHITE).color("background", Color::BLACK)));
    for frame in 0..25 {
        e.tick(frame as f32 * 0.02, 0.02);
    }
    settle().await;
    let lit = px(&log, 0).iter().filter(|c| c[0] > 40).count();
    assert!(lit >= 8, "a trail of many LEDs behind a head only ~4 LEDs wide: {lit}");
}

#[tokio::test]
async fn the_frame_clock_holds_60_fps_with_a_busy_scene_on_a_long_strip() {
    use effects::{Layer, LayerAssignment};
    let e = Engine::new(Box::new(CpuRuntime::new(0)), 60.0).unwrap();
    let (f, _log) = fixture("nd", vec![("strip", Shape::strip(322))], ColorModel::Rgb);
    e.add_fixture(f, 1.0);
    let layer = |program: &str| LayerAssignment { fixture: None, zone: None, layer: Layer::new(EffectSpec::new(program)).blend(rgb::BlendMode::Add, 0.5) };
    // a base effect and three layers over it: four evaluations of 322 LEDs every frame
    e.set_scene(Scene { name: "busy".into(), default: Some(EffectSpec::new("rainbow")), overrides: vec![], layers: vec![layer("plasma"), layer("twinkle"), layer("fire")] });
    let h = e.spawn();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let s = e.stats();
    h.stop();
    assert_eq!(s.target_fps, 60.0);
    assert!(s.fps >= 57.0 && s.fps <= 63.0, "ran at {:.1} fps ({:.2} ms a frame, worst {:.2} ms, {} late of {})", s.fps, s.frame_ms, s.worst_ms, s.late, s.frames);
    assert!(s.frame_ms < 8.0, "a frame took {:.2} ms: not much room left in a 16.7 ms slot", s.frame_ms);
    assert!(s.on_target());
}

#[tokio::test]
async fn a_group_of_leds_from_two_devices_runs_its_own_effect_and_takes_those_pixels_over() {
    use canvas::{Group, GroupShape, LedRef, Object, Zone};
    let e = engine();
    let (fa, log_a) = fixture("a", vec![("s", Shape::strip(4))], ColorModel::Rgb);
    let (fb, log_b) = fixture("b", vec![("s", Shape::strip(4))], ColorModel::Rgb);
    e.add_fixture(fa, 1.0);
    e.add_fixture(fb, 1.0);
    // the group takes a's pixels 1 and 2 and b's pixel 3, in that order, and arranges them as a loop
    let led = |f: &str, p: usize| LedRef { fixture: f.into(), channel: 0, pixel: p, at: [0.0, 0.0] };
    let group = Group { members: vec![led("a", 1), led("a", 2), led("b", 3)], shape: GroupShape::Loop { radius: 3.0, start_degrees: 90.0, clockwise: true } };
    e.edit_canvas(|c| {
        let mut z = Zone::new("Loop", 0, 0, group.layout());
        z.group = Some(group.clone());
        c.place(Object::new("Loop", "group:1").placed(Transform::at(0.0, 40.0)).zone(z));
    });
    // everything runs blue, except the group, which runs red
    let red = EffectSpec::new("solid").color("color", Color::new(1.0, 0.0, 0.0));
    let blue = EffectSpec::new("solid").color("color", Color::new(0.0, 0.0, 1.0));
    e.set_scene(Scene { name: "g".into(), default: Some(blue), overrides: vec![Override { fixture: "group:1".into(), zone: None, effect: red }], layers: vec![] });
    e.tick(0.0, 0.016);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (a, b) = (px(&log_a, 0), px(&log_b, 0));
    assert_eq!((a[0], a[1], a[2], a[3]), ([0, 0, 255], [255, 0, 0], [255, 0, 0], [0, 0, 255]), "a: its own pixels 0 and 3 blue, the two the group took red");
    assert_eq!((b[0], b[2], b[3]), ([0, 0, 255], [0, 0, 255], [255, 0, 0]), "b: only pixel 3 is the group's");
    // what the group shows is available as one zone, in its own order, for a preview
    let shown = e.colours();
    assert_eq!(shown.get(&("group:1".to_string(), "Loop".to_string())).map(Vec::len), Some(3));
}
