//! The universal lighting model.
//!
//! * [`Frame`]/[`Shape`]: pixels of a single light, strip, matrix or arbitrary point cloud.
//! * [`Device`]: what a backend implements (describe channels, accept [`Submission`]s).
//! * [`Fixture`]: what the rest of the app uses. Frames of any shape in, correct output on any device out.
//! * [`Encoder`]/[`Fit`]: the conversions a fixture applies (also usable on their own).
//! * [`AudioFrame`]: analysed audio for sound effects and natively audio-capable devices.
//! * [`ClockSync`]: device clock estimation for exactly-timed frames.

mod audio;
mod backend;
mod clock;
mod color;
mod convert;
mod device;
mod error;
mod fit;
mod fixture;
mod format;
mod frame;
mod shape;

pub use audio::AudioFrame;
pub use backend::{Backend, Platforms, Registry};
pub use clock::ClockSync;
pub use color::{BlendMode, Color};
pub use convert::{reorder, CctPixel, Encoder, Pixels};
pub use device::{ChannelDesc, ChannelFrame, Device, DeviceInfo, Status, Submission};
pub use error::{Error, Result};
pub use fit::Fit;
pub use fixture::{Fixture, FixtureConfig};
pub use format::{Capabilities, ColorModel, ColorOrder, Features};
pub use frame::{Frag, Frame};
pub use shape::{Coord, Layout, Shape};
