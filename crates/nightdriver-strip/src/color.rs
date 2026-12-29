use core::fmt;
use core::ops::Add;

use bytemuck::{Pod, Zeroable};

/// One LED. Wire order is R,G,B: the firmware reads the packet's pixel bytes directly into its
/// pixel array, so `[Color]` is byte-identical to the wire format.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct Color {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

/// Round half away from zero for non-negative floats (what C's `lround` does), without libm.
fn round_pos(x: f32) -> u32 {
    let t = x as u32;
    if x - t as f32 >= 0.5 {
        t + 1
    } else {
        t
    }
}

fn floor(x: f32) -> f32 {
    let t = x as i32 as f32;
    if t > x {
        t - 1.0
    } else {
        t
    }
}

const fn s8(c: u8, k: u8) -> u8 {
    ((c as u32 * k as u32 + 127) / 255) as u8
}
const fn mix(a: u8, b: u8, t: u8) -> u8 {
    ((a as u32 * (255 - t as u32) + b as u32 * t as u32 + 127) / 255) as u8
}

impl Color {
    /// Black.
    pub const BLACK: Color = Color::new(0, 0, 0);
    /// White.
    pub const WHITE: Color = Color::new(255, 255, 255);
    /// Red.
    pub const RED: Color = Color::new(255, 0, 0);
    /// Green.
    pub const GREEN: Color = Color::new(0, 255, 0);
    /// Blue.
    pub const BLUE: Color = Color::new(0, 0, 255);
    /// Yellow.
    pub const YELLOW: Color = Color::new(255, 255, 0);
    /// Cyan.
    pub const CYAN: Color = Color::new(0, 255, 255);
    /// Magenta.
    pub const MAGENTA: Color = Color::new(255, 0, 255);

    /// From components.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Color { r, g, b }
    }

    /// From `0xRRGGBB` (the top byte is ignored).
    pub const fn hex(rgb: u32) -> Self {
        Color::new((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    /// From hue, saturation and value, all in `[0, 1]`; hue wraps.
    pub fn hsv(h: f32, s: f32, v: f32) -> Self {
        let h = h - floor(h);
        let f = h * 6.0;
        let i = f as i32;
        let fr = f - i as f32;
        let p = v * (1.0 - s);
        let q = v * (1.0 - s * fr);
        let t = v * (1.0 - s * (1.0 - fr));
        let (r, g, b) = match i % 6 {
            0 => (v, t, p),
            1 => (q, v, p),
            2 => (p, v, t),
            3 => (p, q, v),
            4 => (t, p, v),
            _ => (v, p, q),
        };
        let q8 = |c: f32| round_pos(c.clamp(0.0, 1.0) * 255.0) as u8;
        Color::new(q8(r), q8(g), q8(b))
    }

    /// Scale brightness by `k/255` (255 = unchanged), rounding to nearest.
    pub const fn scaled(self, k: u8) -> Self {
        Color::new(s8(self.r, k), s8(self.g, k), s8(self.b, k))
    }

    /// Linear blend toward `to`: `t = 0` gives `self`, `t = 255` gives `to`.
    pub const fn lerp(self, to: Color, t: u8) -> Self {
        Color::new(mix(self.r, to.r, t), mix(self.g, to.g, t), mix(self.b, to.b, t))
    }
}

/// Saturating add.
impl Add for Color {
    type Output = Color;
    fn add(self, o: Color) -> Color {
        Color::new(self.r.saturating_add(o.r), self.g.saturating_add(o.g), self.b.saturating_add(o.b))
    }
}

impl From<[u8; 3]> for Color {
    fn from(c: [u8; 3]) -> Self {
        Color::new(c[0], c[1], c[2])
    }
}
impl From<(u8, u8, u8)> for Color {
    fn from(c: (u8, u8, u8)) -> Self {
        Color::new(c.0, c.1, c.2)
    }
}
impl From<Color> for [u8; 3] {
    fn from(c: Color) -> Self {
        [c.r, c.g, c.b]
    }
}

/// `#rrggbb`
impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// Floating point color in `[0, 1]` for shaders that prefer it; clamped on conversion.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
pub struct Rgbf {
    /// Red.
    pub r: f32,
    /// Green.
    pub g: f32,
    /// Blue.
    pub b: f32,
}

impl Rgbf {
    /// From components.
    pub const fn new(r: f32, g: f32, b: f32) -> Self {
        Rgbf { r, g, b }
    }
}

impl From<Rgbf> for Color {
    fn from(c: Rgbf) -> Color {
        // Same arithmetic as the C++ library: clamp, scale, add 0.5, truncate.
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        Color::new(q(c.r), q(c.g), q(c.b))
    }
}
