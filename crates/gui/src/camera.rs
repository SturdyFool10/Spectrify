//! The view onto the canvas: where world units land on the screen.
//!
//! World coordinates are the canvas's own (units, `y` up). Screen coordinates are pixels with `y` down, origin at the top-left of the
//! canvas area. `zoom` is pixels per world unit.

use serde::{Deserialize, Serialize};

pub const DEFAULT_MIN_ZOOM: f32 = 1.5;
pub const DEFAULT_MAX_ZOOM: f32 = 480.0;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Camera {
    /// The world point at the middle of the canvas area.
    pub center: [f32; 2],
    pub zoom: f32,
    /// The zoom range. Not saved with a workspace: it comes from the settings.
    #[serde(skip, default = "default_min_zoom")]
    pub min_zoom: f32,
    #[serde(skip, default = "default_max_zoom")]
    pub max_zoom: f32,
}

fn default_min_zoom() -> f32 {
    DEFAULT_MIN_ZOOM
}

fn default_max_zoom() -> f32 {
    DEFAULT_MAX_ZOOM
}

impl Default for Camera {
    fn default() -> Self {
        Camera { center: [0.0, 0.0], zoom: 24.0, min_zoom: DEFAULT_MIN_ZOOM, max_zoom: DEFAULT_MAX_ZOOM }
    }
}

impl Camera {
    pub fn world_to_screen(&self, p: [f32; 2], viewport: [f32; 2]) -> [f32; 2] {
        [(p[0] - self.center[0]) * self.zoom + viewport[0] * 0.5, viewport[1] * 0.5 - (p[1] - self.center[1]) * self.zoom]
    }

    pub fn screen_to_world(&self, s: [f32; 2], viewport: [f32; 2]) -> [f32; 2] {
        [(s[0] - viewport[0] * 0.5) / self.zoom + self.center[0], (viewport[1] * 0.5 - s[1]) / self.zoom + self.center[1]]
    }

    /// Dragging the canvas by `(dx, dy)` pixels: the content follows the pointer.
    pub fn pan_by_pixels(&mut self, dx: f32, dy: f32) {
        self.center[0] -= dx / self.zoom;
        self.center[1] += dy / self.zoom;
    }

    /// Zooms by `factor` keeping the world point under `cursor` where it is, so the wheel zooms toward the pointer.
    pub fn zoom_at(&mut self, cursor: [f32; 2], viewport: [f32; 2], factor: f32) {
        let anchor = self.screen_to_world(cursor, viewport);
        self.zoom = (self.zoom * factor).clamp(self.min_zoom, self.max_zoom);
        let moved = self.screen_to_world(cursor, viewport);
        self.center[0] += anchor[0] - moved[0];
        self.center[1] += anchor[1] - moved[1];
    }

    /// The world rectangle on screen: `(min, max)` with `min` the lower-left.
    pub fn visible(&self, viewport: [f32; 2]) -> ([f32; 2], [f32; 2]) {
        let a = self.screen_to_world([0.0, viewport[1]], viewport);
        let b = self.screen_to_world([viewport[0], 0.0], viewport);
        (a, b)
    }

    /// This camera, moved and zoomed to show `(min, max)` with `margin_px` to spare, no closer than `max_zoom_fit` (a tiny layout is not blown up).
    pub fn fitted(&self, min: [f32; 2], max: [f32; 2], viewport: [f32; 2], margin_px: f32, max_zoom_fit: f32) -> Camera {
        let (w, h) = ((max[0] - min[0]).max(1.0), (max[1] - min[1]).max(1.0));
        let zoom = ((viewport[0] - 2.0 * margin_px).max(10.0) / w).min((viewport[1] - 2.0 * margin_px).max(10.0) / h).clamp(self.min_zoom, max_zoom_fit.max(self.min_zoom));
        Camera { center: [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5], zoom, ..*self }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: [f32; 2] = [1200.0, 800.0];

    #[test]
    fn the_centre_of_the_canvas_is_the_camera_centre_and_y_points_up() {
        let c = Camera { center: [10.0, 5.0], zoom: 20.0, ..Camera::default() };
        assert_eq!(c.world_to_screen([10.0, 5.0], VIEW), [600.0, 400.0]);
        // one unit up is 20 px up the screen (smaller y)
        assert_eq!(c.world_to_screen([10.0, 6.0], VIEW), [600.0, 380.0]);
        assert_eq!(c.world_to_screen([11.0, 5.0], VIEW), [620.0, 400.0]);
    }

    #[test]
    fn screen_and_world_are_inverses() {
        let c = Camera { center: [-3.5, 8.25], zoom: 37.0, ..Camera::default() };
        for p in [[0.0, 0.0], [12.5, -4.0], [-100.0, 55.5]] {
            let back = c.screen_to_world(c.world_to_screen(p, VIEW), VIEW);
            assert!((back[0] - p[0]).abs() < 1e-3 && (back[1] - p[1]).abs() < 1e-3, "{p:?} -> {back:?}");
        }
    }

    #[test]
    fn panning_moves_the_content_with_the_pointer() {
        let mut c = Camera::default();
        let before = c.world_to_screen([2.0, 3.0], VIEW);
        c.pan_by_pixels(40.0, -25.0);
        let after = c.world_to_screen([2.0, 3.0], VIEW);
        assert!((after[0] - before[0] - 40.0).abs() < 1e-3 && (after[1] - before[1] + 25.0).abs() < 1e-3);
    }

    #[test]
    fn zooming_keeps_the_point_under_the_cursor_fixed_and_clamps() {
        let mut c = Camera { center: [5.0, 5.0], zoom: 30.0, ..Camera::default() };
        let cursor = [300.0, 650.0];
        let under = c.screen_to_world(cursor, VIEW);
        for f in [1.5, 0.7, 2.0] {
            c.zoom_at(cursor, VIEW, f);
            let now = c.screen_to_world(cursor, VIEW);
            assert!((now[0] - under[0]).abs() < 1e-3 && (now[1] - under[1]).abs() < 1e-3);
        }
        c.zoom_at(cursor, VIEW, 1e9);
        assert_eq!(c.zoom, c.max_zoom);
        c.zoom_at(cursor, VIEW, 1e-9);
        assert_eq!(c.zoom, c.min_zoom);
        let mut tight = Camera { min_zoom: 10.0, max_zoom: 20.0, ..Camera::default() };
        tight.zoom_at(cursor, VIEW, 100.0);
        assert_eq!(tight.zoom, 20.0, "the limits are the camera's own (from the settings)");
    }

    #[test]
    fn fit_shows_the_whole_rectangle() {
        let c = Camera::default().fitted([0.0, 0.0], [321.0, 1.0], VIEW, 40.0, 80.0);
        let (lo, hi) = c.visible(VIEW);
        assert!(lo[0] <= 0.0 && hi[0] >= 321.0, "{lo:?} {hi:?}");
        assert!((c.center[0] - 160.5).abs() < 1e-3);
        let tiny = Camera::default().fitted([0.0, 0.0], [2.0, 1.0], VIEW, 40.0, 30.0);
        assert_eq!(tiny.zoom, 30.0, "a tiny layout is not blown up past the limit");
    }
}
