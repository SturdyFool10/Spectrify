//! Turning a logical [`Frame`] into what a device channel wants: white extraction, colour temperature,
//! gamma, quantisation with temporal dithering, byte order and LED chain order.

use crate::color::Color;
use crate::format::{ColorModel, ColorOrder};
use crate::frame::Frame;
use crate::shape::{Layout, Shape};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CctPixel {
    pub kelvin: u16,
    pub level: u8,
}

/// Device-ready pixels in chain order.
#[derive(Clone, Debug, PartialEq)]
pub enum Pixels {
    Rgb(Vec<[u8; 3]>),
    Rgbw(Vec<[u8; 4]>),
    Rgbww(Vec<[u8; 5]>),
    Cct(Vec<CctPixel>),
    Mono(Vec<u8>),
}

impl Pixels {
    pub fn len(&self) -> usize {
        match self {
            Pixels::Rgb(v) => v.len(),
            Pixels::Rgbw(v) => v.len(),
            Pixels::Rgbww(v) => v.len(),
            Pixels::Cct(v) => v.len(),
            Pixels::Mono(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Flattened bytes (`Cct` is `kelvin lo, kelvin hi, level`).
    pub fn to_bytes(&self) -> Vec<u8> {
        match self {
            Pixels::Rgb(v) => v.iter().flatten().copied().collect(),
            Pixels::Rgbw(v) => v.iter().flatten().copied().collect(),
            Pixels::Rgbww(v) => v.iter().flatten().copied().collect(),
            Pixels::Cct(v) => v.iter().flat_map(|p| [p.kelvin as u8, (p.kelvin >> 8) as u8, p.level]).collect(),
            Pixels::Mono(v) => v.clone(),
        }
    }
}

/// Per-channel conversion state (the dither residuals live here, so keep one per channel).
#[derive(Clone, Debug)]
pub struct Encoder {
    pub model: ColorModel,
    pub order: ColorOrder,
    pub bit_depth: u8,
    /// Output gamma (`1.0` = none, `2.2` for typical bare LEDs).
    pub gamma: f32,
    /// Per-channel gain correcting an emitter set's tint (`WHITE` = none).
    pub white_balance: Color,
    /// Carry quantisation error to the next frame, so slow fades and dim colours keep their precision.
    pub dither: bool,
    residual: Vec<[f32; 5]>,
}

impl Encoder {
    pub fn new(model: ColorModel, order: ColorOrder, bit_depth: u8) -> Self {
        Encoder { model, order, bit_depth: bit_depth.clamp(1, 8), gamma: 1.0, white_balance: Color::WHITE, dither: false, residual: Vec::new() }
    }

    /// Chain-ordered pixels for `frame` (already resampled to the channel's shape) at `brightness` (`0..=1`).
    pub fn encode(&mut self, frame: &Frame, brightness: f32, wiring: Layout) -> Pixels {
        if self.residual.len() != frame.len() {
            self.residual = vec![[0.0; 5]; frame.len()];
        }
        let pixels = match self.model {
            ColorModel::Rgb => Pixels::Rgb(self.map(frame, brightness, |e, i, c| e.q3(i, c))),
            ColorModel::Rgbw => Pixels::Rgbw(self.map(frame, brightness, |e, i, c| {
                let w = c.r.min(c.g).min(c.b);
                let [r, g, b] = e.q3(i, Color::new(c.r - w, c.g - w, c.b - w));
                [r, g, b, e.q(i, 3, w)]
            })),
            ColorModel::Rgbww { .. } => Pixels::Rgbww(self.map(frame, brightness, |e, i, c| {
                // The white content is shared between the two emitters; red-heavy colours lean warm.
                let w = c.r.min(c.g).min(c.b);
                let warm = tilt(c);
                let [r, g, b] = e.q3(i, Color::new(c.r - w, c.g - w, c.b - w));
                [r, g, b, e.q(i, 3, w * warm), e.q(i, 4, w * (1.0 - warm))]
            })),
            ColorModel::Cct { min_k, max_k } => Pixels::Cct(self.map(frame, brightness, |e, i, c| {
                let warm = tilt(c);
                CctPixel { kelvin: (max_k as f32 + (min_k as f32 - max_k as f32) * warm).round() as u16, level: e.q(i, 0, c.max_channel()) }
            })),
            ColorModel::Mono => Pixels::Mono(self.map(frame, brightness, |e, i, c| e.q(i, 0, c.luma()))),
        };
        reorder(pixels, frame.shape(), wiring)
    }

    fn map<T>(&mut self, frame: &Frame, brightness: f32, mut f: impl FnMut(&mut Self, usize, Color) -> T) -> Vec<T> {
        let (gamma, wb, b) = (self.gamma, self.white_balance, brightness.clamp(0.0, 1.0));
        frame
            .pixels()
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let c = c.tint(wb).clamped() * b;
                let c = if (gamma - 1.0).abs() > f32::EPSILON { c.map(|v| v.powf(gamma)) } else { c };
                f(self, i, c)
            })
            .collect()
    }

    fn q3(&mut self, i: usize, c: Color) -> [u8; 3] {
        let ch = [self.q(i, 0, c.r), self.q(i, 1, c.g), self.q(i, 2, c.b)];
        self.order.apply(ch)
    }

    /// Quantise one channel value `0..=1` to a byte.
    fn q(&mut self, i: usize, ch: usize, v: f32) -> u8 {
        let levels = ((1u32 << self.bit_depth) - 1) as f32;
        let scaled = v.clamp(0.0, 1.0) * levels + if self.dither { self.residual[i][ch] } else { 0.0 };
        let step = scaled.round().clamp(0.0, levels);
        if self.dither {
            self.residual[i][ch] = scaled - step;
        }
        (step / levels * 255.0 + 0.5) as u8
    }
}

/// `0.0` = cool, `1.0` = warm, from how red-heavy a colour is.
fn tilt(c: Color) -> f32 {
    let m = c.max_channel();
    if m <= f32::EPSILON { 0.5 } else { (0.5 + (c.r - c.b) / (2.0 * m)).clamp(0.0, 1.0) }
}

/// Logical row-major order -> the device's LED chain order.
pub fn reorder(pixels: Pixels, shape: &Shape, wiring: Layout) -> Pixels {
    let Shape::Matrix { width, height } = *shape else { return pixels };
    if wiring == Layout::RowMajor {
        return pixels;
    }
    fn go<T: Copy>(v: Vec<T>, w: usize, h: usize, wiring: Layout) -> Vec<T> {
        let mut out = v.clone();
        for y in 0..h {
            for x in 0..w {
                out[wiring.index(x, y, w, h)] = v[y * w + x];
            }
        }
        out
    }
    match pixels {
        Pixels::Rgb(v) => Pixels::Rgb(go(v, width, height, wiring)),
        Pixels::Rgbw(v) => Pixels::Rgbw(go(v, width, height, wiring)),
        Pixels::Rgbww(v) => Pixels::Rgbww(go(v, width, height, wiring)),
        Pixels::Cct(v) => Pixels::Cct(go(v, width, height, wiring)),
        Pixels::Mono(v) => Pixels::Mono(go(v, width, height, wiring)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(c: Color) -> Frame {
        let mut f = Frame::single();
        f[0] = c;
        f
    }

    #[test]
    fn rgb_applies_order_and_brightness() {
        let mut e = Encoder::new(ColorModel::Rgb, ColorOrder::Grb, 8);
        let Pixels::Rgb(p) = e.encode(&one(Color::new(1.0, 0.5, 0.0)), 0.5, Layout::RowMajor) else { panic!() };
        assert_eq!(p[0], [64, 128, 0]);
    }

    #[test]
    fn rgbw_moves_the_common_part_to_white() {
        let mut e = Encoder::new(ColorModel::Rgbw, ColorOrder::Rgb, 8);
        let Pixels::Rgbw(p) = e.encode(&one(Color::new(1.0, 0.5, 0.5)), 1.0, Layout::RowMajor) else { panic!() };
        assert_eq!(p[0], [128, 0, 0, 128]);
        let Pixels::Rgbw(p) = e.encode(&one(Color::WHITE), 1.0, Layout::RowMajor) else { panic!() };
        assert_eq!(p[0], [0, 0, 0, 255]);
    }

    #[test]
    fn warm_colours_use_the_warm_emitter() {
        let mut e = Encoder::new(ColorModel::Rgbww { warm_k: 2700, cool_k: 6500 }, ColorOrder::Rgb, 8);
        let Pixels::Rgbww(p) = e.encode(&one(Color::new(1.0, 0.8, 0.6)), 1.0, Layout::RowMajor) else { panic!() };
        assert!(p[0][3] > p[0][4]);
    }

    #[test]
    fn cct_picks_kelvin_from_tint() {
        let mut e = Encoder::new(ColorModel::Cct { min_k: 2200, max_k: 6500 }, ColorOrder::Rgb, 8);
        let Pixels::Cct(p) = e.encode(&one(Color::new(1.0, 0.7, 0.3)), 1.0, Layout::RowMajor) else { panic!() };
        assert!(p[0].kelvin < 4000 && p[0].level == 255);
    }

    #[test]
    fn low_bit_depth_quantises_and_dither_preserves_the_mean() {
        let mut e = Encoder::new(ColorModel::Mono, ColorOrder::Rgb, 2);
        e.dither = true;
        let f = one(Color::gray(0.2));
        let total: u32 = (0..300).map(|_| { let Pixels::Mono(p) = e.encode(&f, 1.0, Layout::RowMajor) else { panic!() }; p[0] as u32 }).sum();
        assert!((total as f32 / 300.0 - 51.0).abs() < 3.0, "{}", total as f32 / 300.0);
    }

    #[test]
    fn serpentine_wiring_reverses_odd_rows() {
        let mut f = Frame::matrix(3, 2);
        for i in 0..6 {
            f[i] = Color::gray(i as f32 / 255.0);
        }
        let mut e = Encoder::new(ColorModel::Mono, ColorOrder::Rgb, 8);
        let Pixels::Mono(p) = e.encode(&f, 1.0, Layout::RowSerpentine) else { panic!() };
        assert_eq!(p, vec![0, 1, 2, 5, 4, 3]);
    }

    #[test]
    fn gamma_darkens_midtones() {
        let mut e = Encoder::new(ColorModel::Mono, ColorOrder::Rgb, 8);
        e.gamma = 2.2;
        let Pixels::Mono(p) = e.encode(&one(Color::gray(0.5)), 1.0, Layout::RowMajor) else { panic!() };
        assert!(p[0] < 70);
    }
}
