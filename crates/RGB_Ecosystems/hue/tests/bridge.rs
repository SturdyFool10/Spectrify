mod common;
use common::serve;
use hue::{HueBackend, HueConfig};
use rgb::{Backend, Color, ColorModel, Fixture, FixtureConfig, Frame};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[test]
fn xy_follows_philips_conversion_matrix() {
    let near = |(x, y): (f32, f32), (ex, ey): (f32, f32)| (x - ex).abs() < 0.01 && (y - ey).abs() < 0.01;
    assert!(near(hue::rgb_to_xy([255, 0, 0]), (0.70, 0.30)), "{:?}", hue::rgb_to_xy([255, 0, 0]));
    assert!(near(hue::rgb_to_xy([0, 255, 0]), (0.172, 0.747)), "{:?}", hue::rgb_to_xy([0, 255, 0]));
    assert!(near(hue::rgb_to_xy([0, 0, 255]), (0.14, 0.04)), "{:?}", hue::rgb_to_xy([0, 0, 255]));
    assert!(near(hue::rgb_to_xy([255, 255, 255]), (0.32, 0.33)), "white is near D65");
}

#[tokio::test]
async fn lights_come_from_the_bridge_with_their_abilities_and_take_xy_updates() {
    let puts: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
    let p2 = puts.clone();
    let port = serve(Arc::new(move |method, path, headers, body| {
        if !headers.contains("hue-application-key: good-key") {
            return (403, r#"{"errors":[{"description":"unauthorized user"}]}"#.into());
        }
        if method == "GET" {
            assert_eq!(path, "/clip/v2/resource/light");
            let data = serde_json::json!({"errors": [], "data": [
                {"id": "aaa", "metadata": {"name": "Hue Go"}, "color": {"gamut_type": "C"}, "dimming": {"brightness": 100.0}},
                {"id": "bbb", "metadata": {"name": "White ambiance"}, "color_temperature": {"mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 454}}, "dimming": {"brightness": 100.0}},
                {"id": "ccc", "metadata": {"name": "Dimmable"}, "dimming": {"brightness": 100.0}},
            ]});
            return (200, data.to_string());
        }
        assert_eq!(method, "PUT");
        p2.lock().unwrap().push((path.to_string(), serde_json::from_slice(body).unwrap()));
        (200, r#"{"errors":[],"data":[]}"#.into())
    }))
    .await;
    let cfg = |key: &str| HueConfig { scheme: "http".into(), ..HueConfig::new(format!("127.0.0.1:{port}"), key) };
    assert!(HueBackend { bridges: vec![cfg("bad-key")] }.discover(Duration::from_secs(1)).await.unwrap().is_empty(), "a wrong key finds nothing");
    let mut devs = HueBackend { bridges: vec![cfg("good-key")] }.discover(Duration::from_secs(2)).await.unwrap();
    assert_eq!(devs.iter().map(|d| d.info().name.as_str()).collect::<Vec<_>>(), vec!["Hue Go", "White ambiance", "Dimmable"]);
    assert_eq!(devs[0].info().channels[0].caps.color, ColorModel::Rgb);
    assert!(matches!(devs[1].info().channels[0].caps.color, ColorModel::Cct { min_k: 2202, max_k: 6535 }), "{:?}", devs[1].info().channels[0].caps.color);
    assert_eq!(devs[2].info().channels[0].caps.color, ColorModel::Mono);

    let go = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    f[0] = Color::new(0.0, 0.5, 0.0);
    go.present(&f);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (path, body) = puts.lock().unwrap()[0].clone();
    assert_eq!(path, "/clip/v2/resource/light/aaa");
    assert_eq!(body["on"]["on"], true);
    assert!((body["dimming"]["brightness"].as_f64().unwrap() - 50.2).abs() < 0.5);
    assert!((body["color"]["xy"]["y"].as_f64().unwrap() - 0.747).abs() < 0.01, "green: {body}");
}

#[tokio::test]
async fn registration_returns_the_key_or_says_to_press_the_button() {
    let waiting = serve(Arc::new(|_, _, _, _| (200, r#"[{"error":{"type":101,"description":"link button not pressed"}}]"#.into()))).await;
    let err = hue::register(&format!("127.0.0.1:{waiting}"), "http", "test").await.unwrap_err();
    assert!(err.to_string().contains("link button not pressed"), "{err}");
    let ok = serve(Arc::new(|method, path, _, body| {
        assert_eq!((method, path), ("POST", "/api"));
        assert!(String::from_utf8_lossy(body).contains("generateclientkey"));
        (200, r#"[{"success":{"username":"abc123","clientkey":"00112233445566778899AABBCCDDEEFF"}}]"#.into())
    }))
    .await;
    let reg = hue::register(&format!("127.0.0.1:{ok}"), "http", "test").await.unwrap();
    assert_eq!((reg.key.as_str(), reg.client_key.as_deref()), ("abc123", Some("00112233445566778899AABBCCDDEEFF")));
}
