//! Editing the canvas: placing hardware, picking and dragging it, and splitting strips into blocks.
//!
//! This is the editor's model with no window in it. Everything is expressed on [`canvas::Canvas`], so what you arrange is exactly what the
//! effects are evaluated on: a **block** of a strip is a [`canvas::Zone`] that covers part of a channel (`first .. first + len`) with a
//! transform of its own, which is how a microcontroller that sees one long strip can be laid out as several pieces in a room.

use canvas::{Canvas, Group, GroupShape, LedRef, Object, Rect, Transform, Zone, ZoneLayout};
use std::collections::HashSet;
use rgb::DeviceInfo;

/// One zone of one object: an index pair, valid until the canvas is restructured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ZoneId {
    pub object: usize,
    pub zone: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    /// An individual LED (`led` is its index within the zone).
    Led { zone: ZoneId, led: usize },
    /// The body of a zone, between its LEDs.
    Zone(ZoneId),
}

impl Hit {
    pub fn zone(self) -> ZoneId {
        match self {
            Hit::Led { zone, .. } | Hit::Zone(zone) => zone,
        }
    }
}

/// Which way a matrix is cut: `X` between two columns (a vertical cut, the matrix splits left and right), `Y` between two rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
}

/// Where the split tool would cut a matrix: the axis and how many columns (or rows) stay on the first side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridCut {
    pub axis: Axis,
    pub at: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EditError {
    NoSuchZone,
    /// The split point is not between two LEDs of the zone.
    BadSplit { at: usize, len: usize },
    /// A single LED, or a layout that cannot be cut.
    NotSplittable,
    NotMergeable(&'static str),
    /// The shape tools bend strips; other layouts have nothing to bend.
    NotBendable(&'static str),
    /// LEDs cannot be made into a group like that.
    NotGroupable(&'static str),
}

/// The kinds of arrangement a group can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    /// Where the LEDs were.
    Free,
    Strip,
    Matrix,
    Loop,
}

impl ShapeKind {
    pub fn of(shape: &GroupShape) -> ShapeKind {
        match shape {
            GroupShape::Free => ShapeKind::Free,
            GroupShape::Strip { .. } => ShapeKind::Strip,
            GroupShape::Matrix { .. } => ShapeKind::Matrix,
            GroupShape::Loop { .. } => ShapeKind::Loop,
        }
    }
}

/// How the LEDs of a group can be put in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupOrder {
    Reverse,
    LeftToRight,
    TopToBottom,
    ByDevice,
}

/// A shape of `kind` for `n` LEDs `pitch` apart. `cols` is the matrix's width (0: as square as it comes).
pub fn default_shape(kind: ShapeKind, n: usize, pitch: f32, cols: usize) -> GroupShape {
    let pitch = if pitch > 0.0 { pitch } else { 1.0 };
    match kind {
        ShapeKind::Free => GroupShape::Free,
        ShapeKind::Strip => GroupShape::Strip { spacing: pitch },
        ShapeKind::Matrix => GroupShape::Matrix { cols: if cols > 0 { cols } else { (n as f32).sqrt().ceil() as usize }.clamp(1, n.max(1)), pitch_x: pitch, pitch_y: pitch, serpentine: false },
        // the ring that keeps neighbours a pitch apart
        ShapeKind::Loop => GroupShape::Loop { radius: pitch * n as f32 / std::f32::consts::TAU, start_degrees: 90.0, clockwise: true },
    }
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditError::NoSuchZone => write!(f, "that zone no longer exists"),
            EditError::BadSplit { at, len } => write!(f, "cannot split {len} LEDs after LED {at}: the cut has to fall between two LEDs"),
            EditError::NotSplittable => write!(f, "a single LED cannot be split"),
            EditError::NotMergeable(why) => write!(f, "cannot merge: {why}"),
            EditError::NotBendable(why) => write!(f, "cannot bend: {why}"),
            EditError::NotGroupable(why) => write!(f, "cannot group: {why}"),
        }
    }
}

impl std::error::Error for EditError {}

fn sub(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn dist2(a: [f32; 2], b: [f32; 2]) -> f32 {
    let d = sub(a, b);
    d[0] * d[0] + d[1] * d[1]
}

/// Distance from `p` to the segment `a`-`b`.
fn segment_distance(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let ab = sub(b, a);
    let len2 = ab[0] * ab[0] + ab[1] * ab[1];
    if len2 < 1e-12 {
        return dist2(p, a).sqrt();
    }
    let t = (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / len2).clamp(0.0, 1.0);
    dist2(p, [a[0] + ab[0] * t, a[1] + ab[1] * t]).sqrt()
}

/// A world-space movement as the same movement inside a transform's own space (undoing its rotation, scale and flips).
/// The most LEDs a strip of unknown length can be given.
pub const MAX_RESIZED_LEDS: usize = 2048;

pub fn to_local_vector(t: &Transform, d: [f32; 2]) -> [f32; 2] {
    let (s, c) = (-t.rotation).to_radians().sin_cos();
    let (rx, ry) = (d[0] * c - d[1] * s, d[0] * s + d[1] * c);
    let sx = t.scale_x * if t.flip_x { -1.0 } else { 1.0 };
    let sy = t.scale_y * if t.flip_y { -1.0 } else { 1.0 };
    [if sx.abs() > 1e-9 { rx / sx } else { 0.0 }, if sy.abs() > 1e-9 { ry / sy } else { 0.0 }]
}

#[derive(Clone, Debug, Default)]
pub struct Editor {
    pub canvas: Canvas,
}

impl Editor {
    pub fn new() -> Editor {
        Editor::default()
    }

    pub fn zone(&self, id: ZoneId) -> Option<(&Object, &Zone)> {
        let o = self.canvas.objects.get(id.object)?;
        Some((o, o.zones.get(id.zone)?))
    }

    /// Every LED of a zone, in the world.
    pub fn leds(&self, id: ZoneId) -> Vec<[f32; 2]> {
        self.zone(id).map(|(o, z)| Canvas::zone_world_positions(o, z)).unwrap_or_default()
    }

    /// The object (device) already on the canvas for this fixture.
    pub fn object_of(&self, fixture: &str) -> Option<usize> {
        self.canvas.objects.iter().position(|o| o.fixture == fixture)
    }

    /// Drops a device onto the canvas at `at` (its centre), its LEDs `pitch` world units apart. A device is placed once: asking again gives
    /// the existing object back.
    pub fn place(&mut self, info: &DeviceInfo, at: [f32; 2], pitch: f32) -> usize {
        if let Some(i) = self.object_of(&info.id) {
            return i;
        }
        let mut object = Object::from_device(info, pitch);
        object.transform = Transform::at(at[0], at[1]);
        self.canvas.place(object)
    }

    pub fn remove(&mut self, object: usize) {
        if object < self.canvas.objects.len() {
            self.canvas.objects.remove(object);
        }
    }

    pub fn zone_ids(&self) -> impl Iterator<Item = ZoneId> + '_ {
        self.canvas.objects.iter().enumerate().flat_map(|(o, obj)| (0..obj.zones.len()).map(move |z| ZoneId { object: o, zone: z }))
    }

    /// The world rectangle holding a zone's LEDs.
    pub fn zone_bounds(&self, id: ZoneId) -> Option<Rect> {
        Rect::from_points(self.leds(id))
    }

    /// What is under `world`, within `radius` world units: the nearest LED first, then the body of a zone. Later zones are drawn on top, so they win.
    pub fn hit(&self, world: [f32; 2], radius: f32) -> Option<Hit> {
        let ids: Vec<ZoneId> = self.zone_ids().filter(|id| self.zone(*id).is_some_and(|(o, z)| o.enabled && z.enabled)).collect();
        let claimed = self.claimed();
        for &id in ids.iter().rev() {
            let leds = self.leds(id);
            // an LED a group has taken over is not there to be pointed at: its place is the group's now
            let nearest = leds.iter().enumerate().filter(|(i, _)| !self.is_claimed(id, *i, &claimed)).map(|(i, p)| (i, dist2(*p, world))).min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((led, d2)) = nearest {
                if d2 <= radius * radius {
                    return Some(Hit::Led { zone: id, led });
                }
            }
        }
        for &id in ids.iter().rev() {
            let (_, z) = self.zone(id).unwrap();
            let leds = self.leds(id);
            if (0..leds.len()).all(|i| self.is_claimed(id, i, &claimed)) {
                continue;
            }
            let (Some(first), Some(last)) = (leds.first().copied(), leds.last().copied()) else { continue };
            let on_body = match &z.layout {
                ZoneLayout::Line { .. } => segment_distance(world, first, last) <= radius,
                _ => Rect::from_points(leds.iter().copied()).is_some_and(|r| world[0] >= r.min[0] - 0.5 - radius && world[0] <= r.max[0] + 0.5 + radius && world[1] >= r.min[1] - 0.5 - radius && world[1] <= r.max[1] + 0.5 + radius),
            };
            if on_body {
                return Some(Hit::Zone(id));
            }
        }
        None
    }


    // ------------------------------------------------------------------ groups

    /// The LED `led` of zone `id` as a device pixel: which device, channel and pixel it drives, and where it is now.
    pub fn led_ref(&self, id: ZoneId, led: usize) -> Option<LedRef> {
        let (object, zone) = self.zone(id)?;
        let at = *self.leds(id).get(led)?;
        match &zone.group {
            Some(g) => g.members.get(led).map(|m| LedRef { at, ..m.clone() }),
            None => Some(LedRef { fixture: object.fixture.clone(), channel: zone.channel, pixel: zone.pixel(led), at }),
        }
    }

    /// The device pixels that groups have taken over: `(fixture, channel, pixel)`. A group is drawn last, so it wins these pixels, and the LEDs it
    /// came from are not shown where they were (they would be a second picture of the same LED).
    pub fn claimed(&self) -> HashSet<(String, usize, usize)> {
        let mut set = HashSet::new();
        for o in self.canvas.objects.iter().filter(|o| o.enabled) {
            for z in o.zones.iter().filter(|z| z.enabled) {
                if let Some(g) = &z.group {
                    set.extend(g.members.iter().map(|m| (m.fixture.clone(), m.channel, m.pixel)));
                }
            }
        }
        set
    }

    /// Whether LED `led` of zone `id` belongs to a group now (a group's own LEDs never count: they are the group).
    pub fn is_claimed(&self, id: ZoneId, led: usize, claimed: &HashSet<(String, usize, usize)>) -> bool {
        if claimed.is_empty() {
            return false;
        }
        match self.zone(id) {
            Some((o, z)) if z.group.is_none() => claimed.contains(&(o.fixture.clone(), z.channel, z.pixel(led))),
            _ => false,
        }
    }

    /// The group a zone is, if it is one.
    pub fn group_of(&self, id: ZoneId) -> Option<&Group> {
        self.zone(id)?.1.group.as_ref()
    }

    /// How many different devices a group's LEDs come from.
    pub fn group_devices(&self, id: ZoneId) -> usize {
        self.group_of(id).map_or(0, |g| g.members.iter().map(|m| m.fixture.as_str()).collect::<HashSet<_>>().len())
    }

    /// Makes `leds` (in this order: the order they are wired in) into one new zone of one new object: a strip, a matrix, a loop, or just where they
    /// were. They are the LEDs of the devices they came from, still driven through those devices' own pixels; the LEDs are not copied or moved
    /// on the devices, and taking the group apart again ([`Editor::remove`]) gives them back. `pitch` is the distance between LEDs for the shapes
    /// that need one. Returns the new zone.
    pub fn make_group(&mut self, leds: &[(ZoneId, usize)], kind: ShapeKind, pitch: f32, cols: usize) -> Result<ZoneId, EditError> {
        let mut members: Vec<LedRef> = Vec::new();
        for &(id, led) in leds {
            let m = self.led_ref(id, led).ok_or(EditError::NoSuchZone)?;
            if !members.iter().any(|x| x.fixture == m.fixture && x.channel == m.channel && x.pixel == m.pixel) {
                members.push(m);
            }
        }
        let min = match kind {
            ShapeKind::Loop => 3,
            ShapeKind::Strip | ShapeKind::Matrix => 2,
            ShapeKind::Free => 1,
        };
        if members.len() < min {
            return Err(EditError::NotGroupable(match kind {
                ShapeKind::Loop => "a loop needs at least three LEDs",
                ShapeKind::Strip | ShapeKind::Matrix => "pick at least two LEDs",
                ShapeKind::Free => "pick some LEDs",
            }));
        }
        let shape = default_shape(kind, members.len(), pitch, cols);
        let group = Group { members, shape };
        let layout = group.layout();
        let centre = Rect::from_points(group.members.iter().map(|m| m.at)).map(|r| r.center()).unwrap_or([0.0, 0.0]);
        let n = (1..).find(|n| !self.canvas.objects.iter().any(|o| o.fixture == format!("group:{n}"))).unwrap_or(1);
        let mut zone = Zone::new("group", 0, 0, layout);
        zone.transform = Transform::at(centre[0], centre[1]);
        zone.group = Some(group);
        let object = Object::new(format!("Group {n}"), format!("group:{n}")).zone(zone);
        let at = self.canvas.place(object);
        Ok(ZoneId { object: at, zone: 0 })
    }

    /// Re-arranges a group: the same LEDs, in the same order, in a new shape. Where the group is (its middle) does not change.
    pub fn set_group_shape(&mut self, id: ZoneId, shape: GroupShape) -> Result<(), EditError> {
        let zone = self.canvas.objects.get_mut(id.object).and_then(|o| o.zones.get_mut(id.zone)).ok_or(EditError::NoSuchZone)?;
        let g = zone.group.as_mut().ok_or(EditError::NotGroupable("this is not a group"))?;
        g.shape = shape;
        zone.layout = g.layout();
        Ok(())
    }

    /// Changes the order of a group's LEDs, which is the order they are laid out in (the first LED of a strip, a loop's start, a matrix's top left).
    pub fn order_group(&mut self, id: ZoneId, order: GroupOrder) -> Result<(), EditError> {
        let zone = self.canvas.objects.get_mut(id.object).and_then(|o| o.zones.get_mut(id.zone)).ok_or(EditError::NoSuchZone)?;
        let g = zone.group.as_mut().ok_or(EditError::NotGroupable("this is not a group"))?;
        match order {
            GroupOrder::Reverse => g.members.reverse(),
            // by where each LED was when picked; ties keep the order they were in
            GroupOrder::LeftToRight => g.members.sort_by(|a, b| a.at[0].total_cmp(&b.at[0]).then(b.at[1].total_cmp(&a.at[1]))),
            GroupOrder::TopToBottom => g.members.sort_by(|a, b| b.at[1].total_cmp(&a.at[1]).then(a.at[0].total_cmp(&b.at[0]))),
            GroupOrder::ByDevice => g.members.sort_by(|a, b| (&a.fixture, a.channel, a.pixel).cmp(&(&b.fixture, b.channel, b.pixel))),
        }
        zone.layout = g.layout();
        Ok(())
    }

    /// Moves a whole device by `delta` world units.
    pub fn move_object(&mut self, object: usize, delta: [f32; 2]) {
        if let Some(o) = self.canvas.objects.get_mut(object) {
            o.transform.x += delta[0];
            o.transform.y += delta[1];
        }
    }

    /// Moves one block by `delta` world units, whatever the device's own rotation or scale.
    pub fn move_zone(&mut self, id: ZoneId, delta: [f32; 2]) {
        let Some(o) = self.canvas.objects.get_mut(id.object) else { return };
        let local = to_local_vector(&o.transform, delta);
        if let Some(z) = o.zones.get_mut(id.zone) {
            z.transform.x += local[0];
            z.transform.y += local[1];
        }
    }

    /// Scales a block about its own centre (both ways at once).
    pub fn set_zone_scale(&mut self, id: ZoneId, scale: f32) {
        if let Some(z) = self.canvas.objects.get_mut(id.object).and_then(|o| o.zones.get_mut(id.zone)) {
            let s = scale.clamp(0.01, 1000.0);
            z.transform.scale_x = s;
            z.transform.scale_y = s;
        }
    }

    /// Scales a block about its own centre by a different amount along each axis (each is the factor the distances between its LEDs are multiplied by).
    pub fn set_zone_scale_xy(&mut self, id: ZoneId, scale_x: f32, scale_y: f32) {
        if let Some(z) = self.canvas.objects.get_mut(id.object).and_then(|o| o.zones.get_mut(id.zone)) {
            z.transform.scale_x = scale_x.clamp(0.01, 1000.0);
            z.transform.scale_y = scale_y.clamp(0.01, 1000.0);
        }
    }

    /// How many LEDs a strip has, for a strip whose length the device cannot tell (`Zone::resizable`): the spacing stays what it was, so the strip
    /// gets longer or shorter. `false` if it is not such a strip. At most [`MAX_RESIZED_LEDS`].
    pub fn set_zone_count(&mut self, id: ZoneId, count: usize) -> bool {
        let Some(z) = self.canvas.objects.get_mut(id.object).and_then(|o| o.zones.get_mut(id.zone)) else { return false };
        let ZoneLayout::Line { count: was, length } = &mut z.layout else { return false };
        if !z.resizable || z.group.is_some() {
            return false;
        }
        let count = count.clamp(1, MAX_RESIZED_LEDS);
        let pitch = if *was > 1 { *length / (*was - 1) as f32 } else { 1.0 };
        *was = count;
        *length = pitch * (count - 1) as f32;
        true
    }

    /// Mirrors a block left to right (`horizontal`) or top to bottom.
    pub fn flip_zone(&mut self, id: ZoneId, horizontal: bool) {
        if let Some(z) = self.canvas.objects.get_mut(id.object).and_then(|o| o.zones.get_mut(id.zone)) {
            if horizontal {
                z.transform.flip_x = !z.transform.flip_x;
            } else {
                z.transform.flip_y = !z.transform.flip_y;
            }
        }
    }

    /// Turns a block about its own centre.
    pub fn rotate_zone(&mut self, id: ZoneId, degrees: f32) {
        if let Some(z) = self.canvas.objects.get_mut(id.object).and_then(|o| o.zones.get_mut(id.zone)) {
            z.transform.rotation = (z.transform.rotation + degrees).rem_euclid(360.0);
        }
    }

    pub fn set_zone_position(&mut self, id: ZoneId, world: [f32; 2]) {
        let Some(current) = self.zone_bounds(id).map(|r| r.center()) else { return };
        self.move_zone(id, sub(world, current));
    }

    /// A zone name not used by another zone of the object: `Strip` -> `Strip.1`, `Strip.2` ... (and `Strip.1` -> `Strip.1.1`).
    fn fresh_name(object: &Object, base: &str, skip: usize) -> String {
        for n in 1.. {
            let name = format!("{base}.{n}");
            if !object.zones.iter().enumerate().any(|(i, z)| i != skip && z.name == name) {
                return name;
            }
        }
        unreachable!()
    }

    /// Cuts a block in two between LED `at - 1` and LED `at` (zone-relative). Both halves keep their LED numbers on the device (`first` and
    /// `first + at`) and start exactly where they were, so nothing moves until one is dragged. Returns the two blocks.
    ///
    /// Strips are cut anywhere; a grid is cut between rows (`at` is a multiple of the column count); a ring or a scatter of points becomes points.
    pub fn split(&mut self, id: ZoneId, at: usize) -> Result<(ZoneId, ZoneId), EditError> {
        let object = self.canvas.objects.get(id.object).ok_or(EditError::NoSuchZone)?;
        let zone = object.zones.get(id.zone).ok_or(EditError::NoSuchZone)?.clone();
        let len = zone.len();
        if len < 2 || zone.group.is_some() {
            return Err(EditError::NotSplittable);
        }
        if at == 0 || at >= len {
            return Err(EditError::BadSplit { at, len });
        }
        let local = zone.layout.positions();
        let (a_pts, b_pts) = (&local[..at], &local[at..]);
        let centre = |pts: &[[f32; 2]]| Rect::from_points(pts.iter().copied()).map(|r| r.center()).unwrap_or([0.0, 0.0]);
        let (layout_a, layout_b, ca, cb) = match &zone.layout {
            ZoneLayout::Line { length, .. } => {
                let pitch = if len > 1 { length / (len - 1) as f32 } else { 0.0 };
                (ZoneLayout::Line { count: at, length: (at - 1) as f32 * pitch }, ZoneLayout::Line { count: len - at, length: (len - at - 1) as f32 * pitch }, centre(a_pts), centre(b_pts))
            }
            ZoneLayout::Grid { cols, .. } => {
                // by LED number a matrix can only be cut between rows
                if at % cols != 0 {
                    return Err(EditError::BadSplit { at, len });
                }
                return self.split_grid(id, Axis::Y, at / cols);
            }
            ZoneLayout::Point => return Err(EditError::NotSplittable),
            ZoneLayout::Ring { .. } | ZoneLayout::Points { .. } => {
                // a part of a ring or scatter is a scatter: each half is re-centred, so it is given the points around its own centre
                let (ca, cb) = (centre(a_pts), centre(b_pts));
                (ZoneLayout::Points { points: a_pts.to_vec() }, ZoneLayout::Points { points: b_pts.to_vec() }, ca, cb)
            }
        };
        let place = |c: [f32; 2]| {
            let w = zone.transform.apply(c);
            Transform { x: w[0], y: w[1], ..zone.transform }
        };
        Ok(self.install_split(id, &zone, (layout_a, place(ca), zone.first, None), (layout_b, place(cb), zone.first + at, None)))
    }

    /// Replaces zone `id` with two pieces `(layout, transform, first pixel, row stride)`, named after it, and returns them.
    fn install_split(&mut self, id: ZoneId, zone: &Zone, a: (ZoneLayout, Transform, usize, Option<usize>), b: (ZoneLayout, Transform, usize, Option<usize>)) -> (ZoneId, ZoneId) {
        let object = &mut self.canvas.objects[id.object];
        let (name_a, name_b) = (Self::fresh_name(object, &zone.name, id.zone), {
            // reserve the first so the second differs
            let first = Self::fresh_name(object, &zone.name, id.zone);
            let mut n = 1;
            loop {
                let candidate = format!("{}.{n}", zone.name);
                if candidate != first && !object.zones.iter().enumerate().any(|(i, z)| i != id.zone && z.name == candidate) {
                    break candidate;
                }
                n += 1;
            }
        });
        let piece = |name: String, (layout, transform, first, row_stride): (ZoneLayout, Transform, usize, Option<usize>)| Zone { name, channel: zone.channel, first, layout, transform, enabled: zone.enabled, row_stride, group: None, resizable: false };
        object.zones[id.zone] = piece(name_a, a);
        object.zones.insert(id.zone + 1, piece(name_b, b));
        (id, ZoneId { object: id.object, zone: id.zone + 1 })
    }

    /// The columns and rows of a matrix block.
    pub fn grid_of(&self, id: ZoneId) -> Option<(usize, usize)> {
        match self.zone(id)?.1.layout {
            ZoneLayout::Grid { cols, rows, .. } => Some((cols, rows)),
            _ => None,
        }
    }

    /// Whether a matrix block can be cut between its columns (`.0`) and between its rows (`.1`): a dimension one LED wide has no gap to cut in.
    pub fn grid_split_axes(&self, id: ZoneId) -> (bool, bool) {
        self.grid_of(id).map_or((false, false), |(cols, rows)| (cols >= 2, rows >= 2))
    }

    /// Cuts a matrix block in two: `Axis::X` after `at` columns (left and right pieces), `Axis::Y` after `at` rows (top and bottom). Each piece
    /// keeps the device pixels it had (a column cut leaves pieces whose rows skip across the rest of the matrix) and stays where it was.
    pub fn split_grid(&mut self, id: ZoneId, axis: Axis, at: usize) -> Result<(ZoneId, ZoneId), EditError> {
        let zone = self.canvas.objects.get(id.object).and_then(|o| o.zones.get(id.zone)).ok_or(EditError::NoSuchZone)?.clone();
        let ZoneLayout::Grid { cols, rows, pitch_x, pitch_y } = zone.layout else { return Err(EditError::NotSplittable) };
        if zone.group.is_some() {
            return Err(EditError::NotSplittable);
        }
        let dim = match axis {
            Axis::X => cols,
            Axis::Y => rows,
        };
        if dim < 2 {
            return Err(EditError::NotSplittable);
        }
        if at == 0 || at >= dim {
            return Err(EditError::BadSplit { at, len: dim });
        }
        let stride = zone.row_stride.unwrap_or(cols);
        let local = zone.layout.positions();
        let part = |keep: &dyn Fn(usize, usize) -> bool| -> Vec<[f32; 2]> { local.iter().enumerate().filter(|(i, _)| keep(i % cols, i / cols)).map(|(_, p)| *p).collect() };
        let centre = |pts: Vec<[f32; 2]>| Rect::from_points(pts).map(|r| r.center()).unwrap_or([0.0, 0.0]);
        let place = |c: [f32; 2]| {
            let w = zone.transform.apply(c);
            Transform { x: w[0], y: w[1], ..zone.transform }
        };
        let piece = |c: usize, r: usize, first: usize, at_point: [f32; 2]| (ZoneLayout::Grid { cols: c, rows: r, pitch_x, pitch_y }, place(at_point), first, (stride != c).then_some(stride));
        let (a, b) = match axis {
            Axis::X => (piece(at, rows, zone.first, centre(part(&|c, _| c < at))), piece(cols - at, rows, zone.first + at, centre(part(&|c, _| c >= at)))),
            Axis::Y => (piece(cols, at, zone.first, centre(part(&|_, r| r < at))), piece(cols, rows - at, zone.first + at * stride, centre(part(&|_, r| r >= at)))),
        };
        Ok(self.install_split(id, &zone, a, b))
    }

    /// Where clicking `world` on a matrix block would cut it: the gap between columns or between rows nearest to it, among the cuts that
    /// exist. `None` for a block that is not a matrix or has no gap (one LED wide both ways).
    pub fn grid_cut(&self, id: ZoneId, world: [f32; 2]) -> Option<GridCut> {
        let (cols, rows) = self.grid_of(id)?;
        let leds = self.leds(id);
        let at = |c: usize, r: usize| leds.get(r * cols + c).copied();
        // the line between column c-1 and c lies halfway between those columns' LEDs; the same for rows. Distances are along the cut's own
        // normal in world space, so a turned matrix cuts the way it looks.
        let (x_axis, y_axis) = (sub(at(cols.saturating_sub(1), 0)?, at(0, 0)?), sub(at(0, rows.saturating_sub(1))?, at(0, 0)?));
        let unit = |v: [f32; 2]| {
            let l = (v[0] * v[0] + v[1] * v[1]).sqrt();
            if l < 1e-9 { None } else { Some([v[0] / l, v[1] / l]) }
        };
        let origin = at(0, 0)?;
        let rel = sub(world, origin);
        let mut best: Option<(f32, GridCut)> = None;
        if cols >= 2 {
            let (ux, pitch) = (unit(x_axis)?, (x_axis[0].powi(2) + x_axis[1].powi(2)).sqrt() / (cols - 1) as f32);
            let along = (rel[0] * ux[0] + rel[1] * ux[1]) / pitch;
            let gap = (along + 0.5).round().clamp(1.0, (cols - 1) as f32);
            let d = (along - (gap - 0.5)).abs() * pitch;
            best = Some((d, GridCut { axis: Axis::X, at: gap as usize }));
        }
        if rows >= 2 {
            let (uy, pitch) = (unit(y_axis)?, (y_axis[0].powi(2) + y_axis[1].powi(2)).sqrt() / (rows - 1) as f32);
            let along = (rel[0] * uy[0] + rel[1] * uy[1]) / pitch;
            let gap = (along + 0.5).round().clamp(1.0, (rows - 1) as f32);
            let d = (along - (gap - 0.5)).abs() * pitch;
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, GridCut { axis: Axis::Y, at: gap as usize }));
            }
        }
        best.map(|(_, c)| c)
    }

    /// The two ends of the line a matrix cut makes, in world space, a little past the matrix's edges: for drawing the preview.
    pub fn grid_cut_line(&self, id: ZoneId, cut: GridCut) -> Option<([f32; 2], [f32; 2])> {
        let (cols, rows) = self.grid_of(id)?;
        let leds = self.leds(id);
        let at = |c: usize, r: usize| leds.get(r * cols + c).copied();
        let mid = |a: [f32; 2], b: [f32; 2]| [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
        let (p, q) = match cut.axis {
            // between columns at-1 and at: from the top row to the bottom row
            Axis::X => (mid(at(cut.at - 1, 0)?, at(cut.at, 0)?), mid(at(cut.at - 1, rows - 1)?, at(cut.at, rows - 1)?)),
            Axis::Y => (mid(at(0, cut.at - 1)?, at(0, cut.at)?), mid(at(cols - 1, cut.at - 1)?, at(cols - 1, cut.at)?)),
        };
        // extend each end half a pitch outwards along the line
        let dir = sub(q, p);
        let len = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt();
        let pitch = if len > 1e-9 { len / (match cut.axis { Axis::X => rows, Axis::Y => cols }.saturating_sub(1)).max(1) as f32 } else { 1.0 };
        let u = if len > 1e-9 { [dir[0] / len, dir[1] / len] } else { [0.0, 0.0] };
        Some(([p[0] - u[0] * pitch * 0.6, p[1] - u[1] * pitch * 0.6], [q[0] + u[0] * pitch * 0.6, q[1] + u[1] * pitch * 0.6]))
    }

    /// Joins two neighbouring blocks of one strip back into one. They must be on the same channel with `b` continuing straight on from `a`
    /// (LED numbers), be strips of the same pitch, and be in line: the joined strip is placed through `a`'s start with `a`'s direction.
    pub fn merge(&mut self, a: ZoneId, b: ZoneId) -> Result<ZoneId, EditError> {
        if a.object != b.object || a.zone == b.zone {
            return Err(EditError::NotMergeable("they belong to different devices"));
        }
        let object = self.canvas.objects.get(a.object).ok_or(EditError::NoSuchZone)?;
        let (za, zb) = (object.zones.get(a.zone).ok_or(EditError::NoSuchZone)?, object.zones.get(b.zone).ok_or(EditError::NoSuchZone)?);
        if za.group.is_some() || zb.group.is_some() {
            return Err(EditError::NotMergeable("a group of LEDs from several devices cannot be joined to another block"));
        }
        if matches!((&za.layout, &zb.layout), (ZoneLayout::Grid { .. }, ZoneLayout::Grid { .. })) {
            return self.merge_grids(a, b);
        }
        let (la, lb) = match (&za.layout, &zb.layout) {
            (ZoneLayout::Line { count: ca, length: la }, ZoneLayout::Line { count: cb, length: lb }) => ((*ca, *la), (*cb, *lb)),
            _ => return Err(EditError::NotMergeable("only strips can be joined")),
        };
        if za.channel != zb.channel || za.first + za.len() != zb.first {
            return Err(EditError::NotMergeable("the second does not continue where the first ends"));
        }
        let pitch_a = if la.0 > 1 { la.1 / (la.0 - 1) as f32 } else { 0.0 };
        let pitch_b = if lb.0 > 1 { lb.1 / (lb.0 - 1) as f32 } else { pitch_a };
        if la.0 > 1 && lb.0 > 1 && (pitch_a - pitch_b).abs() > 1e-3 {
            return Err(EditError::NotMergeable("the two pieces have different LED spacing"));
        }
        let pitch = if la.0 > 1 { pitch_a } else { pitch_b };
        let total = la.0 + lb.0;
        let layout = ZoneLayout::Line { count: total, length: (total - 1) as f32 * pitch };
        // keep `a`'s direction and its first LED where it is: the joined strip's centre lies half its length along from that first LED
        let first_led = za.transform.apply([-(la.0 as f32 - 1.0) * pitch * 0.5, 0.0]);
        let half = (total - 1) as f32 * pitch * 0.5;
        let (s, c) = za.transform.rotation.to_radians().sin_cos();
        let sx = za.transform.scale_x * if za.transform.flip_x { -1.0 } else { 1.0 };
        let centre = [first_led[0] + c * half * sx, first_led[1] + s * half * sx];
        let name = za.name.rsplit_once('.').filter(|(_, n)| n.chars().all(|c| c.is_ascii_digit())).map(|(base, _)| base.to_string()).unwrap_or_else(|| za.name.clone());
        let merged = Zone { name, channel: za.channel, first: za.first, layout, transform: Transform { x: centre[0], y: centre[1], ..za.transform }, enabled: za.enabled && zb.enabled, row_stride: None, group: None, resizable: false };
        let object = &mut self.canvas.objects[a.object];
        let (lo, hi) = (a.zone.min(b.zone), a.zone.max(b.zone));
        object.zones[lo] = merged;
        object.zones.remove(hi);
        Ok(ZoneId { object: a.object, zone: lo })
    }

    /// Joins two pieces of a matrix that were cut apart: side by side (same rows, `b` starting where `a`'s columns end) or one above the other
    /// (same columns, `b` starting where `a`'s rows end). The joined block takes `a`'s orientation and keeps `a`'s first LED where it is.
    fn merge_grids(&mut self, a: ZoneId, b: ZoneId) -> Result<ZoneId, EditError> {
        let object = &self.canvas.objects[a.object];
        let (za, zb) = (&object.zones[a.zone], &object.zones[b.zone]);
        let (ZoneLayout::Grid { cols: ca, rows: ra, pitch_x: px, pitch_y: py }, ZoneLayout::Grid { cols: cb, rows: rb, pitch_x: qx, pitch_y: qy }) = (&za.layout, &zb.layout) else { unreachable!() };
        let (ca, ra, cb, rb, px, py) = (*ca, *ra, *cb, *rb, *px, *py);
        if za.channel != zb.channel {
            return Err(EditError::NotMergeable("they are on different channels"));
        }
        if (px - qx).abs() > 1e-3 || (py - qy).abs() > 1e-3 {
            return Err(EditError::NotMergeable("the two pieces have different LED spacing"));
        }
        let (sa, sb) = (za.row_stride.unwrap_or(ca), zb.row_stride.unwrap_or(cb));
        if sa != sb {
            return Err(EditError::NotMergeable("the pieces come from matrices of different widths"));
        }
        let side_by_side = ra == rb && zb.first == za.first + ca;
        let stacked = ca == cb && zb.first == za.first + ra * sa;
        let (cols, rows, shift) = if side_by_side {
            (ca + cb, ra, [cb as f32 * 0.5 * px, 0.0])
        } else if stacked {
            (ca, ra + rb, [0.0, -(rb as f32) * 0.5 * py])
        } else {
            return Err(EditError::NotMergeable("the two pieces do not touch on the matrix"));
        };
        // `a`'s top-left LED stays put: the joined block's middle lies half of what was added further along its own axes
        let centre = za.transform.apply(shift);
        let name = za.name.rsplit_once('.').filter(|(_, n)| n.chars().all(|c| c.is_ascii_digit())).map(|(base, _)| base.to_string()).unwrap_or_else(|| za.name.clone());
        let merged = Zone { name, channel: za.channel, first: za.first, layout: ZoneLayout::Grid { cols, rows, pitch_x: px, pitch_y: py }, transform: Transform { x: centre[0], y: centre[1], ..za.transform }, enabled: za.enabled && zb.enabled, row_stride: (sa != cols).then_some(sa), group: None, resizable: false };
        let object = &mut self.canvas.objects[a.object];
        let (lo, hi) = (a.zone.min(b.zone), a.zone.max(b.zone));
        object.zones[lo] = merged;
        object.zones.remove(hi);
        Ok(ZoneId { object: a.object, zone: lo })
    }

    /// The LED index just before the cut nearest to `world` along a strip: where clicking on a strip with the split tool would cut it. `None`
    /// when `world` is not near a strip body or the nearest cut would be at an end.
    pub fn cut_index(&self, id: ZoneId, world: [f32; 2]) -> Option<usize> {
        let leds = self.leds(id);
        if leds.len() < 2 || self.grid_of(id).is_some() {
            return None;
        }
        // the gap whose midpoint is nearest
        let (gap, _) = (1..leds.len()).map(|i| (i, dist2([(leds[i - 1][0] + leds[i][0]) * 0.5, (leds[i - 1][1] + leds[i][1]) * 0.5], world))).min_by(|a, b| a.1.total_cmp(&b.1))?;
        Some(gap)
    }
}


/// How to bend a strip: into a full circle (a fan) or part of one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BendOptions {
    /// How much of a circle the strip covers: `360` is a full ring (every LED round a closed circle); less is an arc.
    pub sweep_degrees: f32,
    /// World units; `None` picks the radius that keeps neighbouring LEDs one strip-pitch apart.
    pub radius: Option<f32>,
    /// Where the first LED sits, degrees counter-clockwise from the right.
    pub start_degrees: f32,
    pub clockwise: bool,
}

impl Default for BendOptions {
    fn default() -> Self {
        BendOptions { sweep_degrees: 360.0, radius: None, start_degrees: 90.0, clockwise: true }
    }
}

impl BendOptions {
    pub fn is_full_ring(&self) -> bool {
        self.sweep_degrees >= 359.99
    }
}

impl Editor {
    /// The distance between neighbouring LEDs of a strip block, or of a ring along its circle.
    pub fn led_spacing(&self, id: ZoneId) -> Option<f32> {
        let (_, z) = self.zone(id)?;
        match &z.layout {
            ZoneLayout::Line { count, length } if *count > 1 => Some(length / (*count - 1) as f32),
            ZoneLayout::Ring { count, radius, .. } if *count > 0 => Some(std::f32::consts::TAU * radius / *count as f32),
            _ => None,
        }
    }

    /// The ring a zone is, if it is one: `(radius, start_degrees, clockwise)`.
    pub fn ring_of(&self, id: ZoneId) -> Option<(f32, f32, bool)> {
        match &self.zone(id)?.1.layout {
            ZoneLayout::Ring { radius, start_angle, clockwise, .. } => Some((*radius, *start_angle, *clockwise)),
            _ => None,
        }
    }

    /// Bends a strip (or a block of one) into a ring or an arc, so an ARGB strip wound round a fan can be driven as the circle it is. The zone
    /// keeps its LEDs, their device pixel numbers and its centre; only the shape changes. A full ring is a `Ring` layout (round its own centre);
    /// an arc is a scatter of points, centred where the strip's middle was.
    ///
    /// Returns the radius used.
    pub fn bend(&mut self, id: ZoneId, opts: BendOptions) -> Result<f32, EditError> {
        let (_, zone) = self.zone(id).ok_or(EditError::NoSuchZone)?;
        let count = zone.len();
        let pitch = self.led_spacing(id).filter(|p| *p > 1e-6).or(match &zone.layout {
            ZoneLayout::Line { .. } | ZoneLayout::Ring { .. } => Some(1.0),
            _ => None,
        });
        if zone.group.is_some() {
            return Err(EditError::NotBendable("a group takes its shape from the group's own controls"));
        }
        if !matches!(zone.layout, ZoneLayout::Line { .. } | ZoneLayout::Ring { .. }) {
            return Err(EditError::NotBendable("only strips and rings can be bent"));
        }
        if count < 3 {
            return Err(EditError::NotBendable("a ring needs at least three LEDs"));
        }
        let pitch = pitch.unwrap_or(1.0);
        let sweep = opts.sweep_degrees.clamp(10.0, 360.0);
        let radius = opts.radius.unwrap_or_else(|| {
            if sweep >= 359.99 {
                pitch * count as f32 / std::f32::consts::TAU
            } else {
                pitch * (count - 1) as f32 / sweep.to_radians()
            }
        });
        if !(radius.is_finite() && radius > 1e-4) {
            return Err(EditError::NotBendable("the radius has to be more than zero"));
        }
        let layout = if sweep >= 359.99 {
            ZoneLayout::Ring { count, radius, start_angle: opts.start_degrees, clockwise: opts.clockwise }
        } else {
            let dir = if opts.clockwise { -1.0 } else { 1.0 };
            let points = (0..count)
                .map(|i| {
                    let a = (opts.start_degrees + dir * sweep * i as f32 / (count - 1) as f32).to_radians();
                    [radius * a.cos(), radius * a.sin()]
                })
                .collect();
            ZoneLayout::Points { points }
        };
        self.canvas.objects[id.object].zones[id.zone].layout = layout;
        Ok(radius)
    }

    /// Turns a ring (or an arc) back into a straight strip with the same LEDs along the same length of strip.
    pub fn straighten(&mut self, id: ZoneId) -> Result<(), EditError> {
        let (_, zone) = self.zone(id).ok_or(EditError::NoSuchZone)?;
        let count = zone.len();
        let length = match &zone.layout {
            ZoneLayout::Ring { radius, .. } => std::f32::consts::TAU * radius * (count.saturating_sub(1)) as f32 / count.max(1) as f32,
            ZoneLayout::Points { points } if points.len() > 1 => points.windows(2).map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt()).sum(),
            ZoneLayout::Line { .. } => return Ok(()),
            _ => return Err(EditError::NotBendable("this is not a ring or an arc")),
        };
        self.canvas.objects[id.object].zones[id.zone].layout = ZoneLayout::Line { count, length };
        Ok(())
    }

    /// Changes a ring in place: the radius by `radius_delta` (never below a tenth of a unit), the first LED's angle by `start_delta` degrees, and
    /// the direction if `flip`.
    pub fn adjust_ring(&mut self, id: ZoneId, radius_delta: f32, start_delta: f32, flip: bool) -> Result<(), EditError> {
        let zone = self.canvas.objects.get_mut(id.object).and_then(|o| o.zones.get_mut(id.zone)).ok_or(EditError::NoSuchZone)?;
        match &mut zone.layout {
            ZoneLayout::Ring { radius, start_angle, clockwise, .. } => {
                *radius = (*radius + radius_delta).max(0.1);
                *start_angle = (*start_angle + start_delta).rem_euclid(360.0);
                if flip {
                    *clockwise = !*clockwise;
                }
                Ok(())
            }
            _ => Err(EditError::NotBendable("this is not a ring")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgb::{ChannelDesc, DeviceInfo, Shape};

    fn strip_device(id: &str, leds: usize) -> DeviceInfo {
        DeviceInfo::new(id, "Strip", "test", vec![ChannelDesc::new("channel 0", Shape::strip(leds))])
    }

    fn near(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-3 && (a[1] - b[1]).abs() < 1e-3
    }

    fn all_leds(e: &Editor) -> Vec<(usize, usize, [f32; 2])> {
        // (channel, device pixel, world position), sorted by pixel
        let mut out = Vec::new();
        for id in e.zone_ids() {
            let (_, z) = e.zone(id).unwrap();
            for (i, p) in e.leds(id).into_iter().enumerate() {
                out.push((z.channel, z.pixel(i), p));
            }
        }
        out.sort_by_key(|x| (x.0, x.1));
        out
    }

    fn header_device() -> DeviceInfo {
        DeviceInfo::new("board", "Board", "test", vec![ChannelDesc::new("onboard", Shape::strip(8)), ChannelDesc::new("ARGB header 1", Shape::strip(60)).resizable()])
    }

    #[test]
    fn scale_can_differ_between_the_axes_and_only_the_distances_change() {
        let mut e = Editor::new();
        e.place(&strip_device("a", 5), [0.0, 0.0], 1.0);
        let id = ZoneId { object: 0, zone: 0 };
        e.set_zone_scale_xy(id, 2.0, 0.5);
        let t = e.zone(id).unwrap().1.transform;
        assert_eq!((t.scale_x, t.scale_y), (2.0, 0.5));
        let xs: Vec<f32> = e.leds(id).iter().map(|p| p[0]).collect();
        assert!((xs[1] - xs[0] - 2.0).abs() < 1e-4, "the LEDs are twice as far apart along x: {xs:?}");
        e.set_zone_scale_xy(id, 0.0, 5000.0);
        let t = e.zone(id).unwrap().1.transform;
        assert_eq!((t.scale_x, t.scale_y), (0.01, 1000.0), "kept to its bounds");
        e.set_zone_scale(id, 3.0);
        let t = e.zone(id).unwrap().1.transform;
        assert_eq!((t.scale_x, t.scale_y), (3.0, 3.0), "one number still scales both");
    }

    #[test]
    fn a_strip_of_unknown_length_can_be_given_one_and_keeps_its_spacing_and_a_known_one_cannot() {
        let mut e = Editor::new();
        e.place(&header_device(), [0.0, 0.0], 2.0);
        let (onboard, header) = (ZoneId { object: 0, zone: 0 }, ZoneId { object: 0, zone: 1 });
        assert!(!e.zone(onboard).unwrap().1.resizable && e.zone(header).unwrap().1.resizable);
        assert!(!e.set_zone_count(onboard, 20), "the board's own LEDs are a known number");
        assert!(e.set_zone_count(header, 144));
        let leds = e.leds(header);
        assert_eq!(leds.len(), 144);
        assert!((leds[1][0] - leds[0][0] - 2.0).abs() < 1e-3, "still 2 units apart");
        assert!(e.set_zone_count(header, 0) && e.leds(header).len() == 1, "at least one");
        assert!(e.set_zone_count(header, 99_999) && e.leds(header).len() == MAX_RESIZED_LEDS, "and a limit");
        // a piece of a split strip is no longer the whole strip: its length is what is left
        e.set_zone_count(header, 30);
        let (a, _) = e.split(header, 10).unwrap();
        assert!(!e.set_zone_count(a, 12));
    }

    #[test]
    fn a_device_is_placed_once_and_centred_where_it_was_dropped() {
        let mut e = Editor::new();
        let o = e.place(&strip_device("nd:1", 10), [5.0, -3.0], 1.0);
        assert_eq!(e.place(&strip_device("nd:1", 10), [50.0, 50.0], 1.0), o, "the same device is not placed twice");
        assert_eq!(e.canvas.objects.len(), 1);
        let leds = e.leds(ZoneId { object: o, zone: 0 });
        assert_eq!(leds.len(), 10);
        // ten LEDs one unit apart, centred on the drop point across and half a unit below it (the zone is centred on its own row)
        assert!(near(leds[0], [0.5, -3.5]) && near(leds[9], [9.5, -3.5]), "{:?} {:?}", leds[0], leds[9]);
        // the strip's LEDs are one unit apart (the dot grid's pitch)
        assert!((leds[1][0] - leds[0][0] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn picking_finds_the_nearest_led_then_the_body() {
        let mut e = Editor::new();
        e.place(&strip_device("a", 5), [0.0, 0.0], 1.0);
        let leds = e.leds(ZoneId { object: 0, zone: 0 });
        let hit = e.hit([leds[2][0] + 0.1, leds[2][1] - 0.1], 0.4).unwrap();
        assert!(matches!(hit, Hit::Led { led: 2, .. }), "{hit:?}");
        // between two LEDs, on the strip: the body
        let mid = [(leds[2][0] + leds[3][0]) * 0.5, leds[2][1] + 0.1];
        assert!(matches!(e.hit(mid, 0.2), Some(Hit::Zone(_))), "{:?}", e.hit(mid, 0.2));
        assert_eq!(e.hit([100.0, 100.0], 0.5), None);
    }

    #[test]
    fn dragging_a_block_follows_the_pointer_even_when_the_device_is_rotated_and_scaled() {
        let mut e = Editor::new();
        e.place(&strip_device("a", 5), [0.0, 0.0], 1.0);
        e.canvas.objects[0].transform = Transform { x: 3.0, y: 1.0, rotation: 37.0, scale_x: 2.0, scale_y: 2.0, ..Default::default() };
        let id = ZoneId { object: 0, zone: 0 };
        let before = e.leds(id);
        e.move_zone(id, [4.0, -2.5]);
        for (a, b) in before.iter().zip(e.leds(id)) {
            assert!(near([a[0] + 4.0, a[1] - 2.5], b), "{a:?} -> {b:?}");
        }
    }

    #[test]
    fn splitting_a_strip_moves_no_led_and_keeps_every_device_pixel() {
        let mut e = Editor::new();
        e.place(&strip_device("nd", 30), [2.0, 7.0], 1.0);
        e.canvas.objects[0].transform.rotation = 25.0;
        e.canvas.objects[0].zones[0].transform.rotation = 10.0;
        let before = all_leds(&e);
        let (a, b) = e.split(ZoneId { object: 0, zone: 0 }, 12).unwrap();
        assert_eq!((e.zone(a).unwrap().1.len(), e.zone(b).unwrap().1.len()), (12, 18));
        assert_eq!((e.zone(a).unwrap().1.first, e.zone(b).unwrap().1.first), (0, 12), "the second block keeps its place on the device");
        let after = all_leds(&e);
        assert_eq!(before.len(), after.len());
        for (x, y) in before.iter().zip(&after) {
            assert_eq!((x.0, x.1), (y.0, y.1));
            assert!(near(x.2, y.2), "pixel {} moved from {:?} to {:?}", x.1, x.2, y.2);
        }
        assert!(e.canvas.objects[0].validate(&strip_device("nd", 30)).is_ok(), "the blocks still fit the device");
    }

    #[test]
    fn a_split_block_moves_on_its_own_and_the_other_stays() {
        let mut e = Editor::new();
        e.place(&strip_device("nd", 20), [0.0, 0.0], 1.0);
        let (a, b) = e.split(ZoneId { object: 0, zone: 0 }, 10).unwrap();
        let (a_before, b_before) = (e.leds(a), e.leds(b));
        e.move_zone(b, [0.0, 5.0]);
        e.rotate_zone(a, 90.0);
        assert!(near(e.leds(a)[0], a_before[0]) == false, "the first block turned");
        assert!(e.leds(b).iter().zip(&b_before).all(|(n, o)| near(*n, [o[0], o[1] + 5.0])), "the second block moved up five units");
        // turning about its own centre keeps the centre
        let c0 = Rect::from_points(a_before.iter().copied()).unwrap().center();
        let c1 = e.zone_bounds(a).unwrap().center();
        assert!(near(c0, c1));
    }

    #[test]
    fn blocks_can_be_split_again_and_names_stay_unique() {
        let mut e = Editor::new();
        e.place(&strip_device("nd", 30), [0.0, 0.0], 1.0);
        let (a, _b) = e.split(ZoneId { object: 0, zone: 0 }, 15).unwrap();
        e.split(a, 5).unwrap();
        let names: Vec<_> = e.canvas.objects[0].zones.iter().map(|z| z.name.clone()).collect();
        assert_eq!(names.len(), 3);
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 3, "{names:?}");
        let firsts: Vec<_> = e.canvas.objects[0].zones.iter().map(|z| (z.first, z.len())).collect();
        assert_eq!(firsts, vec![(0, 5), (5, 10), (15, 15)], "the blocks tile the strip in order");
    }

    #[test]
    fn bad_cuts_are_refused() {
        let mut e = Editor::new();
        e.place(&strip_device("nd", 10), [0.0, 0.0], 1.0);
        let id = ZoneId { object: 0, zone: 0 };
        assert_eq!(e.split(id, 0), Err(EditError::BadSplit { at: 0, len: 10 }));
        assert_eq!(e.split(id, 10), Err(EditError::BadSplit { at: 10, len: 10 }));
        assert!(e.split(ZoneId { object: 9, zone: 0 }, 3).is_err());
        let mut one = Editor::new();
        one.place(&strip_device("x", 1), [0.0, 0.0], 1.0);
        assert_eq!(one.split(ZoneId { object: 0, zone: 0 }, 1), Err(EditError::NotSplittable));
    }

    #[test]
    fn merging_puts_the_strip_back_exactly() {
        let mut e = Editor::new();
        e.place(&strip_device("nd", 24), [1.0, 2.0], 1.0);
        e.canvas.objects[0].zones[0].transform.rotation = 33.0;
        let before = all_leds(&e);
        let (a, b) = e.split(ZoneId { object: 0, zone: 0 }, 9).unwrap();
        let m = e.merge(a, b).unwrap();
        assert_eq!(e.canvas.objects[0].zones.len(), 1);
        assert_eq!(e.canvas.objects[0].zones[0].name, "channel 0", "the joined strip has its original name back");
        let after = all_leds(&e);
        for (x, y) in before.iter().zip(&after) {
            assert!(near(x.2, y.2), "{:?} vs {:?}", x, y);
        }
        assert_eq!(e.zone(m).unwrap().1.len(), 24);
    }

    #[test]
    fn pieces_that_do_not_belong_together_are_not_merged() {
        let mut e = Editor::new();
        e.place(&strip_device("nd", 20), [0.0, 0.0], 1.0);
        let (a, b) = e.split(ZoneId { object: 0, zone: 0 }, 5).unwrap();
        let (b1, b2) = e.split(b, 5).unwrap();
        // a and b2 are not neighbours
        assert!(matches!(e.merge(a, b2), Err(EditError::NotMergeable(_))));
        assert!(e.merge(b1, b2).is_ok());
        assert!(e.merge(a, a).is_err());
    }

    #[test]
    fn grids_split_between_rows_and_rings_become_points() {
        let mut e = Editor::new();
        let panel = DeviceInfo::new("panel", "Panel", "test", vec![ChannelDesc::new("m", Shape::matrix(4, 3))]);
        e.place(&panel, [0.0, 0.0], 1.0);
        let before = all_leds(&e);
        let id = ZoneId { object: 0, zone: 0 };
        assert_eq!(e.split(id, 5), Err(EditError::BadSplit { at: 5, len: 12 }), "a cut inside a row");
        e.split(id, 4).unwrap();
        assert_eq!(e.canvas.objects[0].zones.iter().map(Zone::len).collect::<Vec<_>>(), vec![4, 8]);
        for (x, y) in before.iter().zip(all_leds(&e)) {
            assert!(near(x.2, y.2));
        }
        let mut r = Editor::new();
        r.canvas.place(Object::new("fan", "fan").zone(Zone::new("ring", 0, 0, ZoneLayout::Ring { count: 12, radius: 4.0, start_angle: 0.0, clockwise: false })));
        let before = all_leds(&r);
        r.split(ZoneId { object: 0, zone: 0 }, 6).unwrap();
        assert!(r.canvas.objects[0].zones.iter().all(|z| matches!(z.layout, ZoneLayout::Points { .. })));
        for (x, y) in before.iter().zip(all_leds(&r)) {
            assert!(near(x.2, y.2));
        }
    }

    #[test]
    fn the_cut_index_is_the_gap_nearest_the_pointer() {
        let mut e = Editor::new();
        e.place(&strip_device("nd", 10), [0.0, 0.0], 1.0);
        let id = ZoneId { object: 0, zone: 0 };
        let leds = e.leds(id);
        // just right of LED 3, between 3 and 4: cutting there leaves four LEDs on the left
        let p = [leds[3][0] + 0.45, leds[3][1] + 0.7];
        assert_eq!(e.cut_index(id, p), Some(4));
        let (a, b) = e.split(id, e.cut_index(id, p).unwrap()).unwrap();
        assert_eq!((e.zone(a).unwrap().1.len(), e.zone(b).unwrap().1.len()), (4, 6));
    }

    fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
        ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
    }

    #[test]
    fn a_strip_bends_into_a_ring_whose_leds_stay_one_pitch_apart() {
        let mut e = Editor::new();
        e.place(&strip_device("fan", 16), [0.0, 0.0], 1.0);
        let id = ZoneId { object: 0, zone: 0 };
        let before = all_leds(&e);
        let radius = e.bend(id, BendOptions::default()).unwrap();
        assert!((radius - 16.0 / std::f32::consts::TAU).abs() < 1e-4, "{radius}");
        let leds = e.leds(id);
        let centre = e.zone_bounds(id).unwrap().center();
        assert!(leds.iter().all(|p| (dist(*p, centre) - radius).abs() < 1e-3), "every LED sits on the circle");
        let spacing: Vec<f32> = (0..16).map(|i| dist(leds[i], leds[(i + 1) % 16])).collect();
        let chord = 2.0 * radius * (std::f32::consts::PI / 16.0).sin();
        assert!(spacing.iter().all(|d| (d - chord).abs() < 1e-3), "even spacing round the circle, the last LED back to the first included");
        assert!(chord < 1.0 && chord > 0.95, "close to the strip's own one-unit pitch: {chord}");
        // pixel numbers are untouched, and the ring is round the same centre the strip had
        let after = all_leds(&e);
        assert_eq!(before.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(), after.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>());
        assert!(near(centre, [0.0, -0.5]), "{centre:?}");
        assert!(e.canvas.objects[0].validate(&strip_device("fan", 16)).is_ok());
    }

    #[test]
    fn the_first_led_sits_at_the_start_angle_and_the_direction_is_chosen() {
        let mut e = Editor::new();
        e.place(&strip_device("fan", 12), [0.0, 0.0], 1.0);
        let id = ZoneId { object: 0, zone: 0 };
        e.bend(id, BendOptions { start_degrees: 90.0, clockwise: true, radius: Some(5.0), ..Default::default() }).unwrap();
        let c = e.zone_bounds(id).unwrap().center();
        let leds = e.leds(id);
        let rel = |p: [f32; 2]| [p[0] - c[0], p[1] - c[1]];
        assert!(near(rel(leds[0]), [0.0, 5.0]), "the first LED at the top: {:?}", rel(leds[0]));
        // clockwise from the top: the second LED is to the right of it
        assert!(rel(leds[1])[0] > 0.0, "{:?}", rel(leds[1]));
        e.bend(id, BendOptions { start_degrees: 90.0, clockwise: false, radius: Some(5.0), ..Default::default() }).unwrap();
        let leds = e.leds(id);
        let c = e.zone_bounds(id).unwrap().center();
        assert!(leds[1][0] - c[0] < 0.0, "counter-clockwise goes left");
        assert!(e.ring_of(id).is_some());
    }

    #[test]
    fn a_part_of_a_strip_bends_into_an_arc_and_a_ring_straightens_again() {
        let mut e = Editor::new();
        e.place(&strip_device("nd", 40), [0.0, 0.0], 1.0);
        let (a, _b) = e.split(ZoneId { object: 0, zone: 0 }, 21).unwrap();
        let radius = e.bend(a, BendOptions { sweep_degrees: 180.0, ..Default::default() }).unwrap();
        let leds = e.leds(a);
        // an open arc keeps the strip's pitch between neighbours
        assert!(leds.windows(2).all(|w| (dist(w[0], w[1]) - 1.0).abs() < 0.02), "arc spacing");
        assert!((radius - 20.0 / std::f32::consts::PI).abs() < 1e-3);
        assert_eq!(e.zone(a).unwrap().1.len(), 21);
        e.straighten(a).unwrap();
        let line = e.leds(a);
        assert!(line.windows(2).all(|w| (dist(w[0], w[1]) - 1.0).abs() < 0.02), "straight again at the same pitch");
        // ring -> line: a full ring of 16 at the default radius becomes a strip of the arc length
        let mut r = Editor::new();
        r.place(&strip_device("fan", 16), [0.0, 0.0], 1.0);
        let id = ZoneId { object: 0, zone: 0 };
        r.bend(id, BendOptions::default()).unwrap();
        r.straighten(id).unwrap();
        let l = r.leds(id);
        let pitch = dist(l[0], l[1]);
        assert!((pitch - 16.0 / 16.0 * (std::f32::consts::TAU * (16.0 / std::f32::consts::TAU) / 16.0)).abs() < 1e-3, "{pitch}");
        assert!(r.straighten(id).is_ok(), "an already straight strip is left alone");
    }

    #[test]
    fn rings_adjust_in_place_and_other_shapes_refuse_to_bend() {
        let mut e = Editor::new();
        e.place(&strip_device("fan", 12), [0.0, 0.0], 1.0);
        let id = ZoneId { object: 0, zone: 0 };
        e.bend(id, BendOptions { radius: Some(3.0), ..Default::default() }).unwrap();
        let centre = e.zone_bounds(id).unwrap().center();
        e.adjust_ring(id, 1.5, 45.0, true).unwrap();
        assert_eq!(e.ring_of(id), Some((4.5, 135.0, false)));
        assert!(near(e.zone_bounds(id).unwrap().center(), centre), "growing a ring keeps its centre");
        e.adjust_ring(id, -100.0, 0.0, false).unwrap();
        assert_eq!(e.ring_of(id).unwrap().0, 0.1, "never zero");
        let panel = DeviceInfo::new("p", "P", "t", vec![ChannelDesc::new("m", Shape::matrix(4, 3))]);
        e.place(&panel, [9.0, 9.0], 1.0);
        assert!(matches!(e.bend(ZoneId { object: 1, zone: 0 }, BendOptions::default()), Err(EditError::NotBendable(_))));
        assert!(e.adjust_ring(ZoneId { object: 1, zone: 0 }, 1.0, 0.0, false).is_err());
        let mut two = Editor::new();
        two.place(&strip_device("t", 2), [0.0, 0.0], 1.0);
        assert!(matches!(two.bend(ZoneId { object: 0, zone: 0 }, BendOptions::default()), Err(EditError::NotBendable(_))), "two LEDs are not a ring");
    }

    fn matrix(e: &mut Editor, w: usize, h: usize) -> ZoneId {
        // each gets its own device id (placing the same device twice returns the first), and its own spot well apart from the others
        let n = e.canvas.objects.len();
        let info = DeviceInfo::new(format!("m{n}"), "Panel", "test", vec![ChannelDesc::new("panel", Shape::matrix(w, h))]);
        let o = e.place(&info, [n as f32 * 100.0, 0.0], 1.0);
        ZoneId { object: o, zone: 0 }
    }

    #[test]
    fn a_matrix_cuts_between_columns_and_the_pieces_keep_their_pixels_and_places() {
        let mut e = Editor::new();
        let id = matrix(&mut e, 4, 3);
        let before = all_leds(&e);
        let (l, r) = e.split_grid(id, Axis::X, 1).unwrap();
        assert_eq!((e.grid_of(l), e.grid_of(r)), (Some((1, 3)), Some((3, 3))));
        let (zl, zr) = (e.zone(l).unwrap().1.clone(), e.zone(r).unwrap().1.clone());
        assert_eq!((zl.first, zl.row_stride, zr.first, zr.row_stride), (0, Some(4), 1, Some(4)));
        assert_eq!((0..3).map(|i| zl.pixel(i)).collect::<Vec<_>>(), vec![0, 4, 8], "the left column is every fourth pixel");
        assert_eq!((0..4).map(|i| zr.pixel(i)).collect::<Vec<_>>(), vec![1, 2, 3, 5]);
        let after = all_leds(&e);
        assert_eq!(after.len(), before.len());
        for (b, a) in before.iter().zip(&after) {
            assert_eq!((b.0, b.1), (a.0, a.1), "every pixel is still driven");
            assert!(near(b.2, a.2), "and nothing moved: {b:?} {a:?}");
        }
    }

    #[test]
    fn a_matrix_cuts_between_rows_and_pieces_can_be_cut_again_both_ways() {
        let mut e = Editor::new();
        let id = matrix(&mut e, 4, 3);
        let before = all_leds(&e);
        let (top, bottom) = e.split_grid(id, Axis::Y, 2).unwrap();
        assert_eq!((e.grid_of(top), e.grid_of(bottom)), (Some((4, 2)), Some((4, 1))));
        assert_eq!(e.zone(bottom).unwrap().1.first, 8);
        assert_eq!(e.zone(bottom).unwrap().1.row_stride, None, "a full-width piece is contiguous");
        let (a, b) = e.split_grid(top, Axis::X, 3).unwrap();
        assert_eq!((e.grid_of(a), e.grid_of(b)), (Some((3, 2)), Some((1, 2))));
        let zb = e.zone(b).unwrap().1;
        assert_eq!((0..2).map(|i| zb.pixel(i)).collect::<Vec<_>>(), vec![3, 7]);
        let after = all_leds(&e);
        for (b, a) in before.iter().zip(&after) {
            assert_eq!((b.0, b.1), (a.0, a.1));
            assert!(near(b.2, a.2));
        }
    }

    #[test]
    fn a_dimension_one_led_wide_is_not_offered_and_cannot_be_cut() {
        let mut e = Editor::new();
        let wide = matrix(&mut e, 5, 1);
        assert_eq!(e.grid_split_axes(wide), (true, false));
        assert!(e.split_grid(wide, Axis::Y, 1).is_err());
        let tall = matrix(&mut e, 1, 5);
        assert_eq!(e.grid_split_axes(tall), (false, true));
        assert_eq!(e.split_grid(tall, Axis::X, 1), Err(EditError::NotSplittable));
        let one = matrix(&mut e, 1, 1);
        assert_eq!(e.grid_split_axes(one), (false, false));
        let full = matrix(&mut e, 4, 4);
        assert_eq!(e.grid_split_axes(full), (true, true));
        assert_eq!(e.split_grid(full, Axis::X, 0), Err(EditError::BadSplit { at: 0, len: 4 }));
        assert_eq!(e.split_grid(full, Axis::Y, 4), Err(EditError::BadSplit { at: 4, len: 4 }));
        let strip = e.place(&strip_device("s", 10), [0.0, 30.0], 1.0);
        assert_eq!(e.grid_split_axes(ZoneId { object: strip, zone: 0 }), (false, false));
        assert_eq!(e.split_grid(ZoneId { object: strip, zone: 0 }, Axis::X, 1), Err(EditError::NotSplittable));
    }

    #[test]
    fn clicking_a_matrix_cuts_along_the_nearest_gap() {
        let mut e = Editor::new();
        let id = matrix(&mut e, 4, 3);
        let leds = e.leds(id);
        // between columns 1 and 2, at the height of the top row
        let x = (leds[1][0] + leds[2][0]) * 0.5;
        assert_eq!(e.grid_cut(id, [x + 0.1, leds[0][1] + 0.05]), Some(GridCut { axis: Axis::X, at: 2 }));
        // between the first and second rows
        let y = (leds[0][1] + leds[4][1]) * 0.5;
        assert_eq!(e.grid_cut(id, [leds[0][0] + 0.05, y - 0.1]), Some(GridCut { axis: Axis::Y, at: 1 }));
        let flat = matrix(&mut e, 6, 1);
        let l = e.leds(flat);
        let c = e.grid_cut(flat, [l[2][0], l[2][1] + 3.0]).unwrap();
        assert_eq!(c.axis, Axis::X, "a single row can only be cut between columns");
        assert!(e.grid_cut_line(id, GridCut { axis: Axis::X, at: 2 }).is_some());
    }

    #[test]
    fn pieces_of_a_matrix_join_back_whichever_way_they_were_cut() {
        for (axis, at) in [(Axis::X, 1), (Axis::X, 3), (Axis::Y, 1), (Axis::Y, 2)] {
            let mut e = Editor::new();
            let id = matrix(&mut e, 4, 3);
            let before = all_leds(&e);
            let (a, b) = e.split_grid(id, axis, at).unwrap();
            let merged = e.merge(a, b).unwrap();
            assert_eq!(e.canvas.objects[0].zones.len(), 1);
            assert_eq!(e.grid_of(merged), Some((4, 3)));
            let z = e.zone(merged).unwrap().1;
            assert_eq!((z.first, z.row_stride), (0, None));
            for (b, a) in before.iter().zip(all_leds(&e)) {
                assert_eq!((b.0, b.1), (a.0, a.1));
                assert!(near(b.2, a.2), "{axis:?} {at}: {b:?} {a:?}");
            }
        }
    }

    #[test]
    fn pieces_that_do_not_touch_on_the_matrix_do_not_join() {
        let mut e = Editor::new();
        let id = matrix(&mut e, 6, 1);
        let (a, rest) = e.split_grid(id, Axis::X, 2).unwrap();
        let (_mid, c) = e.split_grid(rest, Axis::X, 2).unwrap();
        assert!(matches!(e.merge(a, c), Err(EditError::NotMergeable(_))));
    }

    /// Two strips of 10 LEDs, far apart, and the ids of their zones.
    fn two_strips(e: &mut Editor) -> (ZoneId, ZoneId) {
        let a = e.place(&strip_device("a", 10), [0.0, 0.0], 1.0);
        let b = e.place(&strip_device("b", 10), [0.0, 30.0], 1.0);
        (ZoneId { object: a, zone: 0 }, ZoneId { object: b, zone: 0 })
    }

    #[test]
    fn leds_from_different_devices_become_one_loop_that_takes_their_pixels() {
        let mut e = Editor::new();
        let (a, b) = two_strips(&mut e);
        // four LEDs from a, then four from b, picked in that order
        let picked: Vec<(ZoneId, usize)> = (0..4).map(|i| (a, i)).chain((6..10).map(|i| (b, i))).collect();
        let g = e.make_group(&picked, ShapeKind::Loop, 1.0, 0).unwrap();
        assert_eq!((g.object, g.zone), (2, 0));
        assert_eq!(e.canvas.objects[2].fixture, "group:1");
        assert_eq!(e.group_devices(g), 2);
        let (_, z) = e.zone(g).unwrap();
        assert_eq!(z.len(), 8);
        assert!(matches!(z.layout, ZoneLayout::Ring { count: 8, .. }));
        let members = &z.group.as_ref().unwrap().members;
        assert_eq!((members[0].fixture.as_str(), members[0].pixel, members[4].fixture.as_str(), members[4].pixel), ("a", 0, "b", 6));
        // the group sits between the two, centred on the middle of what was picked
        let c = e.zone_bounds(g).unwrap().center();
        assert!((c[1] - 15.0).abs() < 8.0, "{c:?}");
        // the originals no longer show those LEDs, or answer to the pointer there
        let claimed = e.claimed();
        assert_eq!(claimed.len(), 8);
        assert!(e.is_claimed(a, 0, &claimed) && e.is_claimed(b, 9, &claimed) && !e.is_claimed(a, 5, &claimed) && !e.is_claimed(g, 0, &claimed));
        let at_a0 = e.leds(a)[0];
        assert!(!matches!(e.hit(at_a0, 0.2), Some(Hit::Led { zone, led: 0 }) if zone == a), "the LED moved away with the group");
        // the loop's LEDs are pointable where they are now
        let on_ring = e.leds(g)[2];
        assert_eq!(e.hit(on_ring, 0.2), Some(Hit::Led { zone: g, led: 2 }));
        // taking the group apart gives them back
        e.remove(g.object);
        assert!(e.claimed().is_empty());
        assert!(matches!(e.hit(at_a0, 0.2), Some(Hit::Led { zone, led: 0 }) if zone == a));
    }

    #[test]
    fn the_same_leds_can_be_a_strip_a_matrix_a_loop_or_where_they_were() {
        let mut e = Editor::new();
        let (a, b) = two_strips(&mut e);
        let picked: Vec<(ZoneId, usize)> = (0..6).map(|i| (a, i)).chain((0..6).map(|i| (b, i))).collect();
        let before: Vec<[f32; 2]> = picked.iter().map(|(z, i)| e.leds(*z)[*i]).collect();
        let g = e.make_group(&picked, ShapeKind::Free, 1.0, 0).unwrap();
        for (now, was) in e.leds(g).iter().zip(&before) {
            assert!(near(*now, *was), "{now:?} vs {was:?}: a free group leaves every LED where it was");
        }
        e.set_group_shape(g, default_shape(ShapeKind::Strip, 12, 2.0, 0)).unwrap();
        let strip = e.leds(g);
        assert!((strip[1][0] - strip[0][0]).abs() > 1.99 || (strip[1][1] - strip[0][1]).abs() > 1.99, "{:?}", &strip[..2]);
        e.set_group_shape(g, default_shape(ShapeKind::Matrix, 12, 1.0, 4)).unwrap();
        let m = e.leds(g);
        let rows: HashSet<i32> = m.iter().map(|p| (p[1] * 100.0).round() as i32).collect();
        assert_eq!(rows.len(), 3, "12 LEDs in 4 columns are 3 rows");
        e.set_group_shape(g, default_shape(ShapeKind::Loop, 12, 1.0, 0)).unwrap();
        assert!(matches!(e.zone(g).unwrap().1.layout, ZoneLayout::Ring { count: 12, .. }));
        // the middle stays where it was through all of it
        let centre = e.zone_bounds(g).unwrap().center();
        assert!((centre[1] - 15.0).abs() < 8.0);
        // and back to where they were
        e.set_group_shape(g, GroupShape::Free).unwrap();
        for (now, was) in e.leds(g).iter().zip(&before) {
            assert!(near(*now, *was));
        }
    }

    #[test]
    fn the_order_of_a_group_is_the_order_of_its_layout() {
        let mut e = Editor::new();
        let (a, b) = two_strips(&mut e);
        let picked = vec![(a, 0), (b, 0), (a, 1)];
        let g = e.make_group(&picked, ShapeKind::Strip, 1.0, 0).unwrap();
        let pixels = |e: &Editor| e.group_of(g).unwrap().members.iter().map(|m| (m.fixture.clone(), m.pixel)).collect::<Vec<_>>();
        assert_eq!(pixels(&e), vec![("a".to_string(), 0), ("b".to_string(), 0), ("a".to_string(), 1)], "the order they were picked in");
        e.order_group(g, GroupOrder::Reverse).unwrap();
        assert_eq!(pixels(&e)[0], ("a".to_string(), 1));
        e.order_group(g, GroupOrder::TopToBottom).unwrap();
        assert_eq!(pixels(&e)[0].0, "b", "b's strip is higher up the canvas");
        e.order_group(g, GroupOrder::LeftToRight).unwrap();
        assert_eq!(pixels(&e).iter().filter(|p| p.0 == "a").count(), 2);
        e.order_group(g, GroupOrder::ByDevice).unwrap();
        assert_eq!(pixels(&e), vec![("a".to_string(), 0), ("a".to_string(), 1), ("b".to_string(), 0)]);
        // an ordinary strip has no order to change
        assert!(e.order_group(a, GroupOrder::Reverse).is_err());
    }

    #[test]
    fn too_few_leds_and_repeats_are_refused_or_ignored() {
        let mut e = Editor::new();
        let (a, _) = two_strips(&mut e);
        assert!(matches!(e.make_group(&[(a, 0)], ShapeKind::Strip, 1.0, 0), Err(EditError::NotGroupable(_))));
        assert!(matches!(e.make_group(&[(a, 0), (a, 1)], ShapeKind::Loop, 1.0, 0), Err(EditError::NotGroupable(_))));
        assert!(e.make_group(&[(a, 0), (a, 1), (a, 2)], ShapeKind::Loop, 1.0, 0).is_ok());
        // the same LED picked twice counts once
        assert!(matches!(e.make_group(&[(a, 5), (a, 5)], ShapeKind::Strip, 1.0, 0), Err(EditError::NotGroupable(_))));
        // a group is not split or bent like a strip
        let g = e.make_group(&[(a, 6), (a, 7), (a, 8), (a, 9)], ShapeKind::Strip, 1.0, 0).unwrap();
        assert!(e.split(g, 2).is_err() && e.bend(g, BendOptions::default()).is_err());
        // names and ids do not collide
        let h = e.make_group(&[(a, 3), (a, 4)], ShapeKind::Strip, 1.0, 0).unwrap();
        assert_eq!(e.canvas.objects[h.object].fixture, "group:3", "the loop made above took group:1, the strip group:2");
        // a group's LEDs can be picked again for another group, and drive the same pixels
        let again = e.make_group(&[(g, 0), (g, 1)], ShapeKind::Strip, 1.0, 0).unwrap();
        assert_eq!(e.group_of(again).unwrap().members[0].pixel, 6);
    }
}
