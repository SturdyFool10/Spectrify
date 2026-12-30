//! MIDI lighting controllers: grids and pads whose LEDs are set with MIDI messages.
//!
//! * **Novation Launchpad** (Mini MK3, X, Pro MK3) in *programmer mode*: an 8x8 RGB matrix. The pad is switched into programmer mode on
//!   connect and back to its normal mode on disconnect; every frame is one SysEx with only the pads that changed.
//! * **Note controllers** ([`Model::Notes`]): any pad or key box whose LED brightness follows a note's velocity (one note per LED, from a
//!   configured first note). These are one-colour lights, so each LED shows the brightness of the canvas.
//!
//! The pads' own MIDI ports differ by OS; the port is found by name (`port` in [`MidiConfig`] is matched as a substring, otherwise the
//! model's usual name is used).

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where MIDI bytes go.
pub trait MidiOut: Send {
    fn send(&mut self, bytes: &[u8]) -> Result<()>;
}

struct MidirOut(midir::MidiOutputConnection);

impl MidiOut for MidirOut {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.0.send(bytes).map_err(|e| Error::Disconnected(e.to_string()))
    }
}

pub type Opener = Arc<dyn Fn() -> Result<Box<dyn MidiOut>> + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    LaunchpadMiniMk3,
    LaunchpadX,
    LaunchpadProMk3,
    /// Plain notes: LED `i` is note `first_note + i`, brightness is the velocity.
    Notes { first_note: u8, leds: usize, channel: u8 },
}

impl Model {
    /// The device id Novation puts in its SysEx header.
    fn launchpad_id(self) -> Option<u8> {
        match self {
            Model::LaunchpadMiniMk3 => Some(0x0D),
            Model::LaunchpadX => Some(0x0C),
            Model::LaunchpadProMk3 => Some(0x0E),
            Model::Notes { .. } => None,
        }
    }

    pub fn parse(s: &str) -> Option<Model> {
        match s.to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
            "launchpadminimk3" | "launchpadmini" => Some(Model::LaunchpadMiniMk3),
            "launchpadx" => Some(Model::LaunchpadX),
            "launchpadpromk3" | "launchpadpro" => Some(Model::LaunchpadProMk3),
            _ => None,
        }
    }

    fn port_hint(self) -> &'static str {
        match self {
            Model::LaunchpadMiniMk3 => "Launchpad Mini MK3",
            Model::LaunchpadX => "Launchpad X",
            Model::LaunchpadProMk3 => "Launchpad Pro MK3",
            Model::Notes { .. } => "",
        }
    }

    fn shape(self) -> Shape {
        match self {
            Model::Notes { leds, .. } => Shape::strip(leds),
            _ => Shape::matrix(8, 8),
        }
    }
}

#[derive(Clone, Debug)]
pub struct MidiConfig {
    pub name: String,
    pub model: Model,
    /// A substring of the MIDI output port's name; the model's usual name when `None`.
    pub port: Option<String>,
}

fn sysex_header(id: u8) -> Vec<u8> {
    vec![0xF0, 0x00, 0x20, 0x29, 0x02, id]
}

/// Programmer mode on or off.
pub fn programmer_mode(model: Model, on: bool) -> Option<Vec<u8>> {
    let mut m = sysex_header(model.launchpad_id()?);
    m.extend_from_slice(&[0x0E, u8::from(on), 0xF7]);
    Some(m)
}

/// A Launchpad's pad number in programmer layout: rows count up from the bottom, 11 is bottom-left and 88 top-right.
pub fn pad(x: usize, y: usize) -> u8 {
    (((7 - y) + 1) * 10 + x + 1) as u8
}

/// One SysEx setting every pad in `changes` (`(pad, rgb)`) to a static colour; the pads take 7-bit values.
pub fn launchpad_sysex(model: Model, changes: &[(u8, [u8; 3])]) -> Option<Vec<u8>> {
    let mut m = sysex_header(model.launchpad_id()?);
    m.push(0x03);
    for &(p, c) in changes {
        m.extend_from_slice(&[0x03, p, c[0] >> 1, c[1] >> 1, c[2] >> 1]);
    }
    m.push(0xF7);
    Some(m)
}

pub struct MidiDevice {
    info: DeviceInfo,
    model: Model,
    open: Opener,
    out: Option<Box<dyn MidiOut>>,
    shown: Vec<Option<[u8; 3]>>,
}

impl MidiDevice {
    pub fn new(cfg: &MidiConfig, port_name: &str, open: Opener) -> MidiDevice {
        let caps = Capabilities { max_fps: 30.0, ..Default::default() };
        let shape = cfg.model.shape();
        let leds = match &shape {
            Shape::Matrix { width, height } => width * height,
            Shape::Strip { len } => *len,
            _ => 1,
        };
        let mut info = DeviceInfo::new(format!("midi:{}", stable_port_name(port_name)), cfg.name.clone(), "midi", vec![ChannelDesc::new("pads", shape).caps(caps)]).with_aliases([format!("midi:{port_name}")]);
        info.model = Some(port_name.to_string());
        MidiDevice { info, model: cfg.model, open, out: None, shown: vec![None; leds] }
    }
}

#[async_trait]
impl Device for MidiDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let mut out = (self.open)()?;
        if let Some(m) = programmer_mode(self.model, true) {
            out.send(&m)?;
        }
        self.out = Some(out);
        self.shown.fill(None);
        Ok(())
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(out) = self.out.as_mut() else { return Err(Error::Disconnected("not connected".into())) };
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("pads take RGB pixels".into())) };
        match self.model {
            Model::Notes { first_note, channel, .. } => {
                for (i, c) in p.iter().enumerate().take(self.shown.len()) {
                    let velocity = (c[0].max(c[1]).max(c[2]) >> 1).min(127);
                    if self.shown[i] != Some([velocity; 3]) {
                        out.send(&[0x90 | (channel & 0x0F), first_note.saturating_add(i as u8).min(127), velocity])?;
                        self.shown[i] = Some([velocity; 3]);
                    }
                }
            }
            model => {
                let mut changes = Vec::new();
                for (i, c) in p.iter().enumerate().take(64) {
                    let q = c.map(|v| v & !1);
                    if self.shown[i] != Some(q) {
                        changes.push((pad(i % 8, i / 8), *c));
                        self.shown[i] = Some(q);
                    }
                }
                if !changes.is_empty() {
                    out.send(&launchpad_sysex(model, &changes).expect("a launchpad"))?;
                }
            }
        }
        Ok(())
    }

    async fn disconnect(&mut self) {
        if let Some(mut out) = self.out.take() {
            match self.model {
                Model::Notes { first_note, channel, leds } => {
                    for i in 0..leds {
                        let _ = out.send(&[0x80 | (channel & 0x0F), first_note.saturating_add(i as u8).min(127), 0]);
                    }
                }
                model => {
                    let all: Vec<(u8, [u8; 3])> = (0..64).map(|i| (pad(i % 8, i / 8), [0; 3])).collect();
                    let _ = out.send(&launchpad_sysex(model, &all).expect("a launchpad"));
                    let _ = out.send(&programmer_mode(model, false).expect("a launchpad"));
                }
            }
        }
    }
}

/// The MIDI output ports on this machine.
pub fn ports() -> Vec<String> {
    midir::MidiOutput::new("spectrify").map(|o| o.ports().iter().filter_map(|p| o.port_name(p).ok()).collect()).unwrap_or_default()
}

fn open_port(name: String) -> Opener {
    Arc::new(move || {
        let out = midir::MidiOutput::new("spectrify").map_err(|e| Error::Other(e.to_string()))?;
        let port = out.ports().into_iter().find(|p| out.port_name(p).is_ok_and(|n| n == name)).ok_or_else(|| Error::Disconnected(format!("MIDI port {name} is gone")))?;
        let conn = out.connect(&port, "spectrify").map_err(|e| Error::Disconnected(e.to_string()))?;
        Ok(Box::new(MidirOut(conn)) as Box<dyn MidiOut>)
    })
}

pub struct MidiBackend {
    pub devices: Vec<MidiConfig>,
}

#[async_trait]
impl Backend for MidiBackend {
    fn name(&self) -> &'static str {
        "midi"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let names = tokio::task::spawn_blocking(ports).await.map_err(|e| Error::Other(e.to_string()))?;
        let mut out: Vec<Box<dyn Device>> = Vec::new();
        for cfg in &self.devices {
            let want = cfg.port.clone().unwrap_or_else(|| cfg.model.port_hint().to_string()).to_lowercase();
            // a Launchpad has several ports; take the first match (the programmer-mode one is usually the "MIDI" port, not "DAW"/"DIN")
            let mut matches: Vec<&String> = names.iter().filter(|n| n.to_lowercase().contains(&want)).collect();
            matches.sort_by_key(|n| n.to_lowercase().contains("daw") || n.to_lowercase().contains("din"));
            match matches.first() {
                Some(n) => out.push(Box::new(MidiDevice::new(cfg, n, open_port((*n).clone())))),
                None => tracing::warn!(device = %cfg.name, wanted = %want, available = ?names, "no MIDI output port matches"),
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Default)]
pub struct Recorder(pub Arc<Mutex<Vec<Vec<u8>>>>);

impl MidiOut for Recorder {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.0.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(p: Vec<[u8; 3]>) -> Submission {
        Submission { frames: vec![ChannelFrame { channel: 0, pixels: Pixels::Rgb(p) }], at: None }
    }

    fn device(model: Model) -> (MidiDevice, Recorder) {
        let rec = Recorder::default();
        let r = rec.clone();
        let cfg = MidiConfig { name: "pad".into(), model, port: None };
        (MidiDevice::new(&cfg, "Fake Port", Arc::new(move || Ok(Box::new(r.clone()) as Box<dyn MidiOut>))), rec)
    }

    #[test]
    fn pads_are_numbered_from_the_bottom_left() {
        assert_eq!((pad(0, 7), pad(7, 7), pad(0, 0), pad(7, 0)), (11, 18, 81, 88));
    }

    #[test]
    fn launchpad_messages_match_novations_programmer_reference() {
        assert_eq!(programmer_mode(Model::LaunchpadMiniMk3, true).unwrap(), vec![0xF0, 0, 0x20, 0x29, 2, 0x0D, 0x0E, 1, 0xF7]);
        assert_eq!(programmer_mode(Model::LaunchpadX, false).unwrap()[5..8], [0x0C, 0x0E, 0]);
        assert_eq!(launchpad_sysex(Model::LaunchpadProMk3, &[(11, [255, 128, 0])]).unwrap(), vec![0xF0, 0, 0x20, 0x29, 2, 0x0E, 3, 3, 11, 127, 64, 0, 0xF7]);
        assert!(programmer_mode(Model::Notes { first_note: 0, leds: 1, channel: 0 }, true).is_none());
    }

    #[tokio::test]
    async fn a_launchpad_enters_programmer_mode_sends_only_changes_and_leaves_clean() {
        let (mut dev, rec) = device(Model::LaunchpadMiniMk3);
        dev.connect().await.unwrap();
        let mut frame = vec![[0u8; 3]; 64];
        frame[0] = [255, 0, 0]; // top-left
        frame[63] = [0, 0, 255]; // bottom-right
        dev.submit(&sub(frame.clone())).await.unwrap();
        dev.submit(&sub(frame.clone())).await.unwrap();
        frame[1] = [0, 255, 0];
        dev.submit(&sub(frame)).await.unwrap();
        dev.disconnect().await;
        let sent = rec.0.lock().unwrap().clone();
        assert_eq!(sent.len(), 5, "mode on, first frame, (unchanged frame skipped), one changed pad, clear + mode off");
        let first = &sent[1];
        assert_eq!(first.len(), 7 + 64 * 5 + 1, "the first frame sets every pad, so the board starts from a known state");
        assert_eq!(first[7..12], [3, 81, 127, 0, 0], "top-left is pad 81");
        assert_eq!(first[first.len() - 6..], [3, 18, 0, 0, 127, 0xF7], "bottom-right is pad 18");
        assert_eq!(sent[2], vec![0xF0, 0, 0x20, 0x29, 2, 0x0D, 3, 3, 82, 0, 127, 0, 0xF7], "then only the pad that changed");
        assert_eq!(sent[3].len(), 7 + 64 * 5 + 1, "every pad cleared on the way out");
        assert_eq!(sent[4], programmer_mode(Model::LaunchpadMiniMk3, false).unwrap());
    }

    #[tokio::test]
    async fn note_controllers_follow_brightness_as_velocity() {
        let (mut dev, rec) = device(Model::Notes { first_note: 36, leds: 3, channel: 1 });
        dev.connect().await.unwrap();
        dev.submit(&sub(vec![[255, 0, 0], [0, 0, 0], [20, 40, 10]])).await.unwrap();
        dev.disconnect().await;
        let sent = rec.0.lock().unwrap().clone();
        assert_eq!(sent[..3], [vec![0x91, 36, 127], vec![0x91, 37, 0], vec![0x91, 38, 20]]);
        assert_eq!(sent.len(), 6);
        assert_eq!(sent[3], vec![0x81, 36, 0], "note off for every LED");
    }
}

/// A MIDI port's name without the numbers the system adds to it: ALSA ends a port's name with its client and port (`Launchpad Mini MIDI 1 24:0`),
/// and those depend on what was plugged in before it.
pub fn stable_port_name(name: &str) -> String {
    let trimmed = name.trim_end();
    if let Some((head, tail)) = trimmed.rsplit_once(' ') {
        if let Some((client, port)) = tail.split_once(':') {
            if !client.is_empty() && !port.is_empty() && client.bytes().all(|b| b.is_ascii_digit()) && port.bytes().all(|b| b.is_ascii_digit()) {
                return head.trim_end().to_string();
            }
        }
    }
    trimmed.to_string()
}

#[cfg(test)]
mod stable_name_tests {
    use super::stable_port_name;

    #[test]
    fn the_numbers_alsa_adds_are_left_out_of_a_ports_name() {
        assert_eq!(stable_port_name("Launchpad Mini MK3:Launchpad Mini MK3 LPMiniMK3 MIDI 24:1"), stable_port_name("Launchpad Mini MK3:Launchpad Mini MK3 LPMiniMK3 MIDI 28:1"));
        assert_eq!(stable_port_name("Launchpad MIDI 1 24:0"), "Launchpad MIDI 1");
        assert_eq!(stable_port_name("Some Port"), "Some Port");
        assert_eq!(stable_port_name("Port 12"), "Port 12", "not a client:port pair");
    }
}
