//! Zero-spawn built-in system stats (`/proc`, `/sys`, `statvfs`) with lazy hook tracking.
//! Only files referenced via `useSource(...)` are ever opened or ticked.

use std::collections::HashSet;
use std::fs;
use std::time::Instant;

use serde_json::{json, Value};

use crate::state::State;

#[derive(Clone, Debug, Default)]
pub struct BuiltinUsage {
    pub clock_min: bool,
    pub clock_sec: bool,
    pub date: bool,
    pub cpu: bool,
    pub mem: bool,
    pub disk: bool,
    pub net: bool,
    pub load: bool,
    pub uptime: bool,
    pub battery: bool,
    pub temp: bool,
    pub top_mem: bool,
    pub drun: bool,
    pub used_roots: HashSet<String>,
}

impl BuiltinUsage {
    pub fn register(&mut self, name: &str) {
        let root = name.split(['.', '[']).next().unwrap_or("").trim();
        if root.is_empty() {
            return;
        }
        match root {
            "time" => self.clock_min = true,
            "time_sec" => self.clock_sec = true,
            "date" | "date_long" | "weekday" => self.date = true,
            "cpu" => self.cpu = true,
            "mem" | "mem_used_gb" | "mem_total_gb" | "swap_used_gb" | "swap_total_gb" => {
                self.mem = true
            }
            "disk" | "disk_used_gb" | "disk_total_gb" => self.disk = true,
            "net_down" | "net_up" | "net_down_str" | "net_up_str" => self.net = true,
            "load" => self.load = true,
            "uptime" => self.uptime = true,
            "battery" | "battery_status" | "battery_eta" => self.battery = true,
            "temp" => self.temp = true,
            "top_mem" | "top_mem_str" => self.top_mem = true,
            "drun" => self.drun = true,
            _ => {}
        }
        self.used_roots.insert(root.to_string());
    }

    pub fn needs_tick(&self) -> bool {
        self.clock_min
            || self.clock_sec
            || self.date
            || self.cpu
            || self.mem
            || self.disk
            || self.net
            || self.load
            || self.uptime
            || self.battery
            || self.temp
            || self.top_mem
    }

    pub fn tick_ms(&self) -> u64 {
        if self.clock_sec || self.cpu || self.mem || self.net || self.load {
            1000
        } else if self.clock_min || self.uptime || self.battery || self.temp || self.top_mem {
            3000
        } else if self.disk {
            10_000
        } else {
            60_000
        }
    }
}

pub struct SysSampler {
    prev_total: u64,
    prev_idle: u64,
    prev_rx: u64,
    prev_tx: u64,
    prev_net_at: Option<Instant>,
    bat_dir: Option<String>,
    thermal_file: Option<String>,
    probed_paths: bool,
}

impl Default for SysSampler {
    fn default() -> Self {
        Self {
            prev_total: 0,
            prev_idle: 0,
            prev_rx: 0,
            prev_tx: 0,
            prev_net_at: None,
            bat_dir: None,
            thermal_file: None,
            probed_paths: false,
        }
    }
}

impl SysSampler {
    /// Refreshes only the system values the layout actually reads.
    pub fn sample_into(&mut self, usage: &BuiltinUsage, state: &mut State) -> bool {
        let mut changed = false;

        if usage.clock_min || usage.clock_sec || usage.date {
            state.refresh_clock();
            changed = true;
        }
        if usage.cpu {
            if let Some(pct) = self.read_cpu() {
                state.set("cpu", Value::Number(pct.into()));
                changed = true;
            }
        }
        if usage.mem {
            if let Some((pct, used_gb, total_gb, swap_used_gb, swap_total_gb)) = read_mem() {
                state.set("mem", Value::Number(pct.into()));
                set_f64(state, "mem_used_gb", used_gb);
                set_f64(state, "mem_total_gb", total_gb);
                set_f64(state, "swap_used_gb", swap_used_gb);
                set_f64(state, "swap_total_gb", swap_total_gb);
                changed = true;
            }
        }
        if usage.disk {
            if let Some((pct, used_gb, total_gb)) = read_disk_root() {
                state.set("disk", Value::Number(pct.into()));
                state.set("disk_used_gb", Value::Number(used_gb.into()));
                state.set("disk_total_gb", Value::Number(total_gb.into()));
                changed = true;
            }
        }
        if usage.net {
            if let Some((down, up)) = self.read_net_rates() {
                state.set("net_down", Value::Number((down as u64).into()));
                state.set("net_up", Value::Number((up as u64).into()));
                state.set("net_down_str", Value::String(format_bytes(down)));
                state.set("net_up_str", Value::String(format_bytes(up)));
                changed = true;
            }
        }
        if usage.load {
            if let Some(l) = read_load() {
                state.set("load", Value::String(l));
                changed = true;
            }
        }
        if usage.uptime {
            if let Some(u) = read_uptime() {
                state.set("uptime", Value::String(u));
                changed = true;
            }
        }
        if usage.battery || usage.temp {
            self.probe_sysfs();
        }
        if usage.battery {
            if let Some((cap, status, eta)) = self.read_battery() {
                state.set("battery", Value::Number(cap.into()));
                state.set("battery_status", Value::String(status));
                state.set("battery_eta", Value::String(eta));
                changed = true;
            }
        }
        if usage.temp {
            if let Some(t) = self.read_temp() {
                state.set("temp", Value::Number(t.into()));
                changed = true;
            }
        }
        if usage.top_mem {
            let (arr, summary) = read_top_mem(3);
            state.set("top_mem", Value::Array(arr));
            state.set("top_mem_str", Value::String(summary));
            changed = true;
        }
        if usage.drun && state.get_path("drun").is_none() {
            state.set("drun", Value::Array(scan_drun_apps()));
            changed = true;
        }
        changed
    }

    fn probe_sysfs(&mut self) {
        if self.probed_paths {
            return;
        }
        self.probed_paths = true;
        if let Ok(rd) = fs::read_dir("/sys/class/power_supply") {
            for ent in rd.flatten() {
                let name = ent.file_name();
                if name.to_string_lossy().starts_with("BAT") {
                    self.bat_dir = Some(ent.path().display().to_string());
                    break;
                }
            }
        }
        if let Ok(rd) = fs::read_dir("/sys/class/thermal") {
            let mut fallback = None;
            for ent in rd.flatten() {
                let name = ent.file_name();
                if name.to_string_lossy().starts_with("thermal_zone") {
                    let temp = ent.path().join("temp");
                    if !temp.exists() {
                        continue;
                    }
                    let kind = fs::read_to_string(ent.path().join("type")).unwrap_or_default();
                    let kind = kind.trim();
                    if matches!(kind, "x86_pkg_temp" | "k10temp" | "coretemp" | "cpu-thermal") {
                        self.thermal_file = Some(temp.display().to_string());
                        return;
                    }
                    if fallback.is_none() {
                        fallback = Some(temp.display().to_string());
                    }
                }
            }
            self.thermal_file = fallback;
        }
    }

    fn read_cpu(&mut self) -> Option<u64> {
        let s = fs::read_to_string("/proc/stat").ok()?;
        let line = s.lines().next()?;
        let mut it = line.split_whitespace().skip(1);
        let nums: Vec<u64> = it.by_ref().take(8).filter_map(|t| t.parse().ok()).collect();
        if nums.len() < 4 {
            return None;
        }
        let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
        let total: u64 = nums.iter().sum();
        let d_total = total.saturating_sub(self.prev_total);
        let d_idle = idle.saturating_sub(self.prev_idle);
        self.prev_total = total;
        self.prev_idle = idle;
        if d_total == 0 {
            return Some(0);
        }
        Some(((d_total - d_idle) * 100 / d_total).min(100))
    }

    fn read_net_rates(&mut self) -> Option<(f64, f64)> {
        let s = fs::read_to_string("/proc/net/dev").ok()?;
        let mut rx_tot = 0u64;
        let mut tx_tot = 0u64;
        for line in s.lines().skip(2) {
            let Some((iface, rest)) = line.split_once(':') else {
                continue;
            };
            let iface = iface.trim();
            if iface == "lo"
                || iface.starts_with("veth")
                || iface.starts_with("docker")
                || iface.starts_with("br-")
                || iface.starts_with("virbr")
            {
                continue;
            }
            let cols: Vec<&str> = rest.split_whitespace().collect();
            if cols.len() >= 9 {
                rx_tot = rx_tot.saturating_add(cols[0].parse::<u64>().unwrap_or(0));
                tx_tot = tx_tot.saturating_add(cols[8].parse::<u64>().unwrap_or(0));
            }
        }
        let now = Instant::now();
        let rates = if let Some(prev_at) = self.prev_net_at {
            let dt = now.duration_since(prev_at).as_secs_f64().max(0.05);
            let drx = rx_tot.saturating_sub(self.prev_rx) as f64 / dt;
            let dtx = tx_tot.saturating_sub(self.prev_tx) as f64 / dt;
            (drx, dtx)
        } else {
            (0.0, 0.0)
        };
        self.prev_rx = rx_tot;
        self.prev_tx = tx_tot;
        self.prev_net_at = Some(now);
        Some(rates)
    }

    fn read_battery(&self) -> Option<(u64, String, String)> {
        let dir = self.bat_dir.as_deref()?;
        let cap: u64 = fs::read_to_string(format!("{dir}/capacity"))
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let status = fs::read_to_string(format!("{dir}/status"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        let rd_u64 = |f: &str| -> Option<u64> {
            fs::read_to_string(format!("{dir}/{f}"))
                .ok()?
                .trim()
                .parse()
                .ok()
        };
        let now = rd_u64("energy_now").or_else(|| rd_u64("charge_now"));
        let full = rd_u64("energy_full").or_else(|| rd_u64("charge_full"));
        let rate = rd_u64("power_now").or_else(|| rd_u64("current_now"));

        let mut eta = String::new();
        if let (Some(n), Some(f), Some(r)) = (now, full, rate) {
            if r > 0 {
                let hrs = if status == "Discharging" {
                    Some(n as f64 / r as f64)
                } else if status == "Charging" && f >= n {
                    Some((f - n) as f64 / r as f64)
                } else {
                    None
                };
                if let Some(h) = hrs {
                    let hh = h.floor() as u64;
                    let mm = ((h - hh as f64) * 60.0).floor() as u64;
                    eta = format!("{hh}h {mm:02}m");
                }
            }
        }
        Some((cap.min(100), status, eta))
    }

    fn read_temp(&self) -> Option<i64> {
        let f = self.thermal_file.as_deref()?;
        let raw: i64 = fs::read_to_string(f).ok()?.trim().parse().ok()?;
        Some(raw / 1000)
    }
}

fn set_f64(state: &mut State, key: &str, v: f64) {
    if let Some(n) = serde_json::Number::from_f64(v) {
        state.set(key, Value::Number(n));
    }
}

fn read_mem() -> Option<(u64, f64, f64, f64, f64)> {
    let s = fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kb = 0u64;
    let mut avail_kb = 0u64;
    let mut swap_total_kb = 0u64;
    let mut swap_free_kb = 0u64;
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next()?.parse().ok()?;
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next()?.parse().ok()?;
        } else if let Some(rest) = line.strip_prefix("SwapTotal:") {
            swap_total_kb = rest.split_whitespace().next()?.parse().ok()?;
        } else if let Some(rest) = line.strip_prefix("SwapFree:") {
            swap_free_kb = rest.split_whitespace().next()?.parse().ok()?;
        }
    }
    if total_kb == 0 {
        return None;
    }
    let used_kb = total_kb.saturating_sub(avail_kb);
    let pct = (used_kb * 100 / total_kb).min(100);
    let round1 = |kb: u64| ((kb as f64 / 1_048_576.0) * 10.0).round() / 10.0;
    let swap_used_kb = swap_total_kb.saturating_sub(swap_free_kb);
    Some((
        pct,
        round1(used_kb),
        round1(total_kb),
        round1(swap_used_kb),
        round1(swap_total_kb),
    ))
}

fn read_disk_root() -> Option<(u64, u64, u64)> {
    let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
    let path = b"/\0";
    let rc = unsafe { libc::statvfs(path.as_ptr() as *const libc::c_char, &mut vfs) };
    if rc != 0 || vfs.f_blocks == 0 {
        return None;
    }
    let frsize = vfs.f_frsize as u64;
    let total = (vfs.f_blocks as u64).saturating_mul(frsize);
    let avail = (vfs.f_bavail as u64).saturating_mul(frsize);
    let used = total.saturating_sub(avail);
    let pct = (used * 100 / total).min(100);
    let gb = 1_073_741_824u64;
    Some((pct, used / gb, total / gb))
}

fn read_load() -> Option<String> {
    let s = fs::read_to_string("/proc/loadavg").ok()?;
    s.split_whitespace().next().map(|t| t.to_string())
}

fn read_uptime() -> Option<String> {
    let s = fs::read_to_string("/proc/uptime").ok()?;
    let secs = s.split_whitespace().next()?.parse::<f64>().ok()? as u64;
    let days = secs / 86_400;
    let hrs = (secs % 86_400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        Some(format!("{days}d {hrs}h {mins:02}m"))
    } else {
        Some(format!("{hrs}h {mins:02}m"))
    }
}

fn read_top_mem(limit: usize) -> (Vec<Value>, String) {
    let mem_total_kb = fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("MemTotal:")?.split_whitespace().next()?.parse::<u64>().ok())
        })
        .unwrap_or(1)
        .max(1);

    let mut agg: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    if let Ok(rd) = fs::read_dir("/proc") {
        for ent in rd.flatten() {
            let fname = ent.file_name();
            let s = fname.to_string_lossy();
            if !s.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let p = ent.path();
            let Ok(statm) = fs::read_to_string(p.join("statm")) else {
                continue;
            };
            let pages: u64 = statm
                .split_whitespace()
                .nth(1)
                .and_then(|t| t.parse().ok())
                .unwrap_or(0);
            if pages == 0 {
                continue;
            }
            let Ok(comm) = fs::read_to_string(p.join("comm")) else {
                continue;
            };
            let name = comm.trim().to_string();
            if name.is_empty() {
                continue;
            }
            *agg.entry(name).or_insert(0) += pages * 4; // 4 KiB pages
        }
    }
    let mut rows: Vec<(String, f64)> = agg
        .into_iter()
        .map(|(n, kb)| (n, (kb as f64 * 100.0) / mem_total_kb as f64))
        .collect();
    rows.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    rows.truncate(limit);
    let summary = rows
        .iter()
        .map(|(n, p)| format!("{n} {p:.0}%"))
        .collect::<Vec<_>>()
        .join("  ·  ");
    let arr = rows
        .into_iter()
        .map(|(n, p)| json!({ "name": n, "pct": (p * 10.0).round() / 10.0 }))
        .collect();
    (arr, summary)
}

/// Lists installed applications from `.desktop` files (the `drun` source).
pub fn scan_drun_apps() -> Vec<Value> {
    use std::path::PathBuf;

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    let mut push_unique_dir = |p: PathBuf| {
        if !search_dirs.contains(&p) {
            search_dirs.push(p);
        }
    };

    if let Ok(xdg_home) = std::env::var("XDG_DATA_HOME") {
        if !xdg_home.is_empty() {
            push_unique_dir(PathBuf::from(xdg_home).join("applications"));
        }
    } else if let Some(home) = std::env::var_os("HOME") {
        push_unique_dir(PathBuf::from(home).join(".local/share/applications"));
    }

    if let Ok(xdg_dirs) = std::env::var("XDG_DATA_DIRS") {
        for d in xdg_dirs.split(':').filter(|s| !s.is_empty()) {
            push_unique_dir(PathBuf::from(d).join("applications"));
        }
    } else {
        push_unique_dir(PathBuf::from("/usr/local/share/applications"));
        push_unique_dir(PathBuf::from("/usr/share/applications"));
    }

    // Extra common app locations (Flatpak, Nix, Snap) if missing from XDG_DATA_DIRS
    if let Some(home) = std::env::var_os("HOME") {
        let h = PathBuf::from(home);
        push_unique_dir(h.join(".local/share/flatpak/exports/share/applications"));
        push_unique_dir(h.join(".nix-profile/share/applications"));
    }
    for extra in [
        "/var/lib/flatpak/exports/share/applications",
        "/var/lib/snapd/desktop/applications",
        "/nix/var/nix/profiles/default/share/applications",
    ] {
        push_unique_dir(PathBuf::from(extra));
    }

    let desktops: HashSet<String> = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    let lang_raw = std::env::var("LC_MESSAGES")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("LANG").ok())
        .unwrap_or_default();
    let lang_full = lang_raw.split(['.', '@']).next().unwrap_or("").to_string();
    let lang_short = lang_full.split('_').next().unwrap_or("").to_string();

    let path_dirs: Vec<PathBuf> = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();

    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut apps: Vec<(String, Value)> = Vec::new();

    for root in search_dirs {
        if !root.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        let mut visited_dirs = HashSet::new();
        collect_desktop_files(&root, &root, &mut visited_dirs, &mut files);
        files.sort_by(|a, b| a.0.cmp(&b.0));

        for (desktop_id, path) in files {
            if !seen_ids.insert(desktop_id) {
                continue;
            }
            if let Some(entry) =
                parse_desktop_entry(&path, &desktops, &lang_full, &lang_short, &path_dirs)
            {
                let name = entry
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                apps.push((name, entry));
            }
        }
    }

    apps.sort_by(|a, b| a.0.cmp(&b.0));
    apps.into_iter().map(|(_, v)| v).collect()
}

fn collect_desktop_files(
    root: &std::path::Path,
    dir: &std::path::Path,
    visited: &mut HashSet<std::path::PathBuf>,
    out: &mut Vec<(String, std::path::PathBuf)>,
) {
    let Ok(canon) = fs::canonicalize(dir) else {
        return;
    };
    if !visited.insert(canon) {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() {
            collect_desktop_files(root, &p, visited, out);
        } else if p.extension().is_some_and(|e| e == "desktop") {
            if let Ok(rel) = p.strip_prefix(root) {
                let id = rel.to_string_lossy().replace('/', "-");
                out.push((id, p));
            }
        }
    }
}

fn parse_desktop_entry(
    path: &std::path::Path,
    desktops: &HashSet<String>,
    lang_full: &str,
    lang_short: &str,
    path_dirs: &[std::path::PathBuf],
) -> Option<Value> {
    let content = fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut typ = String::new();
    let mut name = String::new();
    let mut name_loc_full = String::new();
    let mut name_loc_short = String::new();
    let mut generic = String::new();
    let mut comment = String::new();
    let mut keywords = String::new();
    let mut categories = String::new();
    let mut icon = String::new();
    let mut exec_raw = String::new();
    let mut try_exec = String::new();
    let mut work_dir = String::new();
    let mut no_display = false;
    let mut hidden = false;
    let mut terminal = false;
    let mut only_show_in: Vec<String> = Vec::new();
    let mut not_show_in: Vec<String> = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        match k {
            "Type" => typ = v.to_string(),
            "Name" => name = v.to_string(),
            "GenericName" if generic.is_empty() => generic = v.to_string(),
            "Comment" if comment.is_empty() => comment = v.to_string(),
            "Keywords" if keywords.is_empty() => keywords = v.replace(';', " "),
            "Categories" if categories.is_empty() => categories = v.replace(';', " "),
            "Icon" if icon.is_empty() => icon = v.to_string(),
            "Exec" if exec_raw.is_empty() => exec_raw = v.to_string(),
            "TryExec" if try_exec.is_empty() => try_exec = v.to_string(),
            "Path" if work_dir.is_empty() => work_dir = v.to_string(),
            "NoDisplay" => no_display = v.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = v.eq_ignore_ascii_case("true"),
            "Terminal" => terminal = v.eq_ignore_ascii_case("true"),
            "OnlyShowIn" => {
                only_show_in = v
                    .split(';')
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "NotShowIn" => {
                not_show_in = v
                    .split(';')
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            _ => {
                if !lang_full.is_empty() && k == format!("Name[{lang_full}]") {
                    name_loc_full = v.to_string();
                } else if !lang_short.is_empty() && k == format!("Name[{lang_short}]") {
                    name_loc_short = v.to_string();
                }
            }
        }
    }

    if (!typ.is_empty() && typ != "Application") || no_display || hidden || exec_raw.is_empty() {
        return None;
    }
    if !desktops.is_empty() {
        if !only_show_in.is_empty() && !only_show_in.iter().any(|d| desktops.contains(d)) {
            return None;
        }
        if !not_show_in.is_empty() && not_show_in.iter().any(|d| desktops.contains(d)) {
            return None;
        }
    }
    if !try_exec.is_empty() && !command_exists(&try_exec, path_dirs) {
        return None;
    }

    let final_name = if !name_loc_full.is_empty() {
        name_loc_full
    } else if !name_loc_short.is_empty() {
        name_loc_short
    } else {
        name
    };
    if final_name.is_empty() {
        return None;
    }

    let exec_cmd = clean_desktop_exec(&exec_raw);
    if exec_cmd.is_empty() {
        return None;
    }
    let desc = if !comment.is_empty() {
        comment
    } else if !generic.is_empty() {
        generic
    } else {
        categories.clone()
    };

    Some(json!({
        "name": final_name,
        "desc": desc,
        "keywords": keywords,
        "categories": categories,
        "icon": icon,
        "exec": exec_cmd,
        "path": work_dir,
        "term": terminal,
    }))
}

fn command_exists(bin: &str, path_dirs: &[std::path::PathBuf]) -> bool {
    let p = std::path::Path::new(bin);
    if p.is_absolute() {
        return p.is_file();
    }
    path_dirs.iter().any(|dir| dir.join(bin).is_file())
}

fn clean_desktop_exec(raw: &str) -> String {
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if ch.is_whitespace() && !in_quotes {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }

    let mut out: Vec<String> = Vec::new();
    for tok in tokens {
        if matches!(
            tok.as_str(),
            "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%i" | "%c" | "%k" | "%v" | "%m"
        ) {
            continue;
        }
        let cleaned = tok.replace("%%", "%");
        if cleaned.contains(' ') {
            let sq = cleaned.replace('\'', "'\\''");
            out.push(format!("'{sq}'"));
        } else {
            out.push(cleaned);
        }
    }
    out.join(" ")
}

pub fn format_bytes(b: f64) -> String {
    if b < 1024.0 {
        format!("{b:.0} B/s")
    } else if b < 1_048_576.0 {
        format!("{:.1} KB/s", b / 1024.0)
    } else if b < 1_073_741_824.0 {
        format!("{:.1} MB/s", b / 1_048_576.0)
    } else {
        format!("{:.1} GB/s", b / 1_073_741_824.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_only_registered_hooks() {
        let mut u = BuiltinUsage::default();
        u.register("cpu");
        u.register("mem_used_gb");
        u.register("time_sec");
        assert!(u.cpu);
        assert!(u.mem);
        assert!(u.clock_sec);
        assert!(!u.battery);
        assert!(!u.disk);
        assert!(!u.net);
    }
}
