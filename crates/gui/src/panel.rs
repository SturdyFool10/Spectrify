//! The side panel: the selected block (move, turn, cut, join), the shape tools (strip to ring), and the layers.

use crate::app::Gui;
use crate::edit::{Axis, BendOptions};
use crate::layers::EditorLayer;
use crate::style::c;
use crate::widgets::*;
use crate::workspace::wrap180;
use std::collections::HashMap;
use effects::EffectSpec;
use rgb::BlendMode;
use sturdy::widgets::{TextEditState, TextInputStyle};
use sturdy::ui::{Border, Clip, CornerRadius, Direction, ElementDesc, Padding, Sizing, Ui};

impl Gui {
    /// `name  -  [value]  +`: a number that can be stepped or typed. Shift and Ctrl make the buttons move 10 and 100 times as far (together, 1000).
    /// Whatever is typed or stepped to is kept within `min..=max`. Returns the new value when it changed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn number_row(&mut self, ui: &mut Ui<'_>, id: &str, name: &str, value: f32, step: f32, min: f32, max: f32, decimals: usize, unit: &str) -> Option<f32> {
        let p = self.pal.clone();
        let mult = {
            let e = ui.engine();
            let m = e.input().modifiers();
            step_multiplier(m.shift, m.control, &self.settings.canvas)
        };
        let shown = format_number(value, decimals);
        let state = &mut self.fields.entry(id.to_string()).or_default().0;
        if !state.focused() && state.text() != shown {
            state.set_text(&shown);
        }
        let mut out = None;
        let _row = ui.element(&row(format!("{id}.row")));
        label(ui, name, 12, p.text_muted);
        spacer(ui);
        if small_button(ui, &p, &format!("{id}.minus"), "-") {
            out = Some(step_value(value, -1, step, mult, min, max));
        }
        let style = TextInputStyle { idle: c(p.raised), hovered: c(p.hover), focused: c(p.canvas), border_idle: c(p.divider), border_focused: c(p.accent), text_color: c(p.text), placeholder_color: c(p.text_muted), caret_color: c(p.text), font_size: 13, ..TextInputStyle::default() };
        let desc = ElementDesc::new().id(format!("{id}.text")).width(Sizing::Fixed(72.0)).height(Sizing::Fixed(24.0));
        let was_focused = state.focused();
        let r = ui.text_field(&desc, &style, state, "", true);
        let mut note: Option<String> = None;
        if r.changed {
            // a plain number is used as it is typed; a sum waits for Enter (or for leaving the box)
            let typed = state.text();
            let clean = crate::calc::clean(&typed);
            if clean != typed {
                state.set_text(&clean);
            }
            if crate::calc::is_plain(&clean) {
                if let Some(v) = parse_number(&clean, min, max) {
                    out = Some(v);
                    // keep what was typed unless it was out of range
                    if parse_number(&clean, f32::MIN, f32::MAX) != Some(v) {
                        state.set_text(&format_number(v, decimals));
                    }
                }
            }
        }
        if r.submitted || (was_focused && !r.focused) {
            let typed = state.text();
            match crate::calc::eval(&typed) {
                Ok(x) => {
                    let v = (x as f32).clamp(min, max.max(min));
                    out = Some(v);
                    state.set_text(&format_number(v, decimals));
                }
                Err(e) => {
                    state.set_text(&format_number(out.unwrap_or(value), decimals));
                    if !typed.trim().is_empty() {
                        note = Some(format!("`{}`: {e}", typed.trim()));
                    }
                }
            }
        }
        if let Some(n) = note {
            self.status = n;
        }
        {
            // a fixed slot, so the boxes of rows with and without a unit line up
            let _u = ui.element(&ElementDesc::new().width(Sizing::Fixed(26.0)).height(Sizing::Fit));
            label(ui, unit, 12, p.text_muted);
        }
        if small_button(ui, &p, &format!("{id}.plus"), "+") {
            out = Some(step_value(value, 1, step, mult, min, max));
        }
        out.filter(|v| (v - value).abs() > f32::EPSILON)
    }

    pub(crate) fn side_panel(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        let body_h = self.body_height(ui);
        let _panel = ui.element(&ElementDesc::new().id("panel".into()).width(Sizing::Fixed(self.settings.layout.panel_width)).height(body_h.map_or(Sizing::Grow, Sizing::Fixed)).direction(Direction::TopToBottom).padding(Padding::all(12)).child_gap(10).background(c(p.panel)).border(Border { color: c(p.divider), left: 1, ..Border::default() }).clip(Clip::vertical()));
        {
            let _tabs = ui.element(&row("panel.tabs".into()));
            for (tab, name) in [(Tab::Device, "Device"), (Tab::Layers, "Layers")] {
                if button(ui, &p, &format!("panel.tab.{name}"), name, self.tab == tab) {
                    self.tab = tab;
                }
            }
        }
        // what is below the tabs scrolls on its own, whatever the canvas is doing: the panel is exactly as tall as the window lets it be
        let tabs_h = ui.element_bounds("panel.tabs").map_or(32.0, |(_, s)| s.y);
        let scroll_h = body_h.map(|h| (h - 24.0 - tabs_h - 10.0).max(60.0).floor());
        let _scroll = ui.element(&ElementDesc::new().id("panel.scroll".into()).width(Sizing::Grow).height(scroll_h.map_or(Sizing::Grow, Sizing::Fixed)).direction(Direction::TopToBottom).child_gap(10).clip(Clip::vertical()));
        match self.tab {
            Tab::Device => self.selection_section(ui),
            Tab::Layers => self.layers_tab(ui),
        }
    }

    fn selection_section(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        self.led_section(ui);
        label(ui, "SELECTION", 11, p.text_muted);
        let Some(id) = self.ws.selection.first().copied() else {
            label(ui, "Nothing selected. Click a strip or panel.", 12, p.text_muted);
            return;
        };
        let Some((object, zone)) = self.ws.editor.zone(id) else { return };
        let (oname, zname, first, len, channel, rotation) = (object.name.clone(), zone.name.clone(), zone.first, zone.len(), zone.channel, zone.transform.rotation);
        let centre = self.ws.editor.zone_bounds(id).map(|r| r.center()).unwrap_or([0.0, 0.0]);
        label(ui, &format!("{oname} / {zname}"), 14, p.text);
        if self.ws.editor.group_of(id).is_some() {
            label(ui, &format!("{len} LEDs from {} device{}", self.ws.editor.group_devices(id), if self.ws.editor.group_devices(id) == 1 { "" } else { "s" }), 12, p.text_muted);
        } else {
            label(ui, &format!("{}  of channel {channel}  ({len} LEDs)", pixel_text(zone_ref(&self.ws, id))), 12, p.text_muted);
        }
        let (nudge, turn, limit) = (self.settings.canvas.nudge, self.settings.canvas.rotate_step_degrees, self.settings.canvas.world_limit);
        let shown_turn = wrap180(rotation);
        if let Some(x) = self.number_row(ui, "sel.x", "X", centre[0], nudge, -limit, limit, 2, "") {
            self.ws.move_selected([x - centre[0], 0.0]);
        }
        if let Some(y) = self.number_row(ui, "sel.y", "Y", centre[1], nudge, -limit, limit, 2, "") {
            self.ws.move_selected([0.0, y - centre[1]]);
        }
        if let Some(t) = self.number_row(ui, "sel.turn", "Turn", shown_turn, turn, -360.0, 360.0, 1, "deg") {
            self.ws.rotate_selected(t - shown_turn);
        }
        let (sx, sy, flip_x, flip_y, resizable) = {
            let z = zone_ref(&self.ws, id);
            (z.transform.scale_x, z.transform.scale_y, z.transform.flip_x, z.transform.flip_y, z.resizable)
        };
        // Scale multiplies the distances between the LEDs, along each axis. Linked (the default) a change to one axis changes the other by the
        // same factor, so the shape stays; apart, each is its own.
        {
            let _r = ui.element(&row("sel.scalehead".into()));
            label(ui, "Scale (distance between LEDs)", 12, p.text_muted);
            spacer(ui);
            if button(ui, &p, "sel.scalelink", if self.scale_linked { "X = Y" } else { "X and Y apart" }, self.scale_linked) {
                self.scale_linked = !self.scale_linked;
            }
        }
        for (axis, now) in [(0usize, sx), (1usize, sy)] {
            let (idn, name) = if axis == 0 { ("sel.scalex", "X") } else { ("sel.scaley", "Y") };
            if let Some(v) = self.number_row(ui, idn, name, now, 0.05, 0.01, 1000.0, 2, "") {
                let linked = self.scale_linked;
                for z in self.ws.selection.clone() {
                    let t = zone_ref(&self.ws, z).transform;
                    let factor = if t.scale_x.abs() > 0.0 && axis == 0 { v / t.scale_x } else if t.scale_y.abs() > 0.0 { v / t.scale_y } else { 1.0 };
                    let (nx, ny) = match (axis, linked) {
                        (0, true) => (v, t.scale_y * factor),
                        (0, false) => (v, t.scale_y),
                        (_, true) => (t.scale_x * factor, v),
                        (_, false) => (t.scale_x, v),
                    };
                    self.ws.editor.set_zone_scale_xy(z, nx, ny);
                }
            }
        }
        // a strip whose length the controller cannot tell (an addressable header): how many LEDs are on it
        if resizable {
            if let Some(n) = self.number_row(ui, "sel.count", "LEDs on it", len as f32, 1.0, 1.0, crate::edit::MAX_RESIZED_LEDS as f32, 0, "") {
                self.ws.editor.set_zone_count(id, n.round() as usize);
            }
            label(ui, "The controller cannot tell how long this strip is: set how many LEDs are on it.", 11, p.text_muted);
        }
        {
            let _r = ui.element(&row("sel.flips".into()));
            label(ui, "Mirror", 12, p.text_muted);
            spacer(ui);
            for (idn, name, on, horizontal) in [("sel.flipx", "left-right", flip_x, true), ("sel.flipy", "top-bottom", flip_y, false)] {
                if button(ui, &p, idn, name, on) {
                    for z in self.ws.selection.clone() {
                        self.ws.editor.flip_zone(z, horizontal);
                    }
                }
            }
        }
        if self.ws.editor.group_of(id).is_some() {
            self.group_section(ui, id);
            return;
        }
        // cutting: a stepper for where, and a button; clicking with the Split tool does the same
        let grid = self.ws.editor.grid_of(id);
        if len > 1 && grid.is_none() {
            let mut at = self.cut_at.clamp(1, len - 1);
            let mult = {
                let e = ui.engine();
                let m = e.input().modifiers();
                step_multiplier(m.shift, m.control, &self.settings.canvas)
            };
            {
                let _row = ui.element(&row("sel.cut".into()));
                label(ui, "Cut after LED", 12, p.text_muted);
                if small_button(ui, &p, "cut.minus", "-") {
                    at = step_bounded(at, -1, mult, 1, len - 1);
                }
                // the number can be typed instead of stepped to
                if !self.cut_input.0.focused() && self.cut_input.0.text() != at.to_string() {
                    self.cut_input.0.set_text(&at.to_string());
                }
                let style = TextInputStyle { idle: c(p.raised), hovered: c(p.hover), focused: c(p.canvas), border_idle: c(p.divider), border_focused: c(p.accent), text_color: c(p.text), placeholder_color: c(p.text_muted), caret_color: c(p.text), font_size: 13, ..TextInputStyle::default() };
                let desc = ElementDesc::new().id("cut.text".into()).width(Sizing::Fixed(64.0)).height(Sizing::Fixed(24.0));
                let was_focused = self.cut_input.0.focused();
                let r = ui.text_field(&desc, &style, &mut self.cut_input.0, "LED", true);
                if r.changed {
                    let typed = self.cut_input.0.text();
                    let clean = crate::calc::clean(&typed);
                    if clean != typed {
                        self.cut_input.0.set_text(&clean);
                    }
                    // a plain number is used as it is typed; a sum waits for Enter (or leaving the box)
                    if crate::calc::is_plain(&clean) && !clean.contains(['-', '.']) {
                        if let Some(n) = parse_bounded(&clean, 1, len - 1) {
                            at = n;
                            if clean != n.to_string() {
                                self.cut_input.0.set_text(&n.to_string());
                            }
                        }
                    }
                }
                if r.submitted || (was_focused && !r.focused) {
                    let typed = self.cut_input.0.text();
                    match crate::calc::eval(&typed) {
                        Ok(x) => at = (x.round().max(1.0) as usize).clamp(1, len - 1),
                        Err(e) if !typed.trim().is_empty() => self.status = format!("`{}`: {e}", typed.trim()),
                        Err(_) => {}
                    }
                    self.cut_input.0.set_text(&at.to_string());
                }
                if small_button(ui, &p, "cut.plus", "+") {
                    at = step_bounded(at, 1, mult, 1, len - 1);
                }
                if button(ui, &p, "cut.go", "Split", false) {
                    match self.ws.split(id, at) {
                        Ok((a, b)) => {
                            self.status = format!("Cut into {} + {} LEDs.", self.ws.editor.zone(a).map_or(0, |z| z.1.len()), self.ws.editor.zone(b).map_or(0, |z| z.1.len()));
                            self.cut_at = 1;
                            at = 1;
                        }
                        Err(e) => self.status = e.to_string(),
                    }
                }
            }
            self.cut_at = at;
        }
        if let Some((cols, rows)) = grid {
            self.grid_cut_rows(ui, id, cols, rows);
        }
        if self.ws.selection.len() == 2 && button(ui, &p, "sel.merge", "Join the two selected blocks", false) {
            self.status = match self.ws.merge_selected() {
                Ok(_) => "Joined back into one strip.".into(),
                Err(e) => e.to_string(),
            };
        }
        self.shape_section(ui, id, len);
    }

    /// The LED picker and joining: what is picked (or the blocks selected) becomes one group, as a strip, a matrix, a loop or as it is.
    fn led_section(&mut self, ui: &mut Ui<'_>) {
        use crate::edit::ShapeKind;
        let p = self.pal.clone();
        let picked = self.ws.led_sel.len();
        let blocks = self.ws.selection.len();
        let picking = self.ws.tool == crate::workspace::Tool::Leds || picked > 0;
        if picking {
            label(ui, "LED PICKER", 11, p.text_muted);
            if picked == 0 {
                label(ui, "Click LEDs of any device, or drag a box round some (Shift keeps what is picked).", 12, p.text_muted);
            } else {
                let devices = self.ws.led_sel.iter().filter_map(|(z, i)| self.ws.editor.led_ref(*z, *i).map(|r| r.fixture)).collect::<std::collections::HashSet<_>>().len();
                label(ui, &format!("{picked} LED{} picked from {devices} device{}, in the order picked.", if picked == 1 { "" } else { "s" }, if devices == 1 { "" } else { "s" }), 12, p.text);
            }
            let _r = ui.element(&row("led.actions".into()));
            if picked > 0 && button(ui, &p, "led.clear", "Clear picks", false) {
                self.ws.led_sel.clear();
            }
            if blocks > 0 && button(ui, &p, "led.allof", "Pick all of selected blocks", false) {
                let claimed = self.ws.editor.claimed();
                for z in self.ws.selection.clone() {
                    for i in 0..self.ws.editor.leds(z).len() {
                        if !self.ws.editor.is_claimed(z, i, &claimed) && !self.ws.led_sel.contains(&(z, i)) {
                            self.ws.led_sel.push((z, i));
                        }
                    }
                }
            }
        }
        // joining needs at least two things to join: picked LEDs, or several blocks
        if picked >= 2 || (picked == 0 && blocks >= 2) {
            let what = if picked >= 2 { "the picked LEDs" } else { "the selected blocks" };
            label(ui, "JOIN INTO ONE GROUP", 11, p.text_muted);
            for line in crate::layers_panel::wrap_text(&format!("Makes {what} one group, in the order they were picked, that you can place, turn and scale as a whole. The devices keep their wiring."), 46) {
                label(ui, &line, 11, p.text_muted);
            }
            if let Some(v) = self.number_row(ui, "join.cols", "Matrix columns (0 = square)", self.join_cols as f32, 1.0, 0.0, 4096.0, 0, "") {
                self.join_cols = v.round().max(0.0) as usize;
            }
            let _r = ui.element(&row("join.shapes".into()));
            for (id, name, kind) in [("join.strip", "Strip", ShapeKind::Strip), ("join.matrix", "Matrix", ShapeKind::Matrix), ("join.loop", "Loop", ShapeKind::Loop), ("join.free", "Keep places", ShapeKind::Free)] {
                if button(ui, &p, id, name, false) {
                    match self.ws.make_group(kind, self.join_cols) {
                        Ok(_) => self.status = format!("Joined into a group. Move, turn and scale it like any block; its shape is under Selection."),
                        Err(e) => self.status = e.to_string(),
                    }
                }
            }
        }
    }

    /// A group of LEDs from anywhere: its shape and the order its LEDs are in.
    fn group_section(&mut self, ui: &mut Ui<'_>, id: crate::edit::ZoneId) {
        use crate::edit::{default_shape, GroupOrder, ShapeKind};
        use canvas::GroupShape;
        let p = self.pal.clone();
        let Some(group) = self.ws.editor.group_of(id).cloned() else { return };
        let n = group.members.len();
        let pitch = self.ws.pitch;
        label(ui, "GROUP SHAPE", 11, p.text_muted);
        let now = ShapeKind::of(&group.shape);
        {
            let _r = ui.element(&row("grp.kinds".into()));
            for (idn, name, kind) in [("grp.strip", "Strip", ShapeKind::Strip), ("grp.matrix", "Matrix", ShapeKind::Matrix), ("grp.loop", "Loop", ShapeKind::Loop), ("grp.free", "As picked", ShapeKind::Free)] {
                if button(ui, &p, idn, name, now == kind) && now != kind {
                    let _ = self.ws.editor.set_group_shape(id, default_shape(kind, n, pitch, 0));
                }
            }
        }
        let mut next = group.shape.clone();
        match &group.shape {
            GroupShape::Free => label(ui, "The LEDs are where they were when picked.", 12, p.text_muted),
            GroupShape::Strip { spacing } => {
                if let Some(v) = self.number_row(ui, "grp.spacing", "LED spacing", *spacing, 0.1, 0.01, 10_000.0, 2, "") {
                    next = GroupShape::Strip { spacing: v };
                }
            }
            GroupShape::Matrix { cols, pitch_x, pitch_y, serpentine } => {
                let mut m = (*cols, *pitch_x, *pitch_y, *serpentine);
                if let Some(v) = self.number_row(ui, "grp.cols", "Columns", *cols as f32, 1.0, 1.0, n.max(1) as f32, 0, "") {
                    m.0 = v.round().max(1.0) as usize;
                }
                if let Some(v) = self.number_row(ui, "grp.px", "Spacing across", *pitch_x, 0.1, 0.01, 10_000.0, 2, "") {
                    m.1 = v;
                }
                if let Some(v) = self.number_row(ui, "grp.py", "Spacing down", *pitch_y, 0.1, 0.01, 10_000.0, 2, "") {
                    m.2 = v;
                }
                {
                    let _r = ui.element(&row("grp.snake".into()));
                    label(ui, "Wired back and forth", 12, p.text_muted);
                    spacer(ui);
                    if button(ui, &p, "grp.serp", if m.3 { "on" } else { "off" }, m.3) {
                        m.3 = !m.3;
                    }
                }
                next = GroupShape::Matrix { cols: m.0, pitch_x: m.1, pitch_y: m.2, serpentine: m.3 };
            }
            GroupShape::Loop { radius, start_degrees, clockwise } => {
                let mut l = (*radius, *start_degrees, *clockwise);
                let rs = self.settings.ring.clone();
                if let Some(v) = self.number_row(ui, "grp.radius", "Radius", *radius, rs.radius_step, rs.min_radius, rs.max_radius, 2, "") {
                    l.0 = v;
                }
                let shown = wrap180(*start_degrees);
                if let Some(v) = self.number_row(ui, "grp.start", "First LED at", shown, self.settings.canvas.rotate_step_degrees, -360.0, 360.0, 1, "deg") {
                    l.1 = v;
                }
                {
                    let _r = ui.element(&row("grp.dir".into()));
                    label(ui, "Direction", 12, p.text_muted);
                    spacer(ui);
                    if button(ui, &p, "grp.flip", if l.2 { "clockwise" } else { "counter-clockwise" }, false) {
                        l.2 = !l.2;
                    }
                }
                next = GroupShape::Loop { radius: l.0, start_degrees: l.1, clockwise: l.2 };
            }
        }
        if next != group.shape {
            let _ = self.ws.editor.set_group_shape(id, next);
        }
        label(ui, "ORDER OF THE LEDS", 11, p.text_muted);
        {
            let _r = ui.element(&row("grp.order".into()));
            for (idn, name, order) in [("grp.rev", "Reverse", GroupOrder::Reverse), ("grp.ltr", "Left to right", GroupOrder::LeftToRight), ("grp.ttb", "Top to bottom", GroupOrder::TopToBottom), ("grp.dev", "By device", GroupOrder::ByDevice)] {
                if button(ui, &p, idn, name, false) {
                    let _ = self.ws.editor.order_group(id, order);
                }
            }
        }
        if button(ui, &p, "grp.ungroup", "Take the group apart", false) {
            self.ws.remove_device(id.object);
            self.status = "Group taken apart: its LEDs are back on their devices.".into();
        }
    }

    /// Cutting a matrix: between columns (left | right) and between rows (top / bottom). A direction one LED wide has no gap, so it is not offered.
    fn grid_cut_rows(&mut self, ui: &mut Ui<'_>, id: crate::edit::ZoneId, cols: usize, rows: usize) {
        let p = self.pal.clone();
        let (can_x, can_y) = self.ws.editor.grid_split_axes(id);
        for (axis, can, dim, name, button_text) in [(Axis::X, can_x, cols, "Cut after column", "Split left | right"), (Axis::Y, can_y, rows, "Cut after row", "Split top / bottom")] {
            if !can {
                continue;
            }
            let slot = if axis == Axis::X { &mut self.cut_x } else { &mut self.cut_y };
            *slot = (*slot).clamp(1, dim - 1);
            let value = *slot;
            let id_s = if axis == Axis::X { "sel.cut.x" } else { "sel.cut.y" };
            let new = self.number_row(ui, id_s, name, value as f32, 1.0, 1.0, (dim - 1) as f32, 0, "").map(|v| v.round() as usize);
            let slot = if axis == Axis::X { &mut self.cut_x } else { &mut self.cut_y };
            if let Some(v) = new {
                *slot = v.clamp(1, dim - 1);
            }
            let at = *slot;
            if button(ui, &p, &format!("{id_s}.go"), button_text, false) {
                match self.ws.split_grid(id, axis, at) {
                    Ok(_) => {
                        self.status = format!("Cut after {} {at}.", if axis == Axis::X { "column" } else { "row" });
                        self.cut_x = 1;
                        self.cut_y = 1;
                    }
                    Err(e) => self.status = e.to_string(),
                }
            }
        }
    }

    /// Strip to ring: wind a strip round a fan, or bend part of it into an arc.
    fn shape_section(&mut self, ui: &mut Ui<'_>, id: crate::edit::ZoneId, len: usize) {
        let p = self.pal.clone();
        let rs = self.settings.ring.clone();
        label(ui, "SHAPE", 11, p.text_muted);
        if let Some((radius, start, clockwise)) = self.ws.editor.ring_of(id) {
            label(ui, &format!("Ring of {len} LEDs, radius {radius:.2}"), 12, p.text);
            let (mut dr, mut ds, mut flip) = (0.0, 0.0, false);
            let (rstep, tstep) = (rs.radius_step, self.settings.canvas.rotate_step_degrees);
            if let Some(r) = self.number_row(ui, "ring.radius", "Radius", radius, rstep, rs.min_radius, rs.max_radius, 2, "") {
                dr = r - radius;
            }
            let shown = wrap180(start);
            if let Some(a) = self.number_row(ui, "ring.start", "First LED at", shown, tstep, -360.0, 360.0, 1, "deg") {
                ds = a - shown;
            }
            {
                let _row = ui.element(&row("ring.dir".into()));
                label(ui, "Direction", 12, p.text_muted);
                spacer(ui);
                if button(ui, &p, "ring.flip", if clockwise { "clockwise" } else { "counter-clockwise" }, false) {
                    flip = true;
                }
            }
            if dr != 0.0 || ds != 0.0 || flip {
                if let Err(e) = self.ws.editor.adjust_ring(id, dr, ds, flip) {
                    self.status = e.to_string();
                }
            }
            if button(ui, &p, "ring.straighten", "Straighten back into a strip", false) {
                let n = self.ws.straighten_selected();
                self.status = format!("{n} block{} straightened.", if n == 1 { "" } else { "s" });
            }
            return;
        }
        label(ui, "Wind a strip round a fan: its LEDs go round a circle, in order.", 12, p.text_muted);
        let step = rs.sweep_step_degrees.max(1.0);
        if let Some(v) = self.number_row(ui, "ring.sweep", "Covers", self.sweep, step, step, 360.0, 0, "deg") {
            self.sweep = v;
        }
        // 0 keeps the LEDs as far apart as they are on the strip (a long strip then makes a big ring); a number picks the ring's radius
        let auto = self.ring_radius <= 0.0;
        if let Some(v) = self.number_row(ui, "ring.radius_new", "Radius (0 = auto)", self.ring_radius, rs.radius_step, 0.0, rs.max_radius, 2, "") {
            self.ring_radius = v;
        }
        if let Some(spacing) = self.ws.editor.led_spacing(id).filter(|_| auto) {
            let r = spacing * len as f32 / std::f32::consts::TAU;
            label(ui, &format!("A full ring at this spacing has radius {r:.1}."), 11, p.text_muted);
        }
        let label_text = if self.sweep >= 359.99 { "Make ring".to_string() } else { "Make arc".to_string() };
        if button(ui, &p, "ring.make", &label_text, false) {
            let opts = BendOptions { sweep_degrees: self.sweep, radius: (self.ring_radius > 0.0).then_some(self.ring_radius), start_degrees: rs.start_degrees, clockwise: rs.clockwise };
            let (done, err) = self.ws.bend_selected(opts);
            self.status = match (done, err) {
                (0, Some(e)) => e.to_string(),
                (n, _) => format!("{n} block{} bent into a {}.", if n == 1 { "" } else { "s" }, if opts.is_full_ring() { "ring" } else { "arc" }),
            };
            if done > 0 {
                // the ring can be far bigger or smaller than the strip was: bring it into view
                self.fit_selection(ui);
            }
        }
    }
}

pub(crate) fn blend_name(b: BlendMode) -> &'static str {
    match b {
        BlendMode::Normal => "normal",
        BlendMode::Add => "add",
        BlendMode::Multiply => "multiply",
        BlendMode::Screen => "screen",
        BlendMode::Max => "max",
    }
}

pub(crate) fn next_blend(b: BlendMode) -> BlendMode {
    match b {
        BlendMode::Normal => BlendMode::Add,
        BlendMode::Add => BlendMode::Multiply,
        BlendMode::Multiply => BlendMode::Screen,
        BlendMode::Screen => BlendMode::Max,
        BlendMode::Max => BlendMode::Normal,
    }
}

fn zone_ref(ws: &crate::workspace::Workspace, id: crate::edit::ZoneId) -> &canvas::Zone {
    ws.editor.zone(id).expect("the zone exists").1
}

/// Which LEDs of the device a block drives, in words: pixel numbers for a strip, columns and rows for a matrix.
pub fn pixel_text(z: &canvas::Zone) -> String {
    match z.layout {
        canvas::ZoneLayout::Grid { cols, rows, .. } => {
            let width = z.row_stride.unwrap_or(cols).max(1);
            let (x, y) = (z.first % width, z.first / width);
            format!("columns {}-{}, rows {}-{}", x + 1, x + cols, y + 1, y + rows)
        }
        _ => format!("LEDs {}-{}", z.first, z.first + z.len().saturating_sub(1)),
    }
}

/// What the side panel shows: the selected block (the devices' side of things), or the layers that run over the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Device,
    Layers,
}

/// The text boxes of the panel's number rows, by row id.
pub type Fields = HashMap<String, CutInput>;

/// The text box of the cut stepper. Holds engine-side buffers, and is only used from the window's UI thread.
pub struct CutInput(pub TextEditState);

unsafe impl Send for CutInput {}

impl Default for CutInput {
    fn default() -> Self {
        CutInput(TextEditState::new())
    }
}

/// How far one press of a stepper moves: 1, times the Shift multiplier if Shift is held, times the Ctrl multiplier if Ctrl is held (both: both).
pub fn step_multiplier(shift: bool, ctrl: bool, c: &crate::settings::CanvasSettings) -> usize {
    let mut m = 1usize;
    if shift {
        m = m.saturating_mul(c.step_shift_multiplier.max(1));
    }
    if ctrl {
        m = m.saturating_mul(c.step_ctrl_multiplier.max(1));
    }
    m
}

/// `value` moved `direction` (-1 or 1) times `amount`, kept within `min..=max`, however big the amount.
pub fn step_bounded(value: usize, direction: i32, amount: usize, min: usize, max: usize) -> usize {
    let v = if direction < 0 { value.saturating_sub(amount) } else { value.saturating_add(amount) };
    v.clamp(min, max.max(min))
}

/// A typed number kept within `min..=max`; `None` for nothing typed. Digits too many to hold count as the largest.
pub fn parse_bounded(text: &str, min: usize, max: usize) -> Option<usize> {
    let t = text.trim();
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(t.parse::<usize>().unwrap_or(usize::MAX).clamp(min, max.max(min)))
}

/// `value` stepped `direction` times `step * mult`, kept within `min..=max`.
pub fn step_value(value: f32, direction: i32, step: f32, mult: usize, min: f32, max: f32) -> f32 {
    let v = value + direction as f32 * step * mult as f32;
    if v.is_finite() { v.clamp(min, max.max(min)) } else { value.clamp(min, max.max(min)) }
}

/// A typed number kept within `min..=max`; `None` while it is not a number yet (empty, `-`, `.`).
pub fn parse_number(text: &str, min: f32, max: f32) -> Option<f32> {
    let v: f32 = text.trim().parse().ok().filter(|v: &f32| v.is_finite())?;
    Some(v.clamp(min, max.max(min)))
}

pub fn format_number(v: f32, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    if s.starts_with('-') && s[1..].chars().all(|c| c == '0' || c == '.') { s[1..].to_string() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::CanvasSettings;

    #[test]
    fn a_matrix_block_is_described_by_its_columns_and_rows() {
        use canvas::{Zone, ZoneLayout};
        let mut z = Zone::new("m", 0, 0, ZoneLayout::Grid { cols: 4, rows: 3, pitch_x: 1.0, pitch_y: 1.0 });
        assert_eq!(pixel_text(&z), "columns 1-4, rows 1-3");
        z.first = 6 * 2 + 4;
        z.row_stride = Some(6);
        z.layout = ZoneLayout::Grid { cols: 2, rows: 1, pitch_x: 1.0, pitch_y: 1.0 };
        assert_eq!(pixel_text(&z), "columns 5-6, rows 3-3");
        assert_eq!(pixel_text(&Zone::new("s", 0, 10, ZoneLayout::Line { count: 5, length: 4.0 })), "LEDs 10-14");
    }

    #[test]
    fn shift_and_ctrl_multiply_and_stack() {
        let c = CanvasSettings::default();
        assert_eq!(step_multiplier(false, false, &c), 1);
        assert_eq!(step_multiplier(true, false, &c), 10);
        assert_eq!(step_multiplier(false, true, &c), 100);
        assert_eq!(step_multiplier(true, true, &c), 1000);
        let c = CanvasSettings { step_shift_multiplier: 5, step_ctrl_multiplier: 0, ..c };
        assert_eq!(step_multiplier(true, true, &c), 5, "a zero multiplier is treated as one");
    }

    #[test]
    fn stepping_never_leaves_the_range() {
        assert_eq!(step_bounded(5, 1, 1000, 1, 321), 321);
        assert_eq!(step_bounded(5, -1, 1000, 1, 321), 1);
        assert_eq!(step_bounded(5, 1, usize::MAX, 1, 321), 321);
        assert_eq!(step_bounded(300, 1, 10, 1, 321), 310);
        assert_eq!(step_bounded(1, -1, 1, 1, 1), 1);
    }

    #[test]
    fn a_sum_in_a_number_box_is_worked_out_and_kept_within_the_bounds() {
        let worked = |t: &str, lo: f32, hi: f32| crate::calc::eval(t).ok().map(|x| (x as f32).clamp(lo, hi));
        assert_eq!(worked("24 * 3", 0.0, 360.0), Some(72.0));
        assert_eq!(worked("(100 + 20) / 4", 0.0, 360.0), Some(30.0));
        assert_eq!(worked("90 * 10", 0.0, 360.0), Some(360.0), "too large: the largest allowed");
        assert_eq!(worked("-5 - 5", 0.0, 360.0), Some(0.0), "too small: the smallest");
        assert_eq!(worked("pi", 0.0, 1.0), None);
        // a plain number is used as it is typed, a sum waits for Enter
        assert!(crate::calc::is_plain("12.5") && !crate::calc::is_plain("12 + 5"));
    }

    #[test]
    fn number_boxes_accept_decimals_and_negatives_within_bounds() {
        assert_eq!(parse_number("12.5", -360.0, 360.0), Some(12.5));
        assert_eq!(parse_number("-45", -360.0, 360.0), Some(-45.0));
        assert_eq!(parse_number("9999", -360.0, 360.0), Some(360.0));
        assert_eq!(parse_number("-9999", -360.0, 360.0), Some(-360.0));
        assert_eq!(parse_number("-", -360.0, 360.0), None);
        assert_eq!(parse_number("", 0.0, 1.0), None);
        assert_eq!(parse_number("NaN", 0.0, 1.0), None);
        assert_eq!(parse_number("inf", 0.0, 1.0), None);
        assert_eq!(format_number(-0.0, 1), "0.0");
        assert_eq!(format_number(12.345, 2), "12.35");
    }

    #[test]
    fn stepping_a_number_uses_the_multiplier_and_stays_in_bounds() {
        assert_eq!(step_value(10.0, 1, 0.5, 10, 0.0, 100.0), 15.0);
        assert_eq!(step_value(10.0, -1, 15.0, 1000, 0.0, 100.0), 0.0);
        assert_eq!(step_value(10.0, 1, 1e30, 1000, 0.0, 100.0), 100.0);
        assert_eq!(step_value(10.0, 1, f32::INFINITY, 1, 0.0, 100.0), 10.0);
    }

    #[test]
    fn typed_numbers_are_bounded_and_junk_is_ignored() {
        assert_eq!(parse_bounded("150", 1, 321), Some(150));
        assert_eq!(parse_bounded("0", 1, 321), Some(1));
        assert_eq!(parse_bounded("99999999999999999999999", 1, 321), Some(321));
        assert_eq!(parse_bounded("", 1, 321), None);
        assert_eq!(parse_bounded("-3", 1, 321), None);
        assert_eq!(parse_bounded("12a", 1, 321), None);
    }
}
