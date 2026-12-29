//! Calls Slang's native CPU code for an effect (the engine's `HostCallable` target) through Slang's CPU ABI
//! (`docs/cpu-target.md` in the Slang sources). This is the only `unsafe` in the runtime.

use canvas::SamplePlan;
use effects::contract::WORKGROUP_SIZE;
use effects::{sample_buffers, FrameInputs, HostKernel, RuntimeError};
use std::ffi::c_void;
use std::sync::Arc;

/// `StructuredBuffer<T>` / `RWStructuredBuffer<T>` on the CPU target: a pointer and an element count.
#[repr(C)]
struct Buffer {
    data: *mut f32,
    count: usize,
}

/// The effect module's global parameters, in the order the prelude declares them (`gSampleA`, `gSampleB`,
/// `gGlobals`, `gOutput`, `gState`).
#[repr(C)]
struct UniformState {
    sample_a: Buffer,
    sample_b: Buffer,
    globals: Buffer,
    output: Buffer,
    state: Buffer,
}

/// `ComputeVaryingInput`: the range of thread groups to run (end exclusive).
#[repr(C)]
struct Varying {
    start_group: [u32; 3],
    end_group: [u32; 3],
}

type Kernel = unsafe extern "C" fn(*const Varying, *const c_void, *const UniformState);

pub struct Jit {
    kernel: Kernel,
    // Keeps the machine code alive; `kernel` points into it.
    _module: Arc<dyn HostKernel>,
}

impl Jit {
    pub fn new(module: Arc<dyn HostKernel>, entry: &str) -> Option<Jit> {
        let address = module.function(entry)?;
        // SAFETY: `entry` is the compute entry point of an effect module, which Slang exports with exactly this
        // signature (see the ABI notes above); `_module` keeps the code mapped for as long as `kernel` is used.
        let kernel = unsafe { std::mem::transmute::<usize, Kernel>(address) };
        Some(Jit { kernel, _module: module })
    }

    pub fn evaluate(&self, plan: &SamplePlan, inputs: &FrameInputs, params: &[f32], state: &mut Vec<f32>, threads: usize, out: &mut Vec<[f32; 4]>) -> Result<(), RuntimeError> {
        let n = plan.len();
        out.clear();
        if n == 0 {
            return Ok(());
        }
        let (mut a, mut b) = sample_buffers(plan);
        let mut globals = inputs.globals(plan, params);
        let mut output = vec![0.0f32; n * 4];
        effects::fit_state(state, n);
        let state = UniformState {
            sample_a: Buffer { data: a.as_mut_ptr(), count: n },
            sample_b: Buffer { data: b.as_mut_ptr(), count: n },
            globals: Buffer { data: globals.as_mut_ptr(), count: globals.len() },
            output: Buffer { data: output.as_mut_ptr(), count: n },
            state: Buffer { data: state.as_mut_ptr(), count: n },
        };
        let groups = (n as u32).div_ceil(WORKGROUP_SIZE);
        let threads = if n < 512 { 1 } else { threads.clamp(1, groups as usize) as u32 };
        let per_thread = groups.div_ceil(threads);
        let (kernel, state_ref) = (self.kernel, &SendPtr(&state));
        std::thread::scope(|s| {
            for t in 1..threads {
                let (start, end) = ((t * per_thread).min(groups), ((t + 1) * per_thread).min(groups));
                if start < end {
                    s.spawn(move || {
                        let varying = Varying { start_group: [start, 0, 0], end_group: [end, 1, 1] };
                        // SAFETY: threads run disjoint group ranges and each invocation writes only `output[id.x]` and
                        // `state[id.x]`;
                        // the buffers outlive the scope.
                        unsafe { kernel(&varying, std::ptr::null(), state_ref.0) };
                    });
                }
            }
            let varying = Varying { start_group: [0, 0, 0], end_group: [per_thread.min(groups), 1, 1] };
            // SAFETY: as above, for the first range, on this thread.
            unsafe { kernel(&varying, std::ptr::null(), state_ref.0) };
        });
        out.extend(output.chunks_exact(4).map(|c| [c[0], c[1], c[2], c[3]]));
        Ok(())
    }
}

struct SendPtr<'a>(&'a UniformState);
// SAFETY: the pointed-to buffers are only read, except `output` and `state`, whose elements each thread writes disjointly.
unsafe impl Sync for SendPtr<'_> {}
unsafe impl Send for SendPtr<'_> {}
