//! Lights one header of the first ITE RGB Fusion 2 controller: `cargo run -p hid --example ite_header -- <header 1-8> <RRGGBB> <seconds>`.
use rgb::{ChannelFrame, Device, Pixels, Submission};
use std::time::Duration;

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let header: usize = a.get(1).and_then(|s| s.parse().ok()).expect("header 1-8");
    let hex = u32::from_str_radix(a.get(2).expect("RRGGBB"), 16).expect("hex colour");
    let secs: u64 = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(3);
    let colour = [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8];
    let found = hid::enumerate().into_iter().find(|l| matches!(l.protocol, hid::Protocol::Ite(_))).expect("no ITE controller found");
    println!("using {}", found.describe());
    let mut dev = hid::device_for(&found, &hid::HidConfig::default()).unwrap().expect("not drivable");
    dev.connect().await.unwrap();
    let frame = |c: [u8; 3]| Submission { frames: vec![ChannelFrame { channel: header - 1, pixels: Pixels::Rgb(vec![c]) }], at: None };
    dev.submit(&frame(colour)).await.unwrap();
    println!("header {header} set to {:02x}{:02x}{:02x} for {secs}s", colour[0], colour[1], colour[2]);
    tokio::time::sleep(Duration::from_secs(secs)).await;
    dev.disconnect().await;
}
