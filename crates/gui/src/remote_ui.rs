//! Settings > Remote Control: letting another computer control this one, and controlling other computers from here.

use crate::app::Gui;
use crate::panel::CutInput;
use crate::settings::{RemoteComputer, RemoteControlSettings};
use crate::settings_screen::set_at;
use crate::style::c;
use crate::widgets::*;
use serde_json::Value;
use sturdy::glam::Vec2;
use sturdy::ui::{AttachPoint, Border, CornerRadius, Cursor, Direction, ElementDesc, FloatTarget, Floating, Padding, Sizing, Ui};
use sturdy::widgets::TextInputStyle;

/// A token to give to the computer that will control this one: 25 letters and digits (no look-alikes) in groups of five, from the system's random
/// numbers.
pub fn generate_token() -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = [0u8; 25];
    if getrandom::fill(&mut bytes).is_err() {
        // no system randomness (it does not happen): the clock and the address of something on the stack are poor, but not nothing
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()) ^ (&bytes as *const _ as usize as u128);
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = (seed >> ((i % 16) * 8)) as u8 ^ (i as u8).wrapping_mul(97);
        }
    }
    let mut out = String::with_capacity(29);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 && i % 5 == 0 {
            out.push('-');
        }
        out.push(ALPHABET[(*b & 31) as usize] as char);
    }
    out
}

impl Gui {
    fn input_style(&self) -> TextInputStyle {
        let p = &self.pal;
        TextInputStyle { idle: c(p.raised), hovered: c(p.hover), focused: c(p.canvas), border_idle: c(p.divider), border_focused: c(p.accent), text_color: c(p.text), placeholder_color: c(p.text_muted), caret_color: c(p.text), font_size: 13, ..TextInputStyle::default() }
    }

    /// A labelled text box; returns the text when it was edited. `copy`: a Copy button laid over the right end of the box.
    pub(crate) fn text_row(&mut self, ui: &mut Ui<'_>, id: &str, name: &str, value: &str, width: f32, placeholder: &str, copy: bool) -> Option<String> {
        let p = self.pal.clone();
        let style = self.input_style();
        let state = &mut self.fields.entry(id.to_string()).or_insert_with(|| CutInput(sturdy::widgets::TextEditState::new())).0;
        if !state.focused() && state.text() != value {
            state.set_text(value);
        }
        let mut out = None;
        let mut copied = false;
        {
            let _row = ui.element(&row(format!("{id}.row")));
            label(ui, name, 12, p.text_muted);
            spacer(ui);
            let _box = ui.element(&ElementDesc::new().id(format!("{id}.box")).width(Sizing::Fixed(width)).height(Sizing::Fixed(28.0)).direction(Direction::LeftToRight));
            let desc = ElementDesc::new().id(format!("{id}.text")).width(Sizing::Fixed(width)).height(Sizing::Fixed(28.0));
            let r = ui.text_field(&desc, &style, state, placeholder, true);
            if r.changed {
                out = Some(state.text());
            }
            if copy {
                // laid over the right end of the box, in front of it
                let mut f = Floating::new(FloatTarget::Parent);
                f.element_attach_point = AttachPoint::RightCenter;
                f.parent_attach_point = AttachPoint::RightCenter;
                f.offset = Vec2::new(-4.0, 0.0);
                f.z_index = 20;
                f.capture_pointer = true;
                let cid = format!("{id}.copy");
                let hot = ui.hovered(&cid);
                {
                    let _slot = ui.element(&ElementDesc::new().id(format!("{id}.copyslot")).width(Sizing::Fit).height(Sizing::Fit).floating(Some(f)));
                    let _b = ui.element(&ElementDesc::new().id(cid.clone()).width(Sizing::Fit).height(Sizing::Fixed(20.0)).padding(Padding::symmetric(8, 0)).background(c(if hot { p.accent } else { p.hover })).corner_radius(CornerRadius::all(4.0)).border(Border::all(c(p.divider), 1)).align(sturdy::ui::ChildAlignment::center()).cursor(Cursor::Pointer));
                    label(ui, "Copy", 11, if hot { p.accent_text } else { p.text });
                }
                copied = ui.clicked(&cid);
            }
        }
        if copied {
            let text = self.fields.get(id).map(|f| f.0.text()).unwrap_or_default();
            let ok = ui.engine().primary_window_control().is_some_and(|mut w| w.set_clipboard_text(&text).is_ok());
            self.status = if text.is_empty() { "There is nothing to copy.".into() } else if ok { "Copied to the clipboard.".into() } else { "Could not reach the clipboard.".into() };
        }
        out
    }

    /// The token box: Copy over its right end and a Generate Token button under it.
    fn token_row(&mut self, ui: &mut Ui<'_>, next: &mut Value, changed: &mut bool, id: &str, path: &str, name: &str, current: &str, generate: bool) {
        let p = self.pal.clone();
        if let Some(t) = self.text_row(ui, id, name, current, 320.0, "no token: anything on the network may connect", true) {
            if set_at(next, path, Value::String(t.trim().to_string())) {
                *changed = true;
            }
        }
        if generate {
            let _row = ui.element(&row(format!("{id}.generate.row")));
            spacer(ui);
            if button(ui, &p, &format!("{id}.generate"), "Generate Token", false) {
                let token = generate_token();
                if set_at(next, path, Value::String(token.clone())) {
                    *changed = true;
                }
                if let Some(f) = self.fields.get_mut(id) {
                    f.0.set_text(&token);
                }
            }
        }
    }

    /// The whole of the Remote Control section.
    pub(crate) fn remote_control_section(&mut self, ui: &mut Ui<'_>, root: &Value, next: &mut Value, changed: &mut bool) {
        let p = self.pal.clone();
        let rc: RemoteControlSettings = self.settings.remote_control.clone();
        label(ui, "LET ANOTHER COMPUTER CONTROL THIS ONE", 11, p.text_muted);
        label(ui, "While this is on, this computer runs no effects of its own: it shows what the computer that controls it sends.", 12, p.text_muted);
        for k in ["allow_control", "name", "port", "advertise", "audio"] {
            *changed |= self.setting_field(ui, root, next, &format!("remote_control.{k}"));
        }
        self.token_row(ui, next, changed, "rc.token", "remote_control.token", "Token", &rc.token, true);
        label(ui, "Give this token to the computer that will control this one (Copy it and paste it there).", 11, p.text_muted);

        label(ui, "CONTROL OTHER COMPUTERS", 11, p.text_muted);
        label(ui, "Their lights are drawn on this canvas and what they show is computed here. They stay in your layout, with their settings, while a computer is off or away.", 12, p.text_muted);
        *changed |= self.setting_field(ui, root, next, "remote_control.find_on_network");
        if rc.find_on_network {
            self.token_row(ui, next, changed, "rc.find_token", "remote_control.find_token", "Token for computers found", &rc.find_token, false);
        }
        let mut computers = rc.computers.clone();
        let mut edited = false;
        let mut remove = None;
        for (i, comp) in computers.iter_mut().enumerate() {
            {
                let _card = ui.element(&ElementDesc::new().id(format!("rc.c.{i}")).width(Sizing::Grow).height(Sizing::Fit).direction(Direction::TopToBottom).padding(Padding::all(10)).child_gap(6).background(c(p.raised)).corner_radius(CornerRadius::all(8.0)).border(Border::all(c(p.divider), 1)));
                {
                    let _head = ui.element(&row(format!("rc.c.{i}.head")));
                    label(ui, &if comp.name.is_empty() { format!("{}:{}", comp.host, comp.port) } else { comp.name.clone() }, 13, if comp.enabled { p.text } else { p.text_muted });
                    spacer(ui);
                    if button(ui, &p, &format!("rc.c.{i}.enabled"), if comp.enabled { "controlled" } else { "not controlled" }, comp.enabled) {
                        comp.enabled = !comp.enabled;
                        edited = true;
                    }
                    if button(ui, &p, &format!("rc.c.{i}.remove"), "Remove", false) {
                        remove = Some(i);
                    }
                }
                if let Some(t) = self.text_row(ui, &format!("rc.c.{i}.name"), "Name", &comp.name, 240.0, "optional", false) {
                    comp.name = t;
                    edited = true;
                }
                if let Some(t) = self.text_row(ui, &format!("rc.c.{i}.host"), "Address", &comp.host, 240.0, "192.168.1.20", false) {
                    comp.host = t.trim().to_string();
                    edited = true;
                }
                if let Some(v) = self.number_row(ui, &format!("rc.c.{i}.port"), "Port", comp.port as f32, 1.0, 1.0, 65535.0, 0, "") {
                    comp.port = v.round() as u16;
                    edited = true;
                }
                if let Some(t) = self.text_row(ui, &format!("rc.c.{i}.token"), "Token", &comp.token, 240.0, "its token, if it has one", true) {
                    comp.token = t.trim().to_string();
                    edited = true;
                }
                let state = self.remote_state(&comp.host, comp.port);
                label(ui, &state, 11, p.text_muted);
            }
        }
        if let Some(i) = remove {
            computers.remove(i);
            // the boxes were keyed by position: let them take the text of whoever is there now
            self.fields.retain(|k, _| !k.starts_with("rc.c."));
            edited = true;
        }
        {
            let _row = ui.element(&row("rc.add.row".into()));
            if button(ui, &p, "rc.add", "Add a computer", false) {
                computers.push(RemoteComputer::default());
                edited = true;
            }
        }
        if edited && set_at(next, "remote_control.computers", serde_json::to_value(&computers).unwrap_or(Value::Null)) {
            *changed = true;
        }
    }

    /// Looks every few seconds at the computers that are controlled from here, so Settings can say whether each is there, and what it has when it
    /// is, which is remembered. Only while someone is looking (Settings) or the lights are running.
    pub(crate) fn poll_remote_computers(&mut self) {
        let looking = self.screen == crate::rail::Screen::Settings || self.live.is_some();
        let computers: Vec<_> = self.settings.remote_control.computers.iter().filter(|c| c.enabled && !c.host.trim().is_empty()).cloned().collect();
        if !looking || computers.is_empty() || self.remote_polled.elapsed() < std::time::Duration::from_secs(4) {
            return;
        }
        self.remote_polled = std::time::Instant::now();
        for c in computers {
            let (status, memory) = (self.remote_status.clone(), self.remote_memory.clone());
            let cfg = backends::remote::RemoteConfig { host: c.host.trim().to_string(), port: c.port, token: Some(c.token.clone()).filter(|t| !t.is_empty()), name: None };
            self.tasks.spawn(async move {
                let key = format!("{}:{}", cfg.host, cfg.port);
                match tokio::time::timeout(std::time::Duration::from_secs(4), backends::remote::probe(&cfg)).await {
                    Ok(Ok(p)) => {
                        status.lock().unwrap().insert(key.clone(), Ok(p.devices.len()));
                        let mut m = memory.lock().unwrap();
                        if m.get(&key) != Some(&p) {
                            m.insert(key, p);
                            save_memory(&m);
                        }
                    }
                    Ok(Err(e)) => {
                        status.lock().unwrap().insert(key, Err(e.to_string()));
                    }
                    Err(_) => {
                        status.lock().unwrap().insert(key, Err("it did not answer".into()));
                    }
                }
            });
        }
    }

    /// What is known of a computer being controlled, for the line under it.
    fn remote_state(&self, host: &str, port: u16) -> String {
        if host.trim().is_empty() {
            return "Type its address.".into();
        }
        match self.remote_status.lock().unwrap().get(&format!("{host}:{port}")) {
            Some(Ok(n)) => format!("Connected: {n} device{}.", if *n == 1 { "" } else { "s" }),
            Some(Err(e)) => {
                let seen = self.remote_memory.lock().unwrap().get(&format!("{host}:{port}")).map(|p| format!(" Last seen as {} with {}.", p.name, if p.devices.is_empty() { "no devices".to_string() } else { p.devices.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ") })).unwrap_or_default();
                format!("Not reachable now ({e}).{seen} Its lights stay in the layout and wait for it.")
            }
            None => "Not looked at yet.".into(),
        }
    }
}

fn memory_path() -> std::path::PathBuf {
    config::Config::dir().map(|d| d.join("remote-computers.json")).unwrap_or_else(|_| "remote-computers.json".into())
}

/// What each controlled computer last said about itself, by `host:port`.
pub fn load_memory() -> std::collections::HashMap<String, backends::remote::Probed> {
    std::fs::read(memory_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_memory(m: &std::collections::HashMap<String, backends::remote::Probed>) {
    let path = memory_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec_pretty(m) {
        let _ = std::fs::write(path, json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_25_characters_in_groups_of_five_with_no_look_alikes_and_never_the_same_twice() {
        let a = generate_token();
        assert_eq!(a.len(), 29, "{a}");
        assert_eq!(a.split('-').map(str::len).collect::<Vec<_>>(), vec![5; 5]);
        assert!(a.chars().all(|ch| ch == '-' || "ABCDEFGHJKLMNPQRSTUVWXYZ23456789".contains(ch)), "{a}");
        let many: std::collections::HashSet<String> = (0..200).map(|_| generate_token()).collect();
        assert_eq!(many.len(), 200);
    }
}
