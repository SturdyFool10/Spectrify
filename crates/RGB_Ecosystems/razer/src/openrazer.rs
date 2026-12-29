//! OpenRazer (<https://openrazer.github.io>): the Linux daemon that talks to Razer hardware, over D-Bus. Unlike the
//! Chroma REST SDK it can list devices and says how each is laid out, so this is the one that *describes* what it
//! finds: name, type, firmware and the size of the lighting matrix. It also gives per-key control.
//!
//! Interfaces used (names as the running daemon exposes them): `razer.devices` (`getDevices`), `razer.device.misc`
//! (`getDeviceName`, `getDeviceType`, `getFirmware`, `hasMatrix`, `getMatrixDimensions`) and
//! `razer.device.lighting.chroma` (`setCustom`, `setKeyRow`, `setStatic`).

use crate::class::Class;
use crate::{RazerDevice, Source};
use async_trait::async_trait;
use rgb::{Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use zbus::Connection;

#[zbus::proxy(interface = "razer.devices", default_service = "org.razer", default_path = "/org/razer")]
trait Devices {
    #[zbus(name = "getDevices")]
    fn get_devices(&self) -> zbus::Result<Vec<String>>;
}

#[zbus::proxy(interface = "razer.device.misc", default_service = "org.razer")]
trait Misc {
    #[zbus(name = "getDeviceName")]
    fn get_device_name(&self) -> zbus::Result<String>;
    #[zbus(name = "getDeviceType")]
    fn get_device_type(&self) -> zbus::Result<String>;
    #[zbus(name = "getFirmware")]
    fn get_firmware(&self) -> zbus::Result<String>;
    #[zbus(name = "hasMatrix")]
    fn has_matrix(&self) -> zbus::Result<bool>;
    #[zbus(name = "getMatrixDimensions")]
    fn get_matrix_dimensions(&self) -> zbus::Result<Vec<i32>>;
}

#[zbus::proxy(interface = "razer.device.lighting.chroma", default_service = "org.razer")]
trait Chroma {
    #[zbus(name = "setCustom")]
    fn set_custom(&self) -> zbus::Result<()>;
    #[zbus(name = "setKeyRow")]
    fn set_key_row(&self, payload: &[u8]) -> zbus::Result<()>;
    #[zbus(name = "setStatic")]
    fn set_static(&self, r: u8, g: u8, b: u8) -> zbus::Result<()>;
    #[zbus(name = "setSpectrum")]
    fn set_spectrum(&self) -> zbus::Result<()>;
    #[zbus(name = "setNone")]
    fn set_none(&self) -> zbus::Result<()>;
    /// What the device is showing: `none`, `static`, `spectrum`, `wave`, `custom`, ...
    #[zbus(name = "getEffect")]
    fn get_effect(&self) -> zbus::Result<String>;
    #[zbus(name = "getEffectColors")]
    fn get_effect_colors(&self) -> zbus::Result<Vec<u8>>;
    #[zbus(name = "getWaveDir")]
    fn get_wave_dir(&self) -> zbus::Result<i32>;
    #[zbus(name = "setWave")]
    fn set_wave(&self, direction: i32) -> zbus::Result<()>;
    #[zbus(name = "setBreathSingle")]
    fn set_breath_single(&self, r: u8, g: u8, b: u8) -> zbus::Result<()>;
    #[zbus(name = "setBreathDual")]
    fn set_breath_dual(&self, r1: u8, g1: u8, b1: u8, r2: u8, g2: u8, b2: u8) -> zbus::Result<()>;
    #[zbus(name = "setBreathRandom")]
    fn set_breath_random(&self) -> zbus::Result<()>;
}

/// The logo LED of a mouse: for devices without a lighting matrix this is often the only light, and it has its own interface.
#[zbus::proxy(interface = "razer.device.lighting.logo", default_service = "org.razer")]
trait Logo {
    #[zbus(name = "setLogoStatic")]
    fn set_static(&self, r: u8, g: u8, b: u8) -> zbus::Result<()>;
    #[zbus(name = "setLogoSpectrum")]
    fn set_spectrum(&self) -> zbus::Result<()>;
    #[zbus(name = "setLogoNone")]
    fn set_none(&self) -> zbus::Result<()>;
    #[zbus(name = "getLogoEffect")]
    fn get_effect(&self) -> zbus::Result<String>;
    #[zbus(name = "getLogoEffectColors")]
    fn get_effect_colors(&self) -> zbus::Result<Vec<u8>>;
}

/// Which of a device's interfaces carries its light.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Zone {
    /// A lighting matrix, driven row by row through `razer.device.lighting.chroma`.
    Matrix,
    /// One colour through the chroma interface's `setStatic`.
    Chroma,
    /// One colour through the logo interface.
    Logo,
}

/// What a device was showing before we took it: the effect name and its first colour.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Saved {
    effect: String,
    /// The effect's colours as the daemon reports them (up to two, three bytes each).
    colours: Vec<u8>,
    wave_direction: i32,
}

/// Which D-Bus to talk to.
#[derive(Clone, Debug, Default)]
pub enum Bus {
    /// The user's session bus, where the OpenRazer daemon runs.
    #[default]
    Session,
    /// An explicit bus address (tests, unusual setups).
    Address(String),
}

impl Bus {
    pub async fn connect(&self) -> zbus::Result<Connection> {
        match self {
            Bus::Session => Connection::session().await,
            Bus::Address(a) => zbus::connection::Builder::address(a.as_str()).build().await,
        }
    }
}

fn device_path(serial: &str) -> String {
    format!("/org/razer/device/{serial}")
}

/// `rows`, `cols` -> `(columns, rows)`.
fn grid(dims: &[i32]) -> Option<(usize, usize)> {
    match dims {
        [rows, cols] if *rows > 0 && *cols > 0 => Some((*cols as usize, *rows as usize)),
        _ => None,
    }
}

/// Asks the daemon for every device and what it says about each.
pub async fn describe(conn: &Connection) -> zbus::Result<Vec<RazerDevice>> {
    let serials = DevicesProxy::new(conn).await?.get_devices().await?;
    let mut out = Vec::new();
    for serial in serials {
        let misc = MiscProxy::builder(conn).path(device_path(&serial)).build().await?;
        let name = misc.get_device_name().await.unwrap_or_else(|_| serial.clone());
        let kind = misc.get_device_type().await.unwrap_or_default();
        let grid = if misc.has_matrix().await.unwrap_or(false) { grid(&misc.get_matrix_dimensions().await.unwrap_or_default()) } else { None };
        out.push(RazerDevice {
            class: Class::from_openrazer(&kind, &name),
            pid: None,
            serial: Some(serial),
            firmware: misc.get_firmware().await.ok().filter(|f| !f.is_empty()),
            grid,
            source: Source::OpenRazer,
            controllable: true,
            name,
        });
    }
    Ok(out)
}

/// A device the OpenRazer daemon controls: a matrix of keys/zones, or one colour for devices without a matrix.
pub struct OpenRazerDevice {
    info: DeviceInfo,
    conn: Connection,
    serial: String,
    matrix: Option<(usize, usize)>,
    zone: Zone,
    saved: Option<Saved>,
}

impl OpenRazerDevice {
    pub fn new(conn: Connection, d: &RazerDevice) -> OpenRazerDevice {
        let serial = d.serial.clone().unwrap_or_default();
        let (shape, label) = match d.grid {
            Some((c, r)) if r == 1 => (Shape::strip(c), format!("{c} zones")),
            Some((c, r)) => (Shape::matrix(c, r), format!("{c}x{r} grid")),
            None => (Shape::Single, "one colour".to_string()),
        };
        let caps = Capabilities { max_fps: 30.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("razer:openrazer:{serial}"), d.name.clone(), "razer", vec![ChannelDesc::new("lighting", shape).caps(caps)]);
        info.model = Some(format!("{}, {label}{}", d.class.label(), d.firmware.as_ref().map(|f| format!(", firmware {f}")).unwrap_or_default()));
        info.address = Some(device_path(&serial));
        OpenRazerDevice { info, conn, serial, matrix: d.grid, zone: if d.grid.is_some() { Zone::Matrix } else { Zone::Chroma }, saved: None }
    }
}

fn dbus<T>(r: zbus::Result<T>) -> Result<T> {
    r.map_err(|e| Error::Disconnected(format!("OpenRazer: {e}")))
}

#[async_trait]
impl Device for OpenRazerDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let path = device_path(&self.serial);
        if self.matrix.is_none() {
            // a device without a matrix has one light, on whichever interface offers a static colour for it
            let xml = zbus::fdo::IntrospectableProxy::builder(&self.conn).destination("org.razer").path(path.clone()).build().await;
            let xml = match xml {
                Ok(p) => p.introspect().await.unwrap_or_default(),
                Err(_) => String::new(),
            };
            self.zone = if xml.contains("name=\"setStatic\"") || !xml.contains("name=\"setLogoStatic\"") { Zone::Chroma } else { Zone::Logo };
        }
        let chroma = dbus(ChromaProxy::builder(&self.conn).path(path.clone()).build().await)?;
        let logo = dbus(LogoProxy::builder(&self.conn).path(path).build().await)?;
        // what the device is showing now, remembered the first time only so a reconnect cannot save our own colour as the device's
        if self.saved.is_none() {
            let (effect, colours) = match self.zone {
                Zone::Logo => (logo.get_effect().await.ok(), logo.get_effect_colors().await.unwrap_or_default()),
                _ => (chroma.get_effect().await.ok(), chroma.get_effect_colors().await.unwrap_or_default()),
            };
            let wave_direction = if effect.as_deref() == Some("wave") { chroma.get_wave_dir().await.unwrap_or(1) } else { 1 };
            self.saved = effect.map(|effect| Saved { effect, colours, wave_direction });
        }
        if self.zone == Zone::Matrix {
            // per-key colours only show once the device is in its "custom" mode
            dbus(chroma.set_custom().await)?;
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        let Some(saved) = self.saved.take() else { return };
        let path = device_path(&self.serial);
        let (Ok(chroma), Ok(logo)) = (ChromaProxy::builder(&self.conn).path(path.clone()).build().await, LogoProxy::builder(&self.conn).path(path).build().await) else { return };
        let c = |i: usize| saved.colours.get(i).copied().unwrap_or(0);
        // the effects that can be put back from what the daemon reports; others (reactive, starlight...) need parameters it does not
        let restored = match (self.zone, saved.effect.as_str()) {
            (Zone::Logo, "static") => logo.set_static(c(0), c(1), c(2)).await,
            (Zone::Logo, "spectrum") => logo.set_spectrum().await,
            (Zone::Logo, "none") => logo.set_none().await,
            (_, "static") => chroma.set_static(c(0), c(1), c(2)).await,
            (_, "spectrum") => chroma.set_spectrum().await,
            (_, "none") => chroma.set_none().await,
            (_, "wave") => chroma.set_wave(saved.wave_direction).await,
            (_, "breathSingle") => chroma.set_breath_single(c(0), c(1), c(2)).await,
            (_, "breathDual") => chroma.set_breath_dual(c(0), c(1), c(2), c(3), c(4), c(5)).await,
            (_, "breathRandom") => chroma.set_breath_random().await,
            (_, other) => {
                tracing::warn!(device = %self.serial, effect = other, "this Razer effect cannot be restored from what the daemon reports; pick it again in your usual tool");
                return;
            }
        };
        if let Err(e) = restored {
            tracing::warn!(device = %self.serial, error = %e, "could not restore the Razer device's effect");
        }
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let chroma = dbus(ChromaProxy::builder(&self.conn).path(device_path(&self.serial)).build().await)?;
        for ChannelFrame { pixels, .. } in &s.frames {
            let Pixels::Rgb(px) = pixels else { return Err(Error::Protocol("OpenRazer takes RGB".into())) };
            match self.matrix {
                Some((cols, rows)) => {
                    for row in 0..rows {
                        // payload: row, first column, last column, then r g b for each
                        let mut payload = vec![row as u8, 0, (cols - 1) as u8];
                        payload.extend(px[row * cols..(row + 1) * cols].iter().flatten());
                        dbus(chroma.set_key_row(&payload).await)?;
                    }
                    dbus(chroma.set_custom().await)?; // applies the rows
                }
                None if self.zone == Zone::Logo => {
                    let logo = dbus(LogoProxy::builder(&self.conn).path(device_path(&self.serial)).build().await)?;
                    dbus(logo.set_static(px[0][0], px[0][1], px[0][2]).await)?
                }
                None => dbus(chroma.set_static(px[0][0], px[0][1], px[0][2]).await)?,
            }
        }
        Ok(())
    }
}
