//! Window specification types (kind, layer, anchor, size, ...) and their
//! parsers, shared by the command line and the `<Window>` element.

use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    Anchor, KeyboardInteractivity,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    Panel,
    Popup,
    Corner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerKind {
    Background,
    Bottom,
    Top,
    Overlay,
}

impl LayerKind {
    pub fn to_wlr(self) -> Layer {
        match self {
            LayerKind::Background => Layer::Background,
            LayerKind::Bottom => Layer::Bottom,
            LayerKind::Top => Layer::Top,
            LayerKind::Overlay => Layer::Overlay,
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "background" | "bg" => Ok(Self::Background),
            "bottom" => Ok(Self::Bottom),
            "top" => Ok(Self::Top),
            "overlay" => Ok(Self::Overlay),
            other => Err(format!(
                "unknown layer `{other}` (expected background, bottom, top, overlay)"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusMode {
    None,
    OnDemand,
    Exclusive,
}

impl FocusMode {
    pub fn to_wlr(self) -> KeyboardInteractivity {
        match self {
            FocusMode::None => KeyboardInteractivity::None,
            FocusMode::OnDemand => KeyboardInteractivity::OnDemand,
            FocusMode::Exclusive => KeyboardInteractivity::Exclusive,
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "none" => Ok(Self::None),
            "on-demand" | "ondemand" => Ok(Self::OnDemand),
            "exclusive" => Ok(Self::Exclusive),
            other => Err(format!(
                "unknown focus `{other}` (expected none, on-demand, exclusive)"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dim {
    /// Stretch / let compositor decide (0 passed to layer-shell).
    Auto,
    /// Fixed logical pixels.
    Px(i32),
    /// Percentage of the target output's logical width or height (0..=100).
    Pct(f64),
}

impl Dim {
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s == "auto" {
            return Ok(Self::Auto);
        }
        if let Some(p) = s.strip_suffix('%') {
            let v: f64 = p
                .trim()
                .parse()
                .map_err(|_| format!("invalid percentage `{s}`"))?;
            if !(0.0..=100.0).contains(&v) {
                return Err(format!("percentage `{s}` out of range 0..=100"));
            }
            return Ok(Self::Pct(v));
        }
        let raw = s.strip_suffix("px").unwrap_or(s).trim();
        let px: i32 = raw
            .parse()
            .map_err(|_| format!("invalid size `{s}` (use px like 420 or percent like 33%)"))?;
        if px < 0 {
            return Err(format!("size `{s}` cannot be negative"));
        }
        Ok(Self::Px(px))
    }

    pub fn resolve(self, output_extent: i32) -> i32 {
        match self {
            Dim::Auto => 0,
            Dim::Px(px) => px,
            Dim::Pct(p) => {
                if output_extent > 0 {
                    ((output_extent as f64) * p / 100.0).round().max(1.0) as i32
                } else {
                    0
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Margin {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl Margin {
    pub const fn all(v: i32) -> Self {
        Self {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    pub const fn vh(v: i32, h: i32) -> Self {
        Self {
            top: v,
            right: h,
            bottom: v,
            left: h,
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let parts: Vec<i32> = s
            .split(',')
            .map(|p| {
                p.trim()
                    .strip_suffix("px")
                    .unwrap_or(p.trim())
                    .parse::<i32>()
                    .map_err(|_| format!("invalid margin `{s}` (use `12`, `12,16`, or `t,r,b,l`)"))
            })
            .collect::<Result<_, _>>()?;
        match parts.as_slice() {
            [a] => Ok(Self {
                top: *a,
                right: *a,
                bottom: *a,
                left: *a,
            }),
            [v, h] => Ok(Self {
                top: *v,
                right: *h,
                bottom: *v,
                left: *h,
            }),
            [t, r, b, l] => Ok(Self {
                top: *t,
                right: *r,
                bottom: *b,
                left: *l,
            }),
            _ => Err(format!(
                "invalid margin `{s}` (expected 1, 2, or 4 comma-separated integers)"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CornerStyle {
    Gradient,
    Solid,
}

impl CornerStyle {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "gradient" => Ok(Self::Gradient),
            "solid" => Ok(Self::Solid),
            other => Err(format!("unknown style `{other}` (expected gradient, solid)")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlideEdge {
    None,
    Left,
    Right,
    Top,
    Bottom,
}

impl SlideEdge {
    pub fn from_anchor(anchor: Anchor) -> Self {
        let l = anchor.contains(Anchor::Left);
        let r = anchor.contains(Anchor::Right);
        let t = anchor.contains(Anchor::Top);
        let b = anchor.contains(Anchor::Bottom);
        if l && !r {
            Self::Left
        } else if r && !l {
            Self::Right
        } else if t && !b {
            Self::Top
        } else if b && !t {
            Self::Bottom
        } else {
            Self::None
        }
    }
}

#[derive(Clone, Debug)]
pub struct WindowSpec {
    pub name: String,
    pub kind: WindowKind,
    pub layer: LayerKind,
    pub anchor: Anchor,
    pub width: Dim,
    pub height: Dim,
    pub margin: Margin,
    pub exclusive: i32,
    pub focus: FocusMode,
    pub output: Option<String>,
    pub dim: f64,
    pub click_outside: bool,
    pub slide_ms: u32,
    pub corner_style: CornerStyle,
    pub accent_rgb: u32,
    pub alpha: f64,
    pub blur: bool,
    pub bench: bool,
}

pub fn parse_kind(s: &str) -> Result<WindowKind, String> {
    match s {
        "panel" => Ok(WindowKind::Panel),
        "popup" => Ok(WindowKind::Popup),
        "corner" => Ok(WindowKind::Corner),
        other => Err(format!(
            "unknown kind `{other}` (expected panel, popup, or corner)"
        )),
    }
}

pub fn parse_edge_anchor(edge: &str) -> Result<Anchor, String> {
    match edge {
        "left" => Ok(Anchor::Left | Anchor::Top | Anchor::Bottom),
        "right" => Ok(Anchor::Right | Anchor::Top | Anchor::Bottom),
        "top" => Ok(Anchor::Top | Anchor::Left | Anchor::Right),
        "bottom" => Ok(Anchor::Bottom | Anchor::Left | Anchor::Right),
        other => Err(format!(
            "unknown edge `{other}` (expected left, right, top, bottom)"
        )),
    }
}

pub fn parse_anchor(s: &str) -> Result<Anchor, String> {
    let s = s.trim();
    match s {
        "center" | "none" | "" => return Ok(Anchor::empty()),
        "top-left" => return Ok(Anchor::Top | Anchor::Left),
        "top-right" => return Ok(Anchor::Top | Anchor::Right),
        "bottom-left" => return Ok(Anchor::Bottom | Anchor::Left),
        "bottom-right" => return Ok(Anchor::Bottom | Anchor::Right),
        "left-full" => return Ok(Anchor::Left | Anchor::Top | Anchor::Bottom),
        "right-full" => return Ok(Anchor::Right | Anchor::Top | Anchor::Bottom),
        "top-full" => return Ok(Anchor::Top | Anchor::Left | Anchor::Right),
        "bottom-full" => return Ok(Anchor::Bottom | Anchor::Left | Anchor::Right),
        "full" => return Ok(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right),
        _ => {}
    }
    let mut out = Anchor::empty();
    for tok in s.split([',', '+']) {
        match tok.trim() {
            "top" => out |= Anchor::Top,
            "bottom" => out |= Anchor::Bottom,
            "left" => out |= Anchor::Left,
            "right" => out |= Anchor::Right,
            "center" | "" => {}
            other => {
                return Err(format!(
                    "unknown anchor `{other}` (expected center, top, bottom, left, right, top-left, top-right, bottom-left, bottom-right, or combinations with `+`/`,`)"
                ))
            }
        }
    }
    Ok(out)
}

pub fn parse_hex_rgb(s: &str) -> Result<u32, String> {
    let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if hex.len() != 6 {
        return Err(format!("invalid color `{s}` (expected #rrggbb)"));
    }
    u32::from_str_radix(hex, 16).map_err(|_| format!("invalid color `{s}` (expected #rrggbb)"))
}

pub fn defaults_for(name: String, kind: WindowKind) -> WindowSpec {
    match kind {
        WindowKind::Panel => WindowSpec {
            name,
            kind,
            layer: LayerKind::Overlay,
            anchor: Anchor::Left | Anchor::Top | Anchor::Bottom,
            width: Dim::Px(420),
            height: Dim::Auto,
            margin: Margin::default(),
            exclusive: 0,
            focus: FocusMode::OnDemand,
            output: None,
            dim: 0.35,
            click_outside: true,
            slide_ms: 160,
            corner_style: CornerStyle::Gradient,
            accent_rgb: 0x7aa2f7,
            alpha: 0.35,
            blur: false,
            bench: false,
        },
        WindowKind::Popup => WindowSpec {
            name,
            kind,
            layer: LayerKind::Overlay,
            anchor: Anchor::empty(),
            width: Dim::Px(520),
            height: Dim::Px(160),
            margin: Margin::default(),
            exclusive: -1,
            focus: FocusMode::OnDemand,
            output: None,
            dim: 0.35,
            click_outside: true,
            slide_ms: 0,
            corner_style: CornerStyle::Gradient,
            accent_rgb: 0x7aa2f7,
            alpha: 0.35,
            blur: false,
            bench: false,
        },
        WindowKind::Corner => WindowSpec {
            name,
            kind,
            layer: LayerKind::Top,
            anchor: Anchor::Top | Anchor::Right,
            width: Dim::Px(24),
            height: Dim::Px(24),
            margin: Margin::default(),
            exclusive: -1,
            focus: FocusMode::None,
            output: None,
            dim: 0.0,
            click_outside: false,
            slide_ms: 0,
            corner_style: CornerStyle::Gradient,
            accent_rgb: 0x7aa2f7,
            alpha: 0.35,
            blur: false,
            bench: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_dim_values() {
        assert_eq!(Dim::parse("auto").unwrap(), Dim::Auto);
        assert_eq!(Dim::parse("420").unwrap(), Dim::Px(420));
        assert_eq!(Dim::parse("420px").unwrap(), Dim::Px(420));
        assert_eq!(Dim::parse("33%").unwrap(), Dim::Pct(33.0));
        assert_eq!(Dim::Pct(33.0).resolve(1920), 634);
        assert_eq!(Dim::Pct(50.0).resolve(0), 0);
        assert!(Dim::parse("120%").is_err());
        assert!(Dim::parse("-5").is_err());
    }

    #[test]
    fn parse_margin_variants() {
        assert_eq!(
            Margin::parse("12").unwrap(),
            Margin {
                top: 12,
                right: 12,
                bottom: 12,
                left: 12
            }
        );
        assert_eq!(
            Margin::parse("10,20").unwrap(),
            Margin {
                top: 10,
                right: 20,
                bottom: 10,
                left: 20
            }
        );
        assert_eq!(
            Margin::parse("1,2,3,4").unwrap(),
            Margin {
                top: 1,
                right: 2,
                bottom: 3,
                left: 4
            }
        );
        assert!(Margin::parse("1,2,3").is_err());
    }

    #[test]
    fn parse_anchor_variants() {
        assert_eq!(parse_anchor("center").unwrap(), Anchor::empty());
        assert_eq!(
            parse_anchor("top-right").unwrap(),
            Anchor::Top | Anchor::Right
        );
        assert_eq!(
            parse_anchor("left+top+bottom").unwrap(),
            Anchor::Left | Anchor::Top | Anchor::Bottom
        );
        assert_eq!(
            parse_edge_anchor("right").unwrap(),
            Anchor::Right | Anchor::Top | Anchor::Bottom
        );
        assert_eq!(
            SlideEdge::from_anchor(parse_edge_anchor("left").unwrap()),
            SlideEdge::Left
        );
        assert_eq!(
            SlideEdge::from_anchor(parse_edge_anchor("bottom").unwrap()),
            SlideEdge::Bottom
        );
        assert_eq!(SlideEdge::from_anchor(Anchor::empty()), SlideEdge::None);
        assert!(parse_anchor("diagonal").is_err());
    }

    #[test]
    fn parse_colors() {
        assert_eq!(parse_hex_rgb("#7aa2f7").unwrap(), 0x7aa2f7);
        assert_eq!(parse_hex_rgb("14161b").unwrap(), 0x14161b);
        assert!(parse_hex_rgb("#fff").is_err());
    }
}
