use hyperion::{HyperionBackend, HyperionConfig};
use rgb::{Backend, Color, Fixture, FixtureConfig, Frame};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

fn unbase64(s: &str) -> Vec<u8> {
    let val = |c: char| "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".find(c).unwrap() as u32;
    let mut out = Vec::new();
    for chunk in s.as_bytes().chunks(4) {
        let pad = chunk.iter().filter(|c| **c == b'=').count();
        let n = chunk.iter().filter(|c| **c != b'=').fold(0u32, |a, c| a << 6 | val(*c as char)) << (6 * pad);
        out.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
    }
    out
}

#[test]
fn base64_matches_the_rfc_vectors() {
    for (plain, enc) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
        assert_eq!(hyperion::base64(plain.as_bytes()), enc);
        assert_eq!(unbase64(enc), plain.as_bytes());
    }
}

#[tokio::test]
async fn frames_are_sent_as_image_commands_and_the_priority_is_cleared_on_disconnect() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let lines: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let l2 = lines.clone();
    tokio::spawn(async move {
        let (s, _) = l.accept().await.unwrap();
        let (r, mut w) = s.into_split();
        let mut r = BufReader::new(r).lines();
        while let Ok(Some(line)) = r.next_line().await {
            l2.lock().unwrap().push(serde_json::from_str(&line).unwrap());
            w.write_all(b"{\"success\":true}\n").await.unwrap();
        }
    });
    let cfg = HyperionConfig { port, width: 8, height: 4, priority: 60, ..HyperionConfig::new("TV", "127.0.0.1") };
    let mut devs = HyperionBackend { devices: vec![cfg] }.discover(Duration::from_secs(1)).await.unwrap();
    let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::matrix(8, 4);
    f.fill(Color::new(0.0, 0.0, 1.0));
    f[(0, 0)] = Color::RED;
    fixture.present(&f);
    tokio::time::sleep(Duration::from_millis(400)).await;
    {
        let lines = lines.lock().unwrap();
        let cmd = lines.iter().find(|l| l["command"] == "image").expect("an image command");
        assert_eq!((cmd["priority"].as_u64(), cmd["imagewidth"].as_u64(), cmd["imageheight"].as_u64()), (Some(60), Some(8), Some(4)));
        let data = unbase64(cmd["imagedata"].as_str().unwrap());
        assert_eq!(data.len(), 8 * 4 * 3);
        assert_eq!((&data[..3], &data[3..6]), (&[255u8, 0, 0][..], &[0u8, 0, 255][..]));
    }
    drop(fixture); // the last handle goes: the worker disconnects
    tokio::time::sleep(Duration::from_millis(400)).await;
    let lines = lines.lock().unwrap();
    assert_eq!(lines.last().unwrap(), &serde_json::json!({"command": "clear", "priority": 60}));
}
