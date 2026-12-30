//! Everything the editor would otherwise hard-code, in one file you can edit: `<config dir>/gui.json`.
//!
//! Every field has a default and the file only needs the ones you want to change (`{"canvas": {"snap": false}}` is a complete file). The defaults
//! are written out on first run so there is something to edit. A file that cannot be read falls back to the defaults and says why.

use crate::style::{Colour, Palette};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::path::Path;

/// A colour in the file: `"#rrggbb"` or `"#rrggbbaa"`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hex(pub Colour);

impl Hex {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Hex {
        Hex(crate::style::rgb(r, g, b))
    }

    pub fn parse(s: &str) -> Result<Hex, String> {
        let h = s.trim().trim_start_matches('#');
        if !(h.len() == 6 || h.len() == 8) || !h.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("`{s}` is not a colour like #1a2b3c or #1a2b3cff"));
        }
        let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap() as f32 / 255.0;
        Ok(Hex([byte(0), byte(2), byte(4), if h.len() == 8 { byte(6) } else { 1.0 }]))
    }

    pub fn to_string(self) -> String {
        let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let c = self.0;
        if (c[3] - 1.0).abs() < 1e-6 { format!("#{:02x}{:02x}{:02x}", b(c[0]), b(c[1]), b(c[2])) } else { format!("#{:02x}{:02x}{:02x}{:02x}", b(c[0]), b(c[1]), b(c[2]), b(c[3])) }
    }
}

impl Serialize for Hex {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Hex {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Hex, D::Error> {
        let s = String::deserialize(d)?;
        Hex::parse(&s).map_err(D::Error::custom)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
    pub background: Hex,
    pub canvas: Hex,
    pub bar: Hex,
    pub panel: Hex,
    pub raised: Hex,
    pub hover: Hex,
    pub divider: Hex,
    pub text: Hex,
    pub text_muted: Hex,
    pub accent: Hex,
    pub accent_text: Hex,
    pub danger: Hex,
    pub dot: Hex,
    pub dot_major: Hex,
    /// The colours of the blocks of a split strip, in turn.
    pub blocks: Vec<Hex>,
    /// Shader source in the effects studio.
    pub code: CodeTheme,
}

/// The colours of Slang source: what each kind of word is drawn in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeTheme {
    pub comment: Hex,
    pub keyword: Hex,
    pub type_name: Hex,
    pub number: Hex,
    pub string: Hex,
    /// Functions and constants the effect prelude and the language provide (`hsv`, `time`, `smoothstep`).
    pub builtin: Hex,
    /// `p_speed()`: a setting the header declares.
    pub setting: Hex,
    /// `//! name`, `//! param`: the header lines.
    pub directive: Hex,
    pub preprocessor: Hex,
}

impl Default for CodeTheme {
    fn default() -> Self {
        CodeTheme { comment: Hex::rgb(106, 118, 138), keyword: Hex::rgb(198, 120, 221), type_name: Hex::rgb(86, 182, 194), number: Hex::rgb(209, 154, 102), string: Hex::rgb(152, 195, 121), builtin: Hex::rgb(97, 175, 239), setting: Hex::rgb(229, 192, 123), directive: Hex::rgb(224, 108, 117), preprocessor: Hex::rgb(190, 130, 170) }
    }
}

impl Default for Theme {
    fn default() -> Self {
        Theme {
            background: Hex::rgb(20, 22, 27),
            canvas: Hex::rgb(15, 17, 22),
            bar: Hex::rgb(24, 27, 33),
            panel: Hex::rgb(27, 31, 38),
            raised: Hex::rgb(37, 42, 51),
            hover: Hex::rgb(47, 54, 66),
            divider: Hex::rgb(42, 47, 57),
            text: Hex::rgb(230, 233, 239),
            text_muted: Hex::rgb(139, 147, 163),
            accent: Hex::rgb(79, 140, 255),
            accent_text: Hex::rgb(255, 255, 255),
            danger: Hex::rgb(229, 72, 77),
            dot: Hex::rgb(74, 85, 106),
            dot_major: Hex::rgb(118, 134, 162),
            code: CodeTheme::default(),
            blocks: [(86, 156, 255), (95, 207, 128), (255, 176, 74), (226, 108, 184), (120, 214, 224), (170, 130, 255), (236, 224, 100), (255, 112, 100)].into_iter().map(|(r, g, b)| Hex::rgb(r, g, b)).collect(),
        }
    }
}

impl Theme {
    pub fn palette(&self) -> Palette {
        Palette {
            background: self.background.0,
            canvas: self.canvas.0,
            bar: self.bar.0,
            panel: self.panel.0,
            raised: self.raised.0,
            hover: self.hover.0,
            divider: self.divider.0,
            text: self.text.0,
            text_muted: self.text_muted.0,
            accent: self.accent.0,
            accent_text: self.accent_text.0,
            danger: self.danger.0,
            dot: self.dot.0,
            dot_major: self.dot_major.0,
            blocks: if self.blocks.is_empty() { vec![self.accent.0] } else { self.blocks.iter().map(|h| h.0).collect() },
            code: crate::style::CodePalette { comment: self.code.comment.0, keyword: self.code.keyword.0, type_name: self.code.type_name.0, number: self.code.number.0, string: self.code.string.0, builtin: self.code.builtin.0, setting: self.code.setting.0, directive: self.code.directive.0, preprocessor: self.code.preprocessor.0 },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSettings {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub min_width: u32,
    pub min_height: u32,
    /// The GPU the window is drawn on: a name (or part of one) or a stable id. Empty: a discrete GPU if there is one. The lights' effects can run on another
    /// (`live.gpu`).
    pub gpu: String,
}

impl Default for WindowSettings {
    fn default() -> Self {
        WindowSettings { title: "Spectrify".into(), width: 1440, height: 900, min_width: 960, min_height: 600, gpu: String::new() }
    }
}

/// Sizes of the window's parts, in pixels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutSettings {
    pub title_bar_height: f32,
    /// Width of the bar of screens down the left.
    pub rail_width: f32,
    /// How round the content area's top left corner is, where the rail meets the title bar.
    pub corner_radius: f32,
    /// Side of the rail's buttons.
    pub rail_button: f32,
    pub window_button_width: f32,
    pub title_zone_width: f32,
    /// The invisible band round the window the OS resizes from.
    pub resize_border: u32,
    pub toolbar_height: f32,
    pub status_height: f32,
    pub panel_width: f32,
    pub panel_open: bool,
    /// How many effects the layer's effect picker shows at a time.
    pub picker_rows: usize,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        LayoutSettings { title_bar_height: 36.0, rail_width: 64.0, corner_radius: 18.0, rail_button: 44.0, window_button_width: 46.0, title_zone_width: 220.0, resize_border: 6, toolbar_height: 40.0, status_height: 24.0, panel_width: 340.0, panel_open: true, picker_rows: 7 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CanvasSettings {
    /// World units between dots at the finest.
    pub grid_unit: f32,
    /// Dots are never drawn closer than this many pixels: the grid thins out instead.
    pub grid_min_spacing_px: f32,
    /// Every this many dots (each way) is a major one.
    pub grid_major_every: i64,
    pub dot_px: f32,
    pub dot_major_px: f32,
    pub max_dots: usize,
    /// Pixels per unit when a new workspace opens.
    pub default_zoom: f32,
    pub min_zoom: f32,
    pub max_zoom: f32,
    /// Each wheel notch multiplies the zoom by this.
    pub wheel_zoom_step: f32,
    /// How close (pixels) the pointer has to be to pick an LED.
    pub pick_radius_px: f32,
    pub led_size_ratio: f32,
    pub led_min_px: f32,
    pub led_max_px: f32,
    /// World units between neighbouring LEDs of a device when it is first placed.
    pub led_pitch: f32,
    pub snap: bool,
    pub rotate_step_degrees: f32,
    /// How far the panel's move arrows nudge.
    pub nudge: f32,
    /// Labels appear above this zoom.
    pub label_min_zoom: f32,
    pub fit_margin_px: f32,
    pub fit_max_zoom: f32,
    /// Holding Shift / Ctrl multiplies what a stepper's `-` / `+` moves by; both held multiply together.
    pub step_shift_multiplier: usize,
    pub step_ctrl_multiplier: usize,
    /// The rotation handle: how far above the selection it floats and how big it is, pixels.
    pub handle_offset_px: f32,
    pub handle_px: f32,
    /// How much the layer opacity `-` / `+` moves, percent.
    pub opacity_step_percent: f32,
    /// Nothing can be placed further than this from the origin, in world units.
    pub world_limit: f32,
}

impl Default for CanvasSettings {
    fn default() -> Self {
        CanvasSettings {
            grid_unit: 1.0,
            grid_min_spacing_px: 10.0,
            grid_major_every: 5,
            dot_px: 2.5,
            dot_major_px: 3.5,
            max_dots: 60_000,
            default_zoom: 24.0,
            min_zoom: 1.5,
            max_zoom: 480.0,
            wheel_zoom_step: 1.12,
            pick_radius_px: 9.0,
            led_size_ratio: 0.5,
            led_min_px: 3.0,
            led_max_px: 13.0,
            led_pitch: 1.0,
            snap: true,
            rotate_step_degrees: 15.0,
            nudge: 1.0,
            label_min_zoom: 9.0,
            fit_margin_px: 80.0,
            fit_max_zoom: 80.0,
            step_shift_multiplier: 10,
            step_ctrl_multiplier: 100,
            handle_offset_px: 34.0,
            handle_px: 7.0,
            opacity_step_percent: 10.0,
            world_limit: 100_000.0,
        }
    }
}

/// A key and the modifiers that must be held with it: `"S"`, `"Shift+R"`, `"Ctrl+S"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub key: String,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Binding {
    pub fn parse(s: &str) -> Result<Binding, String> {
        let mut b = Binding { key: String::new(), ctrl: false, shift: false, alt: false };
        for part in s.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => b.ctrl = true,
                "shift" => b.shift = true,
                "alt" => b.alt = true,
                _ => {
                    if !b.key.is_empty() {
                        return Err(format!("`{s}` names two keys"));
                    }
                    b.key = part.to_string();
                }
            }
        }
        if b.key.is_empty() {
            return Err(format!("`{s}` has no key"));
        }
        Ok(b)
    }

    pub fn label(&self) -> String {
        format!("{}{}{}{}", if self.ctrl { "Ctrl+" } else { "" }, if self.shift { "Shift+" } else { "" }, if self.alt { "Alt+" } else { "" }, self.key)
    }
}

impl Serialize for Binding {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.label())
    }
}

impl<'de> Deserialize<'de> for Binding {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Binding, D::Error> {
        Binding::parse(&String::deserialize(d)?).map_err(D::Error::custom)
    }
}

fn bind(s: &str) -> Binding {
    Binding::parse(s).expect("a built-in binding")
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Keys {
    pub select: Binding,
    pub split: Binding,
    pub leds: Binding,
    pub fit: Binding,
    pub snap: Binding,
    pub rotate: Binding,
    pub rotate_back: Binding,
    pub merge: Binding,
    pub delete: Binding,
    pub cancel: Binding,
    pub save: Binding,
    pub live: Binding,
    pub add_device: Binding,
}

impl Default for Keys {
    fn default() -> Self {
        Keys { select: bind("V"), split: bind("S"), leds: bind("E"), fit: bind("F"), snap: bind("G"), rotate: bind("R"), rotate_back: bind("Shift+R"), merge: bind("M"), delete: bind("Delete"), cancel: bind("Escape"), save: bind("Ctrl+S"), live: bind("L"), add_device: bind("Ctrl+N") }
    }
}

/// What the `Devices > Add` list looks for, and for how long.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScanSettings {
    pub timeout_secs: f32,
    /// Backends to look at (read-only): `lan` (WLED, NightDriver, Yeelight, Twinkly, WiZ, Govee, LIFX, Kasa, Elgato), `linux-leds`, `gpu`,
    /// `laptops`, `motherboard`, `wooting`, `corsair`, `logitech`, `dynamic-lighting`, `hid`, `razer`.
    pub backends: Vec<String>,
}

impl Default for ScanSettings {
    fn default() -> Self {
        ScanSettings { timeout_secs: 4.0, backends: ["lan", "linux-leds", "gpu", "laptops", "motherboard", "wooting", "corsair", "logitech", "dynamic-lighting", "hid", "razer"].into_iter().map(str::to_string).collect() }
    }
}

impl ScanSettings {
    /// Switches those backends on in a device configuration. Unknown names are returned so they can be reported.
    pub fn apply(&self, devices: &mut config::Devices) -> Vec<String> {
        let mut unknown = Vec::new();
        for name in &self.backends {
            match name.as_str() {
                "lan" => devices.discover_lan = true,
                "linux-leds" => devices.linux_leds = true,
                "gpu" => devices.gpu = true,
                "laptops" => devices.laptops = true,
                "motherboard" => devices.motherboard = true,
                "wooting" => devices.wooting = true,
                "corsair" => devices.corsair = true,
                "logitech" => devices.logitech = true,
                "dynamic-lighting" => devices.dynamic_lighting = true,
                "hid" => {
                    devices.hid.get_or_insert_with(Default::default);
                }
                "razer" => {
                    devices.razer.get_or_insert_with(Default::default);
                }
                other => unknown.push(other.to_string()),
            }
        }
        unknown
    }
}

/// What the program is when the computer starts, and as what.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartMode {
    /// The editor window.
    #[default]
    Window,
    /// No window: the daemon (see `daemon`), which lists this computer's lights to the computers that control it and runs the layers itself when none does.
    Daemon,
}

/// Starting with the computer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartupSettings {
    /// Start Spectrify when you log in. Takes effect at once: the system's own list of programs to start (an XDG autostart entry on Linux, the
    /// Run key on Windows, a launch agent on macOS) is written or removed.
    pub launch_at_login: bool,
    /// As what it starts: `window` (the editor) or `daemon` (no window).
    pub mode: StartMode,
}

impl Default for StartupSettings {
    fn default() -> Self {
        StartupSettings { launch_at_login: false, mode: StartMode::Window }
    }
}

/// The daemon: `spectrify-gui --daemon` runs with no window, from these settings and the saved layout. It always listens for another computer
/// to take control; when none has told it anything for a while it runs the layers on this computer's own lights, and it hands them back the moment
/// one does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonSettings {
    /// Listen for another computer to take control (Remote Control with the name, port and token under Privacy), whether or not `remote_control.allow_control`
    /// is on: that one is for the window.
    pub listen_for_control: bool,
    /// Seconds with no command from any computer before it runs the layers on the lights itself. `0` waits for a computer to take control and never
    /// runs them alone.
    pub run_alone_after_secs: f32,
    /// Read `gui.json` and the layout again when they change, and apply them without restarting.
    pub follow_files: bool,
}

impl Default for DaemonSettings {
    fn default() -> Self {
        DaemonSettings { listen_for_control: true, run_alone_after_secs: 20.0, follow_files: true }
    }
}

/// A computer this one controls: its lights are drawn on this canvas and what they show is computed here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteComputer {
    /// What it is called in lists (its address when empty).
    pub name: String,
    pub host: String,
    pub port: u16,
    /// What it asks for to be controlled (its own Remote Control token).
    pub token: String,
    /// Off keeps it in the list (and its lights in the layout) but does not connect to it.
    pub enabled: bool,
}

impl Default for RemoteComputer {
    fn default() -> Self {
        RemoteComputer { name: String::new(), host: String::new(), port: backends::remote::DEFAULT_PORT, token: String::new(), enabled: true }
    }
}

/// Remote Control, both ways: letting another computer control this one's lights (it computes, this one only shows), and controlling the lights of
/// other computers from here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteControlSettings {
    /// Another computer can control this one's lights. This window then runs no effects of its own: it lists the devices it can see
    /// (`scan.backends`) to the computers that connect, and shows what they send.
    #[serde(alias = "enabled")]
    pub allow_control: bool,
    /// How the others see this computer; empty uses the computer's own name.
    pub name: String,
    /// What the others know this computer by: every light it lends is saved in their layouts under it, so it must not change. Made once (from the
    /// name this computer had, so layouts saved before it existed still match) and kept; change it only to make the others see a new computer.
    pub id: String,
    pub port: u16,
    /// What another computer must give to control this one. Empty lets anything on the network control these lights.
    pub token: String,
    /// Announce on the local network so the others find this one without an address.
    pub advertise: bool,
    /// Let the computer that controls this one record this computer's sound devices (its microphone, what it plays) and use them for sound effects.
    pub audio: bool,
    /// Look for computers on the network that allow control, and control them. They need `find_token` if they have a token.
    pub find_on_network: bool,
    pub find_token: String,
    /// The computers to control from here.
    pub computers: Vec<RemoteComputer>,
}

impl Default for RemoteControlSettings {
    fn default() -> Self {
        RemoteControlSettings { allow_control: false, name: String::new(), id: String::new(), port: backends::remote::DEFAULT_PORT, token: String::new(), advertise: true, audio: true, find_on_network: true, find_token: String::new(), computers: Vec::new() }
    }
}

impl RemoteControlSettings {
    /// The id this computer lends its lights under, made (and remembered) the first time it is needed. `name` is what the computer is called now.
    /// True if it was made, so the settings want saving.
    pub fn ensure_id(&mut self, name: &str) -> bool {
        if !self.id.trim().is_empty() {
            return false;
        }
        self.id = backends::remote::SlaveConfig::new(name).id;
        true
    }
}

/// Sound for the sound effects: the sound devices to record, from this computer and from other computers that allow Remote Control.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundSettings {
    /// One entry per device, each recorded, mixed down to mono and analysed; several at once are combined (the loudest of each band, a beat if any
    /// has one). `local=Monitor of Speakers` (what that output plays), `local=default` (the default microphone), `local=loopback` (what the default
    /// output plays), `192.168.1.20=loopback` (the same on another computer), `192.168.1.20:49300=Blue Microphones`. Empty: no sound, and sound
    /// effects stay dark. Chosen in Settings > Sound.
    pub sources: Vec<String>,
    /// Not used for sound effects any more: other computers listen to their own sound and send only what it is made of (the bands, level and beat),
    /// at the rate their device gives. Kept so a saved file still loads, and for tools that ask another computer for the sound itself.
    pub rate: u32,
}

impl Default for SoundSettings {
    fn default() -> Self {
        SoundSettings { sources: Vec::new(), rate: 32_000 }
    }
}

/// Running the layout on the hardware from the window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveSettings {
    pub runtime: config::RuntimeChoice,
    pub fps: f32,
    /// While effects run on the GPU the editor's window is drawn this often at most (the GPU is serviced from its frames).
    pub gpu_frame_limit: f32,
    /// The GPU the effects run on: a name (or part of one) or the id `Spectrify` stores. Empty picks a discrete GPU if there is one. It does not have to be
    /// the one the window is drawn on (`window.gpu`): the effects run on a compute device of their own, in this same process.
    pub gpu: String,
    /// How long after a frame is computed every device shows it. Devices on other computers and on wifi take frames at slightly different times; showing them
    /// all this much later, at a moment stamped on each frame, makes them change together. More is smoother over a poor network, less is more immediate.
    pub lead_ms: u32,
    /// Start driving the lights as soon as the window opens.
    pub start_running: bool,
}

impl Default for LiveSettings {
    fn default() -> Self {
        LiveSettings { runtime: config::RuntimeChoice::Auto, fps: 60.0, gpu_frame_limit: 240.0, gpu: String::new(), lead_ms: 150, start_running: false }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualShape {
    Strip { leds: usize },
    Matrix { width: usize, height: usize },
}

/// A stand-in device for trying the editor out with no hardware.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VirtualDevice {
    pub name: String,
    #[serde(flatten)]
    pub shape: VirtualShape,
}

/// The effects studio's stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StudioSettings {
    /// How many samples across the stage: the effect is worked out at each, and each is drawn as a solid square, so a higher number is a finer picture.
    pub columns: usize,
    /// The stretch of canvas the stage shows, in canvas units. Effects see the same space whatever `columns` is.
    pub width_units: f32,
    pub height_units: f32,
    /// Monospace fonts for shader source, first one installed wins.
    pub code_fonts: Vec<String>,
}

impl Default for StudioSettings {
    fn default() -> Self {
        StudioSettings { columns: 192, width_units: 64.0, height_units: 36.0, code_fonts: ["JetBrains Mono", "Fira Code", "Source Code Pro", "DejaVu Sans Mono", "Liberation Mono", "Noto Sans Mono", "Cascadia Mono", "Consolas", "Menlo", "Courier New"].into_iter().map(str::to_string).collect() }
    }
}

impl StudioSettings {
    /// Samples down the stage, in the stage's proportions.
    pub fn rows(&self) -> usize {
        ((self.columns as f32 * self.height_units / self.width_units.max(1e-3)).round() as usize).max(1)
    }
}

/// The user's own shaders.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShaderSettings {
    /// Where they live; empty means `effects` next to the configuration.
    pub folder: String,
    /// How often the folder is looked at for changes, seconds.
    pub watch_secs: f32,
}

impl Default for ShaderSettings {
    fn default() -> Self {
        ShaderSettings { folder: String::new(), watch_secs: 1.0 }
    }
}

/// Defaults of the "strip to ring" tool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RingSettings {
    /// Where the first LED sits, degrees counter-clockwise from the right.
    pub start_degrees: f32,
    pub clockwise: bool,
    /// Ring diameter steps of the panel's `-` / `+` buttons, in world units.
    pub radius_step: f32,
    /// How much the arc sweep changes per step of the panel's `-` / `+`, degrees.
    pub sweep_step_degrees: f32,
    /// The smallest and largest ring the panel will make, world units.
    pub min_radius: f32,
    pub max_radius: f32,
}

impl Default for RingSettings {
    fn default() -> Self {
        RingSettings { start_degrees: 90.0, clockwise: true, radius_step: 0.5, sweep_step_degrees: 30.0, min_radius: 0.25, max_radius: 500.0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub window: WindowSettings,
    pub layout: LayoutSettings,
    pub theme: Theme,
    pub canvas: CanvasSettings,
    pub keys: Keys,
    pub scan: ScanSettings,
    pub live: LiveSettings,
    pub sound: SoundSettings,
    #[serde(alias = "slave")]
    pub remote_control: RemoteControlSettings,
    pub startup: StartupSettings,
    pub daemon: DaemonSettings,
    pub ring: RingSettings,
    pub shaders: ShaderSettings,
    pub studio: StudioSettings,
    pub virtual_devices: Vec<VirtualDevice>,
    /// Interface font families, first one installed wins.
    pub fonts: Vec<String>,
    /// Effect given to a new layer; the first available when it does not exist.
    pub new_layer_effect: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            window: WindowSettings::default(),
            layout: LayoutSettings::default(),
            theme: Theme::default(),
            canvas: CanvasSettings::default(),
            keys: Keys::default(),
            scan: ScanSettings::default(),
            live: LiveSettings::default(),
            sound: SoundSettings::default(),
            remote_control: RemoteControlSettings::default(),
            startup: StartupSettings::default(),
            daemon: DaemonSettings::default(),
            ring: RingSettings::default(),
            shaders: ShaderSettings::default(),
            studio: StudioSettings::default(),
            virtual_devices: vec![
                VirtualDevice { name: "Virtual strip (60 LEDs)".into(), shape: VirtualShape::Strip { leds: 60 } },
                VirtualDevice { name: "Virtual strip (144 LEDs)".into(), shape: VirtualShape::Strip { leds: 144 } },
                VirtualDevice { name: "Virtual strip (322 LEDs)".into(), shape: VirtualShape::Strip { leds: 322 } },
                VirtualDevice { name: "Virtual fan strip (16 LEDs)".into(), shape: VirtualShape::Strip { leds: 16 } },
                VirtualDevice { name: "Virtual matrix (16 x 16)".into(), shape: VirtualShape::Matrix { width: 16, height: 16 } },
            ],
            fonts: ["Inter", "Noto Sans", "DejaVu Sans", "Segoe UI", "Helvetica Neue", "Arial", "Liberation Sans"].into_iter().map(str::to_string).collect(),
            new_layer_effect: "rainbow".into(),
        }
    }
}

impl Settings {
    /// `<config dir>/gui.json`.
    pub fn path() -> std::path::PathBuf {
        config::Config::dir().map(|d| d.join("gui.json")).unwrap_or_else(|_| "gui.json".into())
    }

    /// Reads the file. A missing file is the defaults (and is written, so there is something to edit); a broken one is the defaults and the error.
    pub fn load(path: &Path) -> (Settings, Option<String>) {
        match std::fs::read(path) {
            Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
                Ok(s) => (s, None),
                Err(e) => (Settings::default(), Some(format!("{}: {e}; using the defaults", path.display()))),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let s = Settings::default();
                let _ = s.save(path);
                (s, None)
            }
            Err(e) => (Settings::default(), Some(format!("{}: {e}; using the defaults", path.display()))),
        }
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_old_slave_section_is_read_as_remote_control() {
        let s: Settings = serde_json::from_str(r#"{"slave": {"enabled": true, "name": "Desk", "token": "abc", "port": 5000}}"#).unwrap();
        assert!(s.remote_control.allow_control);
        assert_eq!((s.remote_control.name.as_str(), s.remote_control.token.as_str(), s.remote_control.port), ("Desk", "abc", 5000));
        // and it is written under its new name
        let json = serde_json::to_value(&s).unwrap();
        assert!(json.get("remote_control").is_some() && json.get("slave").is_none());
    }

    #[test]
    fn computers_to_control_are_part_of_the_settings_and_switch_off_without_leaving_the_list() {
        let s: Settings = serde_json::from_str(r#"{"remote_control": {"computers": [{"name": "Desktop", "host": "192.168.1.20", "token": "t"}, {"host": "10.0.0.2", "port": 5000, "enabled": false}]}}"#).unwrap();
        let c = &s.remote_control.computers;
        assert_eq!((c.len(), c[0].port, c[0].enabled, c[1].port, c[1].enabled), (2, backends::remote::DEFAULT_PORT, true, 5000, false));
        let d = crate::live::device_config(&s.scan, &s.remote_control);
        let hosts: Vec<&str> = d.remote.iter().map(|e| e.host.as_str()).collect();
        assert!(hosts.contains(&"192.168.1.20") && !hosts.contains(&"10.0.0.2"), "{hosts:?}: only the ones switched on are connected to");
        assert!(d.remote_auto, "and the network is looked at by default");
    }

    use super::*;

    #[test]
    fn colours_round_trip_through_hex() {
        assert_eq!(Hex::parse("#4f8cff").unwrap().to_string(), "#4f8cff");
        assert_eq!(Hex::parse("4F8CFF80").unwrap().to_string(), "#4f8cff80");
        assert!(Hex::parse("#12345").is_err() && Hex::parse("red").is_err() && Hex::parse("#gggggg").is_err());
    }

    #[test]
    fn bindings_parse_with_their_modifiers_and_print_back() {
        let b = Binding::parse("ctrl + shift+S").unwrap();
        assert_eq!((b.key.as_str(), b.ctrl, b.shift, b.alt), ("S", true, true, false));
        assert_eq!(b.label(), "Ctrl+Shift+S");
        assert!(Binding::parse("Ctrl+").is_err() && Binding::parse("A+B").is_err());
    }

    #[test]
    fn the_defaults_survive_a_round_trip_through_the_file_format() {
        let s = Settings::default();
        let back: Settings = serde_json::from_slice(&serde_json::to_vec_pretty(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn a_file_with_only_some_fields_changes_only_those() {
        let s: Settings = serde_json::from_str(r##"{"canvas": {"snap": false, "led_pitch": 0.5}, "keys": {"split": "X"}, "theme": {"accent": "#ff0000"}}"##).unwrap();
        assert!(!s.canvas.snap);
        assert_eq!(s.canvas.led_pitch, 0.5);
        assert_eq!(s.canvas.default_zoom, 24.0, "the rest stay at their defaults");
        assert_eq!(s.keys.split.key, "X");
        assert_eq!(s.keys.select.key, "V");
        assert_eq!(s.theme.accent.to_string(), "#ff0000");
        assert_eq!(s.theme.canvas, Theme::default().canvas);
    }

    #[test]
    fn a_broken_file_falls_back_to_the_defaults_and_says_why() {
        let dir = std::env::temp_dir().join(format!("gui-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gui.json");
        std::fs::write(&path, r#"{"theme": {"accent": "not a colour"}}"#).unwrap();
        let (s, problem) = Settings::load(&path);
        assert_eq!(s, Settings::default());
        assert!(problem.unwrap().contains("not a colour"));
        // a missing file is written with the defaults so there is something to edit
        let fresh = dir.join("fresh.json");
        let (s, problem) = Settings::load(&fresh);
        assert!(problem.is_none() && fresh.exists() && s == Settings::default());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn scan_backends_switch_things_on_and_unknown_names_are_reported() {
        let mut d = config::Devices::default();
        let s = ScanSettings { timeout_secs: 1.0, backends: vec!["lan".into(), "gpu".into(), "hid".into(), "teapot".into()] };
        assert_eq!(s.apply(&mut d), vec!["teapot".to_string()]);
        assert!(d.discover_lan && d.gpu && d.hid.is_some());
        assert!(!d.motherboard && d.razer.is_none(), "only what was named");
    }

    #[test]
    fn the_palette_always_has_a_block_colour_even_if_the_file_empties_the_list() {
        let mut t = Theme::default();
        t.blocks.clear();
        assert_eq!(t.palette().blocks.len(), 1);
    }

    #[test]
    fn virtual_devices_are_data() {
        let v: Vec<VirtualDevice> = serde_json::from_str(r#"[{"name": "Tiny", "strip": {"leds": 5}}, {"name": "Panel", "matrix": {"width": 4, "height": 3}}]"#).unwrap();
        assert_eq!(v[0].shape, VirtualShape::Strip { leds: 5 });
        assert_eq!(v[1].shape, VirtualShape::Matrix { width: 4, height: 3 });
        assert!(Settings::default().virtual_devices.len() >= 4);
    }
}

#[cfg(test)]
mod id_tests {
    use super::*;

    #[test]
    fn the_computers_id_is_made_once_and_survives_a_rename() {
        let mut s = RemoteControlSettings::default();
        assert!(s.ensure_id("Desktop PC"));
        assert_eq!(s.id, "desktop-pc", "the same id layouts saved before ids existed already use");
        assert!(!s.ensure_id("Something Else"));
        assert_eq!(s.id, "desktop-pc");
        let back: RemoteControlSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.id, "desktop-pc");
    }
}
