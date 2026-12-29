use govee::{GoveeBackend, GoveeConfig};
use rgb::{Backend, Color, Fixture, FixtureConfig, Frame};
use std::time::Duration;
use tokio::net::UdpSocket;

#[tokio::test]
async fn scan_finds_devices_and_a_fixture_sends_colour_and_brightness_commands() {
    let bulb = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = bulb.local_addr().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        loop {
            let (n, from) = bulb.recv_from(&mut buf).await.unwrap();
            let v: serde_json::Value = serde_json::from_slice(&buf[..n]).unwrap();
            if v["msg"]["cmd"] == "scan" {
                let reply = r#"{"msg":{"cmd":"scan","data":{"ip":"127.0.0.1","device":"AB:CD","sku":"H6199","bleVersionHard":"3.01.01"}}}"#;
                bulb.send_to(reply.as_bytes(), from).await.unwrap();
            } else {
                tx.send(v).unwrap();
            }
        }
    });
    let scanned = GoveeBackend { devices: vec![], scan_target: Some(addr), listen: "127.0.0.1:0".parse().unwrap() }.discover(Duration::from_millis(400)).await.unwrap();
    assert_eq!(scanned.len(), 1);
    assert!(scanned[0].info().name.contains("H6199"));

    let mut cfg = GoveeConfig::new("Strip", "127.0.0.1".parse().unwrap());
    cfg.control_port = addr.port();
    let mut devs = GoveeBackend { devices: vec![cfg], scan_target: None, listen: "127.0.0.1:0".parse().unwrap() }.discover(Duration::from_millis(50)).await.unwrap();
    let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    f[0] = Color::new(0.0, 0.5, 0.0);
    fixture.present(&f);
    let mut got = Vec::new();
    while let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
        got.push(m);
    }
    let cmds: Vec<_> = got.iter().map(|m| m["msg"]["cmd"].as_str().unwrap().to_string()).collect();
    assert_eq!(cmds, vec!["brightness", "colorwc"], "{cmds:?}");
    assert_eq!(got[0]["msg"]["data"]["value"], 50);
    assert_eq!(got[1]["msg"]["data"]["color"], serde_json::json!({"r": 0, "g": 255, "b": 0}), "colour at full brightness; the level goes separately");

    // off, then on again
    let off = Frame::single();
    fixture.present(&off);
    tokio::time::sleep(Duration::from_millis(250)).await;
    fixture.present(&f);
    let mut later = Vec::new();
    while let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(500), rx.recv()).await {
        later.push(m["msg"]["cmd"].as_str().unwrap().to_string());
    }
    assert_eq!(later.first().map(String::as_str), Some("turn"));
    assert!(later.contains(&"colorwc".to_string()));
}
