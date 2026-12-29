mod common;
use common::serve_with_headers;
use hue::entertainment::{hue_stream_packet, parse_client_key, HueEntertainmentBackend, HueEntertainmentConfig};
use rgb::{Backend, Color, Device, Fixture, FixtureConfig, Frame, Shape};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;
use webrtc_dtls::cipher_suite::CipherSuiteId;
use webrtc_dtls::config::Config as DtlsConfig;
use webrtc_dtls::conn::DTLSConn;
use webrtc_util::Conn;

const AREA: &str = "5f7e7a3e-1b2c-4d5e-8f90-a1b2c3d4e5f6";
const CLIENT_KEY: &str = "00112233445566778899AABBCCDDEEFF";
const APP_ID: &str = "app-id-1234";

fn bridge_rest(actions: Arc<Mutex<Vec<String>>>) -> common::HeaderHandler {
    Arc::new(move |method, path, headers, body| {
        assert!(headers.contains("hue-application-key: good-key"), "{headers}");
        let area = serde_json::json!({"data": [{
            "id": AREA, "metadata": {"name": "TV"}, "configuration_type": "screen", "status": "inactive",
            "channels": [
                {"channel_id": 0, "position": {"x": -0.8, "y": 0.8, "z": 0.8}},
                {"channel_id": 1, "position": {"x": 0.8, "y": 0.8, "z": 0.8}},
                {"channel_id": 2, "position": {"x": 0.0, "y": 0.8, "z": -0.8}},
            ]}]});
        match (method, path) {
            ("GET", "/auth/v1") => (200, "{}".into(), vec![("hue-application-id".into(), APP_ID.into())]),
            ("GET", "/clip/v2/resource/entertainment_configuration") => (200, area.to_string(), vec![]),
            ("PUT", p) if p == format!("/clip/v2/resource/entertainment_configuration/{AREA}") => {
                let v: serde_json::Value = serde_json::from_slice(body).unwrap();
                actions.lock().unwrap().push(v["action"].as_str().unwrap().to_string());
                (200, r#"{"errors":[],"data":[]}"#.into(), vec![])
            }
            other => panic!("unexpected {other:?}"),
        }
    })
}

/// A DTLS-PSK server standing in for the bridge's port 2100: accepts the identity `APP_ID` with `key`, collects streams.
async fn fake_stream_endpoint(key: Vec<u8>) -> (u16, Arc<Mutex<Vec<Vec<u8>>>>, Arc<Mutex<Vec<String>>>) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let packets: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let identities: Arc<Mutex<Vec<String>>> = Arc::default();
    let (p2, i2) = (packets.clone(), identities.clone());
    tokio::spawn(async move {
        // the first datagram tells us who the client is: connect the socket to it, leaving the datagram queued
        let mut peek = [0u8; 2048];
        let (_, client) = socket.peek_from(&mut peek).await.unwrap();
        socket.connect(client).await.unwrap();
        let conn: Arc<dyn Conn + Send + Sync> = Arc::new(socket);
        let ids = i2.clone();
        let config = DtlsConfig {
            psk: Some(Arc::new(move |identity: &[u8]| {
                ids.lock().unwrap().push(String::from_utf8_lossy(identity).to_string());
                if identity == APP_ID.as_bytes() { Ok(key.clone()) } else { Err(webrtc_dtls::Error::ErrIdentityNoPsk) }
            })),
            psk_identity_hint: Some(b"bridge".to_vec()),
            cipher_suites: vec![CipherSuiteId::Tls_Psk_With_Aes_128_Gcm_Sha256],
            ..Default::default()
        };
        let Ok(dtls) = DTLSConn::new(conn, config, false, None).await else { return };
        let mut buf = vec![0u8; 2048];
        while let Ok(n) = dtls.recv(&mut buf).await {
            p2.lock().unwrap().push(buf[..n].to_vec());
        }
    });
    (port, packets, identities)
}

#[test]
fn the_stream_packet_is_huestream_v2() {
    let p = hue_stream_packet(AREA, 7, &[(0, [255, 0, 0]), (3, [0, 128, 255])]);
    assert_eq!(&p[..9], b"HueStream");
    assert_eq!(&p[9..11], &[2, 0], "version 2.0");
    assert_eq!((p[11], p[12], p[13], p[14], p[15]), (7, 0, 0, 0, 0), "sequence, reserved, RGB colour space, reserved");
    assert_eq!(&p[16..52], AREA.as_bytes());
    assert_eq!(p.len(), 52 + 2 * 7);
    assert_eq!(&p[52..59], &[0, 0xFF, 0xFF, 0, 0, 0, 0], "channel 0: red at 16 bits");
    assert_eq!(&p[59..66], &[3, 0, 0, 0x80, 0x80, 0xFF, 0xFF], "channel 3: 128 -> 0x8080, 255 -> 0xFFFF");
    assert_eq!(hue_stream_packet(AREA, 0, &(0..30).map(|i| (i, [0, 0, 0])).collect::<Vec<_>>()).len(), 52 + 20 * 7, "at most 20 channels");
}

#[test]
fn the_client_key_is_hex() {
    assert_eq!(parse_client_key(CLIENT_KEY).unwrap().len(), 16);
    assert_eq!(parse_client_key("0aFF").unwrap(), vec![0x0A, 0xFF]);
    assert!(parse_client_key("xyz").is_err() && parse_client_key("").is_err() && parse_client_key("abc").is_err());
}

#[tokio::test]
async fn an_entertainment_area_streams_over_a_real_dtls_psk_connection() {
    let actions: Arc<Mutex<Vec<String>>> = Arc::default();
    let http = serve_with_headers(bridge_rest(actions.clone())).await;
    let (dtls_port, packets, identities) = fake_stream_endpoint(parse_client_key(CLIENT_KEY).unwrap()).await;
    let cfg = HueEntertainmentConfig { scheme: "http".into(), rest_port: Some(http), dtls_port, ..HueEntertainmentConfig::new("127.0.0.1", "good-key", CLIENT_KEY) };
    let mut devs = HueEntertainmentBackend { bridges: vec![cfg] }.discover(Duration::from_secs(2)).await.unwrap();
    assert_eq!(devs.len(), 1);
    let info = devs[0].info().clone();
    assert_eq!(info.name, "TV");
    let Shape::Points(p) = &info.channels[0].shape else { panic!("a point cloud") };
    assert_eq!(p.len(), 3);
    assert!(p[0][0] < 0.2 && p[1][0] > 0.8 && p[0][1] < 0.2 && p[2][1] > 0.8, "left/right across the top, a lamp low in the middle: {p:?}");
    assert_eq!(info.channels[0].caps.max_fps, 25.0);

    let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::matrix(20, 10);
    f.fill_rect(0, 0, 10, 10, Color::RED);
    f.fill_rect(10, 0, 10, 10, Color::BLUE);
    fixture.present(&f);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(identities.lock().unwrap().first().map(String::as_str), Some(APP_ID), "the PSK identity is the application id from /auth/v1");
    assert_eq!(actions.lock().unwrap().first().map(String::as_str), Some("start"));
    let packets = packets.lock().unwrap();
    let p = packets.last().expect("a stream packet reached the bridge");
    assert_eq!(&p[..9], b"HueStream");
    assert_eq!(&p[16..52], AREA.as_bytes());
    let channel = |i: usize| (p[52 + i * 7], [u16::from_be_bytes([p[53 + i * 7], p[54 + i * 7]]), u16::from_be_bytes([p[55 + i * 7], p[56 + i * 7]]), u16::from_be_bytes([p[57 + i * 7], p[58 + i * 7]])]);
    assert_eq!(channel(0), (0, [0xFFFF, 0, 0]), "the left lamp is red");
    assert_eq!(channel(1), (1, [0, 0, 0xFFFF]), "the right lamp is blue");
}

#[tokio::test]
async fn a_wrong_client_key_fails_the_handshake_with_a_message_about_the_key() {
    let actions: Arc<Mutex<Vec<String>>> = Arc::default();
    let http = serve_with_headers(bridge_rest(actions)).await;
    let (dtls_port, packets, _) = fake_stream_endpoint(parse_client_key(CLIENT_KEY).unwrap()).await;
    let wrong = "FFEEDDCCBBAA99887766554433221100";
    let cfg = HueEntertainmentConfig { scheme: "http".into(), rest_port: Some(http), dtls_port, ..HueEntertainmentConfig::new("127.0.0.1", "good-key", wrong) };
    let mut devs = HueEntertainmentBackend { bridges: vec![cfg] }.discover(Duration::from_secs(2)).await.unwrap();
    let started = std::time::Instant::now();
    let err = devs[0].connect().await.unwrap_err();
    assert!(err.to_string().to_lowercase().contains("client key") || err.to_string().contains("timed out"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(12));
    assert!(packets.lock().unwrap().is_empty(), "nothing streams without a handshake");
}
