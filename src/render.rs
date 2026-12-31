//! Layout, hit-testing, interactive state and drawing of the node tree.
//!
//! Drawing goes through `ffi::CairoCanvas`. The name is historical: it is a
//! pure-Rust software canvas (`tiny-skia` + `ab_glyph`), not Cairo.

use crate::action;
use crate::cursor::{Cursor, CursorRegion};
use crate::ffi::{CairoCanvas, Rgba};
use crate::spec::{CornerStyle, Margin, WindowKind, WindowSpec};
use crate::theme::Theme;
use crate::ui::{ActionRef, Align, Dir, ResolvedNode, WindowDef};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Clone, Debug)]
pub enum HitKind {
    Button {
        id: Option<String>,
        on_click: Option<ActionRef>,
        on_right: Option<ActionRef>,
        on_middle: Option<ActionRef>,
    },
    Slider {
        id: Option<String>,
        var: Option<String>,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        on_change: Option<ActionRef>,
    },
    Input {
        id: Option<String>,
        var: Option<String>,
        on_change: Option<ActionRef>,
        on_submit: Option<ActionRef>,
    },
}

#[derive(Clone, Debug)]
pub struct HitRegion {
    pub rect: Rect,
    pub kind: HitKind,
}

#[derive(Default, Clone, Debug)]
pub struct UiInteract {
    pub hovered: Option<usize>,
    pub pressed: Option<usize>,
    pub dragging_slider: Option<usize>,
    pub focused_input: Option<String>,
    pub px: f64,
    pub py: f64,
}

impl UiInteract {
    pub fn hit_test(&self, hits: &[HitRegion]) -> Option<usize> {
        hits.iter().rposition(|h| h.rect.contains(self.px, self.py))
    }
}

fn font_spec(size: f64, weight: u32) -> String {
    let w = match weight {
        0..=250 => "Ultra-Light",
        251..=350 => "Light",
        351..=499 => "Normal",
        500..=599 => "Medium",
        600..=699 => "Semi-Bold",
        700..=850 => "Bold",
        _ => "Heavy",
    };
    format!("Sans {w} {size:.1}")
}

/// Computes natural content height for a given inner width (used for `height=auto` popups).
pub fn measure_window_height(
    canvas: &mut CairoCanvas,
    win: &WindowDef,
    nodes: &[ResolvedNode],
    width: f64,
) -> f64 {
    let inner_w = (width - (win.padding.left + win.padding.right) as f64).max(1.0);
    let total = measure_list_height(canvas, nodes, Dir::Col, win.gap, inner_w);
    (total + (win.padding.top + win.padding.bottom) as f64)
        .ceil()
        .max(40.0)
}

pub fn draw_corner(canvas: &mut CairoCanvas, spec: &WindowSpec, fw: f64, fh: f64) {
    let color = Rgba::hex(spec.accent_rgb, spec.alpha.clamp(0.0, 1.0));
    match spec.corner_style {
        CornerStyle::Solid => canvas.fill_all(color),
        CornerStyle::Gradient => {
            let right = spec.anchor.contains(Anchor::Right);
            let bottom = spec.anchor.contains(Anchor::Bottom);
            let (x0, y0, x1, y1) = match (right, bottom) {
                (true, false) => (fw, 0.0, 0.0, fh),
                (false, false) => (0.0, 0.0, fw, fh),
                (true, true) => (fw, fh, 0.0, 0.0),
                (false, true) => (0.0, fh, fw, 0.0),
            };
            canvas.fill_linear_gradient(
                x0,
                y0,
                x1,
                y1,
                &[(0.0, color), (1.0, Rgba::hex(spec.accent_rgb, 0.0))],
            );
        }
    }
}

/// Draws the window and returns its click regions and cursor regions.
pub fn draw_window_tree(
    canvas: &mut CairoCanvas,
    win: &WindowDef,
    theme: &Theme,
    nodes: &[ResolvedNode],
    fw: f64,
    fh: f64,
    ui: &UiInteract,
) -> (Vec<HitRegion>, Vec<CursorRegion>) {
    let default_bg = theme
        .resolve(if win.spec.kind == WindowKind::Popup {
            "bg/97"
        } else {
            "bg/96"
        })
        .unwrap_or(Rgba::hex(0x14161b, 0.96));
    let bg = win
        .bg
        .as_deref()
        .and_then(|s| theme.resolve(s))
        .unwrap_or(default_bg);
    let border = win
        .border
        .as_deref()
        .and_then(|s| theme.resolve(s))
        .or_else(|| theme.resolve("border"))
        .unwrap_or(Rgba::hex(0x2a2f3a, 1.0));

    canvas.fill_stroke_rounded_rect(0.0, 0.0, fw, fh, win.radius, bg, border, win.border_width);

    let area = Rect {
        x: win.padding.left as f64,
        y: win.padding.top as f64,
        w: (fw - (win.padding.left + win.padding.right) as f64).max(0.0),
        h: (fh - (win.padding.top + win.padding.bottom) as f64).max(0.0),
    };
    let mut hits = Vec::new();
    // The window-wide cursor goes first so that any element can override it.
    let mut cursors = Vec::new();
    if let Some(cursor) = win.cursor {
        let rect = Rect { x: 0.0, y: 0.0, w: fw, h: fh };
        cursors.push(CursorRegion { rect, cursor });
    }
    layout_and_draw(canvas, nodes, Dir::Col, win.gap, &area, ui, &mut hits, &mut cursors);
    (hits, cursors)
}

fn measure_list_height(
    canvas: &mut CairoCanvas,
    nodes: &[ResolvedNode],
    dir: Dir,
    gap: f64,
    avail_w: f64,
) -> f64 {
    if nodes.is_empty() {
        return 0.0;
    }
    match dir {
        Dir::Col => {
            let mut h = 0.0;
            for (i, n) in nodes.iter().enumerate() {
                if i > 0 {
                    h += gap;
                }
                h += measure_node_height(canvas, n, avail_w);
            }
            h
        }
        Dir::Row => {
            let gaps = gap * (nodes.len().saturating_sub(1)) as f64;
            let mut fixed_w = 0.0;
            let mut flex_count = 0usize;
            let mut widths = Vec::with_capacity(nodes.len());
            for n in nodes {
                let g = node_grow(n);
                if g <= 0.0 {
                    if let Some(w) = measure_row_item_width(canvas, n, avail_w) {
                        fixed_w += w;
                        widths.push(Some(w));
                        continue;
                    }
                }
                flex_count += 1;
                widths.push(None);
            }
            let flex_w = if flex_count > 0 {
                ((avail_w - gaps - fixed_w) / flex_count as f64).max(1.0)
            } else {
                avail_w
            };
            nodes
                .iter()
                .zip(widths)
                .map(|(n, w)| measure_node_height(canvas, n, w.unwrap_or(flex_w)))
                .fold(0.0, f64::max)
        }
    }
}

fn measure_node_height(canvas: &mut CairoCanvas, node: &ResolvedNode, avail_w: f64) -> f64 {
    match node {
        ResolvedNode::Box {
            dir,
            gap,
            padding,
            height,
            width,
            children,
            ..
        } => {
            if let Some(h) = height {
                return *h;
            }
            let w = width.unwrap_or(avail_w);
            let inner_w = (w - (padding.left + padding.right) as f64).max(1.0);
            measure_list_height(canvas, children, *dir, *gap, inner_w)
                + (padding.top + padding.bottom) as f64
        }
        ResolvedNode::Text {
            content,
            size,
            weight,
            width,
            ellipsize,
            markup,
            ..
        } => {
            let font = font_spec(*size, *weight);
            let max_w = width.or(Some(avail_w));
            let (_, h) = canvas.measure_text(content, &font, max_w, *ellipsize, *markup);
            (h as f64).max(*size * 1.2)
        }
        ResolvedNode::Bar { height, .. } => *height,
        ResolvedNode::Spacer { size, line, .. } => size.unwrap_or(if *line { 9.0 } else { 0.0 }),
        ResolvedNode::Image { size, .. } => *size,
        ResolvedNode::Button {
            padding,
            gap,
            dir,
            children,
            ..
        } => {
            let inner_w = (avail_w - (padding.left + padding.right) as f64).max(1.0);
            let h = measure_list_height(canvas, children, *dir, *gap, inner_w);
            (h + (padding.top + padding.bottom) as f64).max(20.0)
        }
        ResolvedNode::Slider { height, .. } => (*height).max(20.0),
        ResolvedNode::Input { height, .. } => *height,
    }
}

fn node_grow(node: &ResolvedNode) -> f64 {
    match node {
        ResolvedNode::Box { grow, .. }
        | ResolvedNode::Text { grow, .. }
        | ResolvedNode::Bar { grow, .. }
        | ResolvedNode::Spacer { grow, .. }
        | ResolvedNode::Button { grow, .. }
        | ResolvedNode::Slider { grow, .. }
        | ResolvedNode::Input { grow, .. } => *grow,
        ResolvedNode::Image { .. } => 0.0,
    }
}

fn measure_row_item_width(
    canvas: &mut CairoCanvas,
    node: &ResolvedNode,
    avail_w: f64,
) -> Option<f64> {
    match node {
        ResolvedNode::Box { width: Some(w), .. } => Some(*w),
        ResolvedNode::Text { width: Some(w), .. } => Some(*w),
        ResolvedNode::Text {
            content,
            size,
            weight,
            grow,
            markup,
            ..
        } if *grow <= 0.0 => {
            let (w, _) =
                canvas.measure_text(content, &font_spec(*size, *weight), Some(avail_w), false, *markup);
            Some(w as f64)
        }
        ResolvedNode::Bar { width: Some(w), .. } => Some(*w),
        ResolvedNode::Button { width: Some(w), .. } => Some(*w),
        ResolvedNode::Spacer { size: Some(s), .. } => Some(*s),
        ResolvedNode::Spacer { line: true, .. } => Some(9.0),
        ResolvedNode::Image { size, .. } => Some(*size),
        _ => None,
    }
}

/// Flex-like layout of siblings in a row or column, then draws each one.
fn layout_and_draw(
    canvas: &mut CairoCanvas,
    nodes: &[ResolvedNode],
    dir: Dir,
    gap: f64,
    area: &Rect,
    ui: &UiInteract,
    hits: &mut Vec<HitRegion>,
    cursors: &mut Vec<CursorRegion>,
) {
    if nodes.is_empty() || area.w <= 0.0 || area.h <= 0.0 {
        return;
    }
    let total_gap = gap * (nodes.len().saturating_sub(1)) as f64;

    match dir {
        Dir::Col => {
            let avail = (area.h - total_gap).max(0.0);
            let mut fixed = 0.0;
            let mut grow_sum = 0.0;
            let mut sizes = Vec::with_capacity(nodes.len());
            for n in nodes {
                let g = node_grow(n);
                if g > 0.0 {
                    grow_sum += g;
                    sizes.push(None);
                } else {
                    let h = measure_node_height(canvas, n, area.w);
                    fixed += h;
                    sizes.push(Some(h));
                }
            }
            let rem = (avail - fixed).max(0.0);
            let mut y = area.y;
            for (i, n) in nodes.iter().enumerate() {
                let h = match sizes[i] {
                    Some(h) => h,
                    None if grow_sum > 0.0 => rem * (node_grow(n) / grow_sum),
                    None => 0.0,
                };
                let rect = Rect {
                    x: area.x,
                    y,
                    w: area.w,
                    h,
                };
                draw_node(canvas, n, &rect, dir, ui, hits, cursors);
                y += h + gap;
            }
        }
        Dir::Row => {
            let avail = (area.w - total_gap).max(0.0);
            let mut fixed = 0.0;
            let mut grow_sum = 0.0;
            let mut sizes = Vec::with_capacity(nodes.len());
            let mut implicit_flex = 0usize;
            for n in nodes {
                let g = node_grow(n);
                if g > 0.0 {
                    grow_sum += g;
                    sizes.push(None);
                } else if let Some(w) = measure_row_item_width(canvas, n, avail) {
                    fixed += w;
                    sizes.push(Some(w));
                } else {
                    implicit_flex += 1;
                    sizes.push(None);
                }
            }
            let rem = (avail - fixed).max(0.0);
            let total_flex = grow_sum + implicit_flex as f64;
            let mut x = area.x;
            for (i, n) in nodes.iter().enumerate() {
                let w = match sizes[i] {
                    Some(w) => w,
                    None if total_flex > 0.0 => {
                        let weight = if node_grow(n) > 0.0 {
                            node_grow(n)
                        } else {
                            1.0
                        };
                        rem * (weight / total_flex)
                    }
                    None => 0.0,
                };
                let rect = Rect {
                    x,
                    y: area.y,
                    w,
                    h: area.h,
                };
                draw_node(canvas, n, &rect, dir, ui, hits, cursors);
                x += w + gap;
            }
        }
    }
}

/// The cursor an element asks for: its `style.cursor`, otherwise the usual
/// default for its type. `None` means "inherit from the parent".
fn node_cursor(node: &ResolvedNode) -> Option<Cursor> {
    match node {
        ResolvedNode::Box { cursor, .. }
        | ResolvedNode::Text { cursor, .. }
        | ResolvedNode::Bar { cursor, .. }
        | ResolvedNode::Image { cursor, .. } => *cursor,
        ResolvedNode::Button { cursor, .. } | ResolvedNode::Slider { cursor, .. } => {
            cursor.or(Some(Cursor::POINTER))
        }
        ResolvedNode::Input { cursor, .. } => cursor.or(Some(Cursor::TEXT)),
        ResolvedNode::Spacer { .. } => None,
    }
}

fn inset_rect(r: &Rect, m: Margin) -> Rect {
    Rect {
        x: r.x + m.left as f64,
        y: r.y + m.top as f64,
        w: (r.w - (m.left + m.right) as f64).max(0.0),
        h: (r.h - (m.top + m.bottom) as f64).max(0.0),
    }
}

/// Draws one node and records its click and cursor regions.
fn draw_node(
    canvas: &mut CairoCanvas,
    node: &ResolvedNode,
    r: &Rect,
    parent_dir: Dir,
    ui: &UiInteract,
    hits: &mut Vec<HitRegion>,
    cursors: &mut Vec<CursorRegion>,
) {
    // Recorded before the children are drawn, so children take priority.
    if let Some(cursor) = node_cursor(node) {
        cursors.push(CursorRegion { rect: *r, cursor });
    }
    match node {
        ResolvedNode::Box {
            dir,
            gap,
            padding,
            bg,
            border,
            border_w,
            radius,
            children,
            ..
        } => {
            match (bg, border) {
                (Some(fill), Some(stroke)) => canvas.fill_stroke_rounded_rect(
                    r.x, r.y, r.w, r.h, *radius, *fill, *stroke, *border_w,
                ),
                (Some(fill), None) => {
                    canvas.fill_rounded_rect(r.x, r.y, r.w, r.h, *radius, *fill);
                }
                (None, Some(stroke)) => canvas.fill_stroke_rounded_rect(
                    r.x,
                    r.y,
                    r.w,
                    r.h,
                    *radius,
                    Rgba::new(0.0, 0.0, 0.0, 0.0),
                    *stroke,
                    *border_w,
                ),
                (None, None) => {}
            }
            let inner = inset_rect(r, *padding);
            layout_and_draw(canvas, children, *dir, *gap, &inner, ui, hits, cursors);
        }
        ResolvedNode::Text {
            content,
            size,
            weight,
            color,
            align,
            ellipsize,
            markup,
            ..
        } => {
            let font = font_spec(*size, *weight);
            let align_mode = match align {
                Align::Start => 0,
                Align::Center => 1,
                Align::End => 2,
            };
            canvas.draw_text_aligned(
                content, &font, r.x, r.y, r.w, r.h, align_mode, *ellipsize, *markup, *color,
            );
        }
        ResolvedNode::Bar {
            value,
            min,
            max,
            height,
            radius,
            color,
            track,
            ..
        } => {
            let bh = (*height).min(r.h.max(*height));
            let y = r.y + (r.h - bh) * 0.5;
            let span = (max - min).max(1e-9);
            let pct = ((*value - *min) / span).clamp(0.0, 1.0);
            canvas.fill_rounded_rect(r.x, y, r.w, bh, *radius, *track);
            let fw = r.w * pct;
            if fw >= 1.0 {
                canvas.fill_rounded_rect(r.x, y, fw, bh, *radius, *color);
            }
        }
        ResolvedNode::Spacer { line, color, .. } => {
            if *line {
                match parent_dir {
                    Dir::Col => {
                        let y = r.y + r.h * 0.5;
                        canvas.draw_line(r.x, y, r.x + r.w, y, *color, 1.0);
                    }
                    Dir::Row => {
                        let x = r.x + r.w * 0.5;
                        canvas.draw_line(x, r.y, x, r.y + r.h, *color, 1.0);
                    }
                }
            }
        }
        ResolvedNode::Image { src, size, tint, .. } => {
            let s = (*size).min(r.w.min(r.h).max(*size));
            let x = r.x + (r.w - s) * 0.5;
            let y = r.y + (r.h - s) * 0.5;
            let drawn = action::resolve_png_path(src)
                .is_some_and(|p| canvas.draw_png(&p, x, y, s, *tint));
            if !drawn {
                let c = tint.unwrap_or(Rgba::hex(0x2a3142, 0.95));
                canvas.fill_rounded_rect(x, y, s, s, 6.0, c);
                if let Some(ch) = src
                    .rsplit('/')
                    .next()
                    .unwrap_or(src)
                    .chars()
                    .find(|c| c.is_ascii_alphanumeric())
                {
                    let letter = ch.to_ascii_uppercase().to_string();
                    let font = font_spec((s * 0.52).max(9.0), 700);
                    let (tw, th) = canvas.measure_text(&letter, &font, None, false, false);
                    canvas.draw_text_boxed(
                        &letter,
                        &font,
                        x + (s - tw as f64) * 0.5,
                        y + (s - th as f64) * 0.5,
                        None,
                        false,
                        false,
                        Rgba::hex(0x7aa2f7, 1.0),
                    );
                }
            }
        }
        ResolvedNode::Button {
            id,
            bg,
            hover_bg,
            press_bg,
            selected_bg,
            selected,
            accent,
            radius,
            padding,
            gap,
            dir,
            on_click,
            on_right,
            on_middle,
            children,
            ..
        } => {
            let idx = hits.len();
            hits.push(HitRegion {
                rect: *r,
                kind: HitKind::Button {
                    id: id.clone(),
                    on_click: on_click.clone(),
                    on_right: on_right.clone(),
                    on_middle: on_middle.clone(),
                },
            });
            let is_pressed = ui.pressed == Some(idx);
            let is_hovered = ui.hovered == Some(idx);
            let fill = if is_pressed {
                press_bg.or(*hover_bg).or(*bg)
            } else if *selected {
                selected_bg.or(*hover_bg).or(*bg)
            } else if is_hovered {
                hover_bg.or(*bg)
            } else {
                *bg
            };
            if let Some(c) = fill {
                if *selected {
                    canvas.fill_stroke_rounded_rect(
                        r.x,
                        r.y,
                        r.w,
                        r.h,
                        *radius,
                        c,
                        Rgba::new(accent.r, accent.g, accent.b, 0.55),
                        1.0,
                    );
                } else {
                    canvas.fill_rounded_rect(r.x, r.y, r.w, r.h, *radius, c);
                }
            }
            if *selected && r.h > 10.0 {
                let pad_y = (r.h * 0.22).max(4.0);
                canvas.fill_rounded_rect(
                    r.x + 2.0,
                    r.y + pad_y,
                    3.0,
                    r.h - pad_y * 2.0,
                    1.5,
                    *accent,
                );
            }
            let inner = inset_rect(r, *padding);
            layout_and_draw(canvas, children, *dir, *gap, &inner, ui, hits, cursors);
        }
        ResolvedNode::Slider {
            id,
            var,
            value,
            min,
            max,
            step,
            height,
            color,
            track,
            on_change,
            ..
        } => {
            let idx = hits.len();
            hits.push(HitRegion {
                rect: *r,
                kind: HitKind::Slider {
                    id: id.clone(),
                    var: var.clone(),
                    value: *value,
                    min: *min,
                    max: *max,
                    step: *step,
                    on_change: on_change.clone(),
                },
            });
            let active = ui.hovered == Some(idx) || ui.dragging_slider == Some(idx);
            let bh = (*height).min(10.0).max(4.0);
            let y = r.y + (r.h - bh) * 0.5;
            let span = (max - min).max(1e-9);
            let pct = ((*value - *min) / span).clamp(0.0, 1.0);
            canvas.fill_rounded_rect(r.x, y, r.w, bh, bh * 0.5, *track);
            let fw = r.w * pct;
            if fw >= 1.0 {
                canvas.fill_rounded_rect(r.x, y, fw, bh, bh * 0.5, *color);
            }
            // a slider styled `color: "transparent"` is drawn by the layout itself: no knob
            if color.a > 0.0 {
                let kx = r.x + fw;
                let kr = if active {
                    (bh * 1.05).max(7.5)
                } else {
                    (bh * 0.85).max(6.0)
                };
                canvas.fill_rounded_rect(
                    kx - kr,
                    r.y + r.h * 0.5 - kr,
                    kr * 2.0,
                    kr * 2.0,
                    kr,
                    Rgba::hex(0xffffff, 1.0),
                );
            }
        }
        ResolvedNode::Input {
            id,
            var,
            placeholder,
            value,
            bg,
            border,
            focus_border,
            color,
            muted,
            radius,
            on_change,
            on_submit,
            ..
        } => {
            hits.push(HitRegion {
                rect: *r,
                kind: HitKind::Input {
                    id: id.clone(),
                    var: var.clone(),
                    on_change: on_change.clone(),
                    on_submit: on_submit.clone(),
                },
            });
            let focused = var.is_some() && ui.focused_input == *var;
            let stroke = if focused { *focus_border } else { *border };
            canvas.fill_stroke_rounded_rect(
                r.x,
                r.y,
                r.w,
                r.h,
                *radius,
                *bg,
                stroke,
                if focused { 1.5 } else { 1.0 },
            );
            let (txt, tc) = if value.is_empty() {
                (placeholder.as_str(), *muted)
            } else {
                (value.as_str(), *color)
            };
            let font = font_spec(13.0, 400);
            let max_w = (r.w - 24.0).max(1.0);
            let (tw, th) = canvas.measure_text(txt, &font, Some(max_w), true, false);
            let ty = r.y + (r.h - th as f64) * 0.5;
            canvas.draw_text_boxed(txt, &font, r.x + 12.0, ty, Some(max_w), true, false, tc);
            if focused {
                let caret_x = if value.is_empty() {
                    r.x + 12.0
                } else {
                    (r.x + 12.0 + tw as f64 + 1.5).min(r.x + r.w - 8.0)
                };
                let ch = (th as f64).max(15.0);
                let cy = r.y + (r.h - ch) * 0.5;
                canvas.draw_line(caret_x, cy, caret_x, cy + ch, *focus_border, 1.5);
            }
        }
    }
}

pub fn slider_value_at(r: &Rect, px: f64, min: f64, max: f64, step: f64) -> f64 {
    let pct = ((px - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
    let raw = min + pct * (max - min);
    let stepped = if step > 0.0 {
        ((raw - min) / step).round() * step + min
    } else {
        raw
    };
    stepped.clamp(min, max)
}
