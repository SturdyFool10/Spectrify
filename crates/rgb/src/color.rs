//! Colour values. Everything above the device layer works in [`Color`]: three `f32` channels in `0.0..=1.0`,
//! display-referred (no linearisation is implied; gamma is applied per device on output, see `FixtureConfig`).

use core::ops::{Add, Mul, Sub};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
}

impl Color {
    pub const BLACK: Color = Color::new(0.0, 0.0, 0.0);
    pub const WHITE: Color = Color::new(1.0, 1.0, 1.0);
    pub const RED: Color = Color::new(1.0, 0.0, 0.0);
    pub const GREEN: Color = Color::new(0.0, 1.0, 0.0);
    pub const BLUE: Color = Color::new(0.0, 0.0, 1.0);
    pub const YELLOW: Color = Color::new(1.0, 1.0, 0.0);
    pub const CYAN: Color = Color::new(0.0, 1.0, 1.0);
    pub const MAGENTA: Color = Color::new(1.0, 0.0, 1.0);

    pub const fn new(r: f32, g: f32, b: f32) -> Self {
        Color { r, g, b }
    }

    pub const fn gray(v: f32) -> Self {
        Color::new(v, v, v)
    }

    pub fn from_u8(r: u8, g: u8, b: u8) -> Self {
        Color::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
    }

    /// `0xRRGGBB`.
    pub fn hex(rgb: u32) -> Self {
        Color::from_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    /// Nearest 8-bit value of each channel (clamped).
    pub fn to_u8(self) -> [u8; 3] {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        [q(self.r), q(self.g), q(self.b)]
    }

    /// Hue in turns (`1.0` = a full circle, wraps), saturation and value in `0..=1`.
    pub fn hsv(h: f32, s: f32, v: f32) -> Self {
        let h = h.rem_euclid(1.0) * 6.0;
        let (s, v) = (s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
        let (i, f) = (h.floor() as u32 % 6, h - h.floor());
        let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
        match i {
            0 => Color::new(v, t, p),
            1 => Color::new(q, v, p),
            2 => Color::new(p, v, t),
            3 => Color::new(p, q, v),
            4 => Color::new(t, p, v),
            _ => Color::new(v, p, q),
        }
    }

    /// `(hue in turns, saturation, value)`.
    pub fn to_hsv(self) -> (f32, f32, f32) {
        let (max, min) = (self.r.max(self.g).max(self.b), self.r.min(self.g).min(self.b));
        let d = max - min;
        let h = if d <= f32::EPSILON {
            0.0
        } else if max == self.r {
            ((self.g - self.b) / d).rem_euclid(6.0)
        } else if max == self.g {
            (self.b - self.r) / d + 2.0
        } else {
            (self.r - self.g) / d + 4.0
        };
        (h / 6.0, if max <= f32::EPSILON { 0.0 } else { d / max }, max)
    }

    /// Approximate colour of a black body at `kelvin` (1000..=40000), after Tanner Helland's fit.
    pub fn from_kelvin(kelvin: f32) -> Self {
        let t = kelvin.clamp(1000.0, 40000.0) / 100.0;
        let r = if t <= 66.0 { 255.0 } else { 329.698_73 * (t - 60.0).powf(-0.133_204_76) };
        let g = if t <= 66.0 { 99.470_8 * t.ln() - 161.119_57 } else { 288.122_17 * (t - 60.0).powf(-0.075_514_85) };
        let b = if t >= 66.0 { 255.0 } else if t <= 19.0 { 0.0 } else { 138.517_73 * (t - 10.0).ln() - 305.044_8 };
        Color::new(r.clamp(0.0, 255.0) / 255.0, g.clamp(0.0, 255.0) / 255.0, b.clamp(0.0, 255.0) / 255.0)
    }

    pub fn lerp(self, to: Color, t: f32) -> Color {
        self + (to - self) * t
    }

    pub fn clamped(self) -> Color {
        Color::new(self.r.clamp(0.0, 1.0), self.g.clamp(0.0, 1.0), self.b.clamp(0.0, 1.0))
    }

    /// Rec. 709 luma.
    pub fn luma(self) -> f32 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }

    pub fn max_channel(self) -> f32 {
        self.r.max(self.g).max(self.b)
    }

    /// Per-channel product (tinting).
    pub fn tint(self, by: Color) -> Color {
        Color::new(self.r * by.r, self.g * by.g, self.b * by.b)
    }

    pub fn map(self, f: impl Fn(f32) -> f32) -> Color {
        Color::new(f(self.r), f(self.g), f(self.b))
    }

    /// Composite `src` over `self` with `mode`, at `opacity` (`0..=1`).
    pub fn blend(self, src: Color, mode: BlendMode, opacity: f32) -> Color {
        let mixed = match mode {
            BlendMode::Normal => src,
            BlendMode::Add => self + src,
            BlendMode::Multiply => self.tint(src),
            BlendMode::Screen => Color::WHITE - (Color::WHITE - self).tint(Color::WHITE - src),
            BlendMode::Max => Color::new(self.r.max(src.r), self.g.max(src.g), self.b.max(src.b)),
        };
        self.lerp(mixed.clamped(), opacity.clamp(0.0, 1.0))
    }
}

impl Add for Color {
    type Output = Color;
    fn add(self, o: Color) -> Color {
        Color::new(self.r + o.r, self.g + o.g, self.b + o.b)
    }
}
impl Sub for Color {
    type Output = Color;
    fn sub(self, o: Color) -> Color {
        Color::new(self.r - o.r, self.g - o.g, self.b - o.b)
    }
}
impl Mul<f32> for Color {
    type Output = Color;
    fn mul(self, k: f32) -> Color {
        Color::new(self.r * k, self.g * k, self.b * k)
    }
}
impl From<[u8; 3]> for Color {
    fn from(c: [u8; 3]) -> Self {
        Color::from_u8(c[0], c[1], c[2])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlendMode {
    #[default]
    Normal,
    Add,
    Multiply,
    Screen,
    Max,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_round_trip() {
        for h in [0.0, 0.1, 0.33, 0.5, 0.72, 0.99] {
            let c = Color::hsv(h, 0.8, 0.9);
            let (h2, s2, v2) = c.to_hsv();
            assert!((h - h2).abs() < 1e-4 && (s2 - 0.8).abs() < 1e-4 && (v2 - 0.9).abs() < 1e-4, "{h}");
        }
    }

    #[test]
    fn hex_and_u8() {
        assert_eq!(Color::hex(0xFF8000).to_u8(), [255, 128, 0]);
    }

    #[test]
    fn warm_is_redder_than_cool() {
        let (w, c) = (Color::from_kelvin(2700.0), Color::from_kelvin(6500.0));
        assert!(w.r > w.b && c.b > w.b);
    }

    #[test]
    fn blend_modes() {
        let a = Color::gray(0.5);
        assert_eq!(a.blend(Color::gray(0.25), BlendMode::Add, 1.0), Color::gray(0.75));
        assert_eq!(a.blend(Color::WHITE, BlendMode::Normal, 0.0), a);
    }
}
