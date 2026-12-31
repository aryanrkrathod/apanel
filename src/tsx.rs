//! TSX/JSX + TypeScript -> ES2023 JavaScript transpiler & relative-module bundler.
//!
//! Converts Plain JSX/TSX files into ES2023 JavaScript for QuickJS:
//! - Strips TypeScript (`interface`, `type`, `declare`, `import/export type`,
//!   parameter & return annotations, `<T>` type args, `as Type`, `satisfies Type`, `!`)
//! - Rewrites `import ... from "apanel"` to `globalThis.__apanel`
//! - Recursively bundles relative `./` and `../` modules into scoped IIFEs
//! - Transpiles `<Tag ...>...</Tag>` and `<>...</>` into `__h(tag, props, ...children)`

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct Module {
    pub file: String,
    /// Bundled ES2023 JS code that sets `globalThis.__apanel_root = { default, named }`.
    pub code: String,
    pub functions: Vec<String>,
    pub default_export: Option<String>,
}

/// Resolve a template argument like `"power"`, `"./menus.tsx"`, or `"~/.config/apanel/power.tsx"`.
pub fn resolve_tsx_path(name: &str) -> PathBuf {
    let p = Path::new(name);
    if name.contains('/')
        || name.ends_with(".tsx")
        || name.ends_with(".jsx")
        || name.ends_with(".ts")
        || name.ends_with(".js")
    {
        return p.to_path_buf();
    }
    let cfg_dir = if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            PathBuf::from(xdg).join("apanel")
        } else {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config/apanel")
        }
    } else if let Some(home) = std::env::var_os("HOME") {
        PathBuf::from(home).join(".config/apanel")
    } else {
        PathBuf::from(".")
    };
    for ext in ["tsx", "jsx", "ts", "js"] {
        let cand = cfg_dir.join(format!("{name}.{ext}"));
        if cand.exists() {
            return cand;
        }
    }
    cfg_dir.join(format!("{name}.tsx"))
}

fn resolve_relative_file(base_dir: &Path, spec: &str) -> Option<PathBuf> {
    let raw = base_dir.join(spec);
    if raw.is_file() {
        return Some(raw);
    }
    for ext in ["tsx", "jsx", "ts", "js"] {
        let with_ext = base_dir.join(format!("{spec}.{ext}"));
        if with_ext.is_file() {
            return Some(with_ext);
        }
    }
    for ext in ["tsx", "jsx", "ts", "js"] {
        let idx = raw.join(format!("index.{ext}"));
        if idx.is_file() {
            return Some(idx);
        }
    }
    None
}

/// Load a TSX/JSX/TS/JS file and bundle its relative imports into an executable JS module.
pub fn load_module(path: &Path) -> Result<Module, String> {
    let abs = std::fs::canonicalize(path)
        .map_err(|e| format!("cannot open layout `{}`: {e}", path.display()))?;
    let mut visited = HashMap::new();
    let mut active = HashSet::new();
    let mut prelude = String::new();
    let mut counter = 0usize;

    let res = transpile_file_rec(
        &abs,
        true,
        &mut visited,
        &mut active,
        &mut prelude,
        &mut counter,
    )?;

    let mut full = String::with_capacity(prelude.len() + res.js.len() + 64);
    full.push_str(&prelude);
    full.push_str("globalThis.__apanel_root = ");
    full.push_str(&res.iife);
    full.push_str(";\n");

    Ok(Module {
        file: path.display().to_string(),
        code: full,
        functions: res.component_names,
        default_export: res.default_export,
    })
}

/// Transpile a single in-memory source string (used by `apanel pick` default UI & unit tests).
pub fn parse_tsx(filename: &str, src: &str) -> Result<Module, String> {
    let res = transpile_source(filename, src, None, &mut |_rel| {
        Err("relative imports are not supported in inline templates".into())
    })?;
    let full = format!("globalThis.__apanel_root = {};\n", res.iife);
    Ok(Module {
        file: filename.to_string(),
        code: full,
        functions: res.component_names,
        default_export: res.default_export,
    })
}

struct TranspileOut {
    js: String,
    iife: String,
    component_names: Vec<String>,
    default_export: Option<String>,
}

fn transpile_file_rec(
    abs: &Path,
    is_root: bool,
    visited: &mut HashMap<PathBuf, String>,
    active: &mut HashSet<PathBuf>,
    prelude: &mut String,
    counter: &mut usize,
) -> Result<TranspileOut, String> {
    let src = std::fs::read_to_string(abs)
        .map_err(|e| format!("cannot read `{}`: {e}", abs.display()))?;
    let base_dir = abs.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
    active.insert(abs.to_path_buf());

    let res = transpile_source(&abs.display().to_string(), &src, Some(&base_dir), &mut |spec| {
        let child = resolve_relative_file(&base_dir, spec).ok_or_else(|| {
            format!("cannot resolve import `{spec}` from `{}`", abs.display())
        })?;
        let child_abs = std::fs::canonicalize(&child).unwrap_or(child);
        if let Some(var) = visited.get(&child_abs) {
            return Ok(var.clone());
        }
        if active.contains(&child_abs) {
            return Err(format!("circular import detected: `{}`", child_abs.display()));
        }
        let child_out = transpile_file_rec(&child_abs, false, visited, active, prelude, counter)?;
        let mod_var = format!("__apanel_mod_{}", *counter);
        *counter += 1;
        prelude.push_str(&format!("const {mod_var} = {};\n", child_out.iife));
        visited.insert(child_abs, mod_var.clone());
        Ok(mod_var)
    });

    active.remove(abs);
    let _ = is_root;
    res
}

fn transpile_source<'a>(
    file: &str,
    src: &str,
    _base_dir: Option<&Path>,
    resolve_import: &'a mut dyn FnMut(&str) -> Result<String, String>,
) -> Result<TranspileOut, String> {
    let mut t = Transpiler::new(file, src, resolve_import);
    let body = t.transpile_program()?;
    let mut export_entries = Vec::new();
    let mut seen = HashSet::new();

    // Named explicit exports + re-exports
    for (ext, local) in &t.exports {
        if seen.insert(ext.clone()) {
            export_entries.push(format!("{ext}: typeof {local} !== \"undefined\" ? {local} : undefined"));
        }
    }
    // Also expose top-level PascalCase components so `file.tsx:WindowName` works even without `export`
    let mut comp_names = Vec::new();
    for name in &t.top_components {
        comp_names.push(name.clone());
        if seen.insert(name.clone()) {
            export_entries.push(format!("{name}: typeof {name} !== \"undefined\" ? {name} : undefined"));
        }
    }
    for (ext, _) in &t.exports {
        if ext.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && !comp_names.contains(ext) {
            comp_names.push(ext.clone());
        }
    }

    let def_expr = match &t.default_export {
        Some(expr) => format!("typeof {expr} !== \"undefined\" ? {expr} : undefined"),
        None => "undefined".to_string(),
    };
    let iife = format!(
        "(function() {{\nconst __h = globalThis.__h;\nconst __Fragment = globalThis.__Fragment;\n{body}\nreturn {{ default: {def_expr}, named: {{ {named} }}, {flat} }};\n}})()",
        named = export_entries.join(", "),
        flat = export_entries.join(", "),
    );

    Ok(TranspileOut {
        js: body,
        iife,
        component_names: comp_names,
        default_export: t.default_export,
    })
}

struct Transpiler<'a> {
    file: String,
    src: &'a str,
    b: &'a [u8],
    pos: usize,
    expr_start: bool,
    stmt_start: bool,
    after_dot: bool,
    brace_depth: usize,
    exports: Vec<(String, String)>,
    top_components: Vec<String>,
    default_export: Option<String>,
    default_counter: usize,
    resolve_import: &'a mut dyn FnMut(&str) -> Result<String, String>,
}

impl<'a> Transpiler<'a> {
    fn new(
        file: &'a str,
        src: &'a str,
        resolve_import: &'a mut dyn FnMut(&str) -> Result<String, String>,
    ) -> Self {
        Self {
            file: file.to_string(),
            src,
            b: src.as_bytes(),
            pos: 0,
            expr_start: true,
            stmt_start: true,
            after_dot: false,
            brace_depth: 0,
            exports: Vec::new(),
            top_components: Vec::new(),
            default_export: None,
            default_counter: 0,
            resolve_import,
        }
    }

    fn err(&self, at: usize, msg: impl std::fmt::Display) -> String {
        let mut line = 1usize;
        let mut col = 1usize;
        for &c in &self.b[..at.min(self.b.len())] {
            if c == b'\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        format!("{}:{line}:{col}: {msg}", self.file)
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.b.get(self.pos + offset).copied()
    }

    fn is_ident_start(c: u8) -> bool {
        c.is_ascii_alphabetic() || c == b'_' || c == b'$'
    }

    fn is_ident_cont(c: u8) -> bool {
        c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
    }

    fn skip_ws_and_comments_into(&mut self, out: Option<&mut String>) {
        let mut out = out;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c.is_ascii_whitespace() {
                if let Some(ref mut o) = out {
                    o.push(c as char);
                }
                if c == b'\n' {
                    // ASI candidates don't forcibly flip expr_start if in expression, handled elsewhere
                }
                self.pos += 1;
            } else if c == b'/' && self.peek_at(1) == Some(b'/') {
                let start = self.pos;
                while self.pos < self.b.len() && self.b[self.pos] != b'\n' {
                    self.pos += 1;
                }
                if let Some(ref mut o) = out {
                    o.push_str(&self.src[start..self.pos]);
                }
            } else if c == b'/' && self.peek_at(1) == Some(b'*') {
                let start = self.pos;
                self.pos += 2;
                while self.pos + 1 < self.b.len()
                    && !(self.b[self.pos] == b'*' && self.b[self.pos + 1] == b'/')
                {
                    if let Some(ref mut o) = out {
                        if self.b[self.pos] == b'\n' {
                            o.push('\n');
                        }
                    }
                    self.pos += 1;
                }
                if self.pos + 1 < self.b.len() {
                    self.pos += 2;
                } else {
                    self.pos = self.b.len();
                }
                let _ = start;
            } else {
                break;
            }
        }
    }

    fn skip_ws_only_newlines(&mut self, out: &mut String) {
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c.is_ascii_whitespace() {
                if c == b'\n' {
                    out.push('\n');
                }
                self.pos += 1;
            } else if c == b'/' && self.peek_at(1) == Some(b'/') {
                while self.pos < self.b.len() && self.b[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else if c == b'/' && self.peek_at(1) == Some(b'*') {
                self.pos += 2;
                while self.pos + 1 < self.b.len()
                    && !(self.b[self.pos] == b'*' && self.b[self.pos + 1] == b'/')
                {
                    if self.b[self.pos] == b'\n' {
                        out.push('\n');
                    }
                    self.pos += 1;
                }
                if self.pos + 1 < self.b.len() {
                    self.pos += 2;
                } else {
                    self.pos = self.b.len();
                }
            } else {
                break;
            }
        }
    }

    fn read_ident_raw(&mut self) -> String {
        let start = self.pos;
        if self.pos < self.b.len() && Self::is_ident_start(self.b[self.pos]) {
            self.pos += 1;
            while self.pos < self.b.len() && Self::is_ident_cont(self.b[self.pos]) {
                self.pos += 1;
            }
        }
        self.src[start..self.pos].to_string()
    }

    fn peek_ident_at(&self, at: usize) -> Option<(&'a str, usize)> {
        if at >= self.b.len() || !Self::is_ident_start(self.b[at]) {
            return None;
        }
        let mut end = at + 1;
        while end < self.b.len() && Self::is_ident_cont(self.b[end]) {
            end += 1;
        }
        Some((&self.src[at..end], end))
    }

    fn skip_ws_idx(&self, mut i: usize) -> usize {
        while i < self.b.len() {
            let c = self.b[i];
            if c.is_ascii_whitespace() {
                i += 1;
            } else if c == b'/' && self.b.get(i + 1) == Some(&b'/') {
                while i < self.b.len() && self.b[i] != b'\n' {
                    i += 1;
                }
            } else if c == b'/' && self.b.get(i + 1) == Some(&b'*') {
                i += 2;
                while i + 1 < self.b.len() && !(self.b[i] == b'*' && self.b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(self.b.len());
            } else {
                break;
            }
        }
        i
    }

    fn transpile_program(&mut self) -> Result<String, String> {
        let mut out = String::with_capacity(self.src.len() + 64);
        self.transpile_until(None, &mut out)?;
        Ok(out)
    }

    /// Core transpiler loop: copies JavaScript, strips types, rewrites JSX.
    fn transpile_until(&mut self, stop_char: Option<u8>, out: &mut String) -> Result<(), String> {
        let target_brace_depth = self.brace_depth;
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;

        while self.pos < self.b.len() {
            if let Some(sc) = stop_char {
                match sc {
                    b'}' if paren_depth == 0
                        && bracket_depth == 0
                        && self.brace_depth == target_brace_depth
                        && self.b[self.pos] == b'}' =>
                    {
                        return Ok(());
                    }
                    b')' if paren_depth == 0 && bracket_depth == 0 && self.b[self.pos] == b')' => {
                        return Ok(());
                    }
                    b']' if paren_depth == 0 && bracket_depth == 0 && self.b[self.pos] == b']' => {
                        return Ok(());
                    }
                    _ => {}
                }
            }

            let c = self.b[self.pos];

            // Whitespace & comments
            if c.is_ascii_whitespace() {
                out.push(c as char);
                if c == b'\n' && !self.after_dot {
                    self.stmt_start = true;
                }
                self.pos += 1;
                continue;
            }
            if c == b'/' && self.peek_at(1) == Some(b'/') {
                let start = self.pos;
                while self.pos < self.b.len() && self.b[self.pos] != b'\n' {
                    self.pos += 1;
                }
                out.push_str(&self.src[start..self.pos]);
                continue;
            }
            if c == b'/' && self.peek_at(1) == Some(b'*') {
                let start = self.pos;
                self.pos += 2;
                while self.pos + 1 < self.b.len()
                    && !(self.b[self.pos] == b'*' && self.b[self.pos + 1] == b'/')
                {
                    self.pos += 1;
                }
                if self.pos + 1 >= self.b.len() {
                    return Err(self.err(start, "unterminated block comment"));
                }
                self.pos += 2;
                out.push_str(&self.src[start..self.pos]);
                continue;
            }

            // Strings
            if c == b'"' || c == b'\'' {
                let s = self.scan_quoted_raw()?;
                out.push_str(&s);
                self.expr_start = false;
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }

            // Template literals
            if c == b'`' {
                let t = self.transpile_template()?;
                out.push_str(&t);
                self.expr_start = false;
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }

            // Regex literal vs division `/`
            if c == b'/' && self.expr_start {
                let rx = self.scan_regex_literal()?;
                out.push_str(&rx);
                self.expr_start = false;
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }

            // Numbers
            if c.is_ascii_digit() || (c == b'.' && self.peek_at(1).is_some_and(|n| n.is_ascii_digit())) {
                let num = self.scan_number_raw();
                out.push_str(&num);
                self.expr_start = false;
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }

            // Braces / brackets / parens
            if c == b'{' {
                self.brace_depth += 1;
                self.pos += 1;
                out.push('{');
                self.expr_start = true;
                self.stmt_start = true;
                self.after_dot = false;
                continue;
            }
            if c == b'}' {
                self.brace_depth = self.brace_depth.saturating_sub(1);
                self.pos += 1;
                out.push('}');
                self.expr_start = false; // in blocks this doesn't hurt, for object exprs } ends value
                self.stmt_start = true;
                self.after_dot = false;
                continue;
            }
            if c == b'[' {
                bracket_depth += 1;
                self.pos += 1;
                out.push('[');
                self.expr_start = true;
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }
            if c == b']' {
                bracket_depth = bracket_depth.saturating_sub(1);
                self.pos += 1;
                out.push(']');
                self.expr_start = false;
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }
            if c == b'(' {
                // Check if this is an arrow function parameter list `( ... ): Ret =>`
                if self.expr_start && self.looks_like_arrow_params(self.pos) {
                    let arrow_params = self.transpile_param_list()?;
                    out.push_str(&arrow_params);
                    self.skip_optional_return_type(out);
                    self.expr_start = true;
                    self.stmt_start = false;
                    self.after_dot = false;
                    continue;
                }
                paren_depth += 1;
                self.pos += 1;
                out.push('(');
                self.expr_start = true;
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }
            if c == b')' {
                paren_depth = paren_depth.saturating_sub(1);
                self.pos += 1;
                out.push(')');
                self.expr_start = false;
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }

            // Angle bracket `<`: JSX element / Fragment, TS generic arrow `<T>(...) =>`, TS type args `fn<T>(...)`, or comparison `<`
            if c == b'<' {
                if self.expr_start {
                    if self.looks_like_generic_arrow(self.pos) {
                        self.skip_angle_brackets_preserve_newlines(out)?;
                        // Next is `(` which loop will handle as arrow param list
                        continue;
                    }
                    if self.looks_like_jsx_start(self.pos) {
                        let jsx_js = self.transpile_jsx()?;
                        out.push_str(&jsx_js);
                        self.expr_start = false;
                        self.stmt_start = false;
                        self.after_dot = false;
                        continue;
                    }
                } else if !self.after_dot {
                    // Check TS generic call type args like `useState<number>(0)` or `Array<string>` followed by `(`
                    if let Some(end_gt) = self.match_ts_type_args(self.pos) {
                        let after = self.skip_ws_idx(end_gt + 1);
                        if self.b.get(after) == Some(&b'(') || self.b.get(after) == Some(&b'`') {
                            self.emit_newlines_range(self.pos, end_gt + 1, out);
                            self.pos = end_gt + 1;
                            continue;
                        }
                    }
                }
            }

            // Identifiers & Keywords
            if Self::is_ident_start(c) {
                let word_start = self.pos;
                let word = self.read_ident_raw();

                if self.after_dot {
                    out.push_str(&word);
                    self.expr_start = false;
                    self.stmt_start = false;
                    self.after_dot = false;
                    continue;
                }

                // Special statement / TS / module keywords
                match word.as_str() {
                    "import" if self.stmt_start || self.brace_depth == 0 => {
                        self.handle_import(out)?;
                        self.expr_start = true;
                        self.stmt_start = true;
                        self.after_dot = false;
                        continue;
                    }
                    "export" if self.brace_depth == 0 => {
                        self.handle_export(out)?;
                        self.expr_start = true;
                        self.stmt_start = true;
                        self.after_dot = false;
                        continue;
                    }
                    "interface" if self.stmt_start => {
                        let nxt = self.skip_ws_idx(self.pos);
                        if self.peek_ident_at(nxt).is_some() {
                            self.skip_interface_decl(out)?;
                            self.stmt_start = true;
                            self.expr_start = true;
                            continue;
                        }
                    }
                    "type" if self.stmt_start => {
                        if let Some((_name, nend)) = self.peek_ident_at(self.skip_ws_idx(self.pos)) {
                            let eq_or_gen = self.skip_ws_idx(nend);
                            if matches!(self.b.get(eq_or_gen), Some(b'=') | Some(b'<')) {
                                self.skip_type_alias_decl(out)?;
                                self.stmt_start = true;
                                self.expr_start = true;
                                continue;
                            }
                        }
                    }
                    "declare" if self.stmt_start => {
                        self.skip_declare_stmt(out)?;
                        self.stmt_start = true;
                        self.expr_start = true;
                        continue;
                    }
                    "function" => {
                        self.handle_function_decl(out, false)?;
                        self.stmt_start = false;
                        self.expr_start = false;
                        self.after_dot = false;
                        continue;
                    }
                    "async" => {
                        let nxt = self.skip_ws_idx(self.pos);
                        if let Some(("function", fn_end)) = self.peek_ident_at(nxt) {
                            self.emit_newlines_range(self.pos, nxt, out);
                            out.push_str("async ");
                            self.pos = fn_end;
                            self.handle_function_decl(out, true)?;
                            self.stmt_start = false;
                            self.expr_start = false;
                            self.after_dot = false;
                            continue;
                        }
                        if self.b.get(nxt) == Some(&b'(') && self.looks_like_arrow_params(nxt) {
                            out.push_str("async ");
                            self.pos = nxt;
                            let p = self.transpile_param_list()?;
                            out.push_str(&p);
                            self.skip_optional_return_type(out);
                            self.expr_start = true;
                            self.stmt_start = false;
                            self.after_dot = false;
                            continue;
                        }
                        out.push_str(&word);
                        self.expr_start = false;
                        self.stmt_start = false;
                        continue;
                    }
                    "const" | "let" | "var" => {
                        out.push_str(&word);
                        self.handle_var_decl_after_kw(out)?;
                        self.after_dot = false;
                        continue;
                    }
                    "as" | "satisfies" if !self.expr_start => {
                        // TS cast `expr as Type` / `expr satisfies Type`
                        let nxt = self.skip_ws_idx(self.pos);
                        let is_obj_key = self.b.get(nxt) == Some(&b':')
                            || self.b.get(nxt) == Some(&b',')
                            || self.b.get(nxt) == Some(&b'=')
                            || self.b.get(nxt) == Some(&b')')
                            || self.b.get(nxt) == Some(&b';')
                            || self.b.get(nxt) == Some(&b'.');
                        if !is_obj_key {
                            self.skip_ts_type_until_expr_end(out);
                            self.expr_start = false;
                            self.stmt_start = false;
                            continue;
                        }
                    }
                    _ => {}
                }

                let _ = word_start;
                out.push_str(&word);
                self.expr_start = matches!(
                    word.as_str(),
                    "return"
                        | "throw"
                        | "case"
                        | "default"
                        | "typeof"
                        | "void"
                        | "delete"
                        | "await"
                        | "yield"
                        | "in"
                        | "instanceof"
                        | "of"
                        | "new"
                        | "else"
                        | "do"
                );
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }

            // Punctuation & Operators
            if c == b'.' {
                out.push('.');
                self.pos += 1;
                if self.peek() == Some(b'.') && self.peek_at(1) == Some(b'.') {
                    out.push_str("..");
                    self.pos += 2;
                    self.expr_start = true;
                    self.after_dot = false;
                } else {
                    self.expr_start = false;
                    self.after_dot = true;
                }
                self.stmt_start = false;
                continue;
            }

            // Non-null assertion `!` in postfix position (not `!=` / `!==`)
            if c == b'!' && !self.expr_start && self.peek_at(1) != Some(b'=') {
                self.pos += 1;
                // stay !expr_start
                continue;
            }

            if c == b'=' && self.peek_at(1) == Some(b'>') {
                out.push_str("=>");
                self.pos += 2;
                self.expr_start = true;
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }

            // Multi-char operators: `++`, `--`, `==`, `!=`, `<=`, `>=`, `&&`, `||`, `??`, `?.`
            if c == b'+' && self.peek_at(1) == Some(b'+')
                || c == b'-' && self.peek_at(1) == Some(b'-')
            {
                out.push(c as char);
                out.push(c as char);
                self.pos += 2;
                // prefix stays expr_start=false (next could be division? actually after i++, next is binary/semi)
                self.expr_start = false;
                self.stmt_start = false;
                self.after_dot = false;
                continue;
            }

            if c == b'?' && self.peek_at(1) == Some(b'.') {
                out.push_str("?.");
                self.pos += 2;
                self.expr_start = false;
                self.stmt_start = false;
                self.after_dot = true;
                continue;
            }

            self.copy_char_into(out);
            self.after_dot = false;
            self.stmt_start = c == b';';
            self.expr_start = matches!(
                c,
                b',' | b';' | b':' | b'?' | b'!' | b'~' | b'=' | b'+' | b'-' | b'*' | b'/'
                    | b'%' | b'<' | b'>' | b'&' | b'|' | b'^'
            );
        }
        Ok(())
    }

    fn copy_char_into(&mut self, out: &mut String) {
        let ch = self.src[self.pos..].chars().next().unwrap_or('\0');
        out.push(ch);
        self.pos += ch.len_utf8();
    }

    fn emit_newlines_range(&self, start: usize, end: usize, out: &mut String) {
        for &c in &self.b[start..end.min(self.b.len())] {
            if c == b'\n' {
                out.push('\n');
            }
        }
    }

    fn scan_quoted_raw(&mut self) -> Result<String, String> {
        let start = self.pos;
        let q = self.b[self.pos];
        self.pos += 1;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c == b'\\' {
                self.pos = (self.pos + 2).min(self.b.len());
                continue;
            }
            if c == q {
                self.pos += 1;
                return Ok(self.src[start..self.pos].to_string());
            }
            self.pos += 1;
        }
        Err(self.err(start, "unterminated string literal"))
    }

    fn scan_regex_literal(&mut self) -> Result<String, String> {
        let start = self.pos;
        self.pos += 1; // skip opening '/'
        let mut in_class = false;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c == b'\\' {
                self.pos = (self.pos + 2).min(self.b.len());
                continue;
            }
            if c == b'[' {
                in_class = true;
            } else if c == b']' {
                in_class = false;
            } else if c == b'/' && !in_class {
                self.pos += 1;
                while self.pos < self.b.len() && self.b[self.pos].is_ascii_alphabetic() {
                    self.pos += 1;
                }
                return Ok(self.src[start..self.pos].to_string());
            } else if c == b'\n' {
                return Err(self.err(start, "unterminated regex literal"));
            }
            self.pos += 1;
        }
        Err(self.err(start, "unterminated regex literal"))
    }

    fn scan_number_raw(&mut self) -> String {
        let start = self.pos;
        if self.b[self.pos] == b'0' && matches!(self.peek_at(1), Some(b'x' | b'X' | b'b' | b'B' | b'o' | b'O')) {
            self.pos += 2;
            while self.pos < self.b.len()
                && (self.b[self.pos].is_ascii_hexdigit() || self.b[self.pos] == b'_')
            {
                self.pos += 1;
            }
        } else {
            while self.pos < self.b.len()
                && (self.b[self.pos].is_ascii_digit() || self.b[self.pos] == b'_')
            {
                self.pos += 1;
            }
            if self.peek() == Some(b'.') && self.peek_at(1).is_some_and(|n| n.is_ascii_digit()) {
                self.pos += 1;
                while self.pos < self.b.len()
                    && (self.b[self.pos].is_ascii_digit() || self.b[self.pos] == b'_')
                {
                    self.pos += 1;
                }
            }
            if matches!(self.peek(), Some(b'e' | b'E')) {
                self.pos += 1;
                if matches!(self.peek(), Some(b'+' | b'-')) {
                    self.pos += 1;
                }
                while self.pos < self.b.len() && self.b[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
        }
        if self.peek() == Some(b'n') {
            self.pos += 1;
        }
        self.src[start..self.pos].to_string()
    }

    fn transpile_template(&mut self) -> Result<String, String> {
        let start = self.pos;
        let mut out = String::new();
        out.push('`');
        self.pos += 1;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c == b'\\' {
                if self.pos + 1 < self.b.len() {
                    out.push('\\');
                    self.pos += 1;
                    self.copy_char_into(&mut out);
                } else {
                    return Err(self.err(start, "unterminated template literal"));
                }
                continue;
            }
            if c == b'`' {
                out.push('`');
                self.pos += 1;
                return Ok(out);
            }
            if c == b'$' && self.peek_at(1) == Some(b'{') {
                out.push_str("${");
                self.pos += 2;
                let saved_brace = self.brace_depth;
                let saved_expr = self.expr_start;
                let saved_stmt = self.stmt_start;
                let saved_dot = self.after_dot;
                self.brace_depth += 1;
                self.expr_start = true;
                self.stmt_start = false;
                self.after_dot = false;
                self.transpile_until(Some(b'}'), &mut out)?;
                if self.peek() != Some(b'}') {
                    return Err(self.err(start, "unterminated `${...}` in template literal"));
                }
                self.pos += 1;
                out.push('}');
                self.brace_depth = saved_brace;
                self.expr_start = saved_expr;
                self.stmt_start = saved_stmt;
                self.after_dot = saved_dot;
                continue;
            }
            self.copy_char_into(&mut out);
        }
        Err(self.err(start, "unterminated template literal"))
    }

    // ------------------------------------------------------------------ TS helpers

    fn looks_like_arrow_params(&self, open_paren: usize) -> bool {
        let mut i = open_paren + 1;
        let mut depth = 1usize;
        while i < self.b.len() && depth > 0 {
            let c = self.b[i];
            match c {
                b'(' => depth += 1,
                b')' => depth -= 1,
                b'"' | b'\'' | b'`' => i = self.skip_string_idx(i) - 1,
                b'/' if self.b.get(i + 1) == Some(&b'/') => {
                    while i < self.b.len() && self.b[i] != b'\n' {
                        i += 1;
                    }
                }
                b'/' if self.b.get(i + 1) == Some(&b'*') => {
                    i += 2;
                    while i + 1 < self.b.len() && !(self.b[i] == b'*' && self.b[i + 1] == b'/') {
                        i += 1;
                    }
                    i += 1;
                }
                b';' if depth == 1 => return false,
                _ => {}
            }
            i += 1;
        }
        if depth != 0 {
            return false;
        }
        let mut after = self.skip_ws_idx(i);
        if self.b.get(after) == Some(&b':') {
            after = self.skip_type_idx(after + 1, b'=');
            after = self.skip_ws_idx(after);
        }
        self.b.get(after) == Some(&b'=') && self.b.get(after + 1) == Some(&b'>')
    }

    fn looks_like_generic_arrow(&self, lt_pos: usize) -> bool {
        let after_ws = self.skip_ws_idx(lt_pos + 1);
        let Some((_id, id_end)) = self.peek_ident_at(after_ws) else {
            return false;
        };
        let next = self.skip_ws_idx(id_end);
        // Quick accept `<T,>` or `<T extends ...>`
        if matches!(self.b.get(next), Some(b',') | Some(b'='))
            || self.peek_ident_at(next).is_some_and(|(w, _)| w == "extends")
        {
            if let Some(gt) = self.match_ts_type_args(lt_pos) {
                let p = self.skip_ws_idx(gt + 1);
                return self.b.get(p) == Some(&b'(');
            }
        }
        if self.b.get(next) == Some(&b'>') {
            let p = self.skip_ws_idx(next + 1);
            if self.b.get(p) == Some(&b'(') && self.looks_like_arrow_params(p) {
                return true;
            }
        }
        false
    }

    fn looks_like_jsx_start(&self, lt_pos: usize) -> bool {
        let mut i = lt_pos + 1;
        if self.b.get(i) == Some(&b'>') {
            return true; // <> Fragment
        }
        while i < self.b.len() && self.b[i].is_ascii_whitespace() {
            i += 1;
        }
        self.b.get(i).is_some_and(|&c| Self::is_ident_start(c))
    }

    fn skip_string_idx(&self, mut i: usize) -> usize {
        let q = self.b[i];
        i += 1;
        while i < self.b.len() {
            if self.b[i] == b'\\' {
                i += 2;
                continue;
            }
            if self.b[i] == q {
                return i + 1;
            }
            i += 1;
        }
        self.b.len()
    }

    fn match_ts_type_args(&self, lt_pos: usize) -> Option<usize> {
        let mut i = lt_pos + 1;
        let mut angle = 1usize;
        let mut paren = 0usize;
        let mut brace = 0usize;
        let mut brack = 0usize;
        while i < self.b.len() {
            let c = self.b[i];
            match c {
                b'"' | b'\'' => i = self.skip_string_idx(i),
                b'`' => return None,
                b';' => return None,
                b'&' if self.b.get(i + 1) == Some(&b'&') && paren == 0 && brace == 0 => return None,
                b'|' if self.b.get(i + 1) == Some(&b'|') && paren == 0 && brace == 0 => return None,
                b'(' => {
                    paren += 1;
                    i += 1;
                }
                b')' => {
                    if paren == 0 {
                        return None;
                    }
                    paren -= 1;
                    i += 1;
                }
                b'{' => {
                    brace += 1;
                    i += 1;
                }
                b'}' => {
                    if brace == 0 {
                        return None;
                    }
                    brace -= 1;
                    i += 1;
                }
                b'[' => {
                    brack += 1;
                    i += 1;
                }
                b']' => {
                    if brack == 0 {
                        return None;
                    }
                    brack -= 1;
                    i += 1;
                }
                b'<' if paren == 0 && brace == 0 && brack == 0 => {
                    angle += 1;
                    i += 1;
                }
                b'>' if paren == 0 && brace == 0 && brack == 0 => {
                    // allow `=>` inside function types like `<(x: number) => void>`
                    if i > 0 && self.b[i - 1] == b'=' {
                        i += 1;
                        continue;
                    }
                    angle -= 1;
                    if angle == 0 {
                        return Some(i);
                    }
                    i += 1;
                }
                _ => i += 1,
            }
        }
        None
    }

    fn skip_angle_brackets_preserve_newlines(&mut self, out: &mut String) -> Result<(), String> {
        let start = self.pos;
        if let Some(end_gt) = self.match_ts_type_args(start) {
            self.emit_newlines_range(start, end_gt + 1, out);
            self.pos = end_gt + 1;
            Ok(())
        } else {
            Err(self.err(start, "unclosed `<...>` generic type parameter list"))
        }
    }

    /// Skip a TypeScript type annotation in an index lookahead.
    fn skip_type_idx(&self, mut i: usize, stop_at: u8) -> usize {
        let mut paren = 0usize;
        let mut brace = 0usize;
        let mut brack = 0usize;
        let mut angle = 0usize;
        while i < self.b.len() {
            let c = self.b[i];
            if c == b'"' || c == b'\'' {
                i = self.skip_string_idx(i);
                continue;
            }
            if paren == 0 && brace == 0 && brack == 0 && angle == 0 {
                if c == stop_at && !(stop_at == b'=' && self.b.get(i + 1) == Some(&b'>')) {
                    return i;
                }
                if matches!(c, b';' | b',' | b')' | b'{' | b'}' | b']') {
                    return i;
                }
            }
            match c {
                b'(' => paren += 1,
                b')' => paren = paren.saturating_sub(1),
                b'{' => brace += 1,
                b'}' => brace = brace.saturating_sub(1),
                b'[' => brack += 1,
                b']' => brack = brack.saturating_sub(1),
                b'<' if brace == 0 => angle += 1,
                b'>' if brace == 0 && i > 0 && self.b[i - 1] != b'=' => angle = angle.saturating_sub(1),
                _ => {}
            }
            i += 1;
        }
        i
    }

    fn skip_ts_type_until(&mut self, stop_tokens: &[u8], stop_on_of_in: bool, out: &mut String) {
        let mut paren = 0usize;
        let mut brace = 0usize;
        let mut brack = 0usize;
        let mut angle = 0usize;
        let start = self.pos;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c == b'"' || c == b'\'' {
                self.pos = self.skip_string_idx(self.pos);
                continue;
            }
            if c == b'/' && self.peek_at(1) == Some(b'/') {
                while self.pos < self.b.len() && self.b[self.pos] != b'\n' {
                    self.pos += 1;
                }
                continue;
            }
            if paren == 0 && brace == 0 && brack == 0 && angle == 0 {
                if stop_tokens.contains(&c) {
                    if c == b'=' && self.peek_at(1) == Some(b'>') {
                        // function type `(a: number) => void` inside type annotation
                        self.pos += 2;
                        continue;
                    }
                    break;
                }
                if stop_on_of_in && Self::is_ident_start(c) {
                    if let Some((w, _)) = self.peek_ident_at(self.pos) {
                        if w == "of" || w == "in" {
                            break;
                        }
                    }
                }
            }
            match c {
                b'(' => paren += 1,
                b')' => paren = paren.saturating_sub(1),
                b'{' => brace += 1,
                b'}' => brace = brace.saturating_sub(1),
                b'[' => brack += 1,
                b']' => brack = brack.saturating_sub(1),
                b'<' if brace == 0 => angle += 1,
                b'>' if brace == 0 && (self.pos == 0 || self.b[self.pos - 1] != b'=') => {
                    angle = angle.saturating_sub(1)
                }
                _ => {}
            }
            self.pos += 1;
        }
        self.emit_newlines_range(start, self.pos, out);
    }

    fn skip_ts_type_until_expr_end(&mut self, out: &mut String) {
        let mut paren = 0usize;
        let mut brace = 0usize;
        let mut brack = 0usize;
        let mut angle = 0usize;
        let start = self.pos;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c == b'"' || c == b'\'' {
                self.pos = self.skip_string_idx(self.pos);
                continue;
            }
            if paren == 0 && brace == 0 && brack == 0 && angle == 0 {
                if matches!(
                    c,
                    b';' | b',' | b')' | b']' | b'}' | b'?' | b':' | b'+' | b'-' | b'*' | b'%'
                        | b'&' | b'|' | b'^' | b'.' | b'\n'
                ) {
                    // allow union `|` / intersection `&` in types when followed by type? Actually stop at `&&`, `||`, `.`
                    if (c == b'|' && self.peek_at(1) != Some(b'|'))
                        || (c == b'&' && self.peek_at(1) != Some(b'&'))
                    {
                        self.pos += 1;
                        continue;
                    }
                    break;
                }
                if c == b'=' && self.peek_at(1) != Some(b'>') {
                    break;
                }
                if Self::is_ident_start(c) {
                    if let Some((w, end)) = self.peek_ident_at(self.pos) {
                        if matches!(w, "as" | "satisfies") {
                            self.pos = end;
                            continue;
                        }
                        if matches!(w, "in" | "instanceof" | "of") {
                            break;
                        }
                    }
                }
            }
            match c {
                b'(' => paren += 1,
                b')' => {
                    if paren == 0 {
                        break;
                    }
                    paren -= 1;
                }
                b'{' => brace += 1,
                b'}' => {
                    if brace == 0 {
                        break;
                    }
                    brace -= 1;
                }
                b'[' => brack += 1,
                b']' => {
                    if brack == 0 {
                        break;
                    }
                    brack -= 1;
                }
                b'<' if brace == 0 => angle += 1,
                b'>' if brace == 0 && (self.pos == 0 || self.b[self.pos - 1] != b'=') => {
                    if angle == 0 {
                        break;
                    }
                    angle -= 1;
                }
                _ => {}
            }
            self.pos += 1;
        }
        self.emit_newlines_range(start, self.pos, out);
    }

    fn skip_optional_return_type(&mut self, out: &mut String) {
        let save = self.pos;
        self.skip_ws_and_comments_into(Some(out));
        if self.peek() == Some(b':') {
            self.pos += 1;
            self.skip_ts_type_until(&[b'{', b'='], false, out);
        } else {
            self.pos = save;
        }
    }

    /// Transpile `(params)` of a function or arrow, stripping `: Type` annotations and `?`.
    fn transpile_param_list(&mut self) -> Result<String, String> {
        let start = self.pos;
        if self.peek() != Some(b'(') {
            return Err(self.err(start, "expected `(`"));
        }
        self.pos += 1;
        let mut out = String::from("(");
        loop {
            self.skip_ws_and_comments_into(Some(&mut out));
            if self.pos >= self.b.len() {
                return Err(self.err(start, "unterminated parameter list"));
            }
            if self.peek() == Some(b')') {
                self.pos += 1;
                out.push(')');
                return Ok(out);
            }
            if self.peek() == Some(b',') {
                self.pos += 1;
                out.push(',');
                continue;
            }
            // Strip TS accessibility / readonly modifiers
            if let Some((w, end)) = self.peek_ident_at(self.pos) {
                if matches!(w, "public" | "private" | "protected" | "readonly") {
                    let next_ws = self.skip_ws_idx(end);
                    if self.peek_ident_at(next_ws).is_some() {
                        self.pos = end;
                        self.skip_ws_and_comments_into(Some(&mut out));
                    }
                }
            }
            // Copy parameter pattern (`a`, `...rest`, `{ a, b: c = 1 }`, `[x, y]`)
            if self.peek() == Some(b'.') && self.peek_at(1) == Some(b'.') && self.peek_at(2) == Some(b'.') {
                out.push_str("...");
                self.pos += 3;
                self.skip_ws_and_comments_into(Some(&mut out));
            }
            match self.peek() {
                Some(b'{') | Some(b'[') => {
                    let pat = self.scan_balanced_pattern()?;
                    out.push_str(&pat);
                }
                Some(c) if Self::is_ident_start(c) => {
                    let id = self.read_ident_raw();
                    out.push_str(&id);
                }
                other => {
                    return Err(self.err(
                        self.pos,
                        format!("unexpected token `{}` in parameter list", other.unwrap_or(0) as char),
                    ));
                }
            }
            self.skip_ws_and_comments_into(Some(&mut out));
            // Optional `?` marker
            if self.peek() == Some(b'?') {
                self.pos += 1;
                self.skip_ws_and_comments_into(Some(&mut out));
            }
            // Optional `: Type`
            if self.peek() == Some(b':') {
                self.pos += 1;
                self.skip_ts_type_until(&[b',', b')', b'='], false, &mut out);
            }
            // Optional `= defaultExpr`
            if self.peek() == Some(b'=') {
                self.pos += 1;
                out.push('=');
                self.transpile_param_default(&mut out)?;
            }
        }
    }

    fn scan_balanced_pattern(&mut self) -> Result<String, String> {
        let start = self.pos;
        let open = self.b[self.pos];
        let close = if open == b'{' { b'}' } else { b']' };
        self.pos += 1;
        let mut out = String::new();
        out.push(open as char);
        let mut depth = 1usize;
        while self.pos < self.b.len() && depth > 0 {
            let c = self.b[self.pos];
            if c == b'"' || c == b'\'' {
                out.push_str(&self.scan_quoted_raw()?);
                continue;
            }
            if c == b'`' {
                out.push_str(&self.transpile_template()?);
                continue;
            }
            if c == open {
                depth += 1;
            } else if c == close {
                depth -= 1;
            } else if c == b'<' && (self.b.get(self.pos.saturating_sub(1)).is_some_and(|x| x.is_ascii_whitespace() || *x == b'=' || *x == b':')) {
                if self.looks_like_jsx_start(self.pos) {
                    out.push_str(&self.transpile_jsx()?);
                    continue;
                }
            }
            self.copy_char_into(&mut out);
        }
        if depth != 0 {
            return Err(self.err(start, "unterminated destructuring pattern"));
        }
        Ok(out)
    }

    fn transpile_param_default(&mut self, out: &mut String) -> Result<(), String> {
        let mut paren = 0usize;
        let mut brack = 0usize;
        let mut brace = 0usize;
        self.expr_start = true;
        self.after_dot = false;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if paren == 0 && brack == 0 && brace == 0 && matches!(c, b',' | b')') {
                return Ok(());
            }
            match c {
                b'"' | b'\'' => {
                    out.push_str(&self.scan_quoted_raw()?);
                    self.expr_start = false;
                }
                b'`' => {
                    out.push_str(&self.transpile_template()?);
                    self.expr_start = false;
                }
                b'<' if self.expr_start && self.looks_like_jsx_start(self.pos) => {
                    out.push_str(&self.transpile_jsx()?);
                    self.expr_start = false;
                }
                b'(' => {
                    paren += 1;
                    out.push('(');
                    self.pos += 1;
                    self.expr_start = true;
                }
                b')' => {
                    paren = paren.saturating_sub(1);
                    out.push(')');
                    self.pos += 1;
                    self.expr_start = false;
                }
                b'[' => {
                    brack += 1;
                    out.push('[');
                    self.pos += 1;
                    self.expr_start = true;
                }
                b']' => {
                    brack = brack.saturating_sub(1);
                    out.push(']');
                    self.pos += 1;
                    self.expr_start = false;
                }
                b'{' => {
                    brace += 1;
                    out.push('{');
                    self.pos += 1;
                    self.expr_start = true;
                }
                b'}' => {
                    brace = brace.saturating_sub(1);
                    out.push('}');
                    self.pos += 1;
                    self.expr_start = false;
                }
                _ => {
                    self.copy_char_into(out);
                    if !c.is_ascii_whitespace() {
                        self.expr_start = matches!(c, b',' | b'=' | b':' | b'?' | b'!');
                    }
                }
            }
        }
        Ok(())
    }

    fn handle_function_decl(&mut self, out: &mut String, already_wrote_async: bool) -> Result<(), String> {
        if !already_wrote_async {
            out.push_str("function");
        } else {
            out.push_str("function");
        }
        self.skip_ws_and_comments_into(Some(out));
        if self.peek() == Some(b'*') {
            self.pos += 1;
            out.push('*');
            self.skip_ws_and_comments_into(Some(out));
        }
        if let Some(c) = self.peek() {
            if Self::is_ident_start(c) {
                let name = self.read_ident_raw();
                out.push_str(&name);
                if self.brace_depth == 0
                    && name.chars().next().is_some_and(|ch| ch.is_ascii_uppercase())
                    && !self.top_components.contains(&name)
                {
                    self.top_components.push(name);
                }
            }
        }
        self.skip_ws_and_comments_into(Some(out));
        if self.peek() == Some(b'<') {
            self.skip_angle_brackets_preserve_newlines(out)?;
            self.skip_ws_and_comments_into(Some(out));
        }
        if self.peek() == Some(b'(') {
            let params = self.transpile_param_list()?;
            out.push_str(&params);
        }
        self.skip_optional_return_type(out);
        Ok(())
    }

    fn handle_var_decl_after_kw(&mut self, out: &mut String) -> Result<(), String> {
        self.skip_ws_and_comments_into(Some(out));
        match self.peek() {
            Some(b'{') | Some(b'[') => {
                let pat = self.scan_balanced_pattern()?;
                out.push_str(&pat);
            }
            Some(c) if Self::is_ident_start(c) => {
                let name = self.read_ident_raw();
                out.push_str(&name);
                if self.brace_depth == 0
                    && name.chars().next().is_some_and(|ch| ch.is_ascii_uppercase())
                    && !self.top_components.contains(&name)
                {
                    self.top_components.push(name);
                }
            }
            _ => return Ok(()),
        }
        self.skip_ws_and_comments_into(Some(out));
        if self.peek() == Some(b'!') {
            self.pos += 1;
            self.skip_ws_and_comments_into(Some(out));
        }
        if self.peek() == Some(b':') {
            self.pos += 1;
            self.skip_ts_type_until(&[b'=', b';', b',', b')', b'\n'], true, out);
            if self.peek() == Some(b'=') && !out.ends_with(char::is_whitespace) {
                out.push(' ');
            }
        }
        if self.peek() == Some(b'=') {
            self.pos += 1;
            out.push('=');
            self.expr_start = true;
            self.stmt_start = false;
        } else {
            self.expr_start = false;
            self.stmt_start = false;
        }
        Ok(())
    }

    fn skip_interface_decl(&mut self, out: &mut String) -> Result<(), String> {
        let start = self.pos;
        while self.pos < self.b.len() && self.b[self.pos] != b'{' {
            self.pos += 1;
        }
        if self.pos < self.b.len() && self.b[self.pos] == b'{' {
            self.pos += 1;
            let mut depth = 1usize;
            while self.pos < self.b.len() && depth > 0 {
                match self.b[self.pos] {
                    b'"' | b'\'' => self.pos = self.skip_string_idx(self.pos),
                    b'{' => {
                        depth += 1;
                        self.pos += 1;
                    }
                    b'}' => {
                        depth -= 1;
                        self.pos += 1;
                    }
                    _ => self.pos += 1,
                }
            }
        }
        self.emit_newlines_range(start, self.pos, out);
        Ok(())
    }

    fn skip_type_alias_decl(&mut self, out: &mut String) -> Result<(), String> {
        let start = self.pos;
        while self.pos < self.b.len() && self.b[self.pos] != b'=' {
            self.pos += 1;
        }
        if self.pos < self.b.len() {
            self.pos += 1; // past `=`
        }
        let mut depth = 0usize;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c == b'"' || c == b'\'' {
                self.pos = self.skip_string_idx(self.pos);
                continue;
            }
            if c == b'/' && self.peek_at(1) == Some(b'/') {
                while self.pos < self.b.len() && self.b[self.pos] != b'\n' {
                    self.pos += 1;
                }
                continue;
            }
            match c {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' | b')' | b']' => depth = depth.saturating_sub(1),
                b';' if depth == 0 => {
                    self.pos += 1;
                    break;
                }
                b'\n' if depth == 0 => {
                    // Check if next non-ws char starts continuation (`|` or `&`) or closed object/semicolon
                    let nxt = self.skip_ws_idx(self.pos + 1);
                    if !matches!(self.b.get(nxt), Some(b'|') | Some(b'&')) {
                        break;
                    }
                }
                _ => {}
            }
            self.pos += 1;
        }
        self.emit_newlines_range(start, self.pos, out);
        Ok(())
    }

    fn skip_declare_stmt(&mut self, out: &mut String) -> Result<(), String> {
        let start = self.pos;
        let mut depth = 0usize;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c == b'"' || c == b'\'' {
                self.pos = self.skip_string_idx(self.pos);
                continue;
            }
            match c {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        self.pos += 1;
                        break;
                    }
                }
                b')' | b']' => depth = depth.saturating_sub(1),
                b';' if depth == 0 => {
                    self.pos += 1;
                    break;
                }
                b'\n' if depth == 0 => break,
                _ => {}
            }
            self.pos += 1;
        }
        self.emit_newlines_range(start, self.pos, out);
        Ok(())
    }

    // ------------------------------------------------------------------ Import / Export

    fn handle_import(&mut self, out: &mut String) -> Result<(), String> {
        let start = self.pos;
        self.skip_ws_and_comments_into(Some(out));

        // `import type ...`
        if let Some(("type", end)) = self.peek_ident_at(self.pos) {
            let after_type = self.skip_ws_idx(end);
            // Make sure it's `import type Foo` / `import type {` / `import type *` (not `import type from ...`)
            if self.peek_ident_at(after_type).is_some_and(|(w, _)| w != "from")
                || matches!(self.b.get(after_type), Some(b'{') | Some(b'*'))
            {
                self.skip_to_stmt_end(out);
                return Ok(());
            }
        }

        // Side-effect `import "./foo"` or `import "react"`
        if matches!(self.peek(), Some(b'"') | Some(b'\'')) {
            let spec = unquote_js(&self.scan_quoted_raw()?);
            if self.peek() == Some(b';') {
                self.pos += 1;
            }
            if spec.starts_with('.') {
                let _ = (self.resolve_import)(&spec)?;
            }
            return Ok(());
        }

        // Parse import bindings: optional default, optional `* as ns`, optional `{ ... }`
        let mut default_bind: Option<String> = None;
        let mut ns_bind: Option<String> = None;
        let mut named_binds: Vec<(String, String)> = Vec::new(); // (orig, local)

        if self.peek() == Some(b'*') {
            self.pos += 1;
            self.skip_ws_and_comments_into(None);
            if let Some(("as", end)) = self.peek_ident_at(self.pos) {
                self.pos = end;
                self.skip_ws_and_comments_into(None);
                ns_bind = Some(self.read_ident_raw());
            }
        } else if self.peek() == Some(b'{') {
            named_binds = self.parse_import_named_list()?;
        } else if self.peek().is_some_and(Self::is_ident_start) {
            default_bind = Some(self.read_ident_raw());
            self.skip_ws_and_comments_into(None);
            if self.peek() == Some(b',') {
                self.pos += 1;
                self.skip_ws_and_comments_into(None);
                if self.peek() == Some(b'*') {
                    self.pos += 1;
                    self.skip_ws_and_comments_into(None);
                    if let Some(("as", end)) = self.peek_ident_at(self.pos) {
                        self.pos = end;
                        self.skip_ws_and_comments_into(None);
                        ns_bind = Some(self.read_ident_raw());
                    }
                } else if self.peek() == Some(b'{') {
                    named_binds = self.parse_import_named_list()?;
                }
            }
        }

        self.skip_ws_and_comments_into(None);
        if let Some(("from", end)) = self.peek_ident_at(self.pos) {
            self.pos = end;
            self.skip_ws_and_comments_into(None);
        } else {
            return Err(self.err(start, "expected `from \"...\"` in import statement"));
        }

        let spec_raw = self.scan_quoted_raw()?;
        let spec = unquote_js(&spec_raw);
        self.skip_ws_and_comments_into(None);
        if self.peek() == Some(b';') {
            self.pos += 1;
        }

        let source_obj = if spec == "apanel" || spec.starts_with("apanel/") {
            "globalThis.__apanel".to_string()
        } else if spec == "react" || spec.starts_with("react/") || spec == "react-dom" {
            return Err(self.err(
                start,
                "React shim has been removed: use plain JSX + `import { signal, system, command, ... } from \"apanel\"`",
            ));
        } else if spec.starts_with('.') {
            (self.resolve_import)(&spec)?
        } else {
            return Err(self.err(
                start,
                format!("unsupported import `{spec}` (use \"apanel\" or a relative `./file` path)"),
            ));
        };

        if let Some(def) = default_bind {
            if spec == "apanel" || spec.starts_with("apanel/") {
                out.push_str(&format!("const {def} = {source_obj}; "));
            } else {
                out.push_str(&format!("const {def} = {source_obj}.default; "));
            }
        }
        if let Some(ns) = ns_bind {
            out.push_str(&format!("const {ns} = {source_obj}; "));
        }
        if !named_binds.is_empty() {
            let parts: Vec<String> = named_binds
                .into_iter()
                .map(|(orig, local)| {
                    if orig == local {
                        orig
                    } else {
                        format!("{orig}: {local}")
                    }
                })
                .collect();
            out.push_str(&format!("const {{ {} }} = {source_obj}; ", parts.join(", ")));
        }
        self.emit_newlines_range(start, self.pos, out);
        Ok(())
    }

    fn parse_import_named_list(&mut self) -> Result<Vec<(String, String)>, String> {
        let start = self.pos;
        self.pos += 1; // '{'
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments_into(None);
            if self.pos >= self.b.len() {
                return Err(self.err(start, "unterminated import `{ ... }` list"));
            }
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(items);
            }
            if self.peek() == Some(b',') {
                self.pos += 1;
                continue;
            }
            let first = self.read_ident_raw();
            if first == "type" {
                let nxt = self.skip_ws_idx(self.pos);
                if self.peek_ident_at(nxt).is_some_and(|(w, _)| w != "as") {
                    // `import { type Foo, type Bar as Baz }` -> skip type import
                    self.skip_ws_and_comments_into(None);
                    let _ = self.read_ident_raw();
                    self.skip_ws_and_comments_into(None);
                    if self.peek_ident_at(self.pos).is_some_and(|(w, _)| w == "as") {
                        self.pos += 2;
                        self.skip_ws_and_comments_into(None);
                        let _ = self.read_ident_raw();
                    }
                    continue;
                }
            }
            self.skip_ws_and_comments_into(None);
            let local = if self.peek_ident_at(self.pos).is_some_and(|(w, _)| w == "as") {
                self.pos += 2;
                self.skip_ws_and_comments_into(None);
                self.read_ident_raw()
            } else {
                first.clone()
            };
            items.push((first, local));
        }
    }

    fn handle_export(&mut self, out: &mut String) -> Result<(), String> {
        self.skip_ws_and_comments_into(Some(out));
        let Some((kw, end)) = self.peek_ident_at(self.pos) else {
            if self.peek() == Some(b'{') {
                // `export { a, b as c } [from "..."]`
                let pairs = self.parse_import_named_list()?;
                self.skip_ws_and_comments_into(Some(out));
                if self.peek_ident_at(self.pos).is_some_and(|(w, _)| w == "from") {
                    self.pos += 4;
                    self.skip_ws_and_comments_into(None);
                    let spec = unquote_js(&self.scan_quoted_raw()?);
                    let mod_var = (self.resolve_import)(&spec)?;
                    let binds: Vec<String> = pairs
                        .iter()
                        .map(|(orig, ext)| {
                            self.exports.push((ext.clone(), ext.clone()));
                            format!("{orig}: {ext}")
                        })
                        .collect();
                    out.push_str(&format!("const {{ {} }} = {mod_var};", binds.join(", ")));
                } else {
                    for (local, ext) in pairs {
                        self.exports.push((ext, local));
                    }
                }
                if self.peek() == Some(b';') {
                    self.pos += 1;
                }
            } else if self.peek() == Some(b'*') {
                // `export * from "./mod"`
                self.pos += 1;
                self.skip_ws_and_comments_into(None);
                if self.peek_ident_at(self.pos).is_some_and(|(w, _)| w == "from") {
                    self.pos += 4;
                    self.skip_ws_and_comments_into(None);
                    let spec = unquote_js(&self.scan_quoted_raw()?);
                    let mod_var = (self.resolve_import)(&spec)?;
                    out.push_str(&format!("const __reexp = {mod_var};"));
                }
                if self.peek() == Some(b';') {
                    self.pos += 1;
                }
            }
            return Ok(());
        };

        match kw {
            "type" => {
                self.pos = end;
                let nxt = self.skip_ws_idx(self.pos);
                if self.b.get(nxt) == Some(&b'{') {
                    let _ = self.parse_import_named_list()?;
                    if self.peek() == Some(b';') {
                        self.pos += 1;
                    }
                } else {
                    self.skip_type_alias_decl(out)?;
                }
            }
            "interface" => {
                self.pos = end;
                self.skip_interface_decl(out)?;
            }
            "declare" => {
                self.pos = end;
                self.skip_declare_stmt(out)?;
            }
            "default" => {
                self.pos = end;
                self.skip_ws_and_comments_into(Some(out));
                if let Some((fn_kw, fn_end)) = self.peek_ident_at(self.pos) {
                    if fn_kw == "function" || fn_kw == "async" {
                        let is_async = fn_kw == "async";
                        if is_async {
                            let nxt = self.skip_ws_idx(fn_end);
                            if self.peek_ident_at(nxt).is_some_and(|(w, _)| w == "function") {
                                self.pos = nxt;
                                out.push_str("async ");
                            } else {
                                let var = self.next_default_var();
                                out.push_str(&format!("const {var} = "));
                                self.default_export = Some(var);
                                return Ok(());
                            }
                        }
                        let after_fn = self.skip_ws_idx(self.pos + 8);
                        if let Some((name, _)) = self.peek_ident_at(after_fn) {
                            let name_owned = name.to_string();
                            self.default_export = Some(name_owned.clone());
                            self.exports.push((name_owned, self.default_export.clone().unwrap()));
                            self.pos += 8;
                            self.handle_function_decl(out, false)?;
                        } else {
                            let var = self.next_default_var();
                            self.pos += 8;
                            out.push_str(&format!("function {var}"));
                            self.default_export = Some(var);
                            self.skip_ws_and_comments_into(Some(out));
                            if self.peek() == Some(b'<') {
                                self.skip_angle_brackets_preserve_newlines(out)?;
                                self.skip_ws_and_comments_into(Some(out));
                            }
                            if self.peek() == Some(b'(') {
                                let params = self.transpile_param_list()?;
                                out.push_str(&params);
                            }
                            self.skip_optional_return_type(out);
                        }
                        return Ok(());
                    }
                }
                let var = self.next_default_var();
                out.push_str(&format!("const {var} = "));
                self.default_export = Some(var);
            }
            "function" | "async" => {
                let after = self.skip_ws_idx(end);
                if kw == "async" {
                    if let Some(("function", fn_end)) = self.peek_ident_at(after) {
                        if let Some((name, _)) = self.peek_ident_at(self.skip_ws_idx(fn_end)) {
                            self.exports.push((name.to_string(), name.to_string()));
                        }
                        self.pos = fn_end;
                        out.push_str("async ");
                        self.handle_function_decl(out, false)?;
                        return Ok(());
                    }
                }
                if let Some((name, _)) = self.peek_ident_at(after) {
                    self.exports.push((name.to_string(), name.to_string()));
                }
                self.pos = end;
                self.handle_function_decl(out, false)?;
            }
            "const" | "let" | "var" => {
                if let Some((name, _)) = self.peek_ident_at(self.skip_ws_idx(end)) {
                    self.exports.push((name.to_string(), name.to_string()));
                }
                self.pos = end;
                out.push_str(kw);
                self.handle_var_decl_after_kw(out)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn next_default_var(&mut self) -> String {
        let v = format!("__apanel_default_{}", self.default_counter);
        self.default_counter += 1;
        v
    }

    fn skip_to_stmt_end(&mut self, out: &mut String) {
        let start = self.pos;
        let mut depth = 0usize;
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            if c == b'"' || c == b'\'' {
                self.pos = self.skip_string_idx(self.pos);
                continue;
            }
            match c {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' | b')' | b']' => depth = depth.saturating_sub(1),
                b';' if depth == 0 => {
                    self.pos += 1;
                    break;
                }
                b'\n' if depth == 0 => {
                    self.pos += 1;
                    break;
                }
                _ => {}
            }
            self.pos += 1;
        }
        self.emit_newlines_range(start, self.pos, out);
    }

    // ------------------------------------------------------------------ JSX Transpiler

    fn transpile_jsx(&mut self) -> Result<String, String> {
        let start = self.pos;
        self.pos += 1; // skip `<`
        self.skip_ws_and_comments_into(None);

        // Fragment `<>...</>`
        if self.peek() == Some(b'>') {
            self.pos += 1;
            let children = self.parse_jsx_children("")?;
            if children.is_empty() {
                return Ok("__h(__Fragment, null)".to_string());
            }
            return Ok(format!("__h(__Fragment, null, {})", children.join(", ")));
        }

        // Tag name (supports `Foo`, `div`, `panel`, `Icon.Home`)
        let tag_start = self.pos;
        if !self.peek().is_some_and(Self::is_ident_start) {
            return Err(self.err(start, "expected JSX tag name after `<`"));
        }
        while self.pos < self.b.len()
            && (Self::is_ident_cont(self.b[self.pos]) || self.b[self.pos] == b'-' || self.b[self.pos] == b'.')
        {
            self.pos += 1;
        }
        let raw_tag = &self.src[tag_start..self.pos];
        let tag_expr = if !raw_tag.contains('.')
            && raw_tag.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        {
            format!("\"{raw_tag}\"")
        } else {
            raw_tag.to_string()
        };

        // Attributes
        let mut attr_parts: Vec<String> = Vec::new();
        loop {
            self.skip_ws_and_comments_into(None);
            if self.pos >= self.b.len() {
                return Err(self.err(start, format!("unclosed JSX tag `<{raw_tag}>`")));
            }
            if self.peek() == Some(b'/') && self.peek_at(1) == Some(b'>') {
                self.pos += 2;
                let props_js = if attr_parts.is_empty() {
                    "null".to_string()
                } else {
                    format!("{{ {} }}", attr_parts.join(", "))
                };
                return Ok(format!("__h({tag_expr}, {props_js})"));
            }
            if self.peek() == Some(b'>') {
                self.pos += 1;
                break;
            }
            if self.peek() == Some(b'{') {
                self.pos += 1;
                self.skip_ws_and_comments_into(None);
                if self.peek() == Some(b'.')
                    && self.peek_at(1) == Some(b'.')
                    && self.peek_at(2) == Some(b'.')
                {
                    self.pos += 3;
                    let expr_js = self.transpile_jsx_brace_expr()?;
                    attr_parts.push(format!("...({expr_js})"));
                    continue;
                }
                return Err(self.err(self.pos, "expected `{...spread}` in JSX attributes"));
            }

            // Attribute name
            let attr_start = self.pos;
            if !self.peek().is_some_and(Self::is_ident_start) {
                return Err(self.err(self.pos, "expected attribute name in JSX"));
            }
            while self.pos < self.b.len()
                && (Self::is_ident_cont(self.b[self.pos]) || self.b[self.pos] == b'-' || self.b[self.pos] == b':')
            {
                self.pos += 1;
            }
            let attr_name = &self.src[attr_start..self.pos];
            let key_js = if attr_name.contains('-') || attr_name.contains(':') {
                format!("\"{attr_name}\"")
            } else {
                attr_name.to_string()
            };

            self.skip_ws_and_comments_into(None);
            if self.peek() == Some(b'=') {
                self.pos += 1;
                self.skip_ws_and_comments_into(None);
                match self.peek() {
                    Some(b'"') | Some(b'\'') => {
                        let s = self.scan_quoted_raw()?;
                        let unq = unquote_js(&s);
                        let escaped = serde_json::to_string(&unq).unwrap_or(s);
                        attr_parts.push(format!("{key_js}: {escaped}"));
                    }
                    Some(b'{') => {
                        self.pos += 1;
                        let expr_js = self.transpile_jsx_brace_expr()?;
                        attr_parts.push(format!("{key_js}: {expr_js}"));
                    }
                    Some(b'<') => {
                        let sub = self.transpile_jsx()?;
                        attr_parts.push(format!("{key_js}: {sub}"));
                    }
                    _ => return Err(self.err(self.pos, "expected string or `{expr}` for JSX prop value")),
                }
            } else {
                attr_parts.push(format!("{key_js}: true"));
            }
        }

        let props_js = if attr_parts.is_empty() {
            "null".to_string()
        } else {
            format!("{{ {} }}", attr_parts.join(", "))
        };
        let children = self.parse_jsx_children(raw_tag)?;
        if children.is_empty() {
            Ok(format!("__h({tag_expr}, {props_js})"))
        } else {
            Ok(format!("__h({tag_expr}, {props_js}, {})", children.join(", ")))
        }
    }

    fn transpile_jsx_brace_expr(&mut self) -> Result<String, String> {
        let start = self.pos;
        let mut out = String::new();
        let saved_brace = self.brace_depth;
        let saved_expr = self.expr_start;
        let saved_stmt = self.stmt_start;
        let saved_dot = self.after_dot;
        self.brace_depth += 1;
        self.expr_start = true;
        self.stmt_start = false;
        self.after_dot = false;
        self.transpile_until(Some(b'}'), &mut out)?;
        if self.peek() != Some(b'}') {
            return Err(self.err(start, "unclosed `{...}` expression in JSX"));
        }
        self.pos += 1;
        self.brace_depth = saved_brace;
        self.expr_start = saved_expr;
        self.stmt_start = saved_stmt;
        self.after_dot = saved_dot;
        Ok(out)
    }

    fn parse_jsx_children(&mut self, expected_tag: &str) -> Result<Vec<String>, String> {
        let mut children = Vec::new();
        while self.pos < self.b.len() {
            // Closing tag `</Tag>` or `</>`
            if self.peek() == Some(b'<') && self.peek_at(1) == Some(b'/') {
                let close_start = self.pos;
                self.pos += 2;
                let mut close_ws = String::new();
                self.skip_ws_only_newlines(&mut close_ws);
                let tag_start = self.pos;
                while self.pos < self.b.len()
                    && (Self::is_ident_cont(self.b[self.pos]) || self.b[self.pos] == b'-' || self.b[self.pos] == b'.')
                {
                    self.pos += 1;
                }
                let got = &self.src[tag_start..self.pos];
                self.skip_ws_and_comments_into(None);
                if self.peek() != Some(b'>') {
                    return Err(self.err(close_start, format!("expected `>` to close `</{got}>`")));
                }
                self.pos += 1;
                if got != expected_tag {
                    let exp = if expected_tag.is_empty() { "<>" } else { expected_tag };
                    return Err(self.err(close_start, format!("mismatched closing tag `</{got}>` (expected `</{exp}>`)")));
                }
                return Ok(children);
            }

            // Nested JSX element
            if self.peek() == Some(b'<') {
                children.push(self.transpile_jsx()?);
                continue;
            }

            // JSX expression `{ ... }` or comment `{/* ... */}`
            if self.peek() == Some(b'{') {
                self.pos += 1;
                let saved = self.pos;
                let mut tmp_ws = String::new();
                self.skip_ws_and_comments_into(Some(&mut tmp_ws));
                if self.peek() == Some(b'}') {
                    // Empty / comment-only `{/* ... */}`
                    self.pos += 1;
                    continue;
                }
                self.pos = saved;
                let expr_js = self.transpile_jsx_brace_expr()?;
                if !expr_js.trim().is_empty() {
                    children.push(expr_js);
                }
                continue;
            }

            // Raw JSX text until next `<` or `{`
            let text_start = self.pos;
            while self.pos < self.b.len() && self.b[self.pos] != b'<' && self.b[self.pos] != b'{' {
                self.pos += 1;
            }
            let raw_text = &self.src[text_start..self.pos];
            if let Some(norm) = normalize_jsx_text(raw_text) {
                let lit = serde_json::to_string(&norm).unwrap_or_else(|_| "\"\"".into());
                children.push(lit);
            }
        }
        Err(self.err(
            self.pos,
            if expected_tag.is_empty() {
                "unclosed JSX fragment `<>`".to_string()
            } else {
                format!("unclosed JSX tag `<{expected_tag}>`")
            },
        ))
    }
}

fn unquote_js(raw: &str) -> String {
    if raw.len() < 2 {
        return raw.to_string();
    }
    let inner = &raw[1..raw.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some('\'') => out.push('\''),
                Some('"') => out.push('"'),
                Some('u') => {
                    let rest: String = chars.by_ref().take(4).collect();
                    if let Ok(code) = u32::from_str_radix(&rest, 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                }
                Some(o) => out.push(o),
                None => break,
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", "\u{00a0}")
        .replace("&middot;", "·")
        .replace("&ndash;", "–")
        .replace("&mdash;", "—")
}

/// React/Babel JSX whitespace normalization.
fn normalize_jsx_text(raw: &str) -> Option<String> {
    let decoded = decode_html_entities(raw);
    if !decoded.contains('\n') && !decoded.contains('\r') {
        return if decoded.is_empty() {
            None
        } else {
            Some(decoded)
        };
    }
    let lines: Vec<&str> = decoded.split('\n').collect();
    let last_idx = lines.len().saturating_sub(1);
    let mut parts = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let mut s = *line;
        if s.ends_with('\r') {
            s = &s[..s.len() - 1];
        }
        let trimmed = if i == 0 {
            s.trim_end()
        } else if i == last_idx {
            s.trim_start()
        } else {
            s.trim()
        };
        if !trimmed.is_empty() {
            parts.push(trimmed);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transpiles_plain_jsx_signals_with_loops_and_ts() {
        let src = r#"
import { signal, system } from "apanel";

interface Props {
  title?: string;
}

export default function Calendar({ title = "Calendar" }: Props) {
  const day = signal<number>(1);
  const cells: number[] = [];
  for (let i: number = 1; i <= 7; i++) {
    cells.push(i);
  }
  const rx = /hello\/world/i;
  const ok = 2 < 5 && 9 > 3;
  return () => (
    <div style={{ padding: "12px 16px" }}>
      <span>{title}: {day()}</span>
      {cells.map((d) => (
        <button key={d} onClick={() => day(d)}>{d}</button>
      ))}
    </div>
  );
}
"#;
        let m = parse_tsx("calendar.tsx", src).unwrap();
        assert_eq!(m.default_export.as_deref(), Some("Calendar"));
        assert!(m.code.contains("const { signal, system } = globalThis.__apanel"));
        assert!(!m.code.contains("interface Props"));
        assert!(!m.code.contains(": number"));
        assert!(!m.code.contains("signal<number>"));
        assert!(m.code.contains("const cells = [];"));
        assert!(m.code.contains("for (let i = 1; i <= 7; i++)"));
        assert!(m.code.contains("/hello\\/world/i"));
        assert!(m.code.contains("2 < 5 && 9 > 3"));
        assert!(m.code.contains("__h(\"div\""));
        assert!(m.code.contains("__h(\"button\""));
    }

    #[test]
    fn transpiles_fragments_comments_spread_and_regex() {
        let src = r#"
function Item({ label, ...rest }: { label: string; [k: string]: any }) {
  return (
    <>
      {/* inline jsx comment */}
      <button {...rest}>
        Hello &middot; {label}
      </button>
    </>
  );
}
"#;
        let m = parse_tsx("frag.tsx", src).unwrap();
        assert!(m.functions.contains(&"Item".to_string()));
        assert!(m.code.contains("__h(__Fragment, null"));
        assert!(m.code.contains("...("));
        assert!(m.code.contains("Hello · "));
        assert!(!m.code.contains("inline jsx comment"));
    }

    #[test]
    fn preserves_division_after_ident_and_parens() {
        let src = r#"
function MathBox() {
  const x = (10 + 20) / 3;
  const y = x / 2;
  const obj = { as: 1, type: "test" };
  return <span>{`${x}-${y}-${obj.type}`}</span>;
}
"#;
        let m = parse_tsx("math.tsx", src).unwrap();
        assert!(m.code.contains("(10 + 20) / 3"));
        assert!(m.code.contains("x / 2"));
        assert!(m.code.contains("obj.type"));
    }

    #[test]
    fn preserves_utf8_in_templates_and_jsx() {
        let src = r#"
export default function Utf8() {
  const down = "1.2 MB/s";
  const line = `↓ ${down} · 63°C`;
  return <button>{`⏯ ${line}`}</button>;
}
"#;
        let m = parse_tsx("utf8.tsx", src).unwrap();
        assert!(m.code.contains("↓ ${down} · 63°C"));
        assert!(m.code.contains("⏯ ${line}"));
        assert!(!m.code.contains("Â·"));
    }
}
