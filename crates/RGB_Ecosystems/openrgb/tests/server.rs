//! A fake OpenRGB server that speaks the SDK protocol: one keyboard-like controller with a linear zone and a 2x2 matrix
//! zone whose LED map is not row-major.

use openrgb::{OpenRgbBackend, OpenRgbConfig};
use rgb::{Backend, Color, Fixture, FixtureConfig, Frame};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn s(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&((text.len() + 1) as u16).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    out.push(0);
}

/// Controller data as an OpenRGB 0.9 server writes it for protocol 3.
fn controller() -> Vec<u8> {
    let mut b = vec![0u8; 4]; // size, patched below
    b.extend_from_slice(&6i32.to_le_bytes()); // type: keyboard
    for t in ["Test Keyboard", "Acme", "A fake keyboard", "1.0", "SN123", "HID: /dev/hidraw9"] {
        s(&mut b, t);
    }
    b.extend_from_slice(&1u16.to_le_bytes()); // one mode
    b.extend_from_slice(&0i32.to_le_bytes()); // active mode
    s(&mut b, "Direct");
    for v in [0u32, 0x20 | 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] {
        b.extend_from_slice(&v.to_le_bytes()); // value, flags, speed min/max, brightness min/max, colors min/max, speed, brightness, direction, colour mode
    }
    b.extend_from_slice(&0u16.to_le_bytes()); // mode colours
    b.extend_from_slice(&2u16.to_le_bytes()); // two zones
    // zone 0: linear, 5 LEDs
    s(&mut b, "Underglow");
    for v in [1u32, 5, 5, 5] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&0u16.to_le_bytes());
    // zone 1: matrix 2 wide x 2 high, LEDs wired in a Z/mirror order: map = [[0, 1], [3, 2]]
    s(&mut b, "Keys");
    for v in [2u32, 4, 4, 4] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&(4 + 4 + 16u16).to_le_bytes());
    for v in [2u32, 2, 0, 1, 3, 2] {
        b.extend_from_slice(&v.to_le_bytes()); // height, width, map
    }
    b.extend_from_slice(&9u16.to_le_bytes()); // LEDs
    for i in 0..9 {
        s(&mut b, &format!("LED {i}"));
        b.extend_from_slice(&0u32.to_le_bytes());
    }
    b.extend_from_slice(&0u16.to_le_bytes()); // colours
    let n = b.len() as u32;
    b[..4].copy_from_slice(&n.to_le_bytes());
    b
}

#[derive(Debug, PartialEq)]
struct ZoneUpdate {
    device: u32,
    zone: u32,
    colors: Vec<[u8; 3]>,
}

async fn serve() -> (u16, Arc<Mutex<Vec<ZoneUpdate>>>, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let updates: Arc<Mutex<Vec<ZoneUpdate>>> = Arc::default();
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let (u2, l2) = (updates.clone(), log.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let (updates, log) = (u2.clone(), l2.clone());
            tokio::spawn(async move {
                loop {
                    let mut h = [0u8; 16];
                    if sock.read_exact(&mut h).await.is_err() {
                        return;
                    }
                    assert_eq!(&h[..4], b"ORGB");
                    let u = |o: usize| u32::from_le_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
                    let (device, id, size) = (u(4), u(8), u(12));
                    let mut body = vec![0u8; size as usize];
                    sock.read_exact(&mut body).await.unwrap();
                    let reply = |payload: Vec<u8>| {
                        let mut p = b"ORGB".to_vec();
                        p.extend_from_slice(&device.to_le_bytes());
                        p.extend_from_slice(&id.to_le_bytes());
                        p.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                        p.extend(payload);
                        p
                    };
                    match id {
                        50 => log.lock().unwrap().push(format!("client name: {}", String::from_utf8_lossy(&body).trim_end_matches('\0'))),
                        40 => sock.write_all(&reply(5u32.to_le_bytes().to_vec())).await.unwrap(), // newer than us: we must cope
                        0 => sock.write_all(&reply(1u32.to_le_bytes().to_vec())).await.unwrap(),
                        1 => {
                            assert_eq!(body, 3u32.to_le_bytes(), "the client asks for protocol 3 data");
                            // a notification in between must not confuse the client
                            sock.write_all(&{
                                let mut p = b"ORGB".to_vec();
                                p.extend_from_slice(&[0, 0, 0, 0, 100, 0, 0, 0, 0, 0, 0, 0]);
                                p
                            })
                            .await
                            .unwrap();
                            sock.write_all(&reply(controller())).await.unwrap();
                        }
                        1100 => log.lock().unwrap().push(format!("custom mode on device {device}")),
                        1051 => {
                            let zone = u32::from_le_bytes(body[4..8].try_into().unwrap());
                            let n = u16::from_le_bytes(body[8..10].try_into().unwrap()) as usize;
                            assert_eq!(u32::from_le_bytes(body[..4].try_into().unwrap()) as usize, body.len(), "the data size covers the whole payload");
                            let colors = body[10..].chunks_exact(4).take(n).map(|c| [c[0], c[1], c[2]]).collect();
                            updates.lock().unwrap().push(ZoneUpdate { device, zone, colors });
                        }
                        other => panic!("unexpected request {other}"),
                    }
                }
            });
        }
    });
    (port, updates, log)
}

#[tokio::test]
async fn discovers_controllers_and_drives_each_zone_in_the_devices_led_order() {
    let (port, updates, log) = serve().await;
    let backend = OpenRgbBackend { servers: vec![OpenRgbConfig { port, ..Default::default() }] };
    let devices = backend.discover(Duration::from_secs(2)).await.unwrap();
    assert_eq!(devices.len(), 1);
    let info = devices[0].info().clone();
    assert_eq!((info.name.as_str(), info.backend), ("Test Keyboard", "openrgb"));
    assert_eq!(info.channels.iter().map(|c| (c.name.as_str(), c.shape.len())).collect::<Vec<_>>(), vec![("Underglow", 5), ("Keys", 4)]);
    assert!(matches!(info.channels[1].shape, rgb::Shape::Matrix { width: 2, height: 2 }));

    let mut devices = devices;
    let fixture = Fixture::spawn(devices.remove(0), FixtureConfig::default());
    let mut glow = Frame::strip(5);
    glow.fill(Color::new(0.0, 1.0, 0.0));
    let mut keys = Frame::matrix(2, 2); // logical row-major: red, green / blue, white
    keys[(0, 0)] = Color::RED;
    keys[(1, 0)] = Color::new(0.0, 1.0, 0.0);
    keys[(0, 1)] = Color::BLUE;
    keys[(1, 1)] = Color::WHITE;
    fixture.present_all([&glow, &keys]);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let updates = updates.lock().unwrap();
    let u0 = updates.iter().find(|u| u.zone == 0).expect("underglow update");
    assert_eq!((u0.device, u0.colors.len()), (0, 5));
    assert!(u0.colors.iter().all(|c| *c == [0, 255, 0]));
    let u1 = updates.iter().find(|u| u.zone == 1).expect("keys update");
    // map [[0, 1], [3, 2]]: LED 0 = (0,0) red, LED 1 = (1,0) green, LED 2 = (1,1) white, LED 3 = (0,1) blue
    assert_eq!(u1.colors, vec![[255, 0, 0], [0, 255, 0], [255, 255, 255], [0, 0, 255]]);
    let log = log.lock().unwrap();
    assert!(log.contains(&"client name: Spectrify".to_string()) && log.contains(&"custom mode on device 0".to_string()), "{log:?}");
}

#[tokio::test]
async fn an_absent_server_is_a_quiet_empty_result() {
    let backend = OpenRgbBackend { servers: vec![OpenRgbConfig { port: 1, ..Default::default() }] };
    assert!(backend.discover(Duration::from_millis(500)).await.unwrap().is_empty());
}
