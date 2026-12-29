use core::fmt;

/// Everything that can go wrong building or parsing packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Error {
    /// Channel index >= [`Channels::MAX`](crate::Channels::MAX).
    ChannelOutOfRange,
    /// No channels selected.
    EmptyChannelSet,
    /// More pixels than one packet can describe ([`MAX_PIXELS`](crate::MAX_PIXELS)).
    TooManyPixels,
    /// Caller-provided output buffer is too small.
    BufferTooSmall,
    /// Status reply shorter than [`RESPONSE_SIZE`](crate::RESPONSE_SIZE).
    ResponseTooShort,
    /// Status reply's own size field is wrong.
    ResponseBadSize,
    /// An allocation failed (only reported by the `try_*` functions).
    OutOfMemory,
    /// The frame does not fit the device channel; the device would drop the connection.
    ShapeMismatch,
    /// The channel mask selects a channel the device does not have (the device ignores it silently).
    UnknownChannel,
    /// Exceeds the device's `MAXIMUM_PACKET_SIZE`; the device would drop the connection.
    PacketTooLarge,
    /// Audio band count is zero, too large, or differs from the device's `NUM_BANDS`.
    BadBandCount,
}

impl Error {
    /// Human readable description.
    pub const fn message(self) -> &'static str {
        match self {
            Error::ChannelOutOfRange => "channel index out of range",
            Error::EmptyChannelSet => "empty channel set",
            Error::TooManyPixels => "too many pixels for one packet",
            Error::BufferTooSmall => "output buffer too small",
            Error::ResponseTooShort => "status reply too short",
            Error::ResponseBadSize => "status reply has wrong size field",
            Error::OutOfMemory => "out of memory",
            Error::ShapeMismatch => "frame does not fit the device channel",
            Error::UnknownChannel => "channel does not exist on the device",
            Error::PacketTooLarge => "packet exceeds the device's maximum packet size",
            Error::BadBandCount => "wrong number of audio bands",
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl core::error::Error for Error {}

/// `Result` with this crate's [`Error`].
pub type Result<T> = core::result::Result<T, Error>;
