//! Lights each Razer device the backend finds, one at a time, in a different colour: `cargo run -p razer --example drive -- <seconds>`.
use rgb::{Backend, ChannelFrame, Device, Pixels, Shape, Submission};
use std::time::Duration;

#[tokio::main]
async fn main() {
    let secs: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(4);
    let backend = razer::RazerBackend::new(razer::RazerConfig::default());
    let mut devices = backend.discover(Duration::from_secs(5)).await.unwrap();
    println!("{} devices found", devices.len());
    let colours = [[255u8, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]];
    for (n, dev) in devices.iter_mut().enumerate() {
        let c = colours[n % colours.len()];
        let info = dev.info().clone();
        let pixels = match &info.channels[0].shape {
            Shape::Single => 1,
            Shape::Strip { len } => *len,
            Shape::Matrix { width, height } => width * height,
            Shape::Points(p) => p.len(),
        };
        println!("{}: {} -> {:02x}{:02x}{:02x} on {pixels} lights for {secs}s", info.name, info.id, c[0], c[1], c[2]);
        if let Err(e) = dev.connect().await {
            println!("  connect failed: {e}");
            continue;
        }
        match dev.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![c; pixels]) }], at: None }).await {
            Ok(()) => println!("  sent"),
            Err(e) => println!("  submit failed: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(secs)).await;
        dev.disconnect().await;
    }
}
