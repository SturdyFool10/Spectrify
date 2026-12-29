//! [`Frame`]: the pixels of one [`Shape`], in logical order. Mirrors what NightDriver's `Strip`/`Matrix` offer
//! (set, fill, fill_range, gradient, rotate, brightness, fade, fragment shaders) on every shape.

use crate::color::Color;
use crate::shape::{Coord, Shape};

/// Per-pixel inputs to [`Frame::frag`]: position info plus what is there now.
#[derive(Clone, Copy, Debug)]
pub struct Frag {
    pub at: Coord,
    pub color: Color,
}

impl core::ops::Deref for Frag {
    type Target = Coord;
    fn deref(&self) -> &Coord {
        &self.at
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    shape: Shape,
    px: Vec<Color>,
}

impl Frame {
    pub fn new(shape: Shape) -> Self {
        let n = shape.len();
        Frame { shape, px: vec![Color::BLACK; n] }
    }

    pub fn single() -> Self {
        Frame::new(Shape::Single)
    }

    pub fn strip(len: usize) -> Self {
        Frame::new(Shape::strip(len))
    }

    pub fn matrix(width: usize, height: usize) -> Self {
        Frame::new(Shape::matrix(width, height))
    }

    pub fn shape(&self) -> &Shape {
        &self.shape
    }

    pub fn len(&self) -> usize {
        self.px.len()
    }

    pub fn is_empty(&self) -> bool {
        self.px.is_empty()
    }

    pub fn pixels(&self) -> &[Color] {
        &self.px
    }

    pub fn pixels_mut(&mut self) -> &mut [Color] {
        &mut self.px
    }

    pub fn get(&self, i: usize) -> Option<Color> {
        self.px.get(i).copied()
    }

    /// `false` (and no change) when `i` is out of range, like NightDriver's `set`.
    pub fn set(&mut self, i: usize, c: Color) -> bool {
        match self.px.get_mut(i) {
            Some(p) => {
                *p = c;
                true
            }
            None => false,
        }
    }

    pub fn get_at(&self, x: usize, y: usize) -> Option<Color> {
        (x < self.shape.width() && y < self.shape.height()).then(|| self.px[y * self.shape.width() + x])
    }

    pub fn set_at(&mut self, x: usize, y: usize, c: Color) -> bool {
        if x < self.shape.width() && y < self.shape.height() {
            let w = self.shape.width();
            self.px[y * w + x] = c;
            true
        } else {
            false
        }
    }

    pub fn fill(&mut self, c: Color) -> &mut Self {
        self.px.fill(c);
        self
    }

    pub fn clear(&mut self) -> &mut Self {
        self.fill(Color::BLACK)
    }

    /// Fill `count` pixels from `first`, clipped to the frame.
    pub fn fill_range(&mut self, first: usize, count: usize, c: Color) -> &mut Self {
        let end = first.saturating_add(count).min(self.px.len());
        if first < end {
            self.px[first..end].fill(c);
        }
        self
    }

    pub fn fill_rect(&mut self, x0: usize, y0: usize, w: usize, h: usize, c: Color) -> &mut Self {
        for y in y0..(y0 + h).min(self.shape.height()) {
            for x in x0..(x0 + w).min(self.shape.width()) {
                self.set_at(x, y, c);
            }
        }
        self
    }

    /// Copy as many pixels as fit.
    pub fn load(&mut self, src: &[Color]) -> &mut Self {
        let n = src.len().min(self.px.len());
        self.px[..n].copy_from_slice(&src[..n]);
        self
    }

    /// Load packed `r, g, b` bytes.
    pub fn load_rgb8(&mut self, rgb: &[u8]) -> &mut Self {
        for (p, c) in self.px.iter_mut().zip(rgb.chunks_exact(3)) {
            *p = Color::from_u8(c[0], c[1], c[2]);
        }
        self
    }

    /// Multiply every pixel by `k`.
    pub fn brightness(&mut self, k: f32) -> &mut Self {
        for p in &mut self.px {
            *p = *p * k;
        }
        self
    }

    /// Darken by `amount` (`0` = unchanged, `1` = black): trails and fades.
    pub fn fade(&mut self, amount: f32) -> &mut Self {
        self.brightness(1.0 - amount.clamp(0.0, 1.0))
    }

    /// Linear gradient from `a` to `b` along `u`.
    pub fn gradient(&mut self, a: Color, b: Color) -> &mut Self {
        let shape = self.shape.clone();
        for (i, p) in self.px.iter_mut().enumerate() {
            *p = a.lerp(b, shape.coord(i).u);
        }
        self
    }

    /// Rotate pixels along the row (positive = towards higher x), wrapping.
    pub fn rotate(&mut self, by: isize) -> &mut Self {
        let w = self.shape.width();
        if w == 0 {
            return self;
        }
        let by = by.rem_euclid(w as isize) as usize;
        for row in self.px.chunks_mut(w) {
            row.rotate_right(by);
        }
        self
    }

    /// Fragment shader over every pixel; return `None` to keep the existing pixel (NightDriver's "discard").
    pub fn frag<R: Into<Option<Color>>>(&mut self, mut shader: impl FnMut(&Frag) -> R) -> &mut Self {
        for i in 0..self.px.len() {
            let f = Frag { at: self.shape.coord(i), color: self.px[i] };
            if let Some(c) = shader(&f).into() {
                self.px[i] = c;
            }
        }
        self
    }

    /// Composite `other` (must be the same shape, else ignored) over this frame.
    pub fn blend(&mut self, other: &Frame, mode: crate::BlendMode, opacity: f32) -> &mut Self {
        if other.shape == self.shape {
            for (d, s) in self.px.iter_mut().zip(&other.px) {
                *d = d.blend(*s, mode, opacity);
            }
        }
        self
    }

    /// Mean colour.
    pub fn average(&self) -> Color {
        if self.px.is_empty() {
            return Color::BLACK;
        }
        let sum = self.px.iter().fold(Color::BLACK, |a, p| a + *p);
        sum * (1.0 / self.px.len() as f32)
    }

    /// Packed 8-bit `r, g, b` (the NightDriver wire payload for logical row-major frames).
    pub fn to_rgb8(&self) -> Vec<u8> {
        self.px.iter().flat_map(|c| c.to_u8()).collect()
    }
}

impl core::ops::Index<usize> for Frame {
    type Output = Color;
    fn index(&self, i: usize) -> &Color {
        &self.px[i]
    }
}
impl core::ops::IndexMut<usize> for Frame {
    fn index_mut(&mut self, i: usize) -> &mut Color {
        &mut self.px[i]
    }
}
impl core::ops::Index<(usize, usize)> for Frame {
    type Output = Color;
    fn index(&self, (x, y): (usize, usize)) -> &Color {
        &self.px[y * self.shape.width() + x]
    }
}
impl core::ops::IndexMut<(usize, usize)> for Frame {
    fn index_mut(&mut self, (x, y): (usize, usize)) -> &mut Color {
        let w = self.shape.width();
        &mut self.px[y * w + x]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frag_discard_keeps_pixel() {
        let mut f = Frame::strip(4);
        f.fill(Color::RED);
        f.frag(|p| (p.x % 2 == 0).then_some(Color::BLUE));
        assert_eq!((f[0], f[1], f[2], f[3]), (Color::BLUE, Color::RED, Color::BLUE, Color::RED));
    }

    #[test]
    fn rotate_wraps_per_row() {
        let mut f = Frame::matrix(3, 2);
        for i in 0..6 {
            f[i] = Color::gray(i as f32);
        }
        f.rotate(1);
        assert_eq!(f[(0, 0)], Color::gray(2.0));
        assert_eq!(f[(0, 1)], Color::gray(5.0));
    }

    #[test]
    fn fill_range_clips() {
        let mut f = Frame::strip(5);
        f.fill_range(3, 10, Color::WHITE);
        assert_eq!(f.pixels().iter().filter(|c| **c == Color::WHITE).count(), 2);
    }
}
