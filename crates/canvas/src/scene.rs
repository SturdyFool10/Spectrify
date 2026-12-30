use crate::geometry::{Rect, Transform};
use rgb::{DeviceInfo, Shape};
use serde::{Deserialize, Serialize};

/// Where a zone's LEDs sit in the zone's own space, centred on its origin. LED `i` of the zone is channel pixel
/// `first + i` of the fixture, in the channel's logical order (row-major for matrices).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ZoneLayout {
    /// One light.
    Point,
    /// `count` LEDs evenly along local x, `length` units end to end.
    Line { count: usize, length: f32 },
    /// `cols` x `rows` grid, row-major, `pitch_x`/`pitch_y` units between LED centres, row 0 at the top.
    Grid { cols: usize, rows: usize, pitch_x: f32, pitch_y: f32 },
    /// `count` LEDs round a circle, starting at `start_angle` degrees and going counter-clockwise (or clockwise).
    Ring { count: usize, radius: f32, start_angle: f32, clockwise: bool },
    /// Explicit positions, e.g. a keyboard's key map. Re-centred on their bounding box.
    Points { points: Vec<[f32; 2]> },
}

impl ZoneLayout {
    pub fn len(&self) -> usize {
        match self {
            ZoneLayout::Point => 1,
            ZoneLayout::Line { count, .. } | ZoneLayout::Ring { count, .. } => *count,
            ZoneLayout::Grid { cols, rows, .. } => cols * rows,
            ZoneLayout::Points { points } => points.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// LED positions in zone space, in LED order.
    pub fn positions(&self) -> Vec<[f32; 2]> {
        match self {
            ZoneLayout::Point => vec![[0.0, 0.0]],
            ZoneLayout::Line { count, length } => (0..*count)
                .map(|i| [if *count > 1 { (i as f32 / (*count - 1) as f32 - 0.5) * length } else { 0.0 }, 0.0])
                .collect(),
            ZoneLayout::Grid { cols, rows, pitch_x, pitch_y } => {
                let (w, h) = ((*cols as f32 - 1.0).max(0.0) * pitch_x, (*rows as f32 - 1.0).max(0.0) * pitch_y);
                (0..cols * rows).map(|i| [(i % cols) as f32 * pitch_x - w * 0.5, h * 0.5 - (i / cols) as f32 * pitch_y]).collect()
            }
            ZoneLayout::Ring { count, radius, start_angle, clockwise } => (0..*count)
                .map(|i| {
                    let turn = i as f32 / (*count).max(1) as f32 * 360.0;
                    let a = (start_angle + if *clockwise { -turn } else { turn }).to_radians();
                    [radius * a.cos(), radius * a.sin()]
                })
                .collect(),
            ZoneLayout::Points { points } => match Rect::from_points(points.iter().copied()) {
                Some(r) => {
                    let c = r.center();
                    points.iter().map(|p| [p[0] - c[0], p[1] - c[1]]).collect()
                }
                None => Vec::new(),
            },
        }
    }
}

/// A group of LEDs with one geometry: a strip, a panel, a ring on a fan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Zone {
    pub name: String,
    /// Which channel of the fixture and which pixels of it: `first .. first + layout.len()`.
    pub channel: usize,
    pub first: usize,
    pub layout: ZoneLayout,
    /// Relative to the object.
    pub transform: Transform,
    pub enabled: bool,
    /// For a grid that is a piece of a wider matrix: the pixels between the start of one of its rows and the next (the matrix's width). `None`
    /// when the rows follow each other, as they do for a whole matrix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_stride: Option<usize>,
    /// A zone made of LEDs picked from anywhere (any devices, in any order) rather than a run of one channel's pixels: the member at index `i` is the
    /// LED the layout's position `i` belongs to. `channel`, `first` and `row_stride` mean nothing for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<Group>,
    /// The device cannot say how long this strip is, so the number of LEDs is the user's to set (see `rgb::ChannelDesc::resizable`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resizable: bool,
}

/// One LED of one device: the pixel `pixel` of channel `channel` of `fixture`, which sat at `at` (canvas units) when it was picked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LedRef {
    pub fixture: String,
    pub channel: usize,
    pub pixel: usize,
    pub at: [f32; 2],
}

/// How the LEDs of a [`Group`] are arranged. The members' order is the order they are wired or were picked in; this says where each lands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupShape {
    /// Where each LED was when picked.
    Free,
    /// One strip, `spacing` units between neighbours.
    Strip { spacing: f32 },
    /// A matrix of `cols` columns filled row by row; `serpentine` runs every second row backwards, the way a matrix is wired.
    Matrix { cols: usize, pitch_x: f32, pitch_y: f32, serpentine: bool },
    /// A loop, as round a fan, the first LED at `start_degrees`.
    Loop { radius: f32, start_degrees: f32, clockwise: bool },
}

/// The LEDs a group zone is made of and how they are arranged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub members: Vec<LedRef>,
    pub shape: GroupShape,
}

impl Group {
    /// The layout of `members` in this shape (as many positions as there are members).
    pub fn layout(&self) -> ZoneLayout {
        let n = self.members.len();
        match &self.shape {
            GroupShape::Free => ZoneLayout::Points { points: self.members.iter().map(|m| m.at).collect() },
            GroupShape::Strip { spacing } => ZoneLayout::Line { count: n, length: n.saturating_sub(1) as f32 * spacing },
            GroupShape::Loop { radius, start_degrees, clockwise } => ZoneLayout::Ring { count: n, radius: *radius, start_angle: *start_degrees, clockwise: *clockwise },
            GroupShape::Matrix { cols, pitch_x, pitch_y, serpentine } => {
                let cols = (*cols).max(1);
                // rows go down the page: row 0 on top, as in a grid zone
                let points = (0..n)
                    .map(|i| {
                        let (r, c) = (i / cols, i % cols);
                        let c = if *serpentine && r % 2 == 1 { cols - 1 - c } else { c };
                        [c as f32 * pitch_x, -(r as f32) * pitch_y]
                    })
                    .collect();
                ZoneLayout::Points { points }
            }
        }
    }
}

impl Zone {
    pub fn new(name: impl Into<String>, channel: usize, first: usize, layout: ZoneLayout) -> Self {
        Zone { name: name.into(), channel, first, layout, transform: Transform::default(), enabled: true, row_stride: None, group: None, resizable: false }
    }

    /// The pixel of the fixture channel that LED `i` of this zone drives.
    pub fn pixel(&self, i: usize) -> usize {
        match (&self.layout, self.row_stride) {
            (ZoneLayout::Grid { cols, .. }, Some(stride)) if *cols > 0 => self.first + (i / cols) * stride + i % cols,
            _ => self.first + i,
        }
    }

    pub fn placed(mut self, t: Transform) -> Self {
        self.transform = t;
        self
    }

    pub fn len(&self) -> usize {
        self.layout.len()
    }

    pub fn is_empty(&self) -> bool {
        self.layout.is_empty()
    }
}

/// A physical product placed on the canvas: one fixture (any backend) and the zones its LEDs form.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Object {
    pub name: String,
    /// `DeviceInfo::id` of the fixture that drives it.
    pub fixture: String,
    pub transform: Transform,
    pub zones: Vec<Zone>,
    pub enabled: bool,
}

impl Object {
    pub fn new(name: impl Into<String>, fixture: impl Into<String>) -> Self {
        Object { name: name.into(), fixture: fixture.into(), transform: Transform::default(), zones: Vec::new(), enabled: true }
    }

    pub fn zone(mut self, zone: Zone) -> Self {
        self.zones.push(zone);
        self
    }

    pub fn placed(mut self, t: Transform) -> Self {
        self.transform = t;
        self
    }

    /// A sensible default placement for any fixture: one zone per channel covering all its LEDs, taking the
    /// shape from the device (strip -> line, matrix -> grid, single -> point, point cloud -> points), channels
    /// stacked downwards. `pitch` is the distance between neighbouring LEDs.
    pub fn from_device(info: &DeviceInfo, pitch: f32) -> Object {
        let mut object = Object::new(info.name.clone(), info.id.clone());
        let mut y = 0.0;
        for (channel, desc) in info.channels.iter().enumerate() {
            let (layout, height) = match &desc.shape {
                Shape::Single => (ZoneLayout::Point, pitch),
                Shape::Strip { len } => (ZoneLayout::Line { count: *len, length: (*len as f32 - 1.0).max(0.0) * pitch }, pitch),
                Shape::Matrix { width, height } => (ZoneLayout::Grid { cols: *width, rows: *height, pitch_x: pitch, pitch_y: pitch }, *height as f32 * pitch),
                Shape::Points(p) => {
                    // positions are normalised to the unit cube; scale to a plausible physical size
                    let side = pitch * (p.len() as f32).sqrt().max(1.0);
                    (ZoneLayout::Points { points: p.iter().map(|q| [q[0] * side, (1.0 - q[1]) * side]).collect() }, side)
                }
            };
            let mut zone = Zone::new(desc.name.clone(), channel, 0, layout).placed(Transform::at(0.0, y - height * 0.5));
            zone.resizable = desc.resizable && matches!(desc.shape, Shape::Strip { .. });
            object.zones.push(zone);
            y -= height + pitch * 2.0;
        }
        object
    }

    /// Check zones against the fixture they claim to drive.
    pub fn validate(&self, info: &DeviceInfo) -> Result<(), String> {
        for z in &self.zones {
            let desc = info.channels.get(z.channel).ok_or_else(|| format!("zone '{}': fixture '{}' has no channel {}", z.name, info.id, z.channel))?;
            if z.first + z.len() > desc.shape.len() {
                return Err(format!("zone '{}' needs pixels {}..{} but channel {} has {}", z.name, z.first, z.first + z.len(), z.channel, desc.shape.len()));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Canvas {
    pub objects: Vec<Object>,
    /// The part of the canvas that effects see as `uv` `0..1`. `None` = fit to the LEDs.
    pub view: Option<Rect>,
}

impl Canvas {
    pub fn new() -> Self {
        Self::default()
    }

    /// Calls the device `old` by `new` everywhere it is used: the objects placed for it and the LEDs of groups that were picked from it.
    /// True if anything used it.
    pub fn rename_fixture(&mut self, old: &str, new: &str) -> bool {
        let mut any = false;
        for o in &mut self.objects {
            if o.fixture == old {
                o.fixture = new.to_string();
                any = true;
            }
            for g in o.zones.iter_mut().filter_map(|z| z.group.as_mut()) {
                for m in g.members.iter_mut().filter(|m| m.fixture == old) {
                    m.fixture = new.to_string();
                    any = true;
                }
            }
        }
        any
    }

    pub fn place(&mut self, object: Object) -> usize {
        self.objects.push(object);
        self.objects.len() - 1
    }

    pub fn object_mut(&mut self, fixture: &str) -> Option<&mut Object> {
        self.objects.iter_mut().find(|o| o.fixture == fixture)
    }

    /// World position of every LED of `zone` in `object`.
    pub fn zone_world_positions(object: &Object, zone: &Zone) -> Vec<[f32; 2]> {
        zone.layout.positions().into_iter().map(|p| object.transform.compose_points(&zone.transform, p)).collect()
    }

    /// Bounds of every enabled LED.
    pub fn bounds(&self) -> Option<Rect> {
        Rect::from_points(
            self.objects.iter().filter(|o| o.enabled).flat_map(|o| o.zones.iter().filter(|z| z.enabled).flat_map(move |z| Self::zone_world_positions(o, z))),
        )
    }

    /// The rectangle effects see as `0..1`: the explicit view, else the LED bounds (never degenerate).
    pub fn effective_view(&self) -> Rect {
        self.view.or_else(|| self.bounds()).unwrap_or(Rect::new([0.0, 0.0], [1.0, 1.0])).with_min_size(1e-3)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rgb::{ChannelDesc, DeviceInfo};

    #[test]
    fn a_piece_of_a_wider_matrix_skips_to_the_next_row_of_the_device() {
        let mut z = Zone::new("p", 0, 3, ZoneLayout::Grid { cols: 2, rows: 3, pitch_x: 1.0, pitch_y: 1.0 });
        assert_eq!((0..6).map(|i| z.pixel(i)).collect::<Vec<_>>(), vec![3, 4, 5, 6, 7, 8], "a whole matrix is contiguous");
        z.row_stride = Some(5);
        assert_eq!((0..6).map(|i| z.pixel(i)).collect::<Vec<_>>(), vec![3, 4, 8, 9, 13, 14]);
    }

    #[test]
    fn layouts_have_the_right_count_and_extent() {
        let line = ZoneLayout::Line { count: 5, length: 8.0 }.positions();
        assert_eq!((line.len(), line[0], line[4]), (5, [-4.0, 0.0], [4.0, 0.0]));
        let grid = ZoneLayout::Grid { cols: 3, rows: 2, pitch_x: 2.0, pitch_y: 3.0 }.positions();
        assert_eq!((grid[0], grid[2], grid[3]), ([-2.0, 1.5], [2.0, 1.5], [-2.0, -1.5]), "row-major, row 0 on top");
        let ring = ZoneLayout::Ring { count: 4, radius: 2.0, start_angle: 0.0, clockwise: false }.positions();
        assert!((ring[1][0]).abs() < 1e-5 && (ring[1][1] - 2.0).abs() < 1e-5);
        let cw = ZoneLayout::Ring { count: 4, radius: 2.0, start_angle: 0.0, clockwise: true }.positions();
        assert!((cw[1][1] + 2.0).abs() < 1e-5);
        let pts = ZoneLayout::Points { points: vec![[10.0, 10.0], [14.0, 12.0]] }.positions();
        assert_eq!(pts, vec![[-2.0, -1.0], [2.0, 1.0]]);
    }

    #[test]
    fn objects_and_zones_move_rotate_independently() {
        let object = Object::new("desk strip", "fx").placed(Transform::at(100.0, 0.0).rotated(90.0)).zone(
            Zone::new("a", 0, 0, ZoneLayout::Line { count: 3, length: 10.0 }).placed(Transform::at(0.0, 0.0)),
        );
        let p = Canvas::zone_world_positions(&object, &object.zones[0]);
        // a horizontal 10-unit line turned 90 degrees becomes vertical at x = 100
        assert!(p.iter().all(|q| (q[0] - 100.0).abs() < 1e-4));
        assert!((p[0][1] + 5.0).abs() < 1e-4 && (p[2][1] - 5.0).abs() < 1e-4);
    }

    #[test]
    fn view_defaults_to_the_leds_and_is_never_degenerate() {
        let mut c = Canvas::new();
        assert_eq!(c.effective_view().size(), [1.0, 1.0]);
        c.place(Object::new("lamp", "x").zone(Zone::new("p", 0, 0, ZoneLayout::Point)));
        assert!(c.effective_view().size()[0] > 0.0);
        c.place(Object::new("strip", "y").placed(Transform::at(20.0, 0.0)).zone(Zone::new("s", 0, 0, ZoneLayout::Line { count: 2, length: 10.0 })));
        let v = c.effective_view();
        assert!((v.min[0] + 0.0).abs() < 1e-4 || v.min[0] <= 15.0);
        c.view = Some(Rect::new([0.0, 0.0], [50.0, 50.0]));
        assert_eq!(c.effective_view().size(), [50.0, 50.0]);
    }

    #[test]
    fn from_device_builds_zones_for_every_shape_and_validates() {
        let caps = rgb::Capabilities::default();
        let info = DeviceInfo::new(
            "dev",
            "Desk",
            "test",
            vec![
                ChannelDesc::new("strip", Shape::strip(30)).caps(caps.clone()),
                ChannelDesc::new("panel", Shape::matrix(8, 4)).caps(caps.clone()),
                ChannelDesc::new("bulb", Shape::Single).caps(caps),
            ],
        );
        let o = Object::from_device(&info, 1.0);
        assert_eq!(o.zones.iter().map(Zone::len).collect::<Vec<_>>(), vec![30, 32, 1]);
        o.validate(&info).unwrap();
        let mut bad = o.clone();
        bad.zones[0].first = 5;
        assert!(bad.validate(&info).unwrap_err().contains("needs pixels 5..35"));
    }

    #[test]
    fn serialises() {
        let mut c = Canvas::new();
        c.place(Object::new("o", "f").placed(Transform::at(1.0, 2.0).rotated(45.0)).zone(Zone::new("z", 0, 0, ZoneLayout::Ring { count: 12, radius: 3.0, start_angle: 90.0, clockwise: true })));
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Canvas>(&json).unwrap(), c);
        assert!(serde_json::from_str::<Transform>("{}").is_ok(), "all transform fields are optional");
    }
}
