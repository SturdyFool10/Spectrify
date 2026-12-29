//! Resampling between shapes, so a frame made for any shape can be shown on any device.

use crate::color::Color;
use crate::frame::Frame;
use crate::shape::Shape;
use serde::{Deserialize, Serialize};

/// How a frame is mapped onto a channel whose shape differs from the frame's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Fit {
    /// Scale the whole frame onto the whole channel (area average down, smooth up).
    #[default]
    Stretch,
    /// Copy pixel `i` to pixel `i`; missing pixels are black, extra ones dropped (NightDriver's `Fit::Prefix`).
    Prefix,
    /// Keep the aspect ratio, fill the channel and cut the overflow (grids only).
    Cover,
    /// Keep the aspect ratio, show everything and bar the rest with black (grids only).
    Contain,
}

impl Frame {
    /// This frame as `target`. An identical shape is a plain copy.
    pub fn resampled(&self, target: &Shape, fit: Fit) -> Frame {
        if self.shape() == target {
            return self.clone();
        }
        let mut out = Frame::new(target.clone());
        if fit == Fit::Prefix {
            out.load(self.pixels());
            return out;
        }
        if self.is_empty() || out.is_empty() {
            return out;
        }
        if matches!(self.shape(), Shape::Single) {
            out.fill(self[0]);
            return out;
        }
        if matches!(target, Shape::Single) {
            out[0] = self.average();
            return out;
        }

        // For grid -> grid with aspect-preserving fits: `region` is the part of the target that shows the source
        // (Contain: smaller than the target, black outside), `window` the part of the source that the target shows
        // (Cover: smaller than the source). Everything else uses the whole of both.
        let (mut region, mut window) = ((1.0f32, 1.0f32), (1.0f32, 1.0f32));
        if let (Shape::Matrix { width: sw, height: sh }, Shape::Matrix { width: tw, height: th }) = (self.shape(), target) {
            let (sw, sh, tw, th) = (*sw as f32, *sh as f32, *tw as f32, *th as f32);
            match fit {
                Fit::Contain => {
                    let s = (tw / sw).min(th / sh);
                    region = (sw * s / tw, sh * s / th);
                }
                Fit::Cover => {
                    let s = (tw / sw).max(th / sh);
                    window = (tw / (sw * s), th / (sh * s));
                }
                _ => {}
            }
        }
        const EDGE: f32 = 1e-4;

        for i in 0..out.len() {
            let t = target.coord(i);
            // Half-extent of the target pixel (normalised target space): its footprint for box averaging.
            let (hu, hv) = match target {
                Shape::Strip { len } => (0.5 / *len as f32, 0.5),
                Shape::Matrix { width, height } => (0.5 / *width as f32, 0.5 / *height as f32),
                _ => (0.0, 0.0),
            };
            // Position inside the region that shows the source, `0..1`.
            let (ru, rv) = ((t.u - 0.5) / region.0 + 0.5, (t.v - 0.5) / region.1 + 0.5);
            if ru < -EDGE || ru > 1.0 + EDGE || rv < -EDGE || rv > 1.0 + EDGE {
                continue; // letterbox bar: stays black
            }
            let (cu, cv) = (0.5 + (ru.clamp(0.0, 1.0) - 0.5) * window.0, 0.5 + (rv.clamp(0.0, 1.0) - 0.5) * window.1);
            out[i] = self.sample(cu, cv, hu / region.0 * window.0, hv / region.1 * window.1);
        }
        out
    }

    /// Colour at normalised `(u, v)`, averaging the source pixels under a `±hu`/`±hv` box (at least one source
    /// cell wide, which makes upscaling a bilinear read).
    fn sample(&self, u: f32, v: f32, hu: f32, hv: f32) -> Color {
        match self.shape() {
            Shape::Single => self[0],
            Shape::Points(pts) => {
                // Nearest source point.
                let mut best = (f32::MAX, 0usize);
                for (i, p) in pts.iter().enumerate() {
                    let d = (p[0] - u).powi(2) + (p[1] - v).powi(2);
                    if d < best.0 {
                        best = (d, i);
                    }
                }
                self[best.1]
            }
            Shape::Strip { len } => self.sample_grid(*len, 1, u, 0.5, hu, 0.5),
            Shape::Matrix { width, height } => self.sample_grid(*width, *height, u, v, hu, hv),
        }
    }

    fn sample_grid(&self, w: usize, h: usize, u: f32, v: f32, hu: f32, hv: f32) -> Color {
        let (cell_u, cell_v) = (1.0 / w as f32, 1.0 / h as f32);
        let (hu, hv) = (hu.max(cell_u * 0.5), if h == 1 { 0.5 } else { hv.max(cell_v * 0.5) });
        let range = |c: f32, half: f32, n: usize| {
            let lo = (((c - half) * n as f32 - 0.5).ceil().max(0.0)) as usize;
            let hi = (((c + half) * n as f32 - 0.5).floor().min(n as f32 - 1.0)).max(-1.0) as isize;
            (lo, hi)
        };
        let ((x0, x1), (y0, y1)) = (range(u, hu, w), range(v, hv, h));
        let mut sum = Color::BLACK;
        let mut count = 0.0;
        for y in y0..=(y1.max(-1) as usize).min(h - 1) {
            if y1 < 0 {
                break;
            }
            for x in x0..=(x1.max(-1) as usize).min(w - 1) {
                if x1 < 0 {
                    break;
                }
                sum = sum + self.pixels()[y * w + x];
                count += 1.0;
            }
        }
        if count > 0.0 {
            return sum * (1.0 / count);
        }
        // Narrower than a cell: bilinear between the four surrounding centres.
        let (fx, fy) = ((u * w as f32 - 0.5).clamp(0.0, w as f32 - 1.0), (v * h as f32 - 0.5).clamp(0.0, h as f32 - 1.0));
        let (x0, y0) = (fx.floor() as usize, fy.floor() as usize);
        let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let p = |x: usize, y: usize| self.pixels()[y * w + x];
        p(x0, y0).lerp(p(x1, y0), tx).lerp(p(x0, y1).lerp(p(x1, y1), tx), ty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize) -> Frame {
        let mut f = Frame::strip(n);
        for i in 0..n {
            f[i] = Color::gray(i as f32 / (n - 1) as f32);
        }
        f
    }

    #[test]
    fn same_shape_is_identity() {
        let f = ramp(8);
        assert_eq!(f.resampled(&Shape::strip(8), Fit::Stretch), f);
    }

    #[test]
    fn downscale_averages_and_keeps_order() {
        let out = ramp(100).resampled(&Shape::strip(10), Fit::Stretch);
        for i in 1..10 {
            assert!(out[i].r > out[i - 1].r);
        }
        assert!((out[0].r - 0.045).abs() < 0.02 && (out[9].r - 0.955).abs() < 0.02);
    }

    #[test]
    fn upscale_is_smooth_and_bounded() {
        let out = ramp(4).resampled(&Shape::strip(40), Fit::Stretch);
        assert!(out.pixels().windows(2).all(|w| w[1].r >= w[0].r - 1e-5));
        assert!(out[0].r >= 0.0 && out[39].r <= 1.0);
    }

    #[test]
    fn prefix_pads_with_black() {
        let mut f = Frame::strip(3);
        f.fill(Color::WHITE);
        let out = f.resampled(&Shape::strip(5), Fit::Prefix);
        assert_eq!((out[2], out[3]), (Color::WHITE, Color::BLACK));
    }

    #[test]
    fn matrix_to_strip_averages_columns() {
        let mut m = Frame::matrix(4, 2);
        m.fill_rect(0, 0, 2, 2, Color::RED);
        m.fill_rect(2, 0, 2, 2, Color::BLUE);
        let out = m.resampled(&Shape::strip(2), Fit::Stretch);
        assert_eq!((out[0], out[1]), (Color::RED, Color::BLUE));
    }

    #[test]
    fn strip_to_matrix_repeats_rows() {
        let out = ramp(4).resampled(&Shape::matrix(4, 3), Fit::Stretch);
        for y in 0..3 {
            assert!((out[(3, y)].r - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn single_averages_and_fills() {
        let mut f = Frame::strip(2);
        f[1] = Color::WHITE;
        assert_eq!(f.resampled(&Shape::Single, Fit::Stretch)[0], Color::gray(0.5));
        let mut s = Frame::single();
        s[0] = Color::RED;
        assert!(s.resampled(&Shape::strip(3), Fit::Stretch).pixels().iter().all(|c| *c == Color::RED));
    }

    #[test]
    fn contain_letterboxes() {
        let mut wide = Frame::matrix(4, 1);
        wide.fill(Color::WHITE);
        let out = wide.resampled(&Shape::matrix(4, 4), Fit::Contain);
        assert_eq!(out[(0, 0)], Color::BLACK);
        assert!(out.pixels().iter().any(|c| *c == Color::WHITE));
    }

    #[test]
    fn points_target_samples_grid_at_their_position() {
        let mut m = Frame::matrix(2, 1);
        m[0] = Color::RED;
        m[1] = Color::BLUE;
        let pts = Shape::Points(vec![[0.1, 0.5, 0.5], [0.9, 0.5, 0.5]]);
        let out = m.resampled(&pts, Fit::Stretch);
        assert_eq!((out[0], out[1]), (Color::RED, Color::BLUE));
    }
}
