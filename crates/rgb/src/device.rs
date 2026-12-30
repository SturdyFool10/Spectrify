//! The backend-facing contract. A backend implements [`Device`] for one controllable thing (a strip controller, a
//! keyboard, a bulb, a Hue bridge's lights, ...) and nothing else: everything that is not protocol is done for it by
//! [`Fixture`](crate::Fixture).

use crate::audio::AudioFrame;
use crate::convert::Pixels;
use crate::error::{Error, Result};
use crate::format::{Capabilities, Features};
use crate::frame::Frame;
use crate::shape::{Layout, Shape};
use async_trait::async_trait;
use core::time::Duration;
use std::collections::BTreeMap;
use std::time::SystemTime;

/// One independently addressable output of a device (NightDriver devices have up to 16; most have one).
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelDesc {
    pub name: String,
    /// The logical shape. Backends that discover geometry (a panel layout, a keyboard map) report it here.
    pub shape: Shape,
    /// Physical LED chain order the wire expects for matrices. NightDriver wants logical row-major
    /// (`RowMajor`); raw drivers such as WS281x or Adalight over a serpentine panel want the serpentine layout.
    pub wiring: Layout,
    pub caps: Capabilities,
    /// The device cannot say how many LEDs are on this channel (an addressable header: whatever strip is plugged in), so the count in `shape` is a
    /// guess and the user is asked for the real one; [`Device::resize`] tells the device.
    pub resizable: bool,
}

impl ChannelDesc {
    pub fn new(name: impl Into<String>, shape: Shape) -> Self {
        ChannelDesc { name: name.into(), shape, wiring: Layout::RowMajor, caps: Capabilities::default(), resizable: false }
    }

    pub fn caps(mut self, caps: Capabilities) -> Self {
        self.caps = caps;
        self
    }

    /// Marks the channel as one whose length the user has to say.
    pub fn resizable(mut self) -> Self {
        self.resizable = true;
        self
    }

    pub fn wiring(mut self, wiring: Layout) -> Self {
        self.wiring = wiring;
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    /// Stable across runs (MAC, serial, bridge-id + light-id, ...).
    pub id: String,
    pub name: String,
    /// The backend that owns it, e.g. `"nightdriver"`.
    pub backend: &'static str,
    pub model: Option<String>,
    pub address: Option<String>,
    pub channels: Vec<ChannelDesc>,
    /// Other ids this device has had (a backend that used to number its devices by where they happened to be listed, say). A saved layout that
    /// still uses one finds the device by it and moves to `id`, which does not change.
    pub aliases: Vec<String>,
}

impl DeviceInfo {
    pub fn new(id: impl Into<String>, name: impl Into<String>, backend: &'static str, channels: Vec<ChannelDesc>) -> Self {
        DeviceInfo { id: id.into(), name: name.into(), backend, model: None, address: None, channels, aliases: Vec::new() }
    }

    /// Adds ids this device used to have (see [`aliases`](Self::aliases)).
    pub fn with_aliases(mut self, aliases: impl IntoIterator<Item = String>) -> Self {
        self.aliases.extend(aliases.into_iter().filter(|a| *a != self.id));
        self
    }

    /// Union of every channel's optional features.
    pub fn features(&self) -> Features {
        self.channels.iter().fold(Features::NONE, |a, c| a.with(c.caps.features))
    }
}

/// Device-ready pixels for one channel.
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelFrame {
    pub channel: usize,
    pub pixels: Pixels,
}

/// Everything to show in one update. `frames` holds only the channels that changed; one submission is one wire
/// write for backends that batch channels (NightDriver).
#[derive(Clone, Debug, PartialEq)]
pub struct Submission {
    pub frames: Vec<ChannelFrame>,
    /// Show at this wall-clock time (only set for devices with [`Features::SCHEDULING`], in *local* time; convert
    /// with [`ClockSync`](crate::ClockSync)). `None` = as soon as possible.
    pub at: Option<SystemTime>,
}

/// Live state of a fixture, published through [`Fixture::status`](crate::Fixture::status).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub connected: bool,
    pub frames_sent: u64,
    /// Measured submissions per second (smoothed).
    pub fps: f32,
    pub last_error: Option<String>,
    /// Round-trip or processing latency when the backend can tell.
    pub latency: Option<Duration>,
    /// Backend telemetry: `"watts"`, `"wifi_rssi"`, `"buffer_free"`, ...
    pub extra: BTreeMap<String, f64>,
}

#[async_trait]
pub trait Device: Send + 'static {
    fn info(&self) -> &DeviceInfo;

    /// Open the link. Called again (with backoff) after any transient error from another method.
    async fn connect(&mut self) -> Result<()> {
        Ok(())
    }

    /// Show a submission. Return [`Error::Disconnected`] for a dead link so the fixture reconnects.
    async fn submit(&mut self, submission: &Submission) -> Result<()>;

    /// Band data for devices with [`Features::NATIVE_AUDIO`].
    async fn audio(&mut self, _audio: &AudioFrame) -> Result<()> {
        Err(Error::Unsupported("native audio"))
    }

    /// Telemetry (called about once a second when [`Features::STATUS`] is set).
    async fn poll_status(&mut self) -> Result<Option<Status>> {
        Ok(None)
    }

    /// What the device is currently showing, for [`Features::READBACK`] devices (NightDriver's preview stream).
    async fn readback(&mut self, _channel: usize) -> Result<Option<Frame>> {
        Ok(None)
    }

    /// Real power state for [`Features::POWER`] devices; others are switched off with black.
    async fn set_power(&mut self, _on: bool) -> Result<()> {
        Err(Error::Unsupported("power"))
    }

    /// Sets how many LEDs a [`ChannelDesc::resizable`] channel has, before the device is used. Afterwards `info()` shows the new length.
    async fn resize(&mut self, _channel: usize, _leds: usize) -> Result<()> {
        Err(Error::Unsupported("resizing"))
    }

    async fn disconnect(&mut self) {}
}
