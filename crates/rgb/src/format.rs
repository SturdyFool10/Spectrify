//! What a device channel can take: its colour model, byte order, bit depth, speed and optional features.

use core::time::Duration;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorModel {
    #[default]
    Rgb,
    /// RGB plus a white emitter.
    Rgbw,
    /// RGB plus warm and cool white emitters (kelvin of each emitter).
    Rgbww { warm_k: u16, cool_k: u16 },
    /// White-only, tunable colour temperature.
    Cct { min_k: u16, max_k: u16 },
    /// A single dimmable white (or any one-channel output).
    Mono,
}

/// Byte order of the three colour channels on the wire (strips such as WS2812 are `Grb`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorOrder {
    #[default]
    Rgb,
    Rbg,
    Grb,
    Gbr,
    Brg,
    Bgr,
}

impl ColorOrder {
    pub fn apply<T: Copy>(self, [r, g, b]: [T; 3]) -> [T; 3] {
        match self {
            ColorOrder::Rgb => [r, g, b],
            ColorOrder::Rbg => [r, b, g],
            ColorOrder::Grb => [g, r, b],
            ColorOrder::Gbr => [g, b, r],
            ColorOrder::Brg => [b, r, g],
            ColorOrder::Bgr => [b, g, r],
        }
    }
}

/// Optional abilities a backend can report. Anything not set is provided in software by the fixture.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Features(u32);

impl Features {
    pub const NONE: Features = Features(0);
    /// The device holds a frame until the timestamp it was given (NightDriver's buffer ring). Without it the fixture
    /// keeps the frame itself and sends it on time.
    pub const SCHEDULING: Features = Features(1);
    /// The device renders audio itself from band data ([`Device::audio`](crate::Device::audio)).
    pub const NATIVE_AUDIO: Features = Features(2);
    /// The device can report what it is showing.
    pub const READBACK: Features = Features(4);
    /// The device reports status/telemetry.
    pub const STATUS: Features = Features(8);
    /// The device has a real on/off state separate from black.
    pub const POWER: Features = Features(16);

    pub const fn with(self, other: Features) -> Features {
        Features(self.0 | other.0)
    }

    pub const fn contains(self, other: Features) -> bool {
        self.0 & other.0 == other.0
    }
}

impl core::fmt::Debug for Features {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let names = [(Self::SCHEDULING, "SCHEDULING"), (Self::NATIVE_AUDIO, "NATIVE_AUDIO"), (Self::READBACK, "READBACK"), (Self::STATUS, "STATUS"), (Self::POWER, "POWER")];
        let set: Vec<_> = names.iter().filter(|(b, _)| self.contains(*b)).map(|(_, n)| *n).collect();
        write!(f, "Features({})", set.join("|"))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub color: ColorModel,
    pub order: ColorOrder,
    /// Significant bits per channel (8 = full byte). Lower values are quantised, with optional dithering.
    pub bit_depth: u8,
    /// The fastest the channel should be updated; the fixture coalesces anything faster.
    pub max_fps: f32,
    pub features: Features,
    /// A frame must be re-sent at least this often or the device drops the link / reverts to its own effect
    /// (NightDriver: 3 s socket timeout, local effects after ~1 s).
    pub keepalive: Option<Duration>,
    /// How far ahead a scheduled frame may be (`SCHEDULING` devices).
    pub max_lead: Option<Duration>,
}

impl Default for Capabilities {
    fn default() -> Self {
        Capabilities { color: ColorModel::Rgb, order: ColorOrder::Rgb, bit_depth: 8, max_fps: 60.0, features: Features::NONE, keepalive: None, max_lead: None }
    }
}

impl Capabilities {
    pub fn min_interval(&self) -> Duration {
        if self.max_fps > 0.0 { Duration::from_secs_f32(1.0 / self.max_fps) } else { Duration::ZERO }
    }
}
