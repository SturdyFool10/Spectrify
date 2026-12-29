//! The geometry of a light source. A [`Shape`] says how many LEDs there are and where they are, nothing about how
//! they are wired or which backend drives them.

use serde::{Deserialize, Serialize};

/// How a matrix's *physical* LED chain is numbered (what a raw-pixel driver such as WS281x or Adalight must send).
/// Frames are always logical row-major; [`Layout::index`] converts to the chain order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Layout {
    #[default]
    RowMajor,
    RowSerpentine,
    ColumnMajor,
    ColumnSerpentine,
}

impl Layout {
    /// Position in the physical chain of the logical pixel `(x, y)` on a `w` x `h` grid.
    pub fn index(self, x: usize, y: usize, w: usize, h: usize) -> usize {
        match self {
            Layout::RowMajor => y * w + x,
            Layout::RowSerpentine => y * w + if y % 2 == 0 { x } else { w - 1 - x },
            Layout::ColumnMajor => x * h + y,
            Layout::ColumnSerpentine => x * h + if x % 2 == 0 { y } else { h - 1 - y },
        }
    }
}

/// Where the LEDs are.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    /// One light (a bulb, a lamp, a whole-device zone): a single colour.
    Single,
    /// `len` LEDs in a line.
    Strip { len: usize },
    /// `width` x `height` grid, logical row-major (`y * width + x`).
    Matrix { width: usize, height: usize },
    /// Arbitrary positions in the unit cube (keyboards, rings, panels, a room). Order is the device's LED order.
    Points(Vec<[f32; 3]>),
}

/// Everything a shader or effect gets to know about one pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coord {
    pub index: usize,
    /// Logical column (strip: the LED index; points: 0).
    pub x: usize,
    /// Logical row (strip/points: 0).
    pub y: usize,
    pub width: usize,
    pub height: usize,
    /// Pixel centre in `(0, 1)` along x. For points, the stored x.
    pub u: f32,
    /// Pixel centre in `(0, 1)` along y. Strips are `0.5`.
    pub v: f32,
    /// Depth for point clouds, else `0.5`.
    pub w: f32,
}

impl Shape {
    pub fn strip(len: usize) -> Self {
        Shape::Strip { len }
    }

    pub fn matrix(width: usize, height: usize) -> Self {
        Shape::Matrix { width, height }
    }

    pub fn len(&self) -> usize {
        match self {
            Shape::Single => 1,
            Shape::Strip { len } => *len,
            Shape::Matrix { width, height } => width * height,
            Shape::Points(p) => p.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn width(&self) -> usize {
        match self {
            Shape::Single => 1,
            Shape::Strip { len } => *len,
            Shape::Matrix { width, .. } => *width,
            Shape::Points(p) => p.len(),
        }
    }

    pub fn height(&self) -> usize {
        match self {
            Shape::Matrix { height, .. } => *height,
            _ => 1,
        }
    }

    pub fn is_grid(&self) -> bool {
        matches!(self, Shape::Matrix { .. })
    }

    /// Position and context of pixel `index` (`index < len()`).
    pub fn coord(&self, index: usize) -> Coord {
        let (width, height) = (self.width(), self.height());
        match self {
            Shape::Single => Coord { index, x: 0, y: 0, width, height, u: 0.5, v: 0.5, w: 0.5 },
            Shape::Strip { len } => Coord { index, x: index, y: 0, width, height, u: (index as f32 + 0.5) / *len as f32, v: 0.5, w: 0.5 },
            Shape::Matrix { width: w, height: h } => {
                let (x, y) = (index % w, index / w);
                Coord { index, x, y, width, height, u: (x as f32 + 0.5) / *w as f32, v: (y as f32 + 0.5) / *h as f32, w: 0.5 }
            }
            Shape::Points(p) => {
                let [u, v, w] = p[index];
                Coord { index, x: index, y: 0, width, height, u, v, w }
            }
        }
    }

    /// Normalised `(u, v)` of every pixel, in index order.
    pub fn positions(&self) -> Vec<[f32; 3]> {
        (0..self.len()).map(|i| { let c = self.coord(i); [c.u, c.v, c.w] }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serpentine_rows_alternate() {
        assert_eq!(Layout::RowSerpentine.index(0, 1, 4, 2), 7);
        assert_eq!(Layout::RowSerpentine.index(3, 1, 4, 2), 4);
        assert_eq!(Layout::ColumnSerpentine.index(1, 0, 2, 3), 5);
    }

    #[test]
    fn every_layout_is_a_permutation() {
        for layout in [Layout::RowMajor, Layout::RowSerpentine, Layout::ColumnMajor, Layout::ColumnSerpentine] {
            let mut seen = vec![false; 12];
            for y in 0..3 {
                for x in 0..4 {
                    seen[layout.index(x, y, 4, 3)] = true;
                }
            }
            assert!(seen.iter().all(|s| *s), "{layout:?}");
        }
    }

    #[test]
    fn coords_are_pixel_centres() {
        let c = Shape::matrix(4, 2).coord(5);
        assert_eq!((c.x, c.y), (1, 1));
        assert!((c.u - 0.375).abs() < 1e-6 && (c.v - 0.75).abs() < 1e-6);
    }
}
