use serde::{Deserialize, Serialize};

/// Placement in 2D: scale, then flip, then rotate, then translate (the usual order for placing a sprite).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Transform {
    pub x: f32,
    pub y: f32,
    /// Degrees, counter-clockwise.
    pub rotation: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub flip_x: bool,
    pub flip_y: bool,
}

impl Default for Transform {
    fn default() -> Self {
        Transform { x: 0.0, y: 0.0, rotation: 0.0, scale_x: 1.0, scale_y: 1.0, flip_x: false, flip_y: false }
    }
}

impl Transform {
    pub fn at(x: f32, y: f32) -> Self {
        Transform { x, y, ..Default::default() }
    }

    pub fn rotated(mut self, degrees: f32) -> Self {
        self.rotation = degrees;
        self
    }

    pub fn scaled(mut self, s: f32) -> Self {
        self.scale_x = s;
        self.scale_y = s;
        self
    }

    pub fn flipped_x(mut self) -> Self {
        self.flip_x = !self.flip_x;
        self
    }

    pub fn flipped_y(mut self) -> Self {
        self.flip_y = !self.flip_y;
        self
    }

    pub fn apply(&self, p: [f32; 2]) -> [f32; 2] {
        let sx = self.scale_x * if self.flip_x { -1.0 } else { 1.0 };
        let sy = self.scale_y * if self.flip_y { -1.0 } else { 1.0 };
        let (px, py) = (p[0] * sx, p[1] * sy);
        let (s, c) = self.rotation.to_radians().sin_cos();
        [px * c - py * s + self.x, px * s + py * c + self.y]
    }

    /// `self` applied after `inner`: `outer.then(inner)` maps a point by `inner` first. Computed as an exact
    /// matrix product, so it is only expressible as a `Transform` when the result has no shear; use
    /// [`Transform::apply`] on both for the general case (what the canvas does).
    pub fn compose_points(&self, inner: &Transform, p: [f32; 2]) -> [f32; 2] {
        self.apply(inner.apply(p))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

impl Rect {
    pub fn new(min: [f32; 2], max: [f32; 2]) -> Self {
        Rect { min, max }
    }

    pub fn from_points(points: impl IntoIterator<Item = [f32; 2]>) -> Option<Rect> {
        let mut it = points.into_iter();
        let first = it.next()?;
        Some(it.fold(Rect::new(first, first), |r, p| Rect::new([r.min[0].min(p[0]), r.min[1].min(p[1])], [r.max[0].max(p[0]), r.max[1].max(p[1])])))
    }

    pub fn size(&self) -> [f32; 2] {
        [self.max[0] - self.min[0], self.max[1] - self.min[1]]
    }

    pub fn center(&self) -> [f32; 2] {
        [(self.min[0] + self.max[0]) * 0.5, (self.min[1] + self.max[1]) * 0.5]
    }

    /// Never zero-sized, so dividing by it is safe (a single LED or a perfectly straight strip).
    pub fn with_min_size(&self, min: f32) -> Rect {
        let (c, s) = (self.center(), self.size());
        let (hx, hy) = (s[0].max(min) * 0.5, s[1].max(min) * 0.5);
        Rect::new([c[0] - hx, c[1] - hy], [c[0] + hx, c[1] + hy])
    }

    /// Position inside the rectangle as `0..1` (not clamped).
    pub fn normalize(&self, p: [f32; 2]) -> [f32; 2] {
        let s = self.size();
        [(p[0] - self.min[0]) / s[0], (p[1] - self.min[1]) / s[1]]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 2], b: [f32; 2]) -> bool {
        (a[0] - b[0]).abs() < 1e-4 && (a[1] - b[1]).abs() < 1e-4
    }

    #[test]
    fn rotate_scale_flip_translate_in_that_order() {
        assert!(close(Transform::at(10.0, 0.0).rotated(90.0).apply([1.0, 0.0]), [10.0, 1.0]));
        assert!(close(Transform::at(0.0, 0.0).scaled(2.0).apply([1.0, 1.0]), [2.0, 2.0]));
        assert!(close(Transform::default().flipped_x().apply([1.0, 2.0]), [-1.0, 2.0]));
        // scale before rotate: stretch along x, then turn: (1,0) -> (2,0) -> (0,2)
        let t = Transform { scale_x: 2.0, rotation: 90.0, ..Default::default() };
        assert!(close(t.apply([1.0, 0.0]), [0.0, 2.0]));
    }

    #[test]
    fn nested_placement() {
        let object = Transform::at(100.0, 50.0).rotated(90.0);
        let zone = Transform::at(10.0, 0.0);
        // zone point (1,0) -> (11,0) inside the object -> rotated 90deg (0,11) -> moved (100,61)
        assert!(close(object.compose_points(&zone, [1.0, 0.0]), [100.0, 61.0]));
    }

    #[test]
    fn rect_helpers() {
        let r = Rect::from_points([[0.0, 0.0], [10.0, 4.0], [5.0, 2.0]]).unwrap();
        assert_eq!((r.size(), r.center()), ([10.0, 4.0], [5.0, 2.0]));
        assert_eq!(r.normalize([5.0, 2.0]), [0.5, 0.5]);
        let degenerate = Rect::from_points([[3.0, 3.0]]).unwrap().with_min_size(1.0);
        assert_eq!(degenerate.size(), [1.0, 1.0]);
        assert!(Rect::from_points(std::iter::empty()).is_none());
    }
}
