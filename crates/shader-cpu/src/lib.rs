//! A small CPU executor for compute shaders: parses WGSL (as emitted by Slang, so one Slang source can run on the
//! GPU as SPIR-V and here as WGSL), and interprets the entry point once per invocation.
//!
//! Scope: what effect shaders need. Scalars (`f32`/`i32`/`u32`/`bool`), vectors, structs, arrays, local variables,
//! pointers (including `inout` parameters), functions, `if`/`switch`/`loop`, and the common math library. Resources
//! are storage buffers of `f32` or `vecN<f32>` (`array<f32>`, `array<vec2<f32>>`, ...). Matrices, textures,
//! atomics, workgroup memory and derivatives are rejected when the shader is loaded, with a message naming the
//! construct, never at run time.
//!
//! Invocations are independent: with several threads each handles a slice of the invocation range and may only
//! write element `global_invocation_id.x` of a read-write buffer (the usual one-output-per-thread pattern).

mod error;
mod exec;
mod value;

pub use error::Error;
pub use exec::{Binding, Memory, Shader};
