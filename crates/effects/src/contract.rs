//! The binary contract between the host and an effect shader. Everything crossing it is `f32`, in four storage
//! buffers (`@group(0)`), so the same layout works for the GPU, the CPU interpreter and any future runtime.

pub const GROUP: u32 = 0;
/// `vec4`: xy = canvas position, zw = uv over the canvas view.
pub const BIND_SAMPLE_A: u32 = 0;
/// `vec4`: xy = zone-local uv, z = index in zone, w = LEDs in zone.
pub const BIND_SAMPLE_B: u32 = 1;
/// Flat `f32` array; see the `G_*` offsets.
pub const BIND_GLOBALS: u32 = 2;
/// `vec4` per sample: rgb + opacity.
pub const BIND_OUTPUT: u32 = 3;
/// `vec4` per sample that persists from frame to frame (read and written by `//! state` effects; always bound).
pub const BIND_STATE: u32 = 4;

pub const WORKGROUP_SIZE: u32 = 64;
/// The compute entry point every effect module exports. Not `main`: Slang's CPU targets forbid that name.
pub const ENTRY_POINT: &str = "fx_main";

pub const G_TIME: usize = 0;
pub const G_DT: usize = 1;
pub const G_COUNT: usize = 2;
pub const G_FRAME: usize = 3;
/// view min x, min y, size x, size y
pub const G_VIEW: usize = 4;
pub const G_LEVEL: usize = 8;
pub const G_PEAK: usize = 9;
pub const G_BEAT: usize = 10;
pub const G_BEAT_ENV: usize = 11;
pub const G_BASS: usize = 12;
pub const G_MIDS: usize = 13;
pub const G_TREBLE: usize = 14;
pub const G_BANDS: usize = 16;
/// year, month (1-12), day (1-31), seconds since local midnight
pub const G_DATE: usize = 32;
/// pointer x, y in canvas units, pressed (0/1), 1 if the pointer is over the canvas at all
pub const G_POINTER: usize = 36;
/// How many beats there have been; then the times (on `time()`'s clock, newest first) and strengths of the last eight.
pub const G_BEAT_COUNT: usize = 40;
pub const G_BEAT_TIMES: usize = 41;
pub const G_BEAT_POWERS: usize = 49;
pub const BANDS: usize = 16;
/// Effect parameters start here.
pub const G_PARAMS: usize = 64;
pub const MAX_PARAM_FLOATS: usize = 64;
pub const GLOBALS_LEN: usize = G_PARAMS + MAX_PARAM_FLOATS;

pub const PRELUDE: &str = include_str!("../slang/prelude.slang");
pub const ENTRY: &str = include_str!("../slang/entry.slang");
