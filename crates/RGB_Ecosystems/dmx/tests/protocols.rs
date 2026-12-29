use dmx::{artnet_packet, sacn_multicast, sacn_packet, DmxBackend, DmxConfig};
use rgb::{Backend, Color, Fixture, FixtureConfig, Frame};
use std::time::Duration;
use tokio::net::UdpSocket;

/// An independent reading of an E1.31 data packet, straight from the spec's field table.
struct Sacn {
    cid: [u8; 16],
    source: String,
    priority: u8,
    sequence: u8,
    universe: u16,
    start_code: u8,
    data: Vec<u8>,
}

fn decode_sacn(p: &[u8]) -> Sacn {
    let be16 = |o: usize| u16::from_be_bytes([p[o], p[o + 1]]);
    assert_eq!(be16(0), 0x0010, "preamble size");
    assert_eq!(&p[4..16], b"ASC-E1.17\0\0\0");
    assert_eq!(be16(16), 0x7000 | (p.len() - 16) as u16, "root PDU length");
    assert_eq!(&p[18..22], &[0, 0, 0, 4], "root vector");
    assert_eq!(be16(38), 0x7000 | (p.len() - 38) as u16, "framing PDU length");
    assert_eq!(&p[40..44], &[0, 0, 0, 2], "framing vector");
    assert_eq!(be16(115), 0x7000 | (p.len() - 115) as u16, "DMP PDU length");
    assert_eq!((p[117], p[118]), (0x02, 0xA1));
    assert_eq!((be16(119), be16(121)), (0, 1));
    assert_eq!(be16(123) as usize, p.len() - 125, "property value count includes the start code");
    Sacn {
        cid: p[22..38].try_into().unwrap(),
        source: String::from_utf8_lossy(&p[44..108]).trim_end_matches('\0').to_string(),
        priority: p[108],
        sequence: p[111],
        universe: be16(113),
        start_code: p[125],
        data: p[126..].to_vec(),
    }
}

#[test]
fn sacn_packets_decode_against_the_spec_layout() {
    let data: Vec<u8> = (0..510u32).map(|i| i as u8).collect();
    let p = sacn_packet([7; 16], "Spectrify", 120, 0x0102, 9, &data);
    assert_eq!(p.len(), 126 + 510);
    let d = decode_sacn(&p);
    assert_eq!((d.cid, d.source.as_str(), d.priority, d.sequence, d.universe, d.start_code), ([7; 16], "Spectrify", 120, 9, 0x0102, 0));
    assert_eq!(d.data, data);
    assert_eq!(sacn_multicast(0x0102).to_string(), "239.255.1.2:5568");
    assert_eq!(sacn_packet([0; 16], "x", 100, 1, 0, &vec![0; 600]).len(), 126 + 512, "never more than 512 channels");
}

#[test]
fn artnet_packets_have_the_artdmx_layout() {
    let p = artnet_packet(0x1234, 5, &[1, 2, 3]);
    assert_eq!(&p[..8], b"Art-Net\0");
    assert_eq!(u16::from_le_bytes([p[8], p[9]]), 0x5000);
    assert_eq!(u16::from_be_bytes([p[10], p[11]]), 14);
    assert_eq!((p[12], p[13], p[14], p[15]), (5, 0, 0x34, 0x12));
    assert_eq!(u16::from_be_bytes([p[16], p[17]]), 4, "odd lengths are padded to even");
    assert_eq!(&p[18..], &[1, 2, 3, 0]);
}

#[tokio::test]
async fn long_strips_continue_in_the_next_universe_in_both_protocols() {
    for artnet in [false, true] {
        let rx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dest = rx.local_addr().unwrap();
        let mut cfg = if artnet { DmxConfig::artnet("Wall", dest, 4, 400) } else { DmxConfig::sacn("Wall", 4, 400) };
        cfg.dest = Some(dest);
        cfg.order = rgb::ColorOrder::Grb;
        let mut devs = DmxBackend { devices: vec![cfg] }.discover(Duration::from_secs(1)).await.unwrap();
        let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
        let mut f = Frame::strip(400);
        f.fill(Color::new(1.0, 0.0, 0.0));
        fixture.present(&f);
        let mut got = Vec::new();
        let mut buf = [0u8; 1024];
        for _ in 0..3 {
            let n = tokio::time::timeout(Duration::from_secs(2), rx.recv(&mut buf)).await.unwrap().unwrap();
            got.push(buf[..n].to_vec());
        }
        // 400 pixels: 170 + 170 + 60 pixels in universes 4, 5, 6
        let (universes, lengths): (Vec<u16>, Vec<usize>) = got
            .iter()
            .map(|p| {
                if artnet {
                    (u16::from_le_bytes([p[14], p[15]]), (u16::from_be_bytes([p[16], p[17]])) as usize)
                } else {
                    let d = decode_sacn(p);
                    (d.universe, d.data.len())
                }
            })
            .unzip();
        assert_eq!((universes, lengths), (vec![4, 5, 6], vec![510, 510, 180]), "artnet={artnet}");
        let first_pixel = if artnet { &got[0][18..21] } else { &got[0][126..129] };
        assert_eq!(first_pixel, &[0, 255, 0], "GRB order: red is [0, 255, 0] on the wire (artnet={artnet})");
    }
}
