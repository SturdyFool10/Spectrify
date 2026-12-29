//! Turning sound into [`rgb::AudioFrame`]s: [`Analyzer`] (samples in, spectrum bands + level + beat out) and
//! [`Capture`] (microphone, line-in or system loopback via cpal on Windows/macOS/Linux).

mod analyzer;
pub mod beat;
mod capture;
#[cfg(target_os = "linux")]
pub mod pulse;
pub mod codec;

pub use analyzer::{Analyzer, AnalyzerConfig};
pub use capture::{list_sources, Capture, CaptureError, Recorder, Source, SourceInfo};
pub use codec::{Codec, Resampler};
