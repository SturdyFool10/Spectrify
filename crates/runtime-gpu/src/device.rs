//! The GPU runtime on a [`sturdy::compute::ComputeDevice`]: a device of its own on the GPU you choose, no window, no second process, usable from
//! any thread. This is how effects run on one GPU while the editor draws on another, or on two GPUs at once (one runtime for each).

use canvas::SamplePlan;
use effects::contract::{BIND_GLOBALS, BIND_OUTPUT, BIND_SAMPLE_A, BIND_SAMPLE_B, BIND_STATE, ENTRY_POINT, WORKGROUP_SIZE};
use effects::{sample_buffers, Compiled, FrameInputs, Runtime, RuntimeError};
use std::sync::Arc;
use sturdy::compute::{Access, Arg, Binding, ComputeDevice, ComputeRequest, ComputeShader};

struct Loaded {
    shader: Arc<ComputeShader>,
    stateful: bool,
}

/// Effects computed by a compute device.
pub struct DeviceRuntime {
    device: ComputeDevice,
    programs: Vec<Loaded>,
}

impl DeviceRuntime {
    pub fn new(device: ComputeDevice) -> DeviceRuntime {
        DeviceRuntime { device, programs: Vec::new() }
    }

    /// A runtime on the GPU named by `adapter` (a stable id, a device id or part of a name; `None`: the best, a discrete GPU if there is one).
    pub fn open(adapter: Option<&str>) -> Result<DeviceRuntime, String> {
        let request = ComputeRequest { adapter: adapter.map(str::to_string) };
        ComputeDevice::open(&request).map(DeviceRuntime::new).map_err(|e| e.to_string())
    }

    pub fn device(&self) -> &ComputeDevice {
        &self.device
    }
}

fn bytes(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

fn floats(b: &[u8]) -> impl Iterator<Item = f32> + '_ {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
}

impl Runtime for DeviceRuntime {
    fn name(&self) -> &'static str {
        "gpu"
    }

    fn load(&mut self, c: &Compiled) -> Result<usize, RuntimeError> {
        // an effect with no memory of its own still has the state buffer bound (the entry point writes it), but as working space only
        let state = if c.program.stateful { Access::ReadWrite } else { Access::Scratch };
        let bindings = [Binding::new(BIND_SAMPLE_A, Access::Read), Binding::new(BIND_SAMPLE_B, Access::Read), Binding::new(BIND_GLOBALS, Access::Read), Binding::new(BIND_OUTPUT, Access::Write), Binding::new(BIND_STATE, state)];
        let shader = self.device.shader(&c.spirv, ENTRY_POINT, &c.program.id, &bindings).map_err(|e| RuntimeError::Load(format!("effect '{}': {e}", c.program.id)))?;
        self.programs.push(Loaded { shader: Arc::new(shader), stateful: c.program.stateful });
        Ok(self.programs.len() - 1)
    }

    fn evaluate(&mut self, handle: usize, plan: &SamplePlan, inputs: &FrameInputs, params: &[f32], state: &mut Vec<f32>, out: &mut Vec<[f32; 4]>) -> Result<(), RuntimeError> {
        out.clear();
        if plan.is_empty() {
            return Ok(());
        }
        let program = self.programs.get(handle).ok_or_else(|| RuntimeError::Run("unknown program handle".into()))?;
        let (a, b) = sample_buffers(plan);
        let globals = inputs.globals(plan, params);
        let samples = plan.len();
        let (a, b, globals) = (bytes(&a), bytes(&b), bytes(&globals));
        let mut colours = vec![0u8; samples * 16];
        let mut state_bytes = if program.stateful {
            effects::fit_state(state, samples);
            bytes(state)
        } else {
            Vec::new()
        };
        let groups = [(samples as u32).div_ceil(WORKGROUP_SIZE), 1, 1];
        let state_arg = if program.stateful { Arg::InOut(&mut state_bytes) } else { Arg::Scratch(samples * 16) };
        program.shader.run(groups, &mut [Arg::In(&a), Arg::In(&b), Arg::In(&globals), Arg::Out(&mut colours), state_arg]).map_err(|e| RuntimeError::Run(e.to_string()))?;
        if program.stateful {
            state.clear();
            state.extend(floats(&state_bytes));
        }
        let mut it = floats(&colours);
        out.extend((0..samples).map(|_| [it.next().unwrap_or(0.0), it.next().unwrap_or(0.0), it.next().unwrap_or(0.0), it.next().unwrap_or(0.0)]));
        Ok(())
    }
}
