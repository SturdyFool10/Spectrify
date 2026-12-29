//! Compiles [`effects::Program`]s with the engine's Slang compiler. The compiler is the one linked into the
//! engine (no `slangc`, no C++ toolchain, nothing to install), so it behaves identically on Windows, macOS and
//! Linux. One Slang source yields SPIR-V (GPU runtime) and WGSL (CPU runtime).

use effects::contract::ENTRY_POINT;
use effects::{Compiled, HostKernel, Program};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use sturdy::shader_compiler::{compile, cpu_jit_backend, CompileOptions, CpuJit, HostModule, Source, Stage, TargetFormat};

#[derive(Debug, thiserror::Error)]
pub enum CompileError {
    #[error("compiling effect '{program}': {message}")]
    Slang { program: String, message: String },
    #[error("the compiler produced no {0} for the effect")]
    NoOutput(&'static str),
}

/// Compiles and caches programs by the fingerprint of their generated module, so re-loading an unchanged effect
/// (scene switches, live reload that did not change anything) costs nothing.
#[derive(Default)]
pub struct Compiler {
    cache: Mutex<HashMap<u64, Arc<Compiled>>>,
}

impl Compiler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn compile(&self, program: &Program) -> Result<Arc<Compiled>, CompileError> {
        let key = program.fingerprint();
        if let Some(hit) = self.cache.lock().unwrap().get(&key) {
            return Ok(hit.clone());
        }
        let compiled = Arc::new(compile_uncached(program)?);
        self.cache.lock().unwrap().insert(key, compiled.clone());
        Ok(compiled)
    }

    pub fn cached(&self) -> usize {
        self.cache.lock().unwrap().len()
    }
}

/// Whether this machine can produce native CPU code for effects (`slang-llvm` beside the program, or a C++ compiler).
/// Without it the CPU runtime interprets effects instead.
pub fn cpu_jit_available() -> bool {
    cpu_jit_backend() != CpuJit::None
}

/// Compile without the cache.
pub fn compile_uncached(program: &Program) -> Result<Compiled, CompileError> {
    let source = Source::text(program.id.clone(), program.assemble());
    let one = |target: TargetFormat, what: &'static str| {
        let mut options = CompileOptions::default().target(target).entry(ENTRY_POINT, Stage::Compute);
        if target == TargetFormat::Wgsl {
            options = options.define("SPECTRIFY_NO_PRECISE", "1");
        }
        let out = compile(&source, &options).map_err(|e| CompileError::Slang { program: program.id.clone(), message: describe(program, &e.0) })?;
        out.code_for(ENTRY_POINT, target).map(|c| c.bytes.clone()).ok_or(CompileError::NoOutput(what))
    };
    let spirv = one(TargetFormat::Spirv, "SPIR-V")?;
    let wgsl = String::from_utf8_lossy(&one(TargetFormat::Wgsl, "WGSL")?).into_owned();
    Ok(Compiled { program: program.clone(), spirv, wgsl, host: compile_host(program) })
}

struct Host(HostModule);

impl HostKernel for Host {
    fn function(&self, name: &str) -> Option<usize> {
        self.0.function(name).map(|p| p as usize)
    }
}

/// Slang reports lines of the generated module; say where the effect's own source starts so they can be mapped.
fn describe(program: &Program, message: &str) -> String {
    let offset = program.assemble().lines().position(|l| l.starts_with("// ---- effect:")).map(|n| n + 2).unwrap_or(1);
    format!("{message}\n(line numbers refer to the generated module; line {} of it is line 1 of your effect source)", offset)
}

/// Native CPU code for the effect, or why there is none. Failing is not fatal for the app: with no CPU back-end on
/// the machine (no `slang-llvm`, no C++ compiler), or an effect that back-end cannot take, the interpreter runs the
/// WGSL instead.
pub fn compile_cpu(program: &Program) -> Result<std::sync::Arc<dyn HostKernel>, String> {
    if cpu_jit_backend() == CpuJit::None {
        return Err("no CPU shader back-end on this machine".into());
    }
    let options = CompileOptions::default().target(TargetFormat::HostCallable).entry(ENTRY_POINT, Stage::Compute).define("SPECTRIFY_NO_PRECISE", "1");
    HostModule::compile(&Source::text(program.id.clone(), program.assemble()), &options, ENTRY_POINT)
        .map(|m| std::sync::Arc::new(Host(m)) as std::sync::Arc<dyn HostKernel>)
        .map_err(|e| e.0)
}

fn compile_host(program: &Program) -> Option<std::sync::Arc<dyn HostKernel>> {
    match compile_cpu(program) {
        Ok(h) => Some(h),
        Err(e) => {
            tracing::warn!(effect = %program.id, error = %e.lines().next().unwrap_or(""), "native CPU code failed; the interpreter will run this effect");
            None
        }
    }
}

