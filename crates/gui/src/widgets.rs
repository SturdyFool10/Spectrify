//! Small widgets shared by the window's parts. Each takes the palette it draws with.

use crate::style::{c, Colour, Palette};
use sturdy::glam::Vec2;
use sturdy::ui::{AlignX, AlignY, AttachPoint, Border, ChildAlignment, CornerRadius, Cursor, Direction, ElementDesc, FillQuad, FloatTarget, Floating, Padding, Sizing, StrokeStyle, TextStyle, Ui};

pub fn text_style(col: Colour, size: u16) -> TextStyle {
    TextStyle { color: c(col), font_size: size, ..TextStyle::default() }
}

pub fn label(ui: &mut Ui<'_>, s: &str, size: u16, col: Colour) {
    ui.text(s, &text_style(col, size));
}

pub fn button(ui: &mut Ui<'_>, p: &Palette, id: &str, text: &str, active: bool) -> bool {
    let hot = ui.hovered(id);
    let (bg, fg) = if active { (p.accent, p.accent_text) } else if hot { (p.hover, p.text) } else { (p.raised, p.text) };
    {
        let _b = ui.element(&ElementDesc::new().id(id.to_owned()).width(Sizing::Fit).height(Sizing::Fixed(28.0)).padding(Padding::symmetric(12, 0)).background(c(bg)).corner_radius(CornerRadius::all(6.0)).align(ChildAlignment::center()).cursor(Cursor::Pointer));
        label(ui, text, 13, fg);
    }
    ui.clicked(id)
}

pub fn small_button(ui: &mut Ui<'_>, p: &Palette, id: &str, text: &str) -> bool {
    let hot = ui.hovered(id);
    {
        let _b = ui.element(&ElementDesc::new().id(id.to_owned()).width(Sizing::Fixed(26.0)).height(Sizing::Fixed(24.0)).background(c(if hot { p.hover } else { p.raised })).corner_radius(CornerRadius::all(5.0)).align(ChildAlignment::center()).cursor(Cursor::Pointer));
        label(ui, text, 13, p.text);
    }
    ui.clicked(id)
}

pub fn menu_row(ui: &mut Ui<'_>, p: &Palette, id: &str, text: &str, chevron: bool, enabled: bool) -> bool {
    let hot = ui.hovered(id) && enabled;
    {
        let _r = ui.element(&ElementDesc::new().id(id.to_owned()).width(Sizing::Grow).height(Sizing::Fixed(30.0)).padding(Padding::symmetric(12, 0)).direction(Direction::LeftToRight).background(c(if hot { p.hover } else { [0.0; 4] })).corner_radius(CornerRadius::all(5.0)).align(ChildAlignment::new(AlignX::Left, AlignY::Center)).cursor(if enabled { Cursor::Pointer } else { Cursor::Default }));
        label(ui, text, 13, if enabled { p.text } else { p.text_muted });
        if chevron {
            spacer(ui);
            label(ui, ">", 13, p.text_muted);
        }
    }
    enabled && ui.clicked(id)
}

/// A row of widgets, left to right and centred vertically.
pub fn row(id: String) -> ElementDesc {
    ElementDesc::new().id(id).width(Sizing::Grow).height(Sizing::Fit).direction(Direction::LeftToRight).child_gap(4).align(ChildAlignment::new(AlignX::Left, AlignY::Center))
}

/// Pushes what follows to the far end of the row. Closed at once: an element stays open while its scope is alive, so a spacer held in a
/// variable would swallow the widgets after it.
pub fn spacer(ui: &mut Ui<'_>) {
    let _s = ui.element(&ElementDesc::new().width(Sizing::Grow).height(Sizing::Fixed(1.0)));
}

pub fn divider(ui: &mut Ui<'_>, p: &Palette) {
    let _d = ui.element(&ElementDesc::new().width(Sizing::Fixed(1.0)).height(Sizing::Fixed(20.0)).background(c(p.divider)));
}

/// A dropdown under `target` (or a flyout beside it).
pub fn popup(p: &Palette, id: &str, target: FloatTarget, below: bool, width: f32) -> ElementDesc {
    let mut f = Floating::new(target);
    f.z_index = 900;
    if !below {
        f.element_attach_point = AttachPoint::LeftTop;
        f.parent_attach_point = AttachPoint::RightTop;
        f.offset = Vec2::new(4.0, -6.0);
    } else {
        f.offset = Vec2::new(0.0, 4.0);
    }
    ElementDesc::new().id(id.to_owned()).width(Sizing::Fixed(width)).height(Sizing::Fit).direction(Direction::TopToBottom).padding(Padding::all(6)).child_gap(2).background(c(p.panel)).corner_radius(CornerRadius::all(8.0)).border(Border::all(c(p.divider), 1)).floating(Some(f))
}

/// A full-size transparent layer stacked over its parent, for one kind of drawing.
pub fn layer(id: &str, z: i16, viewport: [f32; 2]) -> ElementDesc {
    let mut f = Floating::new(FloatTarget::Parent);
    f.z_index = z;
    f.capture_pointer = false;
    // the default floats below the target (a dropdown under its button); a layer sits exactly on it
    f.element_attach_point = AttachPoint::LeftTop;
    f.parent_attach_point = AttachPoint::LeftTop;
    ElementDesc::new().id(id.to_owned()).width(Sizing::Fixed(viewport[0])).height(Sizing::Fixed(viewport[1])).floating(Some(f))
}

/// A square (or a dot, when `round`) about `centre`. Its size and corner are whole pixels: a dot that starts part-way into a pixel is blurred
/// unevenly, so a row of equal LEDs would look like a row of different ones.
pub fn quad(centre: [f32; 2], size: f32, col: Colour, round: bool) -> FillQuad {
    let size = size.round().max(1.0);
    let corner = |v: f32| (v - size * 0.5).round();
    FillQuad { position: Vec2::new(corner(centre[0]), corner(centre[1])), size: Vec2::splat(size), color: c(col), corner_radius: CornerRadius::all(if round { size * 0.5 } else { 0.0 }) }
}

pub fn line(width: f32, col: Colour) -> StrokeStyle {
    StrokeStyle { color: c(col), width, feather_px: 1.0, ..StrokeStyle::default() }
}

/// A text box in the palette's colours.
pub fn input_style(p: &Palette) -> sturdy::widgets::TextInputStyle {
    use crate::style::alpha;
    sturdy::widgets::TextInputStyle { idle: c(p.raised), hovered: c(p.hover), focused: c(p.canvas), border_idle: c(p.divider), border_focused: c(p.accent), text_color: c(p.text), placeholder_color: c(p.text_muted), selection_color: c(alpha(p.accent, 0.45)), caret_color: c(p.text), font_size: 13, ..Default::default() }
}

/// Pushes what follows to the bottom of a column (the vertical counterpart of [`spacer`]).
pub fn spacer_v(ui: &mut Ui<'_>) {
    let _s = ui.element(&ElementDesc::new().width(Sizing::Fixed(1.0)).height(Sizing::Grow));
}
