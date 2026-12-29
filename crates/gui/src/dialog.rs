//! "Add device": a window to put hardware that is not wired to this PC on the canvas by its address (see [`crate::add_device`]).
//!
//! The form is drawn from the ecosystem table, so it has whatever fields that ecosystem needs and the defaults its backend gives.

use crate::add_device::{self, Added, Ecosystem, Kind, Values};
use crate::app::Gui;
use crate::style::{alpha, c, Palette};
use crate::widgets::*;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sturdy::glam::Vec2;
use sturdy::ui::{AlignX, AlignY, AttachPoint, Border, ChildAlignment, CornerRadius, Direction, ElementDesc, FloatTarget, Floating, Padding, Sizing, Ui};
use sturdy::widgets::{TextEditState, TextInputStyle};

type Outcome = Arc<Mutex<Option<Result<Added, String>>>>;

pub struct Dialog {
    ecos: Vec<Ecosystem>,
    eco: usize,
    fields: Vec<TextEditState>,
    /// What the last attempt said: `(text, is_error)`.
    message: Option<(String, bool)>,
    pending: Option<Outcome>,
}

/// The text states hold engine-side buffers; the dialog is only ever used from the window's UI thread.
unsafe impl Send for Dialog {}

impl Dialog {
    pub fn new() -> Dialog {
        let ecos = add_device::ecosystems();
        let mut d = Dialog { fields: Vec::new(), ecos, eco: 0, message: None, pending: None };
        d.reset();
        d
    }

    fn reset(&mut self) {
        let eco = &self.ecos[self.eco];
        self.fields = eco.fields.iter().map(|f| TextEditState::with_text(&f.default)).collect();
        self.message = None;
    }

    fn values(&self) -> Values {
        self.ecos[self.eco].fields.iter().zip(&self.fields).map(|(f, s)| (f.key.to_string(), s.text())).collect()
    }

    fn style(p: &Palette, secret: bool) -> TextInputStyle {
        TextInputStyle { idle: c(p.raised), hovered: c(p.hover), focused: c(p.canvas), border_idle: c(p.divider), border_focused: c(p.accent), text_color: c(p.text), placeholder_color: c(p.text_muted), selection_color: c(alpha(p.accent, 0.45)), caret_color: c(p.text), font_size: 13, mask_characters: secret, ..TextInputStyle::default() }
    }
}

impl Gui {
    pub(crate) fn dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(mut d) = self.dialog.take() else { return };
        let p = self.pal.clone();
        let timeout = Duration::from_secs_f32(self.settings.scan.timeout_secs.max(0.1));
        let mut close = false;
        let mut submit = false;

        // an attempt that finished
        if let Some(pending) = d.pending.clone() {
            ui.engine().request_redraw();
            let done = pending.lock().unwrap().take();
            if let Some(result) = done {
                d.pending = None;
                match result {
                    Ok(added) => {
                        let n = added.devices.len();
                        for device in &added.devices {
                            self.place(device.info());
                        }
                        self.status = format!("Added {} device{} by address and saved it to the configuration.", n, if n == 1 { "" } else { "s" });
                        self.scan();
                        close = true;
                    }
                    Err(e) => d.message = Some((e, true)),
                }
            }
        }
        let busy = d.pending.is_some();

        let viewport = ui.viewport_size();
        let mut backdrop = Floating::new(FloatTarget::Root);
        backdrop.z_index = 1000;
        backdrop.element_attach_point = AttachPoint::LeftTop;
        backdrop.parent_attach_point = AttachPoint::LeftTop;
        {
            let _b = ui.element(&ElementDesc::new().id("dialog.backdrop".into()).width(Sizing::Fixed(viewport.x)).height(Sizing::Fixed(viewport.y)).background(c(alpha([0.0, 0.0, 0.0, 1.0], 0.55))).align(ChildAlignment::center()).floating(Some(backdrop)));
            let _card = ui.element(&ElementDesc::new().id("dialog.card".into()).width(Sizing::Fixed(480.0)).height(Sizing::Fit).direction(Direction::TopToBottom).padding(Padding::all(18)).child_gap(10).background(c(p.panel)).corner_radius(CornerRadius::all(10.0)).border(Border::all(c(p.divider), 1)));
            label(ui, "Add a device by address", 16, p.text);
            label(ui, "For lights that are not plugged into this PC and were not found by scanning.", 12, p.text_muted);
            {
                let _row = ui.element(&row("dialog.eco".into()));
                label(ui, "Type", 12, p.text_muted);
                spacer(ui);
                let n = d.ecos.len();
                if !busy && small_button(ui, &p, "dialog.prev", "<") {
                    d.eco = (d.eco + n - 1) % n;
                    d.reset();
                }
                {
                    let _name = ui.element(&ElementDesc::new().id("dialog.eco.name".into()).width(Sizing::Fixed(200.0)).height(Sizing::Fixed(24.0)).align(ChildAlignment::center()));
                    label(ui, d.ecos[d.eco].name, 14, p.text);
                }
                if !busy && small_button(ui, &p, "dialog.next", ">") {
                    d.eco = (d.eco + 1) % n;
                    d.reset();
                }
            }
            label(ui, d.ecos[d.eco].blurb, 12, p.text_muted);
            let fields = d.ecos[d.eco].fields.clone();
            for (i, f) in fields.iter().enumerate() {
                let _row = ui.element(&ElementDesc::new().id(format!("dialog.row.{i}")).width(Sizing::Grow).height(Sizing::Fixed(30.0)).direction(Direction::LeftToRight).child_gap(8).align(ChildAlignment::new(AlignX::Left, AlignY::Center)));
                {
                    let _l = ui.element(&ElementDesc::new().width(Sizing::Fixed(130.0)).height(Sizing::Fit));
                    label(ui, &format!("{}{}", f.label, if f.required { " *" } else { "" }), 12, p.text_muted);
                }
                if f.kind == Kind::Choice {
                    let now = d.fields[i].text();
                    if button(ui, &p, &format!("dialog.choice.{i}"), &now, false) && !busy {
                        let at = f.options.iter().position(|o| *o == now).map_or(0, |q| q + 1);
                        d.fields[i].set_text(f.options[at % f.options.len()]);
                    }
                } else {
                    let desc = ElementDesc::new().id(format!("dialog.field.{i}")).width(Sizing::Grow).height(Sizing::Fixed(28.0));
                    let r = ui.text_field(&desc, &Dialog::style(&p, f.kind == Kind::Secret), &mut d.fields[i], f.hint, !busy);
                    if r.submitted {
                        submit = true;
                    }
                }
            }
            if let Some((m, is_error)) = &d.message {
                label(ui, m, 12, if *is_error { p.danger } else { p.text_muted });
            }
            if busy {
                label(ui, "Looking for it...", 12, p.accent);
            }
            {
                let _row = ui.element(&row("dialog.buttons".into()));
                spacer(ui);
                if button(ui, &p, "dialog.cancel", "Cancel", false) {
                    close = true;
                }
                if button(ui, &p, "dialog.add", "Add", !busy) {
                    submit = true;
                }
            }
        }
        if ui.engine().input().key_just_pressed(sturdy::prelude::Key::Escape) {
            close = true;
        }
        if submit && !busy {
            let eco = d.ecos[d.eco].clone();
            let values = d.values();
            let out: Outcome = Arc::default();
            let slot = out.clone();
            let path = config::Config::default_path().ok();
            self.tasks.spawn(async move {
                let r = add_device::add(&eco, values, timeout, path.as_deref()).await;
                *slot.lock().unwrap() = Some(r);
            });
            d.pending = Some(out);
            d.message = None;
        }
        if !close {
            self.dialog = Some(d);
        }
        let _ = Vec2::ZERO;
    }
}

// ---------------------------------------------------------------------------------------------------------------- import a shader

type ImportOutcome = Arc<Mutex<Option<Result<String, String>>>>;

/// "Import shader": takes the path of a `.slang` file, checks that it compiles, and copies it into the shaders folder.
pub struct ImportDialog {
    path: TextEditState,
    message: Option<(String, bool)>,
    pending: Option<ImportOutcome>,
}

/// See [`Dialog`]: only used from the UI thread.
unsafe impl Send for ImportDialog {}

impl ImportDialog {
    pub fn new() -> ImportDialog {
        ImportDialog { path: TextEditState::new(), message: None, pending: None }
    }
}

impl Gui {
    pub(crate) fn open_import(&mut self) {
        if self.import.is_none() {
            self.import = Some(ImportDialog::new());
        }
    }

    pub(crate) fn import_dialog(&mut self, ui: &mut Ui<'_>) {
        let Some(mut d) = self.import.take() else { return };
        let p = self.pal.clone();
        let (mut close, mut submit) = (false, false);
        if let Some(pending) = d.pending.clone() {
            ui.engine().request_redraw();
            let done = pending.lock().unwrap().take();
            if let Some(result) = done {
                d.pending = None;
                match result {
                    Ok(id) => {
                        self.status = format!("Imported the shader as `{id}`. Pick it in a layer's effect list.");
                        self.tab = crate::panel::Tab::Layers;
                        close = true;
                    }
                    Err(e) => d.message = Some((e, true)),
                }
            }
        }
        let busy = d.pending.is_some();
        let viewport = ui.viewport_size();
        let mut backdrop = Floating::new(FloatTarget::Root);
        backdrop.z_index = 1000;
        backdrop.element_attach_point = AttachPoint::LeftTop;
        backdrop.parent_attach_point = AttachPoint::LeftTop;
        {
            let _b = ui.element(&ElementDesc::new().id("import.backdrop".into()).width(Sizing::Fixed(viewport.x)).height(Sizing::Fixed(viewport.y)).background(c(alpha([0.0, 0.0, 0.0, 1.0], 0.55))).align(ChildAlignment::center()).floating(Some(backdrop)));
            let _card = ui.element(&ElementDesc::new().id("import.card".into()).width(Sizing::Fixed(520.0)).height(Sizing::Fit).direction(Direction::TopToBottom).padding(Padding::all(18)).child_gap(10).background(c(p.panel)).corner_radius(CornerRadius::all(10.0)).border(Border::all(c(p.divider), 1)));
            label(ui, "Import a shader", 16, p.text);
            for line in crate::layers_panel::wrap_text("Type or paste the path of a .slang file. It is checked first (the compiler's message is shown if it does not build) and then copied into your shaders folder, where it can be used on any layer.", 70) {
                label(ui, &line, 12, p.text_muted);
            }
            label(ui, &crate::layers_panel::clip_text(&format!("Shaders folder: {}", self.library.dir().display()), 70), 11, p.text_muted);
            let desc = ElementDesc::new().id("import.path".into()).width(Sizing::Grow).height(Sizing::Fixed(30.0));
            let r = ui.text_field(&desc, &input_style(&p), &mut d.path, "~/shaders/glow.slang", !busy);
            if r.submitted {
                submit = true;
            }
            if let Some((m, is_error)) = &d.message {
                for line in crate::layers_panel::wrap_text(m, 70).into_iter().take(10) {
                    label(ui, &line, 12, if *is_error { p.danger } else { p.text_muted });
                }
            }
            if busy {
                label(ui, "Compiling...", 12, p.accent);
            }
            {
                let _row = ui.element(&row("import.buttons".into()));
                spacer(ui);
                if button(ui, &p, "import.cancel", "Cancel", false) {
                    close = true;
                }
                if button(ui, &p, "import.go", "Import", !busy) {
                    submit = true;
                }
            }
        }
        if ui.engine().input().key_just_pressed(sturdy::prelude::Key::Escape) {
            close = true;
        }
        if submit && !busy {
            let path = crate::shaders::expand_home(&d.path.text());
            let (library, out): (_, ImportOutcome) = (self.library.clone(), Arc::default());
            let slot = out.clone();
            self.tasks.spawn_blocking(move || {
                *slot.lock().unwrap() = Some(library.import(&path));
            });
            d.pending = Some(out);
            d.message = None;
        }
        if !close {
            self.import = Some(d);
        }
    }
}
