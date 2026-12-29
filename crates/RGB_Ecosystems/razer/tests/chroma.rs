mod common;
use common::serve;
use razer::{ChromaBackend, Class, Kind, RazerConfig, RazerDevice, Source};
use rgb::{Backend, Color, Fixture, FixtureConfig, Frame};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[test]
fn colours_are_bgr_integers_and_grids_are_rows_of_them() {
    assert_eq!(razer::bgr([0x11, 0x22, 0x33]), 0x332211);
    let kb = razer::effect_body(Kind::Keyboard, &[[255, 0, 0]; 6 * 22]);
    assert_eq!(kb["effect"], "CHROMA_CUSTOM");
    assert_eq!((kb["param"].as_array().unwrap().len(), kb["param"][0].as_array().unwrap().len()), (6, 22));
    assert_eq!(kb["param"][5][21], 255, "red is the low byte");
    let mouse = razer::effect_body(Kind::Mouse, &[[0, 0, 255]; 63]);
    assert_eq!((mouse["effect"].as_str(), mouse["param"].as_array().unwrap().len(), mouse["param"][0].as_array().unwrap().len()), (Some("CHROMA_CUSTOM2"), 9, 7));
    assert_eq!(razer::effect_body(Kind::Headset, &[[0, 255, 0]; 5])["param"], serde_json::json!([65280, 65280, 65280, 65280, 65280]), "a single-row device takes a flat list");
}

#[tokio::test]
async fn a_session_is_registered_once_shared_by_all_devices_and_effects_go_to_it() {
    let log: Arc<Mutex<Vec<(String, String, Option<serde_json::Value>)>>> = Arc::default();
    let l2 = log.clone();
    let port_cell: Arc<Mutex<u16>> = Arc::default();
    let pc = port_cell.clone();
    let port = serve(Arc::new(move |method, path, headers, body| {
        let host = headers.lines().find_map(|l| l.strip_prefix("host: ")).unwrap().to_string();
        l2.lock().unwrap().push((method.to_string(), path.to_string(), serde_json::from_slice(body).ok()));
        let _ = &pc;
        if method == "POST" && path == "/razer/chromasdk" {
            return (200, serde_json::json!({"sessionid": 4711, "uri": format!("http://{host}/chromasdk")}).to_string());
        }
        (200, r#"{"result":0}"#.into())
    }))
    .await;
    *port_cell.lock().unwrap() = port;
    let cfg = RazerConfig { url: format!("http://127.0.0.1:{port}"), devices: vec![Kind::Keyboard, Kind::Headset] };
    let mut devs = ChromaBackend::new(cfg).discover(Duration::from_secs(1)).await.unwrap();
    assert_eq!(devs.iter().map(|d| (d.info().name.as_str(), d.info().channels[0].shape.len())).collect::<Vec<_>>(), vec![("Razer keyboard", 132), ("Razer headset", 5)]);
    assert!(matches!(devs[0].info().channels[0].shape, rgb::Shape::Matrix { width: 22, height: 6 }));
    let headset = Fixture::spawn(devs.remove(1), FixtureConfig::default());
    let keyboard = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut kb = Frame::matrix(22, 6);
    kb.fill(Color::new(1.0, 0.0, 0.0));
    keyboard.present(&kb);
    let mut hs = Frame::strip(5);
    hs.fill(Color::new(0.0, 0.0, 1.0));
    headset.present(&hs);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let log = log.lock().unwrap();
    assert_eq!(log.iter().filter(|(m, p, _)| m == "POST" && p == "/razer/chromasdk").count(), 1, "one session for both devices: {log:?}");
    let put = |dev: &str| log.iter().find(|(m, p, _)| m == "PUT" && p == &format!("/chromasdk/{dev}")).unwrap_or_else(|| panic!("no PUT to {dev}: {log:?}")).2.clone().unwrap();
    assert_eq!(put("keyboard")["param"][0][0], 255);
    assert_eq!(put("headset")["param"], serde_json::json!(vec![16711680u32; 5]), "blue is 0xFF0000 in BGR");
}

#[tokio::test]
async fn synapse_not_running_is_a_reconnectable_error_that_says_so() {
    let cfg = RazerConfig { url: "http://127.0.0.1:1".into(), devices: vec![Kind::Keyboard] };
    let mut devs = ChromaBackend::new(cfg).discover(Duration::from_secs(1)).await.unwrap();
    let err = rgb::Device::connect(&mut *devs[0]).await.unwrap_err();
    assert!(err.is_transient() && err.to_string().contains("Synapse"), "{err}");
}

fn usb(name: &str, class: Class) -> RazerDevice {
    RazerDevice { name: name.into(), class, pid: Some(1), serial: None, firmware: None, grid: None, source: Source::Usb, controllable: false }
}

#[tokio::test]
async fn with_no_kinds_named_only_the_kinds_that_are_plugged_in_are_driven() {
    // as found by the USB scan: a keyboard, two mice and a pair of speakers; no headset, no mousepad
    let detected = vec![usb("Razer BlackWidow V3", Class::Keyboard), usb("Razer Viper 8KHz", Class::Mouse), usb("Razer Naga V2 Pro", Class::Mouse), usb("Razer Nommo Chroma", Class::Speakers)];
    let backend = ChromaBackend { config: RazerConfig::default(), detected: Some(detected) };
    let devs = backend.discover(Duration::from_secs(1)).await.unwrap();
    let described: Vec<_> = devs.iter().map(|d| (d.info().name.as_str(), d.info().id.as_str(), d.info().channels[0].shape.len())).collect();
    assert_eq!(
        described,
        vec![("Razer BlackWidow V3", "razer:keyboard", 132), ("Razer mouse (2 devices)", "razer:mouse", 63), ("Razer Nommo Chroma", "razer:chromalink", 5)],
        "one fixture per kind present: a single device keeps its own name, two mice share the endpoint and say so"
    );
    assert!(devs[1].info().model.as_deref().unwrap().contains("7x9"), "{:?}", devs[1].info().model);
    // nothing plugged in: nothing to drive
    assert!(ChromaBackend { config: RazerConfig::default(), detected: Some(vec![]) }.discover(Duration::from_secs(1)).await.unwrap().is_empty());
    // naming kinds overrides the scan
    let named = ChromaBackend { config: RazerConfig { devices: vec![Kind::Headset], ..Default::default() }, detected: Some(vec![]) }.discover(Duration::from_secs(1)).await.unwrap();
    assert_eq!(named.len(), 1);
}
