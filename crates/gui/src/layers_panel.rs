//! The Layers tab: layers are effects that run over the canvas, not properties of a device. A layer covers the whole canvas unless it is
//! pointed at particular blocks, and every LED takes the colour the layers give at the place it sits. Each layer's effect is picked from the
//! built-in ones and the user's own shaders, and the effect's declared parameters become its settings.

use crate::app::Gui;
use crate::layers::EditorLayer;
use crate::panel::{blend_name, next_blend};
use crate::style::c;
use crate::widgets::*;
use effects::{EffectSpec, Program};
use sturdy::ui::{Border, CornerRadius, Direction, ElementDesc, FloatTarget, Padding, Sizing, Ui};

/// An effect the picker offers.
#[derive(Clone, Debug)]
pub struct EffectEntry {
    pub program: Program,
    /// Written by the user (a file in the shaders folder) rather than built in.
    pub user: bool,
}

/// Whether `entry` matches what was typed in the picker's filter: any word in its id, name or description.
pub fn matches_filter(entry: &EffectEntry, filter: &str) -> bool {
    let hay = format!("{} {} {}", entry.program.id, entry.program.name, entry.program.description).to_lowercase();
    filter.to_lowercase().split_whitespace().all(|w| hay.contains(w))
}

/// Cuts text to `max` characters with an ellipsis, for one-line labels.
pub fn clip_text(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max.saturating_sub(1)).collect::<String>() + "…"
    }
}

/// Breaks `s` into lines of at most `width` characters at spaces.
pub fn wrap_text(s: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in s.lines() {
        let mut line = String::new();
        for word in raw.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

impl Gui {
    /// Every effect that can be put on a layer: the user's own shaders that compile first, then the built-in ones, each alphabetical.
    pub(crate) fn effect_entries(&self) -> Vec<EffectEntry> {
        let mut user: Vec<EffectEntry> = self.library.snapshot().effects.into_iter().filter_map(|e| e.program.ok()).map(|program| EffectEntry { program, user: true }).collect();
        user.sort_by(|a, b| a.program.name.to_lowercase().cmp(&b.program.name.to_lowercase()));
        let mut builtin: Vec<EffectEntry> = self.std_programs.iter().filter(|p| !user.iter().any(|u| u.program.id == p.id)).cloned().map(|program| EffectEntry { program, user: false }).collect();
        builtin.sort_by(|a, b| a.program.name.to_lowercase().cmp(&b.program.name.to_lowercase()));
        user.extend(builtin);
        user
    }

    pub(crate) fn layers_tab(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        let entries = self.effect_entries();
        {
            let _head = ui.element(&row("layers.head".into()));
            label(ui, "LAYERS", 11, p.text_muted);
            spacer(ui);
            if button(ui, &p, "layers.add", "+ Layer", false) {
                let id = if entries.iter().any(|e| e.program.id == self.settings.new_layer_effect) { self.settings.new_layer_effect.clone() } else { entries.first().map(|e| e.program.id.clone()).unwrap_or_default() };
                let n = self.ws.layers.list.len() + 1;
                let spec = self.fresh_effect(&id);
                let at = self.ws.add_layer(EditorLayer::new(format!("Layer {n}"), spec));
                self.sel_layer = at;
            }
        }
        label(ui, "A layer is an effect over the whole canvas. Each LED shows what the layers give where it sits.", 11, p.text_muted);
        if self.ws.layers.list.is_empty() {
            label(ui, "No layers yet. Add one.", 12, p.text_muted);
        }
        self.sel_layer = self.sel_layer.min(self.ws.layers.list.len().saturating_sub(1));
        // top layer first, as in any layers panel
        for i in (0..self.ws.layers.list.len()).rev() {
            self.layer_card(ui, i, &entries);
        }
        self.shaders_section(ui);
    }

    fn layer_card(&mut self, ui: &mut Ui<'_>, i: usize, entries: &[EffectEntry]) {
        let p = self.pal.clone();
        let l = self.ws.layers.list[i].clone();
        let open = self.sel_layer == i;
        let program = entries.iter().find(|e| e.program.id == l.effect.program).map(|e| e.program.clone());
        let _card = ui.element(&ElementDesc::new().id(format!("layer.{i}")).width(Sizing::Grow).height(Sizing::Fit).direction(Direction::TopToBottom).padding(Padding::all(8)).child_gap(6).background(c(if open { p.raised } else { p.panel })).corner_radius(CornerRadius::all(8.0)).border(Border::all(c(if open { p.accent } else { p.divider }), 1)));
        {
            let _top = ui.element(&row(format!("layer.{i}.top")));
            if small_button(ui, &p, &format!("layer.{i}.eye"), if l.visible { "o" } else { "-" }) {
                self.ws.layers.list[i].visible = !l.visible;
            }
            let title = format!("{}  ·  {}", l.name, program.as_ref().map_or(l.effect.program.clone(), |p| p.name.clone()));
            if button(ui, &p, &format!("layer.{i}.select"), &clip_text(&title, 28), open) {
                self.sel_layer = i;
                self.picker = None;
            }
            spacer(ui);
            if small_button(ui, &p, &format!("layer.{i}.up"), "^") {
                self.sel_layer = self.ws.layers.shift(i, true);
            }
            if small_button(ui, &p, &format!("layer.{i}.down"), "v") {
                self.sel_layer = self.ws.layers.shift(i, false);
            }
            if small_button(ui, &p, &format!("layer.{i}.del"), "x") {
                self.ws.layers.remove(i);
                self.picker = None;
                return;
            }
        }
        if !open {
            return;
        }
        // name
        {
            let id = format!("layer.{i}.name");
            let state = &mut self.fields.entry(id.clone()).or_default().0;
            if !state.focused() && state.text() != l.name {
                state.set_text(&l.name);
            }
            let _r = ui.element(&row(format!("{id}.row")));
            label(ui, "Name", 12, p.text_muted);
            let desc = ElementDesc::new().id(format!("{id}.text")).width(Sizing::Grow).height(Sizing::Fixed(26.0));
            let r = ui.text_field(&desc, &input_style(&p), state, "Layer name", true);
            if r.changed {
                let t = state.text();
                if !t.trim().is_empty() {
                    self.ws.layers.list[i].name = t;
                }
            }
        }
        // effect
        {
            let _r = ui.element(&row(format!("layer.{i}.effectrow")));
            label(ui, "Effect", 12, p.text_muted);
            spacer(ui);
            let name = program.as_ref().map_or(format!("{} (missing)", l.effect.program), |p| p.name.clone());
            if button(ui, &p, "layer.effect.btn", &format!("{}  v", clip_text(&name, 24)), self.picker == Some(i)) {
                self.picker = if self.picker == Some(i) { None } else { Some(i) };
                self.picker_scroll = 0;
            }
        }
        match &program {
            Some(pg) if !pg.description.is_empty() => {
                for line in wrap_text(&pg.description, 46) {
                    label(ui, &line, 11, p.text_muted);
                }
            }
            Some(_) => {}
            None => {
                label(ui, "This effect is not available (its shader is missing or does not compile).", 11, p.danger);
            }
        }
        {
            let _r = ui.element(&row(format!("layer.{i}.blendrow")));
            label(ui, "Blend", 12, p.text_muted);
            spacer(ui);
            if button(ui, &p, &format!("layer.{i}.blend"), blend_name(l.blend), false) {
                self.ws.layers.list[i].blend = next_blend(l.blend);
            }
        }
        if let Some(v) = self.number_row(ui, &format!("layer.{i}.opacity"), "Opacity", l.opacity * 100.0, self.settings.canvas.opacity_step_percent, 0.0, 100.0, 0, "%") {
            self.ws.layers.list[i].opacity = v / 100.0;
        }
        if let Some(v) = self.number_row(ui, &format!("layer.{i}.ease"), "Ease time", l.ease_secs, 0.5, 0.0, 60.0, 1, "s") {
            self.ws.layers.list[i].ease_secs = v;
        }
        if l.ease_secs > 0.0 {
            let _r = ui.element(&row(format!("layer.{i}.curverow")));
            label(ui, "Ease curve", 12, p.text_muted);
            spacer(ui);
            if button(ui, &p, &format!("layer.{i}.curve"), l.ease_curve.name(), false) {
                self.ws.layers.list[i].ease_curve = l.ease_curve.next();
            }
        }
        // where it applies
        let covers = if l.covers_everything() { "Covers: the whole canvas".to_string() } else { format!("Covers only: {}", l.targets.iter().map(|k| k.zone.as_str()).collect::<Vec<_>>().join(", ")) };
        for line in wrap_text(&covers, 46) {
            label(ui, &line, 12, p.text_muted);
        }
        {
            let selected = self.ws.selected_keys().len();
            let _r = ui.element(&row(format!("layer.{i}.aim")));
            if button(ui, &p, &format!("layer.{i}.use"), &format!("Only selected ({selected})"), false) {
                self.ws.assign_selection(i);
            }
            if button(ui, &p, &format!("layer.{i}.all"), "Whole canvas", l.covers_everything()) {
                self.ws.layers.set_targets(i, std::iter::empty());
            }
        }
        // the effect's own settings, from what it declares
        if let Some(pg) = program {
            {
                let _r = ui.element(&row(format!("layer.{i}.settings")));
                label(ui, "SETTINGS", 11, p.text_muted);
                spacer(ui);
                if crate::params_ui::is_customised(&pg, &l.effect) && button(ui, &p, &format!("layer.{i}.reset"), "Reset", false) {
                    self.ws.layers.list[i].effect = self.fresh_effect(&l.effect.program);
                }
            }
            let mut spec = self.ws.layers.list[i].effect.clone();
            self.param_controls(ui, &format!("layer.{i}.p"), &pg, &mut spec);
            if spec != self.ws.layers.list[i].effect {
                self.ws.layers.list[i].effect = spec;
            }
        }
    }

    /// The effect list under the effect button of the open layer.
    pub(crate) fn effect_picker(&mut self, ui: &mut Ui<'_>) {
        let Some(i) = self.picker else { return };
        if i >= self.ws.layers.list.len() {
            self.picker = None;
            return;
        }
        let p = self.pal.clone();
        let entries = self.effect_entries();
        let filter = self.fields.entry("picker.filter".into()).or_default().0.text();
        let shown: Vec<&EffectEntry> = entries.iter().filter(|e| matches_filter(e, &filter)).collect();
        let rows = self.settings.layout.picker_rows.max(3);
        let wheel = {
            let e = ui.engine();
            let w = e.input().wheel_delta().y;
            w
        };
        if wheel != 0.0 && ui.hovered("picker") {
            self.picker_scroll = (self.picker_scroll as f32 - wheel.signum() * 2.0).max(0.0) as usize;
        }
        self.picker_scroll = self.picker_scroll.min(shown.len().saturating_sub(rows));
        let mut chosen: Option<String> = None;
        {
            let mut desc = popup(&p, "picker", FloatTarget::Element("layer.effect.btn".into()), true, 340.0);
            desc = desc.child_gap(4);
            let _menu = ui.element(&desc);
            {
                let state = &mut self.fields.entry("picker.filter".into()).or_default().0;
                let d = ElementDesc::new().id("picker.filter.text".into()).width(Sizing::Grow).height(Sizing::Fixed(26.0));
                ui.text_field(&d, &input_style(&p), state, "Search effects", true);
            }
            if shown.is_empty() {
                label(ui, "Nothing matches.", 12, p.text_muted);
            }
            for (n, e) in shown.iter().enumerate().skip(self.picker_scroll).take(rows) {
                let id = format!("picker.row.{n}");
                let hot = ui.hovered(&id);
                {
                    let current = self.ws.layers.list[i].effect.program == e.program.id;
                    let _r = ui.element(&ElementDesc::new().id(id.clone()).width(Sizing::Grow).height(Sizing::Fixed(44.0)).direction(Direction::TopToBottom).padding(Padding::symmetric(10, 4)).background(c(if current { p.accent } else if hot { p.hover } else { [0.0; 4] })).corner_radius(CornerRadius::all(5.0)).cursor(sturdy::ui::Cursor::Pointer));
                    label(ui, &format!("{}{}", e.program.name, if e.user { "   (yours)" } else { "" }), 13, if current { p.accent_text } else { p.text });
                    label(ui, &clip_text(&e.program.description, 52), 11, if current { p.accent_text } else { p.text_muted });
                }
                if ui.clicked(&id) {
                    chosen = Some(e.program.id.clone());
                }
            }
            if shown.len() > rows {
                label(ui, &format!("{}-{} of {}  (scroll for more)", self.picker_scroll + 1, (self.picker_scroll + rows).min(shown.len()), shown.len()), 11, p.text_muted);
            }
        }
        if let Some(id) = chosen {
            self.ws.layers.list[i].effect = self.fresh_effect(&id);
            self.picker = None;
        } else if ui.clicked_outside("picker") && !ui.hovered("layer.effect.btn") {
            self.picker = None;
        }
    }

    /// The user's own shaders: where they live, how to add one, and what is wrong with the ones that do not compile.
    fn shaders_section(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        let snap = self.library.snapshot();
        label(ui, "YOUR SHADERS", 11, p.text_muted);
        for line in wrap_text("Write a .slang file in any editor, then import it or save it into the shaders folder. It is picked up as you save.", 46) {
            label(ui, &line, 11, p.text_muted);
        }
        {
            let _r = ui.element(&row("shaders.buttons".into()));
            if button(ui, &p, "shaders.import", "Import...", false) {
                self.open_import();
            }
            if button(ui, &p, "shaders.folder", "Open folder", false) {
                if let Err(e) = crate::shaders::open_folder(&snap.dir) {
                    self.status = format!("Could not open the shaders folder: {e}");
                }
            }
        }
        label(ui, &clip_text(&snap.dir.display().to_string(), 46), 11, p.text_muted);
        if snap.effects.is_empty() {
            label(ui, "No shaders of your own yet.", 11, p.text_muted);
        }
        for e in &snap.effects {
            match &e.program {
                Ok(pg) => label(ui, &format!("{}  ({} settings)", pg.name, pg.params.len()), 12, p.text),
                Err(msg) => {
                    label(ui, &format!("{}.slang does not compile:", e.id), 12, p.danger);
                    for line in wrap_text(msg, 46).into_iter().take(8) {
                        label(ui, &line, 11, p.danger);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, name: &str, desc: &str) -> EffectEntry {
        EffectEntry { program: Program::from_source(id, format!("//! name {name}\n//! description {desc}\nfloat4 effect(Sample s) {{ return 1; }}")).unwrap(), user: false }
    }

    #[test]
    fn the_picker_filter_matches_any_word_in_the_id_name_or_description() {
        let fire = entry("fire", "Fire", "Flames rising along a direction");
        assert!(matches_filter(&fire, ""));
        assert!(matches_filter(&fire, "FIRE"));
        assert!(matches_filter(&fire, "flames rising"));
        assert!(!matches_filter(&fire, "flames water"));
        assert!(matches_filter(&entry("palette_flow", "Palette flow", "x"), "palette"));
    }

    #[test]
    fn long_text_is_cut_and_wrapped_to_the_panel() {
        assert_eq!(clip_text("short", 10), "short");
        assert_eq!(clip_text("a long sentence indeed", 8), "a long …");
        let lines = wrap_text("one two three four five six seven", 12);
        assert!(lines.iter().all(|l| l.chars().count() <= 12), "{lines:?}");
        assert_eq!(lines.join(" "), "one two three four five six seven");
        assert!(wrap_text("", 10).is_empty());
        assert_eq!(wrap_text("averyveryverylongwordthatcannotbebroken", 10).len(), 1);
    }
}
