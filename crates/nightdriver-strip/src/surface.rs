use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::ops::{Deref, DerefMut, Index, IndexMut};

use crate::color::{Color, Rgbf};
use crate::encode::{append_packet, write_header, HEADER_SIZE, MAX_PIXELS};
use crate::error::{Error, Result};
use crate::text::{self, Format, Shape, TextStyle};
use crate::types::Options;

// ---------------------------------------------------------------- Shaders

/// Per-pixel inputs to a [`frag`](Strip::frag) shader. Variables the closure captures act as
/// uniforms.
#[derive(Clone, Copy, Debug)]
pub struct Frag {
    /// Linear index into the wire buffer.
    pub index: usize,
    /// Logical x (strip: the LED index).
    pub x: usize,
    /// Logical y (strip: 0).
    pub y: usize,
    /// Surface width (strip: its length).
    pub width: usize,
    /// Surface height (strip: 1).
    pub height: usize,
    /// Normalized pixel-center x in (0, 1).
    pub u: f32,
    /// Normalized pixel-center y in (0, 1).
    pub v: f32,
    /// What is there now, like reading the framebuffer.
    pub color: Color,
}

/// What a shader may return: a [`Color`], an [`Rgbf`], `[u8; 3]`, `(u8, u8, u8)`, or an `Option`
/// of any of those where `None` means "discard" (keep the existing pixel).
pub trait ShaderOutput {
    /// The pixel to store, given the pixel that is there now.
    fn resolve(self, current: Color) -> Color;
}
impl ShaderOutput for Color {
    #[inline]
    fn resolve(self, _: Color) -> Color {
        self
    }
}
impl ShaderOutput for Rgbf {
    #[inline]
    fn resolve(self, _: Color) -> Color {
        self.into()
    }
}
impl ShaderOutput for [u8; 3] {
    #[inline]
    fn resolve(self, _: Color) -> Color {
        self.into()
    }
}
impl ShaderOutput for (u8, u8, u8) {
    #[inline]
    fn resolve(self, _: Color) -> Color {
        self.into()
    }
}
impl<T: ShaderOutput> ShaderOutput for Option<T> {
    #[inline]
    fn resolve(self, current: Color) -> Color {
        match self {
            Some(v) => v.resolve(current),
            None => current,
        }
    }
}

// ---------------------------------------------------------------- Traits

/// Anything that can be turned into a wire packet: [`Strip`], [`Matrix`] and
/// [`Shared`](crate::Shared) wrapping either. This is what [`Stream::add`](crate::Stream::add)
/// accepts.
pub trait Frame {
    #[doc(hidden)]
    fn append_to(&self, out: &mut Vec<u8>, opts: &Options, fallible: bool) -> Result<()>;
}

/// Common shape of [`Strip`] and [`Matrix`], for code that is generic over both.
pub trait Surface: Frame {
    /// Width in pixels (strip: its length).
    fn width(&self) -> usize;
    /// Height in pixels (strip: 1).
    fn height(&self) -> usize;
    /// Wire index of `(x, y)`. Callers guarantee `x < width()` and `y < height()`.
    fn index_of(&self, x: usize, y: usize) -> usize;
    /// Pixels in wire order.
    fn pixels(&self) -> &[Color];
    /// Pixels in wire order, mutable.
    fn pixels_mut(&mut self) -> &mut [Color];
}

// ---------------------------------------------------------------- Shared implementation

fn check_len(n: usize) {
    assert!(n <= MAX_PIXELS, "too many pixels for one packet ({n} > {MAX_PIXELS})");
}

fn try_pixels(n: usize) -> Result<Vec<Color>> {
    if n > MAX_PIXELS {
        return Err(Error::TooManyPixels);
    }
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::OutOfMemory)?;
    v.resize(n, Color::BLACK);
    Ok(v)
}

// Methods shared by Strip and Matrix. Inherent (not trait) methods, so they work without any
// import and take priority over the slice methods reachable through Deref.
macro_rules! surface_common {
    ($T:ident) => {
        impl $T {
            /// The pixels in wire order (also available through `Deref`).
            #[inline]
            pub fn pixels(&self) -> &[Color] {
                &self.px
            }
            /// The pixels in wire order, mutable.
            #[inline]
            pub fn pixels_mut(&mut self) -> &mut [Color] {
                &mut self.px
            }
            /// The same pixels as packed R,G,B bytes: exactly what follows the header on the wire.
            #[inline]
            pub fn bytes(&self) -> &[u8] {
                bytemuck::cast_slice(&self.px)
            }

            /// Clipped linear write: out-of-range writes are ignored (returns `false`), like a GPU
            /// scissor. Plain `surface[i] = c` panics out of range instead.
            #[inline]
            pub fn set(&mut self, i: usize, c: Color) -> bool {
                match self.px.get_mut(i) {
                    Some(p) => {
                        *p = c;
                        true
                    }
                    None => false,
                }
            }

            /// Fill every pixel.
            #[inline]
            pub fn fill(&mut self, c: Color) -> &mut Self {
                self.px.fill(c);
                self
            }
            /// Fill with black.
            #[inline]
            pub fn clear(&mut self) -> &mut Self {
                self.fill(Color::BLACK)
            }
            /// Fill `[first, first + count)`, clipped to the surface.
            pub fn fill_range(&mut self, first: usize, count: usize, c: Color) -> &mut Self {
                if first < self.px.len() {
                    let end = first.saturating_add(count).min(self.px.len());
                    self.px[first..end].fill(c);
                }
                self
            }

            /// Bulk copy from colors; surplus input is ignored and missing pixels are untouched.
            pub fn load(&mut self, src: &[Color]) -> &mut Self {
                let n = src.len().min(self.px.len());
                self.px[..n].copy_from_slice(&src[..n]);
                self
            }
            /// Bulk copy from packed R,G,B bytes (a trailing partial pixel is ignored).
            pub fn load_rgb(&mut self, rgb: &[u8]) -> &mut Self {
                let n = (rgb.len() / 3).min(self.px.len());
                bytemuck::cast_slice_mut::<Color, u8>(&mut self.px[..n]).copy_from_slice(&rgb[..n * 3]);
                self
            }
            /// Load from any iterator of color-like values (`Color`, `[u8; 3]`, `Rgbf`, ...).
            pub fn load_iter<I>(&mut self, iter: I) -> &mut Self
            where
                I: IntoIterator,
                I::Item: Into<Color>,
            {
                for (dst, c) in self.px.iter_mut().zip(iter) {
                    *dst = c.into();
                }
                self
            }

            /// Scale every pixel by `k/255`.
            pub fn brightness(&mut self, k: u8) -> &mut Self {
                for p in &mut self.px {
                    *p = p.scaled(k);
                }
                self
            }
            /// Fade toward black by `amount/255` (255 = black).
            pub fn fade(&mut self, amount: u8) -> &mut Self {
                self.brightness(255 - amount)
            }

            /// Run a fragment shader over every pixel. The closure receives a [`Frag`] and returns
            /// a [`ShaderOutput`]: a color, or an `Option` where `None` keeps the existing pixel.
            ///
            /// ```
            /// use nightdriver_strip::prelude::*;
            /// let mut s = Strip::new(8);
            /// s.frag(|f| Color::hsv(f.u, 1.0, 1.0));
            /// s.frag(|f| (f.x % 2 == 0).then_some(Color::WHITE)); // odd pixels discarded
            /// ```
            pub fn frag<R: ShaderOutput>(&mut self, mut shader: impl FnMut(&Frag) -> R) -> &mut Self {
                let (w, h) = (self.width(), self.height());
                let (iw, ih) = (1.0 / w as f32, 1.0 / h as f32);
                for y in 0..h {
                    for x in 0..w {
                        let index = self.index_of(x, y);
                        let color = self.px[index];
                        let f = Frag {
                            index,
                            x,
                            y,
                            width: w,
                            height: h,
                            u: (x as f32 + 0.5) * iw,
                            v: (y as f32 + 0.5) * ih,
                            color,
                        };
                        self.px[index] = shader(&f).resolve(color);
                    }
                }
                self
            }

            // ---- packets

            /// Size in bytes of the uncompressed packet.
            #[inline]
            pub fn packet_size(&self) -> usize {
                HEADER_SIZE + self.px.len() * 3
            }

            /// The wire bytes, ready to write to the socket as-is. `opts` is anything convertible
            /// to [`Options`]: a [`Channels`](crate::Channels), a `(Channels, Timestamp)` pair, `()`, ...
            ///
            /// ```
            /// use nightdriver_strip::prelude::*;
            /// let strip = Strip::new(4);
            /// let bytes = strip.packet(Options::new().channels(Channels::only::<1>()).compressed());
            /// assert!(bytes.len() >= 24);
            /// ```
            #[must_use]
            pub fn packet(&self, opts: impl Into<Options>) -> Vec<u8> {
                let mut out = Vec::with_capacity(self.packet_size());
                self.append_packet(&mut out, opts);
                out
            }
            /// Like [`packet`](Self::packet) but reports allocation failure as
            /// [`Error::OutOfMemory`] instead of aborting.
            pub fn try_packet(&self, opts: impl Into<Options>) -> Result<Vec<u8>> {
                let mut out = Vec::new();
                self.try_append_packet(&mut out, opts)?;
                Ok(out)
            }
            /// Append the packet to an existing buffer (e.g. to batch several frames).
            pub fn append_packet(&self, out: &mut Vec<u8>, opts: impl Into<Options>) {
                // Pixel count is a type invariant, so the only failure is OOM, which aborts here.
                let _ = self.append_to(out, &opts.into(), false);
            }
            /// Fallible [`append_packet`](Self::append_packet); `out` is unchanged on failure.
            pub fn try_append_packet(&self, out: &mut Vec<u8>, opts: impl Into<Options>) -> Result<()> {
                let keep = out.len();
                let r = self.append_to(out, &opts.into(), true);
                if r.is_err() {
                    out.truncate(keep);
                }
                r
            }
            /// Allocation-free: write the *uncompressed* packet into caller storage and return the
            /// bytes written. Only the channels and timestamp of `opts` are used.
            pub fn write_packet(&self, out: &mut [u8], opts: impl Into<Options>) -> Result<usize> {
                let need = self.packet_size();
                if out.len() < need {
                    return Err(Error::BufferTooSmall);
                }
                let (hdr, body) = out[..need].split_at_mut(HEADER_SIZE);
                write_header(hdr.try_into().expect("header slice"), self.px.len(), &opts.into());
                body.copy_from_slice(self.bytes());
                Ok(need)
            }

            // ---- text

            /// Wire-order text of the packet, laid out along this surface's runs (see
            /// [`text`](crate::text)). Uses the default style, channel 0, immediate.
            pub fn to_text(&self, format: Format) -> String {
                self.to_text_with(format, &TextStyle::default(), Options::new())
            }
            /// [`to_text`](Self::to_text) with an explicit style and packet options.
            pub fn to_text_with(&self, format: Format, style: &TextStyle, opts: impl Into<Options>) -> String {
                text::surface_text(self.bytes(), &self.shape(), self.packet_size(), format, style, &opts.into())
            }
            /// Logical x/y (or LED index) grid of pixel colors in hex.
            pub fn to_grid(&self) -> String {
                self.to_grid_with(Format::Hex, &TextStyle::default(), Options::new())
            }
            /// [`to_grid`](Self::to_grid) with a cell format (`Hex`, `HexSpaced`, `HexArray`),
            /// style and options.
            pub fn to_grid_with(&self, cell: Format, style: &TextStyle, opts: impl Into<Options>) -> String {
                text::grid(&self.shape(), self.px.len(), cell, style, &opts.into(), |i, out| {
                    text::color_cell(out, self.px[i], cell, style.upper)
                })
            }
            /// Grid of each pixel's wire index; the quickest way to check a [`Layout`].
            pub fn to_index_grid(&self) -> String {
                self.to_index_grid_with(&TextStyle::default(), Options::new())
            }
            /// [`to_index_grid`](Self::to_index_grid) with a style and options.
            pub fn to_index_grid_with(&self, style: &TextStyle, opts: impl Into<Options>) -> String {
                text::index_grid(&self.shape(), self.px.len(), style, &opts.into())
            }
        }

        impl Frame for $T {
            fn append_to(&self, out: &mut Vec<u8>, opts: &Options, fallible: bool) -> Result<()> {
                append_packet(out, self.bytes(), opts, fallible)
            }
        }

        impl Surface for $T {
            #[inline]
            fn width(&self) -> usize {
                $T::width(self)
            }
            #[inline]
            fn height(&self) -> usize {
                $T::height(self)
            }
            #[inline]
            fn index_of(&self, x: usize, y: usize) -> usize {
                $T::index_of(self, x, y)
            }
            #[inline]
            fn pixels(&self) -> &[Color] {
                &self.px
            }
            #[inline]
            fn pixels_mut(&mut self) -> &mut [Color] {
                &mut self.px
            }
        }

        /// The pixels in wire order, so all slice methods (`len`, `iter`, `chunks`...) work.
        impl Deref for $T {
            type Target = [Color];
            #[inline]
            fn deref(&self) -> &[Color] {
                &self.px
            }
        }
        impl DerefMut for $T {
            #[inline]
            fn deref_mut(&mut self) -> &mut [Color] {
                &mut self.px
            }
        }
        // Explicit linear indexing next to the (x, y) impls: with a single `Index<(usize, usize)>`
        // impl, `surface[3]` would be inferred as a tuple index instead of falling through to the
        // slice. Panics out of range (use `set` to clip).
        impl Index<usize> for $T {
            type Output = Color;
            #[inline]
            fn index(&self, i: usize) -> &Color {
                &self.px[i]
            }
        }
        impl IndexMut<usize> for $T {
            #[inline]
            fn index_mut(&mut self, i: usize) -> &mut Color {
                &mut self.px[i]
            }
        }
        impl<'a> IntoIterator for &'a $T {
            type Item = &'a Color;
            type IntoIter = core::slice::Iter<'a, Color>;
            fn into_iter(self) -> Self::IntoIter {
                self.px.iter()
            }
        }
        impl<'a> IntoIterator for &'a mut $T {
            type Item = &'a mut Color;
            type IntoIter = core::slice::IterMut<'a, Color>;
            fn into_iter(self) -> Self::IntoIter {
                self.px.iter_mut()
            }
        }
        /// The logical grid, see [`to_grid`](Self::to_grid).
        impl fmt::Display for $T {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.to_grid())
            }
        }
    };
}

// ---------------------------------------------------------------- Strip

/// A single run of LEDs.
///
/// ```
/// use nightdriver_strip::prelude::*;
/// let mut strip = Strip::new(144);
/// strip.fill(Color::BLACK).fill_range(10, 5, Color::hex(0xFF8000));
/// strip[0] = Color::RED;                     // indexing and slice methods work (Deref)
/// let bytes = strip.packet(Channels::first());
/// assert_eq!(bytes.len(), 24 + 144 * 3);
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Strip {
    px: Vec<Color>,
}

impl Strip {
    /// A black strip of `length` LEDs.
    ///
    /// # Panics
    /// If `length` exceeds [`MAX_PIXELS`]; use [`try_new`](Self::try_new) for untrusted sizes.
    pub fn new(length: usize) -> Self {
        check_len(length);
        Strip { px: alloc::vec![Color::BLACK; length] }
    }

    /// Non-panicking constructor: fails with [`Error::TooManyPixels`] or [`Error::OutOfMemory`].
    pub fn try_new(length: usize) -> Result<Self> {
        Ok(Strip { px: try_pixels(length)? })
    }

    /// Number of LEDs.
    #[inline]
    pub fn width(&self) -> usize {
        self.px.len()
    }
    /// Always 1.
    #[inline]
    pub const fn height(&self) -> usize {
        1
    }
    /// Wire index of `(x, _)`: just `x`.
    #[inline]
    pub const fn index_of(&self, x: usize, _y: usize) -> usize {
        x
    }

    /// Linear gradient from `a` (first LED) to `b` (last LED).
    pub fn gradient(&mut self, a: Color, b: Color) -> &mut Self {
        let n = self.px.len();
        self.frag(|f| a.lerp(b, if n > 1 { ((f.x * 255 + (n - 1) / 2) / (n - 1)) as u8 } else { 0 }))
    }

    /// Rotate contents by `by` LEDs toward higher indices (negative = lower).
    pub fn rotate(&mut self, by: isize) -> &mut Self {
        let n = self.px.len() as isize;
        if n > 0 {
            self.px.rotate_right(by.rem_euclid(n) as usize);
        }
        self
    }

    pub(crate) fn shape(&self) -> Shape {
        Shape::strip(self.px.len())
    }
}

surface_common!(Strip);

impl From<Vec<Color>> for Strip {
    /// # Panics
    /// If the vector is longer than [`MAX_PIXELS`].
    fn from(px: Vec<Color>) -> Self {
        check_len(px.len());
        Strip { px }
    }
}
impl From<&[Color]> for Strip {
    fn from(px: &[Color]) -> Self {
        Strip::from(px.to_vec())
    }
}
impl<const N: usize> From<[Color; N]> for Strip {
    fn from(px: [Color; N]) -> Self {
        Strip::from(px.to_vec())
    }
}
impl FromIterator<Color> for Strip {
    fn from_iter<I: IntoIterator<Item = Color>>(iter: I) -> Self {
        Strip::from(iter.into_iter().collect::<Vec<_>>())
    }
}
/// `strip[(x, 0)]`: the same spelling as a [`Matrix`], so generic code works on both.
impl Index<(usize, usize)> for Strip {
    type Output = Color;
    #[inline]
    fn index(&self, (x, y): (usize, usize)) -> &Color {
        assert!(y == 0, "a Strip has a single row");
        &self.px[x]
    }
}
impl IndexMut<(usize, usize)> for Strip {
    #[inline]
    fn index_mut(&mut self, (x, y): (usize, usize)) -> &mut Color {
        assert!(y == 0, "a Strip has a single row");
        &mut self.px[x]
    }
}

// ---------------------------------------------------------------- Matrix

/// How a matrix's pixels are numbered in a flat array.
///
/// NightDriver's *wire* format is always `RowMajor` (`index = y * width + x`), however the panel
/// is physically wired: `GFXBase::fillLeds` reads the packet as `y * width + x` and applies its own
/// serpentine mapping, and `HUB75GFX` memcpy's it into a row-major frame buffer. So send
/// `RowMajor` (the default). The other layouts describe the device's *physical* LED numbering
/// (`GFXBase::xy`: `ColumnMajor` / `ColumnSerpentine`), which is what the preview stream reports
/// (see [`PreviewFrame`](crate::PreviewFrame)).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Layout {
    /// Every column runs top to bottom (the device's physical order for non-serpentine matrices).
    ColumnMajor,
    /// Columns alternate down and up (the device's physical order for serpentine matrices).
    ColumnSerpentine,
    /// Every row runs left to right: the NightDriver wire format.
    #[default]
    RowMajor,
    /// Rows alternate right and left.
    RowSerpentine,
}

/// A `width x height` grid; `(0, 0)` is the first pixel and `x` runs along a row. The [`Layout`]
/// decides where `(x, y)` lands in the flat array; leave it at `RowMajor` for anything you send.
///
/// ```
/// use nightdriver_strip::prelude::*;
/// let mut m = Matrix::new(32, 8);               // row-major, as the device expects
/// m[(3, 4)] = Color::GREEN;                      // like C++'s m[3, 4]
/// m.frag(|f| (f.x == f.y).then(|| Rgbf::new(f.u, f.v, 1.0)));
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Matrix {
    px: Vec<Color>,
    w: usize,
    h: usize,
    layout: Layout,
}

impl Matrix {
    /// A black row-major matrix (the wire format).
    ///
    /// # Panics
    /// If `width * height` exceeds [`MAX_PIXELS`]; see [`try_with_layout`](Self::try_with_layout).
    pub fn new(width: usize, height: usize) -> Self {
        Self::with_layout(width, height, Layout::default())
    }

    /// A black matrix with an explicit layout. Panics like [`new`](Self::new).
    pub fn with_layout(width: usize, height: usize, layout: Layout) -> Self {
        let n = width.checked_mul(height).expect("matrix too large");
        check_len(n);
        Matrix { px: alloc::vec![Color::BLACK; n], w: width, h: height, layout }
    }

    /// Non-panicking constructor: fails with [`Error::TooManyPixels`] or [`Error::OutOfMemory`].
    pub fn try_with_layout(width: usize, height: usize, layout: Layout) -> Result<Self> {
        let n = width.checked_mul(height).ok_or(Error::TooManyPixels)?;
        Ok(Matrix { px: try_pixels(n)?, w: width, h: height, layout })
    }

    /// Width in pixels.
    #[inline]
    pub const fn width(&self) -> usize {
        self.w
    }
    /// Height in pixels.
    #[inline]
    pub const fn height(&self) -> usize {
        self.h
    }
    /// The wire layout.
    #[inline]
    pub const fn layout(&self) -> Layout {
        self.layout
    }

    /// Wire index of `(x, y)`. Callers guarantee `x < width()` and `y < height()`.
    #[inline]
    pub const fn index_of(&self, x: usize, y: usize) -> usize {
        match self.layout {
            Layout::ColumnMajor => x * self.h + y,
            Layout::ColumnSerpentine => x * self.h + if x & 1 == 1 { self.h - 1 - y } else { y },
            Layout::RowMajor => y * self.w + x,
            Layout::RowSerpentine => y * self.w + if y & 1 == 1 { self.w - 1 - x } else { x },
        }
    }

    /// Clipped coordinate write: returns `false` and does nothing if `(x, y)` is off the matrix.
    pub fn set_at(&mut self, x: usize, y: usize, c: Color) -> bool {
        if x >= self.w || y >= self.h {
            return false;
        }
        let i = self.index_of(x, y);
        self.px[i] = c;
        true
    }

    /// Clipped coordinate read.
    pub fn get_at(&self, x: usize, y: usize) -> Option<Color> {
        (x < self.w && y < self.h).then(|| self.px[self.index_of(x, y)])
    }

    /// Filled rectangle, clipped to the matrix.
    pub fn fill_rect(&mut self, x0: usize, y0: usize, rw: usize, rh: usize, c: Color) -> &mut Self {
        let x1 = self.w.min(x0.saturating_add(rw));
        let y1 = self.h.min(y0.saturating_add(rh));
        for y in y0..y1 {
            for x in x0..x1 {
                let i = self.index_of(x, y);
                self.px[i] = c;
            }
        }
        self
    }

    pub(crate) fn shape(&self) -> Shape {
        Shape::matrix(self.w, self.h, self.layout)
    }
}

surface_common!(Matrix);

/// `m[(x, y)]`; panics if off the matrix (use [`Matrix::get_at`] to clip instead).
impl Index<(usize, usize)> for Matrix {
    type Output = Color;
    #[inline]
    fn index(&self, (x, y): (usize, usize)) -> &Color {
        assert!(x < self.w && y < self.h, "({x}, {y}) is outside a {}x{} matrix", self.w, self.h);
        &self.px[self.index_of(x, y)]
    }
}
impl IndexMut<(usize, usize)> for Matrix {
    #[inline]
    fn index_mut(&mut self, (x, y): (usize, usize)) -> &mut Color {
        assert!(x < self.w && y < self.h, "({x}, {y}) is outside a {}x{} matrix", self.w, self.h);
        let i = self.index_of(x, y);
        &mut self.px[i]
    }
}
