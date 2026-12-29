use lifx_core::{BuildOptions, Message, RawMessage, HSBK};
use lifx::{LifxBackend, LifxConfig};
use rgb::{Backend, Color, Fixture, FixtureConfig, Frame};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::UdpSocket;

type Seen = Arc<Mutex<Vec<Message>>>;

/// A fake LIFX device. `zones`: a multizone strip with that many zones, else a plain bulb (which ignores zone queries).
async fn fake(zones: Option<u16>) -> (std::net::SocketAddr, Seen) {
    let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = sock.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let s2 = seen.clone();
    tokio::spawn(async move {
        let mut buf = [0u8; 2048];
        loop {
            let (n, from) = sock.recv_from(&mut buf).await.unwrap();
            let raw = RawMessage::unpack(&buf[..n]).unwrap();
            let opts = BuildOptions { target: Some(0xD073D5001122), ack_required: false, res_required: false, sequence: raw.frame_addr.sequence, source: raw.frame.source };
            match Message::from_raw(&raw).unwrap() {
                Message::GetService => {
                    let reply = RawMessage::build(&opts, Message::StateService { service: lifx_core::Service::UDP, port: addr.port() as u32 }).unwrap().pack().unwrap();
                    sock.send_to(&reply, from).await.unwrap();
                }
                Message::GetExtendedColorZone => {
                    if let Some(z) = zones {
                        let reply = RawMessage::build(&opts, Message::StateExtendedColorZones { zones_count: z, zone_index: 0, colors_count: z.min(82) as u8, colors: Box::new([HSBK { hue: 0, saturation: 0, brightness: 0, kelvin: 3500 }; 82]) }).unwrap().pack().unwrap();
                        sock.send_to(&reply, from).await.unwrap();
                    }
                }
                other => s2.lock().unwrap().push(other),
            }
        }
    });
    (addr, seen)
}

#[test]
fn rgb_becomes_16_bit_hsbk() {
    let red = lifx::to_hsbk([255, 0, 0]);
    assert_eq!((red.hue, red.saturation, red.brightness), (0, 65535, 65535));
    let green = lifx::to_hsbk([0, 128, 0]);
    assert_eq!((green.hue, green.saturation), (21845, 65535));
    assert!((green.brightness as i32 - 32896).abs() < 4);
}

#[tokio::test]
async fn broadcast_discovery_finds_a_bulb_with_its_id_and_drives_it() {
    let (addr, seen) = fake(None).await;
    let mut devs = LifxBackend { devices: vec![], broadcast: Some(addr) }.discover(Duration::from_millis(500)).await.unwrap();
    assert_eq!(devs.len(), 1);
    assert_eq!(devs[0].info().id, "lifx:d073d5001122", "identified by its id from the reply");
    assert!(matches!(devs[0].info().channels[0].shape, rgb::Shape::Single));
    let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    f[0] = Color::BLUE;
    fixture.present(&f);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let seen = seen.lock().unwrap();
    let Some(Message::LightSetColor { color, .. }) = seen.first() else { panic!("{seen:?}") };
    assert_eq!((color.hue, color.saturation, color.brightness), (43690, 65535, 65535));
}

#[tokio::test]
async fn a_multizone_strip_becomes_a_strip_updated_atomically() {
    let (addr, seen) = fake(Some(100)).await;
    let mut devs = LifxBackend { devices: vec![LifxConfig::new(addr.ip())].into_iter().map(|mut c| { c.addr = addr; c }).collect(), broadcast: None }.discover(Duration::from_secs(1)).await.unwrap();
    assert_eq!(devs[0].info().channels[0].shape.len(), 100);
    let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::strip(100);
    f.gradient(Color::RED, Color::BLUE);
    fixture.present(&f);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let seen = seen.lock().unwrap();
    // 100 zones = 82 + 18, applied only by the last message
    let parts: Vec<_> = seen.iter().filter_map(|m| if let Message::SetExtendedColorZones { apply, zone_index, colors_count, colors, .. } = m { Some((*apply as u8, *zone_index, *colors_count, colors[0].hue)) } else { None }).collect();
    assert_eq!(parts.iter().map(|p| (p.0, p.1, p.2)).collect::<Vec<_>>(), vec![(0, 0, 82), (1, 82, 18)]);
    assert!(parts[0].3 < 2000 || parts[0].3 > 63000, "the first zone is red (hue wraps at 65535): {}", parts[0].3);
}
