//! apanel: command-line entry point.
//!
//! Parses arguments, loads the TSX layout (or the bytecode embedded in a
//! `apanel build` binary) and hands over to `wayland.rs`.
//!
//! Data flow: `tsx.rs` (TSX -> JS) -> `runtime.rs` (run in QuickJS, lower to
//! `ui.rs` nodes) -> `render.rs` (layout, draw) -> `wayland.rs` (show, input).
//! See `docs/maintaining.md` for the full map.
//!
//! Exit codes: 0 = success, 1 = dismissed, 2 = error.

mod action;
mod bundle;
mod cursor;
mod event_loop;
mod ffi;
mod lock;
mod pick;
mod protocol;
mod render;
mod runtime;
mod shm;
mod source;
mod spec;
mod state;
mod sys;
mod theme;
mod tsx;
mod types;
mod ui;
mod wayland;

use std::io::Read;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use runtime::Runtime;
use spec::{
    defaults_for, parse_anchor, parse_edge_anchor, parse_hex_rgb, parse_kind, CornerStyle, Dim,
    FocusMode, LayerKind, Margin, WindowKind, WindowSpec,
};
use state::State;
use wayland::TemplateData;

fn usage() {
    eprintln!(
        "\
apanel — one-shot Wayland renderer & JSX launcher

USAGE:
  apanel [open] <name|file.tsx[:fn]> [OPTS]    Open a window (0=ok, 1=dismissed, 2=error)
  apanel toggle <name|file.tsx[:fn]> [OPTS]    Close if open, otherwise open
  apanel build <file.tsx> [more...] [-o out]   Compile JSX/TSX into a standalone binary
  apanel pick [OPTIONS]                         dmenu mode: read stdin lines, filter, print choice
  apanel run [OPTIONS] <script> [ARGS...]       Two-way JSON-lines script protocol
  apanel render <file.tsx[:fn]> <out.png> [OPT] Render layout offline to PNG (supports --scale)
  apanel check <file.tsx>                       Validate a TSX/JSX layout file
  apanel init [dir]                             Write apanel.d.ts, tsconfig.json, and demo.tsx
  apanel types                                  Print apanel.d.ts TypeScript definitions to stdout
  apanel list-sources                           List built-in /proc and /sys variables

PICK OPTIONS:
  --prompt <text>                  Placeholder prompt in `pick` mode (default: Filter...)
  --lines <n>                      Visible list rows in `pick` mode (default: 8)

DATA OPTIONS:
  --var <key=value>                Set a template prop variable (repeatable)
  --var-json <key=json>            Set a JSON prop variable (object/array/number/bool)
  --stdin-json                     Read JSON object (or array -> `items`) from stdin
  --layout <file.tsx>              Explicit TSX/JSX template file

WINDOW OPTIONS:
  --kind <panel|popup|corner>      Window kind (overrides layout)
  --layer <bg|bottom|top|overlay>  Layer-shell layer
  --edge <left|right|top|bottom>   Dock full-axis edge (shorthand for panels)
  --anchor <spec>                  center, top-left, top-right, bottom-left, bottom-right, ...
  --width <px|%|auto>              Logical width (e.g. 420, 33%, auto)
  --height <px|%|auto>             Logical height (e.g. 160, 50%, auto)
  --margin <px|v,h|t,r,b,l>        Outer margin in logical px
  --exclusive <i32>                Exclusive zone (-1 ignore, 0 respect, >0 reserve)
  --focus <none|on-demand|exclusive> Keyboard interactivity
  --output <name>                  Target output name (default: focused output)
  --dim <0.0..1.0>                 Background dim opacity
  --blur                           Request compositor background blur behind surface
  --no-click-outside               Disable click-outside dismiss scrim
  --slide <ms>                     Slide animation duration for panels (0 disables)
  --style <gradient|solid>         Corner fill style (default: gradient)
  --alpha <0.0..1.0>               Corner fill opacity (default: 0.35)
  --color <#rrggbb>                Accent / corner color (default: #7aa2f7)
  --scale <f64>                    Render scale factor for `apanel render` (default: 1.0)
  --bench                          Print first-frame latency and VmRSS to stderr
  -h, --help                       Show this help"
    );
}

#[derive(Default)]
struct CliOverrides {
    kind: Option<WindowKind>,
    layer: Option<LayerKind>,
    anchor: Option<wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor>,
    width: Option<Dim>,
    height: Option<Dim>,
    margin: Option<Margin>,
    exclusive: Option<i32>,
    focus: Option<FocusMode>,
    output: Option<String>,
    dim: Option<f64>,
    blur: Option<bool>,
    no_click_outside: bool,
    slide_ms: Option<u32>,
    corner_style: Option<CornerStyle>,
    alpha: Option<f64>,
    color: Option<u32>,
    bench: bool,
    layout: Option<String>,
    vars: Vec<String>,
    var_json: Vec<String>,
    stdin_json: bool,
    prompt: Option<String>,
    lines: Option<usize>,
    scale: Option<f64>,
}

impl CliOverrides {
    fn apply_to(&self, s: &mut WindowSpec) {
        if let Some(v) = self.layer {
            s.layer = v;
        }
        if let Some(v) = self.anchor {
            s.anchor = v;
        }
        if let Some(v) = self.width {
            s.width = v;
        }
        if let Some(v) = self.height {
            s.height = v;
        }
        if let Some(v) = self.margin {
            s.margin = v;
        }
        if let Some(v) = self.exclusive {
            s.exclusive = v;
        }
        if let Some(v) = self.focus {
            s.focus = v;
        }
        if let Some(v) = &self.output {
            s.output = Some(v.clone());
        }
        if let Some(v) = self.dim {
            s.dim = v;
        }
        if let Some(b) = self.blur {
            s.blur = b;
        }
        if self.no_click_outside {
            s.click_outside = false;
        }
        if let Some(v) = self.slide_ms {
            s.slide_ms = v;
        }
        if let Some(v) = self.corner_style {
            s.corner_style = v;
        }
        if let Some(v) = self.alpha {
            s.alpha = v;
        }
        if let Some(v) = self.color {
            s.accent_rgb = v;
        }
        if self.bench {
            s.bench = true;
        }
    }
}

fn parse_unit(val: &str, flag: &str) -> Result<f64, String> {
    let v: f64 = val
        .parse()
        .map_err(|_| format!("invalid {flag} value `{val}`"))?;
    if !(0.0..=1.0).contains(&v) {
        return Err(format!("{flag} value `{val}` out of range 0.0..=1.0"));
    }
    Ok(v)
}

fn parse_overrides(args: &[String]) -> Result<CliOverrides, String> {
    let mut ov = CliOverrides::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--kind" => {
                i += 1;
                ov.kind = Some(parse_kind(args.get(i).ok_or("--kind requires a value")?)?);
            }
            "--layer" => {
                i += 1;
                ov.layer = Some(LayerKind::parse(
                    args.get(i).ok_or("--layer requires a value")?,
                )?);
            }
            "--edge" => {
                i += 1;
                ov.anchor = Some(parse_edge_anchor(
                    args.get(i).ok_or("--edge requires a value")?,
                )?);
            }
            "--anchor" => {
                i += 1;
                ov.anchor = Some(parse_anchor(
                    args.get(i).ok_or("--anchor requires a value")?,
                )?);
            }
            "--width" => {
                i += 1;
                ov.width = Some(Dim::parse(args.get(i).ok_or("--width requires a value")?)?);
            }
            "--height" => {
                i += 1;
                ov.height = Some(Dim::parse(
                    args.get(i).ok_or("--height requires a value")?,
                )?);
            }
            "--margin" => {
                i += 1;
                ov.margin = Some(Margin::parse(
                    args.get(i).ok_or("--margin requires a value")?,
                )?);
            }
            "--exclusive" => {
                i += 1;
                let v = args.get(i).ok_or("--exclusive requires a value")?;
                ov.exclusive = Some(
                    v.parse()
                        .map_err(|_| format!("invalid --exclusive `{v}`"))?,
                );
            }
            "--focus" => {
                i += 1;
                ov.focus = Some(FocusMode::parse(
                    args.get(i).ok_or("--focus requires a value")?,
                )?);
            }
            "--output" => {
                i += 1;
                ov.output = Some(args.get(i).ok_or("--output requires a value")?.clone());
            }
            "--dim" => {
                i += 1;
                ov.dim = Some(parse_unit(
                    args.get(i).ok_or("--dim requires a value")?,
                    "--dim",
                )?);
            }
            "--blur" => ov.blur = Some(true),
            "--no-blur" => ov.blur = Some(false),
            "--no-click-outside" => ov.no_click_outside = true,
            "--slide" => {
                i += 1;
                let v = args.get(i).ok_or("--slide requires a value")?;
                ov.slide_ms = Some(v.parse().map_err(|_| format!("invalid --slide `{v}`"))?);
            }
            "--style" => {
                i += 1;
                ov.corner_style = Some(CornerStyle::parse(
                    args.get(i).ok_or("--style requires a value")?,
                )?);
            }
            "--alpha" => {
                i += 1;
                ov.alpha = Some(parse_unit(
                    args.get(i).ok_or("--alpha requires a value")?,
                    "--alpha",
                )?);
            }
            "--color" => {
                i += 1;
                ov.color = Some(parse_hex_rgb(
                    args.get(i).ok_or("--color requires a value")?,
                )?);
            }
            "--layout" => {
                i += 1;
                ov.layout = Some(args.get(i).ok_or("--layout requires a value")?.clone());
            }
            "--var" => {
                i += 1;
                ov.vars
                    .push(args.get(i).ok_or("--var requires key=value")?.clone());
            }
            "--var-json" => {
                i += 1;
                ov.var_json
                    .push(args.get(i).ok_or("--var-json requires key=json")?.clone());
            }
            "--stdin-json" => ov.stdin_json = true,
            "--prompt" => {
                i += 1;
                ov.prompt = Some(args.get(i).ok_or("--prompt requires a value")?.clone());
            }
            "--lines" => {
                i += 1;
                let v = args.get(i).ok_or("--lines requires a value")?;
                ov.lines = Some(
                    v.parse::<usize>()
                        .ok()
                        .filter(|&n| n > 0)
                        .ok_or_else(|| format!("invalid --lines `{v}`"))?,
                );
            }
            "--scale" => {
                i += 1;
                let v = args.get(i).ok_or("--scale requires a value")?;
                ov.scale = Some(
                    v.parse::<f64>()
                        .ok()
                        .filter(|&s| s > 0.0 && s <= 8.0)
                        .ok_or_else(|| format!("invalid --scale `{v}`"))?,
                );
            }
            "--bench" => ov.bench = true,
            "-h" | "--help" => {
                usage();
                std::process::exit(0);
            }
            other => return Err(format!("unknown option `{other}`")),
        }
        i += 1;
    }
    Ok(ov)
}

/// Splits `file.tsx:Component` into path, component name and a lock-file key.
fn split_window_target(raw: &str) -> (&str, Option<&str>, String) {
    if let Some((left, right)) = raw.rsplit_once(':') {
        if !left.is_empty() && !right.is_empty() && !right.contains('/') {
            return (left, Some(right), format!("{left}__{right}"));
        }
    }
    (raw, None, raw.to_string())
}

/// Builds the initial props from `--stdin-json`, `--var` and `--var-json`.
fn build_state(ov: &CliOverrides) -> Result<State, String> {
    let mut state = State::with_builtins();
    if ov.stdin_json {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("failed reading stdin: {e}"))?;
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            let val: serde_json::Value = serde_json::from_str(trimmed)
                .map_err(|e| format!("invalid JSON on stdin: {e}"))?;
            state.merge_json(val)?;
        }
    }
    for kv in &ov.var_json {
        state.set_var_json_kv(kv)?;
    }
    for kv in &ov.vars {
        state.set_var_kv(kv)?;
    }
    Ok(state)
}

fn cmd_list_sources() -> ExitCode {
    println!(
        "\
Built-in zero-spawn sources (call `system(\"name\")` in JSX):
  time             HH:MM local clock (3s tick)
  time_sec         HH:MM:SS local clock (1s tick)
  date             YYYY-MM-DD local date
  date_long        Weekday, DD Month YYYY
  weekday          Weekday name
  cpu              CPU usage percentage 0..100 (/proc/stat, 1s tick)
  mem              Memory usage percentage 0..100 (/proc/meminfo, 1s tick)
  mem_used_gb      Used memory in GB (/proc/meminfo)
  mem_total_gb     Total memory in GB (/proc/meminfo)
  swap_used_gb     Used swap in GB (/proc/meminfo)
  swap_total_gb    Total swap in GB (/proc/meminfo)
  disk             Root filesystem usage 0..100 (statvfs /, 10s tick)
  disk_used_gb     Used root disk GB
  disk_total_gb    Total root disk GB
  net_down         Download rate bytes/s (/proc/net/dev, 1s tick)
  net_up           Upload rate bytes/s (/proc/net/dev, 1s tick)
  net_down_str     Formatted download rate (e.g. 12.4 KB/s)
  net_up_str       Formatted upload rate
  load             1-minute load average (/proc/loadavg, 1s tick)
  uptime           Human-readable uptime (/proc/uptime, 3s tick)
  battery          Battery percentage 0..100 (/sys/class/power_supply/BAT*, 3s tick)
  battery_status   Charging / Discharging / Full
  battery_eta      Estimated time remaining (e.g. 2h 27m)
  temp             Thermal zone temperature in °C (/sys/class/thermal, 3s tick)
  top_mem          Top 3 RAM consumers array [{{name, pct}}] (/proc, 3s tick)
  top_mem_str      Top 3 RAM consumers formatted summary
  drun             Installed desktop applications (XDG lazy scan, no tick)"
    );
    ExitCode::SUCCESS
}

/// `apanel check`: transpiles and renders once without opening a window.
fn cmd_check(target: &str) -> ExitCode {
    let path = tsx::resolve_tsx_path(target);
    let module = match tsx::load_module(&path) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let n_fns = module.functions.len();
    let file = module.file.clone();
    let mut rt = match Runtime::new(module) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let mut st = State::with_builtins();
    if let Err(e) = rt.render(&mut st, None) {
        eprintln!("error: {e}");
        return ExitCode::from(2);
    }
    println!(
        "ok: {} ({} component(s), {} command hook(s))",
        file,
        n_fns,
        rt.hooks.commands.len()
    );
    ExitCode::SUCCESS
}

/// `apanel init`: writes editor typings and a starter layout.
fn cmd_init(target: Option<&str>) -> ExitCode {
    let dir = match target {
        Some(d) => PathBuf::from(d),
        None => tsx::resolve_tsx_path("_")
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf(),
    };
    match types::init_dir(&dir) {
        Ok(()) => {
            println!("initialized TSX workspace in {}", dir.display());
            println!("  - apanel.d.ts   (TypeScript JSX autocomplete)");
            println!("  - tsconfig.json");
            println!("  - demo.tsx      (run with: apanel open {}/demo.tsx)", dir.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

/// `apanel build`: packs layouts as bytecode into a standalone binary.
fn cmd_build(args: &[String]) -> ExitCode {
    let mut entry: Option<String> = None;
    let mut extras: Vec<PathBuf> = Vec::new();
    let mut out: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-o" || a == "--output" {
            let Some(p) = args.get(i + 1) else {
                eprintln!("error: missing path after `{a}`");
                return ExitCode::from(2);
            };
            out = Some(PathBuf::from(p));
            i += 2;
        } else if a.starts_with('-') {
            eprintln!("error: unknown option `{a}` for `apanel build`");
            return ExitCode::from(2);
        } else if entry.is_none() {
            entry = Some(a.clone());
            i += 1;
        } else {
            extras.push(tsx::resolve_tsx_path(a));
            i += 1;
        }
    }

    let Some(entry_arg) = entry else {
        eprintln!("error: `apanel build` requires <entry.tsx> [-o <output_binary>]");
        return ExitCode::from(2);
    };
    let entry_path = tsx::resolve_tsx_path(&entry_arg);
    let out_path = out.unwrap_or_else(|| {
        let stem = entry_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("apanel-app");
        PathBuf::from(stem)
    });

    match bundle::build_executable(&entry_path, &extras, &out_path) {
        Ok((bytes, names)) => {
            println!(
                "built {} ({:.2} MB, bundled: {})",
                out_path.display(),
                bytes as f64 / (1024.0 * 1024.0),
                names.join(", ")
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

/// Entry point when this executable carries an `apanel build` payload.
fn run_embedded(bundle: &bundle::EmbeddedBundle, args: &[String], start: Instant) -> ExitCode {
    if let Some(first) = args.first().map(String::as_str) {
        if matches!(first, "-h" | "--help") {
            let list: Vec<&str> = bundle.entries.iter().map(|(n, _)| n.as_str()).collect();
            println!("Standalone apanel applet (bundled targets: {})", list.join(", "));
            println!("Usage: [open|toggle|<target>] [--bench] [--scale N] [--output OUT]");
            return ExitCode::SUCCESS;
        }
        if first == "render" {
            let Some(out_png) = args.get(1).filter(|a| !a.starts_with('-')) else {
                eprintln!("error: `render` requires <out.png>");
                return ExitCode::from(2);
            };
            let Some((_, mod_bc)) = bundle.default_entry() else {
                return ExitCode::from(2);
            };
            let ov = match parse_overrides(&args[2..]) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let rt = match Runtime::from_bytecode(&bundle.shim_bc, mod_bc) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let st = match build_state(&ov) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let tpl = match TemplateData::from_runtime(rt, None, st) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let mut spec = tpl.win().spec.clone();
            ov.apply_to(&mut spec);
            let scale = ov.scale.unwrap_or(1.0).max(0.25);
            let lw = match spec.width {
                Dim::Auto if spec.kind == WindowKind::Popup => 520,
                other => other.resolve(1920),
            };
            let mut lh = spec.height.resolve(1080);
            if lh == 0 && spec.kind == WindowKind::Popup {
                let mut scratch = [0u8; 4];
                let mut c = unsafe { ffi::CairoCanvas::from_argb32(&mut scratch, 1, 1, 4) };
                lh = render::measure_window_height(&mut c, tpl.win(), tpl.nodes(), lw as f64) as i32;
            } else if lh == 0 {
                lh = 720;
            }
            let pw = ((lw as f64) * scale).round().max(1.0) as i32;
            let ph = ((lh as f64) * scale).round().max(1.0) as i32;
            let mut canvas = ffi::CairoCanvas::new_image(pw, ph);
            canvas.clear();
            canvas.scale(scale, scale);
            let mut ui = render::UiInteract::default();
            ui.focused_input = tpl.autofocus_input().map(ToString::to_string);
            render::draw_window_tree(&mut canvas, tpl.win(), &tpl.rt.theme, tpl.nodes(), lw as f64, lh as f64, &ui);
            if let Err(e) = canvas.write_png(out_png) {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
            println!("rendered {out_png} ({lw}x{lh} @ {scale:.2}x -> {pw}x{ph} px)");
            return ExitCode::SUCCESS;
        }
    }

    let (eff_cmd, target_opt, ov) = {
        let mut cmd_mode: Option<&str> = None;
        let mut tgt: Option<String> = None;
        let mut ov_args: Vec<String> = Vec::new();
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if matches!(a.as_str(), "open" | "toggle") && cmd_mode.is_none() {
                cmd_mode = Some(a.as_str());
                i += 1;
            } else if !a.starts_with('-') && tgt.is_none() {
                tgt = Some(a.clone());
                i += 1;
            } else {
                ov_args.push(a.clone());
                if !matches!(a.as_str(), "--no-click-outside" | "--stdin-json" | "--bench" | "-h" | "--help" | "--blur") {
                    if let Some(v) = args.get(i + 1) {
                        ov_args.push(v.clone());
                        i += 2;
                        continue;
                    }
                }
                i += 1;
            }
        }
        let ov = match parse_overrides(&ov_args) {
            Ok(o) => o,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        };
        (cmd_mode.unwrap_or("open"), tgt, ov)
    };

    let (default_name, default_bc) = match bundle.default_entry() {
        Some(e) => e,
        None => {
            eprintln!("error: empty embedded bundle");
            return ExitCode::from(2);
        }
    };
    let (chosen_name, chosen_bc) = match target_opt.as_deref() {
        Some(t) => match bundle.find(t) {
            Some(bc) => (t, bc),
            None => {
                eprintln!("error: embedded target `{t}` not found");
                return ExitCode::from(2);
            }
        },
        None => (default_name, default_bc),
    };

    let lock_key = format!("bundle_{chosen_name}");
    if eff_cmd == "toggle" {
        match lock::close_existing_matching(&lock_key, &[chosen_name, default_name]) {
            Ok(true) => return ExitCode::from(1),
            Ok(false) => {}
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        }
    }

    let rt = match Runtime::from_bytecode(&bundle.shim_bc, chosen_bc) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let st = match build_state(&ov) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let tpl = match TemplateData::from_runtime(rt, None, st) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let mut spec = tpl.win().spec.clone();
    ov.apply_to(&mut spec);

    let _guard = match lock::acquire_with_meta(&lock_key, &spec.name, "", chosen_name) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    match wayland::run(spec, Some(tpl), None, start) {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}

/// `apanel render`: draws a layout to a PNG; needs no compositor.
fn cmd_render(args: &[String]) -> ExitCode {
    let Some(raw_target) = args.first().filter(|a| !a.starts_with('-')) else {
        eprintln!("error: `apanel render` requires <file.tsx[:fn]> <out.png>");
        return ExitCode::from(2);
    };
    let Some(out_png) = args.get(1).filter(|a| !a.starts_with('-')) else {
        eprintln!("error: `apanel render` requires <out.png>");
        return ExitCode::from(2);
    };
    let ov = match parse_overrides(&args[2..]) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let (target_name, target_win, _) = split_window_target(raw_target);
    let path = tsx::resolve_tsx_path(target_name);
    let module = match tsx::load_module(&path) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let rt = match Runtime::new(module) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let st = match build_state(&ov) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let tpl = match TemplateData::from_runtime(rt, target_win.map(ToString::to_string), st) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let mut spec = tpl.win().spec.clone();
    ov.apply_to(&mut spec);
    let scale = ov.scale.unwrap_or(1.0);
    let lw = match spec.width {
        Dim::Auto => 520,
        other => other.resolve(1920).max(1),
    };
    let mut lh = spec.height.resolve(1080);
    if lh == 0 {
        if spec.kind == WindowKind::Popup {
            let mut scratch = [0u8; 4];
            let mut c = unsafe { ffi::CairoCanvas::from_argb32(&mut scratch, 1, 1, 4) };
            lh = render::measure_window_height(&mut c, tpl.win(), tpl.nodes(), lw as f64) as i32;
        } else {
            lh = 720;
        }
    }

    let pw = ((lw as f64) * scale).round().max(1.0) as i32;
    let ph = ((lh as f64) * scale).round().max(1.0) as i32;
    let mut canvas = ffi::CairoCanvas::new_image(pw, ph);
    canvas.clear();
    canvas.scale(scale, scale);

    if spec.kind == WindowKind::Corner {
        render::draw_corner(&mut canvas, &spec, lw as f64, lh as f64);
    } else {
        let mut ui = render::UiInteract::default();
        ui.focused_input = tpl.autofocus_input().map(ToString::to_string);
        render::draw_window_tree(
            &mut canvas,
            tpl.win(),
            &tpl.rt.theme,
            tpl.nodes(),
            lw as f64,
            lh as f64,
            &ui,
        );
    }

    if let Err(e) = canvas.write_png(out_png) {
        eprintln!("error: {e}");
        return ExitCode::from(2);
    }
    println!("rendered {out_png} ({lw}x{lh} @ {scale:.2}x -> {pw}x{ph} px)");
    ExitCode::SUCCESS
}

/// `apanel pick`: dmenu mode. Reads stdin lines and prints the choice.
fn cmd_pick(args: &[String], start: Instant) -> ExitCode {
    let ov = match parse_overrides(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let mut raw_stdin = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut raw_stdin) {
        eprintln!("error: failed reading stdin: {e}");
        return ExitCode::from(2);
    }
    let items = pick::parse_dmenu_lines(&raw_stdin);

    let module = if let Some(layout) = &ov.layout {
        let p = tsx::resolve_tsx_path(layout);
        match tsx::load_module(&p) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        }
    } else {
        let prompt = ov.prompt.as_deref().unwrap_or("Filter...");
        let lines = ov.lines.unwrap_or(8);
        let src = pick::default_pick_tsx(prompt, lines, "560");
        match tsx::parse_tsx("<pick>", &src) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        }
    };

    let rt = match Runtime::new(module) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    let mut st = match build_state(&ov) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };
    st.set("items", serde_json::Value::Array(items));

    let tpl = match TemplateData::from_runtime(rt, None, st) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let mut spec = tpl.win().spec.clone();
    ov.apply_to(&mut spec);

    let _guard = match lock::acquire("pick") {
        Ok(g) => g,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    match wayland::run(spec, Some(tpl), None, start) {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}


/// `apanel run`: drives the UI from a script over the JSON-lines protocol.
fn cmd_run(args: &[String], start: Instant) -> ExitCode {
    let mut split_idx = 0usize;
    while split_idx < args.len() {
        let a = args[split_idx].as_str();
        if a == "--" {
            split_idx += 1;
            break;
        }
        if !a.starts_with('-') {
            break;
        }
        if matches!(a, "--no-click-outside" | "--stdin-json" | "--bench" | "-h" | "--help") {
            split_idx += 1;
        } else {
            split_idx += 2;
        }
    }
    let apanel_args = &args[..split_idx.min(args.len())];
    let ov = match parse_overrides(apanel_args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let Some(script_cmd) = args.get(split_idx) else {
        eprintln!("error: `apanel run` requires a script or command");
        usage();
        return ExitCode::from(2);
    };
    let script_args = &args[split_idx + 1..];

    let bridge = match protocol::ScriptBridge::spawn(script_cmd, script_args) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: cannot spawn `{script_cmd}`: {e}");
            return ExitCode::from(2);
        }
    };

    let (spec, tpl) = if let Some(layout) = &ov.layout {
        let p = tsx::resolve_tsx_path(layout);
        let module = match tsx::load_module(&p) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        };
        let rt = match Runtime::new(module) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        };
        let st = match build_state(&ov) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        };
        let tpl = match TemplateData::from_runtime(rt, None, st) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        };
        let mut spec = tpl.win().spec.clone();
        ov.apply_to(&mut spec);
        (spec, Some(tpl))
    } else {
        let mut spec = defaults_for("run".into(), ov.kind.unwrap_or(WindowKind::Popup));
        ov.apply_to(&mut spec);
        (spec, None)
    };

    match wayland::run(spec, tpl, Some(bridge), start) {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}


fn main() -> ExitCode {
    let start = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();

    if let Some(bundle) = bundle::self_bundle() {
        return run_embedded(bundle, &args, start);
    }

    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help") {
        usage();
        return ExitCode::from(if args.is_empty() { 2 } else { 0 });
    }

    let cmd = args[0].as_str();
    match cmd {
        "list-sources" => return cmd_list_sources(),
        "types" => {
            print!("{}", types::APANEL_DTS);
            return ExitCode::SUCCESS;
        }
        "init" => return cmd_init(args.get(1).map(String::as_str)),
        "build" => return cmd_build(&args[1..]),
        "pick" => return cmd_pick(&args[1..], start),
        "run" => return cmd_run(&args[1..], start),
        "render" => return cmd_render(&args[1..]),
        _ => {}
    }

    let (eff_cmd, raw_target, rest_args): (&str, String, Vec<String>) =
        if matches!(cmd, "open" | "toggle" | "check") {
            let mut target: Option<String> = None;
            let mut rest: Vec<String> = Vec::new();
            let mut i = 1;
            while i < args.len() {
                let a = &args[i];
                if !a.starts_with('-') && target.is_none() {
                    target = Some(a.clone());
                    i += 1;
                } else {
                    rest.push(a.clone());
                    if !matches!(
                        a.as_str(),
                        "--no-click-outside" | "--stdin-json" | "--bench" | "-h" | "--help" | "--blur"
                    ) {
                        if let Some(v) = args.get(i + 1) {
                            rest.push(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    i += 1;
                }
            }
            let Some(target) = target else {
                if cmd == "toggle" {
                    if let Ok(true) = lock::close_existing_matching("", &[]) {
                        return ExitCode::from(1);
                    }
                }
                eprintln!("error: missing target name or file");
                usage();
                return ExitCode::from(2);
            };
            (cmd, target, rest)
        } else if !cmd.starts_with('-') {
            ("open", args[0].clone(), args[1..].to_vec())
        } else {
            eprintln!("error: unknown option `{cmd}`");
            usage();
            return ExitCode::from(2);
        };

    if eff_cmd == "check" {
        return cmd_check(&raw_target);
    }

    let ov = match parse_overrides(&rest_args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let (target_name, target_win, raw_lock_key) = split_window_target(&raw_target);
    let explicit_layout = ov.layout.as_deref().map(tsx::resolve_tsx_path);
    let candidate_path = explicit_layout
        .clone()
        .unwrap_or_else(|| tsx::resolve_tsx_path(target_name));
    let canonical_str = std::fs::canonicalize(&candidate_path)
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let stem_str = candidate_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(target_name)
        .to_string();
    let lock_key = if !canonical_str.is_empty() {
        match target_win {
            Some(w) => format!("{canonical_str}__{w}"),
            None => canonical_str.clone(),
        }
    } else {
        raw_lock_key
    };

    if eff_cmd == "toggle" {
        let aliases: Vec<&str> = [
            canonical_str.as_str(),
            stem_str.as_str(),
            target_name,
            raw_target.as_str(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
        match lock::close_existing_matching(&lock_key, &aliases) {
            Ok(true) => return ExitCode::from(1),
            Ok(false) => {}
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        }
    }

    let must_load = explicit_layout.is_some()
        || target_name.contains('/')
        || target_name.ends_with(".tsx")
        || target_name.ends_with(".jsx")
        || candidate_path.exists();

    let (spec, template) = if must_load {
        let module = match tsx::load_module(&candidate_path) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        };
        let rt = match Runtime::new(module) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        };
        let st = match build_state(&ov) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        };
        let tpl = match TemplateData::from_runtime(rt, target_win.map(ToString::to_string), st) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::from(2);
            }
        };
        let mut spec = if let Some(kind) = ov.kind {
            let mut s = defaults_for(tpl.win().spec.name.clone(), kind);
            s.accent_rgb = tpl.win().spec.accent_rgb;
            s
        } else {
            tpl.win().spec.clone()
        };
        ov.apply_to(&mut spec);
        (spec, Some(tpl))
    } else {
        let mut spec = defaults_for(target_name.to_string(), ov.kind.unwrap_or(WindowKind::Popup));
        ov.apply_to(&mut spec);
        (spec, None)
    };

    let _guard = match lock::acquire_with_meta(&lock_key, &spec.name, &canonical_str, &stem_str) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    match wayland::run(spec, template, None, start) {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(2)
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_overrides_regardless_of_order() {
        let args: Vec<String> = [
            "--edge", "right", "--width", "33%", "--kind", "panel", "--slide", "200", "--dim",
            "0.2", "--var", "title=CPU",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let ov = parse_overrides(&args).unwrap();
        let mut spec = defaults_for("info".into(), ov.kind.unwrap());
        ov.apply_to(&mut spec);
        assert_eq!(spec.kind, WindowKind::Panel);
        assert_eq!(spec.width, Dim::Pct(33.0));
        assert_eq!(spec.slide_ms, 200);
        assert_eq!(spec.dim, 0.2);
        assert_eq!(ov.vars, vec!["title=CPU"]);
    }

    #[test]
    fn split_target_handles_colon() {
        assert_eq!(
            split_window_target("menus:Power"),
            ("menus", Some("Power"), "menus__Power".into())
        );
        assert_eq!(
            split_window_target("examples/power.tsx:Power"),
            (
                "examples/power.tsx",
                Some("Power"),
                "examples/power.tsx__Power".into()
            )
        );
        assert_eq!(split_window_target("info"), ("info", None, "info".into()));
    }
}
