use elgato::{ElgatoBackend, ElgatoConfig};
use rgb::{Backend, Color, ColorModel, Fixture, FixtureConfig, Frame};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A fake light: answers accessory-info with `product`, records PUT /elgato/lights bodies.
async fn light(product: &'static str) -> (u16, Arc<Mutex<Vec<serde_json::Value>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let puts: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let p2 = puts.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let puts = p2.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                loop {
                    let n = s.read(&mut tmp).await.unwrap();
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    let Some(end) = text.find("\r\n\r\n") else { continue };
                    let len: usize = text.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if buf.len() < end + 4 + len {
                        continue;
                    }
                    let body = if text.starts_with("GET /elgato/accessory-info") {
                        format!(r#"{{"productName":"{product}","serialNumber":"CW1234","displayName":"Desk"}}"#)
                    } else {
                        assert!(text.starts_with("PUT /elgato/lights"), "{text}");
                        puts.lock().unwrap().push(serde_json::from_slice(&buf[end + 4..end + 4 + len]).unwrap());
                        r#"{"numberOfLights":1,"lights":[]}"#.to_string()
                    };
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    s.write_all(resp.as_bytes()).await.unwrap();
                    return;
                }
            });
        }
    });
    (port, puts)
}

#[test]
fn bodies_use_mireds_percent_and_hue_degrees() {
    let k = elgato::key_light_state(rgb::CctPixel { kelvin: 5000, level: 128 });
    assert_eq!((k["lights"][0]["temperature"].as_u64(), k["lights"][0]["brightness"].as_u64()), (Some(200), Some(50)));
    assert_eq!(elgato::key_light_state(rgb::CctPixel { kelvin: 1000, level: 255 })["lights"][0]["temperature"], 345, "clamped to the lamp's warmest 2900 K");
    assert_eq!(elgato::key_light_state(rgb::CctPixel { kelvin: 5000, level: 0 })["lights"][0]["on"], 0);
    let s = elgato::strip_state([0, 255, 0]);
    assert_eq!((s["lights"][0]["hue"].as_f64(), s["lights"][0]["saturation"].as_f64(), s["lights"][0]["brightness"].as_u64()), (Some(120.0), Some(100.0), Some(100)));
}

#[tokio::test]
async fn a_key_light_is_tunable_white_and_a_strip_is_rgb() {
    let (kp, key_puts) = light("Elgato Key Light").await;
    let (sp, strip_puts) = light("Elgato Light Strip").await;
    let cfgs = vec![ElgatoConfig { port: kp, ..ElgatoConfig::new("127.0.0.1") }, ElgatoConfig { port: sp, name: Some("Shelf".into()), ..ElgatoConfig::new("127.0.0.1") }];
    let mut devs = ElgatoBackend { devices: cfgs, ..Default::default() }.discover(Duration::from_secs(2)).await.unwrap();
    assert_eq!(devs.len(), 2);
    assert!(matches!(devs[0].info().channels[0].caps.color, ColorModel::Cct { min_k: 2900, max_k: 7000 }));
    assert_eq!((devs[0].info().name.as_str(), devs[1].info().name.as_str()), ("Desk", "Shelf"));
    assert_eq!(devs[1].info().channels[0].caps.color, ColorModel::Rgb);
    let strip = Fixture::spawn(devs.remove(1), FixtureConfig::default());
    let key = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    f[0] = Color::new(1.0, 0.8, 0.5); // a warm, bright colour
    key.present(&f);
    f[0] = Color::BLUE;
    strip.present(&f);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let k = &key_puts.lock().unwrap()[0]["lights"][0];
    assert_eq!(k["on"], 1);
    assert!(k["temperature"].as_u64().unwrap() > 250, "a warm colour is a high mired value: {k}");
    let s = &strip_puts.lock().unwrap()[0]["lights"][0];
    assert_eq!((s["hue"].as_f64(), s["brightness"].as_u64()), (Some(240.0), Some(100)));
}
