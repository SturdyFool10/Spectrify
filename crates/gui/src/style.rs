//! Colours and the small drawing helpers every part of the editor shares.

use sturdy::glam::Vec4;

pub type Colour = [f32; 4];

pub const fn rgb(r: u8, g: u8, b: u8) -> Colour {
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]
}

pub fn c(v: Colour) -> Vec4 {
    Vec4::from_array(v)
}

pub fn alpha(v: Colour, a: f32) -> Colour {
    [v[0], v[1], v[2], a]
}

pub fn mix(a: Colour, b: Colour, t: f32) -> Colour {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, a[3] + (b[3] - a[3]) * t]
}

#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub background: Colour,
    pub canvas: Colour,
    pub bar: Colour,
    pub panel: Colour,
    pub raised: Colour,
    pub hover: Colour,
    pub divider: Colour,
    pub text: Colour,
    pub text_muted: Colour,
    pub accent: Colour,
    pub accent_text: Colour,
    pub danger: Colour,
    pub dot: Colour,
    pub dot_major: Colour,
    pub blocks: Vec<Colour>,
    pub code: CodePalette,
}

/// What each kind of word in shader source is drawn in.
#[derive(Clone, Debug, PartialEq)]
pub struct CodePalette {
    pub comment: Colour,
    pub keyword: Colour,
    pub type_name: Colour,
    pub number: Colour,
    pub string: Colour,
    pub builtin: Colour,
    pub setting: Colour,
    pub directive: Colour,
    pub preprocessor: Colour,
}

impl Default for Palette {
    fn default() -> Self {
        crate::settings::Theme::default().palette()
    }
}

impl Palette {
    /// Each block of a split strip gets its own colour so the pieces read apart at a glance.
    pub fn block(&self, index: usize) -> Colour {
        self.blocks[index % self.blocks.len()]
    }
}
