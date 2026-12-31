//! One-shot `wlr-layer-shell` window with full placement, output selection,
//! scrim, fractional scaling, slide animation, keyboard & pointer.

use std::ffi::CStr;
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_keyboard::{self, KeyState, KeymapFormat, WlKeyboard};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_pointer::{self, ButtonState, WlPointer};
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::{self, Capability, WlSeat};
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1::{
    self, Capability as BgCapability, ExtBackgroundEffectManagerV1,
};
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::WpCursorShapeDeviceV1;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::ZxdgOutputManagerV1;
use wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_v1::{self, ZxdgOutputV1};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};

use crate::action;
use crate::bundle;
use crate::cursor::{cursor_at, Cursor, CursorRegion};
use crate::event_loop::{self, SignalPipe};
use crate::ffi::{
    CairoCanvas, Rgba, Xkb, XKB_KEY_BACKSPACE, XKB_KEY_DOWN, XKB_KEY_END, XKB_KEY_ESCAPE,
    XKB_KEY_HOME, XKB_KEY_KP_ENTER, XKB_KEY_PAGE_DOWN, XKB_KEY_PAGE_UP, XKB_KEY_RETURN,
    XKB_KEY_TAB, XKB_KEY_UP,
};
use crate::protocol::{ScriptBridge, ScriptCmd, ScriptEvent};
use crate::render::{self, HitKind, HitRegion, UiInteract};
use crate::runtime::Runtime;
use crate::shm::ShmBuffer;
use crate::source::SourceManager;
use crate::spec::{Dim, SlideEdge, WindowKind, WindowSpec};
use crate::state::{format_value, State};
use crate::sys::SysSampler;
use crate::tsx;
use crate::ui::{ActionRef, ResolvedNode, SelectInfo, WindowDef};

pub struct TemplateData {
    pub rt: Runtime,
    pub target_win: Option<String>,
    pub state: State,
    pub sampler: SysSampler,
    pub sources: SourceManager,
    pub next_builtin_tick: Option<Instant>,
    pub pending_open: Option<String>,
}

impl TemplateData {
    /// Renders once at startup to discover the sources and timers in use.
    pub fn from_runtime(
        mut rt: Runtime,
        target_win: Option<String>,
        mut state: State,
    ) -> Result<Self, String> {
        // Single startup pass: `use_source` samples requested /proc & /sys keys lazily on demand.
        rt.render(&mut state, target_win.as_deref())?;
        let sampler = rt.take_sampler();
        let all_cmds = std::collections::HashSet::new();
        let sources = SourceManager::new(&rt.hooks.commands, &all_cmds);
        let next_builtin_tick = if rt.builtins.needs_tick() {
            Some(Instant::now() + Duration::from_millis(rt.builtins.tick_ms()))
        } else {
            None
        };
        Ok(Self {
            rt,
            target_win,
            state,
            sampler,
            sources,
            next_builtin_tick,
            pending_open: None,
        })
    }

    pub fn win(&self) -> &WindowDef {
        &self.rt.win_def
    }

    pub fn nodes(&self) -> &[ResolvedNode] {
        &self.rt.eval_out.nodes
    }

    pub fn select(&self) -> Option<&SelectInfo> {
        self.rt.eval_out.select.as_ref()
    }

    pub fn autofocus_input(&self) -> Option<&str> {
        self.rt.eval_out.autofocus_input.as_deref()
    }

    pub fn run_action(&mut self, act: &ActionRef, args: Vec<serde_json::Value>, default_print: Option<&str>) -> (bool, Option<i32>) {
        match act {
            ActionRef::Chain(s) => {
                let o = action::run_chain(s, &mut self.state, default_print);
                (o.state_changed, o.exit_code)
            }
            ActionRef::Callback(id) => {
                let o = self.rt.invoke_callback(*id, args, &mut self.state);
                if o.open_target.is_some() {
                    self.pending_open = o.open_target;
                }
                (o.state_changed, o.exit_code)
            }
        }
    }

    /// Advances timers, system stats and commands.
    /// Returns (needs redraw, exit code if the layout asked to close).
    pub fn tick_and_poll(&mut self, now: Instant) -> (bool, Option<i32>) {
        let mut dirty = false;
        let mut exit = None;

        let timer_out = self.rt.fire_due_timers(now, &mut self.state);
        if timer_out.state_changed {
            dirty = true;
        }
        if timer_out.exit_code.is_some() {
            exit = timer_out.exit_code;
        }
        if timer_out.open_target.is_some() {
            self.pending_open = timer_out.open_target;
        }

        if let Some(due) = self.next_builtin_tick {
            if now >= due {
                if self.sampler.sample_into(&self.rt.builtins, &mut self.state) {
                    dirty = true;
                }
                self.next_builtin_tick =
                    Some(now + Duration::from_millis(self.rt.builtins.tick_ms()));
            }
        }

        if self.sources.drain_ready(&mut self.state) {
            dirty = true;
        }
        self.sources.spawn_due(now);

        if dirty {
            self.reeval();
        }
        (dirty, exit)
    }

    /// Re-runs the component after its state changed.
    pub fn reeval(&mut self) {
        if let Err(e) = self.rt.render(&mut self.state, self.target_win.as_deref()) {
            eprintln!("error: {e}");
        }
        self.sources.sync_defs(&self.rt.hooks.commands);
        if self.next_builtin_tick.is_none() && self.rt.builtins.needs_tick() {
            self.next_builtin_tick =
                Some(Instant::now() + Duration::from_millis(self.rt.builtins.tick_ms()));
        }
    }

    pub fn next_timeout_ms(&self, now: Instant) -> Option<i32> {
        let b = self.next_builtin_tick.map(|due| {
            due.saturating_duration_since(now)
                .as_millis()
                .min(i32::MAX as u128) as i32
        });
        let s = self.sources.next_timeout_ms(now);
        let t = self.rt.hooks.next_timer_ms(now);
        [b, s, t].into_iter().flatten().min()
    }
}

#[derive(Default)]
struct OutputInfo {
    wl: Option<WlOutput>,
    xdg: Option<ZxdgOutputV1>,
    name: Option<String>,
    mode_w: i32,
    mode_h: i32,
    scale: i32,
    logical_w: i32,
    logical_h: i32,
}

impl OutputInfo {
    fn logical_size(&self) -> (i32, i32) {
        if self.logical_w > 0 && self.logical_h > 0 {
            (self.logical_w, self.logical_h)
        } else {
            let s = self.scale.max(1);
            (self.mode_w / s, self.mode_h / s)
        }
    }
}

struct Globals {
    compositor: Option<WlCompositor>,
    shm: Option<WlShm>,
    layer_shell: Option<ZwlrLayerShellV1>,
    viewporter: Option<WpViewporter>,
    fractional_mgr: Option<WpFractionalScaleManagerV1>,
    xdg_output_mgr: Option<ZxdgOutputManagerV1>,
    bg_effect_mgr: Option<ExtBackgroundEffectManagerV1>,
    blur_supported: bool,
    /// Absent on compositors without `cursor-shape-v1`; cursors are then left alone.
    cursor_mgr: Option<WpCursorShapeManagerV1>,
    seat: Option<WlSeat>,
    outputs: Vec<OutputInfo>,
}

struct App {
    spec: WindowSpec,
    template: Option<TemplateData>,
    script: Option<ScriptBridge>,
    pending_vars: serde_json::Map<String, serde_json::Value>,
    surfaces_created: bool,
    globals: Globals,
    xkb: Option<Xkb>,
    keyboard: Option<WlKeyboard>,
    pointer: Option<WlPointer>,

    // Main surface
    main_surface: Option<WlSurface>,
    main_layer: Option<ZwlrLayerSurfaceV1>,
    main_viewport: Option<WpViewport>,
    main_frac: Option<WpFractionalScaleV1>,
    main_bg_effect: Option<ExtBackgroundEffectSurfaceV1>,
    main_bufs: Vec<ShmBuffer>,
    main_configured: bool,
    logical_w: i32,
    logical_h: i32,
    scale_120: u32, // 120 = 1.0x, 150 = 1.25x, 240 = 2.0x
    got_fractional: bool,

    // Slide animation state
    slide_edge: SlideEdge,
    slide_start: Option<Instant>,

    // Click-outside / dim scrim surface
    scrim_surface: Option<WlSurface>,
    scrim_layer: Option<ZwlrLayerSurfaceV1>,
    scrim_viewport: Option<WpViewport>,
    scrim_buf: Option<ShmBuffer>,
    scrim_configured: bool,
    scrim_w: i32,
    scrim_h: i32,

    pointer_on_scrim: bool,
    pointer_on_main: bool,
    scroll_acc: f64,
    ui: UiInteract,
    hits: Vec<HitRegion>,

    // Mouse cursor
    cursors: Vec<CursorRegion>,
    cursor_device: Option<WpCursorShapeDeviceV1>,
    /// Serial of the last `wl_pointer.enter`; required to change the cursor.
    pointer_serial: u32,
    /// Last cursor sent since that `enter`, to avoid repeating requests.
    cursor_sent: Option<Cursor>,
    needs_redraw: bool,
    first_frame_logged: bool,
    start: Instant,
    exit_code: Option<i32>,
}

impl App {
    fn new(
        spec: WindowSpec,
        template: Option<TemplateData>,
        script: Option<ScriptBridge>,
        start: Instant,
    ) -> Self {
        let slide_edge = if spec.slide_ms > 0
            && matches!(spec.kind, WindowKind::Panel | WindowKind::Popup)
        {
            SlideEdge::from_anchor(spec.anchor)
        } else {
            SlideEdge::None
        };
        let mut ui = UiInteract::default();
        if let Some(tpl) = &template {
            ui.focused_input = tpl.autofocus_input().map(ToString::to_string);
        }
        Self {
            spec,
            template,
            script,
            pending_vars: serde_json::Map::new(),
            surfaces_created: false,
            globals: Globals {
                compositor: None,
                shm: None,
                layer_shell: None,
                viewporter: None,
                fractional_mgr: None,
                xdg_output_mgr: None,
                bg_effect_mgr: None,
                blur_supported: false,
                cursor_mgr: None,
                seat: None,
                outputs: Vec::new(),
            },
            xkb: Xkb::new(),
            keyboard: None,
            pointer: None,
            main_surface: None,
            main_layer: None,
            main_viewport: None,
            main_frac: None,
            main_bg_effect: None,
            main_bufs: Vec::new(),
            main_configured: false,
            logical_w: 0,
            logical_h: 0,
            scale_120: 120,
            got_fractional: false,
            slide_edge,
            slide_start: None,
            scrim_surface: None,
            scrim_layer: None,
            scrim_viewport: None,
            scrim_buf: None,
            scrim_configured: false,
            scrim_w: 1,
            scrim_h: 1,
            pointer_on_scrim: false,
            pointer_on_main: false,
            scroll_acc: 0.0,
            ui,
            hits: Vec::new(),
            cursors: Vec::new(),
            cursor_device: None,
            pointer_serial: 0,
            cursor_sent: None,
            needs_redraw: true,
            first_frame_logged: false,
            start,
            exit_code: None,
        }
    }

    fn scale(&self) -> f64 {
        self.scale_120 as f64 / 120.0
    }

    fn query_xdg_outputs(&mut self, qh: &QueueHandle<Self>) {
        let Some(mgr) = self.globals.xdg_output_mgr.clone() else {
            return;
        };
        for (idx, out) in self.globals.outputs.iter_mut().enumerate() {
            if out.xdg.is_none() {
                if let Some(wl) = &out.wl {
                    out.xdg = Some(mgr.get_xdg_output(wl, qh, idx));
                }
            }
        }
    }

    fn target_output(&self) -> Option<&OutputInfo> {
        if let Some(want) = &self.spec.output {
            if let Some(found) = self
                .globals
                .outputs
                .iter()
                .find(|o| o.name.as_deref() == Some(want.as_str()))
            {
                return Some(found);
            }
        }
        None
    }

    fn fallback_output_size(&self) -> (i32, i32) {
        if let Some(out) = self.target_output() {
            let (w, h) = out.logical_size();
            if w > 0 && h > 0 {
                return (w, h);
            }
        }
        for out in &self.globals.outputs {
            let (w, h) = out.logical_size();
            if w > 0 && h > 0 {
                return (w, h);
            }
        }
        (0, 0)
    }

    fn has_scrim(&self) -> bool {
        self.spec.dim > 0.0 || self.spec.click_outside
    }

    /// Creates the layer-shell surfaces: the window and the click-outside scrim.
    fn init_surfaces(&mut self, qh: &QueueHandle<Self>) -> Result<(), String> {
        let compositor = self
            .globals
            .compositor
            .clone()
            .ok_or("missing wl_compositor")?;
        let layer_shell = self
            .globals
            .layer_shell
            .clone()
            .ok_or("compositor does not support zwlr_layer_shell_v1")?;

        if let Some(want) = &self.spec.output {
            if self.target_output().is_none() {
                let avail: Vec<&str> = self
                    .globals
                    .outputs
                    .iter()
                    .filter_map(|o| o.name.as_deref())
                    .collect();
                eprintln!(
                    "warn: output `{want}` not found (available: {}), using focused output",
                    if avail.is_empty() {
                        "none".to_string()
                    } else {
                        avail.join(", ")
                    }
                );
            }
        }
        let target_wl = self.target_output().and_then(|o| o.wl.clone());

        // Scrim sits below Overlay main surface whenever dim > 0 or click-outside is enabled.
        if self.has_scrim() {
            let s_surf = compositor.create_surface(qh, ());
            let s_layer = layer_shell.get_layer_surface(
                &s_surf,
                target_wl.as_ref(),
                self.spec.layer.to_wlr(),
                format!("apanel-scrim-{}", self.spec.name),
                qh,
                (),
            );
            s_layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
            s_layer.set_exclusive_zone(-1);
            s_layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            if let Some(vp) = &self.globals.viewporter {
                self.scrim_viewport = Some(vp.get_viewport(&s_surf, qh, ()));
            }
            s_surf.commit();
            self.scrim_surface = Some(s_surf);
            self.scrim_layer = Some(s_layer);
        }

        // Resolve requested logical size against output extent (for `%` dims).
        let (out_w, out_h) = self.fallback_output_size();
        let req_w = match self.spec.width {
            Dim::Auto if self.spec.kind == WindowKind::Popup => 520,
            other => other.resolve(out_w),
        };
        let mut req_h = self.spec.height.resolve(out_h);
        if req_h == 0 && self.spec.kind == WindowKind::Popup {
            if let Some(tpl) = &self.template {
                let mut scratch = [0u8; 4];
                let mut c = unsafe { CairoCanvas::from_argb32(&mut scratch, 1, 1, 4) };
                req_h = render::measure_window_height(&mut c, tpl.win(), tpl.nodes(), req_w as f64)
                    as i32;
            }
        }
        self.logical_w = req_w;
        self.logical_h = req_h;

        let m_surf = compositor.create_surface(qh, ());
        let m_layer = layer_shell.get_layer_surface(
            &m_surf,
            target_wl.as_ref(),
            self.spec.layer.to_wlr(),
            format!("apanel-{}", self.spec.name),
            qh,
            (),
        );
        m_layer.set_anchor(self.spec.anchor);
        m_layer.set_size(req_w.max(0) as u32, req_h.max(0) as u32);
        m_layer.set_margin(
            self.spec.margin.top,
            self.spec.margin.right,
            self.spec.margin.bottom,
            self.spec.margin.left,
        );
        m_layer.set_exclusive_zone(self.spec.exclusive);
        m_layer.set_keyboard_interactivity(self.spec.focus.to_wlr());

        if let Some(vp) = &self.globals.viewporter {
            self.main_viewport = Some(vp.get_viewport(&m_surf, qh, ()));
        }
        if let Some(fm) = &self.globals.fractional_mgr {
            self.main_frac = Some(fm.get_fractional_scale(&m_surf, qh, ()));
        }

        self.main_surface = Some(m_surf);
        self.main_layer = Some(m_layer);
        self.sync_blur_region(qh);
        if let Some(s) = &self.main_surface {
            s.commit();
        }
        self.surfaces_created = true;
        Ok(())
    }

    fn sync_blur_region(&mut self, qh: &QueueHandle<Self>) {
        let Some(surf) = &self.main_surface else {
            return;
        };
        if !self.spec.blur {
            if let Some(eff) = &self.main_bg_effect {
                eff.set_blur_region(None);
            }
            return;
        }
        if !self.globals.blur_supported {
            return;
        }
        if self.main_bg_effect.is_none() {
            if let Some(mgr) = &self.globals.bg_effect_mgr {
                self.main_bg_effect = Some(mgr.get_background_effect(surf, qh, ()));
            }
        }
        if let (Some(eff), Some(comp)) = (&self.main_bg_effect, &self.globals.compositor) {
            let w = self.logical_w.max(1);
            let h = self.logical_h.max(1);
            let region = comp.create_region(qh, ());
            // Regions only hold rectangles, so follow the window's corners row by row.
            let radius = self.template.as_ref().map_or(0.0, |t| t.win().radius);
            for (x, y, rw, rh) in rounded_region(w, h, radius) {
                region.add(x, y, rw, rh);
            }
            eff.set_blur_region(Some(&region));
            region.destroy();
        }
    }

    fn resolve_requested_size(&self) -> (i32, i32) {
        let (out_w, out_h) = self.fallback_output_size();
        let req_w = match self.spec.width {
            Dim::Auto if self.spec.kind == WindowKind::Popup => 520,
            other => other.resolve(out_w),
        };
        let mut req_h = self.spec.height.resolve(out_h);
        if req_h == 0 && self.spec.kind == WindowKind::Popup {
            if let Some(tpl) = &self.template {
                let mut scratch = [0u8; 4];
                let mut c = unsafe { CairoCanvas::from_argb32(&mut scratch, 1, 1, 4) };
                req_h = render::measure_window_height(&mut c, tpl.win(), tpl.nodes(), req_w as f64)
                    as i32;
            }
        }
        (req_w, req_h)
    }

    /// Applies one command received from an `apanel run` script.
    fn apply_script_cmd(&mut self, cmd: ScriptCmd, qh: &QueueHandle<Self>) -> Result<(), String> {
        match cmd {
            ScriptCmd::LayoutFile { file, window } => {
                let script_dir = self.script.as_ref().and_then(|s| s.script_dir.as_ref());
                let path = resolve_script_layout(&file, script_dir);
                let module = tsx::load_module(&path)?;
                self.install_module(module, window.as_deref(), qh)?;
            }
            ScriptCmd::LayoutSource { src, window } => {
                let module = tsx::parse_tsx("<script>", &src)?;
                self.install_module(module, window.as_deref(), qh)?;
            }
            ScriptCmd::SetVar { var, value } => {
                if let Some(tpl) = &mut self.template {
                    tpl.state.set(var, value);
                    tpl.reeval();
                    self.needs_redraw = true;
                } else {
                    self.pending_vars.insert(var, value);
                }
            }
            ScriptCmd::SetBatch(map) => {
                if let Some(tpl) = &mut self.template {
                    for (k, v) in map {
                        tpl.state.set(k, v);
                    }
                    tpl.reeval();
                    self.needs_redraw = true;
                } else {
                    for (k, v) in map {
                        self.pending_vars.insert(k, v);
                    }
                }
            }
            ScriptCmd::Close { result } => {
                if let Some(val) = result {
                    let s = format_value(&val);
                    let mut out = io::stdout().lock();
                    let _ = writeln!(out, "{s}");
                    let _ = out.flush();
                }
                self.exit_code = Some(0);
            }
        }
        Ok(())
    }

    fn install_module(
        &mut self,
        module: tsx::Module,
        target_win: Option<&str>,
        qh: &QueueHandle<Self>,
    ) -> Result<(), String> {
        let rt = Runtime::new(module)?;
        self.install_runtime(rt, target_win, qh)
    }

    fn install_runtime(
        &mut self,
        rt: Runtime,
        target_win: Option<&str>,
        qh: &QueueHandle<Self>,
    ) -> Result<(), String> {
        let mut st = State::with_builtins();
        for (k, v) in std::mem::take(&mut self.pending_vars) {
            st.set(k, v);
        }
        let mut tpl = TemplateData::from_runtime(rt, target_win.map(ToString::to_string), st)?;
        tpl.sources.spawn_due(Instant::now());

        let mut new_spec = tpl.win().spec.clone();
        new_spec.bench = self.spec.bench;
        if self.spec.output.is_some() {
            new_spec.output = self.spec.output.clone();
        }

        self.ui.focused_input = tpl.autofocus_input().map(ToString::to_string);
        self.ui.hovered = None;
        self.ui.pressed = None;
        self.spec = new_spec;
        let replacing = self.surfaces_created;
        self.slide_edge = if !replacing
            && self.spec.slide_ms > 0
            && matches!(self.spec.kind, WindowKind::Panel | WindowKind::Popup)
        {
            SlideEdge::from_anchor(self.spec.anchor)
        } else {
            SlideEdge::None
        };
        if replacing {
            self.slide_start = None;
        }
        self.template = Some(tpl);

        if !self.surfaces_created {
            self.init_surfaces(qh)?;
        } else {
            let (req_w, req_h) = self.resolve_requested_size();
            if req_w != self.logical_w || req_h != self.logical_h {
                self.logical_w = req_w;
                self.logical_h = req_h;
                if let Some(layer) = &self.main_layer {
                    layer.set_anchor(self.spec.anchor);
                    layer.set_size(req_w.max(0) as u32, req_h.max(0) as u32);
                    layer.set_margin(
                        self.spec.margin.top,
                        self.spec.margin.right,
                        self.spec.margin.bottom,
                        self.spec.margin.left,
                    );
                    layer.set_exclusive_zone(self.spec.exclusive);
                    layer.set_keyboard_interactivity(self.spec.focus.to_wlr());
                }
                if let Some(surf) = &self.main_surface {
                    surf.commit();
                }
            }
            self.sync_blur_region(qh);
            self.needs_redraw = true;
        }
        Ok(())
    }

    /// Swaps the open window for another layout without restarting.
    fn replace_with_target(&mut self, target: &str, qh: &QueueHandle<Self>) -> Result<(), String> {
        let first = target.split_whitespace().next().unwrap_or(target);
        let (file_part, win_part) = if let Some((a, b)) = first.rsplit_once(':') {
            if !a.is_empty() && !b.contains('/') {
                (a, Some(b))
            } else {
                (first, None)
            }
        } else {
            (first, None)
        };
        if let Some(b) = bundle::self_bundle() {
            if let Some(mod_bc) = b.find(file_part) {
                let rt = Runtime::from_bytecode(&b.shim_bc, mod_bc)?;
                return self.install_runtime(rt, win_part, qh);
            }
        }
        let path = tsx::resolve_tsx_path(file_part);
        let module = tsx::load_module(&path)?;
        self.install_module(module, win_part, qh)
    }

    /// Re-apply percentage size once the scrim tells us exact logical output dimensions.
    fn maybe_refine_pct_size(&mut self) {
        if !matches!(self.spec.width, Dim::Pct(_)) && !matches!(self.spec.height, Dim::Pct(_)) {
            return;
        }
        let Some(layer) = &self.main_layer else {
            return;
        };
        let mut changed = false;
        let mut nw = self.logical_w;
        let mut nh = self.logical_h;
        if let Dim::Pct(_) = self.spec.width {
            let resolved = self.spec.width.resolve(self.scrim_w);
            if resolved > 0 && resolved != nw {
                nw = resolved;
                changed = true;
            }
        }
        if let Dim::Pct(_) = self.spec.height {
            let resolved = self.spec.height.resolve(self.scrim_h);
            if resolved > 0 && resolved != nh {
                nh = resolved;
                changed = true;
            }
        }
        if changed {
            layer.set_size(nw.max(0) as u32, nh.max(0) as u32);
            if let Some(surf) = &self.main_surface {
                surf.commit();
            }
        }
    }

    /// Returns `(progress, is_animating)` where `progress` in `0.0..=1.0` uses ease-out cubic.
    fn slide_progress(&mut self) -> (f64, bool) {
        if self.slide_edge == SlideEdge::None || self.spec.slide_ms == 0 {
            return (1.0, false);
        }
        let start = *self.slide_start.get_or_insert_with(Instant::now);
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        let dur = self.spec.slide_ms as f64;
        if elapsed >= dur {
            return (1.0, false);
        }
        let t = (elapsed / dur).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        (eased, true)
    }

    fn poll_timeout_ms(&self) -> i32 {
        let mut best: Option<i32> = None;
        if self.slide_edge != SlideEdge::None && self.spec.slide_ms > 0 {
            if let Some(start) = self.slide_start {
                if start.elapsed().as_millis() < self.spec.slide_ms as u128 {
                    best = Some(8); // ~120 Hz cap during slide animation; drops once done
                }
            }
        }
        if let Some(tpl) = &self.template {
            if let Some(t) = tpl.next_timeout_ms(Instant::now()) {
                best = Some(match best {
                    Some(cur) => cur.min(t),
                    None => t,
                });
            }
        }
        best.unwrap_or(-1)
    }

    fn render_scrim(&mut self, qh: &QueueHandle<Self>) -> io::Result<()> {
        if !self.scrim_configured {
            return Ok(());
        }
        let (Some(shm), Some(surf)) = (self.globals.shm.clone(), self.scrim_surface.clone()) else {
            return Ok(());
        };
        // Keep alpha >= 1/255 so compositors never skip pointer clicks on dim-less popups.
        let alpha = self.spec.dim.clamp(1.0 / 255.0, 1.0);
        let buf = match &mut self.scrim_buf {
            Some(b) => {
                b.ensure_size(qh, 1, 1)?;
                b
            }
            None => {
                self.scrim_buf = Some(ShmBuffer::new(&shm, qh, 1, 1)?);
                self.scrim_buf.as_mut().unwrap()
            }
        };
        {
            let (bw, bh, bs) = (buf.width, buf.height, buf.stride);
            let mut canvas = unsafe { CairoCanvas::from_argb32(buf.pixels_mut(), bw, bh, bs) };
            canvas.fill_all(Rgba::new(0.0, 0.0, 0.0, alpha));
            canvas.flush();
        }
        if let Some(scrim_vp) = &self.scrim_viewport {
            scrim_vp.set_destination(self.scrim_w.max(1), self.scrim_h.max(1));
            surf.attach(Some(&buf.buffer), 0, 0);
            surf.damage_buffer(0, 0, 1, 1);
            surf.commit();
        } else {
            buf.ensure_size(qh, self.scrim_w.max(1), self.scrim_h.max(1))?;
            let (bw, bh, bs) = (buf.width, buf.height, buf.stride);
            let mut canvas = unsafe { CairoCanvas::from_argb32(buf.pixels_mut(), bw, bh, bs) };
            canvas.fill_all(Rgba::new(0.0, 0.0, 0.0, alpha));
            canvas.flush();
            surf.attach(Some(&buf.buffer), 0, 0);
            surf.damage_buffer(0, 0, bw, bh);
            surf.commit();
        }
        Ok(())
    }

    /// Shows the cursor that belongs to whatever is under the pointer.
    fn update_cursor(&mut self, qh: &QueueHandle<Self>) {
        // While dragging a slider, keep its cursor even outside its bounds.
        if !(self.pointer_on_main || self.pointer_on_scrim) || self.ui.dragging_slider.is_some() {
            return;
        }
        let (Some(pointer), Some(mgr)) = (&self.pointer, &self.globals.cursor_mgr) else {
            return;
        };
        let wanted = if self.pointer_on_main {
            cursor_at(&self.cursors, self.ui.px, self.ui.py)
        } else {
            Cursor::ARROW
        };
        if self.cursor_sent == Some(wanted) {
            return;
        }
        match wanted {
            Cursor::Hidden => pointer.set_cursor(self.pointer_serial, None, 0, 0),
            Cursor::Shape(shape) => self
                .cursor_device
                .get_or_insert_with(|| mgr.get_pointer(pointer, qh, ()))
                .set_shape(self.pointer_serial, shape),
        }
        self.cursor_sent = Some(wanted);
    }

    /// Draws the window into a shared-memory buffer and commits it.
    fn render_main(&mut self, qh: &QueueHandle<Self>) -> io::Result<()> {
        if !self.main_configured || !self.needs_redraw {
            return Ok(());
        }
        let (Some(shm), Some(surf)) = (self.globals.shm.clone(), self.main_surface.clone()) else {
            return Ok(());
        };
        let scale = self.scale();
        let lw = self.logical_w.max(1);
        let lh = self.logical_h.max(1);
        let pw = ((lw as f64) * scale).round().max(1.0) as i32;
        let ph = ((lh as f64) * scale).round().max(1.0) as i32;
        let (progress, animating) = self.slide_progress();

        let buf_idx = if let Some(idx) = self.main_bufs.iter().position(|b| !b.busy) {
            self.main_bufs[idx].ensure_size(qh, pw, ph)?;
            idx
        } else if self.main_bufs.len() < 3 {
            self.main_bufs.push(ShmBuffer::new(&shm, qh, pw, ph)?);
            self.main_bufs.len() - 1
        } else {
            // Compositor still holds all buffers; wait for WlBuffer::Release before redrawing.
            return Ok(());
        };
        let buf = &mut self.main_bufs[buf_idx];
        let need_clear = !std::mem::replace(&mut buf.fresh, false);

        let mut new_hits: Option<(Vec<HitRegion>, Vec<CursorRegion>)> = None;
        {
            let (bw, bh, bs) = (buf.width, buf.height, buf.stride);
            let mut canvas = unsafe { CairoCanvas::from_argb32(buf.pixels_mut(), bw, bh, bs) };
            if need_clear {
                canvas.clear();
            }
            canvas.scale(scale, scale);

            let fw = lw as f64;
            let fh = lh as f64;
            match self.spec.kind {
                WindowKind::Corner => render::draw_corner(&mut canvas, &self.spec, fw, fh),
                WindowKind::Panel => {
                    let (dx, dy) = match self.slide_edge {
                        SlideEdge::Left => (-(1.0 - progress) * fw, 0.0),
                        SlideEdge::Right => ((1.0 - progress) * fw, 0.0),
                        SlideEdge::Top => (0.0, -(1.0 - progress) * fh),
                        SlideEdge::Bottom => (0.0, (1.0 - progress) * fh),
                        SlideEdge::None => (0.0, 0.0),
                    };
                    canvas.save();
                    canvas.clip_rect(0.0, 0.0, fw, fh);
                    canvas.translate(dx, dy);
                    if let Some(tpl) = &self.template {
                        let (mut h, mut c) = render::draw_window_tree(
                            &mut canvas,
                            tpl.win(),
                            &tpl.rt.theme,
                            tpl.nodes(),
                            fw,
                            fh,
                            &self.ui,
                        );
                        for reg in &mut h {
                            reg.rect.x += dx;
                            reg.rect.y += dy;
                        }
                        for reg in &mut c {
                            reg.rect.x += dx;
                            reg.rect.y += dy;
                        }
                        new_hits = Some((h, c));
                    } else {
                        canvas.fill_stroke_rounded_rect(
                            0.0,
                            0.0,
                            fw,
                            fh,
                            0.0,
                            Rgba::hex(0x14161b, 0.96),
                            Rgba::hex(0x2a2f3a, 1.0),
                            1.0,
                        );
                        draw_smoke_content(&mut canvas, &self.spec, lw, lh, scale);
                    }
                    canvas.restore();
                }
                WindowKind::Popup => {
                    let (dx, dy) = match self.slide_edge {
                        SlideEdge::Left => (-(1.0 - progress) * fw, 0.0),
                        SlideEdge::Right => ((1.0 - progress) * fw, 0.0),
                        SlideEdge::Top => (0.0, -(1.0 - progress) * fh),
                        SlideEdge::Bottom => (0.0, (1.0 - progress) * fh),
                        SlideEdge::None => (0.0, 0.0),
                    };
                    if dx != 0.0 || dy != 0.0 {
                        canvas.save();
                        canvas.clip_rect(0.0, 0.0, fw, fh);
                        canvas.translate(dx, dy);
                    }
                    if let Some(tpl) = &self.template {
                        let (mut h, mut c) = render::draw_window_tree(
                            &mut canvas,
                            tpl.win(),
                            &tpl.rt.theme,
                            tpl.nodes(),
                            fw,
                            fh,
                            &self.ui,
                        );
                        if dx != 0.0 || dy != 0.0 {
                            for reg in &mut h {
                                reg.rect.x += dx;
                                reg.rect.y += dy;
                            }
                            for reg in &mut c {
                                reg.rect.x += dx;
                                reg.rect.y += dy;
                            }
                        }
                        new_hits = Some((h, c));
                    } else {
                        canvas.fill_stroke_rounded_rect(
                            0.0,
                            0.0,
                            fw,
                            fh,
                            14.0,
                            Rgba::hex(0x14161b, 0.97),
                            Rgba::hex(0x2a2f3a, 1.0),
                            1.5,
                        );
                        draw_smoke_content(&mut canvas, &self.spec, lw, lh, scale);
                    }
                    if dx != 0.0 || dy != 0.0 {
                        canvas.restore();
                    }
                }
            }
            canvas.flush();
        }
        if let Some((hits, cursors)) = new_hits {
            self.hits = hits;
            self.cursors = cursors;
            // The content under a motionless pointer may have changed.
            self.update_cursor(qh);
        }

        if let Some(vp) = &self.main_viewport {
            vp.set_destination(lw, lh);
        } else {
            surf.set_buffer_scale(scale.round().max(1.0) as i32);
        }
        let buf = &mut self.main_bufs[buf_idx];
        buf.busy = true;
        surf.attach(Some(&buf.buffer), 0, 0);
        surf.damage_buffer(0, 0, pw, ph);
        surf.commit();

        self.needs_redraw = animating;

        if self.spec.bench && !self.first_frame_logged {
            self.first_frame_logged = true;
            let elapsed_ms = self.start.elapsed().as_secs_f64() * 1000.0;
            let rss_kb = read_vm_rss_kb().unwrap_or(0);
            eprintln!(
                "bench: first_frame={elapsed_ms:.2}ms rss={:.2}MB ({rss_kb} kB) scale={scale:.2} logical={lw}x{lh} buf={pw}x{ph}",
                rss_kb as f64 / 1024.0
            );
        }
        Ok(())
    }
}

fn draw_smoke_content(canvas: &mut CairoCanvas, spec: &WindowSpec, lw: i32, lh: i32, scale: f64) {
    let fg = Rgba::hex(0xe6e6e6, 1.0);
    let accent = Rgba::hex(spec.accent_rgb, 1.0);
    let muted = Rgba::hex(0x8a92a6, 1.0);
    let kind = match spec.kind {
        WindowKind::Panel => "panel",
        WindowKind::Popup => "popup",
        WindowKind::Corner => "corner",
    };
    canvas.draw_text("apanel", "Sans Bold 20", 24.0, 22.0, fg);
    canvas.draw_text(
        &format!("{} · {kind} · {lw}×{lh} @ {scale:.2}x", spec.name),
        "Sans 11",
        24.0,
        56.0,
        accent,
    );
    let out = spec.output.as_deref().unwrap_or("focused");
    canvas.draw_text(
        &format!("output: {out} · dim: {:.2} · slide: {}ms", spec.dim, spec.slide_ms),
        "Sans 10",
        24.0,
        82.0,
        muted,
    );
    canvas.draw_text(
        "Phase 1 window ready — Esc or click outside to close",
        "Sans 10",
        24.0,
        106.0,
        muted,
    );
}

fn read_vm_rss_kb() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

// ── Wayland Dispatch ────────────────────────────────────────────────────────

impl Dispatch<WlRegistry, ()> for App {
    fn event(
        state: &mut Self,
        reg: &WlRegistry,
        event: wayland_client::protocol::wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wayland_client::protocol::wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.globals.compositor = Some(reg.bind(name, version.min(6), qh, ()));
                }
                "wl_shm" => {
                    state.globals.shm = Some(reg.bind(name, version.min(1), qh, ()));
                }
                "zwlr_layer_shell_v1" => {
                    state.globals.layer_shell = Some(reg.bind(name, version.min(4), qh, ()));
                }
                "wp_viewporter" => {
                    state.globals.viewporter = Some(reg.bind(name, version.min(1), qh, ()));
                }
                "wp_fractional_scale_manager_v1" => {
                    state.globals.fractional_mgr = Some(reg.bind(name, version.min(1), qh, ()));
                }
                "zxdg_output_manager_v1" => {
                    state.globals.xdg_output_mgr = Some(reg.bind(name, version.min(3), qh, ()));
                }
                "ext_background_effect_manager_v1" => {
                    state.globals.bg_effect_mgr = Some(reg.bind(name, version.min(1), qh, ()));
                }
                "wp_cursor_shape_manager_v1" => {
                    state.globals.cursor_mgr = Some(reg.bind(name, version.min(1), qh, ()));
                }
                "wl_seat" => {
                    state.globals.seat = Some(reg.bind(name, version.min(7), qh, ()));
                }
                "wl_output" => {
                    let idx = state.globals.outputs.len();
                    let wl: WlOutput = reg.bind(name, version.min(4), qh, idx);
                    state.globals.outputs.push(OutputInfo {
                        wl: Some(wl),
                        scale: 1,
                        ..Default::default()
                    });
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlOutput, usize> for App {
    fn event(
        state: &mut Self,
        _: &WlOutput,
        event: wl_output::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(out) = state.globals.outputs.get_mut(*idx) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => out.name = Some(name),
            wl_output::Event::Mode {
                flags,
                width,
                height,
                ..
            } => {
                if let WEnum::Value(f) = flags {
                    if f.contains(wl_output::Mode::Current) {
                        out.mode_w = width;
                        out.mode_h = height;
                    }
                }
            }
            wl_output::Event::Scale { factor } => out.scale = factor.max(1),
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, usize> for App {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(out) = state.globals.outputs.get_mut(*idx) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::Name { name } => out.name = Some(name),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                out.logical_w = width;
                out.logical_h = height;
            }
            _ => {}
        }
    }
}

impl Dispatch<WlCompositor, ()> for App {
    fn event(_: &mut Self, _: &WlCompositor, _: wayland_client::protocol::wl_compositor::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WlShm, ()> for App {
    fn event(_: &mut Self, _: &WlShm, _: wayland_client::protocol::wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WlShmPool, ()> for App {
    fn event(_: &mut Self, _: &WlShmPool, _: wayland_client::protocol::wl_shm_pool::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WlBuffer, ()> for App {
    fn event(
        state: &mut Self,
        proxy: &WlBuffer,
        event: wayland_client::protocol::wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(
            event,
            wayland_client::protocol::wl_buffer::Event::Release
        ) {
            for buf in &mut state.main_bufs {
                if buf.buffer == *proxy {
                    buf.busy = false;
                }
            }
            if let Some(buf) = &mut state.scrim_buf {
                if buf.buffer == *proxy {
                    buf.busy = false;
                }
            }
        }
    }
}
impl Dispatch<ZwlrLayerShellV1, ()> for App {
    fn event(_: &mut Self, _: &ZwlrLayerShellV1, _: wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WpCursorShapeManagerV1, ()> for App {
    fn event(_: &mut Self, _: &WpCursorShapeManagerV1, _: wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WpCursorShapeDeviceV1, ()> for App {
    fn event(_: &mut Self, _: &WpCursorShapeDeviceV1, _: wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WpViewporter, ()> for App {
    fn event(_: &mut Self, _: &WpViewporter, _: wayland_protocols::wp::viewporter::client::wp_viewporter::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WpViewport, ()> for App {
    fn event(_: &mut Self, _: &WpViewport, _: wayland_protocols::wp::viewporter::client::wp_viewport::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WpFractionalScaleManagerV1, ()> for App {
    fn event(_: &mut Self, _: &WpFractionalScaleManagerV1, _: wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ZxdgOutputManagerV1, ()> for App {
    fn event(_: &mut Self, _: &ZxdgOutputManagerV1, _: wayland_protocols::xdg::xdg_output::zv1::client::zxdg_output_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WlRegion, ()> for App {
    fn event(_: &mut Self, _: &WlRegion, _: wayland_client::protocol::wl_region::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ExtBackgroundEffectManagerV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities {
            flags: WEnum::Value(caps),
        } = event
        {
            state.globals.blur_supported = caps.contains(BgCapability::Blur);
        }
    }
}
impl Dispatch<ExtBackgroundEffectSurfaceV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ExtBackgroundEffectSurfaceV1,
        _: wayland_protocols::ext::background_effect::v1::client::ext_background_effect_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {}
}

impl Dispatch<WlSurface, ()> for App {
    fn event(
        state: &mut Self,
        proxy: &WlSurface,
        event: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::PreferredBufferScale { factor } = event {
            if !state.got_fractional && state.main_surface.as_ref().is_some_and(|s| s == proxy) {
                let s120 = (factor.max(1) as u32) * 120;
                if s120 != state.scale_120 {
                    state.scale_120 = s120;
                    state.needs_redraw = true;
                }
            }
        }
    }
}

impl Dispatch<WpFractionalScaleV1, ()> for App {
    fn event(
        state: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            if scale > 0 {
                state.got_fractional = true;
                if scale != state.scale_120 {
                    state.scale_120 = scale;
                    state.needs_redraw = true;
                }
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for App {
    fn event(
        state: &mut Self,
        proxy: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                proxy.ack_configure(serial);
                let is_scrim = state.scrim_layer.as_ref().is_some_and(|l| l == proxy);
                if is_scrim {
                    if width > 0 {
                        state.scrim_w = width as i32;
                    }
                    if height > 0 {
                        state.scrim_h = height as i32;
                    }
                    state.scrim_configured = true;
                    state.maybe_refine_pct_size();
                    let _ = state.render_scrim(qh);
                } else {
                    if width > 0 {
                        state.logical_w = width as i32;
                    }
                    if height > 0 {
                        state.logical_h = height as i32;
                    }
                    state.sync_blur_region(qh);
                    state.main_configured = true;
                    state.needs_redraw = true;
                    let _ = state.render_main(qh);
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                state.exit_code = Some(1);
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for App {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if caps.contains(Capability::Keyboard) && state.keyboard.is_none() {
                state.keyboard = Some(seat.get_keyboard(qh, ()));
            }
            if caps.contains(Capability::Pointer) && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for App {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap {
                format: WEnum::Value(KeymapFormat::XkbV1),
                fd,
                size,
            } => load_keymap(state, fd, size as usize),
            wl_keyboard::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                if let Some(xkb) = &mut state.xkb {
                    xkb.update_mods(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(KeyState::Pressed),
                ..
            } => {
                if let Some(xkb) = &state.xkb {
                    let (sym, utf8) = xkb.key(key);
                    let ctrl = xkb.ctrl_active();
                    if sym == XKB_KEY_ESCAPE {
                        if let Some(sb) = &mut state.script {
                            if !sb.send_event(ScriptEvent::Key { key: "Escape" }) {
                                state.exit_code = Some(1);
                            }
                        } else {
                            state.exit_code = Some(1);
                        }
                        return;
                    }

                    // 1) List navigation & selection when `select` is active.
                    let has_select = state.template.as_ref().is_some_and(|t| t.select().is_some());
                    if has_select {
                        let nav_delta: Option<isize> = match sym {
                            XKB_KEY_UP => Some(-1),
                            XKB_KEY_DOWN | XKB_KEY_TAB => Some(1),
                            XKB_KEY_PAGE_UP => {
                                let step = state
                                    .template
                                    .as_ref()
                                    .and_then(|t| t.select())
                                    .map(|s| s.max_visible as isize)
                                    .unwrap_or(8);
                                Some(-step)
                            }
                            XKB_KEY_PAGE_DOWN => {
                                let step = state
                                    .template
                                    .as_ref()
                                    .and_then(|t| t.select())
                                    .map(|s| s.max_visible as isize)
                                    .unwrap_or(8);
                                Some(step)
                            }
                            XKB_KEY_HOME => Some(isize::MIN / 2),
                            XKB_KEY_END => Some(isize::MAX / 2),
                            0x0070 | 0x006b if ctrl => Some(-1), // Ctrl+P / Ctrl+K
                            0x006e | 0x006a if ctrl => Some(1),  // Ctrl+N / Ctrl+J
                            _ => None,
                        };
                        if let Some(delta) = nav_delta {
                            move_selection(state, delta);
                            return;
                        }
                        if sym == XKB_KEY_RETURN || sym == XKB_KEY_KP_ENTER {
                            let sel_info = state
                                .template
                                .as_ref()
                                .and_then(|t| t.select().cloned());
                            if let Some(sel) = sel_info {
                                if let Some(sb) = &mut state.script {
                                    let sid = sel.selected_id.as_deref().unwrap_or("");
                                    let sval = sel
                                        .selected_value
                                        .clone()
                                        .unwrap_or(serde_json::Value::Null);
                                    sb.send_event(ScriptEvent::Select {
                                        id: sid,
                                        value: &sval,
                                    });
                                }
                                let run_act = state.script.is_none() || sel.has_explicit_action;
                                if run_act {
                                    if let (Some(act), Some(tpl)) =
                                        (sel.on_select_action, &mut state.template)
                                    {
                                        let args = sel.selected_value.into_iter().collect();
                                        let (changed, exit) = tpl.run_action(&act, args, sel.selected_id.as_deref());
                                        if changed {
                                            tpl.reeval();
                                            state.needs_redraw = true;
                                        }
                                        if let Some(c) = exit {
                                            state.exit_code = Some(c);
                                        }
                                    }
                                }
                                return;
                            }
                        }
                    }

                    // 2) Focused `input` text editing.
                    if let Some(var) = state.ui.focused_input.clone() {
                        let hit_info = state.hits.iter().find_map(|h| match &h.kind {
                            HitKind::Input {
                                var: Some(v),
                                id,
                                on_change,
                                on_submit,
                            } if *v == var => Some((
                                id.clone().unwrap_or_else(|| v.clone()),
                                on_change.clone(),
                                on_submit.clone(),
                            )),
                            _ => None,
                        });
                        let (input_id, on_change, on_submit) =
                            hit_info.unwrap_or_else(|| (var.clone(), None, None));
                        if let Some(tpl) = &mut state.template {
                            let cur = tpl
                                .state
                                .get_path(&var)
                                .map(crate::state::format_value)
                                .unwrap_or_default();
                            let mut new_text: Option<String> = None;
                            if sym == XKB_KEY_BACKSPACE {
                                let mut s = cur;
                                s.pop();
                                new_text = Some(s);
                            } else if ctrl && (sym == 0x0075 || sym == 0x0055) {
                                new_text = Some(String::new());
                            } else if ctrl && (sym == 0x0077 || sym == 0x0057) {
                                let trimmed = cur.trim_end();
                                let cut = trimmed
                                    .rfind(char::is_whitespace)
                                    .map(|i| i + 1)
                                    .unwrap_or(0);
                                new_text = Some(trimmed[..cut].to_string());
                            } else if sym == XKB_KEY_RETURN || sym == XKB_KEY_KP_ENTER {
                                if let Some(act) = on_submit {
                                    let ev = serde_json::json!({
                                        "__inputEvent": true,
                                        "value": cur
                                    });
                                    let (changed, exit) =
                                        tpl.run_action(&act, vec![ev], Some(&input_id));
                                    if changed {
                                        tpl.reeval();
                                        state.needs_redraw = true;
                                    }
                                    if let Some(c) = exit {
                                        state.exit_code = Some(c);
                                    }
                                    return;
                                }
                            } else if !ctrl && !utf8.is_empty() && utf8.chars().all(|c| !c.is_control()) {
                                new_text = Some(format!("{cur}{utf8}"));
                            }

                            if let Some(next) = new_text {
                                if let Some(act) = on_change {
                                    let ev = serde_json::json!({
                                        "__inputEvent": true,
                                        "value": next
                                    });
                                    let _ = tpl.run_action(
                                        &act,
                                        vec![ev],
                                        Some(&input_id),
                                    );
                                }
                                update_input_var(tpl, &var, next.clone());
                                if let Some(sb) = &mut state.script {
                                    let v = serde_json::Value::String(next);
                                    sb.send_event(ScriptEvent::Change {
                                        id: &input_id,
                                        value: &v,
                                    });
                                }
                                state.needs_redraw = true;
                                return;
                            }
                        }
                    }

                    // 3) Unhandled key -> React onKeyDown and/or `apanel run` script.
                    if !(0xffe1..=0xffee).contains(&sym) {
                        let name = Xkb::keysym_name(sym);
                        let key_cb = state
                            .template
                            .as_ref()
                            .and_then(|t| t.rt.eval_out.on_key_down);
                        if let (Some(cb_id), Some(tpl)) = (key_cb, &mut state.template) {
                            let ev = serde_json::json!({
                                "__keyEvent": true,
                                "key": name,
                                "ctrlKey": ctrl
                            });
                            let (changed, exit) =
                                tpl.run_action(&ActionRef::Callback(cb_id), vec![ev], None);
                            if changed {
                                tpl.reeval();
                                state.needs_redraw = true;
                            }
                            if let Some(code) = exit {
                                state.exit_code = Some(code);
                            }
                        }
                        if let Some(sb) = &mut state.script {
                            sb.send_event(ScriptEvent::Key { key: &name });
                        }
                    }
                } else if key == 1 {
                    state.exit_code = Some(1);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlPointer, ()> for App {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
                ..
            } => {
                // Every `enter` resets the cursor, so it must be sent again.
                state.pointer_serial = serial;
                state.cursor_sent = None;
                state.pointer_on_scrim = state.scrim_surface.as_ref().is_some_and(|s| s == &surface);
                state.pointer_on_main = state.main_surface.as_ref().is_some_and(|s| s == &surface);
                if state.pointer_on_main {
                    state.ui.px = surface_x;
                    state.ui.py = surface_y;
                    let h = state.ui.hit_test(&state.hits);
                    if h != state.ui.hovered {
                        state.ui.hovered = h;
                        state.needs_redraw = true;
                    }
                }
            }
            wl_pointer::Event::Leave { surface, .. } => {
                if state.scrim_surface.as_ref().is_some_and(|s| s == &surface) {
                    state.pointer_on_scrim = false;
                }
                if state.main_surface.as_ref().is_some_and(|s| s == &surface) {
                    state.pointer_on_main = false;
                    if state.ui.hovered.take().is_some() || state.ui.pressed.take().is_some() {
                        state.needs_redraw = true;
                    }
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                if !state.pointer_on_main {
                    return;
                }
                state.ui.px = surface_x;
                state.ui.py = surface_y;
                if let Some(sidx) = state.ui.dragging_slider {
                    apply_slider_at(state, sidx, surface_x);
                } else {
                    let h = state.ui.hit_test(&state.hits);
                    if h != state.ui.hovered {
                        state.ui.hovered = h;
                        state.needs_redraw = true;
                    }
                }
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(bstate),
                ..
            } => match bstate {
                ButtonState::Pressed => {
                    if state.pointer_on_scrim && state.spec.click_outside {
                        state.exit_code = Some(1);
                        return;
                    }
                    if !state.pointer_on_main {
                        return;
                    }
                    let hit = state.ui.hit_test(&state.hits);
                    state.ui.pressed = hit;
                    if let Some(idx) = hit {
                        match state.hits[idx].kind.clone() {
                            HitKind::Slider { .. } if button == 272 => {
                                state.ui.dragging_slider = Some(idx);
                                apply_slider_at(state, idx, state.ui.px);
                            }
                            HitKind::Input { var, .. } => {
                                state.ui.focused_input = var;
                            }
                            _ => {
                                state.ui.focused_input = None;
                            }
                        }
                    } else {
                        state.ui.focused_input = None;
                    }
                    state.needs_redraw = true;
                }
                ButtonState::Released => {
                    let prev_pressed = state.ui.pressed.take();
                    if state.ui.dragging_slider.take().is_some() {
                        state.needs_redraw = true;
                        return;
                    }
                    if let Some(idx) = prev_pressed {
                        if state.ui.hit_test(&state.hits) == Some(idx) {
                            let hit = state.hits[idx].kind.clone();
                            if let HitKind::Button {
                                id,
                                on_click,
                                on_right,
                                on_middle,
                            } = hit
                            {
                                if button == 272 {
                                    if let Some(sb) = &mut state.script {
                                        let ev_id = id.as_deref().unwrap_or("");
                                        sb.send_event(ScriptEvent::Click { id: ev_id });
                                    }
                                }
                                let act = match button {
                                    272 => on_click,
                                    273 => on_right,
                                    274 => on_middle,
                                    _ => None,
                                };
                                if let (Some(act), Some(tpl)) = (act, &mut state.template) {
                                    let (changed, exit) =
                                        tpl.run_action(&act, Vec::new(), id.as_deref());
                                    if changed {
                                        tpl.reeval();
                                    }
                                    if let Some(code) = exit {
                                        state.exit_code = Some(code);
                                    }
                                }
                            }
                        }
                    }
                    state.needs_redraw = true;
                }
                _ => {}
            },
            wl_pointer::Event::Axis {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value,
                ..
            } => {
                if !state.pointer_on_main || value.abs() < 0.01 {
                    return;
                }
                if let Some(idx) = state.ui.hit_test(&state.hits) {
                    if let HitKind::Slider {
                        var,
                        value: cur,
                        min,
                        max,
                        step,
                        on_change,
                        id,
                    } = state.hits[idx].kind.clone()
                    {
                        let dir = if value > 0.0 { -1.0 } else { 1.0 };
                        let next = (cur + dir * step).clamp(min, max);
                        update_slider_value(state, var, next, on_change, id);
                        return;
                    }
                }
                if state.template.as_ref().is_some_and(|t| t.select().is_some()) {
                    if value * state.scroll_acc < 0.0 {
                        state.scroll_acc = 0.0;
                    }
                    state.scroll_acc += value;
                    const SCROLL_STEP: f64 = 10.0;
                    let mut steps = 0isize;
                    while state.scroll_acc >= SCROLL_STEP {
                        steps += 1;
                        state.scroll_acc -= SCROLL_STEP;
                    }
                    while state.scroll_acc <= -SCROLL_STEP {
                        steps -= 1;
                        state.scroll_acc += SCROLL_STEP;
                    }
                    if steps != 0 {
                        scroll_list(state, steps);
                    }
                }
            }
            wl_pointer::Event::AxisStop {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                ..
            } => {
                state.scroll_acc = 0.0;
            }
            _ => {}
        }
        state.update_cursor(qh);
    }
}

fn update_input_var(tpl: &mut TemplateData, var: &str, value: String) {
    tpl.state.set(var.to_string(), serde_json::Value::String(value));
    tpl.state.set("_selected", serde_json::Value::Number(0.into()));
    tpl.state.set("_scroll", serde_json::Value::Number(0.into()));
    tpl.reeval();
}

fn scroll_list(state: &mut App, delta: isize) {
    let Some(tpl) = &mut state.template else {
        return;
    };
    let Some(sel) = tpl.select() else {
        return;
    };
    let max_scroll = sel.total_filtered.saturating_sub(sel.max_visible) as isize;
    if max_scroll <= 0 {
        return;
    }
    let next = (sel.scroll_offset as isize).saturating_add(delta).clamp(0, max_scroll) as u64;
    if next as usize != sel.scroll_offset {
        tpl.state.set("_scroll", serde_json::Value::Number(next.into()));
        tpl.reeval();
        state.needs_redraw = true;
    }
}

fn move_selection(state: &mut App, delta: isize) {
    let Some(tpl) = &mut state.template else {
        return;
    };
    let Some(sel) = tpl.select() else {
        return;
    };
    if sel.total_filtered == 0 {
        return;
    }
    let max_idx = (sel.total_filtered - 1) as isize;
    let next = (sel.selected_idx as isize).saturating_add(delta).clamp(0, max_idx) as usize;
    let max_scroll = sel.total_filtered.saturating_sub(sel.max_visible);
    let mut scroll = sel.scroll_offset.min(max_scroll);
    if next < scroll {
        scroll = next;
    } else if next >= scroll + sel.max_visible {
        scroll = next + 1 - sel.max_visible;
    }
    tpl.state.set("_selected", serde_json::Value::Number((next as u64).into()));
    tpl.state.set("_scroll", serde_json::Value::Number((scroll as u64).into()));
    tpl.reeval();
    state.needs_redraw = true;
}

fn apply_slider_at(state: &mut App, idx: usize, px: f64) {
    let Some(region) = state.hits.get(idx).cloned() else {
        return;
    };
    if let HitKind::Slider {
        id,
        var,
        value: cur,
        min,
        max,
        step,
        on_change,
    } = region.kind
    {
        let next = render::slider_value_at(&region.rect, px, min, max, step);
        if (next - cur).abs() > 1e-6 {
            update_slider_value(state, var, next, on_change, id);
        }
    }
}

fn update_slider_value(
    state: &mut App,
    var: Option<String>,
    val: f64,
    on_change: Option<ActionRef>,
    id: Option<String>,
) {
    let Some(tpl) = &mut state.template else {
        return;
    };
    let num = if val.fract().abs() < 1e-9 {
        serde_json::Value::Number((val.round() as i64).into())
    } else {
        serde_json::Number::from_f64(val)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null)
    };
    tpl.state.set("value", num.clone());
    if let Some(v) = &var {
        tpl.state.set(v.clone(), num.clone());
    }
    if let Some(sb) = &mut state.script {
        let ev_id = id.as_deref().or(var.as_deref()).unwrap_or("slider");
        sb.send_event(ScriptEvent::Change {
            id: ev_id,
            value: &num,
        });
    }
    if let Some(act) = on_change {
        let ev = serde_json::json!({
            "__inputEvent": true,
            "value": num
        });
        let (_, exit) = tpl.run_action(&act, vec![ev], id.as_deref());
        if let Some(code) = exit {
            state.exit_code = Some(code);
        }
    }
    tpl.reeval();
    state.needs_redraw = true;
}

fn load_keymap(state: &mut App, fd: OwnedFd, size: usize) {
    if size == 0 {
        return;
    }
    let map = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            size,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            fd.as_raw_fd(),
            0,
        )
    };
    if map == libc::MAP_FAILED {
        return;
    }
    let bytes = unsafe { std::slice::from_raw_parts(map as *const u8, size) };
    if let Ok(cstr) = CStr::from_bytes_until_nul(bytes) {
        if let Some(xkb) = &mut state.xkb {
            xkb.load_keymap_str(cstr);
        }
    }
    unsafe {
        libc::munmap(map, size);
    }
}

fn resolve_script_layout(file: &str, script_dir: Option<&PathBuf>) -> PathBuf {
    let p = std::path::Path::new(file);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    if let Some(dir) = script_dir {
        let cand = dir.join(p);
        if cand.exists() {
            return cand;
        }
    }
    tsx::resolve_tsx_path(file)
}

/// Connects to Wayland and runs the event loop until the window closes.
/// Returns the process exit code.
pub fn run(
    spec: WindowSpec,
    template: Option<TemplateData>,
    script: Option<ScriptBridge>,
    start: Instant,
) -> Result<i32, String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("cannot connect to Wayland: {e}"))?;
    let display = conn.display();
    let mut queue = conn.new_event_queue::<App>();
    let qh = queue.handle();

    let mut app = App::new(spec, template, script, start);
    display.get_registry(&qh, ());
    queue
        .roundtrip(&mut app)
        .map_err(|e| format!("wayland roundtrip failed: {e}"))?;

    // Resolve output names/logical sizes synchronously only when needed (`--output` or `%` dims).
    let needs_output_info = app.spec.output.is_some()
        || matches!(app.spec.width, Dim::Pct(_))
        || matches!(app.spec.height, Dim::Pct(_));
    if needs_output_info {
        app.query_xdg_outputs(&qh);
        queue
            .roundtrip(&mut app)
            .map_err(|e| format!("output query roundtrip failed: {e}"))?;
    }

    // Wait for initial `layout` message when running `apanel run` without `--layout`.
    if app.template.is_some() || app.script.is_none() {
        app.init_surfaces(&qh)?;
        conn.flush()
            .map_err(|e| format!("wayland flush failed: {e}"))?;
    }

    let sig = SignalPipe::install().map_err(|e| format!("signal pipe failed: {e}"))?;
    let wayland_fd = conn.as_fd().as_raw_fd();
    let mut extra_fds = Vec::new();

    // Kick off initial non-blocking source commands after surfacing so first frame isn't stalled.
    if let Some(tpl) = &mut app.template {
        tpl.sources.spawn_due(Instant::now());
    }

    loop {
        if sig.check() {
            return Ok(1);
        }
        queue
            .dispatch_pending(&mut app)
            .map_err(|e| format!("wayland dispatch failed: {e}"))?;

        // Drain incoming script JSON-lines commands if any.
        let script_cmds = if let Some(sb) = &mut app.script {
            let (cmds, eof) = sb.drain_commands();
            if eof && cmds.is_empty() && app.exit_code.is_none() {
                app.exit_code = Some(0);
            }
            Some((cmds, eof))
        } else {
            None
        };
        if let Some((cmds, eof)) = script_cmds {
            for cmd in cmds {
                if let Err(e) = app.apply_script_cmd(cmd, &qh) {
                    eprintln!("error: {e}");
                    app.exit_code = Some(2);
                    break;
                }
            }
            if eof && app.exit_code.is_none() {
                app.exit_code = Some(0);
            }
        }

        if let Some(tpl) = &mut app.template {
            let (dirty, exit) = tpl.tick_and_poll(Instant::now());
            if dirty {
                app.needs_redraw = true;
            }
            if let Some(c) = exit {
                app.exit_code = Some(c);
            }
        }

        if let Some(target) = app.template.as_mut().and_then(|t| t.pending_open.take()) {
            if let Err(e) = app.replace_with_target(&target, &qh) {
                eprintln!("error: {e}");
            }
        }

        if app.needs_redraw && app.main_configured {
            app.render_main(&qh)
                .map_err(|e| format!("render failed: {e}"))?;
        }
        if let Some(code) = app.exit_code {
            let _ = conn.flush();
            return Ok(code);
        }
        conn.flush()
            .map_err(|e| format!("wayland flush failed: {e}"))?;

        extra_fds.clear();
        if let Some(sb) = &app.script {
            extra_fds.push(sb.stdout_fd());
        }
        if let Some(tpl) = &app.template {
            if !tpl.sources.is_empty() {
                tpl.sources.collect_fds(&mut extra_fds);
            }
        }

        let timeout_ms = app.poll_timeout_ms();
        let read_guard = queue.prepare_read();
        let ready = event_loop::wait(wayland_fd, sig.fd(), &extra_fds, timeout_ms)
            .map_err(|e| format!("poll failed: {e}"))?;

        if ready.signal && sig.drain_and_check() {
            drop(read_guard);
            return Ok(1);
        }

        if let Some(guard) = read_guard {
            if ready.wayland {
                if let Err(e) = guard.read() {
                    return Err(format!("wayland read failed: {e}"));
                }
            } else {
                drop(guard);
                // Timeout fired during slide animation: schedule next frame.
                if app.slide_edge != SlideEdge::None
                    && app.slide_start.is_some_and(|s| {
                        s.elapsed().as_millis() < app.spec.slide_ms as u128
                    })
                {
                    app.needs_redraw = true;
                }
            }
        }

        if ready.extra {
            if let Some(tpl) = &mut app.template {
                let (dirty, exit) = tpl.tick_and_poll(Instant::now());
                if dirty {
                    app.needs_redraw = true;
                }
                if let Some(c) = exit {
                    app.exit_code = Some(c);
                }
            }
        }
    }
}

/// Rectangles (x, y, w, h) that fill a rounded rectangle without reaching outside it.
fn rounded_region(w: i32, h: i32, radius: f64) -> Vec<(i32, i32, i32, i32)> {
    let r = (radius.max(0.0).round() as i32).min(w / 2).min(h / 2);
    let rf = r as f64;
    let mut rects = Vec::with_capacity(2 * r as usize + 1);
    for y in 0..r {
        // distance from the corner's centre line to the middle of this pixel row
        let dy = rf - y as f64 - 0.5;
        let inset = (rf - (rf * rf - dy * dy).sqrt()).ceil() as i32;
        rects.push((inset, y, w - 2 * inset, 1));
        rects.push((inset, h - 1 - y, w - 2 * inset, 1));
    }
    if h > 2 * r {
        rects.push((0, r, w, h - 2 * r));
    }
    rects
}

#[cfg(test)]
mod blur_region_tests {
    use super::rounded_region;

    #[test]
    fn covers_every_row_once_and_cuts_the_corners() {
        let rects = rounded_region(420, 696, 28.0);
        let mut rows: Vec<i32> = rects.iter().flat_map(|r| r.1..r.1 + r.3).collect();
        rows.sort();
        assert_eq!(rows, (0..696).collect::<Vec<_>>());
        let top = rects.iter().find(|r| r.1 == 0).unwrap();
        assert!(top.0 > 14 && top.0 * 2 + top.2 == 420);
        assert_eq!(rounded_region(100, 50, 0.0), [(0, 0, 100, 50)]);
    }
}
