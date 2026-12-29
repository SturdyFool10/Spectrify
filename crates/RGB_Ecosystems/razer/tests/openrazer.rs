//! A fake OpenRazer daemon on a private D-Bus, so per-key control can be checked without touching real devices.
#![cfg(target_os = "linux")]

use razer::{Bus, Class, RazerBackend, RazerConfig, Source};
use rgb::{Backend, Color, Fixture, FixtureConfig, Frame};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A private session bus (`dbus-daemon`), killed when dropped. `None` when the machine has no `dbus-daemon`.
struct PrivateBus {
    child: Child,
    address: String,
}

impl PrivateBus {
    fn start() -> Option<PrivateBus> {
        let mut child = Command::new("dbus-daemon").args(["--session", "--nofork", "--print-address=1"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let mut address = String::new();
        BufReader::new(child.stdout.take()?).read_line(&mut address).ok()?;
        Some(PrivateBus { child, address: address.trim().to_string() })
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

type Calls = Arc<Mutex<Vec<String>>>;

struct Devices(Vec<String>);

#[zbus::interface(name = "razer.devices")]
impl Devices {
    #[zbus(name = "getDevices")]
    async fn get_devices(&self) -> Vec<String> {
        self.0.clone()
    }
}

struct Misc {
    name: &'static str,
    kind: &'static str,
    firmware: &'static str,
    /// `[rows, cols]`
    matrix: Option<[i32; 2]>,
}

#[zbus::interface(name = "razer.device.misc")]
impl Misc {
    #[zbus(name = "getDeviceName")]
    async fn get_device_name(&self) -> String {
        self.name.into()
    }
    #[zbus(name = "getDeviceType")]
    async fn get_device_type(&self) -> String {
        self.kind.into()
    }
    #[zbus(name = "getFirmware")]
    async fn get_firmware(&self) -> String {
        self.firmware.into()
    }
    #[zbus(name = "hasMatrix")]
    async fn has_matrix(&self) -> bool {
        self.matrix.is_some()
    }
    #[zbus(name = "getMatrixDimensions")]
    async fn get_matrix_dimensions(&self) -> zbus::fdo::Result<Vec<i32>> {
        self.matrix.map(|m| m.to_vec()).ok_or_else(|| zbus::fdo::Error::Failed("no matrix".into()))
    }
}

struct Chroma(&'static str, Calls, &'static str);

#[zbus::interface(name = "razer.device.lighting.chroma")]
impl Chroma {
    #[zbus(name = "setCustom")]
    async fn set_custom(&self) {
        self.1.lock().unwrap().push(format!("{}: setCustom", self.0));
    }
    #[zbus(name = "setKeyRow")]
    async fn set_key_row(&self, payload: Vec<u8>) {
        self.1.lock().unwrap().push(format!("{}: setKeyRow {payload:?}", self.0));
    }
    #[zbus(name = "setStatic")]
    async fn set_static(&self, r: u8, g: u8, b: u8) {
        self.1.lock().unwrap().push(format!("{}: setStatic {r} {g} {b}", self.0));
    }
    /// What the device was showing before we took it.
    #[zbus(name = "getEffect")]
    async fn get_effect(&self) -> String {
        self.2.into()
    }
    #[zbus(name = "getWaveDir")]
    async fn get_wave_dir(&self) -> i32 {
        2
    }
    #[zbus(name = "setWave")]
    async fn set_wave(&self, direction: i32) {
        self.1.lock().unwrap().push(format!("{}: setWave {direction}", self.0));
    }
    #[zbus(name = "getEffectColors")]
    async fn get_effect_colors(&self) -> Vec<u8> {
        vec![9, 8, 7, 0, 0, 0]
    }
}

/// A mouse whose chroma interface has no `setStatic` (as a real Viper's does not): its one light is the logo.
struct ChromaBare;

#[zbus::interface(name = "razer.device.lighting.chroma")]
impl ChromaBare {
    #[zbus(name = "restoreLastEffect")]
    async fn restore_last_effect(&self) {}
}

struct Logo(Calls);

#[zbus::interface(name = "razer.device.lighting.logo")]
impl Logo {
    #[zbus(name = "setLogoStatic")]
    async fn set_logo_static(&self, r: u8, g: u8, b: u8) {
        self.0.lock().unwrap().push(format!("LOGO: setLogoStatic {r} {g} {b}"));
    }
    #[zbus(name = "setLogoSpectrum")]
    async fn set_logo_spectrum(&self) {
        self.0.lock().unwrap().push("LOGO: setLogoSpectrum".into());
    }
    #[zbus(name = "getLogoEffect")]
    async fn get_logo_effect(&self) -> String {
        "spectrum".into()
    }
    #[zbus(name = "getLogoEffectColors")]
    async fn get_logo_effect_colors(&self) -> Vec<u8> {
        vec![]
    }
}

async fn fake_daemon(address: &str) -> (zbus::Connection, Calls) {
    let calls: Calls = Arc::default();
    let conn = zbus::connection::Builder::address(address)
        .name("org.razer")
        .serve_at("/org/razer", Devices(vec!["KB1".into(), "MS1".into()]))
        .serve_at("/org/razer/device/KB1", Misc { name: "Razer BlackWidow Test", kind: "keyboard", firmware: "v2.0", matrix: Some([2, 3]) })
        .serve_at("/org/razer/device/KB1", Chroma("KB1", calls.clone(), "static"))
        .serve_at("/org/razer/device/MS1", Misc { name: "Razer Viper Test", kind: "mouse", firmware: "v1.0", matrix: None })
        .serve_at("/org/razer/device/MS1", Chroma("MS1", calls.clone(), "static"))
        .build()
        .await
        .unwrap();
    (conn, calls)
}

#[tokio::test]
async fn devices_are_described_from_what_the_daemon_says_and_driven_per_key() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("no dbus-daemon: skipping");
        return;
    };
    let (_daemon, calls) = fake_daemon(&bus.address).await;
    let bus_choice = Bus::Address(bus.address.clone());

    let found = razer::enumerate(&bus_choice).await;
    let controllable: Vec<_> = found.iter().filter(|d| d.source == Source::OpenRazer).collect();
    assert_eq!(controllable.len(), 2);
    let kb = controllable[0];
    assert_eq!((kb.name.as_str(), kb.class, kb.grid, kb.firmware.as_deref(), kb.controllable), ("Razer BlackWidow Test", Class::Keyboard, Some((3, 2)), Some("v2.0"), true), "OpenRazer reports [rows, cols] = [2, 3]: a 3 x 2 grid");
    assert_eq!((controllable[1].class, controllable[1].grid), (Class::Mouse, None));
    assert_eq!(kb.to_string(), "Razer BlackWidow Test - keyboard - 3x2 grid - firmware v2.0 - controllable via OpenRazer");

    let backend = RazerBackend { config: RazerConfig::default(), bus: bus_choice };
    let mut devs = backend.discover(Duration::from_secs(2)).await.unwrap();
    assert_eq!(devs.len(), 2);
    assert!(matches!(devs[0].info().channels[0].shape, rgb::Shape::Matrix { width: 3, height: 2 }));
    assert!(matches!(devs[1].info().channels[0].shape, rgb::Shape::Single));
    assert!(devs[0].info().model.as_deref().unwrap().contains("3x2 grid"));

    let mouse = Fixture::spawn(devs.remove(1), FixtureConfig::default());
    let keyboard = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut kb_frame = Frame::matrix(3, 2);
    kb_frame[(0, 0)] = Color::RED;
    kb_frame[(2, 0)] = Color::BLUE;
    kb_frame[(1, 1)] = Color::new(0.0, 1.0, 0.0);
    keyboard.present(&kb_frame);
    let mut m = Frame::single();
    m[0] = Color::new(1.0, 0.5, 0.0);
    mouse.present(&m);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let calls = calls.lock().unwrap();
    let kb_calls: Vec<&String> = calls.iter().filter(|c| c.starts_with("KB1")).collect();
    assert_eq!(kb_calls.first().map(|c| c.as_str()), Some("KB1: setCustom"), "the keyboard is put in custom mode before any row is sent");
    assert!(calls.contains(&"KB1: setKeyRow [0, 0, 2, 255, 0, 0, 0, 0, 0, 0, 0, 255]".to_string()), "row 0: red, black, blue. {calls:#?}");
    assert!(calls.contains(&"KB1: setKeyRow [1, 0, 2, 0, 0, 0, 0, 255, 0, 0, 0, 0]".to_string()), "row 1: black, green, black. {calls:#?}");
    let last_custom = calls.iter().rposition(|c| c == "KB1: setCustom").unwrap();
    let last_row = calls.iter().rposition(|c| c.starts_with("KB1: setKeyRow")).unwrap();
    assert!(last_custom > last_row, "setCustom applies the rows, so it follows them");
    assert!(calls.contains(&"MS1: setStatic 255 128 0".to_string()), "{calls:#?}");
}

#[tokio::test]
async fn no_daemon_means_no_controllable_devices_and_no_panic() {
    let Some(bus) = PrivateBus::start() else { return };
    // a bus with nothing registered as org.razer
    let backend = RazerBackend { config: RazerConfig::default(), bus: Bus::Address(bus.address.clone()) };
    assert!(backend.discover(Duration::from_secs(1)).await.unwrap().is_empty());
    let gone = RazerBackend { config: RazerConfig::default(), bus: Bus::Address("unix:path=/definitely/not/a/bus".into()) };
    assert!(gone.discover(Duration::from_secs(1)).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_logo_only_mouse_is_driven_through_its_logo_and_gets_its_effect_back() {
    let Some(bus) = PrivateBus::start() else { return };
    let calls: Calls = Arc::default();
    let _daemon = zbus::connection::Builder::address(bus.address.as_str())
        .name("org.razer")
        .serve_at("/org/razer", Devices(vec!["MS2".into()]))
        .serve_at("/org/razer/device/MS2", Misc { name: "Razer Viper Test", kind: "mouse", firmware: "v1.0", matrix: None })
        .serve_at("/org/razer/device/MS2", ChromaBare)
        .serve_at("/org/razer/device/MS2", Logo(calls.clone()))
        .build()
        .await
        .unwrap();
    let backend = RazerBackend { config: RazerConfig::default(), bus: Bus::Address(bus.address.clone()) };
    let mut devs = backend.discover(Duration::from_secs(2)).await.unwrap();
    let mouse = &mut devs[0];
    mouse.connect().await.unwrap();
    mouse.submit(&rgb::Submission { frames: vec![rgb::ChannelFrame { channel: 0, pixels: rgb::Pixels::Rgb(vec![[255, 0, 0]]) }], at: None }).await.unwrap();
    mouse.disconnect().await;
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls, vec!["LOGO: setLogoStatic 255 0 0".to_string(), "LOGO: setLogoSpectrum".to_string()], "red on the logo, then the spectrum effect it had before");
}

#[tokio::test]
async fn a_keyboard_gets_the_effect_it_was_showing_back_on_disconnect() {
    let Some(bus) = PrivateBus::start() else { return };
    let (_daemon, calls) = fake_daemon(&bus.address).await;
    let backend = RazerBackend { config: RazerConfig::default(), bus: Bus::Address(bus.address.clone()) };
    let mut devs = backend.discover(Duration::from_secs(2)).await.unwrap();
    let kb = &mut devs[0];
    kb.connect().await.unwrap();
    kb.disconnect().await;
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.last().unwrap(), "KB1: setStatic 9 8 7", "{calls:#?}");
}

#[tokio::test]
async fn a_wave_comes_back_with_its_direction() {
    let Some(bus) = PrivateBus::start() else { return };
    let calls: Calls = Arc::default();
    let _daemon = zbus::connection::Builder::address(bus.address.as_str())
        .name("org.razer")
        .serve_at("/org/razer", Devices(vec!["SP1".into()]))
        .serve_at("/org/razer/device/SP1", Misc { name: "Razer Speaker Test", kind: "accessory", firmware: "v1.1", matrix: Some([2, 24]) })
        .serve_at("/org/razer/device/SP1", Chroma("SP1", calls.clone(), "wave"))
        .build()
        .await
        .unwrap();
    let backend = RazerBackend { config: RazerConfig::default(), bus: Bus::Address(bus.address.clone()) };
    let mut devs = backend.discover(Duration::from_secs(2)).await.unwrap();
    devs[0].connect().await.unwrap();
    devs[0].disconnect().await;
    assert_eq!(calls.lock().unwrap().last().unwrap(), "SP1: setWave 2", "the direction the daemon reported");
}
