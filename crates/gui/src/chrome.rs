//! Geometry for our own window frame, after Cryptiom's title bar.
//!
//! The window has no OS decorations. The OS still moves and resizes it (so snapping, edge cursors and compositor behaviour stay native)
//! but only where we tell it: a drag region (the title bar), holes in it for the buttons, and an invisible resize border around the edge.
//! This module computes those regions from where the bar and its buttons were laid out.

use sturdy::window::{HitTestRegions, WindowRect};

/// Sizes of the frame's parts (from the settings).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub bar_height: f32,
    pub button_width: f32,
    pub title_zone_width: f32,
    pub resize_border: u32,
}

impl Default for Metrics {
    fn default() -> Self {
        Metrics { bar_height: 36.0, button_width: 46.0, title_zone_width: 220.0, resize_border: 6 }
    }
}

impl From<&crate::settings::LayoutSettings> for Metrics {
    fn from(l: &crate::settings::LayoutSettings) -> Self {
        Metrics { bar_height: l.title_bar_height, button_width: l.window_button_width, title_zone_width: l.title_zone_width, resize_border: l.resize_border }
    }
}

pub const BAR_ID: &str = "chrome.bar";
pub const TITLE_ID: &str = "chrome.title";
pub const MINIMIZE_ID: &str = "chrome.minimize";
pub const MAXIMIZE_ID: &str = "chrome.maximize";
pub const CLOSE_ID: &str = "chrome.close";
pub const BUTTON_IDS: [&str; 3] = [MINIMIZE_ID, MAXIMIZE_ID, CLOSE_ID];
/// Everything in the bar that must stay clickable: the title (double-click maximizes) and the three buttons.
pub const CONTROL_IDS: [&str; 4] = [TITLE_ID, MINIMIZE_ID, MAXIMIZE_ID, CLOSE_ID];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    fn to_window(self) -> WindowRect {
        // Grow outwards so a fractional edge never leaves a one-pixel gap.
        let (x0, y0) = (self.x.floor(), self.y.floor());
        let (x1, y1) = ((self.x + self.w).ceil(), (self.y + self.h).ceil());
        WindowRect { x: x0 as i32, y: y0 as i32, width: (x1 - x0) as i32, height: (y1 - y0) as i32 }
    }

    fn intersect(self, o: Rect) -> Option<Rect> {
        let (x0, y0) = (self.x.max(o.x), self.y.max(o.y));
        let (x1, y1) = ((self.x + self.w).min(o.x + o.w), (self.y + self.h).min(o.y + o.h));
        (x1 > x0 && y1 > y0).then(|| Rect::new(x0, y0, x1 - x0, y1 - y0))
    }
}

/// Where the bar and its clickable parts are expected before the first layout has measured them.
pub fn default_layout(viewport_width: f32, m: &Metrics) -> (Rect, Vec<Rect>) {
    let bar = Rect::new(0.0, 0.0, viewport_width, m.bar_height);
    let n = BUTTON_IDS.len() as f32;
    let mut holes = vec![Rect::new(0.0, 0.0, m.title_zone_width.min(viewport_width), m.bar_height)];
    holes.extend((0..BUTTON_IDS.len()).map(|i| Rect::new(viewport_width - m.button_width * (n - i as f32), 0.0, m.button_width, m.bar_height)));
    (bar, holes)
}

/// The regions to give the OS. A maximized window has no resize border, and a window with no room for a bar gets no regions at all rather
/// than a drag area that covers the content.
pub fn hit_test_regions(bar: Option<Rect>, controls: &[Rect], maximized: bool, viewport: (f32, f32), m: &Metrics) -> HitTestRegions {
    let (default_bar, default_controls) = default_layout(viewport.0, m);
    let (bar, controls) = match bar {
        Some(b) => (b, controls.to_vec()),
        None => (default_bar, default_controls),
    };
    if bar.w < 1.0 || bar.h < 1.0 || viewport.0 < 1.0 {
        return HitTestRegions { enabled: false, resize_border: 0, drag: vec![], no_drag: vec![] };
    }
    HitTestRegions {
        enabled: true,
        resize_border: if maximized { 0 } else { m.resize_border },
        drag: vec![bar.to_window()],
        // Holes are clipped to the bar so a stray rectangle cannot make some other part of the window undraggable.
        no_drag: controls.iter().filter_map(|c| c.intersect(bar)).map(Rect::to_window).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rects(r: &[WindowRect]) -> Vec<(i32, i32, i32, i32)> {
        r.iter().map(|w| (w.x, w.y, w.width, w.height)).collect()
    }

    #[test]
    fn before_the_first_layout_the_defaults_cover_the_bar_and_leave_the_buttons_clickable() {
        let r = hit_test_regions(None, &[], false, (1280.0, 800.0), &Metrics::default());
        assert!(r.enabled);
        assert_eq!(rects(&r.drag), [(0, 0, 1280, 36)]);
        assert_eq!(rects(&r.no_drag), [(0, 0, 220, 36), (1280 - 138, 0, 46, 36), (1280 - 92, 0, 46, 36), (1280 - 46, 0, 46, 36)]);
        assert_eq!(r.resize_border, 6);
        // and the sizes are the metrics', not constants
        let wide = Metrics { bar_height: 50.0, button_width: 60.0, title_zone_width: 100.0, resize_border: 10 };
        let r = hit_test_regions(None, &[], false, (1000.0, 700.0), &wide);
        assert_eq!((rects(&r.drag), r.resize_border), (vec![(0, 0, 1000, 50)], 10));
        assert_eq!(rects(&r.no_drag)[0], (0, 0, 100, 50));
    }

    #[test]
    fn measured_rectangles_win_and_fractions_round_outwards() {
        let r = hit_test_regions(Some(Rect::new(0.0, 0.0, 1000.5, 36.0)), &[Rect::new(900.4, 0.5, 45.2, 35.0)], false, (1001.0, 700.0), &Metrics::default());
        assert_eq!(rects(&r.drag), [(0, 0, 1001, 36)]);
        assert_eq!(rects(&r.no_drag), [(900, 0, 46, 36)]);
    }

    #[test]
    fn a_maximized_window_has_no_resize_border_and_a_tiny_one_no_regions() {
        assert_eq!(hit_test_regions(None, &[], true, (1920.0, 1080.0), &Metrics::default()).resize_border, 0);
        assert!(!hit_test_regions(None, &[], false, (0.0, 0.0), &Metrics::default()).enabled);
    }

    #[test]
    fn holes_outside_the_bar_are_dropped_and_clipped() {
        let bar = Rect::new(0.0, 0.0, 500.0, 36.0);
        let r = hit_test_regions(Some(bar), &[Rect::new(10.0, 100.0, 40.0, 40.0), Rect::new(480.0, 20.0, 60.0, 40.0)], false, (500.0, 400.0), &Metrics::default());
        assert_eq!(rects(&r.no_drag), [(480, 20, 20, 16)]);
    }
}
