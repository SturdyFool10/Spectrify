//! The effects studio: browse every effect, try one on a stage of LEDs with its settings in hand, put it on the canvas as a layer, and start a
//! shader of your own from a template or from a copy of any effect (the files are edited outside the editor; saving one updates the stage).

use crate::app::Gui;
use crate::layers::EditorLayer;
use crate::layers_panel::{clip_text, wrap_text, EffectEntry};
use crate::preview::{self, Preview};
use crate::style::c;
use crate::widgets::*;
use effects::{EffectSpec, Program};
use std::path::{Path, PathBuf};
use sturdy::ui::{AlignX, AlignY, Border, ChildAlignment, Clip, CornerRadius, Cursor, Direction, ElementDesc, FillQuad, Padding, Sizing, Ui};
use sturdy::widgets::{ScrollAreaState, ScrollbarStyle, TextEditState, TextInputStyle};

/// A starting point for a new shader: a working effect with every kind of setting and the inputs worth knowing about.
pub const NEW_SHADER: &str = r#"//! name My effect
//! description Describe what it looks like. Shown in the effect list.
//! param color color 0.2 0.6 1 "Colour of the bands"
//! param speed float 0.5 -4 4 "Bands per second (negative runs backwards)"
//! param width float 0.5 0.05 1 "How wide the bright part of a band is"
//! param angle float 0 0 360 "Direction of travel in degrees"
//
// An effect is one function: the colour at ONE point of the canvas. It runs where the LEDs are, but think of the canvas as continuous space:
// `s.pos` is the place in canvas units, `s.uv` is 0..1 across the whole view, `centered(s)` is the view with y from -1 to 1.
// Other inputs: time(), pointer() (the mouse), date(), audio(), and helpers such as hsv(), palette(), gnoise(), sdCircle().
// Settings declared above are read with p_<name>(): p_color(), p_speed(), ...
float4 effect(Sample s)
{
    float x = along(s, p_angle()) - time() * p_speed();
    float band = pulse(frac(x), 0.5, p_width() * 0.5);
    return float4(p_color() * band, 1.0);
}
"#;

/// What the list shows for one effect.
#[derive(Clone, Debug)]
pub struct Item {
    pub id: String,
    pub name: String,
    pub description: String,
    /// A file in the shaders folder.
    pub user: bool,
    pub program: Option<Program>,
    /// What is wrong with it, for a shader that does not compile.
    pub error: Option<String>,
    pub path: Option<PathBuf>,
}

/// A file name in `dir` that is not taken: `base.slang`, `base_2.slang`, ...
pub fn unique_path(dir: &Path, base: &str) -> PathBuf {
    let first = dir.join(format!("{base}.slang"));
    if !first.exists() {
        return first;
    }
    (2..).map(|n| dir.join(format!("{base}_{n}.slang"))).find(|p| !p.exists()).expect("some name is free")
}

/// `source` with its `//! name` line replaced (or added), for a copy that is listed next to the original.
pub fn renamed_copy(source: &str, name: &str) -> String {
    let mut done = false;
    let mut lines: Vec<String> = source
        .lines()
        .map(|l| {
            if !done && l.trim_start().starts_with("//! name") {
                done = true;
                format!("//! name {name}")
            } else {
                l.to_string()
            }
        })
        .collect();
    if !done {
        lines.insert(0, format!("//! name {name}"));
    }
    lines.join("\n") + "\n"
}

/// The preview stage's pixel box for a column of `available` width and `max_h` height: the stage's own proportions, as large as fits.
pub fn stage_box(available: f32, max_h: f32, aspect: f32) -> (f32, f32) {
    let w = available.min(max_h * aspect).max(64.0);
    (w, w / aspect)
}

/// A read-only view of a shader's source.
pub struct SourceView {
    pub text: TextEditState,
    pub scroll: ScrollAreaState,
    /// What it shows now: the effect and a fingerprint of the text.
    pub of: Option<(String, u64)>,
}

/// Engine-side buffers, only used from the window's thread (see `Dialog`).
unsafe impl Send for SourceView {}

impl Default for SourceView {
    fn default() -> Self {
        SourceView { text: TextEditState::new(), scroll: ScrollAreaState::new(), of: None }
    }
}

fn hash(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

impl Gui {
    fn studio_items(&self) -> Vec<Item> {
        let mut items: Vec<Item> = Vec::new();
        for e in self.library.snapshot().effects {
            match e.program {
                Ok(p) => items.push(Item { id: e.id.clone(), name: p.name.clone(), description: p.description.clone(), user: true, program: Some(p), error: None, path: Some(e.path) }),
                Err(msg) => items.push(Item { id: e.id.clone(), name: format!("{}.slang", e.id), description: "does not compile".into(), user: true, program: None, error: Some(msg), path: Some(e.path) }),
            }
        }
        let mut builtin: Vec<EffectEntry> = self.effect_entries().into_iter().filter(|e| !e.user).collect();
        builtin.sort_by(|a, b| a.program.name.to_lowercase().cmp(&b.program.name.to_lowercase()));
        items.extend(builtin.into_iter().map(|e| Item { id: e.program.id.clone(), name: e.program.name.clone(), description: e.program.description.clone(), user: false, program: Some(e.program), error: None, path: None }));
        items
    }

    pub(crate) fn studio_screen(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        if self.preview.is_none() {
            match Preview::start(self.settings.studio.columns.max(8), self.settings.studio.rows(), [self.settings.studio.width_units, self.settings.studio.height_units]) {
                Ok(pv) => {
                    for e in self.library.snapshot().effects {
                        if let Ok(pg) = &e.program {
                            pv.register(&e.id, &pg.source);
                        }
                    }
                    self.preview_seen = self.library.version();
                    self.preview = Some(pv);
                }
                Err(e) => self.status = format!("Could not start the preview: {e}"),
            }
        }
        // shaders saved while the studio is open reach the stage
        let version = self.library.version();
        if version != self.preview_seen {
            self.preview_seen = version;
            if let Some(pv) = &self.preview {
                for e in self.library.snapshot().effects {
                    if let Ok(pg) = &e.program {
                        pv.register(&e.id, &pg.source);
                    }
                }
            }
        }
        let items = self.studio_items();
        // a shader just created is selected as soon as the folder shows it
        if let Some(want) = self.studio_pending.clone() {
            if items.iter().any(|i| i.id == want) {
                self.studio_select(&want, &items);
                self.studio_pending = None;
            }
        }
        if self.studio_spec.program != self.studio_sel && items.iter().any(|i| i.id == self.studio_sel) {
            let id = self.studio_sel.clone();
            self.studio_select(&id, &items);
        }
        if self.studio_sel.is_empty() || !items.iter().any(|i| i.id == self.studio_sel) {
            let first = items.iter().find(|i| i.id == self.settings.new_layer_effect).or_else(|| items.iter().find(|i| i.program.is_some())).map(|i| i.id.clone());
            if let Some(id) = first {
                self.studio_select(&id, &items);
            }
        }
        let current = items.iter().find(|i| i.id == self.studio_sel).cloned();
        let _row = ui.element(&ElementDesc::new().id("studio".into()).width(Sizing::Grow).height(Sizing::Grow).direction(Direction::LeftToRight));
        self.studio_list(ui, &items);
        {
            let _div = ui.element(&ElementDesc::new().width(Sizing::Fixed(1.0)).height(Sizing::Grow).background(c(p.divider)));
        }
        self.studio_centre(ui, current.as_ref());
        {
            let _div = ui.element(&ElementDesc::new().width(Sizing::Fixed(1.0)).height(Sizing::Grow).background(c(p.divider)));
        }
        self.studio_settings(ui, current.as_ref());
    }

    fn studio_select(&mut self, id: &str, items: &[Item]) {
        self.studio_sel = id.to_string();
        self.studio_spec = EffectSpec::new(id);
        self.studio_source.of = None;
        let _ = items;
    }

    fn studio_list(&mut self, ui: &mut Ui<'_>, items: &[Item]) {
        let p = self.pal.clone();
        let _col = ui.element(&ElementDesc::new().id("studio.list".into()).width(Sizing::Fixed(300.0)).height(Sizing::Grow).direction(Direction::TopToBottom).padding(Padding::all(12)).child_gap(8));
        label(ui, "EFFECTS", 11, p.text_muted);
        {
            let state = &mut self.fields.entry("studio.filter".into()).or_default().0;
            let d = ElementDesc::new().id("studio.filter.text".into()).width(Sizing::Grow).height(Sizing::Fixed(28.0));
            ui.text_field(&d, &input_style(&p), state, "Search effects", true);
        }
        let filter = self.fields.entry("studio.filter".into()).or_default().0.text().to_lowercase();
        let _scroll = ui.element(&ElementDesc::new().id("studio.items".into()).width(Sizing::Grow).height(Sizing::Grow).direction(Direction::TopToBottom).child_gap(2).clip(Clip::vertical()));
        let mut shown_user_header = false;
        let mut shown_std_header = false;
        for it in items {
            let hay = format!("{} {} {}", it.id, it.name, it.description).to_lowercase();
            if !filter.split_whitespace().all(|w| hay.contains(w)) {
                continue;
            }
            if it.user && !shown_user_header {
                shown_user_header = true;
                label(ui, "YOURS", 10, p.text_muted);
            }
            if !it.user && !shown_std_header {
                shown_std_header = true;
                label(ui, "BUILT IN", 10, p.text_muted);
            }
            let id = format!("studio.item.{}", it.id);
            let (selected, hot) = (self.studio_sel == it.id, ui.hovered(&id));
            {
                let _r = ui.element(&ElementDesc::new().id(id.clone()).width(Sizing::Grow).height(Sizing::Fixed(46.0)).direction(Direction::TopToBottom).padding(Padding::symmetric(10, 5)).background(c(if selected { p.accent } else if hot { p.hover } else { [0.0; 4] })).corner_radius(CornerRadius::all(6.0)).cursor(Cursor::Pointer));
                label(ui, &clip_text(&it.name, 34), 13, if selected { p.accent_text } else if it.error.is_some() { p.danger } else { p.text });
                label(ui, &clip_text(&it.description, 40), 11, if selected { p.accent_text } else { p.text_muted });
            }
            if ui.clicked(&id) {
                self.studio_select(&it.id, items);
            }
        }
    }

    fn studio_centre(&mut self, ui: &mut Ui<'_>, current: Option<&Item>) {
        let p = self.pal.clone();
        let _col = ui.element(&ElementDesc::new().id("studio.centre".into()).width(Sizing::Grow).height(Sizing::Grow).direction(Direction::TopToBottom).padding(Padding::all(16)).child_gap(10).clip(Clip::both()));
        let Some(item) = current else {
            label(ui, "Pick an effect from the list.", 14, p.text_muted);
            return;
        };
        label(ui, &item.name, 20, p.text);
        for line in wrap_text(&item.description, 90) {
            label(ui, &line, 12, p.text_muted);
        }
        let avail = ui.element_bounds("studio.centre").map(|(_, s)| s.x - 32.0).unwrap_or(640.0);
        let (w, h) = stage_box(avail, 380.0, self.settings.studio.width_units / self.settings.studio.height_units.max(1e-3));
        if item.program.is_some() {
            self.stage(ui, w, h);
        } else if let Some(msg) = &item.error {
            label(ui, "This shader does not compile:", 13, p.danger);
            for line in wrap_text(msg, 90).into_iter().take(14) {
                label(ui, &line, 12, p.danger);
            }
        }
        if item.program.is_some() {
            label(ui, &format!("Stage {:.0} fps (one picture for every frame the window draws)", self.stage_fps), 11, p.text_muted);
        }
        {
            let _r = ui.element(&row("studio.actions".into()));
            if item.program.is_some() && button(ui, &p, "studio.add", "Add as a layer", false) {
                let n = self.ws.layers.list.len() + 1;
                // its points start where the canvas is, not at the stage's origin
                let mut spec = self.studio_spec.clone();
                spec.params.extend(self.fresh_effect(&spec.program).params);
                self.ws.add_layer(EditorLayer::new(format!("{} {n}", item.name), spec));
                self.status = format!("Added {} to the canvas as a layer.", item.name);
            }
            if let Some(pg) = &item.program {
                if button(ui, &p, "studio.copy", "Make my own copy", false) {
                    self.studio_copy(pg, &item.name);
                }
            }
            if button(ui, &p, "studio.new", "New shader", false) {
                self.studio_new();
            }
            if button(ui, &p, "studio.import", "Import...", false) {
                self.open_import();
            }
            if button(ui, &p, "studio.folder", "Open folder", false) {
                if let Err(e) = crate::shaders::open_folder(&self.library.dir()) {
                    self.status = format!("Could not open the shaders folder: {e}");
                }
            }
        }
        if let Some(path) = &item.path {
            label(ui, &clip_text(&path.display().to_string(), 90), 11, p.text_muted);
        }
        // the source, read only: select and copy it, edit it in your own editor
        let source = match (&item.program, &item.path) {
            (Some(pg), _) => Some(pg.source.clone()),
            (None, Some(path)) => std::fs::read_to_string(path).ok(),
            _ => None,
        };
        if let Some(src) = source {
            if self.studio_source.of.as_ref() != Some(&(item.id.clone(), hash(&src))) {
                self.studio_source.text.set_text(&src);
                // the view starts at the top left, not at the end of the text where the cursor lands after a new text
                self.studio_source.text.set_caret(0, false);
                self.studio_source.text.set_focused(false);
                self.studio_source.of = Some((item.id.clone(), hash(&src)));
            }
            label(ui, "SOURCE", 11, p.text_muted);
            // a width of its own (the column's, not the text's): a long line scrolls sideways inside the box instead of widening it and everything round it
            let desc = ElementDesc::new().id("studio.source".into()).width(Sizing::Fixed(avail.max(200.0))).height(Sizing::Fixed(260.0));
            // coloured by what each word is; read only, but selectable and copyable
            let style = TextInputStyle { read_only: true, wrap_lines: false, font_size: 12, font_id: self.code_font.unwrap_or(0), ..input_style(&p) };
            let spans = crate::highlight::spans(&src, &p.code);
            let (text, scroll) = (&mut self.studio_source.text, &mut self.studio_source.scroll);
            ui.rich_text_wrapping(&desc, &style, &ScrollbarStyle::default(), text, scroll, &spans);
        }
    }

    /// The stage: the effect over a grid of LEDs, with the pointer working as the shader's `pointer()`.
    fn stage(&mut self, ui: &mut Ui<'_>, w: f32, h: f32) {
        let p = self.pal.clone();
        let spec = self.studio_spec.clone();
        // a sound effect needs sound: the chosen devices' if they are being heard, else a stand-in signal with a steady beat
        let heard = self.heard_sound();
        let Some(pv) = &mut self.preview else { return };
        pv.show(&spec);
        ui.engine().request_redraw();
        // the frame for this very moment of the window's own clock
        let now = std::time::Instant::now();
        let (time, dt) = (now.duration_since(self.stage_clock.0).as_secs_f32(), now.duration_since(self.stage_clock.1).as_secs_f32().min(0.1));
        self.stage_clock.1 = now;
        if dt > 0.0 {
            self.stage_fps = if self.stage_fps == 0.0 { 1.0 / dt } else { self.stage_fps + (1.0 / dt - self.stage_fps) * 0.05 };
        }
        let demo = heard.is_none();
        pv.push_audio(heard.unwrap_or_else(|| preview::demo_audio(time, &mut self.stage_beat)));
        pv.tick_at(effects::clock_at(now.duration_since(self.stage_clock.0)), dt);
        self.stage_demo = demo;
        let (cols, rows) = (pv.cols, pv.rows);
        if pv.needs_audio() {
            label(ui, if demo { "Sound: a stand-in beat (choose devices in Settings > Sound to use real sound)" } else { "Sound: from your chosen devices" }, 11, p.text_muted);
        }
        let _stage = ui.element(&ElementDesc::new().id("studio.stage".into()).width(Sizing::Fixed(w)).height(Sizing::Fixed(h)).background(c([0.0, 0.0, 0.0, 1.0])).corner_radius(CornerRadius::all(8.0)).border(Border::all(c(p.divider), 1)).clip(Clip::both()));
        let bounds = ui.element_bounds("studio.stage");
        if let Some((origin, _)) = bounds {
            let (mouse, down) = {
                let e = ui.engine();
                let i = e.input();
                (i.mouse_position(), i.mouse_down(sturdy::prelude::MouseButton::Left))
            };
            let local = mouse - origin;
            let inside = local.x >= 0.0 && local.y >= 0.0 && local.x <= w && local.y <= h;
            pv.set_pointer(inside.then(|| preview::box_to_world(pv.extent, w, h, local.x, local.y)), down && inside);
        }
        // one solid square per sample, side by side with no gaps: a picture, not a field of dots
        let leds = pv.leds();
        if leds.len() == cols * rows {
            let (cw, ch) = (w / cols as f32, h / rows as f32);
            let quads: Vec<FillQuad> = leds
                .iter()
                .enumerate()
                .map(|(i, col)| {
                    let (x, y) = ((i % cols) as f32 * cw, (i / cols) as f32 * ch);
                    // a hair of overlap so no seam shows between neighbours at fractional sizes
                    FillQuad { position: sturdy::glam::Vec2::new(x, y), size: sturdy::glam::Vec2::new(cw + 0.5, ch + 0.5), color: c([col.r.clamp(0.0, 1.0), col.g.clamp(0.0, 1.0), col.b.clamp(0.0, 1.0), 1.0]), corner_radius: CornerRadius::all(0.0) }
                })
                .collect();
            ui.fill_quads(&layer("studio.stage.leds", 1, [w, h]), &quads);
        }
        if let Some(first) = pv.take_errors().into_iter().next() {
            self.status = format!("A shader could not be loaded: {first}");
        }
    }

    fn studio_settings(&mut self, ui: &mut Ui<'_>, current: Option<&Item>) {
        let p = self.pal.clone();
        let _col = ui.element(&ElementDesc::new().id("studio.settings".into()).width(Sizing::Fixed(330.0)).height(Sizing::Grow).direction(Direction::TopToBottom).padding(Padding::all(14)).child_gap(8).clip(Clip::vertical()));
        {
            let _h = ui.element(&row("studio.settings.head".into()));
            label(ui, "SETTINGS", 11, p.text_muted);
            spacer(ui);
            if let Some(Item { id, program: Some(pg), .. }) = current {
                if crate::params_ui::is_customised(pg, &self.studio_spec) && button(ui, &p, "studio.reset", "Reset", false) {
                    self.studio_spec = EffectSpec::new(id.clone());
                }
            }
        }
        let Some(Item { program: Some(pg), .. }) = current else { return };
        let mut spec = self.studio_spec.clone();
        self.param_controls(ui, "studio.p", pg, &mut spec);
        self.studio_spec = spec;
        let _ = (AlignX::Left, AlignY::Top, ChildAlignment::center(), Direction::TopToBottom);
    }

    /// A copy of an effect in the shaders folder, ready to edit.
    fn studio_copy(&mut self, program: &Program, name: &str) {
        let dir = self.library.dir();
        let path = unique_path(&dir, &format!("{}_copy", program.id));
        let id = crate::shaders::id_for(path.file_stem().and_then(|s| s.to_str()).unwrap_or("copy"));
        let text = renamed_copy(&program.source, &format!("{name} (copy)"));
        self.status = match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, text)) {
            Ok(()) => {
                self.studio_pending = Some(id);
                format!("Copied to {}. Edit it in your editor; saving updates the stage.", path.display())
            }
            Err(e) => format!("Could not write {}: {e}", path.display()),
        };
    }

    /// A new shader from the template.
    fn studio_new(&mut self) {
        let dir = self.library.dir();
        let path = unique_path(&dir, "my_effect");
        let id = crate::shaders::id_for(path.file_stem().and_then(|s| s.to_str()).unwrap_or("my_effect"));
        self.status = match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, NEW_SHADER)) {
            Ok(()) => {
                self.studio_pending = Some(id);
                format!("Created {}. Edit it in your editor; saving updates the stage.", path.display())
            }
            Err(e) => format!("Could not write {}: {e}", path.display()),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_shader_template_compiles_and_declares_its_settings() {
        let p = crate::shaders::check("my_effect", NEW_SHADER).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(p.name, "My effect");
        assert_eq!(p.params.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), vec!["color", "speed", "width", "angle"]);
    }

    #[test]
    fn a_copy_gets_its_own_name_and_a_free_file() {
        let src = "//! name Fire\n//! description Flames.\nfloat4 effect(Sample s) { return 1; }\n";
        let copy = renamed_copy(src, "Fire (copy)");
        assert!(copy.starts_with("//! name Fire (copy)\n//! description Flames."));
        assert_eq!(crate::shaders::check("c", &copy).unwrap().name, "Fire (copy)");
        assert!(renamed_copy("float4 effect(Sample s) { return 1; }", "X").starts_with("//! name X\n"));
        let dir = std::env::temp_dir().join(format!("spectrify-studio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(unique_path(&dir, "fire_copy"), dir.join("fire_copy.slang"));
        std::fs::write(dir.join("fire_copy.slang"), "x").unwrap();
        assert_eq!(unique_path(&dir, "fire_copy"), dir.join("fire_copy_2.slang"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_stage_keeps_its_proportions() {
        let (w, h) = stage_box(900.0, 380.0, 64.0 / 36.0);
        assert!((w / h - 64.0 / 36.0).abs() < 1e-4 && h <= 380.0 + 1e-3, "{w} x {h}");
        let (w, h) = stage_box(300.0, 380.0, 64.0 / 36.0);
        assert!((w - 300.0).abs() < 1e-4 && (h - 168.75).abs() < 1e-3);
    }
}
