use std::sync::{Arc, PoisonError, RwLock};

use crate::error::Result;
use crate::surface::Frame;
use crate::types::Options;

/// Thread-safe, cheaply clonable handle to a [`Strip`](crate::Strip) or
/// [`Matrix`](crate::Matrix): many concurrent readers, exclusive writers. Readers
/// ([`packet`](Self::packet), [`snapshot`](Self::snapshot)) always see a whole frame, and an
/// [`update`](Self::update) either fully lands or, if the closure panics, not at all.
///
/// ```
/// use nightdriver_strip::prelude::*;
/// let shared = Shared::new(Strip::new(64));
/// let writer = shared.clone();                       // another handle to the same strip
/// std::thread::spawn(move || writer.update(|s| { s.fill(Color::RED); })).join().unwrap();
/// let bytes = shared.packet(Channels::first());      // never torn
/// assert_eq!(&bytes[24..27], &[255, 0, 0]);
/// ```
#[derive(Debug)]
pub struct Shared<S>(Arc<RwLock<S>>);

impl<S> Clone for Shared<S> {
    fn clone(&self) -> Self {
        Shared(Arc::clone(&self.0))
    }
}

impl<S> Shared<S> {
    /// Wrap a strip or matrix.
    pub fn new(inner: S) -> Self {
        Shared(Arc::new(RwLock::new(inner)))
    }

    // Writers only ever replace the value wholesale (update works on a private copy), so a
    // poisoned lock can never expose a half-written frame; ignore the poison flag.
    fn read_guard(&self) -> std::sync::RwLockReadGuard<'_, S> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }
    fn write_guard(&self) -> std::sync::RwLockWriteGuard<'_, S> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }

    /// Atomically publish a frame built elsewhere (the fastest way to hand off a frame).
    pub fn store(&self, next: S) {
        *self.write_guard() = next;
    }

    /// Read-only access under the shared lock.
    pub fn read<R>(&self, f: impl FnOnce(&S) -> R) -> R {
        f(&self.read_guard())
    }
}

impl<S: Clone> Shared<S> {
    /// A consistent copy of the current frame.
    #[must_use]
    pub fn snapshot(&self) -> S {
        self.read_guard().clone()
    }

    /// Transaction: `f` runs on a private copy that replaces the live frame only if it returns
    /// normally. Updates are serialized, so none are lost.
    pub fn update<R>(&self, f: impl FnOnce(&mut S) -> R) -> R {
        let mut guard = self.write_guard();
        let mut work = (*guard).clone();
        let r = f(&mut work);
        *guard = work;
        r
    }
}

impl<S: Frame> Shared<S> {
    /// The current frame's packet; see [`Strip::packet`](crate::Strip::packet).
    #[must_use]
    pub fn packet(&self, opts: impl Into<Options>) -> Vec<u8> {
        let mut out = Vec::new();
        // Pixel count is a type invariant; the only failure is OOM, which aborts here.
        let _ = self.read(|s| s.append_to(&mut out, &opts.into(), false));
        out
    }

    /// Like [`packet`](Self::packet) but reports allocation failure as an error.
    pub fn try_packet(&self, opts: impl Into<Options>) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.read(|s| s.append_to(&mut out, &opts.into(), true))?;
        Ok(out)
    }
}

impl<S: Frame> Frame for Shared<S> {
    fn append_to(&self, out: &mut Vec<u8>, opts: &Options, fallible: bool) -> Result<()> {
        self.read(|s| s.append_to(out, opts, fallible))
    }
}

impl<S: Default> Default for Shared<S> {
    fn default() -> Self {
        Shared::new(S::default())
    }
}
