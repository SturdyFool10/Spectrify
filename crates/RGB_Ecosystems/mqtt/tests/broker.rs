use mqtt::{Dialect, MqttBackend, MqttConfig, MqttLight};
use rgb::{Backend, Color, Device, Fixture, FixtureConfig, Frame};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A bare-bones MQTT 3.1.1 broker: accepts CONNECT, answers PINGREQ, records QoS 0 PUBLISH packets.
async fn broker() -> (u16, Arc<Mutex<Vec<(String, Vec<u8>)>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let got: Arc<Mutex<Vec<(String, Vec<u8>)>>> = Arc::default();
    let g2 = got.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let got = g2.clone();
            tokio::spawn(async move {
                loop {
                    let mut first = [0u8; 1];
                    if s.read_exact(&mut first).await.is_err() {
                        return;
                    }
                    // remaining length: a variable-length integer
                    let (mut len, mut shift) = (0usize, 0);
                    loop {
                        let mut b = [0u8; 1];
                        s.read_exact(&mut b).await.unwrap();
                        len |= ((b[0] & 0x7F) as usize) << shift;
                        shift += 7;
                        if b[0] & 0x80 == 0 {
                            break;
                        }
                    }
                    let mut body = vec![0u8; len];
                    s.read_exact(&mut body).await.unwrap();
                    match first[0] >> 4 {
                        1 => s.write_all(&[0x20, 0x02, 0x00, 0x00]).await.unwrap(), // CONNECT -> CONNACK (accepted)
                        3 => {
                            assert_eq!((first[0] >> 1) & 3, 0, "QoS 0");
                            let tl = u16::from_be_bytes([body[0], body[1]]) as usize;
                            got.lock().unwrap().push((String::from_utf8(body[2..2 + tl].to_vec()).unwrap(), body[2 + tl..].to_vec()));
                        }
                        12 => s.write_all(&[0xD0, 0x00]).await.unwrap(), // PINGREQ -> PINGRESP
                        _ => {}
                    }
                }
            });
        }
    });
    (port, got)
}

#[test]
fn message_formats() {
    let z = MqttLight { name: "Desk".into(), topic: "desk lamp".into(), dialect: Dialect::Zigbee2Mqtt };
    let (topic, payload) = mqtt::message("zigbee2mqtt", &z, [128, 0, 0]);
    let v: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(topic, "zigbee2mqtt/desk lamp/set");
    assert_eq!((v["state"].as_str(), v["brightness"].as_u64(), v["color"]["r"].as_u64()), (Some("ON"), Some(128), Some(255)));
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&mqtt::message("zigbee2mqtt", &z, [0, 0, 0]).1).unwrap()["state"], "OFF");
    let t = MqttLight { name: "Bulb".into(), topic: "tasmota_1".into(), dialect: Dialect::Tasmota };
    assert_eq!(mqtt::message("x", &t, [255, 128, 0]), ("cmnd/tasmota_1/Color".into(), b"FF8000".to_vec()));
    assert_eq!(mqtt::message("x", &t, [0, 0, 0]), ("cmnd/tasmota_1/Power".into(), b"OFF".to_vec()));
}

#[tokio::test]
async fn lights_publish_through_a_shared_broker_connection() {
    let (port, got) = broker().await;
    let lights = vec![
        MqttLight { name: "Desk".into(), topic: "desk".into(), dialect: Dialect::Zigbee2Mqtt },
        MqttLight { name: "Shelf".into(), topic: "shelf".into(), dialect: Dialect::Tasmota },
    ];
    let cfg = MqttConfig { port, ..MqttConfig::new("127.0.0.1", lights) };
    let mut devs = MqttBackend { brokers: vec![cfg] }.discover(Duration::from_secs(1)).await.unwrap();
    assert_eq!(devs.len(), 2);
    let shelf = Fixture::spawn(devs.remove(1), FixtureConfig::default());
    let desk = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    f[0] = Color::new(0.0, 1.0, 0.0);
    desk.present(&f);
    shelf.present(&f);
    tokio::time::sleep(Duration::from_millis(800)).await;
    let got = got.lock().unwrap();
    let topics: Vec<_> = got.iter().map(|(t, _)| t.as_str()).collect();
    assert!(topics.contains(&"zigbee2mqtt/desk/set") && topics.contains(&"cmnd/shelf/Color"), "{topics:?}");
    assert_eq!(got.iter().find(|(t, _)| t == "cmnd/shelf/Color").unwrap().1, b"00FF00");
}

#[tokio::test]
async fn an_unreachable_broker_makes_lights_report_disconnected_not_hang() {
    let cfg = MqttConfig { port: 1, ..MqttConfig::new("127.0.0.1", vec![MqttLight { name: "x".into(), topic: "x".into(), dialect: Dialect::Zigbee2Mqtt }]) };
    let mut devs = MqttBackend { brokers: vec![cfg] }.discover(Duration::from_secs(1)).await.unwrap();
    let started = std::time::Instant::now();
    let err = devs[0].connect().await.unwrap_err();
    assert!(err.is_transient() && started.elapsed() < Duration::from_secs(5), "{err} after {:?}", started.elapsed());
}
