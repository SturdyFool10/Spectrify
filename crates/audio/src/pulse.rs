//! Recording on Linux through PulseAudio / PipeWire's pulse interface, which is where the sound of an *output* (a monitor source: "what the
//! speakers play") lives. ALSA, which cpal uses, cannot see those. The audio is read from `parec`, one process per recording, so any number of
//! sources can be recorded at once.

use crate::capture::CaptureError;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

#[derive(Clone, Debug, PartialEq)]
pub struct PulseSource {
    /// What `parec -d` takes.
    pub id: String,
    /// What a person reads: `Monitor of Built-in Audio Analog Stereo`.
    pub description: String,
    /// What an output is playing, as opposed to a microphone or a line-in.
    pub monitor: bool,
}

/// Parses `pactl list sources` (in the C locale).
pub fn parse_sources(text: &str) -> Vec<PulseSource> {
    let mut out: Vec<PulseSource> = Vec::new();
    let mut current: Option<PulseSource> = None;
    for line in text.lines() {
        if line.starts_with("Source #") {
            out.extend(current.take());
            current = Some(PulseSource { id: String::new(), description: String::new(), monitor: false });
        } else if let Some(c) = current.as_mut() {
            let line = line.trim();
            if let Some(v) = line.strip_prefix("Name: ") {
                c.id = v.to_string();
            } else if let Some(v) = line.strip_prefix("Description: ") {
                c.description = v.to_string();
            } else if let Some(v) = line.strip_prefix("Monitor of Sink: ") {
                c.monitor = v != "n/a";
            }
        }
    }
    out.extend(current);
    out.retain(|s| !s.id.is_empty());
    for s in &mut out {
        if s.description.is_empty() {
            s.description = s.id.clone();
        }
    }
    out
}

/// The sources the sound server has, or none when there is no `pactl`.
pub fn sources() -> Vec<PulseSource> {
    Command::new("pactl").args(["list", "sources"]).env("LC_ALL", "C").stderr(Stdio::null()).output().ok().filter(|o| o.status.success()).map(|o| parse_sources(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default()
}

fn available() -> bool {
    Command::new("parec").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

/// A recording process; ends with it.
pub struct Held {
    child: Child,
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const RATE: u32 = 48_000;

/// `Some` when `source` is one the sound server records: what the default output plays, or a source by its description or id. `None` leaves it
/// to the other way of recording.
pub fn open(source: &crate::capture::Source, tx: mpsc::Sender<Vec<f32>>) -> Option<Result<(Held, u32), CaptureError>> {
    use crate::capture::Source;
    let id = match source {
        Source::Loopback => "@DEFAULT_MONITOR@".to_string(),
        Source::Named(name) => sources().into_iter().find(|s| s.id == *name || s.description == *name)?.id,
        Source::DefaultInput => return None,
    };
    if !available() {
        return None;
    }
    Some(spawn(&id, tx))
}

fn spawn(id: &str, tx: mpsc::Sender<Vec<f32>>) -> Result<(Held, u32), CaptureError> {
    let mut child = Command::new("parec")
        .args(["-d", id, "--format=s16le", &format!("--rate={RATE}"), "--channels=1", "--latency-msec=20", "--raw"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
        .map_err(|e| CaptureError::Device(format!("parec: {e}")))?;
    let mut out = child.stdout.take().ok_or_else(|| CaptureError::Device("parec has no output".into()))?;
    std::thread::Builder::new()
        .name("audio-parec".into())
        .spawn(move || {
            let mut buf = vec![0u8; (RATE as usize / 50) * 2];
            while out.read_exact(&mut buf).is_ok() {
                let chunk: Vec<f32> = buf.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
                if tx.send(chunk).is_err() {
                    break;
                }
            }
        })
        .map_err(|e| CaptureError::Device(e.to_string()))?;
    Ok((Held { child }, RATE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_are_read_from_pactl_text() {
        let text = "Source #1\n\tState: RUNNING\n\tName: alsa_output.pci.analog-stereo.monitor\n\tDescription: Monitor of Built-in Audio\n\tMonitor of Sink: alsa_output.pci.analog-stereo\n\nSource #2\n\tName: alsa_input.usb-mic\n\tDescription: Blue Microphones\n\tMonitor of Sink: n/a\n";
        let s = parse_sources(text);
        assert_eq!(s.len(), 2);
        assert_eq!((s[0].id.as_str(), s[0].description.as_str(), s[0].monitor), ("alsa_output.pci.analog-stereo.monitor", "Monitor of Built-in Audio", true));
        assert_eq!((s[1].description.as_str(), s[1].monitor), ("Blue Microphones", false));
    }
}
