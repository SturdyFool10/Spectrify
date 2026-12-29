//! The bar of screens down the left, and the content area it frames. The rail and the title bar share a colour and the content area has a rounded
//! top left corner, so where they meet the dark bars curve smoothly round the content like a single L-shaped frame.

use crate::app::Gui;
use crate::icons::Icon;
use crate::style::c;
use crate::widgets::*;
use sturdy::ui::{AlignX, AlignY, ChildAlignment, Clip, CornerRadius, Cursor, Direction, ElementDesc, Padding, Sizing, Ui};

/// The screens of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Screen {
    /// Devices on the dot grid, and the layers over them.
    #[default]
    Canvas,
    /// Browsing, trying and writing effects.
    Studio,
    Settings,
}

impl Screen {
    pub const ALL: [Screen; 3] = [Screen::Canvas, Screen::Studio, Screen::Settings];

    pub fn name(self) -> &'static str {
        match self {
            Screen::Canvas => "Canvas",
            Screen::Studio => "Effects studio",
            Screen::Settings => "Settings",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Screen::Canvas => Icon::Canvas,
            Screen::Studio => Icon::Studio,
            Screen::Settings => Icon::Settings,
        }
    }

    /// The name `SPECTRIFY_GUI_SCREEN` takes, for opening on a screen (screenshots, tests of the window).
    pub fn from_name(s: &str) -> Option<Screen> {
        Screen::ALL.into_iter().find(|x| x.name().to_lowercase().starts_with(&s.to_lowercase()) || x.icon().name() == s.to_lowercase())
    }
}

impl Gui {
    /// The rail: the canvas and the studio at the top, settings at the bottom.
    pub(crate) fn rail(&mut self, ui: &mut Ui<'_>) {
        let p = self.pal.clone();
        let _rail = ui.element(&ElementDesc::new().id("rail".into()).width(Sizing::Fixed(self.settings.layout.rail_width)).height(Sizing::Grow).direction(Direction::TopToBottom).padding(Padding::symmetric(0, 10)).child_gap(8).align(ChildAlignment::new(AlignX::Center, AlignY::Top)));
        for screen in [Screen::Canvas, Screen::Studio] {
            self.rail_button(ui, screen);
        }
        spacer_v(ui);
        self.rail_button(ui, Screen::Settings);
    }

    fn rail_button(&mut self, ui: &mut Ui<'_>, screen: Screen) {
        let p = self.pal.clone();
        let id = format!("rail.{}", screen.icon().name());
        let (selected, hot) = (self.screen == screen, ui.hovered(&id));
        let side = self.settings.layout.rail_button;
        let (bg, fg) = if selected { (p.accent, p.accent_text) } else if hot { (p.hover, p.text) } else { (p.raised, p.text_muted) };
        // a circle at rest that squares off as it is hovered or selected, easing between the two
        let radius = ui.tween(&format!("{id}.corner"), if selected || hot { side * 0.32 } else { side * 0.5 }, 0.16, sturdy::widgets::Easing::CubicInOut);
        {
            let _b = ui.element(&ElementDesc::new().id(id.clone()).width(Sizing::Fixed(side)).height(Sizing::Fixed(side)).background(c(bg)).corner_radius(CornerRadius::all(radius)).align(ChildAlignment::center()).cursor(Cursor::Pointer));
            if !self.icons.draw(ui, &format!("{id}.icon"), screen.icon(), fg, side * 0.55) {
                label(ui, &screen.name()[..1], 14, fg);
            }
        }
        if ui.clicked(&id) {
            self.screen = screen;
            self.menu = crate::app::Menu::None;
            self.picker = None;
        }
    }

    /// The area right of the rail: its top left corner is round, and what is inside is clipped to it.
    pub(crate) fn content_frame<'a>(&self) -> ElementDesc {
        let p = &self.pal;
        let r = self.settings.layout.corner_radius;
        ElementDesc::new().id("content".into()).width(Sizing::Grow).height(Sizing::Grow).direction(Direction::TopToBottom).background(c(p.canvas)).corner_radius(CornerRadius { top_left: r, top_right: 0.0, bottom_left: 0.0, bottom_right: 0.0 }).clip(Clip::both())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screens_are_found_by_the_start_of_their_name_or_their_icon() {
        assert_eq!(Screen::from_name("canvas"), Some(Screen::Canvas));
        assert_eq!(Screen::from_name("Effects"), Some(Screen::Studio));
        assert_eq!(Screen::from_name("studio"), None, "the name starts with Effects");
        assert_eq!(Screen::from_name("brush-paint"), Some(Screen::Studio));
        assert_eq!(Screen::from_name("set"), Some(Screen::Settings));
        assert_eq!(Screen::from_name("nope"), None);
    }
}
