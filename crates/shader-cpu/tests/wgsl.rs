use shader_cpu::{Error, Memory, Shader};

fn run(src: &str, inputs: &[(u32, Vec<f32>)], out_binding: u32, out_len: usize, invocations: u32, threads: usize) -> Vec<f32> {
    let shader = Shader::from_wgsl(src, "main").unwrap_or_else(|e| panic!("{e}"));
    let mut mem = Memory::new();
    for (b, d) in inputs {
        mem.set(0, *b, d.clone());
    }
    mem.set(0, out_binding, vec![0.0; out_len]);
    shader.run(&mut mem, invocations, threads).unwrap_or_else(|e| panic!("{e}"));
    mem.get(0, out_binding).unwrap().to_vec()
}

#[test]
fn arithmetic_vectors_and_swizzles() {
    let src = r#"
        @group(0) @binding(0) var<storage, read_write> o : array<vec4<f32>>;
        @compute @workgroup_size(8)
        fn main(@builtin(global_invocation_id) id : vec3<u32>) {
            let x = f32(id.x);
            let v = vec3<f32>(x, x * 2.0, 1.0);
            let w = v.zyx * 0.5 + vec3<f32>(1.0);
            o[id.x] = vec4<f32>(w, dot(v, vec3<f32>(1.0, 1.0, 1.0)));
        }"#;
    let out = run(src, &[], 0, 4 * 5, 5, 1);
    for i in 0..5 {
        let x = i as f32;
        assert_eq!(&out[i * 4..i * 4 + 4], &[0.5 + 1.0, x + 1.0, x * 0.5 + 1.0, x + x * 2.0 + 1.0]);
    }
}

#[test]
fn math_library_matches_rust() {
    let src = r#"
        @group(0) @binding(0) var<storage, read_write> o : array<vec4<f32>>;
        @compute @workgroup_size(1)
        fn main(@builtin(global_invocation_id) id : vec3<u32>) {
            let t = f32(id.x) * 0.37 - 0.8;
            o[id.x] = vec4<f32>(sin(t) + cos(t * 2.0), smoothstep(-0.5, 0.5, t) + fract(t * 3.0), mix(1.0, 3.0, abs(t)) + pow(abs(t) + 1.0, 1.5), clamp(t, -0.2, 0.2) + floor(t) + sqrt(abs(t)) + step(0.0, t));
        }"#;
    let out = run(src, &[], 0, 4 * 8, 8, 1);
    for i in 0..8 {
        let t = i as f32 * 0.37 - 0.8;
        let ss = ((t + 0.5) / 1.0).clamp(0.0, 1.0);
        let want = [
            t.sin() + (t * 2.0).cos(),
            ss * ss * (3.0 - 2.0 * ss) + (t * 3.0 - (t * 3.0).floor()),
            1.0 + 2.0 * t.abs() + (t.abs() + 1.0).powf(1.5),
            t.clamp(-0.2, 0.2) + t.floor() + t.abs().sqrt() + if t < 0.0 { 0.0 } else { 1.0 },
        ];
        for k in 0..4 {
            assert!((out[i * 4 + k] - want[k]).abs() < 1e-5, "i={i} k={k}: {} vs {}", out[i * 4 + k], want[k]);
        }
    }
}

#[test]
fn loops_branches_switch_and_functions() {
    let src = r#"
        struct Pt { p : vec2<f32>, k : u32 };
        @group(0) @binding(0) var<storage, read_write> o : array<f32>;
        fn weight(s : Pt) -> f32 {
            var acc = 0.0;
            for (var i = 0u; i < s.k; i = i + 1u) {
                if (i == 3u) { continue; }
                if (i > 6u) { break; }
                acc = acc + f32(i) * s.p.x;
            }
            return acc;
        }
        fn bump(v : ptr<function, f32>, by : f32) { *v = *v + by; }
        @compute @workgroup_size(4)
        fn main(@builtin(global_invocation_id) id : vec3<u32>) {
            var r = weight(Pt(vec2<f32>(0.5, 0.0), id.x + 2u));
            bump(&r, 100.0);
            var sw = 0.0;
            switch (id.x % 3u) {
                case 0u: { sw = 1.0; }
                case 1u: { sw = 2.0; }
                default: { sw = 3.0; }
            }
            o[id.x] = r + sw * 1000.0;
        }"#;
    let out = run(src, &[], 0, 12, 12, 1);
    for id in 0..12u32 {
        let k = id + 2;
        let acc: f32 = (0..k).filter(|i| *i != 3).take_while(|i| *i <= 6).map(|i| i as f32 * 0.5).sum();
        let sw = [1.0, 2.0, 3.0][(id % 3) as usize];
        assert_eq!(out[id as usize], acc + 100.0 + sw * 1000.0, "id {id}");
    }
}

#[test]
fn integer_hashing_with_bit_ops_matches_rust() {
    let src = r#"
        @group(0) @binding(0) var<storage, read_write> o : array<f32>;
        fn hash(x : u32) -> u32 {
            var h = x * 747796405u + 2891336453u;
            h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
            return (h >> 22u) ^ h;
        }
        @compute @workgroup_size(8)
        fn main(@builtin(global_invocation_id) id : vec3<u32>) {
            o[id.x] = f32(hash(id.x) & 0xffffu) / 65535.0 + bitcast<f32>(0x3f800000u);
        }"#;
    let out = run(src, &[], 0, 16, 16, 1);
    let hash = |x: u32| {
        let mut h = x.wrapping_mul(747796405).wrapping_add(2891336453);
        h = ((h >> ((h >> 28) + 4)) ^ h).wrapping_mul(277803737);
        (h >> 22) ^ h
    };
    for i in 0..16u32 {
        assert_eq!(out[i as usize], (hash(i) & 0xffff) as f32 / 65535.0 + 1.0);
    }
}

#[test]
fn reads_input_buffers_and_arrays() {
    let src = r#"
        @group(0) @binding(0) var<storage, read> pos : array<vec2<f32>>;
        @group(0) @binding(1) var<storage, read> g : array<f32>;
        @group(0) @binding(2) var<storage, read_write> o : array<vec4<f32>>;
        @compute @workgroup_size(4)
        fn main(@builtin(global_invocation_id) id : vec3<u32>) {
            if (id.x >= u32(g[0])) { return; }
            var tab = array<f32, 4>(1.0, 2.0, 4.0, 8.0);
            let p = pos[id.x];
            o[id.x] = vec4<f32>(p.x * g[1], p.y, tab[id.x % 4u], f32(arrayLength(&pos)));
        }"#;
    let pos: Vec<f32> = (0..10).flat_map(|i| [i as f32, -(i as f32)]).collect();
    let out = run(src, &[(0, pos), (1, vec![7.0, 10.0])], 2, 40, 10, 1);
    for i in 0..7 {
        assert_eq!(&out[i * 4..i * 4 + 4], &[i as f32 * 10.0, -(i as f32), [1.0, 2.0, 4.0, 8.0][i % 4], 10.0]);
    }
    assert_eq!(&out[28..32], &[0.0; 4], "the bounds check returned early");
}

#[test]
fn threads_give_the_same_answer() {
    let src = r#"
        @group(0) @binding(0) var<storage, read_write> o : array<vec4<f32>>;
        @compute @workgroup_size(16)
        fn main(@builtin(global_invocation_id) id : vec3<u32>) {
            var a = 0.0;
            for (var i = 0u; i < 50u; i = i + 1u) { a = a + sin(f32(id.x + i)); }
            o[id.x] = vec4<f32>(a, f32(id.x), 0.0, 1.0);
        }"#;
    let one = run(src, &[], 0, 4 * 1000, 1000, 1);
    let many = run(src, &[], 0, 4 * 1000, 1000, 6);
    assert_eq!(one, many);
    assert_ne!(one[4 * 999], 0.0);
}

#[test]
fn unsupported_constructs_are_rejected_when_loading() {
    let mat = "@compute @workgroup_size(1) fn main() { var m = mat2x2<f32>(1.0, 0.0, 0.0, 1.0); }";
    assert!(matches!(Shader::from_wgsl(mat, "main"), Err(Error::Unsupported(m)) if m.contains("matrix")));
    let atomics = "@group(0) @binding(0) var<storage, read_write> c : array<atomic<u32>>;\n@compute @workgroup_size(1) fn main() { atomicAdd(&c[0], 1u); }";
    assert!(matches!(Shader::from_wgsl(atomics, "main"), Err(Error::Unsupported(_))));
    assert!(matches!(Shader::from_wgsl("@compute @workgroup_size(1) fn other() {}", "main"), Err(Error::NoEntry(_))));
    assert!(matches!(Shader::from_wgsl("this is not wgsl", "main"), Err(Error::Parse(_))));
}

#[test]
fn runaway_shaders_stop_and_bad_buffers_are_reported() {
    let spin = "@group(0) @binding(0) var<storage, read_write> o : array<f32>;\n@compute @workgroup_size(1) fn main() { var i = 0u; loop { i = i + 1u; o[0] = f32(i); } }";
    let s = Shader::from_wgsl(spin, "main").unwrap();
    let mut mem = Memory::new();
    mem.set(0, 0, vec![0.0]);
    assert!(matches!(s.run(&mut mem, 1, 1), Err(Error::Runtime(m)) if m.contains("step limit")));
    assert!(matches!(s.run(&mut Memory::new(), 1, 1), Err(Error::MissingBuffer(0, 0))));
    let oob = "@group(0) @binding(0) var<storage, read_write> o : array<f32>;\n@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id : vec3<u32>) { o[id.x + 5u] = 1.0; }";
    let s = Shader::from_wgsl(oob, "main").unwrap();
    let mut mem = Memory::new();
    mem.set(0, 0, vec![0.0; 2]);
    assert!(matches!(s.run(&mut mem, 1, 1), Err(Error::Runtime(m)) if m.contains("out of range")));
}
