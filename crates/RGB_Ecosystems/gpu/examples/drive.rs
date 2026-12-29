//! Lights the first graphics card found: `cargo run -p gpu --example drive -- <RRGGBB> <seconds>`. Restores the card's own lighting afterwards.
use gpu::smbus::I2cDev;
use rgb::{ChannelFrame, Device, Pixels, Submission};
use std::time::Duration;

#[tokio::main]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let hex = u32::from_str_radix(a.get(1).expect("RRGGBB"), 16).expect("hex");
    let secs: u64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
    let c = [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8];
    let mut devices = rgb::Backend::discover(&gpu::GpuBackend::default(), Duration::from_secs(5)).await.unwrap();
    let dev = devices.first_mut().expect("no graphics card lighting found");
    println!("found: {} / {}", dev.info().name, dev.info().model.clone().unwrap_or_default());
    let flag = |label: &str| {
        let card = gpu::pci::scan(std::path::Path::new("/sys"), std::path::Path::new("/dev")).remove(0);
        let mut bus = I2cDev::open(&card.lighting_buses()[0].dev.to_string_lossy()).unwrap();
        println!("  {label}: direct flag = {:?}", gpu::ene::read_direct(&mut bus, 0x67));
    };
    flag("before");
    dev.connect().await.unwrap();
    let leds = match &dev.info().channels[0].shape {
        rgb::Shape::Strip { len } => *len,
        _ => 1,
    };
    dev.submit(&Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(vec![c; leds]) }], at: None }).await.unwrap();
    println!("  {leds} LEDs set to {:02x}{:02x}{:02x} for {secs}s", c[0], c[1], c[2]);
    flag("while driving");
    tokio::time::sleep(Duration::from_secs(secs)).await;
    dev.disconnect().await;
    flag("after");
}
