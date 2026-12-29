//! The master side of sound: recordings from other computers (and this one) become the [`AudioFrame`]s sound effects react to.
//!
//! Each source is recorded where it is (a slave records its own microphone or what it is playing, compresses it and sends it), decoded and
//! analysed here. Several sources at once are combined: the loudest of each band, the loudest level, and a beat if any of them has one.

use crate::client::{handshake, RemoteConfig};
use crate::proto::*;
use audio::{Analyzer, AnalyzerConfig, Codec};
use rgb::AudioFrame;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

/// Where sound comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum AudioFrom {
    /// This computer: `default`, `loopback`, or a device name.
    Local(String),
    /// A slave's sound device (`default`, `loopback`, a name from its list, or [`TEST_TONE`](crate::server::TEST_TONE)).
    Remote(RemoteConfig, String),
}

impl AudioFrom {
    /// `local=loopback`, `192.168.1.20=loopback`, `192.168.1.20:49300=Monitor of Speakers`, `pc` (a configured slave by its name) alone means its
    /// `loopback`. `remotes` are the slaves that are configured: they supply the port and token.
    pub fn parse(spec: &str, remotes: &[RemoteConfig], fallback_token: &Option<String>) -> Option<AudioFrom> {
        let (who, source) = spec.split_once('=').map(|(w, s)| (w.trim(), s.trim())).unwrap_or((spec.trim(), "loopback"));
        let source = if source.is_empty() { "loopback" } else { source };
        if who.is_empty() {
            return None;
        }
        if who.eq_ignore_ascii_case("local") {
            return Some(AudioFrom::Local(source.to_string()));
        }
        let (host, port) = match who.rsplit_once(':') {
            Some((h, p)) if p.parse::<u16>().is_ok() => (h, p.parse::<u16>().ok()),
            _ => (who, None),
        };
        let known = remotes.iter().find(|r| (r.host == host && port.is_none_or(|p| p == r.port)) || r.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(who)));
        let cfg = match known {
            Some(r) => r.clone(),
            None => RemoteConfig { host: host.to_string(), port: port.unwrap_or(DEFAULT_PORT), token: fallback_token.clone(), name: None },
        };
        Some(AudioFrom::Remote(cfg, source.to_string()))
    }

    fn label(&self) -> String {
        match self {
            AudioFrom::Local(s) => format!("this computer ({s})"),
            AudioFrom::Remote(c, s) => format!("{}:{} ({s})", c.host, c.port),
        }
    }
}

/// The sound devices a slave can record.
pub async fn list_audio(cfg: &RemoteConfig) -> rgb::Result<Vec<WireAudio>> {
    Ok(handshake(cfg).await?.2.audio)
}

/// Running sources, combined. Drop it to stop recording.
pub struct AudioHub {
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for AudioHub {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// How long a source's last frame still counts when others arrive.
const STALE: Duration = Duration::from_millis(400);

fn combine(frames: &[Option<(Instant, AudioFrame)>]) -> Option<AudioFrame> {
    let now = Instant::now();
    let mut live = frames.iter().flatten().filter(|(t, _)| now.duration_since(*t) < STALE).map(|(_, f)| f);
    let mut out = live.next()?.clone();
    for f in live {
        for (a, b) in out.bands.iter_mut().zip(&f.bands) {
            *a = a.max(*b);
        }
        out.level = out.level.max(f.level);
        out.peak = out.peak.max(f.peak);
        out.beat |= f.beat;
        out.beat_strength = out.beat_strength.max(f.beat_strength);
        out.at = out.at.max(f.at);
    }
    Some(out)
}

impl AudioHub {
    /// Starts every source on the current tokio runtime; the combined frames come out of the returned channel. A source that cannot be reached is
    /// tried again every few seconds, so a slave that starts later is picked up.
    pub fn start(sources: Vec<AudioFrom>, bands: usize, rate: u32) -> (AudioHub, mpsc::UnboundedReceiver<AudioFrame>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let latest: Arc<Mutex<Vec<Option<(Instant, AudioFrame)>>>> = Arc::new(Mutex::new(vec![None; sources.len()]));
        let mut tasks = Vec::new();
        for (i, source) in sources.into_iter().enumerate() {
            let (tx, latest) = (tx.clone(), latest.clone());
            tasks.push(tokio::spawn(async move {
                let (frames_tx, mut frames_rx) = mpsc::unbounded_channel::<AudioFrame>();
                let label = source.label();
                let feeder = tokio::spawn(async move {
                    match source {
                        AudioFrom::Local(name) => local(name, bands, frames_tx).await,
                        AudioFrom::Remote(cfg, name) => remote(cfg, name, bands, rate, frames_tx).await,
                    }
                });
                while let Some(f) = frames_rx.recv().await {
                    let merged = {
                        let mut l = latest.lock().unwrap();
                        l[i] = Some((Instant::now(), f));
                        combine(&l)
                    };
                    if let Some(m) = merged {
                        if tx.send(m).is_err() {
                            break;
                        }
                    }
                }
                debug!(source = %label, "audio source ended");
                feeder.abort();
            }));
        }
        (AudioHub { tasks }, rx)
    }
}

async fn local(name: String, bands: usize, out: mpsc::UnboundedSender<AudioFrame>) {
    let source = audio::Source::parse(&name);
    let started = tokio::task::spawn_blocking(move || audio::Capture::start(source, move |c| c.bands = bands)).await;
    match started {
        Ok(Ok(mut capture)) => {
            info!(source = %name, "recording this computer's sound for the effects");
            while let Some(f) = capture.frames.recv().await {
                if out.send(f).is_err() {
                    break;
                }
            }
        }
        Ok(Err(e)) => warn!(source = %name, "no sound from this computer: {e}"),
        Err(_) => {}
    }
}

async fn remote(cfg: RemoteConfig, source: String, bands: usize, rate: u32, out: mpsc::UnboundedSender<AudioFrame>) {
    let mut failing = false;
    loop {
        match remote_once(&cfg, &source, bands, rate, &out).await {
            Ok(()) => return,
            Err(e) => {
                if !failing {
                    warn!(slave = %format!("{}:{}", cfg.host, cfg.port), "no sound from the slave: {e}; trying again");
                }
                failing = true;
            }
        }
        if out.is_closed() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// One connection's worth: ends with `Ok` when the receiver is gone, with an error when the link breaks or the slave refuses.
async fn remote_once(cfg: &RemoteConfig, source: &str, bands: usize, rate: u32, out: &mpsc::UnboundedSender<AudioFrame>) -> rgb::Result<()> {
    let (mut rd, mut wr, welcome) = handshake(cfg).await?;
    write_message(&mut wr, KIND_CONTROL, &json(&Control::AudioStart { stream: 0, source: source.to_string(), rate, codec: Codec::Adpcm as u8 })).await?;
    info!(slave = %welcome.name, source, "asked the slave for its sound");
    let mut analyzer: Option<Analyzer> = None;
    let mut last_sequence: Option<u32> = None;
    loop {
        let (kind, body) = read_message(&mut rd).await?;
        match kind {
            KIND_REPLY => match parse::<Reply>(&body)? {
                Reply::AudioStarted { rate, .. } => {
                    let mut cfg = AnalyzerConfig::new(rate);
                    cfg.bands = bands;
                    // a low sample rate has no treble: keep the top band inside what there is
                    cfg.max_hz = cfg.max_hz.min(rate as f32 * 0.45);
                    analyzer = Some(Analyzer::new(cfg));
                }
                Reply::AudioFailed { reason, .. } => return Err(rgb::Error::Other(reason)),
                _ => {}
            },
            KIND_AUDIO => {
                let p = AudioPacket::decode(&body)?;
                // a packet that arrives late or twice is not worth analysing
                if last_sequence.is_some_and(|l| p.sequence.wrapping_sub(l) as i32 <= 0) {
                    continue;
                }
                last_sequence = Some(p.sequence);
                let (Some(analyzer), Some(codec)) = (analyzer.as_mut(), Codec::from_byte(p.codec)) else { continue };
                let Some(samples) = audio::codec::decode(codec, &p.data, p.samples as usize) else { continue };
                for mut f in analyzer.push(&samples) {
                    f.at = SystemTime::now();
                    if out.send(f).is_err() {
                        return Ok(());
                    }
                }
            }
            _ => {}
        }
    }
}
