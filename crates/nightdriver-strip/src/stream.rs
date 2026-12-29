use alloc::vec::Vec;

use crate::error::Result;
use crate::surface::Frame;
use crate::types::Options;

/// Concatenates packets for one or more strips/matrices into one contiguous byte stream. The
/// device parses packets back-to-back, so the result can be sent in a single write. It replies
/// with one status record per packet: read them ([`parse_response`](crate::parse_response)) or
/// let the socket buffer absorb them.
///
/// ```
/// use nightdriver_strip::prelude::*;
/// let (strip, matrix) = (Strip::new(10), Matrix::new(4, 4));
/// let mut stream = Stream::new();
/// stream.add(&strip, Channels::only::<0>()).add(&matrix, Channels::only::<1>());
/// assert_eq!(stream.bytes().len(), (24 + 30) + (24 + 48));
/// ```
#[derive(Clone, Default, Debug)]
pub struct Stream {
    buf: Vec<u8>,
}

impl Stream {
    /// An empty stream.
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a [`Strip`](crate::Strip), [`Matrix`](crate::Matrix) or [`Shared`](crate::Shared).
    pub fn add<F: Frame>(&mut self, frame: &F, opts: impl Into<Options>) -> &mut Self {
        // Pixel count is a type invariant; the only failure is OOM, which aborts here.
        let _ = frame.append_to(&mut self.buf, &opts.into(), false);
        self
    }

    /// Non-aborting [`add`](Self::add); on failure the stream is left exactly as it was.
    pub fn try_add<F: Frame>(&mut self, frame: &F, opts: impl Into<Options>) -> Result<&mut Self> {
        let keep = self.buf.len();
        match frame.append_to(&mut self.buf, &opts.into(), true) {
            Ok(()) => Ok(self),
            Err(e) => {
                self.buf.truncate(keep);
                Err(e)
            }
        }
    }

    /// Append bytes that are already a complete packet (audio, raw or wrapped packets).
    pub fn add_bytes(&mut self, packet: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(packet);
        self
    }

    /// The bytes to send.
    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }
    /// Take the bytes, leaving the stream empty.
    pub fn take(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.buf)
    }
    /// Discard the contents.
    pub fn clear(&mut self) {
        self.buf.clear();
    }
    /// True if nothing has been added.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
}

impl AsRef<[u8]> for Stream {
    fn as_ref(&self) -> &[u8] {
        &self.buf
    }
}
