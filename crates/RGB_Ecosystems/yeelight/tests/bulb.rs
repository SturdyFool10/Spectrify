use rgb::{Color, Fixture, FixtureConfig, Frame};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use yeelight::{YeelightBackend, YeelightConfig};

/// A fake bulb. On `set_music` it connects back to the host and port it was given (like the real one) when
/// `reachable`, and records every command it receives on either connection as `(connection, line)`.
async fn bulb(reachable: bool) -> (std::net::SocketAddr, Arc<Mutex<Vec<(&'static str, serde_json::Value)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log: Arc<Mutex<Vec<(&'static str, serde_json::Value)>>> = Arc::default();
    let l2 = log.clone();
    tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let (r, mut w) = sock.into_split();
        let mut lines = BufReader::new(r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let v: serde_json::Value = serde_json::from_str(&line).unwrap();
            if v["method"] == "set_music" {
                w.write_all(b"{\"id\":0,\"result\":[\"ok\"]}\r\n").await.unwrap();
                if reachable {
                    let (host, port) = (v["params"][1].as_str().unwrap().to_string(), v["params"][2].as_u64().unwrap() as u16);
                    let music = TcpStream::connect((host.as_str(), port)).await.unwrap();
                    let log = l2.clone();
                    tokio::spawn(async move {
                        let mut lines = BufReader::new(music).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            log.lock().unwrap().push(("music", serde_json::from_str(&line).unwrap()));
                        }
                    });
                }
            } else {
                l2.lock().unwrap().push(("control", v));
            }
        }
    });
    (addr, log)
}

#[test]
fn colour_and_level_travel_in_one_scene_command() {
    let v: serde_json::Value = serde_json::from_str(&yeelight::scene(7, [0, 128, 0])).unwrap();
    assert_eq!((v["method"].as_str(), v["params"][0].as_str(), v["params"][1].as_u64(), v["params"][2].as_u64()), (Some("set_scene"), Some("color"), Some(0x00FF00), Some(50)));
    assert_eq!(serde_json::from_str::<serde_json::Value>(&yeelight::scene(1, [0, 0, 0])).unwrap()["method"], "set_power");
}

#[tokio::test]
async fn music_mode_gives_a_fast_unlimited_connection() {
    let (addr, log) = bulb(true).await;
    let mut devs = rgb::Backend::discover(&YeelightBackend { devices: vec![YeelightConfig::new("Strip", addr)], ..Default::default() }, Duration::from_secs(1)).await.unwrap();
    let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    for i in 0..6 {
        f[0] = Color::new(i as f32 / 5.0, 0.0, 0.0);
        fixture.present(&f);
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let log = log.lock().unwrap();
    let music = log.iter().filter(|(c, v)| *c == "music" && v["method"] == "set_scene").count();
    assert!(music >= 4, "several commands within a second on the music connection: {music} ({log:?})");
    assert!(log.iter().all(|(c, v)| !(*c == "control" && v["method"] == "set_scene")), "nothing animated goes over the limited connection");
}

#[tokio::test]
async fn without_music_mode_commands_are_throttled_to_the_bulbs_limit() {
    let (addr, log) = bulb(false).await;
    let mut cfg = YeelightConfig::new("Strip", addr);
    cfg.music_mode = false;
    let mut devs = rgb::Backend::discover(&YeelightBackend { devices: vec![cfg], ..Default::default() }, Duration::from_secs(1)).await.unwrap();
    let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    for i in 0..8 {
        f[0] = Color::new(0.1 + i as f32 / 10.0, 0.0, 0.0);
        fixture.present(&f);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let n = log.lock().unwrap().iter().filter(|(c, _)| *c == "control").count();
    assert!((1..=2).contains(&n), "{n} commands in 0.8 s over the plain connection");
}

#[tokio::test]
async fn bulbs_that_answer_the_ssdp_search_are_found_with_their_address() {
    let dev = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dest = dev.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        let (n, from) = dev.recv_from(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).contains("ST: wifi_bulb"));
        dev.send_to(b"HTTP/1.1 200 OK\r\nLocation: yeelight://192.168.1.239:55443\r\nmodel: color\r\nname: Desk\r\n\r\n", from).await.unwrap();
    });
    let found = yeelight::find_at(dest, Duration::from_millis(400)).await;
    assert_eq!((found.len(), found[0].name.as_str(), found[0].addr.to_string()), (1, "Desk", "192.168.1.239:55443".to_string()));
    let unnamed: std::collections::HashMap<String, String> = [("location".to_string(), "yeelight://10.0.0.2:55443".to_string()), ("model".to_string(), "stripe".to_string())].into();
    assert_eq!(yeelight::from_reply(&unnamed).unwrap().name, "Yeelight stripe");
    assert!(yeelight::from_reply(&[("location".to_string(), "http://x".to_string())].into()).is_none());
}
