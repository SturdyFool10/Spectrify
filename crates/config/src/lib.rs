//! What gets saved: where everything sits on the canvas, which scenes exist and which is active, per-device output
//! settings. One JSON file in the platform's config directory (`~/.config/spectrify`, `~/Library/Application
//! Support/spectrify`, `%APPDATA%\spectrify`).

use canvas::Canvas;
use effects::Scene;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid config: {0}")]
    Json(#[from] serde_json::Error),
    #[error("no config directory on this platform")]
    NoDir,
}

/// Where effects are evaluated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeChoice {
    /// The GPU when one can be used, else the CPU.
    #[default]
    Auto,
    Cpu,
    Gpu,
}

/// Per-fixture output settings (a serialisable view of `rgb::FixtureConfig`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FixtureSettings {
    pub enabled: bool,
    pub brightness: f32,
    pub gamma: f32,
    pub dither: bool,
    /// Jitter-absorbing playback delay in milliseconds (`0` = off).
    pub lead_ms: u32,
}

impl Default for FixtureSettings {
    fn default() -> Self {
        FixtureSettings { enabled: true, brightness: 1.0, gamma: 1.0, dither: false, lead_ms: 0 }
    }
}

/// A NightDriver strip or matrix.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NightDriverEntry {
    pub host: String,
    /// The data port (49152 when omitted).
    #[serde(default)]
    pub port: Option<u16>,
    pub name: Option<String>,
    pub leds: Option<usize>,
    /// Both set: a `width` x `height` matrix instead of a strip.
    pub width: Option<usize>,
    pub height: Option<usize>,
}

/// Another Spectrify in slave mode: its lights are driven from here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteEntry {
    pub host: String,
    /// 49300 when omitted.
    pub port: Option<u16>,
    pub name: Option<String>,
    /// What the slave asks for, if it has a token.
    pub token: Option<String>,
}

impl Default for RemoteEntry {
    fn default() -> Self {
        RemoteEntry { host: String::new(), port: None, name: None, token: None }
    }
}

/// An OpenRGB server (the OpenRGB application's SDK server); all its controllers are found.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenRgbEntry {
    pub host: String,
    pub port: u16,
}

impl Default for OpenRgbEntry {
    fn default() -> Self {
        OpenRgbEntry { host: "127.0.0.1".into(), port: 6742 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WledEntry {
    pub host: String,
    /// The HTTP port (80 when omitted).
    #[serde(default)]
    pub port: Option<u16>,
    pub name: Option<String>,
    /// Read from the controller when omitted.
    pub leds: Option<usize>,
    pub width: Option<usize>,
    pub height: Option<usize>,
}

/// A light with one address: WiZ, Govee, Yeelight or Elgato.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LightEntry {
    pub host: String,
    /// The backend's own default when omitted. Honoured by the ecosystems whose protocol allows another (WiZ, Yeelight, Elgato, Twinkly).
    #[serde(default)]
    pub port: Option<u16>,
    pub name: Option<String>,
}

/// sACN or Art-Net pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DmxEntry {
    pub name: String,
    /// `"sacn"` or `"artnet"`.
    pub protocol: String,
    /// `host:port`; omit for sACN multicast.
    pub dest: Option<String>,
    pub first_universe: u16,
    pub pixels: usize,
    pub width: Option<usize>,
    pub height: Option<usize>,
    /// `rgb`, `grb`, `brg`...
    pub order: Option<String>,
}

/// An Adalight or Enttec DMX USB Pro serial device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SerialEntry {
    pub name: String,
    pub path: String,
    pub baud: u32,
    /// `"adalight"` (default) or `"enttec"`.
    pub protocol: Option<String>,
    pub leds: usize,
    pub order: Option<String>,
}

/// A Hue bridge and its application key (see `hue::register`). With `entertainment` on (and the `client_key` from
/// registration) the bridge's entertainment areas are streamed to at `fps` over DTLS instead of driving lights one
/// request at a time; `areas` limits which (by name or id).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HueEntry {
    pub host: String,
    pub key: String,
    pub client_key: Option<String>,
    pub entertainment: bool,
    pub fps: Option<f32>,
    pub areas: Vec<String>,
}

/// A Nanoleaf controller and its token (see `nanoleaf::pair`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NanoleafEntry {
    pub host: String,
    pub token: String,
    pub name: Option<String>,
}

/// A Home Assistant server; `entities` empty means every `light.*`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HomeAssistantEntry {
    pub url: String,
    pub token: String,
    #[serde(default)]
    pub entities: Vec<String>,
}

/// A Hyperion server used as an output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HyperionEntry {
    pub host: String,
    pub name: Option<String>,
    pub port: Option<u16>,
    pub width: Option<usize>,
    pub height: Option<usize>,
    pub priority: Option<u8>,
}

/// One light on an MQTT broker. `dialect` is `"zigbee2mqtt"` (default) or `"tasmota"`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MqttLightEntry {
    pub name: String,
    pub topic: String,
    pub dialect: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MqttEntry {
    pub host: String,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub base_topic: Option<String>,
    pub lights: Vec<MqttLightEntry>,
}

/// Razer Chroma through Synapse (Windows). `devices` names the kinds to drive: keyboard, mouse, keypad, mousepad,
/// headset, chromalink (default: keyboard, mouse, mousepad, headset).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RazerEntry {
    pub url: Option<String>,
    pub devices: Vec<String>,
}

/// Keyboards and lamp arrays on USB HID (QMK VIA/Vial, HID LampArray): every one found, or only the listed USB vendor ids.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HidEntry {
    pub vendors: Vec<u16>,
    /// LEDs written to each ASUS Aura addressable header (the controller cannot report the strip's length); 60 when 0.
    pub aura_header_leds: usize,
}

/// Open Sound Control output. `layout`: `per-pixel` (default), `blob` or `single`; `ints` sends 0-255 integers instead of 0-1 floats.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OscEntry {
    pub name: String,
    pub host: String,
    pub port: Option<u16>,
    pub address: String,
    pub leds: usize,
    pub layout: Option<String>,
    #[serde(default)]
    pub ints: bool,
}

/// A MIDI pad or note controller: `model` is `launchpad-mini-mk3`, `launchpad-x`, `launchpad-pro-mk3` or `notes` (which also takes
/// `first_note`, `leds` and `channel`). `port` is a substring of the MIDI output port's name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MidiEntry {
    pub name: String,
    pub model: String,
    pub port: Option<String>,
    #[serde(default)]
    pub first_note: u8,
    #[serde(default)]
    pub leds: usize,
    #[serde(default)]
    pub channel: u8,
}

/// Coolers and RGB hubs through liquidctl: `channels` are `[name, led count]` pairs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoolersEntry {
    pub binary: Option<String>,
    pub matching: Option<String>,
    pub channels: Vec<(String, usize)>,
}

/// A Tuya / Smart Life bulb (protocol 3.3) with its cloud-issued local key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TuyaEntry {
    pub name: String,
    pub host: String,
    pub device_id: String,
    pub local_key: String,
    pub version: Option<String>,
}

/// A SteelSeries device through GameSense: `zones` colour zones of an `rgb-<zones>-zone` device (a Rival 600 has 8), or `device_type` and
/// `zone_names` for others (`keyboard` with `function-keys`, `mouse` with `wheel`, `logo`, ...).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SteelSeriesEntry {
    pub name: String,
    #[serde(default)]
    pub zones: usize,
    pub device_type: Option<String>,
    #[serde(default)]
    pub zone_names: Vec<String>,
    /// A per-key keyboard, driven as a 22 x 6 grid.
    #[serde(default)]
    pub keyboard: bool,
}

/// A Pixelblaze showing `zones` colour zones (install `pixelblaze::pattern_source(zones)` on it once).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PixelblazeEntry {
    pub name: String,
    pub host: String,
    pub zones: usize,
    pub pattern_id: Option<String>,
}

/// A Matter light already commissioned with chip-tool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatterEntry {
    pub name: String,
    pub node_id: u64,
    pub endpoint: Option<u16>,
    pub storage_directory: String,
    pub binary: Option<String>,
}

/// The lights to drive: addresses of each ecosystem's devices.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Devices {
    pub nightdriver: Vec<NightDriverEntry>,
    pub openrgb: Vec<OpenRgbEntry>,
    /// Other Spectrifys in slave mode, whose lights this one drives.
    pub remote: Vec<RemoteEntry>,
    /// Look for computers that allow Remote Control and announce themselves on the network, and control them.
    pub remote_auto: bool,
    /// The token to try on computers found that way.
    pub remote_token: Option<String>,
    pub wled: Vec<WledEntry>,
    pub wiz: Vec<LightEntry>,
    pub govee: Vec<LightEntry>,
    pub yeelight: Vec<LightEntry>,
    pub elgato: Vec<LightEntry>,
    pub lifx: Vec<LightEntry>,
    /// TP-Link Kasa bulbs.
    pub kasa: Vec<LightEntry>,
    pub hue: Vec<HueEntry>,
    pub nanoleaf: Vec<NanoleafEntry>,
    pub homeassistant: Vec<HomeAssistantEntry>,
    pub hyperion: Vec<HyperionEntry>,
    pub mqtt: Vec<MqttEntry>,
    pub razer: Option<RazerEntry>,
    pub hid: Option<HidEntry>,
    pub osc: Vec<OscEntry>,
    pub midi: Vec<MidiEntry>,
    pub coolers: Option<CoolersEntry>,
    pub twinkly: Vec<LightEntry>,
    pub tuya: Vec<TuyaEntry>,
    pub steelseries: Vec<SteelSeriesEntry>,
    pub pixelblaze: Vec<PixelblazeEntry>,
    pub matter: Vec<MatterEntry>,
    /// Look for the keyboards, headsets and boards each vendor's SDK or driver exposes on this machine.
    pub wooting: bool,
    pub corsair: bool,
    pub logitech: bool,
    pub dynamic_lighting: bool,
    pub laptops: bool,
    pub motherboard: bool,
    /// Graphics card lighting over I2C (Linux): needs access to `/dev/i2c-*`.
    pub gpu: bool,
    pub dmx: Vec<DmxEntry>,
    pub serial: Vec<SerialEntry>,
    /// Use the kernel's LED class devices (keyboard backlights...), Linux only.
    pub linux_leds: bool,
    /// Also look for WiZ, Govee, LIFX and Kasa lights on the network.
    pub discover_lan: bool,
}

impl Devices {
    pub fn is_empty(&self) -> bool {
        *self == Devices::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub fps: f32,
    pub runtime: RuntimeChoice,
    /// Objects and zones placed in 2D space.
    pub canvas: Canvas,
    /// The lights to drive.
    pub devices: Devices,
    pub active_scene: String,
    pub scenes: Vec<Scene>,
    /// Keyed by `DeviceInfo::id`.
    pub fixtures: BTreeMap<String, FixtureSettings>,
    /// Folder of user effects (`*.slang`), loaded at start-up; `None` = `<config dir>/effects`.
    pub effects_dir: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            fps: 60.0,
            runtime: RuntimeChoice::Auto,
            canvas: Canvas::new(),
            devices: Devices::default(),
            active_scene: "default".into(),
            // a fresh install lights up: one slow rainbow across everything
            scenes: vec![Scene { name: "default".into(), default: Some(effects::EffectSpec::new("rainbow").float("speed", 0.1)), ..Default::default() }],
            fixtures: BTreeMap::new(),
            effects_dir: None,
        }
    }
}

impl Config {
    pub fn dir() -> Result<PathBuf, Error> {
        Ok(directories::ProjectDirs::from("", "", "spectrify").ok_or(Error::NoDir)?.config_dir().to_path_buf())
    }

    pub fn default_path() -> Result<PathBuf, Error> {
        Ok(Self::dir()?.join("config.json"))
    }

    pub fn user_effects_dir(&self) -> Result<PathBuf, Error> {
        match &self.effects_dir {
            Some(d) => Ok(d.clone()),
            None => Ok(Self::dir()?.join("effects")),
        }
    }

    pub fn load(path: &Path) -> Result<Config, Error> {
        match std::fs::read_to_string(path) {
            Ok(s) => Ok(serde_json::from_str(&s)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes atomically (temp file + rename) so a crash cannot leave a half-written config.
    pub fn save(&self, path: &Path) -> Result<(), Error> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn scene(&self) -> Option<&Scene> {
        self.scenes.iter().find(|s| s.name == self.active_scene)
    }

    /// The `*.slang` files in the user effects folder as `(id, source)`; the id is the file stem. A missing folder
    /// is not an error.
    pub fn user_effects(&self) -> Result<Vec<(String, String)>, Error> {
        let dir = self.user_effects_dir()?;
        let Ok(entries) = std::fs::read_dir(&dir) else { return Ok(Vec::new()) };
        let mut out = Vec::new();
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().is_some_and(|x| x == "slang") {
                if let Some(id) = path.file_stem().and_then(|s| s.to_str()) {
                    out.push((id.to_string(), std::fs::read_to_string(&path)?));
                }
            }
        }
        out.sort();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canvas::{Object, Transform, Zone, ZoneLayout};
    use effects::{EffectSpec, Override};
    use rgb::Color;

    #[test]
    fn round_trips_the_whole_layout_and_scene_and_fills_gaps_with_defaults() {
        let dir = std::env::temp_dir().join(format!("spectrify-config-test-{}", std::process::id()));
        let path = dir.join("nested/config.json");
        let mut c = Config::default();
        c.canvas.place(Object::new("desk", "fx").placed(Transform::at(10.0, 5.0).rotated(30.0)).zone(Zone::new("main", 0, 0, ZoneLayout::Line { count: 30, length: 29.0 })));
        c.scenes[0].default = Some(EffectSpec::new("rainbow").float("speed", 0.2));
        c.scenes[0].overrides.push(Override { fixture: "fx".into(), zone: Some("main".into()), effect: EffectSpec::new("solid").color("color", Color::RED) });
        c.fixtures.insert("fx".into(), FixtureSettings { gamma: 2.2, ..Default::default() });
        c.runtime = RuntimeChoice::Gpu;
        c.devices.wled.push(WledEntry { host: "10.0.0.7".into(), port: None, name: None, leds: Some(144), width: None, height: None });
        c.devices.linux_leds = true;
        c.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), c);
        assert_eq!(c.scene().unwrap().effect_for("fx", "main").unwrap().program, "solid");
        let partial: Config = serde_json::from_str(r#"{"fps": 30}"#).unwrap();
        assert_eq!((partial.fps, partial.active_scene.as_str(), partial.runtime), (30.0, "default", RuntimeChoice::Auto));
        assert_eq!(Config::load(&dir.join("missing.json")).unwrap(), Config::default());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn user_effects_are_the_slang_files_in_the_folder() {
        let dir = std::env::temp_dir().join(format!("spectrify-fx-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("zebra.slang"), "float4 effect(Sample s) { return 1; }").unwrap();
        std::fs::write(dir.join("alpha.slang"), "float4 effect(Sample s) { return 0; }").unwrap();
        std::fs::write(dir.join("notes.txt"), "ignored").unwrap();
        let c = Config { effects_dir: Some(dir.clone()), ..Default::default() };
        assert_eq!(c.user_effects().unwrap().iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), vec!["alpha", "zebra"]);
        assert!(Config { effects_dir: Some(dir.join("nope")), ..Default::default() }.user_effects().unwrap().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }
}
