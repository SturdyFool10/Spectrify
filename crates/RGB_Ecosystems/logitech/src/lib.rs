//! Logitech G keyboards, mice and headsets through the Logitech LED Illumination SDK (`LogitechLedEnginesWrapper.dll`, installed with
//! G HUB or Logitech Gaming Software; Windows).
//!
//! The SDK has two ways to light things, and each is a channel here:
//! * **`keys`**: a 21 x 6 bitmap for per-key keyboards (`LogiLedSetLightingFromBitmap`, BGRA bytes);
//! * **`devices`**: one colour for everything else (`LogiLedSetLighting`, percentages), which also colours the keyboard when it has no
//!   per-key support.
//!
//! The SDK saves the lighting before it takes over and restores it on shutdown, so quitting gives the devices their own colours back.
//! There is no Logitech lighting SDK for Linux or macOS.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const BITMAP_WIDTH: usize = 21;
pub const BITMAP_HEIGHT: usize = 6;
pub const BYTES_PER_PIXEL: usize = 4;
pub const BITMAP_SIZE: usize = BITMAP_WIDTH * BITMAP_HEIGHT * BYTES_PER_PIXEL;

/// `LOGI_DEVICETYPE_*` bit flags for `LogiLedSetTargetDevice`.
pub const DEVICETYPE_MONOCHROME: i32 = 1;
pub const DEVICETYPE_RGB: i32 = 2;
pub const DEVICETYPE_PERKEY_RGB: i32 = 4;

/// The SDK's functions.
pub trait LedSdk: Send {
    fn init(&mut self) -> bool;
    fn set_target_device(&mut self, device_types: i32) -> bool;
    fn save_lighting(&mut self) -> bool;
    fn restore_lighting(&mut self) -> bool;
    /// Colour for all devices, in percent (0-100).
    fn set_lighting(&mut self, r: i32, g: i32, b: i32) -> bool;
    fn set_lighting_from_bitmap(&mut self, bitmap: &[u8; BITMAP_SIZE]) -> bool;
    fn shutdown(&mut self);
}

/// The 504-byte BGRA bitmap for a 21 x 6 frame of RGB pixels (row-major).
pub fn bitmap(pixels: &[[u8; 3]]) -> [u8; BITMAP_SIZE] {
    let mut b = [0u8; BITMAP_SIZE];
    for (i, c) in pixels.iter().take(BITMAP_WIDTH * BITMAP_HEIGHT).enumerate() {
        b[i * BYTES_PER_PIXEL..i * BYTES_PER_PIXEL + 4].copy_from_slice(&[c[2], c[1], c[0], 255]);
    }
    b
}

/// A colour channel as the SDK's percentage.
pub fn percent(v: u8) -> i32 {
    (v as f32 / 255.0 * 100.0).round() as i32
}

pub type Opener = Box<dyn Fn() -> Result<Box<dyn LedSdk>> + Send + Sync>;

pub struct LogitechDevice {
    info: DeviceInfo,
    open: Opener,
    sdk: Option<Box<dyn LedSdk>>,
}

impl LogitechDevice {
    pub fn new(open: Opener) -> LogitechDevice {
        let caps = Capabilities { max_fps: 30.0, ..Default::default() };
        let channels = vec![ChannelDesc::new("keys", Shape::matrix(BITMAP_WIDTH, BITMAP_HEIGHT)).caps(caps.clone()), ChannelDesc::new("devices", Shape::Single).caps(caps)];
        let mut info = DeviceInfo::new("logitech:sdk", "Logitech G devices", "logitech", channels);
        info.model = Some("Logitech LED SDK".into());
        LogitechDevice { info, open, sdk: None }
    }
}

#[async_trait]
impl Device for LogitechDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let mut sdk = (self.open)()?;
        if !sdk.init() {
            return Err(Error::Disconnected("the Logitech LED SDK did not start (is G HUB running?)".into()));
        }
        sdk.save_lighting();
        self.sdk = Some(sdk);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let sdk = self.sdk.as_mut().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        for ChannelFrame { channel, pixels } in &s.frames {
            let Pixels::Rgb(p) = pixels else { return Err(Error::Protocol("Logitech devices take RGB pixels".into())) };
            let ok = if *channel == 0 {
                sdk.set_target_device(DEVICETYPE_PERKEY_RGB);
                sdk.set_lighting_from_bitmap(&bitmap(p))
            } else {
                let c = p.first().copied().unwrap_or([0; 3]);
                sdk.set_target_device(DEVICETYPE_MONOCHROME | DEVICETYPE_RGB);
                sdk.set_lighting(percent(c[0]), percent(c[1]), percent(c[2]))
            };
            if !ok {
                return Err(Error::Disconnected("the Logitech LED SDK refused the frame".into()));
            }
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(mut sdk) = self.sdk.take() {
            sdk.restore_lighting();
            sdk.shutdown();
        }
    }
}

#[cfg(windows)]
mod real {
    use super::*;
    use libloading::{Library, Symbol};
    use std::ffi::c_int;

    const NAMES: [&str; 2] = ["LogitechLedEnginesWrapper.dll", "LogitechLEDLib.dll"];

    pub struct Sdk(Library);

    impl Sdk {
        pub fn load() -> Result<Sdk> {
            for n in NAMES {
                // SAFETY: loading Logitech's own SDK library, whose initialisers only set up its state
                if let Ok(l) = unsafe { Library::new(n) } {
                    return Ok(Sdk(l));
                }
            }
            Err(Error::Disconnected("the Logitech LED SDK (LogitechLedEnginesWrapper.dll) is not installed".into()))
        }

        fn call<T>(&self, name: &[u8], f: impl FnOnce(Symbol<'_, unsafe extern "C" fn() -> T>) -> T) -> Option<T> {
            // SAFETY: the symbol has the signature the SDK header documents
            unsafe { self.0.get::<unsafe extern "C" fn() -> T>(name).ok().map(f) }
        }
    }

    impl LedSdk for Sdk {
        fn init(&mut self) -> bool {
            self.call(b"LogiLedInit\0", |f| unsafe { f() }).unwrap_or(false)
        }
        fn set_target_device(&mut self, t: i32) -> bool {
            unsafe { self.0.get::<unsafe extern "C" fn(c_int) -> bool>(b"LogiLedSetTargetDevice\0").map(|f| f(t)).unwrap_or(false) }
        }
        fn save_lighting(&mut self) -> bool {
            self.call(b"LogiLedSaveCurrentLighting\0", |f| unsafe { f() }).unwrap_or(false)
        }
        fn restore_lighting(&mut self) -> bool {
            self.call(b"LogiLedRestoreLighting\0", |f| unsafe { f() }).unwrap_or(false)
        }
        fn set_lighting(&mut self, r: i32, g: i32, b: i32) -> bool {
            unsafe { self.0.get::<unsafe extern "C" fn(c_int, c_int, c_int) -> bool>(b"LogiLedSetLighting\0").map(|f| f(r, g, b)).unwrap_or(false) }
        }
        fn set_lighting_from_bitmap(&mut self, bm: &[u8; BITMAP_SIZE]) -> bool {
            unsafe { self.0.get::<unsafe extern "C" fn(*const u8) -> bool>(b"LogiLedSetLightingFromBitmap\0").map(|f| f(bm.as_ptr())).unwrap_or(false) }
        }
        fn shutdown(&mut self) {
            let _: Option<()> = self.call(b"LogiLedShutdown\0", |f| unsafe { f() });
        }
    }
}

/// Finds the SDK on this machine (Windows with G HUB), and offers the devices when it loads.
#[derive(Default)]
pub struct LogitechBackend;

#[async_trait]
impl Backend for LogitechBackend {
    fn name(&self) -> &'static str {
        "logitech"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        #[cfg(windows)]
        {
            if real::Sdk::load().is_ok() {
                return Ok(vec![Box::new(LogitechDevice::new(Box::new(|| Ok(Box::new(real::Sdk::load()?) as Box<dyn LedSdk>))))]);
            }
        }
        Ok(Vec::new())
    }
}

#[derive(Default, Clone)]
pub struct Recording(pub Arc<Mutex<Vec<String>>>);

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(Recording, bool);

    impl LedSdk for Fake {
        fn init(&mut self) -> bool {
            self.0 .0.lock().unwrap().push("init".into());
            self.1
        }
        fn set_target_device(&mut self, t: i32) -> bool {
            self.0 .0.lock().unwrap().push(format!("target {t}"));
            true
        }
        fn save_lighting(&mut self) -> bool {
            self.0 .0.lock().unwrap().push("save".into());
            true
        }
        fn restore_lighting(&mut self) -> bool {
            self.0 .0.lock().unwrap().push("restore".into());
            true
        }
        fn set_lighting(&mut self, r: i32, g: i32, b: i32) -> bool {
            self.0 .0.lock().unwrap().push(format!("lighting {r} {g} {b}"));
            true
        }
        fn set_lighting_from_bitmap(&mut self, bm: &[u8; BITMAP_SIZE]) -> bool {
            self.0 .0.lock().unwrap().push(format!("bitmap {:?} {:?}", &bm[..4], &bm[BITMAP_SIZE - 4..]));
            true
        }
        fn shutdown(&mut self) {
            self.0 .0.lock().unwrap().push("shutdown".into());
        }
    }

    #[test]
    fn the_bitmap_is_bgra_row_major() {
        let mut px = vec![[0u8; 3]; 126];
        px[0] = [1, 2, 3];
        px[125] = [10, 20, 30];
        let b = bitmap(&px);
        assert_eq!((b.len(), b[..4].to_vec(), b[500..].to_vec()), (504, vec![3, 2, 1, 255], vec![30, 20, 10, 255]));
        assert_eq!((percent(255), percent(0), percent(128)), (100, 0, 50));
    }

    #[tokio::test]
    async fn saves_and_restores_the_users_lighting_and_picks_the_target_per_channel() {
        let rec = Recording::default();
        let r = rec.clone();
        let mut dev = LogitechDevice::new(Box::new(move || Ok(Box::new(Fake(r.clone(), true)) as Box<dyn LedSdk>)));
        dev.connect().await.unwrap();
        let sub = |channel, p| Submission { frames: vec![ChannelFrame { channel, pixels: Pixels::Rgb(p) }], at: None };
        let mut keys = vec![[0u8; 3]; 126];
        keys[0] = [255, 0, 0];
        dev.submit(&sub(0, keys)).await.unwrap();
        dev.submit(&sub(1, vec![[255, 128, 0]])).await.unwrap();
        dev.disconnect().await;
        let log = rec.0.lock().unwrap().clone();
        assert_eq!(log, vec!["init", "save", "target 4", "bitmap [0, 0, 255, 255] [0, 0, 0, 255]", "target 3", "lighting 100 50 0", "restore", "shutdown"]);
    }

    #[tokio::test]
    async fn an_sdk_that_will_not_start_is_a_retryable_disconnect() {
        let mut dev = LogitechDevice::new(Box::new(|| Ok(Box::new(Fake(Recording::default(), false)) as Box<dyn LedSdk>)));
        assert!(matches!(dev.connect().await, Err(Error::Disconnected(_))));
    }
}
