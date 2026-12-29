//! The CPU effect runtime. Two ways to run the same Slang effect:
//!
//! * **native**: Slang compiles it to machine code for this CPU (the engine's `HostCallable` target, JIT through
//!   `slang-llvm`, no C++ compiler needed) and we call it directly. Fast.
//! * **interpreter**: the WGSL of the same effect run by [`shader_cpu`]. Slower, but works anywhere, including
//!   machines without a CPU shader back-end.
//!
//! [`CpuMode::Auto`] uses native code for every effect that has it, and the interpreter for the rest.

mod jit;

use canvas::SamplePlan;
use effects::contract::{BIND_GLOBALS, BIND_OUTPUT, BIND_SAMPLE_A, BIND_SAMPLE_B, BIND_STATE, ENTRY_POINT, GROUP};
use effects::{sample_buffers, Compiled, FrameInputs, Runtime, RuntimeError};
use shader_cpu::{Memory, Shader};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CpuMode {
    /// Native code where the effect has it, else the interpreter.
    #[default]
    Auto,
    /// Always the interpreter (reference behaviour, and for comparing).
    Interpreter,
    /// Native code only; loading an effect without it is an error.
    Native,
}

enum Kernel {
    Native(jit::Jit),
    Interpreted(Shader),
}

pub struct CpuRuntime {
    kernels: Vec<Kernel>,
    threads: usize,
    mode: CpuMode,
}

impl CpuRuntime {
    /// `threads = 0` picks the machine's parallelism.
    pub fn new(threads: usize) -> Self {
        Self::with_mode(threads, CpuMode::Auto)
    }

    pub fn with_mode(threads: usize, mode: CpuMode) -> Self {
        let threads = if threads == 0 { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) } else { threads };
        CpuRuntime { kernels: Vec::new(), threads, mode }
    }

    /// Whether program `handle` runs as native code.
    pub fn is_native(&self, handle: usize) -> bool {
        matches!(self.kernels.get(handle), Some(Kernel::Native(_)))
    }
}

impl Runtime for CpuRuntime {
    fn name(&self) -> &'static str {
        match self.mode {
            CpuMode::Interpreter => "cpu (interpreter)",
            _ => "cpu",
        }
    }

    fn load(&mut self, c: &Compiled) -> Result<usize, RuntimeError> {
        let native = match (self.mode, &c.host) {
            (CpuMode::Interpreter, _) => None,
            (_, Some(host)) => jit::Jit::new(host.clone(), ENTRY_POINT),
            _ => None,
        };
        let kernel = match native {
            Some(j) => Kernel::Native(j),
            None if self.mode == CpuMode::Native => {
                return Err(RuntimeError::Load(format!("effect '{}' has no native CPU code (is slang-llvm or a C++ compiler available?)", c.program.id)))
            }
            None => Kernel::Interpreted(Shader::from_wgsl(&c.wgsl, ENTRY_POINT).map_err(|e| RuntimeError::Load(format!("effect '{}': {e}", c.program.id)))?),
        };
        self.kernels.push(kernel);
        Ok(self.kernels.len() - 1)
    }

    fn evaluate(&mut self, handle: usize, plan: &SamplePlan, inputs: &FrameInputs, params: &[f32], state: &mut Vec<f32>, out: &mut Vec<[f32; 4]>) -> Result<(), RuntimeError> {
        let kernel = self.kernels.get(handle).ok_or_else(|| RuntimeError::Run("unknown program handle".into()))?;
        match kernel {
            Kernel::Native(j) => j.evaluate(plan, inputs, params, state, self.threads, out),
            Kernel::Interpreted(shader) => {
                let n = plan.len();
                out.clear();
                if n == 0 {
                    return Ok(());
                }
                let (a, b) = sample_buffers(plan);
                let mut mem = Memory::new();
                mem.set(GROUP, BIND_SAMPLE_A, a);
                mem.set(GROUP, BIND_SAMPLE_B, b);
                mem.set(GROUP, BIND_GLOBALS, inputs.globals(plan, params));
                mem.set(GROUP, BIND_OUTPUT, vec![0.0; n * 4]);
                effects::fit_state(state, n);
                mem.set(GROUP, BIND_STATE, std::mem::take(state));
                // threads only pay off once there are enough samples to share
                let threads = if n < 256 { 1 } else { self.threads };
                shader.run(&mut mem, n as u32, threads).map_err(|e| RuntimeError::Run(e.to_string()))?;
                *state = mem.take(GROUP, BIND_STATE).unwrap_or_default();
                let data = mem.get(GROUP, BIND_OUTPUT).ok_or_else(|| RuntimeError::Run("no output buffer".into()))?;
                out.extend(data.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]));
                Ok(())
            }
        }
    }
}
