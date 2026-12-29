//! `cargo run -p remote --example hear -- SOURCE...`: prints what the sound effects would be given from these sources (`local=NAME`, `HOST=NAME`).
use remote::{AudioFrom, AudioHub};

#[tokio::main]
async fn main() {
    let specs: Vec<String> = std::env::args().skip(1).collect();
    let sources: Vec<AudioFrom> = specs.iter().filter_map(|s| AudioFrom::parse(s, &[], &None)).collect();
    println!("{sources:?}");
    let (_hub, mut frames) = AudioHub::start(sources, 16, 32_000);
    let end = tokio::time::Instant::now() + std::time::Duration::from_secs(4);
    let mut n = 0;
    while let Ok(Some(f)) = tokio::time::timeout_at(end, frames.recv()).await {
        n += 1;
        if n % 30 == 0 {
            println!("level {:.3} peak {:.3} beat {} bands {:?}", f.level, f.peak, f.beat, f.bands.iter().map(|b| (b * 100.0) as u32).collect::<Vec<_>>());
        }
    }
    println!("{n} frames");
}
