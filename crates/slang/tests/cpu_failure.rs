//! A CPU back-end failure must be an error value, never a crash, and must not break later compiles.
use effects::Program;

#[test]
fn a_rejected_cpu_compile_is_an_error_and_later_compiles_still_work() {
    if !slang::cpu_jit_available() {
        return;
    }
    // valid Slang for the GPU, but `precise` is copied into the C++ the CPU back-end is given, which it rejects
    let bad = Program::from_source("bad", "float4 effect(Sample s) { precise float x = s.uv.x * 2.0 + 1.0; return float4(x, 0, 0, 1); }").unwrap();
    for round in 0..3 {
        let err = slang::compile_cpu(&bad).err().unwrap_or_else(|| panic!("round {round}: expected the CPU back-end to refuse this"));
        assert!(err.contains("precise") || err.contains("error"), "{err}");
        let good = Program::from_source("good", "float4 effect(Sample s) { return float4(s.uv.x, 0, 0, 1); }").unwrap();
        slang::compile_cpu(&good).unwrap_or_else(|e| panic!("round {round}: a good effect failed after a bad one: {e}"));
    }
}
