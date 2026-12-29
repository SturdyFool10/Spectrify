//! Graphics card lighting over I2C/SMBus (Linux).
//!
//! A card's lighting is a small chip on a board-level I2C bus that the GPU driver exposes (`AMDGPU DM i2c OEM bus`, NVIDIA's adapters). This
//! crate finds each display adapter in sysfs, looks only at the buses a lighting chip can be on (never a monitor's DDC channel), and asks the
//! table of [`Driver`]s whether its chip answers. A driver's probe only *reads* identifying registers, and nothing is written to a bus
//! unless a driver recognised its chip there.
//!
//! The table has **ASUS Aura GPU** (Strix, TUF, Dual: [`aura`]). Other vendors' chips (MSI, Gigabyte, EVGA, Sapphire, PowerColor, ...)
//! each need their own register-level driver; the structure here is what they plug into.
//!
//! Needs read/write access to `/dev/i2c-N` (the `i2c` group, or a udev ACL). Windows and macOS have no equivalent bus access: no devices there.

pub mod aura;
pub mod ene;
pub mod pci;
pub mod smbus;

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use smbus::Smbus;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// One chip family: how to recognise it and how to colour it. All of them here have a single colour (one RGB zone).
pub struct Driver {
    pub name: &'static str,
    /// Subsystem (board) vendors that make cards with this chip.
    pub board_vendors: &'static [u16],
    pub addresses: &'static [u8],
    /// Read-only identification.
    pub probe: fn(&mut dyn Smbus, u8) -> std::io::Result<bool>,
    /// The chip's current state, as opaque bytes to give back to `restore`.
    pub snapshot: fn(&mut dyn Smbus, u8) -> std::io::Result<Vec<u8>>,
    pub take_control: fn(&mut dyn Smbus, u8) -> std::io::Result<()>,
    pub write_colour: fn(&mut dyn Smbus, u8, [u8; 3]) -> std::io::Result<()>,
    pub restore: fn(&mut dyn Smbus, u8, &[u8]) -> std::io::Result<()>,
}

pub static DRIVERS: &[Driver] = &[Driver {
    name: "ASUS Aura GPU",
    board_vendors: &[pci::ASUS],
    addresses: &aura::ADDRESSES,
    probe: aura::probe,
    snapshot: |bus, addr| aura::read_state(bus, addr).map(|s| vec![s.mode, s.colour[0], s.colour[1], s.colour[2]]),
    take_control: aura::take_control,
    write_colour: aura::write_colour,
    restore: |bus, addr, s| aura::restore(bus, addr, aura::State { mode: s[0], colour: [s[1], s[2], s[3]] }),
}];

pub type OpenBus = Arc<dyn Fn(&Path) -> std::io::Result<Box<dyn Smbus>> + Send + Sync>;

fn io_err(e: std::io::Error) -> Error {
    Error::Disconnected(e.to_string())
}

pub struct GpuDevice {
    info: DeviceInfo,
    driver: &'static Driver,
    open: OpenBus,
    bus_dev: PathBuf,
    addr: u8,
    bus: Arc<Mutex<Option<Box<dyn Smbus>>>>,
    saved: Option<Vec<u8>>,
    shown: Option<[u8; 3]>,
}

impl GpuDevice {
    pub fn new(card: &pci::Card, bus: &pci::Bus, driver: &'static Driver, addr: u8, open: OpenBus) -> GpuDevice {
        let caps = Capabilities { max_fps: 20.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("gpu:{}:{addr:02x}", card.slot), format!("{} ({})", driver.name, card.slot), "gpu", vec![ChannelDesc::new("lighting", Shape::Single).caps(caps)]);
        info.model = Some(format!("{} [{}] on {}, address 0x{addr:02X}", driver.name, card.ids(), bus.name));
        info.address = Some(format!("{} address 0x{addr:02X}", bus.dev.display()));
        GpuDevice { info, driver, open, bus_dev: bus.dev.clone(), addr, bus: Arc::new(Mutex::new(None)), saved: None, shown: None }
    }

    async fn with_bus<T: Send + 'static>(&self, f: impl FnOnce(&mut dyn Smbus) -> std::io::Result<T> + Send + 'static) -> Result<T> {
        let bus = self.bus.clone();
        tokio::task::spawn_blocking(move || {
            let mut g = bus.lock().unwrap();
            let b = g.as_mut().ok_or_else(|| Error::Disconnected("not connected".into()))?;
            f(b.as_mut()).map_err(io_err)
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))?
    }
}

#[async_trait]
impl Device for GpuDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        *self.bus.lock().unwrap() = Some((self.open)(&self.bus_dev).map_err(io_err)?);
        let (d, addr) = (self.driver, self.addr);
        // the card's own state is remembered the first time only, so a reconnect cannot save our colour as if it were the card's
        if self.saved.is_none() {
            self.saved = Some(self.with_bus(move |b| (d.snapshot)(b, addr)).await?);
        }
        self.shown = None;
        self.with_bus(move |b| (d.take_control)(b, addr)).await
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("a graphics card takes RGB pixels".into())) };
        let c = p.first().copied().unwrap_or([0; 3]);
        if self.shown == Some(c) {
            return Ok(());
        }
        let (d, addr) = (self.driver, self.addr);
        self.with_bus(move |b| (d.write_colour)(b, addr, c)).await?;
        self.shown = Some(c);
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(saved) = self.saved.take() {
            let (d, addr) = (self.driver, self.addr);
            let _ = self.with_bus(move |b| (d.restore)(b, addr, &saved)).await;
        }
        *self.bus.lock().unwrap() = None;
    }
}


/// An ENE controller (several LEDs, a strip on the canvas).
pub struct EneDevice {
    info: DeviceInfo,
    open: OpenBus,
    bus_dev: PathBuf,
    addr: u8,
    chip: ene::Info,
    bus: Arc<Mutex<Option<Box<dyn Smbus>>>>,
    /// The chip's "direct" flag at connect, given back on disconnect.
    saved_direct: Option<u8>,
    shown: Option<Vec<[u8; 3]>>,
}

impl EneDevice {
    pub fn new(card: &pci::Card, bus: &pci::Bus, addr: u8, chip: ene::Info, open: OpenBus) -> EneDevice {
        let caps = Capabilities { max_fps: 20.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("gpu:{}:{addr:02x}", card.slot), format!("ENE graphics card lighting ({})", card.slot), "gpu", vec![ChannelDesc::new("lighting", Shape::strip(chip.leds)).caps(caps)]);
        info.model = Some(format!("ENE {} [{}] on {}, address 0x{addr:02X}", chip.version, card.ids(), bus.name));
        info.address = Some(format!("{} address 0x{addr:02X}", bus.dev.display()));
        EneDevice { info, open, bus_dev: bus.dev.clone(), addr, chip, bus: Arc::new(Mutex::new(None)), saved_direct: None, shown: None }
    }

    async fn with_bus<T: Send + 'static>(&self, f: impl FnOnce(&mut dyn Smbus) -> std::io::Result<T> + Send + 'static) -> Result<T> {
        let bus = self.bus.clone();
        tokio::task::spawn_blocking(move || {
            let mut g = bus.lock().unwrap();
            let b = g.as_mut().ok_or_else(|| Error::Disconnected("not connected".into()))?;
            f(b.as_mut()).map_err(io_err)
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))?
    }
}

#[async_trait]
impl Device for EneDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        *self.bus.lock().unwrap() = Some((self.open)(&self.bus_dev).map_err(io_err)?);
        let addr = self.addr;
        if self.saved_direct.is_none() {
            self.saved_direct = Some(self.with_bus(move |b| ene::read_direct(b, addr)).await?);
        }
        self.shown = None;
        self.with_bus(move |b| ene::set_direct(b, addr, 1)).await
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("a graphics card takes RGB pixels".into())) };
        if self.shown.as_ref() == Some(p) {
            return Ok(());
        }
        let (addr, chip, colours) = (self.addr, self.chip.clone(), p.clone());
        self.with_bus(move |b| ene::write_colours(b, addr, &chip, &colours)).await?;
        self.shown = Some(p.clone());
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(direct) = self.saved_direct.take() {
            let addr = self.addr;
            let _ = self.with_bus(move |b| ene::set_direct(b, addr, direct)).await;
        }
        *self.bus.lock().unwrap() = None;
    }
}

/// Every lighting chip found on this machine's graphics cards.
pub struct GpuBackend {
    pub sysfs: PathBuf,
    pub dev_root: PathBuf,
    pub open: OpenBus,
}

impl Default for GpuBackend {
    fn default() -> Self {
        GpuBackend {
            sysfs: PathBuf::from("/sys"),
            dev_root: PathBuf::from("/dev"),
            open: Arc::new(|path| {
                #[cfg(target_os = "linux")]
                {
                    Ok(Box::new(smbus::I2cDev::open(&path.to_string_lossy())?) as Box<dyn Smbus>)
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let _ = path;
                    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "I2C access is Linux only"))
                }
            }),
        }
    }
}

impl GpuBackend {
    /// Finds the chips (blocking: it talks to buses).
    pub fn find(&self) -> Vec<Box<dyn Device>> {
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        for card in pci::scan(&self.sysfs, &self.dev_root) {
            // no driver for this board's vendor: leave the card's buses entirely alone
            let drivers: Vec<&'static Driver> = DRIVERS.iter().filter(|d| d.board_vendors.contains(&card.subsystem_vendor)).collect();
            if drivers.is_empty() {
                continue;
            }
            for bus in card.lighting_buses() {
                let mut dev = match (self.open)(&bus.dev) {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::warn!(card = %card.ids(), bus = %bus.dev.display(), error = %e, "cannot open the card's lighting bus (needs access to /dev/i2c-*: the i2c group or a udev ACL)");
                        continue;
                    }
                };
                'drivers: for driver in drivers.iter().copied() {
                    for &addr in driver.addresses {
                        if matches!((driver.probe)(dev.as_mut(), addr), Ok(true)) {
                            tracing::info!(driver = driver.name, card = %card.ids(), addr, "graphics card lighting found");
                            out.push(Box::new(GpuDevice::new(&card, bus, driver, addr, self.open.clone())));
                            break 'drivers;
                        }
                    }
                }
                // ENE chips (ASUS TUF and Strix cards, including the RX 9070): several LEDs at address 0x67
                if card.subsystem_vendor == pci::ASUS && !out.iter().any(|d| d.info().id.starts_with(&format!("gpu:{}:", card.slot))) {
                    for addr in ene::ADDRESSES {
                        if matches!(ene::probe(dev.as_mut(), addr), Ok(true)) {
                            match ene::identify(dev.as_mut(), addr) {
                                Ok(chip) if chip.leds > 0 => {
                                    tracing::info!(firmware = %chip.version, leds = chip.leds, card = %card.ids(), "ENE graphics card lighting found");
                                    out.push(Box::new(EneDevice::new(&card, bus, addr, chip, self.open.clone())));
                                }
                                Ok(chip) => tracing::warn!(firmware = %chip.version, card = %card.ids(), "an ENE chip with firmware this crate has no register layout for"),
                                Err(e) => tracing::warn!(error = %e, "could not read the ENE chip"),
                            }
                            break;
                        }
                    }
                }
            }
        }
        out
    }
}

#[async_trait]
impl Backend for GpuBackend {
    fn name(&self) -> &'static str {
        "gpu"
    }

    fn platforms(&self) -> rgb::Platforms {
        rgb::Platforms::LINUX
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let me = GpuBackend { sysfs: self.sysfs.clone(), dev_root: self.dev_root.clone(), open: self.open.clone() };
        let found = tokio::task::spawn_blocking(move || me.find()).await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::aura::fake::Chip;
    use super::*;

    fn backend(root: &Path, chip: Chip, opened: Arc<Mutex<Vec<String>>>) -> GpuBackend {
        GpuBackend {
            sysfs: root.to_path_buf(),
            dev_root: PathBuf::from("/dev"),
            open: Arc::new(move |p| {
                opened.lock().unwrap().push(p.to_string_lossy().into_owned());
                Ok(Box::new(chip.clone()) as Box<dyn Smbus>)
            }),
        }
    }

    fn sub(c: [u8; 3]) -> Submission {
        Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![c]) }], at: None }
    }

    #[tokio::test]
    async fn an_asus_card_whose_chip_answers_is_found_driven_and_restored() {
        let root = std::env::temp_dir().join(format!("gpu-find-{}", std::process::id()));
        pci::fake_sysfs(&root, "0000:03:00.0", "0x1002", "0x7550", "0x1043", "0x0614", &[(4, "AMDGPU DM i2c hw bus 0"), (8, "AMDGPU DM i2c OEM bus")]);
        let chip = Chip::aura(0x2A, 4, [10, 20, 30]);
        let opened = Arc::new(Mutex::new(Vec::new()));
        let mut devices = backend(&root, chip.clone(), opened.clone()).discover(Duration::from_secs(1)).await.unwrap();
        assert_eq!(*opened.lock().unwrap(), vec!["/dev/i2c-8".to_string()], "only the OEM bus was opened, never a display channel");
        assert_eq!(devices.len(), 1);
        let d = &mut devices[0];
        assert_eq!(d.info().id, "gpu:0000:03:00.0:2a");
        assert!(d.info().model.as_deref().unwrap().contains("1002:7550 sub 1043:0614"));
        assert!(chip.writes.lock().unwrap().is_empty(), "finding the chip wrote nothing");

        d.connect().await.unwrap();
        d.submit(&sub([255, 0, 0])).await.unwrap();
        d.submit(&sub([255, 0, 0])).await.unwrap();
        assert_eq!(chip.regs.lock().unwrap()[&(0x2A, 0x04)], 255);
        let writes_while_driving = chip.writes.lock().unwrap().len();
        d.disconnect().await;
        let regs = chip.regs.lock().unwrap();
        assert_eq!((regs[&(0x2A, 0x07)], regs[&(0x2A, 0x04)], regs[&(0x2A, 0x05)], regs[&(0x2A, 0x06)]), (4, 10, 20, 30), "spectrum cycle and its colour are back");
        assert!(writes_while_driving > 0);
        assert!(chip.writes.lock().unwrap().iter().all(|w| w.1 != 0x0E), "never the save register");
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn an_asus_card_with_an_ene_chip_is_a_strip_and_gets_its_direct_flag_back() {
        let root = std::env::temp_dir().join(format!("gpu-ene-{}", std::process::id()));
        pci::fake_sysfs(&root, "0000:03:00.0", "0x1002", "0x7550", "0x1043", "0x0614", &[(8, "AMDGPU DM i2c OEM bus")]);
        let chip = ene::fake::Ene::new(0x67, "AUMA0-E6K5-0107", 4);
        let c = chip.clone();
        let backend = GpuBackend { sysfs: root.clone(), dev_root: PathBuf::from("/dev"), open: Arc::new(move |_| Ok(Box::new(c.clone()) as Box<dyn Smbus>)) };
        let mut devices = backend.discover(Duration::from_secs(1)).await.unwrap();
        assert_eq!(devices.len(), 1);
        let d = &mut devices[0];
        assert_eq!(d.info().channels[0].shape, Shape::strip(4));
        assert!(d.info().model.as_deref().unwrap().contains("AUMA0-E6K5-0107"));
        d.connect().await.unwrap();
        d.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[255, 0, 0], [0, 255, 0], [0, 0, 255], [9, 9, 9]]) }], at: None }).await.unwrap();
        assert_eq!(chip.regs.lock().unwrap()[&0x8020], 1);
        let regs = chip.regs.lock().unwrap().clone();
        assert_eq!([regs[&0x8100], regs[&0x8101], regs[&0x8102]], [255, 0, 0], "LED 0 red: red, blue, green order");
        assert_eq!([regs[&0x8103], regs[&0x8104], regs[&0x8105]], [0, 0, 255], "LED 1 green is stored as red 0, blue 0, green 255");
        d.disconnect().await;
        assert_eq!(chip.regs.lock().unwrap()[&0x8020], 0, "the direct flag is back where it was");
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn cards_from_other_board_vendors_and_chips_that_do_not_answer_are_left_alone() {
        let root = std::env::temp_dir().join(format!("gpu-skip-{}", std::process::id()));
        pci::fake_sysfs(&root, "0000:03:00.0", "0x1002", "0x7550", "0x1462", "0x1234", &[(8, "AMDGPU DM i2c OEM bus")]); // an MSI board
        pci::fake_sysfs(&root, "0000:04:00.0", "0x1002", "0x7550", "0x1043", "0x0614", &[(9, "AMDGPU DM i2c OEM bus")]); // ASUS, but nothing answers
        let chip = Chip { present: vec![], ..Default::default() };
        let opened = Arc::new(Mutex::new(Vec::new()));
        assert!(backend(&root, chip.clone(), opened.clone()).discover(Duration::from_secs(1)).await.unwrap().is_empty());
        assert_eq!(*opened.lock().unwrap(), vec!["/dev/i2c-9".to_string()], "the MSI card's bus is not even opened: no driver covers it");
        assert!(chip.writes.lock().unwrap().is_empty());
        std::fs::remove_dir_all(&root).ok();
    }
}
