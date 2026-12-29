mod common;
use common::serve;
use homeassistant::{HomeAssistantBackend, HomeAssistantConfig};
use rgb::{Backend, Color, ColorModel, Fixture, FixtureConfig, Frame};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[tokio::test]
async fn lights_are_found_with_the_abilities_their_color_modes_promise_and_driven_by_service_calls() {
    let calls: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
    let c2 = calls.clone();
    let port = serve(Arc::new(move |method, path, headers, body| {
        assert!(headers.contains("authorization: bearer secret"), "{headers}");
        if method == "GET" && path == "/api/states" {
            let states = serde_json::json!([
                {"entity_id": "light.strip", "attributes": {"friendly_name": "Strip", "supported_color_modes": ["rgb", "color_temp"]}},
                {"entity_id": "light.lamp", "attributes": {"friendly_name": "Lamp", "supported_color_modes": ["color_temp"], "min_color_temp_kelvin": 2200, "max_color_temp_kelvin": 6500}},
                {"entity_id": "light.plain", "attributes": {"friendly_name": "Plain", "supported_color_modes": ["brightness"]}},
                {"entity_id": "switch.not_a_light", "attributes": {}},
                {"entity_id": "sensor.temperature", "state": "20"},
            ]);
            return (200, states.to_string());
        }
        c2.lock().unwrap().push((path.to_string(), serde_json::from_slice(body).unwrap()));
        (200, "[]".into())
    }))
    .await;
    let cfg = HomeAssistantConfig { url: format!("http://127.0.0.1:{port}"), token: "secret".into(), entities: vec![] };
    let mut devs = HomeAssistantBackend { servers: vec![cfg.clone()] }.discover(Duration::from_secs(2)).await.unwrap();
    assert_eq!(devs.iter().map(|d| d.info().name.as_str()).collect::<Vec<_>>(), vec!["Strip", "Lamp", "Plain"], "lights only");
    assert_eq!(devs[0].info().channels[0].caps.color, ColorModel::Rgb);
    assert_eq!(devs[1].info().channels[0].caps.color, ColorModel::Cct { min_k: 2200, max_k: 6500 });
    assert_eq!(devs[2].info().channels[0].caps.color, ColorModel::Mono);
    // an explicit list narrows it
    let only = HomeAssistantBackend { servers: vec![HomeAssistantConfig { entities: vec!["light.lamp".into()], ..cfg }] }.discover(Duration::from_secs(2)).await.unwrap();
    assert_eq!(only.len(), 1);

    let strip = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    f[0] = Color::new(0.5, 0.0, 0.0);
    strip.present(&f);
    tokio::time::sleep(Duration::from_millis(400)).await;
    f[0] = Color::BLACK;
    strip.present(&f);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let calls = calls.lock().unwrap();
    assert_eq!(calls[0].0, "/api/services/light/turn_on");
    assert_eq!(calls[0].1["rgb_color"], serde_json::json!([255, 0, 0]));
    assert_eq!(calls[0].1["brightness"], 128);
    assert_eq!(calls.last().unwrap().0, "/api/services/light/turn_off");
}

#[tokio::test]
async fn a_rejected_token_is_an_auth_error_and_a_down_server_is_skipped() {
    let port = serve(Arc::new(|_, _, _, _| (401, "{}".into()))).await;
    let cfg = HomeAssistantConfig { url: format!("http://127.0.0.1:{port}"), token: "wrong".into(), entities: vec![] };
    assert!(HomeAssistantBackend { servers: vec![cfg] }.discover(Duration::from_secs(1)).await.unwrap().is_empty());
    let down = HomeAssistantConfig { url: "http://127.0.0.1:1".into(), token: "x".into(), entities: vec![] };
    assert!(HomeAssistantBackend { servers: vec![down] }.discover(Duration::from_millis(500)).await.unwrap().is_empty());
}
