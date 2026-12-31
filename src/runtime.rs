//! QuickJS-backed Plain JSX + Signals runtime + CSS-in-JS / HTML-to-apanel UI lowering.

use std::ffi::{CStr, CString};
use std::io::Write;
use std::os::raw::{c_char, c_int, c_void};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::cursor::Cursor;
use crate::action;
use crate::ffi::Rgba;
use crate::spec::{
    defaults_for, parse_anchor, parse_edge_anchor, parse_hex_rgb, parse_kind, CornerStyle, Dim,
    FocusMode, LayerKind, Margin, WindowKind,
};
use crate::state::{format_value, is_truthy, value_to_f64, State};
use crate::sys::{BuiltinUsage, SysSampler};
use crate::theme::Theme;
use crate::tsx::Module;
use crate::ui::{ActionRef, Align, Dir, EvalOutput, ResolvedNode, SelectInfo, SourceDef, WindowDef};

pub const JSX_SHIM_JS: &str = include_str!("jsx_shim.js");

type HostFn = unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> *mut c_char;

#[repr(C)]
struct QjsVm {
    _unused: [u8; 0],
}

extern "C" {
    fn qjs_vm_new(host_fn: HostFn, userdata: *mut c_void) -> *mut QjsVm;
    fn qjs_vm_free(vm: *mut QjsVm);
    fn qjs_eval(
        vm: *mut QjsVm,
        code: *const c_char,
        len: usize,
        filename: *const c_char,
        out_err: *mut *mut c_char,
    ) -> c_int;
    fn qjs_eval_bytecode(
        vm: *mut QjsVm,
        buf: *const u8,
        len: usize,
        out_err: *mut *mut c_char,
    ) -> c_int;
    fn qjs_compile_bytecode(
        code: *const c_char,
        len: usize,
        filename: *const c_char,
        out_buf: *mut *mut u8,
        out_len: *mut usize,
        out_err: *mut *mut c_char,
    ) -> c_int;
    fn qjs_call_json(
        vm: *mut QjsVm,
        fn_name: *const c_char,
        arg1_json: *const c_char,
        arg2_json: *const c_char,
        out_str: *mut *mut c_char,
    ) -> c_int;
    fn qjs_free_str(s: *mut c_char);
    fn qjs_free_bytes(buf: *mut u8);
}

pub fn compile_js_bytecode(filename: &str, code: &str) -> Result<Vec<u8>, String> {
    let c_file = CString::new(filename).unwrap_or_else(|_| CString::new("<js>").unwrap());
    let c_code = CString::new(code).map_err(|_| "NUL byte encountered in JS source".to_string())?;
    let mut out_ptr: *mut u8 = std::ptr::null_mut();
    let mut out_len: usize = 0;
    let mut err_ptr: *mut c_char = std::ptr::null_mut();
    let rc = unsafe {
        qjs_compile_bytecode(
            c_code.as_ptr(),
            code.len(),
            c_file.as_ptr(),
            &mut out_ptr,
            &mut out_len,
            &mut err_ptr,
        )
    };
    if rc != 0 {
        let msg = if err_ptr.is_null() {
            "QuickJS bytecode compilation failed".to_string()
        } else {
            unsafe {
                let s = CStr::from_ptr(err_ptr).to_string_lossy().into_owned();
                qjs_free_str(err_ptr);
                s
            }
        };
        return Err(msg);
    }
    let bytes = unsafe {
        let slice = std::slice::from_raw_parts(out_ptr, out_len);
        let vec = slice.to_vec();
        qjs_free_bytes(out_ptr);
        vec
    };
    Ok(bytes)
}

#[derive(Clone, Debug, Default)]
pub struct CallbackOutcome {
    pub state_changed: bool,
    pub exit_code: Option<i32>,
    pub open_target: Option<String>,
}

#[derive(Clone, Debug)]
struct TimerEntry {
    id: usize,
    due: Instant,
    interval: Option<Duration>,
}

#[derive(Default)]
pub struct HookState {
    pub commands: Vec<SourceDef>,
    timers: Vec<TimerEntry>,
}

impl HookState {
    pub fn next_timer_ms(&self, now: Instant) -> Option<i32> {
        self.timers
            .iter()
            .map(|t| {
                t.due
                    .saturating_duration_since(now)
                    .as_millis()
                    .min(i32::MAX as u128) as i32
            })
            .min()
    }
}

struct HostData {
    module_dir: Option<std::path::PathBuf>,
    builtins_snapshot: Map<String, Value>,
    sources_snapshot: Map<String, Value>,
    builtins: BuiltinUsage,
    sampler: SysSampler,
    hooks: HookState,
    theme: Theme,
    exit_code: Option<i32>,
    open_target: Option<String>,
    state_changed: bool,
}

impl Default for HostData {
    fn default() -> Self {
        let mut theme = Theme::default();
        theme.load_pywal();
        Self {
            module_dir: None,
            builtins_snapshot: Map::new(),
            sources_snapshot: Map::new(),
            builtins: BuiltinUsage::default(),
            sampler: SysSampler::default(),
            hooks: HookState::default(),
            theme,
            exit_code: None,
            open_target: None,
            state_changed: false,
        }
    }
}

fn c_malloc_json(val: Value) -> *mut c_char {
    let s = serde_json::to_string(&val).unwrap_or_else(|_| "null".to_string());
    let bytes = s.as_bytes();
    unsafe {
        let ptr = libc::malloc(bytes.len() + 1) as *mut u8;
        if ptr.is_null() {
            return std::ptr::null_mut();
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        *ptr.add(bytes.len()) = 0;
        ptr as *mut c_char
    }
}

unsafe extern "C" fn host_trampoline(
    userdata: *mut c_void,
    op_ptr: *const c_char,
    arg_ptr: *const c_char,
) -> *mut c_char {
    if userdata.is_null() || op_ptr.is_null() {
        return c_malloc_json(Value::Null);
    }
    let host = &mut *(userdata as *mut HostData);
    let op = CStr::from_ptr(op_ptr).to_string_lossy();
    let arg_raw = if arg_ptr.is_null() {
        "null".to_string()
    } else {
        CStr::from_ptr(arg_ptr).to_string_lossy().into_owned()
    };
    let arg: Value = serde_json::from_str(&arg_raw).unwrap_or(Value::Null);
    let res = handle_host_op(host, &op, arg);
    c_malloc_json(res)
}

/// Serves calls from `jsx_shim.js` into Rust (system values, commands,
/// timers, files, ...). New JS-visible features are usually added here.
fn handle_host_op(host: &mut HostData, op: &str, arg: Value) -> Value {
    match op {
        "use_source" => {
            let name = arg.as_str().unwrap_or("").trim();
            if !name.is_empty() {
                host.builtins.register(name);
                let root = name.split(['.', '[']).next().unwrap_or("");
                if !root.is_empty() && !host.builtins_snapshot.contains_key(root) {
                    let mut one = BuiltinUsage::default();
                    one.register(name);
                    let mut tmp = State::new();
                    host.sampler.sample_into(&one, &mut tmp);
                    for (k, v) in tmp.root_map() {
                        host.builtins_snapshot.insert(k.clone(), v.clone());
                    }
                }
            }
            lookup_path_in_map(&host.builtins_snapshot, name).unwrap_or(Value::Null)
        }
        "use_command" => {
            let name = arg.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            let cmd = arg.get("cmd").and_then(|v| v.as_str()).unwrap_or("").trim();
            let parse = arg
                .get("parse")
                .and_then(|v| v.as_str())
                .unwrap_or("text")
                .to_string();
            let every_ms = arg.get("every_ms").and_then(|v| v.as_u64());
            let path = arg
                .get("path")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let default_v = arg.get("default").cloned().unwrap_or(Value::Null);
            if !name.is_empty() && !cmd.is_empty() {
                if let Some(existing) = host.hooks.commands.iter_mut().find(|d| d.name == name) {
                    if existing.cmd != cmd
                        || existing.parse != parse
                        || existing.every_ms != every_ms
                        || existing.path != path
                    {
                        existing.cmd = cmd.to_string();
                        existing.parse = parse.clone();
                        existing.every_ms = every_ms;
                        existing.path = path;
                    }
                } else {
                    host.hooks.commands.push(SourceDef {
                        name: name.to_string(),
                        cmd: cmd.to_string(),
                        parse,
                        every_ms,
                        path,
                    });
                }
            }
            match host.sources_snapshot.get(name) {
                Some(v) if !v.is_null() => v.clone(),
                _ => default_v,
            }
        }
        "use_theme" => {
            if let Some(obj) = arg.as_object() {
                for (k, v) in obj {
                    if k == "pywal" {
                        if let Some(b) = v.as_bool() {
                            host.theme.pywal = b;
                            if b {
                                host.theme.load_pywal();
                            }
                        }
                    } else if let Some(s) = v.as_str() {
                        let _ = host.theme.set_token(k, s);
                    }
                }
            }
            let mut m = Map::new();
            for (k, rgb) in &host.theme.colors {
                m.insert(k.clone(), Value::String(format!("#{rgb:06x}")));
            }
            Value::Object(m)
        }
        "timer_add" => {
            let id = arg.get("id").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let ms = arg.get("ms").and_then(|v| v.as_u64()).unwrap_or(0);
            let repeat = arg.get("repeat").and_then(|v| v.as_bool()).unwrap_or(false);
            if id > 0 {
                let dur = Duration::from_millis(ms);
                host.hooks.timers.retain(|t| t.id != id);
                host.hooks.timers.push(TimerEntry {
                    id,
                    due: Instant::now() + dur,
                    interval: repeat.then_some(dur),
                });
            }
            Value::Null
        }
        "timer_clear" => {
            let id = arg.get("id").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            host.hooks.timers.retain(|t| t.id != id);
            Value::Null
        }
        "exec" => {
            let cmd = arg.as_str().unwrap_or("").trim();
            if !cmd.is_empty() {
                action::spawn_detached_sh(cmd);
            }
            Value::Null
        }
        "close" => {
            if let Some(n) = arg.as_i64() {
                host.exit_code = Some(n as i32);
            } else if arg.is_null() {
                host.exit_code = Some(1);
            } else {
                let text = format_value(&arg);
                let mut stdout = std::io::stdout().lock();
                let _ = writeln!(stdout, "{text}");
                let _ = stdout.flush();
                host.exit_code = Some(0);
            }
            Value::Null
        }
        "print" => {
            let text = arg.as_str().unwrap_or("");
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "{text}");
            let _ = stdout.flush();
            Value::Null
        }
        "open" => {
            let target = arg.get("target")
                .and_then(|v| v.as_str())
                .or_else(|| arg.as_str())
                .unwrap_or("")
                .trim();
            if !target.is_empty() {
                let resolved = resolve_open_target(host.module_dir.as_deref(), target);
                host.open_target = Some(resolved);
            }
            Value::Null
        }
        "read_file" => {
            let raw_path = arg.as_str().unwrap_or("").trim();
            let path = expand_user_path(raw_path);
            match std::fs::read_to_string(&path) {
                Ok(s) => Value::String(s),
                Err(_) => Value::Null,
            }
        }
        "write_file" => {
            let raw_path = arg.get("path").and_then(|v| v.as_str()).unwrap_or("").trim();
            let content = arg.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let path = expand_user_path(raw_path);
            if path.as_os_str().is_empty() {
                return Value::Bool(false);
            }
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            Value::Bool(std::fs::write(&path, content).is_ok())
        }
        "log" => {
            let lvl = arg.get("level").and_then(|v| v.as_str()).unwrap_or("info");
            let msg = arg.get("msg").and_then(|v| v.as_str()).unwrap_or("");
            if lvl == "info" {
                eprintln!("[apanel] {msg}");
            } else {
                eprintln!("[apanel:{lvl}] {msg}");
            }
            Value::Null
        }
        _ => Value::Null,
    }
}

fn expand_user_path(raw: &str) -> std::path::PathBuf {
    let home = std::env::var_os("HOME")
        .map(|h| h.to_string_lossy().into_owned())
        .unwrap_or_default();
    let s = if let Some(rest) = raw.strip_prefix("~/") {
        if home.is_empty() {
            raw.to_string()
        } else {
            format!("{home}/{rest}")
        }
    } else if raw == "~" && !home.is_empty() {
        home
    } else if !home.is_empty() && raw.contains("$HOME") {
        raw.replace("$HOME", &home)
    } else {
        raw.to_string()
    };
    std::path::PathBuf::from(s)
}

fn resolve_open_target(module_dir: Option<&std::path::Path>, target: &str) -> String {
    let mut parts = target.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("").trim();
    let tail = parts.next().unwrap_or("").trim();
    if head.is_empty() || head.starts_with('/') {
        return target.to_string();
    }
    let (file_part, win_part) = match head.split_once(':') {
        Some((f, w)) => (f, Some(w)),
        None => (head, None),
    };
    if let Some(dir) = module_dir {
        for ext in ["", ".tsx", ".jsx", ".ts", ".js"] {
            if file_part.ends_with(".tsx")
                || file_part.ends_with(".jsx")
                || file_part.ends_with(".ts")
                || file_part.ends_with(".js")
            {
                if !ext.is_empty() {
                    continue;
                }
            }
            let cand = dir.join(format!("{file_part}{ext}"));
            if cand.is_file() {
                let mut out = cand.display().to_string();
                if let Some(w) = win_part {
                    out.push(':');
                    out.push_str(w);
                }
                if !tail.is_empty() {
                    out.push(' ');
                    out.push_str(tail);
                }
                return out;
            }
        }
    }
    target.to_string()
}

fn lookup_path_in_map(map: &Map<String, Value>, path: &str) -> Option<Value> {
    if path.is_empty() {
        return None;
    }
    let mut parts = path.split('.');
    let first = parts.next()?;
    let mut cur = map.get(first)?.clone();
    for seg in parts {
        cur = match &cur {
            Value::Object(m) => m.get(seg)?.clone(),
            Value::Array(arr) => arr.get(seg.parse::<usize>().ok()?)?.clone(),
            _ => return None,
        };
    }
    Some(cur)
}

pub struct Runtime {
    vm: *mut QjsVm,
    host: *mut HostData,
    pub win_def: WindowDef,
    pub eval_out: EvalOutput,
    pub hooks: HookState,
    pub builtins: BuiltinUsage,
    pub theme: Theme,
    /// Mirrors controlled `<input>` values into `State` so `wayland.rs` edits work cleanly.
    input_syncs: Vec<(String, String)>,
}

impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            if !self.vm.is_null() {
                qjs_vm_free(self.vm);
                self.vm = std::ptr::null_mut();
            }
            if !self.host.is_null() {
                drop(Box::from_raw(self.host));
                self.host = std::ptr::null_mut();
            }
        }
    }
}

impl Runtime {
    pub fn new(module: Module) -> Result<Self, String> {
        let mut host_box = Box::new(HostData::default());
        host_box.module_dir = std::path::Path::new(&module.file)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
        let theme = host_box.theme.clone();
        let host_ptr = Box::into_raw(host_box);

        let vm = unsafe { qjs_vm_new(host_trampoline, host_ptr as *mut c_void) };
        if vm.is_null() {
            unsafe { drop(Box::from_raw(host_ptr)) };
            return Err("failed to initialize QuickJS VM".into());
        }

        let rt = Self {
            vm,
            host: host_ptr,
            win_def: WindowDef {
                cursor: None,
                spec: defaults_for("apanel".into(), WindowKind::Popup),
                bg: None,
                border: None,
                border_width: 1.0,
                radius: 12.0,
                padding: Margin::all(20),
                gap: 10.0,
            },
            eval_out: EvalOutput::default(),
            hooks: HookState::default(),
            builtins: BuiltinUsage::default(),
            theme,
            input_syncs: Vec::new(),
        };

        rt.eval_js("<jsx_shim>", JSX_SHIM_JS)?;
        rt.eval_js(&module.file, &module.code)?;
        Ok(rt)
    }

    pub fn from_bytecode(shim_bc: &[u8], mod_bc: &[u8]) -> Result<Self, String> {
        let host_box = Box::new(HostData::default());
        let theme = host_box.theme.clone();
        let host_ptr = Box::into_raw(host_box);

        let vm = unsafe { qjs_vm_new(host_trampoline, host_ptr as *mut c_void) };
        if vm.is_null() {
            unsafe { drop(Box::from_raw(host_ptr)) };
            return Err("failed to initialize QuickJS VM".into());
        }

        let rt = Self {
            vm,
            host: host_ptr,
            win_def: WindowDef {
                cursor: None,
                spec: defaults_for("apanel".into(), WindowKind::Popup),
                bg: None,
                border: None,
                border_width: 1.0,
                radius: 12.0,
                padding: Margin::all(20),
                gap: 10.0,
            },
            eval_out: EvalOutput::default(),
            hooks: HookState::default(),
            builtins: BuiltinUsage::default(),
            theme,
            input_syncs: Vec::new(),
        };

        rt.eval_bytecode(shim_bc)?;
        rt.eval_bytecode(mod_bc)?;
        Ok(rt)
    }

    fn eval_bytecode(&self, bc: &[u8]) -> Result<(), String> {
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        let rc = unsafe { qjs_eval_bytecode(self.vm, bc.as_ptr(), bc.len(), &mut err_ptr) };
        if rc != 0 {
            let msg = if err_ptr.is_null() {
                "QuickJS bytecode evaluation failed".to_string()
            } else {
                unsafe {
                    let s = CStr::from_ptr(err_ptr).to_string_lossy().into_owned();
                    qjs_free_str(err_ptr);
                    s
                }
            };
            return Err(msg);
        }
        Ok(())
    }

    fn eval_js(&self, filename: &str, code: &str) -> Result<(), String> {
        let c_file = CString::new(filename).unwrap_or_else(|_| CString::new("<js>").unwrap());
        let c_code =
            CString::new(code).map_err(|_| "NUL byte encountered in JS source".to_string())?;
        let mut err_ptr: *mut c_char = std::ptr::null_mut();
        let rc = unsafe {
            qjs_eval(
                self.vm,
                c_code.as_ptr(),
                code.len(),
                c_file.as_ptr(),
                &mut err_ptr,
            )
        };
        if rc != 0 {
            let msg = if err_ptr.is_null() {
                "QuickJS evaluation failed".to_string()
            } else {
                unsafe {
                    let s = CStr::from_ptr(err_ptr).to_string_lossy().into_owned();
                    qjs_free_str(err_ptr);
                    s
                }
            };
            return Err(msg);
        }
        Ok(())
    }

    fn call_js(&self, fn_name: &str, arg1: Option<&Value>, arg2: Option<&Value>) -> Result<Value, String> {
        let c_fn = CString::new(fn_name).unwrap();
        let a1_str = arg1.map(|v| serde_json::to_string(v).unwrap_or_else(|_| "null".into()));
        let a2_str = arg2.map(|v| serde_json::to_string(v).unwrap_or_else(|_| "null".into()));
        let c_a1 = a1_str.as_deref().and_then(|s| CString::new(s).ok());
        let c_a2 = a2_str.as_deref().and_then(|s| CString::new(s).ok());

        let mut out_ptr: *mut c_char = std::ptr::null_mut();
        let rc = unsafe {
            qjs_call_json(
                self.vm,
                c_fn.as_ptr(),
                c_a1.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                c_a2.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                &mut out_ptr,
            )
        };
        let raw = if out_ptr.is_null() {
            "null".to_string()
        } else {
            unsafe {
                let s = CStr::from_ptr(out_ptr).to_string_lossy().into_owned();
                qjs_free_str(out_ptr);
                s
            }
        };
        if rc != 0 {
            return Err(raw);
        }
        serde_json::from_str(&raw).map_err(|e| format!("invalid QuickJS JSON output: {e}"))
    }

    fn sync_snapshots_from_state(&mut self, state: &State) {
        let host = unsafe { &mut *self.host };
        let map = state.root_map();
        host.builtins_snapshot = map.clone();
        host.sources_snapshot = map.clone();
        host.exit_code = None;
        host.open_target = None;
        host.state_changed = false;
    }

    fn pull_host_fields(&mut self) {
        let host = unsafe { &*self.host };
        self.builtins = host.builtins.clone();
        self.hooks.commands = host.hooks.commands.clone();
        self.hooks.timers = host.hooks.timers.clone();
        self.theme = host.theme.clone();
    }

    pub fn take_sampler(&mut self) -> SysSampler {
        let host = unsafe { &mut *self.host };
        std::mem::take(&mut host.sampler)
    }

    /// Runs the component and lowers the returned tree into `ui.rs` nodes.
    pub fn render(&mut self, state: &mut State, target_win: Option<&str>) -> Result<(), String> {
        self.sync_snapshots_from_state(state);
        let props_val = Value::Object(state.root_map().clone());
        let target_val = target_win.map(|s| Value::String(s.to_string())).unwrap_or(Value::Null);

        let tree_val = self.call_js("__renderApp", Some(&props_val), Some(&target_val))?;
        self.pull_host_fields();

        let nodes = tree_val
            .get("nodes")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]);

        let mut ctx = LowerCtx::new(&self.theme, state, target_win);
        let (win_def, out, syncs) = ctx.lower_root(nodes)?;
        self.win_def = win_def;
        self.eval_out = out;
        self.input_syncs = syncs;

        for (k, v) in &self.input_syncs {
            state.set(k.clone(), Value::String(v.clone()));
        }
        Ok(())
    }

    /// Calls a JS event handler (`onClick`, `onChange`, ...) by its id.
    pub fn invoke_callback(
        &mut self,
        cb_id: usize,
        args: Vec<Value>,
        state: &mut State,
    ) -> CallbackOutcome {
        self.sync_snapshots_from_state(state);
        let arg_val = match args.into_iter().next() {
            None => Value::Null,
            Some(v) => v,
        };
        let mut outcome = CallbackOutcome::default();
        match self.call_js("__invokeCb", Some(&json!(cb_id)), Some(&arg_val)) {
            Ok(res) => {
                if res.get("dirty").and_then(|v| v.as_bool()).unwrap_or(false) {
                    outcome.state_changed = true;
                }
            }
            Err(e) => eprintln!("callback error: {e}"),
        }
        self.pull_host_fields();
        let host = unsafe { &mut *self.host };
        if host.state_changed {
            outcome.state_changed = true;
        }
        if host.exit_code.is_some() {
            outcome.exit_code = host.exit_code;
        }
        outcome.open_target = host.open_target.take();
        outcome
    }

    /// Runs any `setTimeout` / `setInterval` callbacks that are due.
    pub fn fire_due_timers(&mut self, now: Instant, state: &mut State) -> CallbackOutcome {
        self.sync_snapshots_from_state(state);
        let mut outcome = CallbackOutcome::default();
        let due_ids: Vec<usize> = {
            let host = unsafe { &*self.host };
            host.hooks
                .timers
                .iter()
                .filter(|t| now >= t.due)
                .map(|t| t.id)
                .collect()
        };
        if due_ids.is_empty() {
            return outcome;
        }

        // Update intervals / remove one-shot timers before running callbacks
        {
            let host = unsafe { &mut *self.host };
            host.hooks.timers.retain_mut(|t| {
                if !due_ids.contains(&t.id) {
                    return true;
                }
                if let Some(iv) = t.interval {
                    t.due = now + iv;
                    true
                } else {
                    false
                }
            });
        }

        for id in due_ids {
            match self.call_js("__fireTimer", Some(&json!(id)), None) {
                Ok(res) => {
                    if res.get("dirty").and_then(|v| v.as_bool()).unwrap_or(false) {
                        outcome.state_changed = true;
                    }
                }
                Err(e) => eprintln!("timer error: {e}"),
            }
        }
        self.pull_host_fields();
        let host = unsafe { &mut *self.host };
        if host.state_changed {
            outcome.state_changed = true;
        }
        if host.exit_code.is_some() {
            outcome.exit_code = host.exit_code;
        }
        outcome.open_target = host.open_target.take();
        outcome
    }
}

// ===================================================================== Lowering

struct LowerCtx<'a> {
    theme: &'a Theme,
    state: &'a State,
    target_win: Option<&'a str>,
    input_seq: usize,
    input_syncs: Vec<(String, String)>,
    select_info: Option<SelectInfo>,
    autofocus_input: Option<String>,
    on_key_down: Option<usize>,
}

impl<'a> LowerCtx<'a> {
    fn new(theme: &'a Theme, state: &'a State, target_win: Option<&'a str>) -> Self {
        Self {
            theme,
            state,
            target_win,
            input_seq: 0,
            input_syncs: Vec::new(),
            select_info: None,
            autofocus_input: None,
            on_key_down: None,
        }
    }

    /// Turns the root element into the window definition plus its children.
    fn lower_root(
        &mut self,
        roots: &[Value],
    ) -> Result<(WindowDef, EvalOutput, Vec<(String, String)>), String> {
        let mut iter = roots.iter().filter(|n| n.is_object());
        let Some(first) = iter.next() else {
            let win = self.default_win_def(WindowKind::Popup, self.target_win.unwrap_or("apanel"));
            return Ok((win, EvalOutput::default(), Vec::new()));
        };

        let tag = first
            .get("tag")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        if matches!(tag.as_str(), "__window__" | "window" | "panel" | "popup" | "corner") {
            let win = self.lower_window_def(&tag, first)?;
            if let Some(kd) = extract_cb_id(first.get("props"), &["onKeyDown", "onkeydown"]) {
                self.on_key_down = Some(kd);
            }
            let children = first
                .get("children")
                .and_then(|v| v.as_array())
                .map(|a| a.as_slice())
                .unwrap_or(&[]);
            let nodes = self.lower_children(children);
            return Ok((
                win,
                EvalOutput {
                    nodes,
                    select: self.select_info.take(),
                    autofocus_input: self.autofocus_input.take(),
                    on_key_down: self.on_key_down,
                },
                std::mem::take(&mut self.input_syncs),
            ));
        }

        // Plain React component without `<Window>` wrapper -> lift sensible window styling from root element
        let mut win = self.default_win_def(WindowKind::Popup, self.target_win.unwrap_or("apanel"));
        let p = first.get("props");
        let st = p.and_then(|m| m.get("style"));
        if let Some(w_str) = prop_or_style_str(p, st, &["width", "w"]) {
            if let Ok(d) = Dim::parse(&w_str) {
                win.spec.width = d;
            }
        }
        if let Some(h_str) = prop_or_style_str(p, st, &["height", "h"]) {
            if let Ok(d) = Dim::parse(&h_str) {
                win.spec.height = d;
            }
        }
        if let Some(bg) = prop_or_style_str(p, st, &["backgroundColor", "background", "bg"]) {
            win.bg = Some(bg);
        }
        if let Some(r) = prop_or_style_f64(p, st, &["borderRadius", "radius"]) {
            win.radius = r;
        }
        let mut nodes = Vec::new();
        for root in roots {
            self.lower_node(root, &mut nodes);
        }
        Ok((
            win,
            EvalOutput {
                nodes,
                select: self.select_info.take(),
                autofocus_input: self.autofocus_input.take(),
                on_key_down: self.on_key_down,
            },
            std::mem::take(&mut self.input_syncs),
        ))
    }

    fn default_win_def(&self, kind: WindowKind, name: &str) -> WindowDef {
        let mut spec = defaults_for(name.to_string(), kind);
        if kind == WindowKind::Popup {
            spec.height = Dim::Auto;
        }
        WindowDef {
            cursor: None,
            spec,
            bg: Some("bg".into()),
            border: Some("border".into()),
            border_width: 1.0,
            radius: match kind {
                WindowKind::Panel => 0.0,
                WindowKind::Popup => 12.0,
                WindowKind::Corner => 0.0,
            },
            padding: match kind {
                WindowKind::Panel => Margin::all(24),
                WindowKind::Popup => Margin::all(20),
                WindowKind::Corner => Margin::all(0),
            },
            gap: 10.0,
        }
    }

    fn lower_window_def(&self, tag: &str, vnode: &Value) -> Result<WindowDef, String> {
        let p = vnode.get("props");
        let st = p.and_then(|m| m.get("style"));
        let kind = match tag {
            "panel" => WindowKind::Panel,
            "popup" => WindowKind::Popup,
            "corner" => WindowKind::Corner,
            _ => match prop_str(p, &["kind"]) {
                Some(k) => parse_kind(&k)?,
                None => WindowKind::Popup,
            },
        };
        let name = prop_str(p, &["name"])
            .unwrap_or_else(|| self.target_win.unwrap_or("apanel").to_string());
        let mut def = self.default_win_def(kind, &name);

        if let Some(layer) = prop_str(p, &["layer"]) {
            def.spec.layer = LayerKind::parse(&layer)?;
        }
        if let Some(edge) = prop_str(p, &["edge"]) {
            def.spec.anchor = parse_edge_anchor(&edge)?;
            if kind == WindowKind::Panel && edge != "top" && edge != "bottom" {
                // left/right panel defaults stay clean
            }
        }
        if let Some(anchor) = prop_str(p, &["anchor"]) {
            def.spec.anchor = parse_anchor(&anchor)?;
        }
        if let Some(w) = prop_or_style_str(p, st, &["width", "w"]) {
            def.spec.width = Dim::parse(&w)?;
        }
        if let Some(h) = prop_or_style_str(p, st, &["height", "h"]) {
            def.spec.height = Dim::parse(&h)?;
        }
        if let Some(m) = prop_or_style_str(p, st, &["margin"]) {
            def.spec.margin = Margin::parse(&m)?;
        }
        if let Some(ex) = prop_f64(p, &["exclusive"]) {
            def.spec.exclusive = ex as i32;
        }
        if let Some(f) = prop_str(p, &["focus"]) {
            def.spec.focus = FocusMode::parse(&f)?;
        }
        if let Some(d) = prop_f64(p, &["dim"]) {
            def.spec.dim = d.clamp(0.0, 1.0);
        }
        if let Some(co) = prop_bool(p, &["clickOutside", "click_outside"]) {
            def.spec.click_outside = co;
        }
        if let Some(sl) = prop_f64(p, &["slide", "slideMs", "slide_ms"]) {
            def.spec.slide_ms = sl.max(0.0) as u32;
        }
        if let Some(cs) = prop_str(p, &["cornerStyle", "corner_style", "corner-style"]) {
            def.spec.corner_style = CornerStyle::parse(&cs)?;
        }
        if let Some(a) = prop_f64(p, &["alpha"]) {
            def.spec.alpha = a.clamp(0.0, 1.0);
        }
        if let Some(b) = prop_bool(p, &["blur"]) {
            def.spec.blur = b;
        } else if prop_or_style_str(p, st, &["backdropFilter", "backdrop_filter"])
            .is_some_and(|v| v.contains("blur"))
        {
            def.spec.blur = true;
        }
        if let Some(c) = prop_str(p, &["color"]) {
            if let Ok(rgb) = parse_hex_rgb(&c) {
                def.spec.accent_rgb = rgb;
            } else if let Some(rgba) = self.theme.resolve(&c) {
                def.spec.accent_rgb = ((rgba.r * 255.0) as u32) << 16
                    | ((rgba.g * 255.0) as u32) << 8
                    | ((rgba.b * 255.0) as u32);
            }
        }
        if let Some(bg) = prop_or_style_str(p, st, &["backgroundColor", "background", "bg"]) {
            def.bg = Some(bg);
        }
        if let Some(b_str) = prop_or_style_str(p, st, &["border"]) {
            let (bw, bc) = parse_css_border(&b_str);
            if let Some(w) = bw {
                def.border_width = w;
            }
            if let Some(c) = bc {
                def.border = Some(c);
            }
        }
        if let Some(bc) = prop_or_style_str(p, st, &["borderColor"]) {
            def.border = Some(bc);
        }
        if let Some(bw) = prop_or_style_f64(p, st, &["borderWidth", "border_width"]) {
            def.border_width = bw;
        }
        if let Some(r) = prop_or_style_f64(p, st, &["borderRadius", "radius"]) {
            def.radius = r;
        }
        if let Some(pad) = parse_padding(p, st) {
            def.padding = pad;
        }
        if let Some(gap) = prop_or_style_f64(p, st, &["gap"]) {
            def.gap = gap;
        }
        def.cursor = parse_cursor(p, st);
        Ok(def)
    }

    fn lower_children(&mut self, children: &[Value]) -> Vec<ResolvedNode> {
        let mut out = Vec::new();
        for c in children {
            self.lower_node(c, &mut out);
        }
        out
    }

    /// Maps one HTML-like element to apanel nodes. New tags go in this match.
    fn lower_node(&mut self, node: &Value, out: &mut Vec<ResolvedNode>) {
        match node {
            Value::Null | Value::Bool(_) => return,
            Value::String(s) => {
                if !s.is_empty() {
                    out.push(ResolvedNode::Text {
                        cursor: None,
                        content: s.clone(),
                        size: 13.0,
                        weight: 400,
                        color: self.color("fg"),
                        align: Align::Start,
                        grow: 0.0,
                        width: None,
                        ellipsize: false,
                        markup: false,
                    });
                }
                return;
            }
            Value::Number(n) => {
                out.push(ResolvedNode::Text {
                    cursor: None,
                    content: n.to_string(),
                    size: 13.0,
                    weight: 400,
                    color: self.color("fg"),
                    align: Align::Start,
                    grow: 0.0,
                    width: None,
                    ellipsize: false,
                    markup: false,
                });
                return;
            }
            Value::Array(arr) => {
                for item in arr {
                    self.lower_node(item, out);
                }
                return;
            }
            Value::Object(_) => {}
        }

        let tag = node
            .get("tag")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let p = node.get("props");
        let st = p.and_then(|m| m.get("style"));
        let children_val = node
            .get("children")
            .and_then(|v| v.as_array())
            .map(|a| a.as_slice())
            .unwrap_or(&[]);

        if let Some(kd) = extract_cb_id(p, &["onKeyDown", "onkeydown"]) {
            if self.on_key_down.is_none() {
                self.on_key_down = Some(kd);
            }
        }

        match tag.as_str() {
            "button" => {
                out.push(self.lower_button(p, st, children_val, true));
            }
            "div" | "section" | "header" | "footer" | "main" | "nav" | "aside" | "article"
            | "ul" | "ol" | "li" | "form" | "box" => {
                let on_click = extract_action(p, &["onClick", "on_click"]);
                let on_right = extract_action(p, &["onContextMenu", "onRightClick", "onRight", "on_right"]);
                let on_middle = extract_action(p, &["onMiddleClick", "onMiddle", "on_middle"]);
                if on_click.is_some() || on_right.is_some() || on_middle.is_some() {
                    out.push(self.lower_button(p, st, children_val, false));
                } else {
                    out.push(self.lower_box(p, st, children_val));
                }
            }
            "span" | "p" | "label" | "h1" | "h2" | "h3" | "h4" | "strong" | "b" | "em"
            | "code" | "small" | "text" => {
                out.push(self.lower_text(&tag, p, st, children_val));
            }
            "input" => {
                let typ = prop_str(p, &["type"]).unwrap_or_else(|| "text".into());
                if typ.eq_ignore_ascii_case("range") {
                    out.push(self.lower_slider(p, st));
                } else {
                    out.push(self.lower_input(p, st));
                }
            }
            "slider" => out.push(self.lower_slider(p, st)),
            "progress" | "bar" => out.push(self.lower_bar(p, st)),
            "hr" => {
                let col = prop_or_style_str(p, st, &["borderColor", "backgroundColor", "color"])
                    .and_then(|s| self.resolve_css_color(&s))
                    .unwrap_or_else(|| self.color("border"));
                out.push(ResolvedNode::Spacer {
                    size: prop_or_style_f64(p, st, &["height", "size"]),
                    grow: parse_grow(p, st),
                    line: true,
                    color: col,
                });
            }
            "spacer" => {
                let line = prop_bool(p, &["line"]).unwrap_or(false);
                let col = prop_or_style_str(p, st, &["color", "borderColor"])
                    .and_then(|s| self.resolve_css_color(&s))
                    .unwrap_or_else(|| self.color("border"));
                out.push(ResolvedNode::Spacer {
                    size: prop_or_style_f64(p, st, &["size", "height", "width"]),
                    grow: parse_grow(p, st),
                    line,
                    color: col,
                });
            }
            "img" | "image" => {
                let src = prop_str(p, &["src"]).unwrap_or_default();
                let size = prop_or_style_f64(p, st, &["size", "width", "height"]).unwrap_or(24.0);
                let tint = prop_or_style_str(p, st, &["tint", "color"])
                    .and_then(|s| self.resolve_css_color(&s));
                out.push(ResolvedNode::Image { cursor: parse_cursor(p, st), src, size, tint });
            }
            "select" => {
                out.push(self.lower_select(p, st));
            }
            _ => {
                // Unknown tag with children acts as a container box
                if !children_val.is_empty() {
                    out.push(self.lower_box(p, st, children_val));
                }
            }
        }
    }

    fn lower_box(&mut self, p: Option<&Value>, st: Option<&Value>, children: &[Value]) -> ResolvedNode {
        let dir = parse_dir(p, st);
        let gap = prop_or_style_f64(p, st, &["gap"]).unwrap_or(if dir == Dir::Row { 8.0 } else { 6.0 });
        let padding = parse_padding(p, st).unwrap_or(Margin::all(0));
        let align = parse_align(p, st);
        let grow = parse_grow(p, st);
        let width = prop_or_style_f64(p, st, &["width", "w"]);
        let height = prop_or_style_f64(p, st, &["height", "h"]);
        let mut bg = prop_or_style_str(p, st, &["backgroundColor", "background", "bg"])
            .and_then(|s| self.resolve_css_color(&s));
        let opacity = prop_or_style_f64(p, st, &["opacity"]).map(|o| o.clamp(0.0, 1.0));
        if let (Some(ref mut c), Some(op)) = (&mut bg, opacity) {
            c.a *= op;
        }
        let mut border = None;
        let mut border_w = 1.0;
        if let Some(b_str) = prop_or_style_str(p, st, &["border"]) {
            let (bw, bc) = parse_css_border(&b_str);
            if let Some(w) = bw {
                border_w = w;
            }
            if let Some(cs) = bc {
                border = self.resolve_css_color(&cs);
            }
        }
        if let Some(bc) = prop_or_style_str(p, st, &["borderColor"]) {
            border = self.resolve_css_color(&bc);
        }
        if let Some(bw) = prop_or_style_f64(p, st, &["borderWidth", "border_width"]) {
            border_w = bw;
        }
        let radius = prop_or_style_f64(p, st, &["borderRadius", "radius"]).unwrap_or(0.0);

        let mut kid_nodes = self.lower_children(children);

        // Support CSS `justifyContent: "space-between" | "flex-end" | "end"` cleanly
        if let Some(jc) = prop_or_style_str(p, st, &["justifyContent", "justify"]) {
            let jc_l = jc.to_ascii_lowercase();
            let transparent = Rgba::new(0.0, 0.0, 0.0, 0.0);
            if jc_l == "space-between" && kid_nodes.len() > 1 {
                let any_grow = kid_nodes.iter().any(|n| node_grow(n) > 0.0);
                if !any_grow {
                    let mut spaced = Vec::with_capacity(kid_nodes.len() * 2 - 1);
                    for (i, n) in kid_nodes.into_iter().enumerate() {
                        if i > 0 {
                            spaced.push(ResolvedNode::Spacer {
                                size: None,
                                grow: 1.0,
                                line: false,
                                color: transparent,
                            });
                        }
                        spaced.push(n);
                    }
                    kid_nodes = spaced;
                }
            } else if (jc_l == "flex-end" || jc_l == "end") && !kid_nodes.is_empty() {
                kid_nodes.insert(
                    0,
                    ResolvedNode::Spacer {
                        size: None,
                        grow: 1.0,
                        line: false,
                        color: transparent,
                    },
                );
            }
        }

        ResolvedNode::Box {
            cursor: parse_cursor(p, st),
            dir,
            gap,
            padding,
            align,
            grow,
            width,
            height,
            bg,
            border,
            border_w,
            radius,
            children: kid_nodes,
        }
    }

    fn lower_text(&self, tag: &str, p: Option<&Value>, st: Option<&Value>, children: &[Value]) -> ResolvedNode {
        let mut content = String::new();
        collect_plain_text(children, &mut content);
        if content.is_empty() {
            if let Some(val) = prop_str(p, &["value", "text", "label"]) {
                content = val;
            }
        }

        let (def_size, def_weight, def_color_tok) = match tag {
            "h1" => (24.0, 700u32, "fg"),
            "h2" => (19.0, 700u32, "fg"),
            "h3" => (16.0, 600u32, "fg"),
            "h4" => (14.0, 600u32, "fg"),
            "strong" | "b" => (13.0, 700u32, "fg"),
            "small" => (11.0, 400u32, "muted"),
            _ => (13.0, 400u32, "fg"),
        };

        let size = prop_or_style_f64(p, st, &["fontSize", "size"]).unwrap_or(def_size);
        let weight = prop_or_style_str(p, st, &["fontWeight", "weight"])
            .map(|w| parse_font_weight(&w))
            .unwrap_or(def_weight);

        let mut color = prop_or_style_str(p, st, &["color"])
            .and_then(|s| self.resolve_css_color(&s))
            .unwrap_or_else(|| self.color(def_color_tok));
        if let Some(op) = prop_or_style_f64(p, st, &["opacity"]) {
            color.a *= op.clamp(0.0, 1.0);
        }

        let align = prop_or_style_str(p, st, &["textAlign", "align"])
            .map(|a| parse_align_str(&a))
            .unwrap_or(Align::Start);
        let grow = parse_grow(p, st);
        let width = prop_or_style_f64(p, st, &["width", "w"]);
        let ellipsize = prop_bool(p, &["ellipsize"]).unwrap_or_else(|| {
            prop_or_style_str(p, st, &["textOverflow"]).is_some_and(|s| s == "ellipsis")
        });
        let markup = prop_bool(p, &["markup"]).unwrap_or(false);

        ResolvedNode::Text {
            cursor: parse_cursor(p, st),
            content,
            size,
            weight,
            color,
            align,
            grow,
            width,
            ellipsize,
            markup,
        }
    }

    /// Lowers `<button>`, and any box that has a click handler.
    fn lower_button(
        &mut self,
        p: Option<&Value>,
        st: Option<&Value>,
        children: &[Value],
        is_native_button: bool,
    ) -> ResolvedNode {
        let id = prop_str(p, &["id"]);
        let selected = prop_bool(p, &["selected"]).unwrap_or(false);
        let default_bg = if is_native_button {
            Some(self.color("surface"))
        } else {
            None
        };
        let bg = prop_or_style_str(p, st, &["backgroundColor", "background", "bg"])
            .and_then(|s| self.resolve_css_color(&s))
            .or(default_bg);
        let hover_bg = prop_or_style_str(p, st, &["hoverBg", "hover_bg"])
            .and_then(|s| self.resolve_css_color(&s));
        let press_bg = prop_or_style_str(p, st, &["pressBg", "press_bg"])
            .and_then(|s| self.resolve_css_color(&s));
        let selected_bg = prop_or_style_str(p, st, &["selectedBg", "selected_bg"])
            .and_then(|s| self.resolve_css_color(&s));
        let accent = self.color("accent");
        let radius = prop_or_style_f64(p, st, &["borderRadius", "radius"]).unwrap_or(8.0);
        let padding = parse_padding(p, st).unwrap_or(if is_native_button {
            Margin::vh(8, 12)
        } else {
            Margin::all(0)
        });
        let dir = parse_dir(p, st);
        let gap = prop_or_style_f64(p, st, &["gap"]).unwrap_or(6.0);
        let grow = parse_grow(p, st);
        let width = prop_or_style_f64(p, st, &["width", "w"]);

        let on_click = extract_action(p, &["onClick", "on_click"]);
        let on_right = extract_action(p, &["onContextMenu", "onRightClick", "onRight", "on_right"]);
        let on_middle = extract_action(p, &["onMiddleClick", "onMiddle", "on_middle"]);

        let inherited_color = prop_or_style_str(p, st, &["color"]).and_then(|s| self.resolve_css_color(&s));
        let inherited_size = prop_or_style_f64(p, st, &["fontSize", "size"]);
        let inherited_weight = prop_or_style_str(p, st, &["fontWeight", "weight"]).map(|w| parse_font_weight(&w));
        let inherited_align = prop_or_style_str(p, st, &["textAlign", "align"]).map(|a| parse_align_str(&a));

        let mut kid_nodes = self.lower_children(children);
        if kid_nodes.is_empty() {
            if let Some(lbl) = prop_str(p, &["label", "text"]) {
                kid_nodes.push(ResolvedNode::Text {
                    cursor: None,
                    content: lbl,
                    size: inherited_size.unwrap_or(13.0),
                    weight: inherited_weight.unwrap_or(400),
                    color: inherited_color.unwrap_or_else(|| self.color("fg")),
                    align: inherited_align.unwrap_or(Align::Center),
                    grow: 1.0,
                    width: None,
                    ellipsize: false,
                    markup: false,
                });
            }
        } else {
            let single_raw_label = is_native_button
                && children.len() == 1
                && (children[0].is_string() || children[0].is_number());
            for k in &mut kid_nodes {
                if let ResolvedNode::Text {
                    color,
                    size,
                    weight,
                    align,
                    grow,
                    ..
                } = k
                {
                    if single_raw_label {
                        *align = Align::Center;
                        *grow = 1.0;
                    }
                    if let Some(c) = inherited_color {
                        *color = c;
                    }
                    if let Some(s) = inherited_size {
                        *size = s;
                    }
                    if let Some(w) = inherited_weight {
                        *weight = w;
                    }
                    if let Some(a) = inherited_align {
                        *align = a;
                    }
                }
            }
        }

        ResolvedNode::Button {
            cursor: parse_cursor(p, st),
            id,
            width,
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
            grow,
            on_click,
            on_right,
            on_middle,
            children: kid_nodes,
        }
    }

    fn lower_bar(&self, p: Option<&Value>, st: Option<&Value>) -> ResolvedNode {
        let value = prop_f64(p, &["value"]).unwrap_or(0.0);
        let min = prop_f64(p, &["min"]).unwrap_or(0.0);
        let max = prop_f64(p, &["max"]).unwrap_or(100.0);
        let height = prop_or_style_f64(p, st, &["height", "h"]).unwrap_or(6.0);
        let width = prop_or_style_f64(p, st, &["width", "w"]);
        let grow = parse_grow(p, st);
        let radius = prop_or_style_f64(p, st, &["borderRadius", "radius"]).unwrap_or(height / 2.0);
        let color = prop_or_style_str(p, st, &["color", "accentColor"])
            .and_then(|s| self.resolve_css_color(&s))
            .unwrap_or_else(|| self.color("accent"));
        let track = prop_or_style_str(p, st, &["track", "backgroundColor"])
            .and_then(|s| self.resolve_css_color(&s))
            .unwrap_or_else(|| self.color("track"));

        ResolvedNode::Bar {
            cursor: parse_cursor(p, st),
            value,
            min,
            max,
            height,
            width,
            grow,
            radius,
            color,
            track,
        }
    }

    fn lower_slider(&self, p: Option<&Value>, st: Option<&Value>) -> ResolvedNode {
        let id = prop_str(p, &["id"]);
        let var = prop_str(p, &["var", "name"]);
        let value = prop_f64(p, &["value", "defaultValue"]).unwrap_or(0.0);
        let min = prop_f64(p, &["min"]).unwrap_or(0.0);
        let max = prop_f64(p, &["max"]).unwrap_or(100.0);
        let step = prop_f64(p, &["step"]).unwrap_or(1.0);
        let height = prop_or_style_f64(p, st, &["height", "h"]).unwrap_or(6.0);
        let color = prop_or_style_str(p, st, &["color", "accentColor"])
            .and_then(|s| self.resolve_css_color(&s))
            .unwrap_or_else(|| self.color("accent"));
        let track = prop_or_style_str(p, st, &["track", "backgroundColor"])
            .and_then(|s| self.resolve_css_color(&s))
            .unwrap_or_else(|| self.color("track"));
        let grow = parse_grow(p, st);
        let on_change = extract_action(p, &["onChange", "on_change"]);

        ResolvedNode::Slider {
            cursor: parse_cursor(p, st),
            id,
            var,
            value,
            min,
            max,
            step,
            height,
            color,
            track,
            grow,
            on_change,
        }
    }

    fn lower_input(&mut self, p: Option<&Value>, st: Option<&Value>) -> ResolvedNode {
        let id = prop_str(p, &["id"]);
        let seq = self.input_seq;
        self.input_seq += 1;
        let var = prop_str(p, &["var", "name"])
            .or_else(|| id.clone())
            .unwrap_or_else(|| format!("__input_{seq}"));

        let placeholder = prop_str(p, &["placeholder"]).unwrap_or_default();
        let value = if let Some(v) = prop_str(p, &["value"]) {
            self.input_syncs.push((var.clone(), v.clone()));
            v
        } else {
            self.state
                .get_path(&var)
                .map(format_value)
                .or_else(|| prop_str(p, &["defaultValue"]))
                .unwrap_or_default()
        };

        let autofocus = prop_bool(p, &["autoFocus", "autofocus"]).unwrap_or(false);
        if autofocus && self.autofocus_input.is_none() {
            self.autofocus_input = Some(var.clone());
        }

        let height = prop_or_style_f64(p, st, &["height", "h"]).unwrap_or(36.0);
        let bg = prop_or_style_str(p, st, &["backgroundColor", "background", "bg"])
            .and_then(|s| self.resolve_css_color(&s))
            .unwrap_or_else(|| self.color("surface"));
        let border = prop_or_style_str(p, st, &["borderColor"])
            .and_then(|s| self.resolve_css_color(&s))
            .unwrap_or_else(|| self.color("border"));
        let focus_border = prop_or_style_str(p, st, &["focusBorder", "focus_border"])
            .and_then(|s| self.resolve_css_color(&s))
            .unwrap_or_else(|| self.color("accent"));
        let color = prop_or_style_str(p, st, &["color"])
            .and_then(|s| self.resolve_css_color(&s))
            .unwrap_or_else(|| self.color("fg"));
        let muted = prop_or_style_str(p, st, &["muted"])
            .and_then(|s| self.resolve_css_color(&s))
            .unwrap_or_else(|| self.color("muted"));
        let radius = prop_or_style_f64(p, st, &["borderRadius", "radius"]).unwrap_or(8.0);
        let grow = parse_grow(p, st);
        let on_change = extract_action(p, &["onChange", "on_change"]);
        let on_submit = extract_action(p, &["onSubmit", "on_submit"]);

        ResolvedNode::Input {
            cursor: parse_cursor(p, st),
            id,
            var: Some(var),
            placeholder,
            value,
            height,
            bg,
            border,
            focus_border,
            color,
            muted,
            radius,
            grow,
            autofocus,
            on_change,
            on_submit,
        }
    }

    /// Builds the rows and scrollbar of a `<select items={...}>` list.
    fn lower_select(&mut self, p: Option<&Value>, st: Option<&Value>) -> ResolvedNode {
        let items = p
            .and_then(|m| m.get("items"))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let total_filtered = items.len();
        let max_visible = prop_f64(p, &["maxVisible", "max_visible", "max"])
            .unwrap_or(8.0)
            .max(1.0) as usize;
        let selected_idx = prop_f64(p, &["selected", "value"])
            .map(|n| n.max(0.0) as usize)
            .unwrap_or_else(|| {
                self.state
                    .get_path("_selected")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize
            })
            .min(total_filtered.saturating_sub(1));

        let max_scroll = total_filtered.saturating_sub(max_visible);
        let scroll_offset = prop_f64(p, &["scroll"])
            .map(|n| n.max(0.0) as usize)
            .or_else(|| {
                self.state
                    .get_path("_scroll")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
            })
            .unwrap_or_else(|| {
                if selected_idx >= max_visible {
                    selected_idx + 1 - max_visible
                } else {
                    0
                }
            })
            .min(max_scroll);

        let on_select = extract_action(p, &["onSelect", "on_select"]);
        let has_explicit_action = on_select.is_some();
        let selected_val = items.get(selected_idx).cloned();
        let selected_id = selected_val.as_ref().map(item_id_of);

        self.select_info = Some(SelectInfo {
            total_filtered,
            selected_idx,
            scroll_offset,
            max_visible,
            on_select_action: on_select.clone(),
            has_explicit_action,
            selected_id,
            selected_value: selected_val,
        });

        let custom_rows = p.and_then(|m| m.get("__renderedRows")).and_then(|v| v.as_array());
        if let Some(rendered) = custom_rows {
            let mut rows = Vec::with_capacity(rendered.len());
            for row_v in rendered {
                self.lower_node(row_v, &mut rows);
            }
            return self.wrap_select_list(
                rows,
                prop_or_style_f64(p, st, &["gap"]).unwrap_or(4.0),
                scroll_offset,
                max_visible,
                total_filtered,
            );
        }

        let start = scroll_offset;
        let end = (start + max_visible).min(total_filtered);

        let gap = prop_or_style_f64(p, st, &["gap"]).unwrap_or(4.0);
        let radius = prop_or_style_f64(p, st, &["borderRadius", "radius"]).unwrap_or(8.0);
        let accent = self.color("accent");
        let fg = self.color("fg");
        let muted = self.color("muted");
        let surface = self.color("surface");

        let mut rows = Vec::new();
        for idx in start..end {
            let item = &items[idx];
            let is_sel = idx == selected_idx;
            let label = item_label_of(item);
            let sub = item_sub_of(item);
            let row_id = Some(item_id_of(item));

            let mut row_kids = vec![ResolvedNode::Text {
                cursor: None,
                content: label,
                size: 13.0,
                weight: if is_sel { 600 } else { 400 },
                color: fg,
                align: Align::Start,
                grow: 1.0,
                width: None,
                ellipsize: true,
                markup: false,
            }];
            if let Some(sub_txt) = sub {
                if !sub_txt.is_empty() {
                    row_kids.push(ResolvedNode::Text {
                        cursor: None,
                        content: sub_txt,
                        size: 11.0,
                        weight: 400,
                        color: muted,
                        align: Align::End,
                        grow: 0.0,
                        width: None,
                        ellipsize: true,
                        markup: false,
                    });
                }
            }

            rows.push(ResolvedNode::Button {
                cursor: None,
                id: row_id,
                width: None,
                bg: Some(if is_sel { Rgba::new(accent.r, accent.g, accent.b, 0.24) } else { surface }),
                hover_bg: Some(Rgba::new(accent.r, accent.g, accent.b, 0.18)),
                press_bg: Some(Rgba::new(accent.r, accent.g, accent.b, 0.32)),
                selected_bg: Some(Rgba::new(accent.r, accent.g, accent.b, 0.24)),
                selected: is_sel,
                accent,
                radius,
                padding: Margin::vh(8, 10),
                gap: 8.0,
                dir: Dir::Row,
                grow: 0.0,
                on_click: on_select.clone(),
                on_right: None,
                on_middle: None,
                children: row_kids,
            });
        }

        if rows.is_empty() {
            rows.push(ResolvedNode::Text {
                cursor: None,
                content: "No matching items".into(),
                size: 12.0,
                weight: 400,
                color: muted,
                align: Align::Start,
                grow: 0.0,
                width: None,
                ellipsize: false,
                markup: false,
            });
        }

        self.wrap_select_list(rows, gap, scroll_offset, max_visible, total_filtered)
    }

    fn wrap_select_list(
        &self,
        rows: Vec<ResolvedNode>,
        gap: f64,
        scroll_offset: usize,
        max_visible: usize,
        total_filtered: usize,
    ) -> ResolvedNode {
        let rows_col = ResolvedNode::Box {
            cursor: None,
            dir: Dir::Col,
            gap,
            padding: Margin::all(0),
            align: Align::Start,
            grow: 1.0,
            width: None,
            height: None,
            bg: None,
            border: None,
            border_w: 1.0,
            radius: 0.0,
            children: rows,
        };
        if total_filtered <= max_visible || total_filtered == 0 {
            return rows_col;
        }
        let fg = self.color("fg");
        let accent = self.color("accent");
        let total = total_filtered as f64;
        let vis = max_visible as f64;
        let top = (scroll_offset as f64) / total;
        let thumb = (vis / total).max(0.08).min(1.0);
        let bot = (1.0 - top - thumb).max(0.0);
        let track_color = Rgba::new(fg.r, fg.g, fg.b, 0.10);
        let thumb_color = Rgba::new(accent.r, accent.g, accent.b, 0.65);

        let mut bar_kids = Vec::new();
        if top > 0.0001 {
            bar_kids.push(ResolvedNode::Spacer {
                size: None,
                grow: top,
                line: false,
                color: track_color,
            });
        }
        bar_kids.push(ResolvedNode::Box {
            cursor: None,
            dir: Dir::Col,
            gap: 0.0,
            padding: Margin::all(0),
            align: Align::Start,
            grow: thumb,
            width: Some(4.0),
            height: None,
            bg: Some(thumb_color),
            border: None,
            border_w: 0.0,
            radius: 2.0,
            children: Vec::new(),
        });
        if bot > 0.0001 {
            bar_kids.push(ResolvedNode::Spacer {
                size: None,
                grow: bot,
                line: false,
                color: track_color,
            });
        }
        let scrollbar = ResolvedNode::Box {
            cursor: None,
            dir: Dir::Col,
            gap: 0.0,
            padding: Margin::all(0),
            align: Align::Start,
            grow: 0.0,
            width: Some(4.0),
            height: None,
            bg: Some(track_color),
            border: None,
            border_w: 0.0,
            radius: 2.0,
            children: bar_kids,
        };
        ResolvedNode::Box {
            cursor: None,
            dir: Dir::Row,
            gap: 6.0,
            padding: Margin::all(0),
            align: Align::Start,
            grow: 0.0,
            width: None,
            height: None,
            bg: None,
            border: None,
            border_w: 0.0,
            radius: 0.0,
            children: vec![rows_col, scrollbar],
        }
    }

    fn color(&self, token: &str) -> Rgba {
        self.theme
            .resolve(token)
            .unwrap_or_else(|| Rgba::hex(0xe6e6e6, 1.0))
    }

    fn resolve_css_color(&self, s: &str) -> Option<Rgba> {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        if let Some(c) = self.theme.resolve(s) {
            return Some(c);
        }
        parse_css_rgb(s)
    }
}

// ===================================================================== Prop / CSS Helpers

fn prop_val<'a>(p: Option<&'a Value>, names: &[&str]) -> Option<&'a Value> {
    let map = p?.as_object()?;
    for n in names {
        if let Some(v) = map.get(*n) {
            if !v.is_null() {
                return Some(v);
            }
        }
    }
    None
}

fn prop_str(p: Option<&Value>, names: &[&str]) -> Option<String> {
    prop_val(p, names).map(|v| match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => format_value(v),
    })
}

fn prop_f64(p: Option<&Value>, names: &[&str]) -> Option<f64> {
    prop_val(p, names).and_then(parse_css_number)
}

fn prop_bool(p: Option<&Value>, names: &[&str]) -> Option<bool> {
    prop_val(p, names).map(|v| match v {
        Value::Bool(b) => *b,
        _ => is_truthy(v),
    })
}

fn prop_or_style_str(p: Option<&Value>, st: Option<&Value>, names: &[&str]) -> Option<String> {
    prop_str(st, names).or_else(|| prop_str(p, names))
}

fn prop_or_style_f64(p: Option<&Value>, st: Option<&Value>, names: &[&str]) -> Option<f64> {
    prop_f64(st, names).or_else(|| prop_f64(p, names))
}

fn parse_css_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = s.trim();
            let t = t.strip_suffix("px").unwrap_or(t).trim();
            t.parse::<f64>().ok()
        }
        _ => value_to_f64(v),
    }
}

fn parse_css_rgb(s: &str) -> Option<Rgba> {
    let inner = s
        .strip_prefix("rgba(")
        .or_else(|| s.strip_prefix("rgb("))?
        .strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() < 3 {
        return None;
    }
    let r = parts[0].parse::<f64>().ok()?.clamp(0.0, 255.0) / 255.0;
    let g = parts[1].parse::<f64>().ok()?.clamp(0.0, 255.0) / 255.0;
    let b = parts[2].parse::<f64>().ok()?.clamp(0.0, 255.0) / 255.0;
    let a = parts
        .get(3)
        .and_then(|x| x.parse::<f64>().ok())
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    Some(Rgba::new(r, g, b, a))
}

fn parse_css_border(s: &str) -> (Option<f64>, Option<String>) {
    let mut bw = None;
    let mut col = None;
    for tok in s.split_whitespace() {
        if matches!(tok, "solid" | "dashed" | "dotted" | "double") {
            continue;
        }
        if bw.is_none() {
            if let Some(px) = tok.strip_suffix("px").and_then(|n| n.parse::<f64>().ok()) {
                bw = Some(px);
                continue;
            }
            if let Ok(n) = tok.parse::<f64>() {
                bw = Some(n);
                continue;
            }
        }
        col = Some(tok.to_string());
    }
    (bw, col)
}

fn parse_padding(p: Option<&Value>, st: Option<&Value>) -> Option<Margin> {
    let base = prop_val(st, &["padding"])
        .or_else(|| prop_val(p, &["padding"]))
        .and_then(|v| match v {
            Value::Number(n) => n.as_f64().map(|x| Margin::all(x.round() as i32)),
            Value::String(s) => {
                let nums: Vec<i32> = s
                    .replace(',', " ")
                    .split_whitespace()
                    .filter_map(|tok| tok.strip_suffix("px").unwrap_or(tok).parse::<f64>().ok())
                    .map(|x| x.round() as i32)
                    .collect();
                match nums.as_slice() {
                    [a] => Some(Margin::all(*a)),
                    [v, h] => Some(Margin::vh(*v, *h)),
                    [t, h, b] => Some(Margin {
                        top: *t,
                        right: *h,
                        bottom: *b,
                        left: *h,
                    }),
                    [t, r, b, l, ..] => Some(Margin {
                        top: *t,
                        right: *r,
                        bottom: *b,
                        left: *l,
                    }),
                    _ => None,
                }
            }
            _ => None,
        });

    let top = prop_or_style_f64(p, st, &["paddingTop"]);
    let right = prop_or_style_f64(p, st, &["paddingRight"]);
    let bottom = prop_or_style_f64(p, st, &["paddingBottom"]);
    let left = prop_or_style_f64(p, st, &["paddingLeft"]);
    let px = prop_or_style_f64(p, st, &["paddingHorizontal", "paddingInline"]);
    let py = prop_or_style_f64(p, st, &["paddingVertical", "paddingBlock"]);

    if base.is_none()
        && top.is_none()
        && right.is_none()
        && bottom.is_none()
        && left.is_none()
        && px.is_none()
        && py.is_none()
    {
        return None;
    }

    let mut m = base.unwrap_or(Margin::all(0));
    if let Some(x) = px {
        m.left = x.round() as i32;
        m.right = x.round() as i32;
    }
    if let Some(y) = py {
        m.top = y.round() as i32;
        m.bottom = y.round() as i32;
    }
    if let Some(t) = top {
        m.top = t.round() as i32;
    }
    if let Some(r) = right {
        m.right = r.round() as i32;
    }
    if let Some(b) = bottom {
        m.bottom = b.round() as i32;
    }
    if let Some(l) = left {
        m.left = l.round() as i32;
    }
    Some(m)
}

fn parse_dir(p: Option<&Value>, st: Option<&Value>) -> Dir {
    if prop_bool(p, &["row"]).unwrap_or(false) {
        return Dir::Row;
    }
    if let Some(d) = prop_or_style_str(p, st, &["flexDirection", "dir", "direction"]) {
        let dl = d.to_ascii_lowercase();
        if dl == "row" || dl == "row-reverse" {
            return Dir::Row;
        }
        return Dir::Col;
    }
    if let Some(disp) = prop_or_style_str(p, st, &["display"]) {
        if disp.eq_ignore_ascii_case("flex") {
            return Dir::Row;
        }
    }
    Dir::Col
}

fn parse_align_str(s: &str) -> Align {
    match s.trim().to_ascii_lowercase().as_str() {
        "center" => Align::Center,
        "end" | "flex-end" | "right" => Align::End,
        _ => Align::Start,
    }
}

fn parse_align(p: Option<&Value>, st: Option<&Value>) -> Align {
    prop_or_style_str(p, st, &["alignItems", "align"])
        .map(|s| parse_align_str(&s))
        .unwrap_or(Align::Start)
}

/// Reads the CSS `cursor` property (`style={{ cursor: "pointer" }}`).
fn parse_cursor(p: Option<&Value>, st: Option<&Value>) -> Option<Cursor> {
    prop_or_style_str(p, st, &["cursor"]).and_then(|s| Cursor::parse(&s))
}

fn parse_grow(p: Option<&Value>, st: Option<&Value>) -> f64 {
    if let Some(v) = prop_or_style_f64(p, st, &["flexGrow", "flex", "grow"]) {
        return v.max(0.0);
    }
    if prop_bool(p, &["grow", "expand"]).unwrap_or(false) {
        return 1.0;
    }
    0.0
}

fn parse_font_weight(s: &str) -> u32 {
    let sl = s.trim().to_ascii_lowercase();
    if let Ok(n) = sl.parse::<u32>() {
        return n;
    }
    match sl.as_str() {
        "thin" => 100,
        "light" => 300,
        "normal" | "regular" => 400,
        "medium" => 500,
        "semibold" | "semi-bold" => 600,
        "bold" => 700,
        "extrabold" | "heavy" => 800,
        _ => 400,
    }
}

fn extract_cb_id(p: Option<&Value>, names: &[&str]) -> Option<usize> {
    let v = prop_val(p, names)?;
    v.get("__cb").and_then(|id| id.as_u64()).map(|n| n as usize)
}

fn extract_action(p: Option<&Value>, names: &[&str]) -> Option<ActionRef> {
    let v = prop_val(p, names)?;
    if let Some(id) = v.get("__cb").and_then(|n| n.as_u64()) {
        return Some(ActionRef::Callback(id as usize));
    }
    if let Some(s) = v.as_str() {
        if !s.trim().is_empty() {
            return Some(ActionRef::Chain(s.to_string()));
        }
    }
    None
}

fn collect_plain_text(children: &[Value], out: &mut String) {
    for c in children {
        match c {
            Value::String(s) => out.push_str(s),
            Value::Number(n) => out.push_str(&n.to_string()),
            Value::Array(arr) => collect_plain_text(arr, out),
            Value::Object(m) => {
                if let Some(Value::Array(kids)) = m.get("children") {
                    collect_plain_text(kids, out);
                }
            }
            _ => {}
        }
    }
}

fn node_grow(n: &ResolvedNode) -> f64 {
    match n {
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

fn item_label_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(m) => m
            .get("label")
            .or_else(|| m.get("name"))
            .or_else(|| m.get("title"))
            .map(format_value)
            .unwrap_or_else(|| format_value(v)),
        _ => format_value(v),
    }
}

fn item_sub_of(v: &Value) -> Option<String> {
    v.as_object()?
        .get("sub")
        .or_else(|| v.as_object()?.get("detail"))
        .map(format_value)
}

fn item_id_of(v: &Value) -> String {
    if let Some(m) = v.as_object() {
        if let Some(id) = m.get("id") {
            return format_value(id);
        }
    }
    item_label_of(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tsx::parse_tsx;

    #[test]
    fn quickjs_runs_jsx_signals_loops_date_and_events() {
        let src = r##"
import { signal, system } from "apanel";

export default function Demo() {
  const count = signal(2);
  const query = signal("init");
  const items = [];
  for (let i = 0; i < 3; i++) {
    items.push("row-" + i);
  }
  const nowYear = new Date().getFullYear();
  const cpu = system("cpu");
  return () => (
    <div style={{ width: "420px", padding: "12px 16px", backgroundColor: "#112233", borderRadius: 10 }}>
      <h1 style={{ fontSize: "20px", fontWeight: "bold" }}>Year {nowYear} ({count()}) cpu={cpu()}</h1>
      <input value={query()} onChange={(e) => query(e.target.value)} autoFocus />
      <input type="range" min={0} max={100} value={count() * 10} onChange={(e) => count(Number(e.target.value))} />
      {items.map((it) => (
        <button key={it} onClick={() => count(99)}>{it}</button>
      ))}
    </div>
  );
}
"##;
        let m = parse_tsx("demo.tsx", src).unwrap();
        let mut rt = Runtime::new(m).unwrap();
        let mut st = State::with_builtins();
        st.set("cpu", json!(42));
        rt.render(&mut st, None).unwrap();

        assert!(rt.builtins.cpu);
        assert_eq!(rt.eval_out.autofocus_input.as_deref(), Some("__input_0"));
        assert!(!rt.eval_out.nodes.is_empty());

        let on_change_cb = match &rt.eval_out.nodes[0] {
            ResolvedNode::Box { children, .. } => children.iter().find_map(|c| match c {
                ResolvedNode::Input { on_change: Some(ActionRef::Callback(id)), .. } => Some(*id),
                _ => None,
            }),
            _ => None,
        }
        .expect("input onChange callback");

        let out = rt.invoke_callback(
            on_change_cb,
            vec![json!({ "__inputEvent": true, "value": "updated" })],
            &mut st,
        );
        assert!(out.state_changed);
        rt.render(&mut st, None).unwrap();
        assert_eq!(st.get_path("__input_0").unwrap(), &json!("updated"));
    }

    #[test]
    fn quickjs_supports_window_timers_and_bytecode() {
        let src = r#"
import { signal, Window } from "apanel";

export function Power() {
  const ticks = signal(0);
  setInterval(() => ticks((t) => t + 1), 500);
  return () => (
    <Window kind="popup" style={{ width: 320, border: "2px solid accent" }}>
      <p>Ticks: {ticks()}</p>
    </Window>
  );
}
"#;
        let m = parse_tsx("power.tsx", src).unwrap();
        let shim_bc = compile_js_bytecode("<jsx_shim>", JSX_SHIM_JS).unwrap();
        let mod_bc = compile_js_bytecode(&m.file, &m.code).unwrap();
        let mut rt = Runtime::from_bytecode(&shim_bc, &mod_bc).unwrap();
        let mut st = State::with_builtins();
        rt.render(&mut st, Some("Power")).unwrap();
        assert_eq!(rt.win_def.border_width, 2.0);
        assert_eq!(rt.win_def.border.as_deref(), Some("accent"));
        assert!(rt.hooks.next_timer_ms(Instant::now()).is_some());

        let later = Instant::now() + Duration::from_millis(600);
        let out = rt.fire_due_timers(later, &mut st);
        assert!(out.state_changed);
        rt.render(&mut st, Some("Power")).unwrap();
        match &rt.eval_out.nodes[0] {
            ResolvedNode::Text { content, .. } => assert_eq!(content, "Ticks: 1"),
            other => panic!("expected Text, got {other:?}"),
        }
    }

    #[test]
    fn select_scroll_shifts_viewport_independently_of_selection() {
        let src = r#"
import { Window } from "apanel";

export default function App() {
  const items = Array.from({ length: 10 }, (_, i) => ({ name: "App " + i, id: "app-" + i }));
  return () => (
    <Window kind="popup" style={{ width: 320 }}>
      <select items={items} max={3}>
        {(it, sel) => (
          <button id={it.id} selected={sel}>{it.name}</button>
        )}
      </select>
    </Window>
  );
}
"#;
        let m = parse_tsx("list.tsx", src).unwrap();
        let mut rt = Runtime::new(m).unwrap();
        let mut st = State::with_builtins();
        st.set("_selected", json!(0));
        st.set("_scroll", json!(4));
        rt.render(&mut st, None).unwrap();

        let sel = rt.eval_out.select.as_ref().expect("select info");
        assert_eq!(sel.total_filtered, 10);
        assert_eq!(sel.selected_idx, 0);
        assert_eq!(sel.scroll_offset, 4);

        // Outer node should be Dir::Row containing [rows_col, scrollbar]
        let rows = match &rt.eval_out.nodes[0] {
            ResolvedNode::Box { dir: Dir::Row, children, .. } => match &children[0] {
                ResolvedNode::Box { children, .. } => children,
                other => panic!("expected rows col, got {other:?}"),
            },
            other => panic!("expected row wrapper with scrollbar, got {other:?}"),
        };
        assert_eq!(rows.len(), 3);
        let first_id = match &rows[0] {
            ResolvedNode::Button { id, .. } => id.as_deref(),
            other => panic!("expected Button, got {other:?}"),
        };
        assert_eq!(first_id, Some("app-4"));
    }

    #[test]
    fn quickjs_reads_and_writes_files_from_jsx() {
        let tmp = format!("/tmp/apanel_io_test_{}.json", std::process::id());
        let src = format!(
            r#"
import {{ Window, readFile, writeFile }} from "apanel";

export default function App() {{
  writeFile({tmp:?}, JSON.stringify({{ notifications: [{{ summary: "Hi" }}] }}));
  const txt = readFile({tmp:?}) || "";
  const parsed = JSON.parse(txt);
  return () => (
    <Window kind="popup">
      <span>{{parsed.notifications[0].summary}}</span>
    </Window>
  );
}}
"#
        );
        let m = parse_tsx("io.tsx", &src).unwrap();
        let mut rt = Runtime::new(m).unwrap();
        let mut st = State::with_builtins();
        rt.render(&mut st, None).unwrap();
        let _ = std::fs::remove_file(&tmp);
        match &rt.eval_out.nodes[0] {
            ResolvedNode::Text { content, .. } => assert_eq!(content, "Hi"),
            other => panic!("expected Text, got {other:?}"),
        }
    }
}
