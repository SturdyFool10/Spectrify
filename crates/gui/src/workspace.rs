//! The editor's state and what the pointer does to it.
//!
//! [`Workspace`] owns the canvas being edited, the layers, the camera and the selection. Pointer input arrives as world coordinates
//! ([`Workspace::press`], [`Workspace::drag`], [`Workspace::release`]) so the whole interaction is testable without a window.

use crate::camera::Camera;
use crate::edit::{Axis, BendOptions, EditError, Editor, Hit, ZoneId};
use crate::layers::{EditorLayer, Layers, ZoneKey};
use rgb::DeviceInfo;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tool {
    /// Click to select, drag to move.
    #[default]
    Select,
    /// Click on a strip to cut it between two LEDs.
    Split,
    /// Click LEDs (of any device) to pick them, or drag a box round some: what is picked can be made into a group.
    Leds,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    None,
    /// Panning the view; the pointer's last screen position is tracked by the caller (it gives pixel deltas).
    Pan,
    /// Moving one block. `grab` is where inside the block the pointer took hold, so it does not jump to the pointer.
    Block { zone: ZoneId, grab: [f32; 2] },
    Device { object: usize, last: [f32; 2] },
    /// Turning the selection about `pivot` by the rotation handle. `last` is the pointer's last angle about the pivot, `raw` the turn the
    /// pointer has made so far and `applied` how much of it the blocks have been given (they differ when angles snap).
    Rotate { pivot: [f32; 2], last: f32, raw: f32, applied: f32 },
    /// Drawing a box to pick the LEDs inside it.
    Band { from: [f32; 2], to: [f32; 2] },
    /// Moving the marker of an effect's point (`Workspace::point_drag` says which).
    Point,
}

/// A marker on the canvas for a point parameter of a layer's effect (the middle of a ripple, of a swirl): dragging it moves the point.
#[derive(Clone, Debug, PartialEq)]
pub struct PointHandle {
    pub layer: usize,
    pub name: String,
    pub at: [f32; 2],
}

/// What a press did, for the caller (status line, cursor).
#[derive(Clone, Debug, PartialEq)]
pub enum Pressed {
    Nothing,
    Selected(ZoneId),
    Panning,
    Cut(ZoneId, ZoneId),
    Refused(String),
    /// An LED was picked or let go; this many are picked now.
    Leds(usize),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Saved {
    canvas: canvas::Canvas,
    layers: Layers,
    camera: Camera,
    snap: bool,
}

#[derive(Clone, Debug)]
pub struct Workspace {
    pub editor: Editor,
    pub layers: Layers,
    pub camera: Camera,
    pub selection: Vec<ZoneId>,
    pub tool: Tool,
    /// Block positions snap to the dot grid (the first LED lands on a dot).
    pub snap: bool,
    /// World units between the finest grid dots: what snapping rounds to.
    pub unit: f32,
    /// World units between a new device's LEDs.
    pub pitch: f32,
    drag: Drag,
    pub hover: Option<Hit>,
    /// While turning with the handle: angles snap to multiples of this many degrees (the caller sets it from the modifier keys).
    pub angle_snap: Option<f32>,
    /// Nothing is placed further than this from the origin.
    pub world_limit: f32,
    /// The LEDs picked with the LED tool, in the order they were picked (the order a group made of them is wired in).
    pub led_sel: Vec<(ZoneId, usize)>,
    /// The markers of the layers' point parameters, as of the last frame (set by the window, which knows the effects).
    pub points: Vec<PointHandle>,
    point_drag: Option<(usize, String)>,
}

/// An angle in degrees as an equivalent one in `(-180, 180]`.
pub fn wrap180(a: f32) -> f32 {
    let r = (a + 180.0).rem_euclid(360.0) - 180.0;
    if r <= -180.0 { 180.0 } else { r }
}

impl Default for Workspace {
    fn default() -> Self {
        Workspace { editor: Editor::new(), layers: Layers::default(), camera: Camera::default(), selection: Vec::new(), tool: Tool::Select, snap: true, unit: 1.0, pitch: 1.0, drag: Drag::None, hover: None, angle_snap: None, world_limit: 100_000.0, led_sel: Vec::new(), points: Vec::new(), point_drag: None }
    }
}

impl Workspace {
    pub fn new() -> Workspace {
        Workspace::default()
    }

    /// Takes the canvas settings: zoom limits, grid unit, LED pitch. Called after loading, since a saved workspace does not carry them.
    pub fn apply(&mut self, c: &crate::settings::CanvasSettings) {
        self.camera.min_zoom = c.min_zoom;
        self.camera.max_zoom = c.max_zoom;
        self.camera.zoom = self.camera.zoom.clamp(c.min_zoom, c.max_zoom);
        self.unit = c.grid_unit.max(1e-6);
        self.pitch = c.led_pitch;
        self.world_limit = c.world_limit;
    }

    /// `v` rounded to the nearest grid unit.
    fn snapped(&self, v: f32) -> f32 {
        (v / self.unit).round() * self.unit
    }

    // ------------------------------------------------------------------ devices

    /// Drops a device at `at` (snapped to the grid) and selects its zones.
    pub fn add_device(&mut self, info: &DeviceInfo, at: [f32; 2]) -> usize {
        let at = if self.snap { [self.snapped(at[0]), self.snapped(at[1])] } else { at };
        let existed = self.editor.object_of(&info.id).is_some();
        let object = self.editor.place(info, at, self.pitch);
        if !existed {
            self.selection = (0..self.editor.canvas.objects[object].zones.len()).map(|zone| ZoneId { object, zone }).collect();
        }
        object
    }

    pub fn remove_device(&mut self, object: usize) {
        self.led_sel.clear();
        if let Some(o) = self.editor.canvas.objects.get(object) {
            let fixture = o.fixture.clone();
            self.editor.remove(object);
            self.layers.fixture_removed(&fixture);
            self.selection.retain(|z| z.object != object);
            for z in &mut self.selection {
                if z.object > object {
                    z.object -= 1;
                }
            }
            self.drag = Drag::None;
        }
    }

    pub fn key(&self, id: ZoneId) -> Option<ZoneKey> {
        self.editor.zone(id).map(|(o, z)| ZoneKey::new(o.fixture.clone(), z.name.clone()))
    }

    pub fn selected_keys(&self) -> Vec<ZoneKey> {
        self.selection.iter().filter_map(|id| self.key(*id)).collect()
    }

    // ------------------------------------------------------------------ pointer

    /// Where the pointer is: updates what is under it.
    pub fn hover_at(&mut self, world: [f32; 2], radius: f32) {
        self.hover = self.editor.hit(world, radius);
    }

    /// The left button went down at `world`. `radius` is the pick radius in world units (a few pixels' worth); `shift` adds to the selection and
    /// `device` (ctrl/alt) drags the whole device instead of a block.
    pub fn press(&mut self, world: [f32; 2], radius: f32, shift: bool, device: bool) -> Pressed {
        let hit = self.editor.hit(world, radius);
        match (self.tool, hit) {
            (Tool::Leds, Some(Hit::Led { zone, led })) => {
                match self.led_sel.iter().position(|x| *x == (zone, led)) {
                    Some(p) => {
                        self.led_sel.remove(p);
                    }
                    None => self.led_sel.push((zone, led)),
                }
                Pressed::Leds(self.led_sel.len())
            }
            (Tool::Leds, _) => {
                if !shift {
                    // a new box replaces what was picked unless Shift keeps it
                    self.led_sel.clear();
                }
                self.drag = Drag::Band { from: world, to: world };
                Pressed::Nothing
            }
            (Tool::Split, Some(h)) => {
                let id = h.zone();
                if let Some(cut) = self.editor.grid_cut(id, world) {
                    return match self.split_grid(id, cut.axis, cut.at) {
                        Ok((a, b)) => Pressed::Cut(a, b),
                        Err(e) => Pressed::Refused(e.to_string()),
                    };
                }
                let Some(cut) = self.editor.cut_index(id, world) else { return Pressed::Refused("this block cannot be cut".into()) };
                match self.split(id, cut) {
                    Ok((a, b)) => Pressed::Cut(a, b),
                    Err(e) => Pressed::Refused(e.to_string()),
                }
            }
            (Tool::Split, None) => Pressed::Nothing,
            (Tool::Select, Some(h)) => {
                let id = h.zone();
                if shift {
                    match self.selection.iter().position(|s| *s == id) {
                        Some(p) => {
                            self.selection.remove(p);
                        }
                        None => self.selection.push(id),
                    }
                } else if !self.selection.contains(&id) {
                    self.selection = vec![id];
                }
                self.drag = if device {
                    Drag::Device { object: id.object, last: world }
                } else {
                    let centre = self.editor.zone_bounds(id).map(|r| r.center()).unwrap_or(world);
                    Drag::Block { zone: id, grab: [world[0] - centre[0], world[1] - centre[1]] }
                };
                Pressed::Selected(id)
            }
            (Tool::Select, None) => {
                if !shift {
                    self.selection.clear();
                }
                self.drag = Drag::Pan;
                Pressed::Panning
            }
        }
    }

    /// The pointer moved with the button held. For a pan, `screen_delta` is the pixel movement since the last call.
    pub fn drag(&mut self, world: [f32; 2], screen_delta: [f32; 2]) {
        match self.drag {
            Drag::None => {}
            Drag::Pan => self.camera.pan_by_pixels(screen_delta[0], screen_delta[1]),
            Drag::Block { zone, grab } => {
                // every selected block moves by the same amount as the one grabbed
                let Some(centre) = self.editor.zone_bounds(zone).map(|r| r.center()) else { return };
                let wanted = [world[0] - grab[0], world[1] - grab[1]];
                let mut delta = [wanted[0] - centre[0], wanted[1] - centre[1]];
                if self.snap {
                    // land the grabbed block's first LED on a dot
                    if let Some(first) = self.editor.leds(zone).first().copied() {
                        let target = [first[0] + delta[0], first[1] + delta[1]];
                        delta = [delta[0] + (self.snapped(target[0]) - target[0]), delta[1] + (self.snapped(target[1]) - target[1])];
                    }
                }
                let ids: Vec<ZoneId> = if self.selection.contains(&zone) { self.selection.clone() } else { vec![zone] };
                for id in ids {
                    self.editor.move_zone(id, delta);
                    self.keep_in_world(id);
                }
            }
            Drag::Band { from, .. } => self.drag = Drag::Band { from, to: world },
            Drag::Point => {
                if let Some((layer, name)) = self.point_drag.clone() {
                    let at = if self.snap { [self.snapped(world[0]), self.snapped(world[1])] } else { world };
                    let l = self.world_limit.abs();
                    let at = [at[0].clamp(-l, l), at[1].clamp(-l, l)];
                    if let Some(layer) = self.layers.list.get_mut(layer) {
                        layer.effect.params.insert(name.clone(), effects::ParamValue::Vec2(at));
                    }
                    if let Some(h) = self.points.iter_mut().find(|h| h.layer == layer && h.name == name) {
                        h.at = at;
                    }
                }
            }
            Drag::Rotate { pivot, last, raw, applied } => {
                let now = (world[1] - pivot[1]).atan2(world[0] - pivot[0]).to_degrees();
                let raw = raw + wrap180(now - last);
                let target = match self.angle_snap {
                    Some(step) if step > 0.0 => (raw / step).round() * step,
                    _ => raw,
                };
                self.rotate_about(pivot, target - applied);
                self.drag = Drag::Rotate { pivot, last: now, raw, applied: target };
            }
            Drag::Device { object, last } => {
                let delta = [world[0] - last[0], world[1] - last[1]];
                self.editor.move_object(object, delta);
                self.drag = Drag::Device { object, last: world };
            }
        }
    }

    pub fn release(&mut self) {
        if let Drag::Band { from, to } = self.drag {
            self.pick_in_box(from, to);
        }
        self.point_drag = None;
        if let Drag::Device { object, .. } = self.drag {
            if self.snap {
                // finish on the grid: the device's origin moves by the amount that puts its first LED on a dot
                if let Some(first) = self.editor.leds(ZoneId { object, zone: 0 }).first().copied() {
                    self.editor.move_object(object, [self.snapped(first[0]) - first[0], self.snapped(first[1]) - first[1]]);
                }
            }
        }
        self.drag = Drag::None;
    }

    /// Picks every LED inside the box `(a, b)` that is not picked yet, in zone order (LEDs a group has taken over are not there to pick).
    fn pick_in_box(&mut self, a: [f32; 2], b: [f32; 2]) {
        let (lo, hi) = ([a[0].min(b[0]), a[1].min(b[1])], [a[0].max(b[0]), a[1].max(b[1])]);
        if hi[0] - lo[0] < 1e-6 && hi[1] - lo[1] < 1e-6 {
            return;
        }
        let claimed = self.editor.claimed();
        let ids: Vec<ZoneId> = self.editor.zone_ids().filter(|id| self.editor.zone(*id).is_some_and(|(o, z)| o.enabled && z.enabled)).collect();
        for id in ids {
            for (i, p) in self.editor.leds(id).into_iter().enumerate() {
                let inside = p[0] >= lo[0] && p[0] <= hi[0] && p[1] >= lo[1] && p[1] <= hi[1];
                if inside && !self.editor.is_claimed(id, i, &claimed) && !self.led_sel.contains(&(id, i)) {
                    self.led_sel.push((id, i));
                }
            }
        }
    }

    /// The box being drawn with the LED tool, if one is.
    pub fn band(&self) -> Option<([f32; 2], [f32; 2])> {
        match self.drag {
            Drag::Band { from, to } => Some((from, to)),
            _ => None,
        }
    }

    /// A press at `world` on the marker of a point parameter (within `radius`) starts moving it. Returns whether it did.
    pub fn press_point(&mut self, world: [f32; 2], radius: f32) -> bool {
        if self.tool != Tool::Select {
            return false;
        }
        // later layers are drawn over earlier ones
        let hit = self.points.iter().rev().filter(|h| (h.at[0] - world[0]).hypot(h.at[1] - world[1]) <= radius).min_by(|a, b| {
            let d = |h: &PointHandle| (h.at[0] - world[0]).hypot(h.at[1] - world[1]);
            d(a).total_cmp(&d(b))
        });
        let Some(h) = hit else { return false };
        self.point_drag = Some((h.layer, h.name.clone()));
        self.drag = Drag::Point;
        true
    }

    /// Whether a marker is being moved, and which: `(layer, parameter)`.
    pub fn moving_point(&self) -> Option<(usize, &str)> {
        self.point_drag.as_ref().map(|(l, n)| (*l, n.as_str()))
    }

    /// Makes what is picked into one group (see [`Editor::make_group`]): the LEDs picked with the LED tool, in the order they were picked, or, if
    /// none are, every LED of the selected blocks, block by block. The new group is selected.
    pub fn make_group(&mut self, kind: crate::edit::ShapeKind, cols: usize) -> Result<ZoneId, EditError> {
        let claimed = self.editor.claimed();
        let leds: Vec<(ZoneId, usize)> = if self.led_sel.is_empty() {
            self.selection.iter().flat_map(|id| (0..self.editor.leds(*id).len()).map(move |i| (*id, i))).filter(|(id, i)| !self.editor.is_claimed(*id, *i, &claimed)).collect()
        } else {
            self.led_sel.clone()
        };
        let id = self.editor.make_group(&leds, kind, self.pitch, cols)?;
        self.led_sel.clear();
        self.selection = vec![id];
        self.tool = Tool::Select;
        Ok(id)
    }

    /// The middle of everything selected.
    pub fn selection_pivot(&self) -> Option<[f32; 2]> {
        self.selection_bounds().map(|r| r.center())
    }

    pub fn selection_bounds(&self) -> Option<canvas::Rect> {
        canvas::Rect::from_points(self.selection.iter().flat_map(|id| self.editor.leds(*id)))
    }

    /// Where the rotation handle is: above the selection's middle, `lift` world units over its top edge.
    pub fn handle_position(&self, lift: f32) -> Option<[f32; 2]> {
        let r = self.selection_bounds()?;
        Some([r.center()[0], r.max[1] + lift])
    }

    /// A press at `world` on the rotation handle (within `radius`) starts turning the selection. Returns whether it did.
    pub fn press_handle(&mut self, world: [f32; 2], radius: f32, lift: f32) -> bool {
        let (Some(h), Some(pivot)) = (self.handle_position(lift), self.selection_pivot()) else { return false };
        if self.tool != Tool::Select || (world[0] - h[0]).hypot(world[1] - h[1]) > radius {
            return false;
        }
        let last = (world[1] - pivot[1]).atan2(world[0] - pivot[0]).to_degrees();
        self.drag = Drag::Rotate { pivot, last, raw: 0.0, applied: 0.0 };
        true
    }

    /// How far the handle has turned the selection since it was grabbed, while it is.
    pub fn turning(&self) -> Option<f32> {
        match self.drag {
            Drag::Rotate { applied, .. } => Some(applied),
            _ => None,
        }
    }

    /// Turns every selected block by `degrees` (counter-clockwise) about `pivot`: each turns on itself and swings round the pivot.
    pub fn rotate_about(&mut self, pivot: [f32; 2], degrees: f32) {
        let (s, c) = degrees.to_radians().sin_cos();
        for id in self.selection.clone() {
            let Some(centre) = self.editor.zone_bounds(id).map(|r| r.center()) else { continue };
            self.editor.rotate_zone(id, degrees);
            let (dx, dy) = (centre[0] - pivot[0], centre[1] - pivot[1]);
            let to = [pivot[0] + dx * c - dy * s, pivot[1] + dx * s + dy * c];
            self.editor.set_zone_position(id, to);
            self.keep_in_world(id);
        }
    }

    /// Moves every selected block by `delta`, never past the world limit.
    pub fn move_selected(&mut self, delta: [f32; 2]) {
        for id in self.selection.clone() {
            self.editor.move_zone(id, delta);
            self.keep_in_world(id);
        }
    }

    /// Pulls a block back if its middle went past the world limit.
    fn keep_in_world(&mut self, id: ZoneId) {
        let Some(c) = self.editor.zone_bounds(id).map(|r| r.center()) else { return };
        let l = self.world_limit.abs();
        let back = [c[0].clamp(-l, l) - c[0], c[1].clamp(-l, l) - c[1]];
        if back != [0.0, 0.0] {
            self.editor.move_zone(id, back);
        }
    }

    pub fn dragging(&self) -> bool {
        self.drag != Drag::None
    }

    // ------------------------------------------------------------------ strips

    /// Cuts a block after `at` LEDs (zone-relative). The layers follow the new names, and both halves are selected.
    pub fn split(&mut self, id: ZoneId, at: usize) -> Result<(ZoneId, ZoneId), EditError> {
        self.led_sel.clear();
        let (fixture, old) = self.editor.zone(id).map(|(o, z)| (o.fixture.clone(), z.name.clone())).ok_or(EditError::NoSuchZone)?;
        let (a, b) = self.editor.split(id, at)?;
        self.after_split(id, &fixture, &old, a, b);
        Ok((a, b))
    }

    /// Cuts a matrix block after `at` columns (`Axis::X`) or rows (`Axis::Y`), as [`Workspace::split`] does for a strip.
    pub fn split_grid(&mut self, id: ZoneId, axis: Axis, at: usize) -> Result<(ZoneId, ZoneId), EditError> {
        self.led_sel.clear();
        let (fixture, old) = self.editor.zone(id).map(|(o, z)| (o.fixture.clone(), z.name.clone())).ok_or(EditError::NoSuchZone)?;
        let (a, b) = self.editor.split_grid(id, axis, at)?;
        self.after_split(id, &fixture, &old, a, b);
        Ok((a, b))
    }

    fn after_split(&mut self, id: ZoneId, fixture: &str, old: &str, a: ZoneId, b: ZoneId) {
        let names: Vec<String> = [a, b].iter().filter_map(|z| self.editor.zone(*z).map(|(_, z)| z.name.clone())).collect();
        self.layers.zone_replaced(fixture, &[old], &names.iter().map(String::as_str).collect::<Vec<_>>());
        // blocks after the cut moved one place along
        for s in &mut self.selection {
            if s.object == id.object && s.zone > id.zone {
                s.zone += 1;
            }
        }
        self.selection.retain(|s| *s != id);
        self.selection.extend([a, b]);
    }

    /// Joins the two selected neighbouring blocks.
    pub fn merge_selected(&mut self) -> Result<ZoneId, EditError> {
        self.led_sel.clear();
        let [a, b] = self.selection[..] else { return Err(EditError::NotMergeable("select exactly two blocks")) };
        let (fixture, names) = {
            let (o, za) = self.editor.zone(a).ok_or(EditError::NoSuchZone)?;
            let (_, zb) = self.editor.zone(b).ok_or(EditError::NoSuchZone)?;
            (o.fixture.clone(), [za.name.clone(), zb.name.clone()])
        };
        // the earlier block (lower pixel number) goes first
        let (first, second) = {
            let (_, za) = self.editor.zone(a).unwrap();
            let (_, zb) = self.editor.zone(b).unwrap();
            if za.first <= zb.first { (a, b) } else { (b, a) }
        };
        let merged = self.editor.merge(first, second)?;
        let now = self.editor.zone(merged).map(|(_, z)| z.name.clone()).unwrap_or_default();
        self.layers.zone_replaced(&fixture, &names.iter().map(String::as_str).collect::<Vec<_>>(), &[now.as_str()]);
        self.selection = vec![merged];
        Ok(merged)
    }

    pub fn rotate_selected(&mut self, degrees: f32) {
        for id in self.selection.clone() {
            self.editor.rotate_zone(id, degrees);
        }
    }

    // ------------------------------------------------------------------ shapes

    /// Bends every selected strip block into a ring or arc (see [`Editor::bend`]); returns how many were bent and the first error.
    pub fn bend_selected(&mut self, opts: BendOptions) -> (usize, Option<EditError>) {
        let mut done = 0;
        let mut first_error = None;
        for id in self.selection.clone() {
            match self.editor.bend(id, opts) {
                Ok(_) => done += 1,
                Err(e) => first_error = first_error.or(Some(e)),
            }
        }
        (done, first_error)
    }

    pub fn straighten_selected(&mut self) -> usize {
        self.selection.clone().into_iter().filter(|id| self.editor.straighten(*id).is_ok()).count()
    }

    // ------------------------------------------------------------------ layers

    /// Makes the layer cover exactly the selected zones (nothing selected: everywhere).
    pub fn assign_selection(&mut self, layer: usize) {
        let keys = self.selected_keys();
        self.layers.set_targets(layer, keys);
    }

    pub fn add_layer(&mut self, layer: EditorLayer) -> usize {
        self.layers.add(layer)
    }

    // ------------------------------------------------------------------ demo

    /// A small example layout for trying the editor: a strip cut into three blocks that are laid out as a letter Z, a panel, and two layers.
    pub fn demo() -> Workspace {
        use effects::EffectSpec;
        use rgb::{ChannelDesc, Shape};
        let mut w = Workspace::new();
        let strip = DeviceInfo::new("demo:strip", "Desk strip", "demo", vec![ChannelDesc::new("strip", Shape::strip(60))]);
        w.add_device(&strip, [0.0, 0.0]);
        let id = ZoneId { object: 0, zone: 0 };
        let (a, b) = w.split(id, 20).expect("a 60 LED strip splits at 20");
        let (b, c) = w.split(b, 20).expect("and again");
        // lay the three blocks out as a Z: along the top, diagonally down, along the bottom
        w.editor.set_zone_position(a, [-10.0, 12.0]);
        w.editor.set_zone_position(b, [-1.0, 5.0]);
        w.editor.rotate_zone(b, 40.0);
        w.editor.set_zone_position(c, [-10.0, -2.0]);
        let panel = DeviceInfo::new("demo:panel", "Shelf panel", "demo", vec![ChannelDesc::new("panel", Shape::matrix(12, 6))]);
        w.add_device(&panel, [18.0, 4.0]);
        let ring = rgb::DeviceInfo::new("demo:fan", "Case fan strip", "demo", vec![ChannelDesc::new("fan", Shape::strip(16))]);
        w.add_device(&ring, [18.0, -9.0]);
        let fan = ZoneId { object: 2, zone: 0 };
        w.editor.bend(fan, BendOptions::default()).expect("a 16 LED strip bends into a ring");
        w.add_layer(EditorLayer::new("Base", EffectSpec::new("rainbow")));
        let top = w.add_layer(EditorLayer::new("Sparks", EffectSpec::new("twinkle")));
        // a loop of LEDs from two different devices (the end of the desk strip and the start of the fan's ring), and a ripple centred on the fan
        let fan = ZoneId { object: 2, zone: 0 };
        let picked: Vec<(ZoneId, usize)> = (0..6).map(|i| (c, i)).chain((0..6).map(|i| (fan, i))).collect();
        let g = w.editor.make_group(&picked, crate::edit::ShapeKind::Loop, 1.0, 0).expect("12 LEDs make a loop");
        w.editor.set_zone_position(g, [-14.0, -14.0]);
        let ripple = w.add_layer(EditorLayer::new("Ripple", EffectSpec::new("ripple").with("center", effects::ParamValue::Vec2([18.0, -9.0]))));
        w.selection = vec![fan];
        w.assign_selection(ripple);
        w.selection = vec![b];
        w.assign_selection(top);
        w.camera = Camera { center: [8.0, 2.0], zoom: 22.0, ..Camera::default() };
        w
    }

    // ------------------------------------------------------------------ files

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let saved = Saved { canvas: self.editor.canvas.clone(), layers: self.layers.clone(), camera: self.camera, snap: self.snap };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(&saved)?)?;
        Ok(())
    }

    pub fn load(path: &Path) -> anyhow::Result<Workspace> {
        let saved: Saved = serde_json::from_slice(&std::fs::read(path)?)?;
        Ok(Workspace { editor: Editor { canvas: saved.canvas }, layers: saved.layers, camera: saved.camera, snap: saved.snap, ..Workspace::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use effects::EffectSpec;
    use rgb::{ChannelDesc, Shape};

    fn strip(id: &str, n: usize) -> DeviceInfo {
        DeviceInfo::new(id, "Strip", "test", vec![ChannelDesc::new("S", Shape::strip(n))])
    }

    fn near(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-3 && (a[1] - b[1]).abs() < 1e-3
    }

    #[test]
    fn the_demo_layout_is_valid_and_its_strip_is_in_three_blocks() {
        let w = Workspace::demo();
        assert_eq!(w.editor.canvas.objects.len(), 4, "the strip, the panel, the fan, and a loop made of LEDs of the strip and the fan");
        assert!(w.editor.group_of(ZoneId { object: 3, zone: 0 }).is_some());
        let blocks: Vec<_> = w.editor.canvas.objects[0].zones.iter().map(|z| (z.first, z.len())).collect();
        assert_eq!(blocks, vec![(0, 20), (20, 20), (40, 20)], "the three blocks tile the 60 LEDs");
        assert_eq!(w.layers.list.len(), 3);
        assert_eq!(w.layers.list[1].targets.len(), 1, "the sparks layer covers the middle block only");
        assert_eq!(w.layers.assignments().len(), 3, "one for everywhere, one for the block, one for the fan");
    }

    #[test]
    fn a_dropped_device_lands_on_the_grid_and_is_selected() {
        let mut w = Workspace::new();
        let o = w.add_device(&strip("nd", 8), [3.4, -2.6]);
        assert_eq!((w.editor.canvas.objects[o].transform.x, w.editor.canvas.objects[o].transform.y), (3.0, -3.0));
        assert_eq!(w.selection, vec![ZoneId { object: o, zone: 0 }]);
    }

    #[test]
    fn dragging_a_block_follows_the_pointer_and_snaps_its_first_led_to_a_dot() {
        let mut w = Workspace::new();
        w.add_device(&strip("nd", 8), [0.0, 0.0]);
        w.tool = Tool::Select;
        let id = ZoneId { object: 0, zone: 0 };
        let leds = w.editor.leds(id);
        let grab = [leds[3][0], leds[3][1]];
        assert!(matches!(w.press(grab, 0.3, false, false), Pressed::Selected(_)));
        w.drag([grab[0] + 5.3, grab[1] + 2.2], [0.0, 0.0]);
        w.release();
        let first = w.editor.leds(id)[0];
        assert!((first[0] - first[0].round()).abs() < 1e-3 && (first[1] - first[1].round()).abs() < 1e-3, "the first LED sits on a dot: {first:?}");
        assert!((first[0] - (leds[0][0] + 5.0)).abs() < 0.6 && (first[1] - (leds[0][1] + 2.0)).abs() < 0.6, "and it moved about as far as the pointer: {first:?}");
        w.snap = false;
        let before = w.editor.leds(id)[0];
        w.press(w.editor.leds(id)[2], 0.3, false, false);
        let p = w.editor.leds(id)[2];
        w.drag([p[0] + 0.37, p[1] - 0.11], [0.0, 0.0]);
        let after = w.editor.leds(id)[0];
        assert!(near(after, [before[0] + 0.37, before[1] - 0.11]), "unsnapped it follows exactly: {before:?} -> {after:?}");
    }

    #[test]
    fn dragging_empty_canvas_pans_and_clears_the_selection() {
        let mut w = Workspace::new();
        w.add_device(&strip("nd", 8), [0.0, 0.0]);
        assert_eq!(w.press([200.0, 200.0], 0.3, false, false), Pressed::Panning);
        assert!(w.selection.is_empty());
        let c = w.camera.center;
        w.drag([0.0, 0.0], [48.0, 0.0]);
        assert!((w.camera.center[0] - (c[0] - 48.0 / w.camera.zoom)).abs() < 1e-4);
        w.release();
        assert!(!w.dragging());
    }

    #[test]
    fn dragging_with_the_device_modifier_moves_every_block_of_the_device_together() {
        let mut w = Workspace::new();
        w.add_device(&strip("nd", 20), [0.0, 0.0]);
        let (a, b) = w.split(ZoneId { object: 0, zone: 0 }, 10).unwrap();
        let (la, lb) = (w.editor.leds(a), w.editor.leds(b));
        w.press(la[2], 0.3, false, true);
        w.drag([la[2][0] + 4.0, la[2][1] + 1.0], [0.0, 0.0]);
        w.release();
        assert!(w.editor.leds(b).iter().zip(&lb).all(|(n, o)| (n[0] - o[0] - 4.0).abs() < 1.1 && (n[1] - o[1] - 1.0).abs() < 1.1), "the other block went along");
        let moved_a = w.editor.leds(a)[0][0] - la[0][0];
        let moved_b = w.editor.leds(b)[0][0] - lb[0][0];
        assert!((moved_a - moved_b).abs() < 1e-3, "both moved by the same amount");
    }

    #[test]
    fn the_split_tool_cuts_where_you_click_and_the_halves_are_selected() {
        let mut w = Workspace::new();
        w.add_device(&strip("nd", 12), [0.0, 0.0]);
        w.tool = Tool::Split;
        let leds = w.editor.leds(ZoneId { object: 0, zone: 0 });
        let click = [(leds[4][0] + leds[5][0]) * 0.5, leds[4][1]];
        let Pressed::Cut(a, b) = w.press(click, 0.3, false, false) else { panic!("no cut") };
        assert_eq!((w.editor.zone(a).unwrap().1.len(), w.editor.zone(b).unwrap().1.len()), (5, 7));
        assert_eq!(w.selection, vec![a, b]);
        assert_eq!(w.press([300.0, 300.0], 0.3, false, false), Pressed::Nothing, "clicking empty canvas cuts nothing");
    }

    #[test]
    fn layers_aimed_at_a_strip_still_cover_both_halves_after_a_cut_and_all_after_a_join() {
        let mut w = Workspace::new();
        w.add_device(&strip("nd", 12), [0.0, 0.0]);
        let l = w.add_layer(EditorLayer::new("glow", EffectSpec::new("breathing")));
        w.assign_selection(l);
        assert_eq!(w.layers.list[l].targets, vec![ZoneKey::new("nd", "S")]);
        let (a, b) = w.split(ZoneId { object: 0, zone: 0 }, 6).unwrap();
        let keys: Vec<_> = w.layers.list[l].targets.iter().map(|k| k.zone.clone()).collect();
        assert_eq!(keys.len(), 2, "{keys:?}");
        assert_eq!(w.layers.assignments().len(), 2);
        // aim the layer at the first half only, then join the halves: the layer covers the joined strip
        w.selection = vec![a];
        w.assign_selection(l);
        w.selection = vec![a, b];
        let m = w.merge_selected().unwrap();
        assert_eq!(w.layers.list[l].targets, vec![ZoneKey::new("nd", "S")]);
        assert_eq!(w.selection, vec![m]);
    }

    #[test]
    fn selection_survives_a_cut_that_shifts_later_blocks() {
        let mut w = Workspace::new();
        w.add_device(&strip("nd", 30), [0.0, 0.0]);
        let (a, b) = w.split(ZoneId { object: 0, zone: 0 }, 10).unwrap();
        w.selection = vec![b];
        let (b1, b2) = w.split(b, 5).unwrap();
        let _ = a;
        assert_eq!(w.selection, vec![b1, b2]);
        // cutting the first block shifts the others one along; a selected later block still points at the same LEDs
        w.selection = vec![b2];
        let first_of = |w: &Workspace, id| w.editor.zone(id).unwrap().1.first;
        let want = first_of(&w, b2);
        w.split(a, 3).unwrap();
        assert_eq!(first_of(&w, w.selection[0]), want);
    }

    #[test]
    fn removing_a_device_drops_its_selection_and_keeps_the_others_pointing_right() {
        let mut w = Workspace::new();
        w.add_device(&strip("one", 5), [0.0, 0.0]);
        w.add_device(&strip("two", 5), [0.0, 5.0]);
        w.selection = vec![ZoneId { object: 1, zone: 0 }];
        w.remove_device(0);
        assert_eq!(w.selection, vec![ZoneId { object: 0, zone: 0 }]);
        assert_eq!(w.editor.canvas.objects[0].fixture, "two");
    }

    #[test]
    fn a_workspace_saves_and_loads_with_its_blocks_layers_and_camera() {
        let mut w = Workspace::new();
        w.add_device(&strip("nd", 20), [4.0, 4.0]);
        let (_, b) = w.split(ZoneId { object: 0, zone: 0 }, 8).unwrap();
        w.editor.move_zone(b, [3.0, 6.0]);
        let l = w.add_layer(EditorLayer::new("sparks", EffectSpec::new("twinkle")));
        w.selection = vec![b];
        w.assign_selection(l);
        w.camera = Camera { center: [7.0, 1.0], zoom: 33.0, ..Camera::default() };
        let path = std::env::temp_dir().join(format!("gui-ws-{}.json", std::process::id()));
        w.save(&path).unwrap();
        let back = Workspace::load(&path).unwrap();
        std::fs::remove_file(&path).ok();
        assert_eq!(back.editor.canvas, w.editor.canvas);
        assert_eq!(back.layers, w.layers);
        assert_eq!(back.camera, w.camera);
    }

    #[test]
    fn dragging_the_handle_turns_the_block_about_its_middle() {
        let mut w = Workspace::demo();
        w.snap = false;
        let id = ZoneId { object: 1, zone: 0 };
        w.selection = vec![id];
        let before = w.editor.zone(id).unwrap().1.transform.rotation;
        let centre = w.selection_pivot().unwrap();
        let lift = 3.0;
        let h = w.handle_position(lift).unwrap();
        assert!(w.press_handle(h, 0.5, lift));
        // swing the pointer a quarter turn counter-clockwise about the middle
        let r = ((h[0] - centre[0]).powi(2) + (h[1] - centre[1]).powi(2)).sqrt();
        let a0 = (h[1] - centre[1]).atan2(h[0] - centre[0]);
        for step in 1..=9 {
            let a = a0 + (std::f32::consts::FRAC_PI_2) * step as f32 / 9.0;
            w.drag([centre[0] + r * a.cos(), centre[1] + r * a.sin()], [0.0, 0.0]);
        }
        let after = w.editor.zone(id).unwrap().1.transform.rotation;
        assert!(((after - before).rem_euclid(360.0) - 90.0).abs() < 0.5, "{before} -> {after}");
        assert!((w.turning().unwrap() - 90.0).abs() < 0.5);
        let now = w.selection_pivot().unwrap();
        assert!((now[0] - centre[0]).abs() < 1e-3 && (now[1] - centre[1]).abs() < 1e-3, "it turned in place");
        w.release();
        assert!(!w.dragging());
    }

    #[test]
    fn holding_a_snap_makes_the_handle_turn_in_whole_steps() {
        let mut w = Workspace::demo();
        let id = ZoneId { object: 1, zone: 0 };
        w.selection = vec![id];
        let before = w.editor.zone(id).unwrap().1.transform.rotation;
        let c = w.selection_pivot().unwrap();
        let h = w.handle_position(3.0).unwrap();
        assert!(w.press_handle(h, 0.5, 3.0));
        w.angle_snap = Some(15.0);
        let a = std::f32::consts::FRAC_PI_2 + 0.33; // ~19 degrees round
        w.drag([c[0] + 5.0 * a.cos(), c[1] + 5.0 * a.sin()], [0.0, 0.0]);
        let turned = (w.editor.zone(id).unwrap().1.transform.rotation - before).rem_euclid(360.0);
        assert!((turned - 15.0).abs() < 0.01, "{turned}");
    }

    #[test]
    fn several_blocks_swing_round_their_common_middle() {
        let mut w = Workspace::demo();
        w.snap = false;
        let (a, b) = (ZoneId { object: 0, zone: 0 }, ZoneId { object: 1, zone: 0 });
        w.selection = vec![a, b];
        let pivot = w.selection_pivot().unwrap();
        let (ca, cb) = (w.editor.zone_bounds(a).unwrap().center(), w.editor.zone_bounds(b).unwrap().center());
        w.rotate_about(pivot, 180.0);
        let (na, nb) = (w.editor.zone_bounds(a).unwrap().center(), w.editor.zone_bounds(b).unwrap().center());
        for (old, new) in [(ca, na), (cb, nb)] {
            assert!((new[0] - (2.0 * pivot[0] - old[0])).abs() < 1e-2 && (new[1] - (2.0 * pivot[1] - old[1])).abs() < 1e-2);
        }
    }

    #[test]
    fn a_press_away_from_the_handle_does_not_turn_anything() {
        let mut w = Workspace::demo();
        w.selection = vec![ZoneId { object: 1, zone: 0 }];
        let h = w.handle_position(3.0).unwrap();
        assert!(!w.press_handle([h[0] + 5.0, h[1]], 0.5, 3.0));
        w.selection.clear();
        assert!(!w.press_handle(h, 0.5, 3.0));
    }

    #[test]
    fn blocks_cannot_be_moved_past_the_world_limit() {
        let mut w = Workspace::demo();
        w.world_limit = 50.0;
        let id = ZoneId { object: 1, zone: 0 };
        w.selection = vec![id];
        w.move_selected([1e5, -1e5]);
        let c = w.editor.zone_bounds(id).unwrap().center();
        assert!((c[0] - 50.0).abs() < 1e-2 && (c[1] + 50.0).abs() < 1e-2, "{c:?}");
    }

    #[test]
    fn a_long_strip_made_into_a_ring_has_the_radius_its_led_spacing_gives_or_the_one_asked_for() {
        let mut w = Workspace::default();
        let info = rgb::DeviceInfo::new("nd", "Strip", "t", vec![rgb::ChannelDesc::new("strip", rgb::Shape::strip(322))]);
        w.add_device(&info, [0.0, 0.0]);
        let id = ZoneId { object: 0, zone: 0 };
        w.selection = vec![id];
        let (done, err) = w.bend_selected(BendOptions::default());
        assert_eq!((done, err), (1, None));
        let (r, ..) = w.editor.ring_of(id).unwrap();
        assert!((r - 322.0 / std::f32::consts::TAU).abs() < 0.1, "{r}");
        w.straighten_selected();
        w.bend_selected(BendOptions { radius: Some(6.0), ..BendOptions::default() });
        assert_eq!(w.editor.ring_of(id).unwrap().0, 6.0);
        let b = w.selection_bounds().unwrap();
        assert!((b.size()[0] - 12.0).abs() < 1.0);
    }

    #[test]
    fn angles_wrap_to_half_a_turn_either_way() {
        assert_eq!(wrap180(190.0), -170.0);
        assert_eq!(wrap180(-190.0), 170.0);
        assert_eq!(wrap180(180.0), 180.0);
        assert_eq!(wrap180(-180.0), 180.0);
        assert_eq!(wrap180(720.0), 0.0);
    }

    #[test]
    fn cutting_a_matrix_keeps_its_layers_and_selects_both_pieces() {
        let mut w = Workspace::demo();
        let panel = ZoneId { object: 1, zone: 0 };
        let name = w.editor.zone(panel).unwrap().1.name.clone();
        let layer = w.add_layer(EditorLayer::new("on panel", effects::EffectSpec::new("solid")));
        w.selection = vec![panel];
        w.assign_selection(layer);
        let (a, b) = w.split_grid(panel, Axis::X, 4).unwrap();
        assert_eq!(w.selection, vec![a, b]);
        let targets: Vec<_> = w.layers.list[layer].targets.iter().map(|k| k.zone.clone()).collect();
        assert_eq!(targets.len(), 2, "the layer follows both halves: {targets:?} (was {name})");
        assert!(w.split_grid(a, Axis::Y, 99).is_err());
    }

    fn two_device_workspace() -> (Workspace, ZoneId, ZoneId) {
        let mut w = Workspace::default();
        w.snap = false;
        let strip = |id: &str| rgb::DeviceInfo::new(id, id, "t", vec![rgb::ChannelDesc::new("s", rgb::Shape::strip(10))]);
        w.add_device(&strip("a"), [0.0, 0.0]);
        w.add_device(&strip("b"), [0.0, 20.0]);
        w.selection.clear();
        w.tool = Tool::Leds;
        (w, ZoneId { object: 0, zone: 0 }, ZoneId { object: 1, zone: 0 })
    }

    #[test]
    fn the_led_tool_picks_and_lets_go_of_single_leds_from_any_device_in_the_order_clicked() {
        let (mut w, a, b) = two_device_workspace();
        let at = |w: &Workspace, z: ZoneId, i: usize| w.editor.leds(z)[i];
        let (p, q, r) = (at(&w, b, 3), at(&w, a, 7), at(&w, a, 2));
        for pt in [p, q, r] {
            assert!(matches!(w.press(pt, 0.2, false, false), Pressed::Leds(_)));
            w.release();
        }
        assert_eq!(w.led_sel, vec![(b, 3), (a, 7), (a, 2)], "in the order picked, whichever device");
        assert_eq!(w.press(q, 0.2, false, false), Pressed::Leds(2), "a second click lets go");
        w.release();
        assert_eq!(w.led_sel, vec![(b, 3), (a, 2)]);
    }

    #[test]
    fn a_box_picks_every_led_inside_it_and_shift_keeps_what_was_picked() {
        let (mut w, a, b) = two_device_workspace();
        // a box round the left half of strip a (LEDs 0..5 sit at x -4.5..-0.5 plus 0.5 steps... the strip is centred on 0)
        let xs: Vec<f32> = w.editor.leds(a).iter().map(|p| p[0]).collect();
        let (lo, hi) = (xs[0] - 0.4, xs[4] + 0.4);
        w.press([lo, -1.0], 0.1, false, false);
        assert!(w.band().is_some());
        w.drag([hi, 1.0], [0.0, 0.0]);
        assert_eq!(w.band(), Some(([lo, -1.0], [hi, 1.0])));
        w.release();
        assert_eq!(w.led_sel.len(), 5);
        assert!(w.led_sel.iter().all(|(z, _)| *z == a));
        // a second box with Shift adds b's first LEDs to them
        let bx: Vec<f32> = w.editor.leds(b).iter().map(|p| p[0]).collect();
        w.press([bx[0] - 0.4, 19.0], 0.1, true, false);
        w.drag([bx[1] + 0.4, 21.0], [0.0, 0.0]);
        w.release();
        assert_eq!(w.led_sel.len(), 7);
        assert_eq!(w.led_sel[5], (b, 0));
        // a box without Shift starts afresh
        w.press([bx[8] - 0.4, 19.0], 0.1, false, false);
        w.drag([bx[9] + 0.4, 21.0], [0.0, 0.0]);
        w.release();
        assert_eq!(w.led_sel, vec![(b, 8), (b, 9)]);
        // a click on nothing leaves a box of no size, which picks nothing
        w.press([100.0, 100.0], 0.1, false, false);
        w.release();
        assert!(w.led_sel.is_empty());
    }

    #[test]
    fn what_is_picked_becomes_a_group_and_blocks_selected_as_a_whole_do_too() {
        let (mut w, a, b) = two_device_workspace();
        w.led_sel = vec![(a, 0), (a, 1), (b, 0), (b, 1)];
        let g = w.make_group(crate::edit::ShapeKind::Strip, 0).unwrap();
        assert_eq!(w.selection, vec![g]);
        assert!(w.led_sel.is_empty() && w.tool == Tool::Select);
        assert_eq!(w.editor.group_of(g).unwrap().members.len(), 4);
        // with nothing picked, the selected blocks are grouped LED by LED, block by block (the two LEDs the first group took are left out)
        w.selection = vec![a, b];
        let h = w.make_group(crate::edit::ShapeKind::Matrix, 4).unwrap();
        let members = &w.editor.group_of(h).unwrap().members;
        assert_eq!(members.len(), 16, "8 + 8 of the 20 LEDs: the four the first group took are not available");
        assert!(matches!(w.editor.group_of(h).unwrap().shape, canvas::GroupShape::Matrix { cols: 4, .. }));
        // refused when there is nothing to group
        w.selection.clear();
        assert!(w.make_group(crate::edit::ShapeKind::Strip, 0).is_err());
    }

    #[test]
    fn a_point_marker_is_found_dragged_and_stays_in_the_layer() {
        let mut w = Workspace::demo();
        w.snap = false;
        let layer = 0;
        w.points = vec![PointHandle { layer, name: "center".into(), at: [10.0, 5.0] }, PointHandle { layer: 1, name: "center".into(), at: [30.0, 5.0] }];
        assert!(!w.press_point([50.0, 50.0], 1.0), "nothing there");
        assert!(w.press_point([10.2, 5.1], 1.0));
        assert_eq!(w.moving_point(), Some((0, "center")));
        w.drag([14.0, -3.0], [0.0, 0.0]);
        assert_eq!(w.layers.list[layer].effect.params["center"], effects::ParamValue::Vec2([14.0, -3.0]));
        assert_eq!(w.points[0].at, [14.0, -3.0]);
        w.release();
        assert!(w.moving_point().is_none() && !w.dragging());
        // markers are for the select tool only
        w.tool = Tool::Leds;
        assert!(!w.press_point([30.0, 5.0], 1.0));
        // snapping puts it on the grid, and nothing goes past the world limit
        w.tool = Tool::Select;
        w.snap = true;
        assert!(w.press_point([30.0, 5.0], 1.0));
        w.drag([31.4, 6.6], [0.0, 0.0]);
        assert_eq!(w.layers.list[1].effect.params["center"], effects::ParamValue::Vec2([31.0, 7.0]));
        w.world_limit = 20.0;
        w.drag([500.0, -500.0], [0.0, 0.0]);
        assert_eq!(w.layers.list[1].effect.params["center"], effects::ParamValue::Vec2([20.0, -20.0]));
    }
}
