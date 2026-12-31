//! Core UI element tree, window definition, and source metadata rendered by `render.rs`.

use serde_json::Value;

use crate::cursor::Cursor;
use crate::ffi::Rgba;
use crate::spec::{Margin, WindowSpec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Row,
    Col,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
}

#[derive(Clone, Debug)]
pub enum ActionRef {
    Chain(String),
    Callback(usize),
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub enum ResolvedNode {
    Box {
        cursor: Option<Cursor>,
        dir: Dir,
        gap: f64,
        padding: Margin,
        align: Align,
        grow: f64,
        width: Option<f64>,
        height: Option<f64>,
        bg: Option<Rgba>,
        border: Option<Rgba>,
        border_w: f64,
        radius: f64,
        children: Vec<ResolvedNode>,
    },
    Text {
        cursor: Option<Cursor>,
        content: String,
        size: f64,
        weight: u32,
        color: Rgba,
        align: Align,
        grow: f64,
        width: Option<f64>,
        ellipsize: bool,
        markup: bool,
    },
    Bar {
        cursor: Option<Cursor>,
        value: f64,
        min: f64,
        max: f64,
        height: f64,
        width: Option<f64>,
        grow: f64,
        radius: f64,
        color: Rgba,
        track: Rgba,
    },
    Spacer {
        size: Option<f64>,
        grow: f64,
        line: bool,
        color: Rgba,
    },
    Image {
        cursor: Option<Cursor>,
        src: String,
        size: f64,
        tint: Option<Rgba>,
    },
    Button {
        cursor: Option<Cursor>,
        id: Option<String>,
        width: Option<f64>,
        bg: Option<Rgba>,
        hover_bg: Option<Rgba>,
        press_bg: Option<Rgba>,
        selected_bg: Option<Rgba>,
        selected: bool,
        accent: Rgba,
        radius: f64,
        padding: Margin,
        gap: f64,
        dir: Dir,
        grow: f64,
        on_click: Option<ActionRef>,
        on_right: Option<ActionRef>,
        on_middle: Option<ActionRef>,
        children: Vec<ResolvedNode>,
    },
    Slider {
        cursor: Option<Cursor>,
        id: Option<String>,
        var: Option<String>,
        value: f64,
        min: f64,
        max: f64,
        step: f64,
        height: f64,
        color: Rgba,
        track: Rgba,
        grow: f64,
        on_change: Option<ActionRef>,
    },
    Input {
        cursor: Option<Cursor>,
        id: Option<String>,
        var: Option<String>,
        placeholder: String,
        value: String,
        height: f64,
        bg: Rgba,
        border: Rgba,
        focus_border: Rgba,
        color: Rgba,
        muted: Rgba,
        radius: f64,
        grow: f64,
        autofocus: bool,
        on_change: Option<ActionRef>,
        on_submit: Option<ActionRef>,
    },
}

#[derive(Clone, Debug)]
pub struct WindowDef {
    /// `style={{ cursor }}` on `<Window>`: applies to the whole window.
    pub cursor: Option<Cursor>,
    pub spec: WindowSpec,
    pub bg: Option<String>,
    pub border: Option<String>,
    pub border_width: f64,
    pub radius: f64,
    pub padding: Margin,
    pub gap: f64,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct SourceDef {
    pub name: String,
    pub cmd: String,
    pub parse: String,
    pub every_ms: Option<u64>,
    pub path: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SelectInfo {
    pub total_filtered: usize,
    pub selected_idx: usize,
    pub scroll_offset: usize,
    pub max_visible: usize,
    pub on_select_action: Option<ActionRef>,
    pub has_explicit_action: bool,
    pub selected_id: Option<String>,
    pub selected_value: Option<Value>,
}

#[derive(Clone, Debug, Default)]
pub struct EvalOutput {
    pub nodes: Vec<ResolvedNode>,
    pub select: Option<SelectInfo>,
    pub autofocus_input: Option<String>,
    pub on_key_down: Option<usize>,
}
