//! SteelSeries devices through the GameSense SDK: the local HTTP server SteelSeries GG (Engine) runs on Windows and macOS.
//!
//! GameSense is event driven, so the lights are described once and then fed colours:
//! 1. `coreProps.json` names the server's address (`127.0.0.1:port`);
//! 2. an event is bound with one `context-color` handler per *zone* (a zone of an `rgb-N-zone` device, a named group such as a keyboard's
//!    `function-keys`, or single keys by HID usage code), each reading its colour from a key of the event's `frame`;
//! 3. every frame is a game event whose `frame` carries each zone's `{red, green, blue}`.
//!
//! Each zone is one colour, so the device is a strip of its zones. GameSense forgets a game that goes quiet for 15 s, so the connection asks
//! for a 60 s timeout and the fixture's keepalive repeats the last frame. `remove_game` on disconnect gives the devices back to GG.
//! There is no Linux build of SteelSeries GG, so there this backend finds nothing.

use async_trait::async_trait;
use rgb::{Backend, Capabilities, ChannelDesc, ChannelFrame, Device, DeviceInfo, Error, Pixels, Result, Shape, Submission};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

const GAME: &str = "SPECTRIFY";
const EVENT: &str = "LIGHTS";

/// One independently coloured part of a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Zone {
    /// `rgb-3-zone`, `keyboard`, `mouse`, `headset`, `rgb-per-key-zones`, ...
    pub device_type: String,
    /// `one`, `function-keys`, `logo`, ... (unused when `keys` is set).
    pub zone: Option<String>,
    /// HID usage codes of individual keys on a `rgb-per-key-zones` keyboard (W, A, S, D = 26, 4, 22, 7).
    pub keys: Vec<u8>,
}

impl Zone {
    pub fn named(device_type: impl Into<String>, zone: impl Into<String>) -> Zone {
        Zone { device_type: device_type.into(), zone: Some(zone.into()), keys: Vec::new() }
    }

    pub fn keys(keys: Vec<u8>) -> Zone {
        Zone { device_type: "rgb-per-key-zones".into(), zone: None, keys }
    }
}

/// The word GameSense uses for zone number `n` of an `rgb-N-zone` device (`one` ... `twenty-four`).
pub fn zone_word(n: usize) -> String {
    const ONES: [&str; 20] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
    match n {
        0..=19 => ONES[n].to_string(),
        20 => "twenty".into(),
        21..=29 => format!("twenty-{}", ONES[n - 20]),
        _ => format!("{n}"),
    }
}

/// The zones of an `rgb-N-zone` device (a QCK Prism mousepad is 12, a Rival 600 is 8, an Arctis 5 is 2...).
pub fn rgb_zones(n: usize) -> Vec<Zone> {
    (1..=n).map(|i| Zone::named(format!("rgb-{n}-zone"), zone_word(i))).collect()
}

#[derive(Clone, Debug)]
pub struct SteelSeriesConfig {
    pub name: String,
    pub zones: Vec<Zone>,
    /// A per-key keyboard driven as a whole: one `bitmap` handler takes a 22 x 6 grid of colours and GameSense maps each cell to the
    /// nearest key. The zones are ignored.
    pub keyboard: bool,
    /// `coreProps.json`; the per-OS default location when `None`.
    pub core_props: Option<PathBuf>,
}

pub fn default_core_props() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("PROGRAMDATA").map(|p| PathBuf::from(p).join("SteelSeries/SteelSeries Engine 3/coreProps.json"))
    } else if cfg!(target_os = "macos") {
        Some(PathBuf::from("/Library/Application Support/SteelSeries Engine 3/coreProps.json"))
    } else {
        None
    }
}

/// The keyboard bitmap's size: the grid GameSense maps onto the keys.
pub const BITMAP_WIDTH: usize = 22;
pub const BITMAP_HEIGHT: usize = 6;

/// The single handler of a keyboard bound as a bitmap.
pub fn bitmap_handler() -> Value {
    json!({"device-type": "rgb-per-key-zones", "mode": "bitmap"})
}

/// The event that shows a 22 x 6 frame: `frame.bitmap` is 132 `[r, g, b]` cells, the first being the top left. It has no `value` (the event is bound
/// with `value_optional`).
pub fn bitmap_event(pixels: &[[u8; 3]]) -> Value {
    let cells: Vec<[u8; 3]> = (0..BITMAP_WIDTH * BITMAP_HEIGHT).map(|i| pixels.get(i).copied().unwrap_or([0; 3])).collect();
    json!({"game": GAME, "event": EVENT, "data": {"frame": {"bitmap": cells}}})
}

/// The handlers that bind every zone to its own frame key (`z0`, `z1`, ...).
pub fn handlers(zones: &[Zone]) -> Vec<Value> {
    zones
        .iter()
        .enumerate()
        .map(|(i, z)| {
            let mut h = json!({"device-type": z.device_type, "mode": "context-color", "context-frame-key": format!("z{i}")});
            if z.keys.is_empty() {
                h["zone"] = json!(z.zone.clone().unwrap_or_else(|| "all".into()));
            } else {
                h["custom-zone-keys"] = json!(z.keys);
            }
            h
        })
        .collect()
}

/// The `game_event` that shows `colours` (zone `i` is frame key `z{i}`); `n` varies the value so the handlers always run.
pub fn game_event(colours: &[[u8; 3]], n: u32) -> Value {
    let frame: serde_json::Map<String, Value> = colours.iter().enumerate().map(|(i, c)| (format!("z{i}"), json!({"red": c[0], "green": c[1], "blue": c[2]}))).collect();
    json!({"game": GAME, "event": EVENT, "data": {"value": n % 101, "frame": frame}})
}

pub struct SteelSeriesDevice {
    cfg: SteelSeriesConfig,
    info: DeviceInfo,
    http: reqwest::Client,
    base: Option<String>,
    n: u32,
}

impl SteelSeriesDevice {
    pub fn new(cfg: SteelSeriesConfig) -> SteelSeriesDevice {
        let caps = Capabilities { max_fps: 30.0, keepalive: Some(Duration::from_secs(5)), ..Default::default() };
        let shape = if cfg.keyboard {
            Shape::matrix(BITMAP_WIDTH, BITMAP_HEIGHT)
        } else if cfg.zones.len() == 1 {
            Shape::Single
        } else {
            Shape::strip(cfg.zones.len())
        };
        let mut info = DeviceInfo::new(format!("steelseries:{}", cfg.name), cfg.name.clone(), "steelseries", vec![ChannelDesc::new("zones", shape).caps(caps)]);
        info.model = Some("GameSense".into());
        SteelSeriesDevice { cfg, info, http: reqwest::Client::builder().timeout(Duration::from_secs(3)).build().expect("an HTTP client"), base: None, n: 0 }
    }

    async fn post(&self, path: &str, body: Value) -> Result<()> {
        let base = self.base.as_ref().ok_or_else(|| Error::Disconnected("not connected".into()))?;
        let resp = self.http.post(format!("{base}/{path}")).json(&body).send().await.map_err(|e| Error::Disconnected(format!("GameSense: {e}")))?;
        if !resp.status().is_success() {
            return Err(Error::Protocol(format!("GameSense {path}: HTTP {} {}", resp.status(), resp.text().await.unwrap_or_default())));
        }
        Ok(())
    }
}

#[async_trait]
impl Device for SteelSeriesDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn connect(&mut self) -> Result<()> {
        let path = self.cfg.core_props.clone().or_else(default_core_props).ok_or(Error::Unsupported("SteelSeries GG has no build for this OS"))?;
        let text = tokio::fs::read_to_string(&path).await.map_err(|e| Error::Disconnected(format!("{}: {e} (is SteelSeries GG running?)", path.display())))?;
        let props: Value = serde_json::from_str(&text).map_err(|e| Error::Protocol(format!("{}: {e}", path.display())))?;
        let address = props["address"].as_str().ok_or_else(|| Error::Protocol("coreProps.json has no address".into()))?;
        self.base = Some(format!("http://{address}"));
        self.post("game_metadata", json!({"game": GAME, "game_display_name": "Spectrify", "developer": "Spectrify", "deinitialize_timer_length_ms": 60000})).await?;
        self.post("bind_game_event", json!({"game": GAME, "event": EVENT, "min_value": 0, "max_value": 100, "value_optional": true, "handlers": if self.cfg.keyboard { vec![bitmap_handler()] } else { handlers(&self.cfg.zones) }})).await
    }

    async fn submit(&mut self, s: &Submission) -> Result<()> {
        let Some(ChannelFrame { pixels: Pixels::Rgb(p), .. }) = s.frames.first() else { return Err(Error::Protocol("SteelSeries zones take RGB pixels".into())) };
        if self.cfg.keyboard {
            return self.post("game_event", bitmap_event(p)).await;
        }
        let mut colours: Vec<[u8; 3]> = p.iter().copied().take(self.cfg.zones.len()).collect();
        colours.resize(self.cfg.zones.len(), [0; 3]);
        self.n = self.n.wrapping_add(1);
        self.post("game_event", game_event(&colours, self.n)).await
    }

    async fn disconnect(&mut self) {
        let _ = self.post("remove_game", json!({"game": GAME})).await;
        self.base = None;
    }
}

pub struct SteelSeriesBackend {
    pub devices: Vec<SteelSeriesConfig>,
}

#[async_trait]
impl Backend for SteelSeriesBackend {
    fn name(&self) -> &'static str {
        "steelseries"
    }

    async fn discover(&self, _timeout: Duration) -> Result<Vec<Box<dyn Device>>> {
        let present = self.devices.iter().any(|c| c.core_props.clone().or_else(default_core_props).is_some_and(|p| p.exists()));
        if !present {
            tracing::debug!("SteelSeries GG is not running (no coreProps.json)");
            return Ok(Vec::new());
        }
        Ok(self.devices.iter().cloned().map(|c| Box::new(SteelSeriesDevice::new(c)) as Box<dyn Device>).collect())
    }
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn zone_words_and_handlers() {
        assert_eq!((zone_word(1), zone_word(12), zone_word(21), zone_word(24)), ("one".into(), "twelve".into(), "twenty-one".into(), "twenty-four".into()));
        let h = handlers(&[Zone::named("rgb-2-zone", "one"), Zone::keys(vec![26, 4, 22, 7])]);
        assert_eq!(h[0], json!({"device-type": "rgb-2-zone", "zone": "one", "mode": "context-color", "context-frame-key": "z0"}));
        assert_eq!(h[1], json!({"device-type": "rgb-per-key-zones", "custom-zone-keys": [26, 4, 22, 7], "mode": "context-color", "context-frame-key": "z1"}));
        assert_eq!(rgb_zones(3).iter().map(|z| z.zone.clone().unwrap()).collect::<Vec<_>>(), ["one", "two", "three"]);
    }

    #[test]
    fn the_keyboard_bitmap_is_132_cells_top_left_first() {
        let e = bitmap_event(&[[1, 2, 3], [4, 5, 6]]);
        let cells = e["data"]["frame"]["bitmap"].as_array().unwrap();
        assert_eq!(cells.len(), 22 * 6);
        assert_eq!((cells[0].clone(), cells[1].clone(), cells[2].clone()), (json!([1, 2, 3]), json!([4, 5, 6]), json!([0, 0, 0])), "short frames are padded with black");
        assert!(e["data"].get("value").is_none(), "no value: the event is bound with value_optional");
        assert_eq!(bitmap_handler(), json!({"device-type": "rgb-per-key-zones", "mode": "bitmap"}));
    }

    #[test]
    fn events_carry_colours_in_the_frame() {
        let e = game_event(&[[1, 2, 3]], 7);
        assert_eq!(e["data"]["frame"]["z0"], json!({"red": 1, "green": 2, "blue": 3}));
        assert_eq!(e["data"]["value"], 7);
        assert_eq!(game_event(&[[0; 3]], 101)["data"]["value"], 0, "the value stays inside 0-100");
    }
}
