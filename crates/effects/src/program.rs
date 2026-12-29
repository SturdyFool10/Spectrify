use crate::contract::{ENTRY, PRELUDE};
use crate::params::{accessors, parse_header, ParamDef, ParamError};
use std::hash::{Hash, Hasher};

/// An effect program: Slang source defining `float4 effect(Sample s)`, plus what its header declares.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    /// Stable identifier (`"rainbow"`, or the file stem of a user effect).
    pub id: String,
    pub name: String,
    pub description: String,
    /// Reads [`audio()`](crate::contract::PRELUDE) or `band*`: the engine only runs audio capture if something needs it.
    pub audio_reactive: bool,
    /// Keeps a `float4` per LED between frames (`//! state`).
    pub stateful: bool,
    pub params: Vec<ParamDef>,
    /// The program as written (header comments + `effect`), without prelude or entry point.
    pub source: String,
}

impl Program {
    pub fn from_source(id: impl Into<String>, source: impl Into<String>) -> Result<Program, ParamError> {
        let (id, source) = (id.into(), source.into());
        let h = parse_header(&source)?;
        Ok(Program { name: h.name.unwrap_or_else(|| id.clone()), description: h.description, audio_reactive: h.audio, stateful: h.state, params: h.params, id, source })
    }

    /// The complete Slang module: prelude, parameter accessors, the program, the compute entry point.
    pub fn assemble(&self) -> String {
        let flag = if self.stateful { "#define SPECTRIFY_STATEFUL 1\n" } else { "" };
        format!("{flag}{PRELUDE}\n{}\n// ---- effect: {} ----\n{}\n{ENTRY}", accessors(&self.params), self.id, self.source)
    }

    /// Changes whenever the generated module does; the compile cache key.
    pub fn fingerprint(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.assemble().hash(&mut h);
        h.finish()
    }
}

/// Machine code for this CPU, compiled from the effect's Slang source. Whoever produced it keeps it alive for as
/// long as this value lives.
pub trait HostKernel: Send + Sync {
    /// Address of an exported function (`fx_main`, `fx_main_Group`, `fx_main_Thread`), for the CPU runtime to call
    /// through Slang's CPU ABI.
    fn function(&self, name: &str) -> Option<usize>;
}

/// A program compiled for every runtime.
#[derive(Clone)]
pub struct Compiled {
    pub program: Program,
    /// SPIR-V for the GPU runtime.
    pub spirv: Vec<u8>,
    /// WGSL for the CPU interpreter.
    pub wgsl: String,
    /// Native CPU code for the JIT runtime; `None` when this machine has no CPU shader back-end (the interpreter
    /// then runs the WGSL).
    pub host: Option<std::sync::Arc<dyn HostKernel>>,
}

impl core::fmt::Debug for Compiled {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Compiled").field("program", &self.program.id).field("spirv", &self.spirv.len()).field("wgsl", &self.wgsl.len()).field("host", &self.host.is_some()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assembles_prelude_accessors_program_and_entry_in_order() {
        let p = Program::from_source("t", "//! name T\n//! param k float 2\nfloat4 effect(Sample s) { return float4(p_k(), 0, 0, 1); }\n").unwrap();
        let full = p.assemble();
        let at = |needle: &str| full.find(needle).unwrap_or_else(|| panic!("missing {needle}"));
        assert!(at("struct Sample") < at("float p_k()") && at("float p_k()") < at("float4 effect(Sample s) {") && at("float4 effect(Sample s) {") < at("void fx_main(uint3 id"));
        assert_eq!(p.name, "T");
        let q = Program::from_source("t", "float4 effect(Sample s) { return 0; }").unwrap();
        assert_ne!(p.fingerprint(), q.fingerprint());
        assert_eq!(q.name, "t");
    }
}
