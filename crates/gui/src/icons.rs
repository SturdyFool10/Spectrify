//! The window's icons: Tabler outline SVGs (MIT, `assets/icons/LICENSE-TABLER.txt`) compiled into the binary and drawn in the palette's
//! colours. The files draw with `currentColor`, which the renderer cannot resolve, so each colour and size is rasterised once on first use.

use crate::style::Colour;
use std::collections::HashMap;
use sturdy::assets::RendererTextureHandle;
use sturdy::ui::{ElementDesc, Sizing, Ui};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    /// The canvas: where devices are placed.
    Canvas,
    /// The effects studio.
    Studio,
    Settings,
    /// The marker of an effect's centre on the canvas.
    Center,
}

impl Icon {
    pub const ALL: [Icon; 4] = [Icon::Canvas, Icon::Studio, Icon::Settings, Icon::Center];

    pub const fn name(self) -> &'static str {
        match self {
            Icon::Canvas => "frame",
            Icon::Studio => "brush-paint",
            Icon::Settings => "settings",
            Icon::Center => "center",
        }
    }

    pub const fn svg(self) -> &'static str {
        match self {
            Icon::Canvas => include_str!("../assets/icons/frame.svg"),
            Icon::Studio => include_str!("../assets/icons/brush-paint.svg"),
            Icon::Settings => include_str!("../assets/icons/settings.svg"),
            Icon::Center => include_str!("../assets/icons/center.svg"),
        }
    }

    /// The SVG with `currentColor` replaced by `#rrggbb`.
    pub fn tinted(self, rgb: [u8; 3]) -> String {
        self.svg().replace("currentColor", &format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]))
    }
}

pub fn rgb_of(c: Colour) -> [u8; 3] {
    [(c[0] * 255.0).round() as u8, (c[1] * 255.0).round() as u8, (c[2] * 255.0).round() as u8]
}

/// Rasterised icons, one per icon, colour and size.
#[derive(Default)]
pub struct Icons {
    handles: HashMap<String, RendererTextureHandle>,
}

impl Icons {
    /// Draws `icon` in `colour` at `size` logical pixels. False if it could not be loaded.
    pub fn draw(&mut self, ui: &mut Ui<'_>, id: &str, icon: Icon, colour: Colour, size: f32) -> bool {
        let rgb = rgb_of(colour);
        // one raster per colour and size: an icon first drawn small would otherwise be stretched when drawn larger
        let name = format!("{}-{:02x}{:02x}{:02x}@{}", icon.name(), rgb[0], rgb[1], rgb[2], size.round() as u32);
        let handle = match self.handles.get(&name) {
            Some(h) => *h,
            // rasterised at twice the drawn size so it stays crisp on high-density screens
            None => match ui.load_svg_data(&name, icon.tinted(rgb).as_bytes(), size * 2.0) {
                Ok(h) => {
                    self.handles.insert(name, h);
                    h
                }
                Err(e) => {
                    tracing::warn!(icon = icon.name(), error = %e, "could not load an icon");
                    return false;
                }
            },
        };
        ui.svg(&ElementDesc::new().id(id.to_owned()).width(Sizing::Fixed(size)).height(Sizing::Fixed(size)), handle);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_an_svg_that_takes_its_colour_from_the_palette() {
        for i in Icon::ALL {
            let svg = i.svg();
            assert!(svg.trim_start().starts_with("<svg") && svg.contains("currentColor"), "{}", i.name());
            let t = i.tinted([1, 2, 255]);
            assert!(t.contains("#0102ff") && !t.contains("currentColor"));
        }
        assert_eq!(rgb_of([1.0, 0.5, 0.0, 1.0]), [255, 128, 0]);
        let mut names: Vec<_> = Icon::ALL.iter().map(|i| i.name()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), Icon::ALL.len());
    }
}
