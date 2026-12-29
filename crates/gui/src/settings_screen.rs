//! The settings screen. It is drawn from the settings themselves: the file's own structure is walked and each value gets a control that fits it
//! (switch, number box, colour, text, choice), so a setting added to `gui.json` shows up here with no code of its own. A change is checked by
//! reading the whole file back as [`Settings`], applied at once, and saved.

use crate::app::Gui;
use crate::layers_panel::{clip_text, wrap_text};
use crate::settings::Settings;
use crate::style::c;
use crate::widgets::*;
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sturdy::ui::{Border, Clip, CornerRadius, Cursor, Direction, ElementDesc, Padding, Sizing, Ui};

/// Strings that are one of a few words, by path.
fn choices(path: &str) -> Option<&'static [&'static str]> {
    match path {
        "live.runtime" => Some(&["auto", "cpu", "gpu"]),
        "startup.mode" => Some(&["window", "daemon"]),
        _ => None,
    }
}

/// Every scan backend the editor knows, for the switches of `scan.backends`.
const BACKENDS: &[&str] = &["lan", "linux-leds", "gpu", "laptops", "motherboard", "wooting", "corsair", "logitech", "dynamic-lighting", "hid", "razer"];

/// The value at a dotted path (`canvas.snap`).
pub fn value_at<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(root, |v, k| v.get(k))
}

/// Sets the value at a dotted path; false if the path does not lead anywhere.
pub fn set_at(root: &mut Value, path: &str, new: Value) -> bool {
    let mut parts: Vec<&str> = path.split('.').collect();
    let Some(last) = parts.pop() else { return false };
    let Some(parent) = parts.iter().try_fold(&mut *root, |v, k| v.get_mut(*k)) else { return false };
    match parent.as_object_mut() {
        Some(o) if o.contains_key(last) => {
            o.insert(last.to_string(), new);
            true
        }
        _ => false,
    }
}

/// `grid_min_spacing_px` as `Grid min spacing px`.
pub fn title(key: &str) -> String {
    if key == "remote_control" {
        return "Remote Control".into();
    }
    let mut s = key.replace(['_', '-'], " ");
    if let Some(f) = s.get_mut(0..1) {
        f.make_ascii_uppercase();
    }
    s
}

/// A step for a number box: a twentieth of the value's size, rounded to 1, 2 or 5 times a power of ten, never finer than a hundredth.
pub fn number_step(v: f64, integer: bool) -> f32 {
    if integer {
        return (10f64.powf((v.abs().max(1.0)).log10().floor() - 2.0).max(1.0)) as f32;
    }
    let x = (v.abs() / 20.0).max(0.01);
    let p = 10f64.powf(x.log10().floor());
    let m = x / p;
    (p * if m < 1.5 { 1.0 } else if m < 3.5 { 2.0 } else if m < 7.5 { 5.0 } else { 10.0 }) as f32
}

impl Gui {
    pub(crate) fn settings_screen(&mut self, ui: &mut Ui<'_>) {
        use crate::settings_groups::{listed, others, paths_of, Item, CATEGORIES, OTHER};
        let p = self.pal.clone();
        let root = serde_json::to_value(&self.settings).unwrap_or(Value::Null);
        let secs = listed(&root);
        if !secs.iter().any(|(id, _)| *id == self.settings_section) {
            self.settings_section = secs.first().map(|s| s.0.clone()).unwrap_or_default();
        }
        let _row = ui.element(&ElementDesc::new().id("settings".into()).width(Sizing::Grow).height(Sizing::Grow).direction(Direction::LeftToRight));
        {
            let _nav = ui.element(&ElementDesc::new().id("settings.nav".into()).width(Sizing::Fixed(220.0)).height(Sizing::Grow).direction(Direction::TopToBottom).padding(Padding::all(12)).child_gap(2).clip(Clip::vertical()));
            label(ui, "SETTINGS", 11, p.text_muted);
            for (sid, stitle) in &secs {
                let id = format!("settings.nav.{sid}");
                let (selected, hot) = (self.settings_section == *sid, ui.hovered(&id));
                {
                    let _r = ui.element(&ElementDesc::new().id(id.clone()).width(Sizing::Grow).height(Sizing::Fixed(32.0)).padding(Padding::symmetric(10, 0)).background(c(if selected { p.accent } else if hot { p.hover } else { [0.0; 4] })).corner_radius(CornerRadius::all(6.0)).align(sturdy::ui::ChildAlignment::new(sturdy::ui::AlignX::Left, sturdy::ui::AlignY::Center)).cursor(Cursor::Pointer));
                    label(ui, stitle, 13, if selected { p.accent_text } else { p.text });
                }
                if ui.clicked(&id) {
                    self.settings_section = sid.clone();
                }
            }
        }
        {
            let _div = ui.element(&ElementDesc::new().width(Sizing::Fixed(1.0)).height(Sizing::Grow).background(c(p.divider)));
        }
        let _scroll = ui.element(&ElementDesc::new().id("settings.scroll".into()).width(Sizing::Grow).height(Sizing::Grow).direction(Direction::TopToBottom).padding(Padding::all(20)).clip(Clip::vertical()));
        // a column of a readable width, not the whole window
        let _body = ui.element(&ElementDesc::new().id("settings.body".into()).width(Sizing::Fixed(760.0)).height(Sizing::Fit).direction(Direction::TopToBottom).child_gap(8));
        let section = self.settings_section.clone();
        let category = CATEGORIES.iter().find(|c| c.id == section);
        let (shown_title, blurb) = category.map_or((OTHER.1, "Settings no group above lists."), |c| (c.title, c.blurb));
        // what this screen edits, as paths into the file
        let paths: Vec<String> = category.map_or_else(|| others(&root), |c| paths_of(c, &root));
        {
            let _h = ui.element(&row("settings.head".into()));
            label(ui, shown_title, 20, p.text);
            spacer(ui);
            if button(ui, &p, "settings.reset", "Reset these to defaults", false) {
                let defaults = serde_json::to_value(Settings::default()).unwrap_or(Value::Null);
                let mut next = root.clone();
                for path in &paths {
                    if let Some(d) = value_at(&defaults, path) {
                        set_at(&mut next, path, d.clone());
                    }
                }
                self.apply_settings_value(next);
            }
        }
        label(ui, blurb, 12, p.text_muted);
        label(ui, &clip_text(&format!("Saved to {} as you change it; every change takes effect at once.", Settings::path().display()), 100), 11, p.text_muted);
        let mut next = root.clone();
        let mut changed = false;
        if section != "sound" {
            // listening to the sound devices only while they are on screen (or the studio is)
            self.sound_monitor = None;
        }
        match category {
            Some(cat) => {
                for item in cat.items {
                    match item {
                        Item::Heading(h) => {
                            let _gap = ui.element(&ElementDesc::new().width(Sizing::Grow).height(Sizing::Fixed(6.0)));
                            drop(_gap);
                            label(ui, &h.to_uppercase(), 11, p.text_muted);
                        }
                        Item::Note(n) => {
                            for line in wrap_text(n, 100) {
                                label(ui, &line, 12, p.text_muted);
                            }
                        }
                        Item::Group(g) => {
                            let keys: Vec<String> = root.get(*g).and_then(Value::as_object).map(|o| o.keys().cloned().collect()).unwrap_or_default();
                            for k in keys {
                                changed |= self.setting_field(ui, &root, &mut next, &format!("{g}.{k}"));
                            }
                        }
                        Item::Path(path) => {
                            if value_at(&root, path).is_some() {
                                changed |= self.setting_field(ui, &root, &mut next, path);
                            }
                        }
                        Item::Custom(custom) => self.custom_block(ui, *custom, &mut next, &mut changed),
                    }
                }
            }
            None => {
                for path in &paths {
                    changed |= self.setting_field(ui, &root, &mut next, path);
                }
            }
        }
        if changed {
            self.apply_settings_value(next);
        }
        if let Some(err) = &self.settings_error {
            for line in wrap_text(err, 90).into_iter().take(4) {
                label(ui, &line, 12, p.danger);
            }
        }
    }

    /// The parts of the settings that have a screen of their own.
    fn custom_block(&mut self, ui: &mut Ui<'_>, custom: crate::settings_groups::Block, next: &mut Value, changed: &mut bool) {
        use crate::settings_groups::Block;
        match custom {
            Block::ComputeGpu => self.gpu_choices(ui, next, changed, "live.gpu", "Compute GPU (runs the effects; need not be the one the window is drawn on)"),
            Block::GraphicsGpu => self.gpu_choices(ui, next, changed, "window.gpu", "Graphics GPU (draws the window)"),
            Block::SoundDevices => self.sound_choices(ui, next, changed),
            Block::ControlToken => self.rc_token_box(ui, next, changed),
            Block::FindToken => self.rc_find_token(ui, next, changed),
            Block::Computers => self.rc_computers(ui, next, changed),
            Block::StartupEntry => self.startup_entry_note(ui),
        }
    }

    /// Where the system's start-up list keeps this program's entry, and what it will do.
    fn startup_entry_note(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        let s = self.settings.startup.clone();
        let what = match s.mode {
            crate::settings::StartMode::Window => "the editor",
            crate::settings::StartMode::Daemon => "the daemon, with no window",
        };
        let line = match (s.launch_at_login, crate::startup::entry_path()) {
            (true, Some(path)) => format!("Starts {what} when you log in ({}).", path.display()),
            (true, None) => format!("Starts {what} when you log in (in the Windows Run list)."),
            (false, _) => "Does not start with the computer.".to_string(),
        };
        for l in wrap_text(&line, 100) {
            label(ui, &l, 12, p.text_muted);
        }
    }

    /// Which sound devices to record: every one this computer has (a microphone, or what an output plays) and those of the other computers, each a
    /// switch. What is switched on is written to `sound.sources`; the lights take it at once.
    fn sound_choices(&mut self, ui: &mut Ui<'_>, next: &mut Value, changed: &mut bool) {
        let p = self.pal.clone();
        if self.sound_devices.is_none() {
            self.sound_devices = Some(audio::list_sources());
            self.ask_slaves_for_sound();
        }
        let chosen = self.settings.sound.sources.clone();
        let mut now = chosen.clone();
        label(ui, "Each device you switch on is recorded, mixed down to mono and analysed. With several on, the loudest of each band is used.", 12, p.text_muted);
        {
            let _r = ui.element(&row("sound.tools".into()));
            if button(ui, &p, "sound.refresh", "Refresh the lists", false) {
                self.sound_devices = Some(audio::list_sources());
                self.ask_slaves_for_sound();
            }
            if !chosen.is_empty() && button(ui, &p, "sound.none", "Switch all off", false) {
                now.clear();
            }
        }
        let mut toggle = |ui: &mut Ui<'_>, id: &str, entry: String, text: String| {
            let on = now.contains(&entry);
            if button(ui, &p, id, &format!("{}  {text}", if on { "[on] " } else { "[off]" }), on) {
                if on {
                    now.retain(|e| *e != entry);
                } else {
                    now.push(entry);
                }
            }
        };
        // what the chosen devices hear right now, so a device that is silent (or cannot be recorded) shows
        self.sound_meter(ui);
        label(ui, "THIS COMPUTER", 11, p.text_muted);
        toggle(ui, "sound.local.loopback", "local=loopback".into(), "Everything it plays (the default output)".into());
        toggle(ui, "sound.local.default", "local=default".into(), "The default microphone".into());
        let devices = self.sound_devices.clone().unwrap_or_default();
        let mut seen = std::collections::HashSet::new();
        for (i, d) in devices.iter().filter(|d| seen.insert(d.name.clone())).enumerate() {
            let kind = if d.loopback { "what it plays" } else { "input" };
            toggle(ui, &format!("sound.local.{i}"), format!("local={}", d.name), format!("{}  ({kind})", clip_text(&d.name, 60)));
        }
        if devices.is_empty() {
            label(ui, "No sound device was found.", 12, p.text_muted);
        }
        let slaves = self.sound_slaves.lock().unwrap().clone();
        let configured = crate::live::device_config(&self.settings.scan, &self.settings.remote_control).remote;
        if !configured.is_empty() {
            label(ui, "OTHER COMPUTERS (Remote Control, set under Settings > Remote Control)", 11, p.text_muted);
        }
        for (si, (addr, name, found)) in slaves.iter().enumerate() {
            label(ui, &format!("{name}  {addr}"), 12, p.text);
            toggle(ui, &format!("sound.remote.{si}.loopback"), format!("{addr}=loopback"), "Everything it plays".into());
            toggle(ui, &format!("sound.remote.{si}.default"), format!("{addr}=default"), "Its default microphone".into());
            match found {
                Ok(list) => {
                    let mut seen = std::collections::HashSet::new();
                    for (i, d) in list.iter().filter(|d| seen.insert(d.name.clone())).enumerate() {
                        toggle(ui, &format!("sound.remote.{si}.{i}"), format!("{addr}={}", d.name), format!("{}  ({})", clip_text(&d.name, 60), if d.output { "what it plays" } else { "input" }));
                    }
                }
                Err(e) => label(ui, &clip_text(&format!("Could not list its devices: {e}"), 90), 12, p.danger),
            }
        }
        // what is switched on that is not in the lists (typed by hand, or a computer that is switched off right now)
        for e in now.clone() {
            let listed = e == "local=loopback" || e == "local=default" || devices.iter().any(|d| e == format!("local={}", d.name)) || slaves.iter().any(|(a, _, f)| e.strip_prefix(&format!("{a}=")).is_some_and(|n| n == "loopback" || n == "default" || f.as_ref().is_ok_and(|l| l.iter().any(|d| d.name == n))));
            if !listed {
                label(ui, &clip_text(&format!("Also on, not found right now: {e}"), 90), 12, p.text_muted);
            }
        }
        if now != chosen && set_at(next, "sound.sources", Value::Array(now.into_iter().map(Value::String).collect())) {
            *changed = true;
        }
    }

    /// Listens to the chosen sources (if any are chosen and it is not already) and keeps their latest frame.
    pub(crate) fn ensure_sound_monitor(&mut self) {
        let sources = self.settings.sound.sources.clone();
        if sources.is_empty() {
            self.sound_monitor = None;
            return;
        }
        if self.sound_monitor.as_ref().is_none_or(|(s, _, _)| *s != sources) {
            let remotes: Vec<backends::remote::RemoteConfig> = crate::live::device_config(&self.settings.scan, &self.settings.remote_control).remote.iter().map(|e| backends::remote::RemoteConfig { host: e.host.clone(), port: e.port.unwrap_or(backends::remote::DEFAULT_PORT), token: e.token.clone(), name: e.name.clone() }).collect();
            let from: Vec<_> = sources.iter().filter_map(|s| backends::remote::AudioFrom::parse(s, &remotes, &None)).collect();
            let latest: Arc<Mutex<Option<(std::time::Instant, rgb::AudioFrame)>>> = Arc::default();
            let _enter = self.tasks.enter();
            let (hub, mut frames) = backends::remote::AudioHub::start(from, 16, self.settings.sound.rate);
            let sink = latest.clone();
            self.tasks.spawn(async move {
                while let Some(f) = frames.recv().await {
                    *sink.lock().unwrap() = Some((std::time::Instant::now(), f));
                }
            });
            self.sound_monitor = Some((sources, hub, latest));
        }
    }

    /// The sound the chosen devices hear this moment, if they are being heard.
    pub(crate) fn heard_sound(&mut self) -> Option<rgb::AudioFrame> {
        self.ensure_sound_monitor();
        self.sound_monitor.as_ref().and_then(|(_, _, l)| l.lock().unwrap().clone()).filter(|(t, _)| t.elapsed() < Duration::from_millis(800)).map(|(_, f)| f)
    }

    /// The level and the bands of what the chosen sources hear, live. Listens only while this is on screen.
    fn sound_meter(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        let sources = self.settings.sound.sources.clone();
        if sources.is_empty() {
            self.sound_monitor = None;
            label(ui, "Nothing is switched on: sound effects stay dark.", 12, p.text_muted);
            return;
        }
        self.ensure_sound_monitor();
        let heard = self.sound_monitor.as_ref().and_then(|(_, _, l)| l.lock().unwrap().clone()).filter(|(t, _)| t.elapsed() < Duration::from_millis(800));
        // keep drawing: the sound moves on its own
        ui.engine().request_redraw();
        match heard {
            Some((_, f)) => {
                label(ui, &format!("Hearing it: level {:.2}, peak {:.2}{}", f.level, f.peak, if f.beat { ", beat" } else { "" }), 12, p.text);
                {
                    let _bars = ui.element(&ElementDesc::new().id("sound.bars".into()).width(Sizing::Fit).height(Sizing::Fixed(56.0)).direction(Direction::LeftToRight).child_gap(3).align(sturdy::ui::ChildAlignment::new(sturdy::ui::AlignX::Left, sturdy::ui::AlignY::Bottom)));
                    for (i, b) in f.bands.iter().enumerate() {
                        let _bar = ui.element(&ElementDesc::new().id(format!("sound.bar.{i}")).width(Sizing::Fixed(18.0)).height(Sizing::Fixed((b.clamp(0.0, 1.0) * 54.0).max(2.0))).background(c(p.accent)).corner_radius(CornerRadius::all(2.0)));
                    }
                }
            }
            None => label(ui, "Hearing nothing right now: the sound is silent, or the device could not be recorded (see the log).", 12, p.danger),
        }
    }

    /// Asks every configured slave (in the background) which sound devices it can record.
    fn ask_slaves_for_sound(&mut self) {
        let remotes = crate::live::device_config(&self.settings.scan, &self.settings.remote_control).remote;
        let out = self.sound_slaves.clone();
        out.lock().unwrap().clear();
        for e in remotes {
            let cfg = backends::remote::RemoteConfig { host: e.host.clone(), port: e.port.unwrap_or(backends::remote::DEFAULT_PORT), token: e.token.clone(), name: e.name.clone() };
            let out = out.clone();
            self.tasks.spawn(async move {
                let found = backends::remote::list_audio(&cfg).await.map_err(|e| e.to_string());
                let addr = if cfg.port == backends::remote::DEFAULT_PORT { cfg.host.clone() } else { format!("{}:{}", cfg.host, cfg.port) };
                out.lock().unwrap().push((addr, cfg.name.clone().unwrap_or_else(|| cfg.host.clone()), found));
            });
        }
    }

    /// The GPUs found, as buttons that set `live.gpu`.
    fn gpu_choices(&mut self, ui: &mut Ui<'_>, next: &mut Value, changed: &mut bool, path: &str, heading: &str) {
        let p = self.pal.clone();
        label(ui, heading, 11, p.text_muted);
        if self.gpus.is_empty() {
            label(ui, "No GPU was found.", 12, p.text_muted);
        }
        let current = value_at(&serde_json::to_value(&self.settings).unwrap_or(Value::Null), path).and_then(Value::as_str).unwrap_or_default().to_string();
        for (i, g) in self.gpus.clone().iter().enumerate() {
            let on = crate::gpu::find(&self.gpus, &current).is_some_and(|f| f.stable_id == g.stable_id);
            let kind = match g.kind { crate::gpu::Kind::Discrete => "discrete", crate::gpu::Kind::Integrated => "integrated", crate::gpu::Kind::Other => "software or virtual" };
            if button(ui, &p, &format!("settings.{path}.{i}"), &format!("{}  ({kind}){}", clip_text(&g.name, 46), if on { "  - chosen" } else { "" }), on) && set_at(next, path, Value::String(g.name.clone())) {
                *changed = true;
            }
        }
        if button(ui, &p, &format!("settings.{path}.auto"), "Choose automatically (a discrete GPU if there is one)", current.is_empty()) && set_at(next, path, Value::String(String::new())) {
            *changed = true;
        }
    }

    /// One setting. Edits are written into `next`; returns whether anything was.
    pub(crate) fn setting_field(&mut self, ui: &mut Ui<'_>, root: &Value, next: &mut Value, path: &str) -> bool {
        let p = self.pal.clone();
        let Some(v) = value_at(root, path) else { return false };
        let key = path.rsplit('.').next().unwrap_or(path);
        let name = title(key);
        let id = format!("set.{path}");
        match v {
            Value::Bool(b) => {
                let _r = ui.element(&row(format!("{id}.row")));
                label(ui, &name, 13, p.text);
                spacer(ui);
                if button(ui, &p, &format!("{id}.toggle"), if *b { "on" } else { "off" }, *b) {
                    return set_at(next, path, Value::Bool(!b));
                }
                false
            }
            Value::Number(n) => {
                let integer = n.is_i64() || n.is_u64();
                let x = n.as_f64().unwrap_or(0.0);
                let lo = if x >= 0.0 { 0.0 } else { -1.0e9 };
                let step = number_step(x, integer);
                match self.number_row(ui, &id, &name, x as f32, step, lo as f32, 1.0e9, if integer { 0 } else { crate::params_ui::decimals_for(step).max(1) }, "") {
                    Some(new) => {
                        let val = if integer { Value::from(new.round() as i64).as_i64().filter(|_| n.is_i64()).map(Value::from).unwrap_or_else(|| Value::from(new.round().max(0.0) as u64)) } else { serde_json::Number::from_f64(new as f64).map(Value::Number).unwrap_or(Value::Null) };
                        set_at(next, path, val)
                    }
                    None => false,
                }
            }
            Value::String(s) => {
                if let Some(options) = choices(path) {
                    let _r = ui.element(&row(format!("{id}.row")));
                    label(ui, &name, 13, p.text);
                    spacer(ui);
                    let mut hit = false;
                    for o in options {
                        if button(ui, &p, &format!("{id}.{o}"), o, s == o) {
                            hit = set_at(next, path, Value::String((*o).to_string()));
                        }
                    }
                    return hit;
                }
                let state = &mut self.fields.entry(id.clone()).or_default().0;
                if !state.focused() && state.text() != *s {
                    state.set_text(s);
                }
                let _r = ui.element(&row(format!("{id}.row")));
                label(ui, &name, 13, p.text);
                spacer(ui);
                if s.starts_with('#') {
                    let swatch = crate::settings::Hex::parse(s).map(|h| h.0).unwrap_or([0.0; 4]);
                    let _sw = ui.element(&ElementDesc::new().width(Sizing::Fixed(28.0)).height(Sizing::Fixed(20.0)).background(c(swatch)).corner_radius(CornerRadius::all(4.0)).border(Border::all(c(p.divider), 1)));
                }
                let d = ElementDesc::new().id(format!("{id}.text")).width(Sizing::Fixed(260.0)).height(Sizing::Fixed(28.0));
                let r = ui.text_field(&d, &input_style(&p), state, "", true);
                if r.changed {
                    let t = state.text();
                    return set_at(next, path, Value::String(t));
                }
                false
            }
            Value::Array(items) if path == "scan.backends" => {
                label(ui, &name, 13, p.text);
                let mut chosen: Vec<String> = items.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
                let mut hit = false;
                let _grid = ui.element(&ElementDesc::new().id(format!("{id}.grid")).width(Sizing::Grow).height(Sizing::Fit).direction(Direction::LeftToRight).child_gap(4));
                let _col = ui.element(&ElementDesc::new().id(format!("{id}.col")).width(Sizing::Grow).height(Sizing::Fit).direction(Direction::TopToBottom).child_gap(4));
                for b in BACKENDS {
                    let on = chosen.iter().any(|c| c == b);
                    if button(ui, &p, &format!("{id}.{b}"), &format!("{} {b}", if on { "[x]" } else { "[ ]" }), on) {
                        if on {
                            chosen.retain(|c| c != b);
                        } else {
                            chosen.push((*b).to_string());
                        }
                        hit = true;
                    }
                }
                hit && set_at(next, path, Value::Array(chosen.into_iter().map(Value::String).collect()))
            }
            Value::Array(items) if items.iter().all(Value::is_string) => {
                // a list of words: one box, comma separated
                let joined = items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
                let state = &mut self.fields.entry(id.clone()).or_default().0;
                if !state.focused() && state.text() != joined {
                    state.set_text(&joined);
                }
                let _r = ui.element(&row(format!("{id}.row")));
                label(ui, &name, 13, p.text);
                spacer(ui);
                let d = ElementDesc::new().id(format!("{id}.text")).width(Sizing::Fixed(320.0)).height(Sizing::Fixed(28.0));
                let r = ui.text_field(&d, &input_style(&p), state, "a, b, c", true);
                if r.changed {
                    let list: Vec<Value> = state.text().split(',').map(|x| x.trim()).filter(|x| !x.is_empty()).map(|x| Value::String(x.to_string())).collect();
                    return set_at(next, path, Value::Array(list));
                }
                false
            }
            Value::Array(items) => {
                label(ui, &format!("{name}: {} entries (edit them in gui.json)", items.len()), 12, p.text_muted);
                false
            }
            _ => false,
        }
    }

    /// Reads `next` back as settings; if it is valid, uses it and saves it, else says what is wrong and changes nothing.
    pub(crate) fn apply_settings_value(&mut self, next: Value) {
        match serde_json::from_value::<Settings>(next) {
            Ok(s) => {
                self.settings_error = None;
                self.use_settings(s);
            }
            Err(e) => self.settings_error = Some(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> Value {
        serde_json::to_value(Settings::default()).unwrap()
    }

    #[test]
    fn values_are_found_and_set_by_dotted_path() {
        let mut r = root();
        assert_eq!(value_at(&r, "canvas.snap"), Some(&Value::Bool(true)));
        assert!(set_at(&mut r, "canvas.snap", Value::Bool(false)));
        assert_eq!(value_at(&r, "canvas.snap"), Some(&Value::Bool(false)));
        assert!(!set_at(&mut r, "canvas.nope", Value::Null), "a path that is not there is not created");
        assert!(!set_at(&mut r, "nope.snap", Value::Null));
        assert!(value_at(&r, "canvas.snap.deeper").is_none());
    }

    #[test]
    fn the_screen_lists_the_categories_in_the_order_people_reach_for_them() {
        let s: Vec<String> = crate::settings_groups::listed(&root()).into_iter().map(|c| c.0).collect();
        assert_eq!(s[0], "general");
        for k in ["performance", "sound", "privacy", "remote_control", "startup"] {
            assert!(s.contains(&k.to_string()), "{k} in {s:?}");
        }
    }

    #[test]
    fn a_changed_value_is_validated_by_reading_the_whole_file_back() {
        let mut r = root();
        set_at(&mut r, "canvas.snap", Value::Bool(false));
        assert!(!serde_json::from_value::<Settings>(r.clone()).unwrap().canvas.snap);
        set_at(&mut r, "theme.accent", Value::String("not a colour".into()));
        let e = serde_json::from_value::<Settings>(r.clone()).unwrap_err().to_string();
        assert!(e.contains("not a colour"), "{e}");
        let mut r = root();
        set_at(&mut r, "keys.save", Value::String("Ctrl+".into()));
        assert!(serde_json::from_value::<Settings>(r).is_err(), "a binding with no key");
    }

    #[test]
    fn titles_and_steps() {
        assert_eq!(title("grid_min_spacing_px"), "Grid min spacing px");
        assert_eq!(title("lan"), "Lan");
        assert_eq!(number_step(1000.0, true), 10.0);
        assert_eq!(number_step(5.0, true), 1.0);
        assert_eq!(number_step(0.0, false), 0.01);
        assert_eq!(number_step(24.0, false), 1.0);
    }
}
