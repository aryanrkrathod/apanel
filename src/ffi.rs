//! Pure-Rust 2D software renderer (`tiny-skia` + `ab_glyph` + `png`) + minimal `xkbcommon` FFI.
//! Avoids Cairo, Pango, Fontconfig, HarfBuzz, and GLib so RSS and startup latency stay minimal.

#![allow(non_camel_case_types, dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CStr;
use std::fs;
use std::os::raw::{c_char, c_int, c_uint};
use std::sync::{Arc, OnceLock};

use ab_glyph::{Font, FontVec, GlyphId, PxScale, ScaleFont};
use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, GradientStop, LinearGradient, Mask, Paint, Path,
    PathBuilder, Pixmap, PixmapPaint, Point, SpreadMode, Stroke, Transform,
};

#[derive(Clone, Copy, Debug)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgba {
    pub const fn new(r: f64, g: f64, b: f64, a: f64) -> Self {
        Self { r, g, b, a }
    }

    pub const fn hex(rgb: u32, a: f64) -> Self {
        Self {
            r: ((rgb >> 16) & 0xff) as f64 / 255.0,
            g: ((rgb >> 8) & 0xff) as f64 / 255.0,
            b: (rgb & 0xff) as f64 / 255.0,
            a,
        }
    }

    #[inline]
    fn to_skia_color(self) -> Color {
        Color::from_rgba(
            self.r.clamp(0.0, 1.0) as f32,
            self.g.clamp(0.0, 1.0) as f32,
            self.b.clamp(0.0, 1.0) as f32,
            self.a.clamp(0.0, 1.0) as f32,
        )
        .unwrap_or(Color::TRANSPARENT)
    }

    #[inline]
    fn to_u8(self) -> (u8, u8, u8, u8) {
        (
            (self.r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.b.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.a.clamp(0.0, 1.0) * 255.0).round() as u8,
        )
    }
}

// ── Direct System Font Pack (Zero Fontconfig) ───────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum FontSlot {
    Regular = 0,
    Medium = 1,
    SemiBold = 2,
    Bold = 3,
}

struct FontPack {
    regular: Option<FontVec>,
    medium: OnceLock<Option<FontVec>>,
    semibold: OnceLock<Option<FontVec>>,
    bold: OnceLock<Option<FontVec>>,
    fallbacks: [OnceLock<Option<FontVec>>; 4],
}

const FALLBACK_CANDIDATES: [&[&str]; 4] = [
    &[
        "/usr/share/fonts/google-noto/NotoSansSymbols2-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf",
    ],
    &[
        "/usr/share/fonts/adwaita-mono-fonts/AdwaitaMono-Regular.ttf",
        "/usr/share/fonts/google-noto/NotoSansSymbols-Regular.ttf",
    ],
    &[
        "/usr/share/fonts/google-noto-vf/NotoSansSymbols[wght].ttf",
    ],
    &[
        "/usr/share/fonts/gdouros-symbola/Symbola.ttf",
        "/usr/share/fonts/TTF/Symbola.ttf",
    ],
];

static FONT_PACK: OnceLock<FontPack> = OnceLock::new();

fn load_first_font(candidates: &[&str]) -> Option<FontVec> {
    for path in candidates {
        if let Ok(bytes) = fs::read(path) {
            if let Ok(font) = FontVec::try_from_vec(bytes) {
                return Some(font);
            }
        }
    }
    None
}

fn font_pack() -> &'static FontPack {
    FONT_PACK.get_or_init(|| {
        let env_font = std::env::var("APANEL_FONT").ok();
        let regular = env_font
            .as_deref()
            .and_then(|p| fs::read(p).ok().and_then(|b| FontVec::try_from_vec(b).ok()))
            .or_else(|| {
                load_first_font(&[
                    "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
                    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
                    "/usr/share/fonts/abattis-cantarell-fonts/Cantarell-Regular.otf",
                    "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                    "/usr/share/fonts/TTF/DejaVuSans.ttf",
                    "/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf",
                    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                ])
            });

        FontPack {
            regular,
            medium: OnceLock::new(),
            semibold: OnceLock::new(),
            bold: OnceLock::new(),
            fallbacks: std::array::from_fn(|_| OnceLock::new()),
        }
    })
}

fn parse_font_spec(spec: &str) -> (FontSlot, f32) {
    let mut parts = spec.split_whitespace().collect::<Vec<_>>();
    let pt = parts
        .pop()
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(12.0)
        .max(4.0);
    // Match PangoCairo 96 DPI point-to-em-pixel scaling (`pt * 96 / 72`) closely.
    let px = pt * (96.0 / 72.0);
    let slot = if parts.iter().any(|p| matches!(*p, "Bold" | "Heavy")) {
        FontSlot::Bold
    } else if parts.iter().any(|p| *p == "Semi-Bold") {
        FontSlot::SemiBold
    } else if parts.iter().any(|p| *p == "Medium") {
        FontSlot::Medium
    } else {
        FontSlot::Regular
    };
    (slot, px)
}

fn resolve_font_for_slot(pack: &FontPack, slot: FontSlot) -> Option<&FontVec> {
    let get_bold = || {
        pack.bold
            .get_or_init(|| {
                load_first_font(&[
                    "/usr/share/fonts/google-noto/NotoSans-Bold.ttf",
                    "/usr/share/fonts/noto/NotoSans-Bold.ttf",
                    "/usr/share/fonts/abattis-cantarell-fonts/Cantarell-Bold.otf",
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                    "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
                    "/usr/share/fonts/liberation-sans/LiberationSans-Bold.ttf",
                ])
            })
            .as_ref()
    };
    let get_semibold = || {
        pack.semibold
            .get_or_init(|| {
                load_first_font(&[
                    "/usr/share/fonts/google-noto/NotoSans-SemiBold.ttf",
                    "/usr/share/fonts/noto/NotoSans-SemiBold.ttf",
                    "/usr/share/fonts/aajohan-comfortaa-fonts/Comfortaa-SemiBold.otf",
                ])
            })
            .as_ref()
    };
    let get_medium = || {
        pack.medium
            .get_or_init(|| {
                load_first_font(&[
                    "/usr/share/fonts/google-noto/NotoSans-Medium.ttf",
                    "/usr/share/fonts/noto/NotoSans-Medium.ttf",
                    "/usr/share/fonts/google-noto/NotoSans-SemiBold.ttf",
                ])
            })
            .as_ref()
    };
    match slot {
        FontSlot::Bold => get_bold().or_else(get_semibold).or(pack.regular.as_ref()),
        FontSlot::SemiBold => get_semibold().or_else(get_bold).or(pack.regular.as_ref()),
        FontSlot::Medium => get_medium().or_else(get_semibold).or(pack.regular.as_ref()),
        FontSlot::Regular => pack.regular.as_ref().or_else(get_bold),
    }
}

fn pick_font_for_char<'a>(pack: &'a FontPack, slot: FontSlot, ch: char) -> Option<(&'a FontVec, u8, GlyphId)> {
    if let Some(primary) = resolve_font_for_slot(pack, slot) {
        let gid = primary.glyph_id(ch);
        if gid != GlyphId(0) {
            return Some((primary, slot as u8, gid));
        }
    }
    for (idx, cell) in pack.fallbacks.iter().enumerate() {
        if let Some(fb) = cell.get_or_init(|| load_first_font(FALLBACK_CANDIDATES[idx])).as_ref() {
            let gid = fb.glyph_id(ch);
            if gid != GlyphId(0) {
                return Some((fb, 16 + idx as u8, gid));
            }
        }
    }
    resolve_font_for_slot(pack, slot).map(|f| (f, slot as u8, f.glyph_id(ch)))
}

#[derive(Clone)]
struct RasterGlyph {
    font_id: u8,
    gid: u16,
    advance: f32,
    x_off: i32,
    y_off: i32,
    w: u32,
    h: u32,
    cov: Arc<[u8]>,
}

thread_local! {
    static GLYPH_CACHE: RefCell<HashMap<(u8, u32, char), RasterGlyph>> = RefCell::new(HashMap::new());
    static TEXT_SIZE_CACHE: RefCell<HashMap<(String, String, Option<i64>, bool, bool), (i32, i32)>> =
        RefCell::new(HashMap::new());
    static PNG_CACHE: RefCell<HashMap<String, Option<Arc<Pixmap>>>> = RefCell::new(HashMap::new());
}

fn rasterize_glyph(slot: FontSlot, px: f32, ch: char) -> Option<RasterGlyph> {
    let px_key = (px * 10.0).round().max(10.0) as u32;
    let key = (slot as u8, px_key, ch);
    if let Some(hit) = GLYPH_CACHE.with(|c| c.borrow().get(&key).cloned()) {
        return Some(hit);
    }

    let pack = font_pack();
    let (font, font_id, gid) = pick_font_for_char(pack, slot, ch)?;
    let scale = PxScale::from(px);
    let scaled = font.as_scaled(scale);
    let advance = scaled.h_advance(gid);

    let g = gid.with_scale_and_position(scale, ab_glyph::point(0.0, 0.0));
    let rg = if let Some(outlined) = scaled.outline_glyph(g) {
        let bb = outlined.px_bounds();
        let w = bb.width().ceil().max(0.0) as u32;
        let h = bb.height().ceil().max(0.0) as u32;
        let mut cov = vec![0u8; (w * h) as usize];
        if w > 0 && h > 0 {
            outlined.draw(|x, y, c| {
                let idx = (y * w + x) as usize;
                if idx < cov.len() {
                    cov[idx] = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            });
        }
        RasterGlyph {
            font_id,
            gid: gid.0,
            advance,
            x_off: bb.min.x.floor() as i32,
            y_off: bb.min.y.floor() as i32,
            w,
            h,
            cov: cov.into(),
        }
    } else {
        RasterGlyph {
            font_id,
            gid: gid.0,
            advance,
            x_off: 0,
            y_off: 0,
            w: 0,
            h: 0,
            cov: Arc::from([]),
        }
    };

    GLYPH_CACHE.with(|c| {
        let mut m = c.borrow_mut();
        if m.len() >= 4096 {
            m.clear();
        }
        m.insert(key, rg.clone());
    });
    Some(rg)
}

#[derive(Clone, Copy)]
struct StyledChar {
    ch: char,
    bold: bool,
}

fn decode_markup_chars(text: &str, markup: bool, base_bold: bool) -> Vec<StyledChar> {
    if !markup {
        return text.chars().map(|ch| StyledChar { ch, bold: base_bold }).collect();
    }
    let mut out = Vec::with_capacity(text.len());
    let mut bold_depth = if base_bold { 1usize } else { 0usize };
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(rel_end) = text[i..].find('>') {
                let tag = text[i + 1..i + rel_end].trim();
                if tag == "b" || tag.starts_with("b ") {
                    bold_depth += 1;
                } else if tag == "/b" {
                    bold_depth = bold_depth.saturating_sub(1);
                }
                i += rel_end + 1;
                continue;
            }
        }
        if bytes[i] == b'&' {
            if let Some(rel_end) = text[i..].find(';') {
                let ent = &text[i + 1..i + rel_end];
                let ch = match ent {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    _ => None,
                };
                if let Some(c) = ch {
                    out.push(StyledChar {
                        ch: c,
                        bold: bold_depth > 0,
                    });
                    i += rel_end + 1;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(StyledChar {
            ch,
            bold: bold_depth > 0,
        });
        i += ch.len_utf8();
    }
    out
}

fn line_metrics(slot: FontSlot, px: f32) -> (f32, f32) {
    let pack = font_pack();
    if let Some(font) = resolve_font_for_slot(pack, slot) {
        let sf = font.as_scaled(PxScale::from(px));
        let asc = sf.ascent();
        let desc = -sf.descent();
        let h = (asc + desc + sf.line_gap().max(px * 0.08)).max(px * 1.15);
        return (asc, h);
    }
    (px * 0.8, px * 1.2)
}

fn kern_between(pack: &FontPack, prev_id: u8, prev_gid: u16, slot: FontSlot, px: f32, cur_id: u8, cur_gid: u16) -> f32 {
    if prev_id != cur_id || prev_id >= 16 {
        return 0.0;
    }
    if let Some(font) = resolve_font_for_slot(pack, slot) {
        let sf = font.as_scaled(PxScale::from(px));
        return sf.kern(GlyphId(prev_gid), GlyphId(cur_gid));
    }
    0.0
}

struct PreparedRun {
    glyphs: Vec<RasterGlyph>,
    positions_x: Vec<f32>,
    width: f32,
    ascent: f32,
    height: f32,
}

fn prepare_text_run(
    text: &str,
    font_spec: &str,
    max_w: Option<f64>,
    ellipsize: bool,
    markup: bool,
    pixel_scale: f32,
) -> PreparedRun {
    let (base_slot, logical_px) = parse_font_spec(font_spec);
    let render_px = (logical_px * pixel_scale).max(4.0);
    let (ascent_px, line_h_px) = line_metrics(base_slot, render_px);
    let base_bold = matches!(base_slot, FontSlot::Bold | FontSlot::SemiBold);
    let chars = decode_markup_chars(text, markup, base_bold);

    let pack = font_pack();
    let max_w_px = max_w.map(|w| (w as f32 * pixel_scale).max(0.0));

    let mut glyphs = Vec::with_capacity(chars.len());
    let mut xs = Vec::with_capacity(chars.len());
    let mut pen_x = 0.0f32;
    let mut prev: Option<(u8, u16, FontSlot)> = None;

    for sc in &chars {
        let slot = if sc.bold && !matches!(base_slot, FontSlot::Bold) {
            FontSlot::Bold
        } else {
            base_slot
        };
        let Some(rg) = rasterize_glyph(slot, render_px, sc.ch) else {
            continue;
        };
        if let Some((pid, pgid, pslot)) = prev {
            if pslot == slot {
                pen_x += kern_between(pack, pid, pgid, slot, render_px, rg.font_id, rg.gid);
            }
        }
        xs.push(pen_x);
        pen_x += rg.advance;
        prev = Some((rg.font_id, rg.gid, slot));
        glyphs.push(rg);
    }

    if ellipsize {
        if let Some(mw) = max_w_px {
            if pen_x > mw + 0.5 && !glyphs.is_empty() {
                let ell = rasterize_glyph(base_slot, render_px, '…')
                    .or_else(|| rasterize_glyph(base_slot, render_px, '.'));
                let ell_w = ell.as_ref().map(|g| g.advance).unwrap_or(0.0);
                while !glyphs.is_empty() {
                    let end_x = xs.last().copied().unwrap_or(0.0) + glyphs.last().unwrap().advance;
                    let prefix_w = if glyphs.len() > 1 {
                        xs[glyphs.len() - 1]
                    } else {
                        0.0
                    };
                    if prefix_w + ell_w <= mw + 0.5 || (end_x <= mw + 0.5 && glyphs.len() == chars.len()) {
                        break;
                    }
                    glyphs.pop();
                    xs.pop();
                }
                if let Some(e) = ell {
                    let ex = if glyphs.is_empty() {
                        0.0
                    } else {
                        xs[glyphs.len() - 1] + glyphs[glyphs.len() - 1].advance
                    };
                    xs.push(ex);
                    pen_x = ex + e.advance;
                    glyphs.push(e);
                } else {
                    pen_x = if glyphs.is_empty() {
                        0.0
                    } else {
                        xs[glyphs.len() - 1] + glyphs[glyphs.len() - 1].advance
                    };
                }
            }
        }
    }

    PreparedRun {
        glyphs,
        positions_x: xs,
        width: pen_x,
        ascent: ascent_px,
        height: line_h_px,
    }
}

// ── Software Canvas (`tiny-skia` + `ab_glyph`) ──────────────────────────────

#[derive(Clone)]
struct CanvasState {
    transform: Transform,
    clip: Option<Mask>,
}

pub struct Canvas {
    pixmap: Option<Pixmap>,
    shm_ptr: *mut u8,
    shm_len: usize,
    width: u32,
    height: u32,
    transform: Transform,
    clip: Option<Mask>,
    stack: Vec<CanvasState>,
}

pub type CairoCanvas = Canvas;

impl Canvas {
    pub fn new_image(width: i32, height: i32) -> Self {
        let w = width.max(1) as u32;
        let h = height.max(1) as u32;
        Self {
            pixmap: Pixmap::new(w, h),
            shm_ptr: std::ptr::null_mut(),
            shm_len: 0,
            width: w,
            height: h,
            transform: Transform::identity(),
            clip: None,
            stack: Vec::new(),
        }
    }

    /// Wraps a mutable Wayland ARGB8888 pixel slice (`height * stride` bytes).
    ///
    /// # Safety
    /// Caller must ensure `pixels` remains valid and uniquely referenced until `flush()` / drop.
    pub unsafe fn from_argb32(pixels: &mut [u8], width: i32, height: i32, _stride: i32) -> Self {
        let w = width.max(1) as u32;
        let h = height.max(1) as u32;
        // 1x1 scratch canvases used strictly for text measurement skip heap pixmap allocation.
        let pixmap = if w <= 1 && h <= 1 && pixels.len() <= 4 {
            None
        } else {
            Pixmap::new(w, h)
        };
        Self {
            pixmap,
            shm_ptr: pixels.as_mut_ptr(),
            shm_len: pixels.len(),
            width: w,
            height: h,
            transform: Transform::identity(),
            clip: None,
            stack: Vec::new(),
        }
    }

    pub fn write_png(&mut self, path: &str) -> Result<(), String> {
        let Some(pm) = self.pixmap.as_ref() else {
            return Err("empty surface".into());
        };
        pm.save_png(path)
            .map_err(|e| format!("failed to write PNG `{path}`: {e}"))
    }

    pub fn clear(&mut self) {
        if let Some(pm) = self.pixmap.as_mut() {
            pm.fill(Color::TRANSPARENT);
        }
    }

    pub fn scale(&mut self, sx: f64, sy: f64) {
        self.transform = self.transform.pre_scale(sx as f32, sy as f32);
    }

    pub fn translate(&mut self, tx: f64, ty: f64) {
        self.transform = self.transform.pre_translate(tx as f32, ty as f32);
    }

    pub fn save(&mut self) {
        self.stack.push(CanvasState {
            transform: self.transform,
            clip: self.clip.clone(),
        });
    }

    pub fn restore(&mut self) {
        if let Some(st) = self.stack.pop() {
            self.transform = st.transform;
            self.clip = st.clip;
        }
    }

    pub fn clip_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        let Some(rect) = tiny_skia::Rect::from_xywh(x as f32, y as f32, w.max(0.0) as f32, h.max(0.0) as f32) else {
            return;
        };
        let mut pb = PathBuilder::new();
        pb.push_rect(rect);
        let Some(path) = pb.finish() else {
            return;
        };
        let Some(mut mask) = Mask::new(self.width, self.height) else {
            return;
        };
        mask.fill_path(&path, FillRule::Winding, true, self.transform);
        self.clip = Some(mask);
    }

    pub fn fill_all(&mut self, c: Rgba) {
        if let Some(pm) = self.pixmap.as_mut() {
            pm.fill(c.to_skia_color());
        }
    }

    fn build_rounded_rect(&self, x: f64, y: f64, w: f64, h: f64, r: f64) -> Option<Path> {
        let w = w.max(0.0) as f32;
        let h = h.max(0.0) as f32;
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let x = x as f32;
        let y = y as f32;
        let r = (r as f32).min(w * 0.5).min(h * 0.5).max(0.0);
        let mut pb = PathBuilder::new();
        if r <= 0.01 {
            let rect = tiny_skia::Rect::from_xywh(x, y, w, h)?;
            pb.push_rect(rect);
            return pb.finish();
        }
        let k = r * 0.5522847498_f32;
        pb.move_to(x + r, y);
        pb.line_to(x + w - r, y);
        pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
        pb.line_to(x + w, y + h - r);
        pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
        pb.line_to(x + r, y + h);
        pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
        pb.line_to(x, y + r);
        pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
        pb.close();
        pb.finish()
    }

    pub fn fill_rounded_rect(&mut self, x: f64, y: f64, w: f64, h: f64, r: f64, fill: Rgba) {
        if fill.a <= 0.0 {
            return;
        }
        let Some(path) = self.build_rounded_rect(x, y, w, h, r) else {
            return;
        };
        let Some(pm) = self.pixmap.as_mut() else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(fill.to_skia_color());
        paint.anti_alias = true;
        pm.fill_path(&path, &paint, FillRule::Winding, self.transform, self.clip.as_ref());
    }

    pub fn fill_stroke_rounded_rect(
        &mut self,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        r: f64,
        fill: Rgba,
        stroke: Rgba,
        stroke_w: f64,
    ) {
        let inset = stroke_w * 0.5;
        let sw = (w - stroke_w).max(0.0);
        let sh = (h - stroke_w).max(0.0);
        let sr = (r - inset).max(0.0);
        let Some(path) = self.build_rounded_rect(x + inset, y + inset, sw, sh, sr) else {
            return;
        };
        let Some(pm) = self.pixmap.as_mut() else {
            return;
        };
        if fill.a > 0.0 {
            let mut paint = Paint::default();
            paint.set_color(fill.to_skia_color());
            paint.anti_alias = true;
            pm.fill_path(&path, &paint, FillRule::Winding, self.transform, self.clip.as_ref());
        }
        if stroke.a > 0.0 && stroke_w > 0.0 {
            let mut paint = Paint::default();
            paint.set_color(stroke.to_skia_color());
            paint.anti_alias = true;
            let mut st = Stroke::default();
            st.width = stroke_w as f32;
            pm.stroke_path(&path, &paint, &st, self.transform, self.clip.as_ref());
        }
    }

    pub fn fill_linear_gradient(
        &mut self,
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
        stops: &[(f64, Rgba)],
    ) {
        let Some(pm) = self.pixmap.as_mut() else {
            return;
        };
        let gstops: Vec<GradientStop> = stops
            .iter()
            .map(|(off, c)| GradientStop::new(off.clamp(0.0, 1.0) as f32, c.to_skia_color()))
            .collect();
        let Some(shader) = LinearGradient::new(
            Point::from_xy(x0 as f32, y0 as f32),
            Point::from_xy(x1 as f32, y1 as f32),
            gstops,
            SpreadMode::Pad,
            self.transform,
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.shader = shader;
        paint.blend_mode = BlendMode::SourceOver;
        let rect = tiny_skia::Rect::from_xywh(0.0, 0.0, self.width as f32, self.height as f32)
            .unwrap();
        let mut pb = PathBuilder::new();
        pb.push_rect(rect);
        if let Some(path) = pb.finish() {
            pm.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                self.clip.as_ref(),
            );
        }
    }

    /// Draws UTF-8 text and returns its logical pixel `(width, height)`.
    pub fn draw_text(&mut self, text: &str, font: &str, x: f64, y: f64, color: Rgba) -> (i32, i32) {
        self.draw_text_boxed(text, font, x, y, None, false, false, color)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_aligned(
        &mut self,
        text: &str,
        font: &str,
        rx: f64,
        ry: f64,
        rw: f64,
        rh: f64,
        align_mode: u8,
        ellipsize: bool,
        markup: bool,
        color: Rgba,
    ) -> (i32, i32) {
        let scale = self.transform.sx.max(0.25);
        let run = prepare_text_run(text, font, Some(rw), ellipsize, markup, scale);
        let lw = (run.width / scale).ceil() as f64;
        let lh = (run.height / scale).ceil() as f64;
        let x = match align_mode {
            1 => rx + ((rw - lw) * 0.5).max(0.0),
            2 => rx + (rw - lw).max(0.0),
            _ => rx,
        };
        let y = ry + ((rh - lh) * 0.5).max(0.0);
        self.paint_prepared_run(&run, x, y, color);
        (lw as i32, lh as i32)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_boxed(
        &mut self,
        text: &str,
        font: &str,
        x: f64,
        y: f64,
        max_w: Option<f64>,
        ellipsize: bool,
        markup: bool,
        color: Rgba,
    ) -> (i32, i32) {
        let scale = self.transform.sx.max(0.25);
        let run = prepare_text_run(text, font, max_w, ellipsize, markup, scale);
        self.paint_prepared_run(&run, x, y, color);
        (
            (run.width / scale).ceil() as i32,
            (run.height / scale).ceil() as i32,
        )
    }

    pub fn measure_text(
        &mut self,
        text: &str,
        font: &str,
        max_w: Option<f64>,
        ellipsize: bool,
        markup: bool,
    ) -> (i32, i32) {
        let key_w = max_w.map(|w| (w * 16.0).round() as i64);
        if let Some(hit) = TEXT_SIZE_CACHE.with(|c| {
            c.borrow()
                .get(&(text.to_string(), font.to_string(), key_w, ellipsize, markup))
                .copied()
        }) {
            return hit;
        }
        let scale = self.transform.sx.max(0.25);
        let run = prepare_text_run(text, font, max_w, ellipsize, markup, scale);
        let sz = (
            (run.width / scale).ceil() as i32,
            (run.height / scale).ceil() as i32,
        );
        TEXT_SIZE_CACHE.with(|c| {
            let mut m = c.borrow_mut();
            if m.len() >= 1024 {
                m.clear();
            }
            m.insert(
                (text.to_string(), font.to_string(), key_w, ellipsize, markup),
                sz,
            );
        });
        sz
    }

    fn paint_prepared_run(&mut self, run: &PreparedRun, lx: f64, ly: f64, color: Rgba) {
        if color.a <= 0.0 {
            return;
        }
        let Some(pm) = self.pixmap.as_mut() else {
            return;
        };
        let pm_w = pm.width() as i32;
        let pm_h = pm.height() as i32;
        let data = pm.data_mut();
        let (cr, cg, cb, ca) = color.to_u8();
        let ca = ca as u32;
        let cr = cr as u32;
        let cg = cg as u32;
        let cb = cb as u32;

        let px_x0 = self.transform.tx + (lx as f32) * self.transform.sx;
        let px_base_y = self.transform.ty + (ly as f32) * self.transform.sy + run.ascent;
        let clip_data = self.clip.as_ref().map(|m| m.data());

        for (rg, &gx) in run.glyphs.iter().zip(run.positions_x.iter()) {
            if rg.w == 0 || rg.h == 0 {
                continue;
            }
            let x0 = (px_x0 + gx).round() as i32 + rg.x_off;
            let y0 = px_base_y.round() as i32 + rg.y_off;
            for gy in 0..rg.h as i32 {
                let dy = y0 + gy;
                if dy < 0 || dy >= pm_h {
                    continue;
                }
                let row_off = (gy as usize) * (rg.w as usize);
                let dst_row = (dy as usize) * (pm_w as usize);
                for gx_px in 0..rg.w as i32 {
                    let dx = x0 + gx_px;
                    if dx < 0 || dx >= pm_w {
                        continue;
                    }
                    let cov = rg.cov[row_off + gx_px as usize] as u32;
                    if cov == 0 {
                        continue;
                    }
                    let pixel_idx = dst_row + dx as usize;
                    let cov = if let Some(cd) = clip_data {
                        let m = cd[pixel_idx] as u32;
                        if m == 0 {
                            continue;
                        }
                        (cov * m + 127) / 255
                    } else {
                        cov
                    };
                    let ea = (cov * ca + 127) / 255;
                    if ea == 0 {
                        continue;
                    }
                    let sr = (cr * ea + 127) / 255;
                    let sg = (cg * ea + 127) / 255;
                    let sb = (cb * ea + 127) / 255;
                    let inv_ea = 255 - ea;
                    let off = pixel_idx * 4;
                    data[off] = (sr + ((data[off] as u32 * inv_ea + 127) / 255)).min(255) as u8;
                    data[off + 1] =
                        (sg + ((data[off + 1] as u32 * inv_ea + 127) / 255)).min(255) as u8;
                    data[off + 2] =
                        (sb + ((data[off + 2] as u32 * inv_ea + 127) / 255)).min(255) as u8;
                    data[off + 3] =
                        (ea + ((data[off + 3] as u32 * inv_ea + 127) / 255)).min(255) as u8;
                }
            }
        }
    }

    pub fn draw_line(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, color: Rgba, width: f64) {
        if color.a <= 0.0 || width <= 0.0 {
            return;
        }
        let Some(pm) = self.pixmap.as_mut() else {
            return;
        };
        let mut pb = PathBuilder::new();
        pb.move_to(x0 as f32, y0 as f32);
        pb.line_to(x1 as f32, y1 as f32);
        let Some(path) = pb.finish() else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color(color.to_skia_color());
        paint.anti_alias = true;
        let mut st = Stroke::default();
        st.width = width as f32;
        pm.stroke_path(&path, &paint, &st, self.transform, self.clip.as_ref());
    }

    /// Loads and caches a PNG icon, painting it scaled into `(x, y, size, size)`, with optional tint.
    pub fn draw_png(&mut self, path: &str, x: f64, y: f64, size: f64, tint: Option<Rgba>) -> bool {
        let icon = load_cached_png(path);
        let Some(icon) = icon else {
            return false;
        };
        let Some(pm) = self.pixmap.as_mut() else {
            return false;
        };
        let iw = icon.width() as f64;
        let ih = icon.height() as f64;
        if iw <= 0.0 || ih <= 0.0 {
            return false;
        }
        let s = (size / iw).min(size / ih);
        let dx = x + (size - iw * s) * 0.5;
        let dy = y + (size - ih * s) * 0.5;
        let xf = self
            .transform
            .pre_translate(dx as f32, dy as f32)
            .pre_scale(s as f32, s as f32);
        let paint = PixmapPaint {
            opacity: 1.0,
            blend_mode: BlendMode::SourceOver,
            quality: FilterQuality::Bilinear,
        };
        if let Some(c) = tint {
            let mut tinted = (*icon).clone();
            let (tr, tg, tb, ta) = c.to_u8();
            for px in tinted.data_mut().chunks_exact_mut(4) {
                let a = (px[3] as u32 * ta as u32 + 127) / 255;
                px[0] = ((tr as u32 * a + 127) / 255) as u8;
                px[1] = ((tg as u32 * a + 127) / 255) as u8;
                px[2] = ((tb as u32 * a + 127) / 255) as u8;
                px[3] = a as u8;
            }
            pm.draw_pixmap(0, 0, tinted.as_ref(), &paint, xf, self.clip.as_ref());
        } else {
            pm.draw_pixmap(0, 0, (*icon).as_ref(), &paint, xf, self.clip.as_ref());
        }
        true
    }

    pub fn flush(&mut self) {
        if self.shm_ptr.is_null() {
            return;
        }
        let Some(pm) = self.pixmap.as_ref() else {
            return;
        };
        let src = pm.data();
        let copy_len = src.len().min(self.shm_len) & !3;
        let dst = unsafe { std::slice::from_raw_parts_mut(self.shm_ptr, copy_len) };
        // Convert premultiplied RGBA (`tiny-skia`) -> little-endian ARGB8888 (`[B, G, R, A]`).
        for (s, d) in src[..copy_len].chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }
    }
}

fn load_cached_png(path: &str) -> Option<Arc<Pixmap>> {
    if let Some(hit) = PNG_CACHE.with(|c| c.borrow().get(path).cloned()) {
        return hit;
    }
    let decoded = decode_png_pixmap(path).map(Arc::new);
    PNG_CACHE.with(|c| {
        let mut m = c.borrow_mut();
        if m.len() >= 256 {
            m.clear();
        }
        m.insert(path.to_string(), decoded.clone());
    });
    decoded
}

fn decode_png_pixmap(path: &str) -> Option<Pixmap> {
    let file = fs::File::open(path).ok()?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let mut pm = Pixmap::new(info.width.max(1), info.height.max(1))?;
    let out = pm.data_mut();
    match info.color_type {
        png::ColorType::Rgba => {
            for (s, d) in bytes.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
                let a = s[3] as u32;
                d[0] = ((s[0] as u32 * a + 127) / 255) as u8;
                d[1] = ((s[1] as u32 * a + 127) / 255) as u8;
                d[2] = ((s[2] as u32 * a + 127) / 255) as u8;
                d[3] = a as u8;
            }
        }
        png::ColorType::Rgb => {
            for (s, d) in bytes.chunks_exact(3).zip(out.chunks_exact_mut(4)) {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
                d[3] = 255;
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for (s, d) in bytes.chunks_exact(2).zip(out.chunks_exact_mut(4)) {
                let a = s[1] as u32;
                let g = ((s[0] as u32 * a + 127) / 255) as u8;
                d[0] = g;
                d[1] = g;
                d[2] = g;
                d[3] = a as u8;
            }
        }
        png::ColorType::Grayscale => {
            for (&g, d) in bytes.iter().zip(out.chunks_exact_mut(4)) {
                d[0] = g;
                d[1] = g;
                d[2] = g;
                d[3] = 255;
            }
        }
        png::ColorType::Indexed => return None,
    }
    Some(pm)
}

// ── xkbcommon ───────────────────────────────────────────────────────────────

pub enum xkb_context {}
pub enum xkb_keymap {}
pub enum xkb_state {}

pub const XKB_KEY_BACKSPACE: u32 = 0xff08;
pub const XKB_KEY_TAB: u32 = 0xff09;
pub const XKB_KEY_RETURN: u32 = 0xff0d;
pub const XKB_KEY_ESCAPE: u32 = 0xff1b;
pub const XKB_KEY_HOME: u32 = 0xff50;
pub const XKB_KEY_UP: u32 = 0xff52;
pub const XKB_KEY_DOWN: u32 = 0xff54;
pub const XKB_KEY_PAGE_UP: u32 = 0xff55;
pub const XKB_KEY_PAGE_DOWN: u32 = 0xff56;
pub const XKB_KEY_END: u32 = 0xff57;
pub const XKB_KEY_KP_ENTER: u32 = 0xff8d;

extern "C" {
    fn xkb_context_new(flags: c_int) -> *mut xkb_context;
    fn xkb_context_unref(ctx: *mut xkb_context);
    fn xkb_keymap_new_from_string(
        ctx: *mut xkb_context,
        string: *const c_char,
        format: c_int,
        flags: c_int,
    ) -> *mut xkb_keymap;
    fn xkb_keymap_unref(keymap: *mut xkb_keymap);
    fn xkb_state_new(keymap: *mut xkb_keymap) -> *mut xkb_state;
    fn xkb_state_unref(state: *mut xkb_state);
    fn xkb_state_update_mask(
        state: *mut xkb_state,
        depressed_mods: c_uint,
        latched_mods: c_uint,
        locked_mods: c_uint,
        depressed_layout: c_uint,
        latched_layout: c_uint,
        locked_layout: c_uint,
    ) -> c_int;
    fn xkb_state_key_get_one_sym(state: *mut xkb_state, key: c_uint) -> c_uint;
    fn xkb_state_key_get_utf8(state: *mut xkb_state, key: c_uint, buffer: *mut c_char, size: usize) -> c_int;
    fn xkb_state_mod_name_is_active(state: *mut xkb_state, name: *const c_char, type_: c_uint) -> c_int;
    fn xkb_keysym_get_name(keysym: c_uint, buffer: *mut c_char, size: usize) -> c_int;
}

pub struct Xkb {
    ctx: *mut xkb_context,
    keymap: *mut xkb_keymap,
    state: *mut xkb_state,
}

impl Xkb {
    pub fn new() -> Option<Self> {
        let ctx = unsafe { xkb_context_new(0) };
        if ctx.is_null() {
            return None;
        }
        Some(Self {
            ctx,
            keymap: std::ptr::null_mut(),
            state: std::ptr::null_mut(),
        })
    }

    pub fn load_keymap_str(&mut self, data: &CStr) -> bool {
        let keymap = unsafe { xkb_keymap_new_from_string(self.ctx, data.as_ptr(), 1, 0) };
        if keymap.is_null() {
            return false;
        }
        let state = unsafe { xkb_state_new(keymap) };
        if state.is_null() {
            unsafe { xkb_keymap_unref(keymap) };
            return false;
        }
        unsafe {
            if !self.state.is_null() {
                xkb_state_unref(self.state);
            }
            if !self.keymap.is_null() {
                xkb_keymap_unref(self.keymap);
            }
        }
        self.keymap = keymap;
        self.state = state;
        true
    }

    pub fn update_mods(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        if !self.state.is_null() {
            unsafe {
                xkb_state_update_mask(self.state, depressed, latched, locked, 0, 0, group);
            }
        }
    }

    pub fn key(&self, evdev_keycode: u32) -> (u32, String) {
        if self.state.is_null() {
            return (0, String::new());
        }
        let xkb_code = evdev_keycode + 8;
        let sym = unsafe { xkb_state_key_get_one_sym(self.state, xkb_code) };
        let mut buf = [0u8; 32];
        let n = unsafe {
            xkb_state_key_get_utf8(
                self.state,
                xkb_code,
                buf.as_mut_ptr() as *mut c_char,
                buf.len(),
            )
        };
        let utf8 = if n > 0 {
            let slice = &buf[..(n as usize).min(buf.len() - 1)];
            String::from_utf8_lossy(slice).into_owned()
        } else {
            String::new()
        };
        (sym, utf8)
    }

    pub fn ctrl_active(&self) -> bool {
        if self.state.is_null() {
            return false;
        }
        let name = b"Control\0";
        unsafe { xkb_state_mod_name_is_active(self.state, name.as_ptr() as *const c_char, 8) == 1 }
    }

    pub fn keysym_name(sym: u32) -> String {
        let mut buf = [0u8; 64];
        let n = unsafe { xkb_keysym_get_name(sym, buf.as_mut_ptr() as *mut c_char, buf.len()) };
        if n > 0 {
            let len = (n as usize).min(buf.len() - 1);
            String::from_utf8_lossy(&buf[..len]).into_owned()
        } else {
            format!("0x{sym:x}")
        }
    }
}

impl Drop for Xkb {
    fn drop(&mut self) {
        unsafe {
            if !self.state.is_null() {
                xkb_state_unref(self.state);
            }
            if !self.keymap.is_null() {
                xkb_keymap_unref(self.keymap);
            }
            if !self.ctx.is_null() {
                xkb_context_unref(self.ctx);
            }
        }
    }
}
