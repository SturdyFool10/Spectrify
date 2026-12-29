//! `cargo run -p audio --example record [SOURCE]`: records a second from a source (`loopback`, `default`, or a name from `list`) and prints how loud it was.
#[tokio::main]
async fn main() {
    let source = audio::Source::parse(&std::env::args().nth(1).unwrap_or_else(|| "loopback".into()));
    let mut r = match audio::Recorder::start(source) {
        Ok(r) => r,
        Err(e) => return eprintln!("could not record: {e}"),
    };
    let (mut n, mut sum, mut peak) = (0usize, 0.0f64, 0.0f32);
    let end = tokio::time::Instant::now() + std::time::Duration::from_secs(1);
    while let Ok(Some(chunk)) = tokio::time::timeout_at(end, r.chunks.recv()).await {
        for s in chunk {
            n += 1;
            sum += (s * s) as f64;
            peak = peak.max(s.abs());
        }
    }
    println!("{n} samples at {} Hz, rms {:.4}, peak {peak:.3}", r.sample_rate, (sum / n.max(1) as f64).sqrt());
}
