//! Mouse cursor support: the CSS `cursor` style property.
//!
//! Flow of a cursor from TSX to the screen:
//!   1. `runtime.rs` reads `style={{ cursor: "..." }}` with [`Cursor::parse`].
//!   2. `render.rs` records a [`CursorRegion`] for every element that has a
//!      cursor (explicitly, or by default for buttons, sliders and inputs).
//!   3. `wayland.rs` looks up the region under the pointer with [`cursor_at`]
//!      and asks the compositor for that shape (`cursor-shape-v1`).
//!
//! Because regions are recorded parent-first, the last match is the innermost
//! element. A child without a cursor records nothing, so it inherits its
//! parent's cursor just like in a browser.

use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::render::Rect;

/// What the pointer should look like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    /// `cursor: "none"`: hide the pointer.
    Hidden,
    /// Any named CSS cursor; the compositor draws it from the user's theme.
    Shape(Shape),
}

/// The screen area (logical pixels) that asks for a particular cursor.
#[derive(Clone, Copy, Debug)]
pub struct CursorRegion {
    pub rect: Rect,
    pub cursor: Cursor,
}

impl Cursor {
    /// The plain arrow, used wherever no element asks for something else.
    pub const ARROW: Cursor = Cursor::Shape(Shape::Default);
    /// The hand, default for anything clickable.
    pub const POINTER: Cursor = Cursor::Shape(Shape::Pointer);
    /// The I-beam, default for text inputs.
    pub const TEXT: Cursor = Cursor::Shape(Shape::Text);

    /// Parses a CSS `cursor` value.
    ///
    /// Returns `None` for `auto` and unknown names, which means "use the
    /// element's default". For a CSS fallback list such as
    /// `url(a.png), pointer` the last entry is used (custom images are not
    /// supported).
    pub fn parse(value: &str) -> Option<Cursor> {
        let name = value.rsplit(',').next()?.trim().to_ascii_lowercase();
        let shape = match name.as_str() {
            "none" => return Some(Cursor::Hidden),
            "default" => Shape::Default,
            "context-menu" => Shape::ContextMenu,
            "help" => Shape::Help,
            "pointer" => Shape::Pointer,
            "progress" => Shape::Progress,
            "wait" => Shape::Wait,
            "cell" => Shape::Cell,
            "crosshair" => Shape::Crosshair,
            "text" => Shape::Text,
            "vertical-text" => Shape::VerticalText,
            "alias" => Shape::Alias,
            "copy" => Shape::Copy,
            "move" => Shape::Move,
            "no-drop" => Shape::NoDrop,
            "not-allowed" => Shape::NotAllowed,
            "grab" => Shape::Grab,
            "grabbing" => Shape::Grabbing,
            "e-resize" => Shape::EResize,
            "n-resize" => Shape::NResize,
            "ne-resize" => Shape::NeResize,
            "nw-resize" => Shape::NwResize,
            "s-resize" => Shape::SResize,
            "se-resize" => Shape::SeResize,
            "sw-resize" => Shape::SwResize,
            "w-resize" => Shape::WResize,
            "ew-resize" => Shape::EwResize,
            "ns-resize" => Shape::NsResize,
            "nesw-resize" => Shape::NeswResize,
            "nwse-resize" => Shape::NwseResize,
            "col-resize" => Shape::ColResize,
            "row-resize" => Shape::RowResize,
            "all-scroll" => Shape::AllScroll,
            "zoom-in" => Shape::ZoomIn,
            "zoom-out" => Shape::ZoomOut,
            _ => return None,
        };
        Some(Cursor::Shape(shape))
    }
}

/// Returns the cursor for the point `(x, y)`: the innermost matching region,
/// or the plain arrow if there is none.
pub fn cursor_at(regions: &[CursorRegion], x: f64, y: f64) -> Cursor {
    regions
        .iter()
        .rev()
        .find(|r| r.rect.contains(x, y))
        .map_or(Cursor::ARROW, |r| r.cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_css_names() {
        assert_eq!(Cursor::parse("pointer"), Some(Cursor::POINTER));
        assert_eq!(Cursor::parse(" Text "), Some(Cursor::TEXT));
        assert_eq!(Cursor::parse("none"), Some(Cursor::Hidden));
        assert_eq!(Cursor::parse("url(a.png), pointer"), Some(Cursor::POINTER));
        assert_eq!(Cursor::parse("auto"), None);
    }

    #[test]
    fn innermost_region_wins() {
        let region = |w, cursor| CursorRegion {
            rect: Rect { x: 0.0, y: 0.0, w, h: 10.0 },
            cursor,
        };
        let regions = [region(100.0, Cursor::TEXT), region(10.0, Cursor::POINTER)];
        assert_eq!(cursor_at(&regions, 5.0, 5.0), Cursor::POINTER);
        assert_eq!(cursor_at(&regions, 50.0, 5.0), Cursor::TEXT);
        assert_eq!(cursor_at(&regions, 500.0, 5.0), Cursor::ARROW);
    }
}
