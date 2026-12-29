//! Corsair keyboards, mice, headsets, fans and memory.
//!
//! * **Windows and macOS: the iCUE SDK** (iCUE must be running). Every device the SDK lists is a point cloud: the SDK reports where each LED
//!   sits, and that placement becomes the LED's place on the canvas. Colours are set per LED by id.
//! * **Linux: ckb-next**. Its daemon exposes each device as a directory of command pipes (`/dev/input/ckbN/`), and `rgb RRGGBB` on the `cmd`
//!   pipe lights the whole device; on a keyboard `rgb esc:ff0000 w:00ff00 ...` colours single keys, using the daemon's own key names, so a
//!   keyboard is a point cloud laid out as a full-size ANSI board. `active` takes the device from its stored profile and `idle` gives it back.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::path::{Path, PathBuf};
use std::time::Duration;

// ---------------------------------------------------------------- iCUE

/// One Corsair device as the SDK describes it: LED ids with positions in the device's own coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct IcueDevice {
    pub id: String,
    pub model: String,
    pub serial: String,
    pub leds: Vec<(u32, [f64; 2])>,
}

/// The iCUE SDK, so the device logic is testable without iCUE.
pub trait Icue: Send + Sync {
    fn devices(&self) -> Result<Vec<IcueDevice>>;
    fn set_colors(&self, device: &str, colors: &[(u32, [u8; 3])]) -> Result<()>;
    fn release(&self, device: &str);
}

/// Positions scaled into the unit square, y growing downward (the canvas's direction), in LED order.
pub fn unit_positions(leds: &[(u32, [f64; 2])]) -> Vec<[f32; 3]> {
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for (_, p) in leds {
        for a in 0..2 {
            lo[a] = lo[a].min(p[a]);
            hi[a] = hi[a].max(p[a]);
        }
    }
    let unit = |v: f64, a: usize| if hi[a] > lo[a] { ((v - lo[a]) / (hi[a] - lo[a])) as f32 } else { 0.5 };
    // iCUE's y grows upward
    leds.iter().map(|(_, p)| [unit(p[0], 0), 1.0 - unit(p[1], 1), 0.5]).collect()
}

pub struct IcueFixture {
    sdk: std::sync::Arc<dyn Icue>,
    dev: IcueDevice,
    info: DeviceInfo,
}

impl IcueFixture {
    pub fn new(sdk: std::sync::Arc<dyn Icue>, dev: IcueDevice) -> IcueFixture {
        let shape = if dev.leds.is_empty() { Shape::Single } else { Shape::Points(unit_positions(&dev.leds)) };
        let caps = Capabilities { max_fps: 30.0, ..Default::default() };
        let mut info = DeviceInfo::new(format!("corsair:{}", if dev.serial.is_empty() { &dev.id } else { &dev.serial }), dev.model.clone(), "corsair", vec![ChannelDesc::new("leds", shape).caps(caps)]);
        info.model = Some("iCUE SDK".into());
        IcueFixture { sdk, dev, info }
    }
}

#[async_trait]
impl Device for IcueFixture {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("Corsair devices take RGB pixels".into())) };
        let colors: Vec<(u32, [u8; 3])> = self.dev.leds.iter().zip(p.iter()).map(|((id, _), c)| (*id, *c)).collect();
        let (sdk, id) = (self.sdk.clone(), self.dev.id.clone());
        tokio::task::spawn_blocking(move || sdk.set_colors(&id, &colors)).await.map_err(|e| Error::Other(e.to_string()))?
    }

    async fn disconnect(&mut self) {
        let (sdk, id) = (self.sdk.clone(), self.dev.id.clone());
        let _ = tokio::task::spawn_blocking(move || sdk.release(&id)).await;
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod real {
    use super::*;
    use cue_sdk::{AccessLevel, DeviceId, DeviceType, LedColor, Session};
    use std::collections::HashMap;
    use std::sync::Mutex;

    pub struct Sdk {
        session: Session,
        ids: Mutex<HashMap<String, DeviceId>>,
    }

    impl Sdk {
        pub fn connect() -> Result<Sdk> {
            let session = Session::connect().map_err(|e| Error::Disconnected(format!("iCUE: {e}")))?;
            session.wait_for_connection(Duration::from_secs(3)).map_err(|e| Error::Disconnected(format!("iCUE is not running or refused the connection: {e}")))?;
            Ok(Sdk { session, ids: Mutex::new(HashMap::new()) })
        }
    }

    impl Icue for Sdk {
        fn devices(&self) -> Result<Vec<IcueDevice>> {
            let list = self.session.get_devices(DeviceType::ALL).map_err(|e| Error::Protocol(e.to_string()))?;
            let mut out = Vec::new();
            for d in list {
                let leds = self.session.get_led_positions(&d.id).map_err(|e| Error::Protocol(e.to_string()))?.into_iter().map(|p| (p.id, [p.cx, p.cy])).collect();
                let key = d.serial.clone();
                self.ids.lock().unwrap().insert(key.clone(), d.id);
                out.push(IcueDevice { id: key, model: d.model, serial: d.serial, leds });
            }
            Ok(out)
        }

        fn set_colors(&self, device: &str, colors: &[(u32, [u8; 3])]) -> Result<()> {
            let ids = self.ids.lock().unwrap();
            let id = ids.get(device).ok_or_else(|| Error::Disconnected(format!("{device} is gone")))?;
            let leds: Vec<LedColor> = colors.iter().map(|&(l, c)| LedColor::rgb(l, c[0], c[1], c[2])).collect();
            self.session.set_led_colors(id, &leds).map_err(|e| Error::Disconnected(e.to_string()))
        }

        fn release(&self, device: &str) {
            if let Some(id) = self.ids.lock().unwrap().get(device) {
                let _ = self.session.release_control(id);
            }
        }
    }

    pub fn open() -> Result<std::sync::Arc<dyn Icue>> {
        let _ = AccessLevel::Shared;
        Ok(std::sync::Arc::new(Sdk::connect()?))
    }
}


// ---------------------------------------------------------- keyboard layout

/// A full-size ANSI keyboard as `(ckb-next key name, x, y, width)` in key units (a letter key is 1 wide); the names are the ones the daemon's
/// keymap uses. Only the keys a keyboard really has take effect, so smaller boards simply ignore the rest.
const ANSI: &[(&str, f32, f32, f32)] = &[
    ("esc", 0.0, 0.0, 1.0), ("f1", 2.0, 0.0, 1.0), ("f2", 3.0, 0.0, 1.0), ("f3", 4.0, 0.0, 1.0), ("f4", 5.0, 0.0, 1.0), ("f5", 6.5, 0.0, 1.0), ("f6", 7.5, 0.0, 1.0), ("f7", 8.5, 0.0, 1.0), ("f8", 9.5, 0.0, 1.0),
    ("f9", 11.0, 0.0, 1.0), ("f10", 12.0, 0.0, 1.0), ("f11", 13.0, 0.0, 1.0), ("f12", 14.0, 0.0, 1.0), ("prtscn", 15.25, 0.0, 1.0), ("scroll", 16.25, 0.0, 1.0), ("pause", 17.25, 0.0, 1.0),
    ("grave", 0.0, 1.25, 1.0), ("1", 1.0, 1.25, 1.0), ("2", 2.0, 1.25, 1.0), ("3", 3.0, 1.25, 1.0), ("4", 4.0, 1.25, 1.0), ("5", 5.0, 1.25, 1.0), ("6", 6.0, 1.25, 1.0), ("7", 7.0, 1.25, 1.0), ("8", 8.0, 1.25, 1.0),
    ("9", 9.0, 1.25, 1.0), ("0", 10.0, 1.25, 1.0), ("minus", 11.0, 1.25, 1.0), ("equal", 12.0, 1.25, 1.0), ("bspace", 13.0, 1.25, 2.0), ("ins", 15.25, 1.25, 1.0), ("home", 16.25, 1.25, 1.0), ("pgup", 17.25, 1.25, 1.0),
    ("numlock", 18.5, 1.25, 1.0), ("numslash", 19.5, 1.25, 1.0), ("numstar", 20.5, 1.25, 1.0), ("numminus", 21.5, 1.25, 1.0),
    ("tab", 0.0, 2.25, 1.5), ("q", 1.5, 2.25, 1.0), ("w", 2.5, 2.25, 1.0), ("e", 3.5, 2.25, 1.0), ("r", 4.5, 2.25, 1.0), ("t", 5.5, 2.25, 1.0), ("y", 6.5, 2.25, 1.0), ("u", 7.5, 2.25, 1.0), ("i", 8.5, 2.25, 1.0),
    ("o", 9.5, 2.25, 1.0), ("p", 10.5, 2.25, 1.0), ("lbrace", 11.5, 2.25, 1.0), ("rbrace", 12.5, 2.25, 1.0), ("bslash", 13.5, 2.25, 1.5), ("del", 15.25, 2.25, 1.0), ("end", 16.25, 2.25, 1.0), ("pgdn", 17.25, 2.25, 1.0),
    ("num7", 18.5, 2.25, 1.0), ("num8", 19.5, 2.25, 1.0), ("num9", 20.5, 2.25, 1.0), ("numplus", 21.5, 2.25, 1.0),
    ("caps", 0.0, 3.25, 1.75), ("a", 1.75, 3.25, 1.0), ("s", 2.75, 3.25, 1.0), ("d", 3.75, 3.25, 1.0), ("f", 4.75, 3.25, 1.0), ("g", 5.75, 3.25, 1.0), ("h", 6.75, 3.25, 1.0), ("j", 7.75, 3.25, 1.0), ("k", 8.75, 3.25, 1.0),
    ("l", 9.75, 3.25, 1.0), ("colon", 10.75, 3.25, 1.0), ("quote", 11.75, 3.25, 1.0), ("enter", 12.75, 3.25, 2.25), ("num4", 18.5, 3.25, 1.0), ("num5", 19.5, 3.25, 1.0), ("num6", 20.5, 3.25, 1.0),
    ("lshift", 0.0, 4.25, 2.25), ("z", 2.25, 4.25, 1.0), ("x", 3.25, 4.25, 1.0), ("c", 4.25, 4.25, 1.0), ("v", 5.25, 4.25, 1.0), ("b", 6.25, 4.25, 1.0), ("n", 7.25, 4.25, 1.0), ("m", 8.25, 4.25, 1.0),
    ("comma", 9.25, 4.25, 1.0), ("dot", 10.25, 4.25, 1.0), ("slash", 11.25, 4.25, 1.0), ("rshift", 12.25, 4.25, 2.75), ("up", 16.25, 4.25, 1.0), ("num1", 18.5, 4.25, 1.0), ("num2", 19.5, 4.25, 1.0), ("num3", 20.5, 4.25, 1.0), ("numenter", 21.5, 3.75, 1.0),
    ("lctrl", 0.0, 5.25, 1.25), ("lwin", 1.25, 5.25, 1.25), ("lalt", 2.5, 5.25, 1.25), ("space", 3.75, 5.25, 6.25), ("ralt", 10.0, 5.25, 1.25), ("rwin", 11.25, 5.25, 1.25), ("rmenu", 12.5, 5.25, 1.25), ("rctrl", 13.75, 5.25, 1.25),
    ("left", 15.25, 5.25, 1.0), ("down", 16.25, 5.25, 1.0), ("right", 17.25, 5.25, 1.0), ("num0", 18.5, 5.25, 2.0), ("numdot", 20.5, 5.25, 1.0),
];

/// Key centres scaled into the unit square (y down).
pub fn keyboard_points() -> Vec<[f32; 3]> {
    let (w, h) = (22.5f32, 6.25f32);
    ANSI.iter().map(|&(_, x, y, kw)| [((x + kw / 2.0) / w).clamp(0.0, 1.0), ((y + 0.5) / h).clamp(0.0, 1.0), 0.5]).collect()
}

/// Whether a ckb-next model name is a keyboard (the others are mice, mouse mats and headset stands: one colour, or a few zones).
pub fn is_keyboard(model: &str) -> bool {
    let m = model.to_lowercase();
    m.contains("keyboard") || m.contains("strafe") || m.split_whitespace().any(|w| w.len() >= 2 && w.starts_with('k') && w[1..].chars().all(|c| c.is_ascii_digit()))
}

/// The one `rgb` line that sets every key in `keys` that differs from `shown` (key name, `RRGGBB`), or `None` when nothing changed.
pub fn rgb_line(pixels: &[[u8; 3]], shown: &mut [Option<[u8; 3]>]) -> Option<String> {
    let parts: Vec<String> = ANSI
        .iter()
        .zip(pixels)
        .zip(shown.iter_mut())
        .filter(|((_, c), s)| **s != Some(**c))
        .map(|(((name, ..), c), s)| {
            *s = Some(*c);
            format!("{name}:{:02x}{:02x}{:02x}", c[0], c[1], c[2])
        })
        .collect();
    (!parts.is_empty()).then(|| format!("rgb {}", parts.join(" ")))
}

// ------------------------------------------------------------- ckb-next

/// A ckb-next device directory (`/dev/input/ckbN`).
#[derive(Clone, Debug, PartialEq)]
pub struct CkbDevice {
    pub dir: PathBuf,
    pub model: String,
    pub serial: String,
}

/// The devices the ckb-next daemon exposes under `root` (`/dev/input`).
pub fn ckb_devices(root: &Path) -> Vec<CkbDevice> {
    let Ok(rd) = std::fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<CkbDevice> = rd
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("ckb") && e.path().join("cmd").exists())
        .map(|e| {
            let read = |f: &str| std::fs::read_to_string(e.path().join(f)).map(|s| s.trim().to_string()).unwrap_or_default();
            CkbDevice { model: read("model"), serial: read("serial"), dir: e.path() }
        })
        .collect();
    out.sort_by(|a, b| a.dir.cmp(&b.dir));
    out
}

pub struct CkbFixture {
    dev: CkbDevice,
    info: DeviceInfo,
    shown: Option<[u8; 3]>,
    /// Per-key state of a keyboard.
    keys: Option<Vec<Option<[u8; 3]>>>,
}

impl CkbFixture {
    pub fn new(dev: CkbDevice) -> CkbFixture {
        let caps = Capabilities { max_fps: 20.0, ..Default::default() };
        let keyboard = is_keyboard(&dev.model);
        let shape = if keyboard { Shape::Points(keyboard_points()) } else { Shape::Single };
        let mut info = DeviceInfo::new(format!("corsair:{}", if dev.serial.is_empty() { dev.dir.to_string_lossy().into_owned() } else { dev.serial.clone() }), if dev.model.is_empty() { "Corsair device".to_string() } else { dev.model.clone() }, "corsair", vec![ChannelDesc::new("lighting", shape).caps(caps)]);
        info.model = Some("ckb-next".into());
        CkbFixture { keys: keyboard.then(|| vec![None; ANSI.len()]), dev, info, shown: None }
    }

    async fn command(&self, line: String) -> Result<()> {
        let path = self.dev.dir.join("cmd");
        tokio::task::spawn_blocking(move || {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().append(true).open(&path).map_err(|e| Error::Disconnected(format!("{}: {e}", path.display())))?;
            writeln!(f, "{line}").map_err(|e| Error::Disconnected(e.to_string()))
        })
        .await
        .map_err(|e| Error::Other(e.to_string()))?
    }
}

#[async_trait]
impl Device for CkbFixture {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        self.shown = None;
        if let Some(k) = &mut self.keys {
            k.iter_mut().for_each(|s| *s = None);
        }
        self.command("active".into()).await
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("Corsair devices take RGB pixels".into())) };
        if let Some(keys) = &mut self.keys {
            let mut shown = keys.clone();
            return match rgb_line(p, &mut shown) {
                Some(line) => {
                    self.command(line).await?;
                    *self.keys.as_mut().unwrap() = shown;
                    Ok(())
                }
                None => Ok(()),
            };
        }
        let c = p.first().copied().unwrap_or([0; 3]);
        if self.shown == Some(c) {
            return Ok(());
        }
        self.command(format!("rgb {:02x}{:02x}{:02x}", c[0], c[1], c[2])).await?;
        self.shown = Some(c);
        Ok(())
    }

    async fn disconnect(&mut self) {
        let _ = self.command("idle".into()).await;
    }
}

// -------------------------------------------------------------- backend

pub struct CorsairBackend {
    /// Where ckb-next's device directories are (Linux).
    pub ckb_root: PathBuf,
    /// A prepared SDK, mostly for tests; the real iCUE SDK is connected when `None` (Windows and macOS).
    pub sdk: Option<std::sync::Arc<dyn Icue>>,
}

impl Default for CorsairBackend {
    fn default() -> Self {
        CorsairBackend { ckb_root: PathBuf::from("/dev/input"), sdk: None }
    }
}

#[async_trait]
impl Backend for CorsairBackend {
    fn name(&self) -> &'static str {
        "corsair"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        let sdk = match &self.sdk {
            Some(s) => Some(s.clone()),
            #[cfg(any(windows, target_os = "macos"))]
            None => tokio::task::spawn_blocking(real::open).await.ok().and_then(|r| r.map_err(|e| tracing::debug!(error = %e, "iCUE not available")).ok()),
            #[cfg(not(any(windows, target_os = "macos")))]
            None => None,
        };
        if let Some(sdk) = sdk {
            let s = sdk.clone();
            match tokio::task::spawn_blocking(move || s.devices()).await {
                Ok(Ok(list)) => out.extend(list.into_iter().map(|d| Box::new(IcueFixture::new(sdk.clone(), d)) as Box<dyn Device>)),
                Ok(Err(e)) => tracing::warn!(error = %e, "iCUE devices could not be listed"),
                Err(_) => {}
            }
        }
        let root = self.ckb_root.clone();
        let found = tokio::task::spawn_blocking(move || ckb_devices(&root)).await.unwrap_or_default();
        out.extend(found.into_iter().map(|d| Box::new(CkbFixture::new(d)) as Box<dyn Device>));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn sub(p: Vec<[u8; 3]>) -> Submission {
        Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(p) }], at: None }
    }

    #[derive(Default)]
    struct FakeSdk {
        sets: Mutex<Vec<(String, Vec<(u32, [u8; 3])>)>>,
        released: Mutex<Vec<String>>,
    }

    impl Icue for FakeSdk {
        fn devices(&self) -> Result<Vec<IcueDevice>> {
            Ok(vec![IcueDevice { id: "dev-1".into(), model: "K70 RGB".into(), serial: "SN123".into(), leds: vec![(10, [0.0, 0.0]), (11, [100.0, 0.0]), (12, [100.0, 50.0])] }])
        }
        fn set_colors(&self, device: &str, colors: &[(u32, [u8; 3])]) -> Result<()> {
            self.sets.lock().unwrap().push((device.into(), colors.to_vec()));
            Ok(())
        }
        fn release(&self, device: &str) {
            self.released.lock().unwrap().push(device.into());
        }
    }

    #[test]
    fn led_positions_become_the_unit_square_with_y_flipped() {
        let p = unit_positions(&[(1, [0.0, 0.0]), (2, [100.0, 50.0])]);
        assert_eq!(p, vec![[0.0, 1.0, 0.5], [1.0, 0.0, 0.5]]);
    }

    #[tokio::test]
    async fn icue_devices_are_point_clouds_addressed_by_led_id() {
        let sdk = Arc::new(FakeSdk::default());
        let backend = CorsairBackend { ckb_root: PathBuf::from("/nonexistent"), sdk: Some(sdk.clone()) };
        let mut devices = backend.discover(Duration::from_secs(1)).await.unwrap();
        assert_eq!(devices.len(), 1);
        let dev = &mut devices[0];
        assert_eq!((dev.info().id.as_str(), dev.info().name.as_str()), ("corsair:SN123", "K70 RGB"));
        assert!(matches!(&dev.info().channels[0].shape, Shape::Points(p) if p.len() == 3));
        dev.submit(&sub(vec![[1, 2, 3], [4, 5, 6], [7, 8, 9]])).await.unwrap();
        dev.disconnect().await;
        assert_eq!(sdk.sets.lock().unwrap()[0], ("dev-1".to_string(), vec![(10, [1, 2, 3]), (11, [4, 5, 6]), (12, [7, 8, 9])]));
        assert_eq!(*sdk.released.lock().unwrap(), vec!["dev-1".to_string()]);
    }

    #[tokio::test]
    async fn ckb_next_devices_take_active_rgb_and_idle() {
        let root = std::env::temp_dir().join(format!("ckb-test-{}", std::process::id()));
        let dev = root.join("ckb1");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("cmd"), "").unwrap();
        std::fs::write(dev.join("model"), "Corsair Scimitar PRO RGB\n").unwrap();
        std::fs::write(dev.join("serial"), "ABC\n").unwrap();
        std::fs::create_dir_all(root.join("event3")).unwrap(); // not a ckb device
        let backend = CorsairBackend { ckb_root: root.clone(), sdk: None };
        let mut devices = backend.discover(Duration::from_secs(1)).await.unwrap();
        assert_eq!(devices.len(), 1);
        let d = &mut devices[0];
        assert_eq!((d.info().id.as_str(), d.info().name.as_str()), ("corsair:ABC", "Corsair Scimitar PRO RGB"));
        d.connect().await.unwrap();
        d.submit(&sub(vec![[255, 128, 0]])).await.unwrap();
        d.submit(&sub(vec![[255, 128, 0]])).await.unwrap();
        d.disconnect().await;
        // a real pipe is read line by line; here the file shows everything that was written to it
        assert_eq!(std::fs::read_to_string(dev.join("cmd")).unwrap(), "active\nrgb ff8000\nidle\n");
        std::fs::remove_dir_all(&root).ok();
    }

    /// Every key name in the daemon's `keymap.c` (the table the layout's names were checked against).
    const DAEMON_KEYS: &str = "esc f1 f2 f3 f4 f5 f6 f7 f8 f9 f10 f11 grave 1 2 3 4 5 6 7 8 9 0 minus tab q w e r t y u i o p lbrace caps a s d f g h j k l colon quote lshift bslash_iso z x c v b n m comma dot slash lctrl lwin lalt hanja space hangul katahira ralt rwin rmenu profswitch light f12 prtscn scroll pause ins home pgup rbrace bslash hash enter ro equal yen bspace del end pgdn rshift rctrl up left down right lock mute stop prev play next numlock numslash numstar numminus numplus numenter num7 num8 num9 num4 num5 num6 num1 num2 num3 num0 numdot g1 g2 g3 g4 g5 g6 g7 g8 g9 g10 volup voldn mr m1 m2 m3 g11 g12 g13 g14 g15 g16 g17 g18 muhenkan henkan fn topbar1 topbar2 topbar3 topbar4 topbar5 topbar6 topbar7 topbar8 topbar9 topbar10 topbar11 topbar12 topbar13 topbar14 topbar15 topbar16 topbar17 topbar18 topbar19 lsidel rsidel logo lightup lightdn eject power f13 f14 f15 f16 f17 f18 f19 f20 f21 f22 f23 f24 zone1 zone2 zone3 zone4 zone5 zone6 zone7 zone8 zone9 zone10 zone11 zone12 zone13 zone14 zone15 mouse1 mouse2 mouse3 mouse4 mouse5 dpiup dpidn sniper thumb1 thumb2 thumb3 thumb4 thumb5 thumb6 thumb7 thumb8 thumb9 thumb10 thumb11 thumb12 profdn wheelup wheeldn mouse6 mouse7 mouse8 wheellf wheelrg front back dpi wheel thumb side dpi0 dpi1 dpi2 dpi3 dpi4 dpi5";

    #[test]
    fn the_layout_only_uses_names_the_daemon_knows() {
        let known: std::collections::HashSet<&str> = DAEMON_KEYS.split(' ').collect();
        assert_eq!(known.len(), 239);
        let bad: Vec<_> = ANSI.iter().filter(|k| !known.contains(k.0)).collect();
        assert!(bad.is_empty(), "unknown key names: {bad:?}");
        let mut seen = std::collections::HashSet::new();
        assert!(ANSI.iter().all(|k| seen.insert(k.0)), "a key listed twice");
        assert_eq!(ANSI.len(), 104, "a full-size ANSI board");
        let p = keyboard_points();
        assert!(p.iter().all(|q| (0.0..=1.0).contains(&q[0]) && (0.0..=1.0).contains(&q[1])));
    }

    #[test]
    fn keyboards_are_recognised_by_model_name() {
        assert!(is_keyboard("Corsair K95 RGB PLATINUM") && is_keyboard("Corsair K70 LUX") && is_keyboard("Corsair STRAFE RGB") && is_keyboard("Corsair Gaming Keyboard"));
        assert!(!is_keyboard("Corsair Scimitar PRO RGB") && !is_keyboard("Corsair MM800 RGB POLARIS") && !is_keyboard("Corsair HS70 Headset") && !is_keyboard("Corsair KATAR"));
    }

    #[test]
    fn the_rgb_line_names_only_keys_that_changed() {
        let mut shown = vec![None; ANSI.len()];
        let mut px = vec![[0u8; 3]; ANSI.len()];
        px[0] = [255, 0, 0];
        let line = rgb_line(&px, &mut shown).unwrap();
        assert!(line.starts_with("rgb esc:ff0000 f1:000000 "), "{line}");
        assert_eq!(line.split(' ').count(), 1 + ANSI.len());
        assert!(rgb_line(&px, &mut shown).is_none(), "nothing changed, nothing sent");
        px[1] = [0, 0, 255];
        assert_eq!(rgb_line(&px, &mut shown).unwrap(), "rgb f1:0000ff");
    }

    #[tokio::test]
    async fn a_ckb_next_keyboard_is_a_point_cloud_written_with_one_rgb_line() {
        let root = std::env::temp_dir().join(format!("ckb-kb-test-{}", std::process::id()));
        let dev = root.join("ckb2");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::write(dev.join("cmd"), "").unwrap();
        std::fs::write(dev.join("model"), "Corsair K70 RGB\n").unwrap();
        std::fs::write(dev.join("serial"), "KB1\n").unwrap();
        let mut d = CkbFixture::new(ckb_devices(&root).remove(0));
        assert!(matches!(&d.info().channels[0].shape, Shape::Points(p) if p.len() == ANSI.len()));
        d.connect().await.unwrap();
        let mut px = vec![[0u8; 3]; ANSI.len()];
        px[ANSI.iter().position(|k| k.0 == "w").unwrap()] = [0, 255, 0];
        d.submit(&sub(px)).await.unwrap();
        let written = std::fs::read_to_string(dev.join("cmd")).unwrap();
        assert_eq!(written.lines().count(), 2, "active, then one rgb line for the whole keyboard");
        assert!(written.lines().nth(1).unwrap().contains(" w:00ff00 "), "{written}");
        std::fs::remove_dir_all(&root).ok();
    }
}
