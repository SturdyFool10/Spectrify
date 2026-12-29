//! The GPU effect runtime. Effects are compute shaders (the SPIR-V Slang produced), dispatched through the
//! engine's RHI.
//!
//! The RHI is only reachable from inside the engine's own loop, which owns the main thread. So the runtime is
//! split in two halves joined by a channel:
//!
//! * [`GpuHost`] is a [`sturdy::GameLogic`] with a hidden window. Every engine frame it executes the jobs the other
//!   half has queued (create a pipeline, run a dispatch) and answers them. Run it with [`sturdy::run`] on the main
//!   thread.
//! * [`GpuRuntime`] is the [`effects::Runtime`] the rest of the app uses, from any thread. Its calls block until the
//!   host has serviced them (at most one engine frame).

pub mod device;
pub mod remote;

use canvas::SamplePlan;
use effects::contract::{BIND_GLOBALS, BIND_OUTPUT, BIND_SAMPLE_A, BIND_SAMPLE_B, BIND_STATE, WORKGROUP_SIZE};
use effects::{sample_buffers, Compiled, FrameInputs, Runtime, RuntimeError};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;
use sturdy::prelude::*;
use sturdy::rhi::{
    AccessFlags, BindGroupDesc, BindGroupEntry, BindGroupHandle, BindGroupLayoutDesc, BindGroupLayoutEntry, BindGroupLayoutHandle, BindingType, BufferBarrier, BufferCopy, BufferDesc,
    BufferHandle, BufferUsage, CommandEncoderDesc, ComputePipelineDesc, ComputePipelineHandle, Format, MemoryLocation, PipelineLayoutDesc, PipelineStage, QueueClass, ShaderEntry,
    ShaderLanguage, ShaderModuleDesc, ShaderStage, StorageTextureAccess,
};

/// How long an embedded host waits, after answering, for the next job before leaving the rest to the next frame.
const FOLLOW_UP: Duration = Duration::from_millis(3);

/// How the app wakes the engine's loop, which sleeps between jobs (set by the host once the engine is up).
type Wake = Arc<Mutex<Option<sturdy::app::RedrawHandle>>>;

fn wake(w: &Wake) {
    if let Some(h) = w.lock().unwrap().as_ref() {
        h.request_redraw();
    }
}

enum Job {
    Load { spirv: Vec<u8>, label: String, reply: Sender<Result<usize, String>> },
    Eval { sent: std::time::Instant, program: usize, stateful: bool, a: Vec<f32>, b: Vec<f32>, globals: Vec<f32>, state: Vec<f32>, samples: usize, reply: Sender<Result<(Vec<f32>, Vec<f32>), String>> },
    /// Forget every program and buffer: a new session starts on the host.
    Reset,
    Shutdown,
}

/// The half the app talks to.
pub struct GpuRuntime {
    tx: Sender<Job>,
    wake: Wake,
    timeout: Duration,
    /// Per loaded program: whether it keeps a `float4` per LED between frames. Stateless ones skip the state upload and readback.
    stateful: Vec<bool>,
}

/// Creates both halves.
pub fn channel() -> (GpuRuntime, GpuHost) {
    let (tx, rx) = mpsc::channel();
    let tx_host = tx.clone();
    let wake: Wake = Arc::default();
    (GpuRuntime { tx, wake: wake.clone(), timeout: Duration::from_secs(5), stateful: Vec::new() }, GpuHost { rx, tx: tx_host, embedded: false, programs: Vec::new(), scratch: None, wake, timing: std::env::var_os("SPECTRIFY_GPU_TIMING").is_some(), tuned: false })
}

/// Lets any thread stop the host (and so end [`sturdy::run`]) after the runtime itself has been handed away.
#[derive(Clone)]
pub struct GpuShutdown(Sender<Job>, Wake);

impl GpuShutdown {
    pub fn shutdown(&self) {
        let _ = self.0.send(Job::Shutdown);
        wake(&self.1);
    }
}

impl GpuRuntime {
    /// Stops the host (closing its window and ending [`sturdy::run`]).
    pub fn shutdown(&self) {
        let _ = self.tx.send(Job::Shutdown);
        wake(&self.wake);
    }

    /// A runtime of its own on the same host, with nothing loaded: for a host that serves one client after another. The host forgets what the
    /// previous client loaded, so only one session may be in use at a time.
    pub fn session(&self) -> GpuRuntime {
        let _ = self.tx.send(Job::Reset);
        wake(&self.wake);
        GpuRuntime { tx: self.tx.clone(), wake: self.wake.clone(), timeout: self.timeout, stateful: Vec::new() }
    }

    /// Loads compiled SPIR-V; the handle to evaluate it with.
    pub fn load_spirv(&mut self, spirv: &[u8], label: &str, stateful: bool) -> Result<usize, String> {
        let handle = self.ask(|reply| Job::Load { spirv: spirv.to_vec(), label: label.to_string(), reply })?;
        if self.stateful.len() <= handle {
            self.stateful.resize(handle + 1, false);
        }
        self.stateful[handle] = stateful;
        Ok(handle)
    }

    /// Runs program `program` over `samples` samples whose inputs are already laid out (see [`effects::sample_buffers`] and
    /// [`effects::FrameInputs::globals`]): the colours (four floats a sample) and the new state.
    #[allow(clippy::too_many_arguments)]
    pub fn eval_raw(&self, program: usize, stateful: bool, a: Vec<f32>, b: Vec<f32>, globals: Vec<f32>, state: Vec<f32>, samples: usize) -> Result<(Vec<f32>, Vec<f32>), String> {
        self.ask(|reply| Job::Eval { sent: std::time::Instant::now(), program, stateful, a, b, globals, state, samples, reply })
    }

    pub fn shutdown_handle(&self) -> GpuShutdown {
        GpuShutdown(self.tx.clone(), self.wake.clone())
    }

    fn ask<T>(&self, make: impl FnOnce(Sender<Result<T, String>>) -> Job) -> Result<T, String> {
        let (reply, rx) = mpsc::channel();
        self.tx.send(make(reply)).map_err(|_| "the GPU host has stopped".to_string())?;
        // the engine sleeps between jobs: wake it now instead of leaving the job to wait for a frame tick
        wake(&self.wake);
        rx.recv_timeout(self.timeout).map_err(|e| format!("GPU host did not answer: {e}"))?
    }
}

impl Runtime for GpuRuntime {
    fn name(&self) -> &'static str {
        "gpu"
    }

    fn load(&mut self, c: &Compiled) -> Result<usize, RuntimeError> {
        self.load_spirv(&c.spirv, &c.program.id, c.program.stateful).map_err(|e| RuntimeError::Load(format!("effect '{}': {e}", c.program.id)))
    }

    fn evaluate(&mut self, handle: usize, plan: &SamplePlan, inputs: &FrameInputs, params: &[f32], state: &mut Vec<f32>, out: &mut Vec<[f32; 4]>) -> Result<(), RuntimeError> {
        out.clear();
        if plan.is_empty() {
            return Ok(());
        }
        let (a, b) = sample_buffers(plan);
        let globals = inputs.globals(plan, params);
        let stateful = self.stateful.get(handle).copied().unwrap_or(true);
        if stateful {
            effects::fit_state(state, plan.len());
        }
        let (data, new_state) = self.eval_raw(handle, stateful, a, b, globals, std::mem::take(state), plan.len()).map_err(RuntimeError::Run)?;
        *state = new_state;
        out.extend(data.chunks_exact(4).take(plan.len()).map(|c| [c[0], c[1], c[2], c[3]]));
        Ok(())
    }
}

// ------------------------------------------------------------------------------------------ host

struct Program {
    layout: BindGroupLayoutHandle,
    pipeline: ComputePipelineHandle,
}

/// Buffers sized for `capacity` samples, reused until a bigger plan comes along.
struct Scratch {
    capacity: usize,
    a: BufferHandle,
    b: BufferHandle,
    globals: BufferHandle,
    out: BufferHandle,
    /// Per-LED state: written by the host, read and written by the shader, read back by the host.
    state: BufferHandle,
    readback: BufferHandle,
    /// A cached host-readable copy of `state` (the state buffer itself is write-combined: reading it directly is orders of magnitude slower).
    state_readback: BufferHandle,
    /// Bind group per program for this set of buffers.
    groups: Vec<Option<BindGroupHandle>>,
}

pub struct GpuHost {
    rx: Receiver<Job>,
    /// For handing out more runtimes (see [`GpuHost::runtime`]).
    tx: Sender<Job>,
    /// Serviced from inside another application's frames (see [`GpuHost::embedded`]): the window is not ours to tune or close.
    embedded: bool,
    wake: Wake,
    /// `SPECTRIFY_GPU_TIMING=1`: print how long each job waited for the host and how long it took.
    timing: bool,
    /// The window's presentation has been set to never wait for the display.
    tuned: bool,
    programs: Vec<Program>,
    scratch: Option<Scratch>,
}

impl GpuHost {
    /// A host that is not run by [`sturdy::run`] of its own but serviced from the frames of an application that already has a window (an
    /// editor): call [`GpuHost::attach`] once from its `init` and [`GpuHost::service`] every frame. Its runtimes come from
    /// [`GpuHost::runtime`].
    pub fn embedded() -> GpuHost {
        let (_, mut host) = channel();
        host.embedded = true;
        host
    }

    /// A new runtime on this host, with nothing loaded: the one before it (if any) is finished with. Effects load through it as usual.
    pub fn runtime(&mut self) -> GpuRuntime {
        self.programs.clear();
        if let Some(s) = self.scratch.as_mut() {
            s.groups.clear();
        }
        GpuRuntime { tx: self.tx.clone(), wake: self.wake.clone(), timeout: Duration::from_secs(5), stateful: Vec::new() }
    }

    /// Forgets everything created on the graphics device: for after the device was replaced (`Engine::switch_device`), which leaves no program or
    /// buffer of ours alive. Runtimes handed out before it must be dropped and new ones taken.
    pub fn reset(&mut self) {
        self.programs.clear();
        self.scratch = None;
    }

    /// Lets the runtimes wake the application's loop when they queue a job. Call from `init`.
    pub fn attach(&mut self, engine: &mut Engine<'_>) {
        *self.wake.lock().unwrap() = Some(engine.redraw_handle());
    }

    /// The configuration to run it with: a hidden window, since nothing is drawn.
    pub fn config() -> RuntimeConfig {
        RuntimeConfig::new("Spectrify GPU effects").visible(false).vsync(sturdy::VSync::Off)
    }

    fn load(&mut self, engine: &mut Engine<'_>, spirv: Vec<u8>, label: &str) -> Result<usize, String> {
        let mut rhi = engine.rhi();
        let module = rhi.create_shader_module(&ShaderModuleDesc { language: ShaderLanguage::SpirV, code: spirv, label: format!("{label} (effect)") }).map_err(|e| format!("shader module: {e:?}"))?;
        let entry = |binding: u32, kind: BindingType| BindGroupLayoutEntry {
            binding,
            shader_register: u32::MAX,
            kind,
            visibility: ShaderStage::COMPUTE.bits(),
            count: 1,
            has_dynamic_offset: false,
            flags: 0,
            storage_format: Format::Undefined,
            storage_access: StorageTextureAccess::WriteOnly,
            sampler_is_comparison: false,
            sampled_texture_is_depth: false,
            sampled_texture_is_multisampled: false,
        };
        let layout = rhi
            .create_bind_group_layout(&BindGroupLayoutDesc {
                entries: vec![
                    entry(BIND_SAMPLE_A, BindingType::ReadOnlyStorageBuffer),
                    entry(BIND_SAMPLE_B, BindingType::ReadOnlyStorageBuffer),
                    entry(BIND_GLOBALS, BindingType::ReadOnlyStorageBuffer),
                    entry(BIND_OUTPUT, BindingType::StorageBuffer),
                    entry(BIND_STATE, BindingType::StorageBuffer),
                ],
                label: format!("{label} layout"),
            })
            .map_err(|e| format!("bind group layout: {e:?}"))?;
        let pipeline_layout = rhi.create_pipeline_layout(&PipelineLayoutDesc { bind_group_layouts: vec![layout], push_constant_ranges: vec![], label: format!("{label} pipeline layout") }).map_err(|e| format!("pipeline layout: {e:?}"))?;
        let pipeline = rhi
            .create_compute_pipeline(&ComputePipelineDesc { layout: pipeline_layout, compute: ShaderEntry { module, entry_point: effects::contract::ENTRY_POINT.into(), stage: ShaderStage::COMPUTE.bits() }, label: format!("{label} pipeline") })
            .map_err(|e| format!("compute pipeline: {e:?}"))?;
        self.programs.push(Program { layout, pipeline });
        if let Some(s) = &mut self.scratch {
            s.groups.push(None);
        }
        Ok(self.programs.len() - 1)
    }

    fn ensure_scratch(&mut self, engine: &mut Engine<'_>, samples: usize, globals_len: usize) -> Result<(), String> {
        if self.scratch.as_ref().is_some_and(|s| s.capacity >= samples) {
            return Ok(());
        }
        let mut rhi = engine.rhi();
        if let Some(old) = self.scratch.take() {
            rhi.wait_idle();
            for b in [old.a, old.b, old.globals, old.out, old.state, old.readback, old.state_readback] {
                rhi.destroy_buffer(b);
            }
        }
        let capacity = samples.next_power_of_two().max(64);
        let mut buf = |bytes: usize, usage: BufferUsage, memory: MemoryLocation, label: &str| {
            rhi.create_buffer(&BufferDesc { size: bytes as u64, usage: usage.bits(), memory, label: label.into() }).map_err(|e| format!("{label}: {e:?}"))
        };
        let (vec4s, floats) = (capacity * 16, globals_len * 4);
        self.scratch = Some(Scratch {
            capacity,
            a: buf(vec4s, BufferUsage::STORAGE, MemoryLocation::HostUpload, "effect samples A")?,
            b: buf(vec4s, BufferUsage::STORAGE, MemoryLocation::HostUpload, "effect samples B")?,
            globals: buf(floats, BufferUsage::STORAGE, MemoryLocation::HostUpload, "effect globals")?,
            out: buf(vec4s, BufferUsage::STORAGE | BufferUsage::TRANSFER_SRC, MemoryLocation::DeviceLocal, "effect output")?,
            state: buf(vec4s, BufferUsage::STORAGE | BufferUsage::TRANSFER_SRC, MemoryLocation::HostUpload, "effect state")?,
            readback: buf(vec4s, BufferUsage::TRANSFER_DST, MemoryLocation::HostReadback, "effect readback")?,
            state_readback: buf(vec4s, BufferUsage::TRANSFER_DST, MemoryLocation::HostReadback, "effect state readback")?,
            groups: vec![None; self.programs.len()],
        });
        Ok(())
    }

    fn eval(&mut self, engine: &mut Engine<'_>, program: usize, stateful: bool, a: &[f32], b: &[f32], globals: &[f32], state: Vec<f32>, samples: usize) -> Result<(Vec<f32>, Vec<f32>), String> {
        let layout = self.programs.get(program).ok_or("unknown program handle")?.layout;
        let pipeline = self.programs[program].pipeline;
        self.ensure_scratch(engine, samples, globals.len())?;
        let s = self.scratch.as_mut().unwrap();
        let mut rhi = engine.rhi();
        let bytes = |v: &[f32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        rhi.write_buffer(s.a, 0, &bytes(a)).map_err(|e| format!("upload: {e:?}"))?;
        rhi.write_buffer(s.b, 0, &bytes(b)).map_err(|e| format!("upload: {e:?}"))?;
        rhi.write_buffer(s.globals, 0, &bytes(globals)).map_err(|e| format!("upload: {e:?}"))?;
        if stateful {
            rhi.write_buffer(s.state, 0, &bytes(&state)).map_err(|e| format!("upload: {e:?}"))?;
        }

        let group = match s.groups[program] {
            Some(g) => g,
            None => {
                let whole = |binding: u32, buffer: BufferHandle, size: usize| BindGroupEntry { binding, buffer, offset: 0, size: size as u64, ..Default::default() };
                let g = rhi
                    .create_bind_group(&BindGroupDesc {
                        layout,
                        entries: vec![
                            whole(BIND_SAMPLE_A, s.a, s.capacity * 16),
                            whole(BIND_SAMPLE_B, s.b, s.capacity * 16),
                            whole(BIND_GLOBALS, s.globals, globals.len() * 4),
                            whole(BIND_OUTPUT, s.out, s.capacity * 16),
                            whole(BIND_STATE, s.state, s.capacity * 16),
                        ],
                        variable_descriptor_count: 0,
                        lifetime: sturdy::rhi::BindGroupLifetime::Persistent,
                        label: "effect bindings".into(),
                    })
                    .map_err(|e| format!("bind group: {e:?}"))?;
                s.groups[program] = Some(g);
                g
            }
        };

        let mut enc = rhi.create_command_encoder(&CommandEncoderDesc { queue: QueueClass::Graphics, label: "effect dispatch".into() }).map_err(|e| format!("encoder: {e:?}"))?;
        {
            let mut pass = enc.begin_compute_pass("effect").map_err(|e| format!("compute pass: {e:?}"))?;
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch((samples as u32).div_ceil(WORKGROUP_SIZE), 1, 1);
        }
        let out_bytes = (samples * 16) as u64;
        let barrier = |buffer, dst_stage: PipelineStage, dst_access: AccessFlags| BufferBarrier {
            buffer,
            src_stage: PipelineStage::COMPUTE_SHADER.bits(),
            src_access: AccessFlags::SHADER_WRITE.bits(),
            dst_stage: dst_stage.bits(),
            dst_access: dst_access.bits(),
            ownership: Default::default(),
            offset: 0,
            size: out_bytes,
        };
        let mut barriers = vec![barrier(s.out, PipelineStage::TRANSFER, AccessFlags::TRANSFER_READ)];
        if stateful {
            barriers.push(barrier(s.state, PipelineStage::TRANSFER, AccessFlags::TRANSFER_READ));
        }
        enc.barrier(&[], &barriers, &[]);
        enc.copy_buffer_to_buffer(s.out, s.readback, &BufferCopy { src_offset: 0, dst_offset: 0, size: out_bytes });
        if stateful {
            enc.copy_buffer_to_buffer(s.state, s.state_readback, &BufferCopy { src_offset: 0, dst_offset: 0, size: out_bytes });
        }
        let cb = enc.finish().map_err(|e| format!("finish: {e:?}"))?;
        let submitted = rhi.submit(&[cb]).map_err(|e| format!("submit: {e:?}"));
        rhi.wait_idle();
        // a command buffer is not freed by running it: one is left behind by every dispatch unless it is destroyed (this grew the process by
        // tens of kilobytes a frame, which a lamp running for hours turns into an out-of-memory kill)
        rhi.destroy_command_buffer(cb);
        submitted?;
        let floats = |bytes: &[u8]| bytes.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect::<Vec<f32>>();
        let colors = {
            let mapped = rhi.map_buffer(s.readback).map_err(|e| format!("map readback: {e:?}"))?;
            floats(&mapped[..out_bytes as usize])
        };
        let new_state = if stateful {
            let mapped = rhi.map_buffer(s.state_readback).map_err(|e| format!("map state: {e:?}"))?;
            floats(&mapped[..out_bytes as usize])
        } else {
            state
        };
        Ok((colors, new_state))
    }
}

impl GameLogic for GpuHost {
    fn init(&mut self, engine: &mut Engine<'_>) -> Result<(), Error> {
        // Nothing is drawn, so there is no frame to wait for: sleep until a job arrives and have the app wake the loop (see `Wake`).
        engine.set_frame_mode(sturdy::app::FrameMode::OnDemand);
        *self.wake.lock().unwrap() = Some(engine.redraw_handle());
        engine.request_redraw();
        tracing::info!("GPU effect runtime ready");
        Ok(())
    }

    fn frame(&mut self, engine: &mut Engine<'_>, frame: &sturdy::Frame) -> Option<FrameDescription> {
        self.service(engine, frame);
        // a safety net: a job whose wake was lost (sent before the handle existed) still runs within a quarter second
        engine.request_redraw_after(Duration::from_millis(250));
        None
    }
}

impl GpuHost {
    /// Runs every job the runtimes have queued. Once per frame of the loop that owns the engine.
    pub fn service(&mut self, engine: &mut Engine<'_>, frame: &sturdy::Frame) {
        if !self.tuned && !self.embedded {
            self.tuned = true;
            // Nothing is shown, so nothing should wait for the display: no vsync, no variable-refresh cap, no frame limit, one frame queued at most.
            let surface = sturdy::render::SurfaceHandle::from_window_id(frame.window_id);
            let mut settings = engine.presentation_settings(surface);
            settings.vsync = sturdy::VSync::Off;
            // variable refresh defaults to Automatic, which caps the loop at the display's rate minus a margin even with no limit set
            settings.variable_refresh = sturdy::VariableRefresh::Disabled;
            settings.frame_rate_limit = sturdy::render::FrameRateLimit::Unlimited;
            settings.latency = sturdy::LatencyMode::Low;
            let applied = engine.set_presentation_settings(surface, settings);
            if self.timing {
                eprintln!("[gpu timing] presentation: set {:?}; effective mode {:?}; now {:?}", applied.is_ok(), engine.presentation_resolution(surface).effective_mode, engine.presentation_settings(surface));
            }
        }
        // An effect is a round trip to the engine's frame clock: it asks, waits for the answer, and asks for the next. When the
        // application's frames are the only chance to answer, that is one frame per effect (four layers, four frames). So after answering, wait
        // a moment for the next question and answer it in the same frame.
        let mut answered = false;
        loop {
            let job = match self.rx.try_recv() {
                Ok(job) => job,
                Err(_) if answered && self.embedded => match self.rx.recv_timeout(FOLLOW_UP) {
                    Ok(job) => job,
                    Err(_) => break,
                },
                Err(_) => break,
            };
            answered = true;
            self.run_job(engine, job);
        }
    }

    fn run_job(&mut self, engine: &mut Engine<'_>, job: Job) {
        match job {
            Job::Load { spirv, label, reply } => {
                let _ = reply.send(self.load(engine, spirv, &label));
            }
            Job::Eval { sent, program, stateful, a, b, globals, state, samples, reply } => {
                let (waited, started) = (sent.elapsed(), std::time::Instant::now());
                let result = self.eval(engine, program, stateful, &a, &b, &globals, state, samples);
                if self.timing {
                    eprintln!("[gpu timing] {samples} samples: waited {:.3} ms for the host, eval {:.3} ms", waited.as_secs_f64() * 1e3, started.elapsed().as_secs_f64() * 1e3);
                }
                let _ = reply.send(result);
            }
            Job::Reset => self.reset(),
            Job::Shutdown => {
                if !self.embedded {
                    if let Some(mut w) = engine.primary_window_control() {
                        w.request_close();
                    }
                }
            }
        }
    }
}
