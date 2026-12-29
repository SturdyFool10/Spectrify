use core::fmt;
use core::num::NonZeroU16;
use core::ops::{BitOr, BitOrAssign};

use crate::error::{Error, Result};

const fn nz(m: u16) -> NonZeroU16 {
    match NonZeroU16::new(m) {
        Some(v) => v,
        None => panic!("empty channel mask"),
    }
}

/// Bitmask of the device's output channels (bit `n` = channel `n`; the firmware has up to 8, the
/// wire carries 16). It can never be empty: an empty mask means "legacy channel 0" on the wire,
/// which this library never emits.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Channels(NonZeroU16);

impl Channels {
    /// Number of channel bits on the wire.
    pub const MAX: u32 = 16;

    /// Compile-time channel: `Channels::only::<3>()`. An out-of-range index is a compile error.
    pub const fn only<const N: usize>() -> Self {
        const { assert!(N < 16, "channel index out of range") };
        Channels(nz(1 << N))
    }

    /// Channel 0.
    pub const fn first() -> Self {
        Channels(nz(1))
    }

    /// Every channel.
    pub const fn all() -> Self {
        Channels(nz(0xFFFF))
    }

    /// Channel `n`, checked at compile time when used in a `const` context and panicking
    /// otherwise. Use [`Channels::new`] for untrusted values.
    pub const fn bit(n: u32) -> Self {
        assert!(n < 16, "channel index out of range");
        Channels(nz(1 << n))
    }

    /// Channel from a runtime value.
    pub fn new(channel: u32) -> Result<Self> {
        if channel >= Self::MAX {
            return Err(Error::ChannelOutOfRange);
        }
        Ok(Channels(nz(1 << channel)))
    }

    /// A set of channels from runtime values.
    pub fn of(channels: impl IntoIterator<Item = u32>) -> Result<Self> {
        let mut m = 0u16;
        for c in channels {
            if c >= Self::MAX {
                return Err(Error::ChannelOutOfRange);
            }
            m |= 1 << c;
        }
        NonZeroU16::new(m).map(Channels).ok_or(Error::EmptyChannelSet)
    }

    /// The raw wire mask (never zero).
    pub const fn mask(self) -> u16 {
        self.0.get()
    }

    /// Whether channel `channel` is selected.
    pub const fn contains(self, channel: u32) -> bool {
        channel < Self::MAX && (self.0.get() >> channel) & 1 == 1
    }
}

impl Default for Channels {
    fn default() -> Self {
        Channels::first()
    }
}

impl BitOr for Channels {
    type Output = Channels;
    fn bitor(self, o: Channels) -> Channels {
        Channels(nz(self.mask() | o.mask()))
    }
}
impl BitOrAssign for Channels {
    fn bitor_assign(&mut self, o: Channels) {
        *self = *self | o;
    }
}

/// `[0,2]`
impl fmt::Display for Channels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[")?;
        let mut first = true;
        for c in 0..Self::MAX {
            if self.contains(c) {
                if !first {
                    f.write_str(",")?;
                }
                write!(f, "{c}")?;
                first = false;
            }
        }
        f.write_str("]")
    }
}

/// When a frame should be shown, in the device's (NTP-synced) wall clock.
/// [`Timestamp::immediate`] (`0.0`) means draw immediately with no buffering.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug, PartialOrd, Ord)]
pub struct Timestamp {
    /// Whole seconds since the Unix epoch.
    pub seconds: u64,
    /// Microseconds into the second.
    pub micros: u64,
}

impl Timestamp {
    /// Draw as soon as it arrives.
    pub const fn immediate() -> Self {
        Timestamp { seconds: 0, micros: 0 }
    }

    /// From microseconds since the Unix epoch.
    pub const fn from_unix_micros(us: u64) -> Self {
        Timestamp { seconds: us / 1_000_000, micros: us % 1_000_000 }
    }

    /// Microseconds since the Unix epoch.
    pub const fn to_unix_micros(self) -> u64 {
        self.seconds * 1_000_000 + self.micros
    }

    /// From a [`SystemTime`](std::time::SystemTime); times before the epoch become `immediate`.
    #[cfg(feature = "std")]
    pub fn at(t: std::time::SystemTime) -> Self {
        match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => Self::from_unix_micros(d.as_micros().min(u64::MAX as u128) as u64),
            Err(_) => Self::immediate(),
        }
    }

    /// The current time.
    #[cfg(feature = "std")]
    pub fn now() -> Self {
        Self::at(std::time::SystemTime::now())
    }

    /// `delay` from now, so the device can buffer and pace frames.
    #[cfg(feature = "std")]
    pub fn after(delay: core::time::Duration) -> Self {
        Self::at(std::time::SystemTime::now() + delay)
    }
}

/// Packet compression.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub enum Compression {
    /// Raw packet.
    #[default]
    None,
    /// zlib-wrapped only when that is actually smaller (and the device can frame it).
    Auto,
}

/// Everything that varies per send. Anything convertible is accepted where a packet is built:
/// `strip.packet(Channels::only::<1>())`, `strip.packet((channels, timestamp))`, or a full
/// `Options` built with the chainable setters.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct Options {
    /// Target channels.
    pub channels: Channels,
    /// Display time.
    pub at: Timestamp,
    /// Compression mode.
    pub compression: Compression,
}

impl Options {
    /// Channel 0, immediate, uncompressed.
    pub const fn new() -> Self {
        Options { channels: Channels::first(), at: Timestamp::immediate(), compression: Compression::None }
    }
    /// Set the channels.
    pub const fn channels(mut self, c: Channels) -> Self {
        self.channels = c;
        self
    }
    /// Set the display time.
    pub const fn at(mut self, t: Timestamp) -> Self {
        self.at = t;
        self
    }
    /// Set the compression mode.
    pub const fn compression(mut self, c: Compression) -> Self {
        self.compression = c;
        self
    }
    /// Shorthand for `.compression(Compression::Auto)`.
    pub const fn compressed(self) -> Self {
        self.compression(Compression::Auto)
    }
}

impl From<()> for Options {
    fn from(_: ()) -> Self {
        Options::new()
    }
}
impl From<Channels> for Options {
    fn from(c: Channels) -> Self {
        Options::new().channels(c)
    }
}
impl From<Timestamp> for Options {
    fn from(t: Timestamp) -> Self {
        Options::new().at(t)
    }
}
impl From<Compression> for Options {
    fn from(c: Compression) -> Self {
        Options::new().compression(c)
    }
}
impl From<(Channels, Timestamp)> for Options {
    fn from((c, t): (Channels, Timestamp)) -> Self {
        Options::new().channels(c).at(t)
    }
}
impl From<(Channels, Timestamp, Compression)> for Options {
    fn from((c, t, k): (Channels, Timestamp, Compression)) -> Self {
        Options { channels: c, at: t, compression: k }
    }
}
