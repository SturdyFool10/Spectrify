//! Backends find devices; the registry turns every backend's devices into fixtures.

use crate::device::Device;
use crate::error::Result;
use crate::fixture::{Fixture, FixtureConfig};
use async_trait::async_trait;
use core::time::Duration;
use std::sync::Arc;

/// Operating systems a backend works on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Platforms(u8);

impl Platforms {
    pub const WINDOWS: Platforms = Platforms(1);
    pub const MACOS: Platforms = Platforms(2);
    pub const LINUX: Platforms = Platforms(4);
    pub const ALL: Platforms = Platforms(7);

    pub const fn or(self, o: Platforms) -> Platforms {
        Platforms(self.0 | o.0)
    }

    pub const fn current() -> Platforms {
        if cfg!(windows) {
            Platforms::WINDOWS
        } else if cfg!(target_os = "macos") {
            Platforms::MACOS
        } else {
            Platforms::LINUX
        }
    }

    pub const fn contains(self, o: Platforms) -> bool {
        self.0 & o.0 == o.0
    }
}

#[async_trait]
pub trait Backend: Send + Sync {
    /// Short stable name, e.g. `"openrgb"`.
    fn name(&self) -> &'static str;

    fn platforms(&self) -> Platforms {
        Platforms::ALL
    }

    /// Find devices (network scan, USB enumeration, asking a bridge, ...), giving up after `timeout`.
    async fn discover(&self, timeout: Duration) -> Result<Vec<Box<dyn Device>>>;
}

#[derive(Default, Clone)]
pub struct Registry {
    backends: Vec<Arc<dyn Backend>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a backend; backends that do not support this OS are ignored.
    pub fn add(&mut self, backend: impl Backend + 'static) -> &mut Self {
        if backend.platforms().contains(Platforms::current()) {
            self.backends.push(Arc::new(backend));
        } else {
            tracing::debug!(backend = backend.name(), "skipped: not supported on this platform");
        }
        self
    }

    pub fn backends(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.backends.iter().map(|b| b.name())
    }

    /// Runs every backend's discovery concurrently and wraps each device in a [`Fixture`]. A failing backend is
    /// logged and skipped, never fatal.
    pub async fn discover(&self, timeout: Duration, config: &FixtureConfig) -> Vec<Fixture> {
        self.devices(timeout).await.into_iter().map(|d| Fixture::spawn(d, config.clone())).collect()
    }

    /// The same discovery, but the devices are returned as they are: **not connected**, nothing written to any of them. Enough to list what is
    /// there (`Device::info`), which is what an editor needs before the user has chosen anything.
    pub async fn devices(&self, timeout: Duration) -> Vec<Box<dyn Device>> {
        let tasks: Vec<_> = self
            .backends
            .iter()
            .map(|b| {
                let b = b.clone();
                tokio::spawn(async move { (b.name(), b.discover(timeout).await) })
            })
            .collect();
        let mut out = Vec::new();
        for t in tasks {
            match t.await {
                Ok((name, Ok(devices))) => {
                    tracing::info!(backend = name, devices = devices.len(), "discovery finished");
                    out.extend(devices);
                }
                Ok((name, Err(e))) => tracing::warn!(backend = name, error = %e, "discovery failed"),
                Err(e) => tracing::warn!(error = %e, "discovery task panicked"),
            }
        }
        out
    }
}
