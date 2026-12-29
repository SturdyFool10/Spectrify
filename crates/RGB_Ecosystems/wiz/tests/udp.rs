use rgb::{Backend, Color, Fixture, FixtureConfig, Frame};
use std::time::Duration;
use tokio::net::UdpSocket;
use wiz::{WizBackend, WizConfig};

#[test]
fn colours_become_a_hue_plus_a_dimming_level() {
    let p = wiz::set_pilot([128, 64, 0]);
    assert_eq!((p["params"]["r"].as_u64(), p["params"]["g"].as_u64(), p["params"]["b"].as_u64(), p["params"]["dimming"].as_u64()), (Some(255), Some(128), Some(0), Some(50)));
    assert_eq!(wiz::set_pilot([2, 1, 0])["params"]["dimming"], 10, "the bulb refuses below 10 %");
    assert_eq!(wiz::set_pilot([0, 0, 0])["params"]["state"], false);
}

#[tokio::test]
async fn a_fixture_sends_set_pilot_and_broadcast_discovery_finds_bulbs() {
    let bulb = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = bulb.local_addr().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut buf = [0u8; 1024];
        loop {
            let (n, from) = bulb.recv_from(&mut buf).await.unwrap();
            let v: serde_json::Value = serde_json::from_slice(&buf[..n]).unwrap();
            if v["method"] == "getPilot" {
                bulb.send_to(br#"{"method":"getPilot","result":{"mac":"a8bb50112233","state":true}}"#, from).await.unwrap();
            } else {
                tx.send(v).unwrap();
            }
        }
    });
    // discovery: the "broadcast address" is the fake bulb itself
    let devices = WizBackend { devices: vec![], broadcast: Some(addr) }.discover(Duration::from_millis(400)).await.unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices[0].info().name.contains("a8bb50112233"));
    // and a configured one pointed at the fake's real port
    let mut configured = WizBackend { devices: vec![WizConfig { name: "Desk".into(), addr }], broadcast: None }.discover(Duration::from_millis(100)).await.unwrap();
    let fixture = Fixture::spawn(configured.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    f[0] = Color::new(1.0, 0.0, 0.0);
    fixture.present(&f);
    let msg = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap();
    assert_eq!(msg["method"], "setPilot");
    assert_eq!((msg["params"]["r"].as_u64(), msg["params"]["g"].as_u64(), msg["params"]["dimming"].as_u64()), (Some(255), Some(0), Some(100)));
}
