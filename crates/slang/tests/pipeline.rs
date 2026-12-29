use canvas::{Canvas, Object, Zone, ZoneLayout};
use effects::{AudioState, FrameInputs, Program, Runtime};
use runtime_cpu::CpuRuntime;
use slang::Compiler;

fn inputs(time: f32) -> FrameInputs {
    FrameInputs { time, dt: 0.016, frame: 0, audio: AudioState::silent(), extras: Default::default() }
}

#[test]
fn slang_compiles_and_the_cpu_runtime_evaluates_it() {
    let program = Program::from_source(
        "probe",
        "//! param gain float 1.0 0 4\nfloat4 effect(Sample s) { return float4(s.uv.x * p_gain(), s.local.y, float(s.index) / float(max(s.count, 1u)), 1.0); }\n",
    )
    .unwrap();
    let compiled = Compiler::new().compile(&program).unwrap_or_else(|e| panic!("{e}"));
    assert!(compiled.spirv.len() > 100 && compiled.spirv[..4] == [0x03, 0x02, 0x23, 0x07], "SPIR-V magic");
    assert!(compiled.wgsl.contains("@compute"), "{}", compiled.wgsl);

    let mut c = Canvas::new();
    c.place(Object::new("strip", "f").zone(Zone::new("z", 0, 0, ZoneLayout::Line { count: 5, length: 8.0 })));
    let plan = c.plan();
    let mut rt = CpuRuntime::new(1);
    let h = rt.load(&compiled).unwrap_or_else(|e| panic!("{e}\n{}", compiled.wgsl));
    let mut out = Vec::new();
    rt.evaluate(h, &plan, &inputs(0.0), &program.params.iter().flat_map(|p| p.default.clone()).collect::<Vec<_>>(), &mut Vec::new(), &mut out).unwrap();
    assert_eq!(out.len(), 5);
    for (i, px) in out.iter().enumerate() {
        assert!((px[0] - i as f32 / 4.0).abs() < 1e-5, "uv.x of LED {i}: {px:?}");
        assert!((px[2] - i as f32 / 5.0).abs() < 1e-5 && px[3] == 1.0);
    }
    // the parameter reaches the shader
    rt.evaluate(h, &plan, &inputs(0.0), &[2.0], &mut Vec::new(), &mut out).unwrap();
    assert!((out[4][0] - 2.0).abs() < 1e-5);
}

#[test]
fn compile_errors_name_the_effect_and_are_cached_when_fine() {
    let bad = Program::from_source("broken", "float4 effect(Sample s) { return float4(undefinedThing, 0, 0, 1); }").unwrap();
    let e = Compiler::new().compile(&bad).unwrap_err().to_string();
    assert!(e.contains("broken") && e.contains("undefinedThing"), "{e}");
    let ok = Program::from_source("ok", "float4 effect(Sample s) { return float4(1, 0, 0, 1); }").unwrap();
    let c = Compiler::new();
    let (a, b) = (c.compile(&ok).unwrap(), c.compile(&ok).unwrap());
    assert!(std::sync::Arc::ptr_eq(&a, &b) && c.cached() == 1);
}

#[test]
fn the_shadertoy_style_inputs_and_helpers_reach_an_effect() {
    // every helper once, so an effect written with them compiles for every runtime; the values prove the inputs arrive
    let program = Program::from_source(
        "toy",
        r#"//! param unused float 0
float4 effect(Sample s)
{
    float4 d = date();
    float2 p = pointer();
    float3 pal = palette(0.25, float3(0.5), float3(0.5), float3(1.0), float3(0.0, 0.33, 0.67));
    float shapes = sdCircle(s.pos, 1.0) + sdBox(s.pos, float2(1.0)) + sdSegment(s.pos, float2(0), float2(1)) + sdRing(s.pos, 2.0, 0.1) + fillSdf(0.1, 0.2);
    float noise = gnoise(s.pos) + worley(s.pos) + ridged(s.pos) + hash11(s.pos.x) + hash22(s.pos).x + smin(1.0, 2.0, 0.5) + mod(7.0, 3.0) + tri(0.3) + remap(0.5, 0.0, 1.0, 2.0, 4.0) + luma(heat(0.5)) + easeInOut(0.3);
    float2 c = centered(s) + fromCenter(s) + polar(s.pos) + mix(float2(0), float2(1), 0.5);
    float keep = (shapes + noise + c.x + pal.x + fract(1.25) + ledT(s) + aspect() + float(frameNumber()) + hourOfDay()) * 0.0;
    return float4(p.x / 100.0 + keep, p.y / 100.0, d.y / 12.0, pointerDown() * 0.5 + pointerPresent() * 0.25);
}
"#,
    )
    .unwrap();
    let compiled = Compiler::new().compile(&program).unwrap_or_else(|e| panic!("{e}"));
    let mut c = Canvas::new();
    c.place(Object::new("strip", "f").zone(Zone::new("z", 0, 0, ZoneLayout::Line { count: 3, length: 2.0 })));
    let plan = c.plan();
    let mut rt = CpuRuntime::new(1);
    let h = rt.load(&compiled).unwrap_or_else(|e| panic!("{e}\n{}", compiled.wgsl));
    let mut out = Vec::new();
    let mut input = inputs(0.0);
    input.extras = effects::Extras { date: [2026.0, 6.0, 15.0, 3600.0], pointer: Some([40.0, 25.0]), pointer_down: true };
    rt.evaluate(h, &plan, &input, &[0.0], &mut Vec::new(), &mut out).unwrap();
    let px = out[0];
    assert!((px[0] - 0.4).abs() < 1e-4 && (px[1] - 0.25).abs() < 1e-4 && (px[2] - 0.5).abs() < 1e-4 && (px[3] - 0.75).abs() < 1e-4, "{px:?}");
    // with the pointer away the effect sees that too
    input.extras.pointer = None;
    input.extras.pointer_down = false;
    rt.evaluate(h, &plan, &input, &[0.0], &mut Vec::new(), &mut out).unwrap();
    assert_eq!(out[0][3], 0.0);
}
