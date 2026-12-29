mod common;
use common::serve;
use nanoleaf::{NanoleafBackend, NanoleafConfig};
use rgb::{Backend, Color, Fixture, FixtureConfig, Frame, Shape};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UdpSocket;

#[test]
fn the_stream_frame_is_the_extcontrol_v2_layout() {
    let f = nanoleaf::stream_frame(&[(17, [1, 2, 3]), (300, [9, 8, 7])]);
    assert_eq!(f, vec![0, 2, 0, 17, 1, 2, 3, 0, 0, 0, 1, 44, 9, 8, 7, 0, 0, 0]);
}

#[test]
fn the_layout_skips_controllers_and_normalises_positions_with_y_flipped() {
    let layout = serde_json::json!({"positionData": [
        {"panelId": 10, "x": 0, "y": 0, "o": 0, "shapeType": 7},
        {"panelId": 11, "x": 200, "y": 100, "o": 0, "shapeType": 7},
        {"panelId": 99, "x": 100, "y": 50, "o": 0, "shapeType": 12},
    ]});
    let p = nanoleaf::parse_layout(&layout);
    assert_eq!(p.iter().map(|(id, _)| *id).collect::<Vec<_>>(), vec![10, 11]);
    assert!(p[0].1[0] < 0.1 && p[0].1[1] > 0.9, "x=0,y=0 is the bottom-left (y up in the layout): {:?}", p[0]);
    assert!(p[1].1[0] > 0.9 && p[1].1[1] < 0.1, "the top-right: {:?}", p[1]);
}

#[tokio::test]
async fn panels_become_a_point_cloud_streamed_over_udp() {
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let udp_port = udp.local_addr().unwrap().port();
    let http = serve(Arc::new(move |method, path, _, body| {
        if path == "/api/v1/tok/panelLayout/layout" {
            return (200, serde_json::json!({"numPanels": 3, "positionData": [
                {"panelId": 7, "x": 0, "y": 0, "shapeType": 7}, {"panelId": 8, "x": 100, "y": 0, "shapeType": 7}, {"panelId": 9, "x": 50, "y": 86, "shapeType": 7}]}).to_string());
        }
        if path == "/api/v1/tok" {
            return (200, r#"{"name":"Living room"}"#.into());
        }
        assert_eq!((method, path), ("PUT", "/api/v1/tok/effects"));
        let v: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(v["write"]["animType"], "extControl");
        (200, serde_json::json!({"streamControlIpAddr": "127.0.0.1", "streamControlPort": udp_port, "streamControlProtocol": "udp"}).to_string())
    }))
    .await;
    let cfg = NanoleafConfig { port: http, ..NanoleafConfig::new("127.0.0.1", "tok") };
    let mut devs = NanoleafBackend { devices: vec![cfg] }.discover(Duration::from_secs(2)).await.unwrap();
    assert_eq!(devs[0].info().name, "Living room");
    assert!(matches!(&devs[0].info().channels[0].shape, Shape::Points(p) if p.len() == 3));
    let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    // paint the left half red and the right half blue; the third panel (top middle) sits at x = 0.5
    let mut f = Frame::matrix(20, 10);
    f.fill_rect(0, 0, 10, 10, Color::RED);
    f.fill_rect(10, 0, 10, 10, Color::BLUE);
    fixture.present(&f);
    let mut buf = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(2), udp.recv(&mut buf)).await.unwrap().unwrap();
    assert_eq!(n, 2 + 3 * 8);
    assert_eq!(u16::from_be_bytes([buf[0], buf[1]]), 3);
    let panel = |i: usize| (u16::from_be_bytes([buf[2 + i * 8], buf[3 + i * 8]]), [buf[4 + i * 8], buf[5 + i * 8], buf[6 + i * 8]]);
    assert_eq!(panel(0), (7, [255, 0, 0]), "left panel is red");
    assert_eq!(panel(1), (8, [0, 0, 255]), "right panel is blue");
}

#[tokio::test]
async fn pairing_outside_pairing_mode_says_how_to_enter_it() {
    let port = serve(Arc::new(|_, _, _, _| (403, "{}".into()))).await;
    let err = nanoleaf::pair("127.0.0.1", port).await.unwrap_err();
    assert!(err.to_string().contains("power button"), "{err}");
    let ok = serve(Arc::new(|m, p, _, _| {
        assert_eq!((m, p), ("POST", "/api/v1/new"));
        (200, r#"{"auth_token":"T0K3N"}"#.into())
    }))
    .await;
    assert_eq!(nanoleaf::pair("127.0.0.1", ok).await.unwrap(), "T0K3N");
}
