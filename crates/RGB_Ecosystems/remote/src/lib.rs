//! Slave mode: one Spectrify hands its lights to another.
//!
//! * [`Slave`] (the machine whose lights they are) lists its local devices over TCP and shows the finished pixels it is sent. It computes nothing.
//! * [`RemoteBackend`] (the machine that computes) turns those devices into ordinary [`rgb::Device`]s, so they sit on its canvas, run its effects
//!   and go through its fixtures like any other light.
//!
//! The protocol is in [`proto`]. See `docs/SLAVE_MODE.md`.

pub mod client;
pub mod master;
pub mod proto;
pub mod server;

pub use client::{probe, Probed, RemoteBackend, RemoteConfig};
pub use master::{list_audio, AudioFrom, AudioHub};
pub use proto::{DEFAULT_PORT, SERVICE};
pub use server::{DeviceLook, Slave, SlaveConfig, SlaveState};
