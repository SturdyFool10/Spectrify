//! Effect programs. An effect is a small Slang function, `float4 effect(Sample s)`, giving the colour at one point
//! of the [virtual canvas](canvas). It is evaluated only where LEDs sit, on the GPU (SPIR-V) or the CPU (WGSL
//! interpreter), from the same source. This crate defines the contract and everything that does not need a
//! compiler or a runtime: the Slang prelude, parameters, the standard library, specs and the runtime interface.

pub mod contract;
mod ease;
mod params;
mod program;
mod runtime;
mod scene;
mod spec;
pub mod stdlib;

pub use ease::{Ease, EaseCurve};
pub use params::{parse_header, ParamDef, ParamError, ParamType, ParamValue};
pub use program::{Compiled, HostKernel, Program};
pub use runtime::{NO_BEAT, clock_at, clock_of, fit_state, Clock, CLOCK_FADE_SECS, CLOCK_WRAP, sample_buffers, AudioState, AudioTracker, Extras, FrameInputs, local_date_now, utc_date, Runtime, RuntimeError};
pub use scene::{Layer, LayerAssignment, Override, Scene};
pub use spec::EffectSpec;
