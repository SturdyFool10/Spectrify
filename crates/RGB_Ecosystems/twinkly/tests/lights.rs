//! A fake string of lights: the REST API on one port and the real-time UDP port on another.

mod common;

use base64::Engine;
use rgb::{ChannelFrame, Device, Pixels, Shape, Submission};
use serde_json::json;
use std::sync::{Arc, Mutex};
use tokio::net::UdpSocket;
use twinkly::{TwinklyConfig, TwinklyDevice};

const TOKEN: [u8; 8] = [9, 8, 7, 6, 5, 4, 3, 2];

#[tokio::test]
async fn logs_in_streams_in_real_time_and_restores_the_mode() {
    let calls = Arc::new(Mutex::new(Vec::<String>::new()));
    let c = calls.clone();
    let port = common::serve(Arc::new(move |method, path, headers, body| {
        c.lock().unwrap().push(format!("{method} {path} {}", String::from_utf8_lossy(body)));
        let authed = headers.contains(&format!("x-auth-token: {}", base64::engine::general_purpose::STANDARD.encode(TOKEN)).to_lowercase());
        match (method, path) {
            ("GET", "/xled/v1/gestalt") => (200, json!({"number_of_led": 4, "led_profile": "RGB", "device_name": "Twinkly_AABBCC", "mac": "aa:bb:cc:00:11:22", "product_code": "TWS250", "code": 1000}).to_string()),
            ("GET", "/xled/v1/fw/version") => (200, json!({"version": "2.8.3", "code": 1000}).to_string()),
            ("POST", "/xled/v1/login") => (200, json!({"authentication_token": base64::engine::general_purpose::STANDARD.encode(TOKEN), "challenge-response": "abc", "code": 1000}).to_string()),
            ("POST", "/xled/v1/verify") if authed => (200, json!({"code": 1000}).to_string()),
            ("GET", "/xled/v1/led/layout/full") if authed => (200, json!({"coordinates": [{"x": 0.0, "y": 0.0, "z": 0.0}, {"x": 1.0, "y": 0.0, "z": 0.0}, {"x": 2.0, "y": 0.0, "z": 0.0}, {"x": 4.0, "y": 0.0, "z": 0.0}], "code": 1000}).to_string()),
            ("GET", "/xled/v1/led/mode") if authed => (200, json!({"mode": "movie", "code": 1000}).to_string()),
            ("POST", "/xled/v1/led/mode") if authed => (200, json!({"code": 1000}).to_string()),
            _ => (401, "Invalid Token.".into()),
        }
    }))
    .await;
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cfg = TwinklyConfig { host: "127.0.0.1".into(), name: None, http_port: port, rt_port: udp.local_addr().unwrap().port() };

    let mut dev = TwinklyDevice::from_config(cfg).await.unwrap();
    assert_eq!(dev.info().name, "Twinkly_AABBCC");
    assert_eq!(dev.info().id, "twinkly:aa:bb:cc:00:11:22");
    assert_eq!(dev.packet_version(), 3);
    match &dev.info().channels[0].shape {
        Shape::Points(p) => assert_eq!(p.iter().map(|q| q[0]).collect::<Vec<_>>(), vec![0.0, 0.25, 0.5, 1.0], "the stored layout places the LEDs"),
        other => panic!("{other:?}"),
    }

    dev.connect().await.unwrap();
    dev.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![[1, 2, 3], [4, 5, 6], [7, 8, 9], [10, 11, 12]]) }], at: None }).await.unwrap();
    let mut buf = [0u8; 2048];
    let n = tokio::time::timeout(std::time::Duration::from_secs(2), udp.recv(&mut buf)).await.unwrap().unwrap();
    assert_eq!(buf[..12], [3, 9, 8, 7, 6, 5, 4, 3, 2, 0, 0, 0], "version 3, the token, fragment 0");
    assert_eq!(buf[12..n], [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

    dev.disconnect().await;
    let calls = calls.lock().unwrap().clone();
    assert!(calls.contains(&r#"POST /xled/v1/led/mode {"mode":"rt"}"#.to_string()), "{calls:?}");
    assert_eq!(calls.last().unwrap(), r#"POST /xled/v1/led/mode {"mode":"movie"}"#, "the lights go back to what they were doing");
}
