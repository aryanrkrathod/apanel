//! Action execution (`exec`, `print`, `close`, `set`, `open`) with `;` chaining.

use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::state::State;

#[derive(Default)]
pub struct ActionOutcome {
    pub state_changed: bool,
    pub exit_code: Option<i32>,
    pub printed: bool,
}

/// Runs a `;`-separated chain of actions:
/// - `exec:<cmd>` — detached `sh -c <cmd>` with `{var}` / `{value}` substituted
/// - `print:<val>` or `print` — prints to stdout (flushed immediately)
/// - `close` — closes the window (exit `0` if printed, else `1`)
/// - `set:<key>=<val>` — mutates state and triggers redraw
/// - `open:<target>` — launches another `apanel open <target>` detached
pub fn run_chain(spec: &str, state: &mut State, default_print: Option<&str>) -> ActionOutcome {
    let mut out = ActionOutcome::default();
    for raw_part in spec.split(';') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        if part == "close" {
            out.exit_code = Some(if out.printed { 0 } else { 1 });
            continue;
        }
        if part == "print" {
            if let Some(val) = default_print {
                let mut stdout = std::io::stdout().lock();
                let _ = writeln!(stdout, "{val}");
                let _ = stdout.flush();
                out.printed = true;
            }
            continue;
        }
        if let Some(cmd_raw) = part.strip_prefix("exec:") {
            let cmd = state.interpolate(cmd_raw.trim());
            if !cmd.is_empty() {
                spawn_detached_sh(&cmd);
            }
            continue;
        }
        if let Some(val_raw) = part.strip_prefix("print:") {
            let val = state.interpolate(val_raw.trim());
            let mut stdout = std::io::stdout().lock();
            let _ = writeln!(stdout, "{val}");
            let _ = stdout.flush();
            out.printed = true;
            continue;
        }
        if let Some(assign) = part.strip_prefix("set:") {
            if let Some((k, v)) = assign.split_once('=') {
                let key = k.trim();
                let raw_v = state.interpolate(v.trim());
                if !key.is_empty() {
                    let json_v = parse_action_value(&raw_v);
                    state.set(key, json_v);
                    out.state_changed = true;
                }
            }
            continue;
        }
        if let Some(target_raw) = part.strip_prefix("open:") {
            let target = state.interpolate(target_raw.trim());
            if !target.is_empty() {
                spawn_detached_apanel(&target);
            }
            continue;
        }
    }
    out
}

fn parse_action_value(s: &str) -> Value {
    match s {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "null" => Value::Null,
        _ => {
            if let Ok(i) = s.parse::<i64>() {
                Value::Number(i.into())
            } else if let Ok(f) = s.parse::<f64>() {
                serde_json::Number::from_f64(f)
                    .map(Value::Number)
                    .unwrap_or_else(|| Value::String(s.into()))
            } else {
                Value::String(s.into())
            }
        }
    }
}

pub fn spawn_detached_sh(cmd: &str) {
    let _ = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

pub fn spawn_detached_apanel(target: &str) {
    let exe = std::env::current_exe().unwrap_or_else(|_| "apanel".into());
    let mut parts = target.split_whitespace();
    let Some(first) = parts.next() else {
        return;
    };
    let _ = Command::new(exe)
        .arg("open")
        .arg(first)
        .args(parts)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Resolves an `image` source to an existing PNG path (direct path or basic icon lookup).
pub fn resolve_png_path(src: &str) -> Option<String> {
    let src = src.trim();
    let src = src.strip_prefix("file://").unwrap_or(src);
    if src.is_empty() {
        return None;
    }
    let p = std::path::Path::new(src);
    if p.exists() && src.to_ascii_lowercase().ends_with(".png") {
        return Some(src.to_string());
    }
    if let Some(rest) = src.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            let expanded = std::path::PathBuf::from(home).join(rest);
            if expanded.exists() {
                return Some(expanded.display().to_string());
            }
        }
    }
    // Check common icon directories for `<name>.png` (zero-dependency lookup).
    let mut roots = vec!["/usr/share/pixmaps".to_string()];
    if let Some(home) = std::env::var_os("HOME") {
        let h = home.to_string_lossy();
        for size in ["48x48", "64x64", "128x128", "32x32", "24x24"] {
            roots.push(format!("{h}/.local/share/icons/hicolor/{size}/apps"));
        }
    }
    for size in ["48x48", "64x64", "128x128", "32x32", "24x24", "256x256"] {
        roots.push(format!("/usr/share/icons/hicolor/{size}/apps"));
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_DIRS") {
        for dir in xdg.split(':').filter(|s| !s.is_empty()) {
            for size in ["256x256", "128x128", "96x96", "64x64", "48x48", "32x32"] {
                roots.push(format!("{dir}/icons/hicolor/{size}/apps"));
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let h = home.to_string_lossy();
        for size in ["256x256", "128x128", "64x64", "48x48", "32x32"] {
            roots.push(format!("{h}/.local/share/flatpak/exports/share/icons/hicolor/{size}/apps"));
            roots.push(format!("{h}/.nix-profile/share/icons/hicolor/{size}/apps"));
        }
    }
    for size in ["256x256", "128x128", "64x64", "48x48", "32x32"] {
        roots.push(format!("/var/lib/flatpak/exports/share/icons/hicolor/{size}/apps"));
    }
    let file = if src.ends_with(".png") {
        src.to_string()
    } else {
        format!("{src}.png")
    };
    for r in roots {
        let cand = std::path::Path::new(&r).join(&file);
        if cand.exists() {
            return Some(cand.display().to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_and_close_action_chain() {
        let mut st = State::new();
        let o = run_chain("set:muted=true; set:vol=42; close", &mut st, None);
        assert!(o.state_changed);
        assert_eq!(o.exit_code, Some(1));
        assert_eq!(st.interpolate("{muted}"), "true");
        assert_eq!(st.interpolate("{vol}"), "42");
    }

    #[test]
    fn print_and_close_returns_zero() {
        let mut st = State::new();
        st.set("choice", Value::String("reboot".into()));
        let o = run_chain("print:{choice}; close", &mut st, None);
        assert!(o.printed);
        assert_eq!(o.exit_code, Some(0));
    }
}
