use rgb::{Backend, Color, Fixture, FixtureConfig, Frame};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use wled::{ddp_packets, WledBackend, WledConfig};

#[test]
fn ddp_framing_matches_the_protocol() {
    let data: Vec<u8> = (0..3000u32).map(|i| i as u8).collect(); // 1000 pixels: three packets
    let packets = ddp_packets(&data, 3);
    assert_eq!(packets.len(), 3);
    for (i, p) in packets.iter().enumerate() {
        assert_eq!(p[0] & 0xC0, 0x40, "version 1");
        assert_eq!(p[0] & 1, u8::from(i == 2), "push only on the last packet");
        assert_eq!((p[1], p[2], p[3]), (4, 0x0B, 1));
        assert_eq!(u32::from_be_bytes(p[4..8].try_into().unwrap()) as usize, i * 1440);
        assert_eq!(u16::from_be_bytes(p[8..10].try_into().unwrap()) as usize, p.len() - 10);
    }
    assert_eq!(packets.iter().map(|p| p.len() - 10).sum::<usize>(), 3000);
    assert_eq!(packets.concat().len(), 3000 + 30);
}

/// Serves `/json/info` the way WLED does.
async fn http(info: &'static str) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).await.unwrap();
                assert!(String::from_utf8_lossy(&buf[..n]).starts_with("GET /json/info"));
                let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{info}", info.len());
                s.write_all(resp.as_bytes()).await.unwrap();
            });
        }
    });
    port
}

#[tokio::test]
async fn reads_the_led_count_from_the_controller_and_streams_ddp() {
    let http_port = http(r#"{"name":"Desk WLED","mac":"aabbccddeeff","leds":{"count":600}}"#).await;
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let ddp_port = udp.local_addr().unwrap().port();
    let cfg = WledConfig { http_port, ddp_port, ..WledConfig::new("127.0.0.1") };
    let mut devs = WledBackend { devices: vec![cfg], ..Default::default() }.discover(Duration::from_secs(2)).await.unwrap();
    let info = devs[0].info().clone();
    assert_eq!((info.name.as_str(), info.id.as_str(), info.channels[0].shape.len()), ("Desk WLED", "wled:aabbccddeeff", 600));
    let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::strip(600);
    f.fill(Color::new(0.0, 0.0, 1.0));
    fixture.present(&f);
    let mut got = vec![];
    let mut buf = [0u8; 2000];
    // 600 pixels = 1800 bytes = two packets, repeated by keepalive
    for _ in 0..2 {
        let n = tokio::time::timeout(Duration::from_secs(2), udp.recv(&mut buf)).await.unwrap().unwrap();
        got.push(buf[..n].to_vec());
    }
    assert_eq!((got[0].len() - 10, got[1].len() - 10), (1440, 360));
    assert_eq!((got[0][0] & 1, got[1][0] & 1), (0, 1));
    assert!(got[0][10..].chunks(3).all(|p| p == [0, 0, 255]));
}

#[tokio::test]
async fn given_leds_need_no_http_at_all() {
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let cfg = WledConfig { ddp_port: udp.local_addr().unwrap().port(), leds: Some(64), matrix: Some((8, 8)), name: Some("Panel".into()), http_port: 1, ..WledConfig::new("127.0.0.1") };
    let devs = WledBackend { devices: vec![cfg], ..Default::default() }.discover(Duration::from_secs(1)).await.unwrap();
    assert!(matches!(devs[0].info().channels[0].shape, rgb::Shape::Matrix { width: 8, height: 8 }));
}

#[tokio::test]
async fn controllers_announcing_over_mdns_are_found() {
    let Ok(daemon) = mdns_sd::ServiceDaemon::new() else { return };
    let Some(ip) = if_addrs::get_if_addrs().unwrap_or_default().into_iter().find_map(|i| match i.addr {
        if_addrs::IfAddr::V4(a) if !i.is_loopback() => Some(a.ip),
        _ => None,
    }) else {
        return;
    };
    let info = mdns_sd::ServiceInfo::new("_wled._tcp.local.", "WLED-Test", "wled-test.local.", ip.to_string().as_str(), 80, &[("mac", "aabbcc")][..]).unwrap();
    daemon.register(info).unwrap();
    let found = wled::find(Duration::from_secs(4)).await;
    let _ = daemon.shutdown();
    // a firewall or sandbox may drop multicast: the check only applies when it got through
    if let Some(f) = found.iter().find(|f| f.name.as_deref() == Some("WLED-Test")) {
        assert_eq!((f.host.as_str(), f.http_port), (ip.to_string().as_str(), 80));
    }
}
