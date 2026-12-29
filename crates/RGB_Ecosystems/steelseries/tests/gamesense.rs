mod common;

use rgb::{ChannelFrame, Device, Pixels, Submission};
use std::sync::{Arc, Mutex};
use steelseries::{rgb_zones, SteelSeriesBackend, SteelSeriesConfig, SteelSeriesDevice};

#[tokio::test]
async fn binds_a_handler_per_zone_feeds_colours_and_gives_the_devices_back() {
    let calls = Arc::new(Mutex::new(Vec::<(String, serde_json::Value)>::new()));
    let c = calls.clone();
    let port = common::serve(Arc::new(move |_m, path, _h, body| {
        c.lock().unwrap().push((path.to_string(), serde_json::from_slice(body).unwrap_or_default()));
        (200, "{}".into())
    }))
    .await;
    let dir = std::env::temp_dir().join(format!("ss-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let props = dir.join("coreProps.json");
    std::fs::write(&props, format!(r#"{{"address": "127.0.0.1:{port}", "encryptedAddress": "x"}}"#)).unwrap();

    let cfg = SteelSeriesConfig { name: "Rival 600".into(), zones: rgb_zones(3), core_props: Some(props.clone()), keyboard: false };
    let backend = SteelSeriesBackend { devices: vec![cfg.clone()] };
    assert_eq!(rgb::Backend::discover(&backend, std::time::Duration::from_secs(1)).await.unwrap().len(), 1);
    assert!(rgb::Backend::discover(&SteelSeriesBackend { devices: vec![SteelSeriesConfig { core_props: Some(dir.join("missing.json")), ..cfg.clone() }] }, std::time::Duration::from_secs(1)).await.unwrap().is_empty(), "no coreProps means GG is not running");

    let mut dev = SteelSeriesDevice::new(cfg);
    dev.connect().await.unwrap();
    dev.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[255, 0, 0], [0, 255, 0], [0, 0, 255]]) }], at: None }).await.unwrap();
    dev.disconnect().await;
    std::fs::remove_dir_all(&dir).ok();

    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["/game_metadata", "/bind_game_event", "/game_event", "/remove_game"]);
    assert_eq!(calls[0].1["deinitialize_timer_length_ms"], 60000);
    let handlers = calls[1].1["handlers"].as_array().unwrap();
    assert_eq!(handlers.len(), 3);
    assert_eq!((handlers[2]["device-type"].as_str(), handlers[2]["zone"].as_str(), handlers[2]["context-frame-key"].as_str()), (Some("rgb-3-zone"), Some("three"), Some("z2")));
    assert_eq!(calls[1].1["value_optional"], true);
    assert_eq!(calls[2].1["data"]["frame"]["z1"], serde_json::json!({"red": 0, "green": 255, "blue": 0}));
}

#[tokio::test]
async fn a_keyboard_is_bound_as_one_bitmap_handler_and_fed_a_grid() {
    let calls = Arc::new(Mutex::new(Vec::<(String, serde_json::Value)>::new()));
    let c = calls.clone();
    let port = common::serve(Arc::new(move |_m, path, _h, body| {
        c.lock().unwrap().push((path.to_string(), serde_json::from_slice(body).unwrap_or_default()));
        (200, "{}".into())
    }))
    .await;
    let dir = std::env::temp_dir().join(format!("ss-kb-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let props = dir.join("coreProps.json");
    std::fs::write(&props, format!(r#"{{"address": "127.0.0.1:{port}"}}"#)).unwrap();
    let mut dev = SteelSeriesDevice::new(SteelSeriesConfig { name: "Apex Pro".into(), zones: vec![], core_props: Some(props), keyboard: true });
    assert_eq!(dev.info().channels[0].shape, rgb::Shape::matrix(22, 6));
    dev.connect().await.unwrap();
    dev.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[9, 8, 7]; 132]) }], at: None }).await.unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls[1].1["handlers"], serde_json::json!([{"device-type": "rgb-per-key-zones", "mode": "bitmap"}]));
    assert_eq!(calls[2].1["data"]["frame"]["bitmap"].as_array().unwrap().len(), 132);
}
