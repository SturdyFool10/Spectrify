//! String serializers for packets: hex, hex array, C array, base64, hexdump, plus layouts that
//! follow a strip's or matrix's dimensions.
//!
//! Flat formats work on any bytes (see [`BytesExt`]). Passing a [`Strip`](crate::Strip) or
//! [`Matrix`](crate::Matrix) through `to_text` cuts the wire bytes along the data: the header on
//! three lines, then one line per run of the layout (a column for column-major matrices, a row
//! for row-major ones; long runs wrap), all the same width so columns line up. `to_grid` shows
//! the logical x/y picture instead, and `to_index_grid` shows each pixel's wire index.
//!
//! The output is byte-for-byte what the C++ library's `toString`/`toGrid` produce.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::color::Color;
use crate::encode::{append_packet, COMPRESSED_HEADER_SIZE, HEADER_SIZE};
use crate::surface::Layout;
use crate::types::Options;

/// Output format.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Format {
    /// Contiguous hex digits: `0300010002...`
    Hex,
    /// `03 00 01 00 ...`
    HexSpaced,
    /// `[0x03, 0x00, 0x01, ...]`
    HexArray,
    /// `const uint8_t packet[] = { ... };` (with per-line comments for surfaces)
    CArray,
    /// RFC 4648 base64 with padding.
    Base64,
    /// xxd-style: offsets, hex and ASCII, 16 bytes per line.
    HexDump,
}

/// Formatting knobs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TextStyle {
    /// `A-F` instead of `a-f`.
    pub upper: bool,
    /// Soft line limit for wrapped output; 0 = never wrap.
    pub max_width: usize,
    /// Identifier used by [`Format::CArray`].
    pub name: String,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle { upper: false, max_width: 100, name: "packet".into() }
    }
}

impl TextStyle {
    /// Upper-case hex digits.
    pub fn upper(mut self) -> Self {
        self.upper = true;
        self
    }
    /// Set the soft line width (0 = never wrap).
    pub fn max_width(mut self, w: usize) -> Self {
        self.max_width = w;
        self
    }
    /// Set the C array identifier.
    pub fn name(mut self, n: impl Into<String>) -> Self {
        self.name = n.into();
        self
    }
}

/// Serializers for any byte slice (the `Vec<u8>` from `packet()`, `Stream::bytes()`, ...).
pub trait BytesExt {
    /// Format with an explicit style.
    fn to_text_styled(&self, format: Format, style: &TextStyle) -> String;
    /// Format with the default style.
    fn to_text(&self, format: Format) -> String {
        self.to_text_styled(format, &TextStyle::default())
    }
    /// `0300010002...`
    fn to_hex(&self) -> String {
        self.to_text(Format::Hex)
    }
    /// `[0x03, 0x00, ...]`
    fn to_hex_array(&self) -> String {
        self.to_text(Format::HexArray)
    }
    /// Base64.
    fn to_base64(&self) -> String {
        self.to_text(Format::Base64)
    }
}

impl BytesExt for [u8] {
    fn to_text_styled(&self, format: Format, style: &TextStyle) -> String {
        flat(self, format, style)
    }
}

// ---------------------------------------------------------------- primitives

fn hex2(s: &mut String, v: u8, up: bool) {
    let d = if up { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    s.push(d[(v >> 4) as usize] as char);
    s.push(d[(v & 15) as usize] as char);
}

fn syntax(f: Format) -> (&'static str, &'static str) {
    match f {
        Format::HexSpaced => ("", " "),
        Format::HexArray | Format::CArray => ("0x", ", "),
        _ => ("", ""),
    }
}

/// Bytes in the format's byte syntax. `group > 0` adds an extra space after every `group` bytes in
/// spaced hex so RGB triplets are easy to pick out.
fn append_bytes(s: &mut String, p: &[u8], f: Format, up: bool, group: usize) {
    let (pre, sep) = syntax(f);
    for (i, &b) in p.iter().enumerate() {
        if i > 0 {
            s.push_str(sep);
            if group > 0 && i % group == 0 && f == Format::HexSpaced {
                s.push(' ');
            }
        }
        s.push_str(pre);
        hex2(s, b, up);
    }
}

/// Width of one pixel's text including the separator that follows it.
fn pixel_width(f: Format) -> usize {
    let (pre, sep) = syntax(f);
    3 * (pre.len() + 2) + 2 * sep.len() + sep.len() + usize::from(f == Format::HexSpaced)
}

fn base64(input: &[u8]) -> String {
    const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let v = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        s.push(TBL[(v >> 18 & 63) as usize] as char);
        s.push(TBL[(v >> 12 & 63) as usize] as char);
        s.push(if chunk.len() > 1 { TBL[(v >> 6 & 63) as usize] as char } else { '=' });
        s.push(if chunk.len() > 2 { TBL[(v & 63) as usize] as char } else { '=' });
    }
    s
}

fn hexdump(input: &[u8], up: bool) -> String {
    let mut s = String::new();
    for (row, chunk) in input.chunks(16).enumerate() {
        for b in ((row * 16) as u32).to_be_bytes() {
            hex2(&mut s, b, up);
        }
        for i in 0..16 {
            s.push_str(if i % 8 == 0 { "  " } else { " " });
            match chunk.get(i) {
                Some(&b) => hex2(&mut s, b, up),
                None => s.push_str("  "),
            }
        }
        s.push_str("  |");
        for &b in chunk {
            s.push(if (32..127).contains(&b) { b as char } else { '.' });
        }
        s.push_str("|\n");
    }
    s.pop();
    s
}

fn digits(mut v: usize) -> usize {
    let mut d = 1;
    while v >= 10 {
        v /= 10;
        d += 1;
    }
    d
}

/// One output line of wire bytes `[off, off + len)` with an optional trailing note (C comments).
struct Line {
    off: usize,
    len: usize,
    group: usize,
    note: String,
}

fn emit(b: &[u8], lines: &[Line], f: Format, st: &TextStyle) -> String {
    let mut body = Vec::with_capacity(lines.len());
    let mut widest = 0;
    for l in lines {
        let mut t = String::new();
        append_bytes(&mut t, &b[l.off..l.off + l.len], f, st.upper, l.group);
        widest = widest.max(t.len());
        body.push(t);
    }
    let n = body.len();
    let mut s = String::new();
    match f {
        Format::CArray => {
            s.push_str("const uint8_t ");
            s.push_str(&st.name);
            s.push_str("[] = {\n");
            for (i, (text, line)) in body.iter().zip(lines).enumerate() {
                s.push_str("    ");
                s.push_str(text);
                let last = i + 1 == n;
                s.push(if last { ' ' } else { ',' });
                if !line.note.is_empty() {
                    s.extend(core::iter::repeat(' ').take(widest - text.len() + 1));
                    s.push_str("// ");
                    s.push_str(&line.note);
                } else if last {
                    s.pop();
                }
                s.push('\n');
            }
            s.push_str("};");
        }
        Format::HexArray => {
            if n == 0 {
                return "[]".into();
            }
            for (i, text) in body.iter().enumerate() {
                s.push_str(if i > 0 { " " } else { "[" });
                s.push_str(text);
                s.push_str(if i + 1 < n { ",\n" } else { "]" });
            }
        }
        _ => {
            for (i, text) in body.iter().enumerate() {
                s.push_str(text);
                if i + 1 < n {
                    s.push('\n');
                }
            }
        }
    }
    s
}

fn per_line(unit: usize, st: &TextStyle, indent: usize, reserve: usize) -> usize {
    if st.max_width == 0 {
        return usize::MAX;
    }
    let avail = st.max_width.saturating_sub(indent + reserve);
    (avail / unit).max(1)
}

fn flat_lines(n: usize, k: usize) -> Vec<Line> {
    let mut v = Vec::new();
    let mut off = 0;
    while off < n {
        v.push(Line { off, len: k.min(n - off), group: 0, note: String::new() });
        off = off.saturating_add(k);
    }
    v
}

/// Flat formatting of any byte range.
fn flat(bytes: &[u8], f: Format, st: &TextStyle) -> String {
    match f {
        Format::Base64 => base64(bytes),
        Format::HexDump => hexdump(bytes, st.upper),
        Format::Hex => {
            let mut s = String::with_capacity(bytes.len() * 2);
            append_bytes(&mut s, bytes, f, st.upper, 0);
            s
        }
        _ => {
            let (pre, sep) = syntax(f);
            let unit = pre.len() + 2 + sep.len();
            emit(bytes, &flat_lines(bytes.len(), per_line(unit, st, if f == Format::CArray { 4 } else { 1 }, 0)), f, st)
        }
    }
}

// ---------------------------------------------------------------- shapes

/// Shape of the wire runs, so lines can be cut along them and labelled with coordinates.
pub(crate) struct Shape {
    w: usize,
    h: usize,
    run: usize,
    strip: bool,
    columns: bool,
    serpentine: bool,
    layout: Layout,
    title: String,
}

fn layout_name(l: Layout) -> &'static str {
    match l {
        Layout::ColumnMajor => "column-major",
        Layout::ColumnSerpentine => "column-serpentine",
        Layout::RowMajor => "row-major",
        Layout::RowSerpentine => "row-serpentine",
    }
}

impl Shape {
    pub(crate) fn strip(n: usize) -> Shape {
        Shape {
            w: n,
            h: 1,
            run: n.max(1),
            strip: true,
            columns: false,
            serpentine: false,
            layout: Layout::RowMajor,
            title: format!("Strip, {n} LEDs"),
        }
    }

    pub(crate) fn matrix(w: usize, h: usize, layout: Layout) -> Shape {
        let columns = matches!(layout, Layout::ColumnMajor | Layout::ColumnSerpentine);
        let serpentine = matches!(layout, Layout::ColumnSerpentine | Layout::RowSerpentine);
        Shape {
            w,
            h,
            run: (if columns { h } else { w }).max(1),
            strip: false,
            columns,
            serpentine,
            layout,
            title: format!("Matrix, {w}x{h}, {}", layout_name(layout)),
        }
    }

    fn index(&self, x: usize, y: usize) -> usize {
        match self.layout {
            Layout::ColumnMajor => x * self.h + y,
            Layout::ColumnSerpentine => x * self.h + if x & 1 == 1 { self.h - 1 - y } else { y },
            Layout::RowMajor => y * self.w + x,
            Layout::RowSerpentine => y * self.w + if y & 1 == 1 { self.w - 1 - x } else { x },
        }
    }

    /// "x=1 y=3..0 (up)" for wire pixels `[first, first + n)`.
    fn run_note(&self, first: usize, n: usize) -> String {
        let range = |a: usize, b: usize| if a == b { a.to_string() } else { format!("{a}..{b}") };
        if self.strip {
            return format!("led {}", range(first, first + n - 1));
        }
        let r = first / self.run;
        let a = first % self.run;
        let b = a + n - 1;
        let rev = self.serpentine && r & 1 == 1;
        let (p0, p1) = if rev { (self.run - 1 - a, self.run - 1 - b) } else { (a, b) };
        let tail = if rev && p0 != p1 {
            if self.columns {
                " (up)"
            } else {
                " (left)"
            }
        } else {
            ""
        };
        if self.columns {
            format!("x={r} y={}{tail}", range(p0, p1))
        } else {
            format!("y={r} x={}{tail}", range(p0, p1))
        }
    }
}

fn describe(o: &Options, pixels: usize) -> String {
    let mut s = format!("command=3 (PIXELDATA64) channels={} pixels={pixels} at=", o.channels);
    if o.at.seconds == 0 && o.at.micros == 0 {
        s.push_str("immediate");
    } else {
        s.push_str(&format!("{}.{:06}", o.at.seconds, o.at.micros));
    }
    s
}

// ---------------------------------------------------------------- surface text

pub(crate) fn surface_text(rgb: &[u8], sh: &Shape, raw_size: usize, f: Format, st: &TextStyle, o: &Options) -> String {
    let mut bytes = Vec::with_capacity(raw_size);
    let _ = append_packet(&mut bytes, rgb, o, false);
    if matches!(f, Format::Hex | Format::Base64 | Format::HexDump) {
        return flat(&bytes, f, st);
    }

    let arrays = f == Format::CArray;
    let note = |s: &str| if arrays { s.to_string() } else { String::new() };
    let mut lines = Vec::new();
    if bytes.len() != raw_size {
        // Compressed: the zlib envelope has no dimensions.
        lines.push(Line {
            off: 0,
            len: COMPRESSED_HEADER_SIZE,
            group: 0,
            note: note("DAVE envelope: magic, compressed size, expanded size, reserved"),
        });
        let (pre, sep) = syntax(f);
        let k = per_line(pre.len() + 2 + sep.len(), st, 4, if arrays { 16 } else { 0 });
        for mut l in flat_lines(bytes.len() - COMPRESSED_HEADER_SIZE, k) {
            l.off += COMPRESSED_HEADER_SIZE;
            l.note = note("zlib");
            lines.push(l);
        }
        return emit(&bytes, &lines, f, st);
    }

    const NOTES: [&str; 3] = ["command, channels, pixel count", "seconds", "micros"];
    for (i, n) in NOTES.iter().enumerate() {
        lines.push(Line { off: i * 8, len: 8, group: 0, note: note(n) });
    }
    let pixels = rgb.len() / 3;
    let reserve = if arrays { 20 + 2 * digits(sh.w.max(sh.h)) } else { 0 };
    let k = sh.run.min(per_line(pixel_width(f), st, 4, reserve));
    let mut first = 0;
    while first < pixels {
        let n = k.min(sh.run - first % sh.run); // never cross a run boundary
        lines.push(Line { off: HEADER_SIZE + first * 3, len: n * 3, group: 3, note: if arrays { sh.run_note(first, n) } else { String::new() } });
        first += n;
    }
    emit(&bytes, &lines, f, st)
}

// ---------------------------------------------------------------- grids

/// Appends one pixel's cell text (6, 8 or 14 characters depending on the format).
pub(crate) fn color_cell(out: &mut String, c: Color, cell: Format, up: bool) {
    let cf = if matches!(cell, Format::HexSpaced | Format::HexArray) { cell } else { Format::Hex };
    for (j, v) in [c.r, c.g, c.b].into_iter().enumerate() {
        if j > 0 {
            out.push_str(match cf {
                Format::HexSpaced => " ",
                Format::HexArray => ",",
                _ => "",
            });
        }
        if cf == Format::HexArray {
            out.push_str("0x");
        }
        hex2(out, v, up);
    }
}

#[allow(clippy::too_many_arguments)]
/// Generic aligned grid. `cell(r, c, out)` appends exactly `cw` characters or returns false for a
/// blank cell. Columns beyond the width limit continue in further bands.
fn render_grid(
    title: String,
    corner: &str,
    row_labels: &[String],
    cols: usize,
    cw: usize,
    max_width: usize,
    strip_labels: bool,
    mut cell: impl FnMut(usize, usize, &mut String) -> bool,
) -> String {
    let label_w = row_labels.iter().map(|l| l.len()).fold(corner.len(), usize::max);
    let prefix = label_w + 3;
    let gap = 2;
    let per_band = if max_width == 0 {
        cols
    } else {
        (if max_width > prefix { (max_width - prefix + gap) / (cw + gap) } else { 1 }).max(1)
    };
    let pad = |s: &mut String, n: usize| s.extend(core::iter::repeat(' ').take(n));

    let mut s = title;
    let mut c0 = 0;
    while c0 < cols {
        let c1 = cols.min(c0 + per_band);
        s.push('\n');
        if c0 > 0 {
            s.push('\n');
        }
        s.push_str(corner);
        pad(&mut s, label_w - corner.len() + 3);
        for c in c0..c1 {
            let h = format!("{}{c}", if strip_labels { "+" } else { "" });
            s.push_str(&h);
            pad(&mut s, cw.saturating_sub(h.len()));
            if c + 1 < c1 {
                pad(&mut s, gap);
            }
        }
        for (r, label) in row_labels.iter().enumerate() {
            s.push('\n');
            pad(&mut s, label_w - label.len());
            s.push_str(label);
            s.push_str(" | ");
            for c in c0..c1 {
                if !cell(r, c, &mut s) {
                    pad(&mut s, cw);
                }
                if c + 1 < c1 {
                    pad(&mut s, gap);
                }
            }
        }
        c0 += per_band;
    }
    // Blank trailing cells leave trailing spaces; trim them line by line.
    s.split('\n').map(|l| l.trim_end_matches(' ')).collect::<Vec<_>>().join("\n")
}

fn grid_impl(sh: &Shape, pixels: usize, cw: usize, st: &TextStyle, o: &Options, mut text: impl FnMut(usize, &mut String)) -> String {
    let title = format!("{}  [{}]", sh.title, describe(o, pixels));
    if sh.strip {
        // 1-D: wrap into rows of k cells, labelled with the first LED index of each row.
        let n = pixels;
        let label_digits = digits(n.saturating_sub(1));
        let k = if st.max_width == 0 {
            n.max(1)
        } else {
            (if st.max_width > label_digits + 6 { (st.max_width - label_digits - 6 + 2) / (cw + 2) } else { 1 }).max(1)
        };
        let labels: Vec<String> = (0..n.div_ceil(k)).map(|r| format!("{:>w$}", r * k, w = label_digits)).collect();
        return render_grid(title, "led", &labels, k.min(n.max(1)), cw, 0, true, |r, c, out| {
            let i = r * k + c;
            i < n && {
                text(i, out);
                true
            }
        });
    }
    let yd = digits(sh.h.saturating_sub(1));
    let labels: Vec<String> = (0..sh.h).map(|y| format!("y={:>w$}", y, w = yd)).collect();
    render_grid(title, "x:", &labels, sh.w, cw, st.max_width, false, |y, x, out| {
        text(sh.index(x, y), out);
        true
    })
}

pub(crate) fn grid(sh: &Shape, pixels: usize, cell: Format, st: &TextStyle, o: &Options, text: impl FnMut(usize, &mut String)) -> String {
    let cw = match cell {
        Format::HexSpaced => 8,
        Format::HexArray => 14,
        _ => 6,
    };
    grid_impl(sh, pixels, cw, st, o, text)
}

pub(crate) fn index_grid(sh: &Shape, pixels: usize, st: &TextStyle, o: &Options) -> String {
    let cw = digits(pixels.saturating_sub(1));
    grid_impl(sh, pixels, cw, st, o, |i, out| out.push_str(&format!("{i:>cw$}")))
}
