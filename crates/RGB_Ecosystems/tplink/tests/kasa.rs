use rgb::{Backend, Color, ColorModel, Fixture, FixtureConfig, Frame};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tplink::{KasaConfig, TpLinkBackend};

/// The cipher written out independently, from the protocol description: ciphertext[i] = plaintext[i] ^ ciphertext[i-1].
fn xor_encrypt(p: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    for (i, b) in p.iter().enumerate() {
        out.push(b ^ if i == 0 { 171 } else { out[i - 1] });
    }
    out
}

#[test]
fn the_cipher_matches_the_published_form_and_round_trips() {
    let text = br#"{"system":{"get_sysinfo":{}}}"#;
    assert_eq!(tplink::encrypt(text), xor_encrypt(text));
    assert_eq!(&tplink::encrypt(text)[..4], &[0xD0, 0xF2, 0x81, 0xF8], "the well-known start of the sysinfo probe");
    assert_eq!(tplink::decrypt(&tplink::encrypt(text)), text);
}

#[test]
fn colour_bulbs_take_hsb_and_black_means_off() {
    let v: serde_json::Value = serde_json::from_str(&tplink::light_state(&rgb::Pixels::Rgb(vec![[0, 128, 0]])).unwrap()).unwrap();
    let s = &v["smartlife.iot.smartbulb.lightingservice"]["transition_light_state"];
    assert_eq!((s["hue"].as_u64(), s["saturation"].as_u64(), s["brightness"].as_u64(), s["on_off"].as_u64()), (Some(120), Some(100), Some(50), Some(1)));
    let off: serde_json::Value = serde_json::from_str(&tplink::light_state(&rgb::Pixels::Rgb(vec![[0, 0, 0]])).unwrap()).unwrap();
    assert_eq!(off["smartlife.iot.smartbulb.lightingservice"]["transition_light_state"]["on_off"], 0);
}

#[tokio::test]
async fn discovery_reads_sysinfo_and_commands_travel_over_tcp_with_replies_consumed() {
    // UDP: answers the broadcast probe like a KL130 and a smart plug
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let udp_addr = udp.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = [0u8; 512];
        let (n, from) = udp.recv_from(&mut buf).await.unwrap();
        assert_eq!(tplink::decrypt(&buf[..n]), br#"{"system":{"get_sysinfo":{}}}"#);
        let info = r#"{"system":{"get_sysinfo":{"alias":"Desk bulb","mic_type":"IOT.SMARTBULB","is_color":1,"is_variable_color_temp":1,"model":"KL130(EU)"}}}"#;
        udp.send_to(&tplink::encrypt(info.as_bytes()), from).await.unwrap();
    });
    let found = TpLinkBackend { devices: vec![], broadcast: Some(udp_addr) }.discover(Duration::from_millis(400)).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].info().name.as_str(), found[0].info().channels[0].caps.color), ("Desk bulb", ColorModel::Rgb));

    // TCP: a bulb that decodes length-prefixed commands and answers each
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tcp.local_addr().unwrap();
    let got: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let g2 = got.clone();
    tokio::spawn(async move {
        let (mut s, _) = tcp.accept().await.unwrap();
        loop {
            let mut len = [0u8; 4];
            if s.read_exact(&mut len).await.is_err() {
                return;
            }
            let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
            s.read_exact(&mut body).await.unwrap();
            g2.lock().unwrap().push(serde_json::from_slice(&tplink::decrypt(&body)).unwrap());
            let reply = r#"{"smartlife.iot.smartbulb.lightingservice":{"transition_light_state":{"err_code":0}}}"#;
            let mut out = (reply.len() as u32).to_be_bytes().to_vec();
            out.extend(tplink::encrypt(reply.as_bytes()));
            s.write_all(&out).await.unwrap();
        }
    });
    let mut devs = TpLinkBackend { devices: vec![KasaConfig::new("Lamp", addr)], broadcast: None }.discover(Duration::from_millis(100)).await.unwrap();
    let fixture = Fixture::spawn(devs.remove(0), FixtureConfig::default());
    let mut f = Frame::single();
    for i in 0..4 {
        f[0] = Color::hsv(i as f32 * 0.2, 1.0, 1.0);
        fixture.present(&f);
        tokio::time::sleep(Duration::from_millis(160)).await;
    }
    let got = got.lock().unwrap();
    assert!(got.len() >= 3, "{} commands", got.len());
    assert_eq!(got[0]["smartlife.iot.smartbulb.lightingservice"]["transition_light_state"]["hue"], 0);
}
