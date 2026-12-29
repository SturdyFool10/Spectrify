use crate::scene::Canvas;
use rgb::{Color, Frame};
use std::collections::HashMap;

/// One contiguous run of samples that belongs to one zone.
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneRange {
    pub object: usize,
    pub zone: usize,
    pub fixture: String,
    pub channel: usize,
    /// First pixel of the fixture channel this run writes.
    pub led_start: usize,
    /// First sample of the run.
    pub sample_start: usize,
    pub len: usize,
    /// For a piece of a wider matrix: its columns and the pixels from one of its rows to the next.
    pub grid: Option<(usize, usize)>,
}

/// Per-sample context beyond position, passed to effects.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SampleInfo {
    pub object: u32,
    pub zone: u32,
    /// Index inside its zone.
    pub index: u32,
    /// LEDs in its zone.
    pub count: u32,
}

/// Everything an effect runtime needs: where to evaluate, and where results go. Built once when the canvas
/// changes, not every frame.
#[derive(Clone, Debug, PartialEq)]
pub struct SamplePlan {
    /// World position of each sample.
    pub positions: Vec<[f32; 2]>,
    /// Position normalised to the canvas view (`0..1`; outside it for LEDs beyond an explicit view).
    pub uv: Vec<[f32; 2]>,
    /// Position inside the sample's own zone (`0..1` over the zone's bounds).
    pub local: Vec<[f32; 2]>,
    pub info: Vec<SampleInfo>,
    pub ranges: Vec<ZoneRange>,
    pub view: crate::Rect,
    /// For each sample, its index in the full plan it was filtered from (the identity for a full plan). Lets results of
    /// a sub-plan be composited back into canvas-wide buffers.
    pub origin: Vec<usize>,
}

impl SamplePlan {
    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    /// A plan with only the samples whose zone satisfies `keep(object_index, zone_index)`. Used to give
    /// different zones different effects: one plan, one runtime dispatch, per effect.
    pub fn filtered(&self, mut keep: impl FnMut(usize, usize) -> bool) -> SamplePlan {
        let mut out = SamplePlan { positions: vec![], uv: vec![], local: vec![], info: vec![], ranges: vec![], view: self.view, origin: vec![] };
        for r in &self.ranges {
            if !keep(r.object, r.zone) {
                continue;
            }
            let s = r.sample_start..r.sample_start + r.len;
            out.ranges.push(ZoneRange { sample_start: out.positions.len(), ..r.clone() });
            out.positions.extend_from_slice(&self.positions[s.clone()]);
            out.uv.extend_from_slice(&self.uv[s.clone()]);
            out.local.extend_from_slice(&self.local[s.clone()]);
            out.origin.extend_from_slice(&self.origin[s.clone()]);
            out.info.extend_from_slice(&self.info[s]);
        }
        out
    }

    /// Writes per-sample colours (same order as the plan) into frames of each fixture channel, creating blank
    /// frames with `blank(fixture, channel)` the first time a channel is touched. Pixels no zone covers are left as
    /// they are.
    pub fn scatter(&self, colors: &[Color], frames: &mut HashMap<(String, usize), Frame>, mut blank: impl FnMut(&str, usize) -> Option<Frame>) {
        for r in &self.ranges {
            let key = (r.fixture.clone(), r.channel);
            if !frames.contains_key(&key) {
                let Some(f) = blank(&r.fixture, r.channel) else { continue };
                frames.insert(key.clone(), f);
            }
            let frame = frames.get_mut(&key).unwrap();
            for i in 0..r.len {
                let pixel = match r.grid {
                    Some((cols, stride)) if cols > 0 => r.led_start + (i / cols) * stride + i % cols,
                    _ => r.led_start + i,
                };
                frame.set(pixel, colors[r.sample_start + i]);
            }
        }
    }
}

impl Canvas {
    /// Flatten every enabled zone into the list of points to evaluate.
    pub fn plan(&self) -> SamplePlan {
        let view = self.effective_view();
        let mut plan = SamplePlan { positions: vec![], uv: vec![], local: vec![], info: vec![], ranges: vec![], view, origin: vec![] };
        // zones made of LEDs picked from anywhere come second: they write the same pixels as the zones those LEDs were picked from, and the later write wins
        for groups in [false, true] {
            for (oi, object) in self.objects.iter().enumerate().filter(|(_, o)| o.enabled) {
                for (zi, zone) in object.zones.iter().enumerate().filter(|(_, z)| z.enabled && !z.is_empty() && z.group.is_some() == groups) {
                    let local = zone.layout.positions();
                    let bounds = crate::Rect::from_points(local.iter().copied()).unwrap().with_min_size(1e-3);
                    let start = plan.positions.len();
                    match &zone.group {
                        None => plan.ranges.push(crate::ZoneRange { object: oi, zone: zi, fixture: object.fixture.clone(), channel: zone.channel, led_start: zone.first, sample_start: start, len: local.len(), grid: match (&zone.layout, zone.row_stride) { (crate::ZoneLayout::Grid { cols, .. }, Some(stride)) => Some((*cols, stride)), _ => None } }),
                        Some(g) => {
                            // one range for each run of consecutive pixels of one channel: a strip joined whole is one range, not hundreds
                            let mut i = 0;
                            while i < g.members.len().min(local.len()) {
                                let m = &g.members[i];
                                let mut j = i + 1;
                                while j < g.members.len().min(local.len()) && g.members[j].fixture == m.fixture && g.members[j].channel == m.channel && g.members[j].pixel == m.pixel + (j - i) {
                                    j += 1;
                                }
                                plan.ranges.push(crate::ZoneRange { object: oi, zone: zi, fixture: m.fixture.clone(), channel: m.channel, led_start: m.pixel, sample_start: start + i, len: j - i, grid: None });
                                i = j;
                            }
                        }
                    }
                    for (i, p) in local.iter().enumerate() {
                        let world = object.transform.compose_points(&zone.transform, *p);
                        plan.positions.push(world);
                        plan.uv.push(view.normalize(world));
                        plan.local.push(bounds.normalize(*p));
                        plan.origin.push(plan.positions.len() - 1);
                        plan.info.push(SampleInfo { object: oi as u32, zone: zi as u32, index: i as u32, count: local.len() as u32 });
                    }
                }
            }
        }
        plan
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;

    fn two_objects() -> Canvas {
        let mut c = Canvas::new();
        c.place(Object::new("strip", "a").zone(Zone::new("s", 0, 0, ZoneLayout::Line { count: 4, length: 3.0 })));
        c.place(Object::new("panel", "b").placed(Transform::at(10.0, 0.0)).zone(Zone::new("p", 0, 0, ZoneLayout::Grid { cols: 2, rows: 2, pitch_x: 1.0, pitch_y: 1.0 })));
        c
    }

    #[test]
    fn plan_lists_every_led_once_in_zone_order() {
        let plan = two_objects().plan();
        assert_eq!(plan.len(), 8);
        assert_eq!(plan.ranges.iter().map(|r| (r.fixture.as_str(), r.sample_start, r.len)).collect::<Vec<_>>(), vec![("a", 0, 4), ("b", 4, 4)]);
        assert_eq!(plan.info[5], SampleInfo { object: 1, zone: 0, index: 1, count: 4 });
        // uv spans 0..1 over the LED bounds (x from -1.5 to 10.5)
        assert!(plan.uv.iter().all(|u| (-1e-4..=1.0001).contains(&u[0])));
        assert!((plan.uv[0][0]).abs() < 1e-4 && (plan.uv[5][0] - 1.0).abs() < 1e-4);
        // local is 0..1 within each zone regardless of where the zone sits
        assert_eq!((plan.local[0][0], plan.local[3][0]), (0.0, 1.0));
        assert_eq!((plan.local[4], plan.local[7]), ([0.0, 1.0], [1.0, 0.0]));
    }

    #[test]
    fn a_group_of_leds_from_two_devices_writes_each_ones_own_pixels_after_the_zones_they_came_from() {
        let mut c = two_objects();
        let led = |fixture: &str, pixel: usize| LedRef { fixture: fixture.into(), channel: 0, pixel, at: [0.0, 0.0] };
        // strip `a`'s pixels 1 and 2 (consecutive), then panel `b`'s pixel 3, then strip `a`'s pixel 0
        let members = vec![led("a", 1), led("a", 2), led("b", 3), led("a", 0)];
        let group = Group { members, shape: GroupShape::Strip { spacing: 2.0 } };
        let layout = group.layout();
        assert_eq!(layout, ZoneLayout::Line { count: 4, length: 6.0 });
        let mut z = Zone::new("Loop", 0, 0, layout);
        z.group = Some(group);
        c.place(Object::new("Loop", "group:1").placed(Transform::at(0.0, 50.0)).zone(z));
        let plan = c.plan();
        assert_eq!(plan.len(), 12);
        let g: Vec<_> = plan.ranges.iter().filter(|r| r.object == 2).map(|r| (r.fixture.as_str(), r.led_start, r.sample_start, r.len)).collect();
        assert_eq!(g, vec![("a", 1, 8, 2), ("b", 3, 10, 1), ("a", 0, 11, 1)], "runs of consecutive pixels are one range each, in member order");
        assert!(plan.ranges.iter().position(|r| r.object == 2).unwrap() > plan.ranges.iter().position(|r| r.object == 1).unwrap(), "after the ordinary zones");
        assert_eq!(plan.info[9], SampleInfo { object: 2, zone: 0, index: 1, count: 4 }, "index and count are the group's own");
        // the LEDs sit where the group's layout puts them, whatever the originals did
        assert!((plan.positions[8][0] + 3.0).abs() < 1e-4 && (plan.positions[8][1] - 50.0).abs() < 1e-4);
        let mut frames = std::collections::HashMap::new();
        let colours: Vec<Color> = (0..12).map(|i| Color::new(i as f32 / 12.0, 0.0, 0.0)).collect();
        plan.scatter(&colours, &mut frames, |_, _| Some(Frame::strip(8)));
        let a = &frames[&("a".to_string(), 0)];
        assert_eq!(a[1], colours[8], "a's pixel 1 shows the group's first LED, not the strip's own value");
        assert_eq!(a[0], colours[11]);
        assert_eq!(frames[&("b".to_string(), 0)][3], colours[10]);
    }

    #[test]
    fn group_shapes_lay_the_same_members_out_differently() {
        let members: Vec<LedRef> = (0..6).map(|i| LedRef { fixture: "a".into(), channel: 0, pixel: i, at: [i as f32 * 3.0, 1.0] }).collect();
        let g = |shape| Group { members: members.clone(), shape };
        assert_eq!(g(GroupShape::Free).layout().len(), 6);
        let free = g(GroupShape::Free).layout().positions();
        assert!((free[1][0] - free[0][0] - 3.0).abs() < 1e-4, "keeps where they were");
        let m = g(GroupShape::Matrix { cols: 3, pitch_x: 1.0, pitch_y: 2.0, serpentine: false }).layout().positions();
        assert_eq!((m[0], m[2], m[3]), ([-1.0, 1.0], [1.0, 1.0], [-1.0, -1.0]), "row by row, first row on top, centred");
        let s = g(GroupShape::Matrix { cols: 3, pitch_x: 1.0, pitch_y: 2.0, serpentine: true }).layout().positions();
        assert_eq!((s[3], s[5]), ([1.0, -1.0], [-1.0, -1.0]), "every second row runs backwards");
        assert_eq!(g(GroupShape::Loop { radius: 4.0, start_degrees: 90.0, clockwise: true }).layout(), ZoneLayout::Ring { count: 6, radius: 4.0, start_angle: 90.0, clockwise: true });
        // a matrix that does not fill its last row has as many positions as members
        let odd = g(GroupShape::Matrix { cols: 4, pitch_x: 1.0, pitch_y: 1.0, serpentine: false }).layout();
        assert_eq!(odd.len(), 6);
    }

    #[test]
    fn disabled_things_are_not_sampled() {
        let mut c = two_objects();
        c.objects[1].enabled = false;
        assert_eq!(c.plan().len(), 4);
        c.objects[0].zones[0].enabled = false;
        assert!(c.plan().is_empty());
    }

    #[test]
    fn filtering_keeps_ranges_consistent_and_remembers_where_samples_came_from() {
        let full = two_objects().plan();
        assert_eq!(full.origin, (0..8).collect::<Vec<_>>());
        let plan = full.filtered(|o, _| o == 1);
        assert_eq!((plan.len(), plan.ranges[0].sample_start), (4, 0));
        assert_eq!(plan.info[0].object, 1);
        assert_eq!(plan.origin, vec![4, 5, 6, 7]);
        // filtering a filtered plan still points at the original
        assert_eq!(plan.filtered(|_, _| true).origin, vec![4, 5, 6, 7]);
    }

    #[test]
    fn a_piece_of_a_matrix_writes_its_own_rows_of_the_device() {
        let mut c = Canvas::new();
        // the right-hand column of a 3 x 2 matrix: pixels 2 and 5
        let mut z = Zone::new("right", 0, 2, ZoneLayout::Grid { cols: 1, rows: 2, pitch_x: 1.0, pitch_y: 1.0 });
        z.row_stride = Some(3);
        c.place(Object::new("m", "a").zone(z));
        let mut frames = HashMap::new();
        c.plan().scatter(&[Color::RED, Color::BLUE], &mut frames, |_, _| Some(Frame::strip(6)));
        let f = &frames[&("a".to_string(), 0)];
        assert_eq!((f[0], f[2], f[3], f[5]), (Color::BLACK, Color::RED, Color::BLACK, Color::BLUE));
    }

    #[test]
    fn scatter_writes_only_covered_pixels_at_the_zone_offset() {
        let mut c = Canvas::new();
        c.place(Object::new("half", "a").zone(Zone::new("tail", 0, 3, ZoneLayout::Line { count: 2, length: 1.0 })));
        let plan = c.plan();
        let mut frames = HashMap::new();
        plan.scatter(&[Color::RED, Color::BLUE], &mut frames, |_, _| Some(Frame::strip(6)));
        let f = &frames[&("a".to_string(), 0)];
        assert_eq!((f[2], f[3], f[4], f[5]), (Color::BLACK, Color::RED, Color::BLUE, Color::BLACK));
    }

    #[test]
    fn rotating_an_object_changes_what_an_x_gradient_sees() {
        let strip = |deg: f32| {
            let mut c = Canvas::new();
            c.place(Object::new("s", "a").placed(Transform::default().rotated(deg)).zone(Zone::new("z", 0, 0, ZoneLayout::Line { count: 3, length: 10.0 })));
            c.view = Some(Rect::new([-5.0, -5.0], [5.0, 5.0]));
            c.plan().uv.iter().map(|u| u[0]).collect::<Vec<_>>()
        };
        let flat = strip(0.0);
        let upright = strip(90.0);
        assert!(flat[0] < 0.01 && flat[2] > 0.99, "{flat:?}");
        assert!(upright.iter().all(|x| (x - 0.5).abs() < 1e-3), "a vertical strip sits at constant x: {upright:?}");
    }
}
