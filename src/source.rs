//! Non-blocking async command source runner.
//! Spawns `sh -c <cmd>` with non-blocking stdout pipes inside the single-threaded `poll(2)` loop.
//! Every running child lives in its own process group and is killed + reaped on `Drop`.

use std::collections::HashSet;
use std::io;
use std::os::fd::RawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::state::State;
use crate::ui::SourceDef;

struct ActiveChild {
    pid: i32,
    fd: RawFd,
    buf: Vec<u8>,
    child: Child,
}

struct ManagedSource {
    def: SourceDef,
    active: Option<ActiveChild>,
    next_run: Option<Instant>,
}

pub struct SourceManager {
    sources: Vec<ManagedSource>,
}

impl SourceManager {
    /// Creates a lazy manager keeping only sources referenced by `used_roots`
    /// (plus any source whose name isn't matched if `used_roots` is empty).
    pub fn new(defs: &[SourceDef], used_roots: &HashSet<String>) -> Self {
        let mut sources = Vec::new();
        for def in defs {
            let root = def.name.split(['.', '[']).next().unwrap_or(&def.name);
            if !used_roots.is_empty() && !used_roots.contains(root) && !used_roots.contains(&def.name)
            {
                continue;
            }
            sources.push(ManagedSource {
                def: def.clone(),
                active: None,
                next_run: Some(Instant::now()), // run once immediately on open (non-blocking)
            });
        }
        Self { sources }
    }

    /// Registers any newly requested `command()` sources.
    pub fn sync_defs(&mut self, defs: &[SourceDef]) {
        for def in defs {
            if !self.sources.iter().any(|m| m.def.name == def.name) {
                self.sources.push(ManagedSource {
                    def: def.clone(),
                    active: None,
                    next_run: Some(Instant::now()),
                });
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Spawns any source whose scheduled time has arrived (never overlaps an in-flight run).
    pub fn spawn_due(&mut self, now: Instant) {
        for s in &mut self.sources {
            if s.active.is_some() {
                continue;
            }
            let Some(due) = s.next_run else {
                continue;
            };
            if now < due {
                continue;
            }
            s.next_run = s
                .def
                .every_ms
                .map(|ms| now + Duration::from_millis(ms.max(50)));
            match spawn_cmd(&s.def.cmd) {
                Ok(child) => s.active = Some(child),
                Err(e) => {
                    eprintln!("warn: source `{}` failed to spawn: {e}", s.def.name);
                }
            }
        }
    }

    /// Appends active stdout pipe fds for `poll(2)`.
    pub fn collect_fds(&self, out: &mut Vec<RawFd>) {
        for s in &self.sources {
            if let Some(a) = &s.active {
                out.push(a.fd);
            }
        }
    }

    /// Returns milliseconds until the next scheduled `every` tick, or `None` if idle.
    pub fn next_timeout_ms(&self, now: Instant) -> Option<i32> {
        let mut best: Option<Duration> = None;
        for s in &self.sources {
            if s.active.is_some() {
                continue;
            }
            if let Some(due) = s.next_run {
                let d = due.saturating_duration_since(now);
                best = Some(match best {
                    Some(cur) => cur.min(d),
                    None => d,
                });
            }
        }
        best.map(|d| d.as_millis().min(i32::MAX as u128) as i32)
    }

    /// Reads ready pipes; returns `true` if any source finished and updated `state`.
    pub fn drain_ready(&mut self, state: &mut State) -> bool {
        let mut updated = false;
        for s in &mut self.sources {
            let Some(active) = &mut s.active else {
                continue;
            };
            let mut finished = false;
            let mut tmp = [0u8; 4096];
            loop {
                let n = unsafe {
                    libc::read(
                        active.fd,
                        tmp.as_mut_ptr() as *mut libc::c_void,
                        tmp.len(),
                    )
                };
                if n > 0 {
                    // Cap buffer at 1 MiB so a runaway command cannot blow RSS.
                    let remain = (1024 * 1024usize).saturating_sub(active.buf.len());
                    let take = (n as usize).min(remain);
                    active.buf.extend_from_slice(&tmp[..take]);
                } else if n == 0 {
                    finished = true;
                    break;
                } else {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::WouldBlock {
                        break;
                    }
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    finished = true;
                    break;
                }
            }

            if finished {
                let mut done = s.active.take().unwrap();
                unsafe {
                    libc::close(done.fd);
                }
                let _ = done.child.wait();
                let raw = String::from_utf8_lossy(&done.buf);
                if let Some(val) = parse_output(&s.def.parse, s.def.path.as_deref(), &raw) {
                    state.set(s.def.name.clone(), val);
                    updated = true;
                }
            }
        }
        updated
    }
}

impl Drop for SourceManager {
    fn drop(&mut self) {
        let mut active_list = Vec::new();
        for s in &mut self.sources {
            if let Some(active) = s.active.take() {
                unsafe {
                    libc::close(active.fd);
                    // Kill the entire process group so subshells spawned by `sh -c` exit too.
                    libc::kill(-active.pid, libc::SIGTERM);
                }
                active_list.push(active);
            }
        }
        if active_list.is_empty() {
            return;
        }
        let deadline = Instant::now() + Duration::from_millis(50);
        loop {
            active_list.retain_mut(|a| !matches!(a.child.try_wait(), Ok(Some(_))));
            if active_list.is_empty() || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        for mut active in active_list {
            unsafe {
                libc::kill(-active.pid, libc::SIGKILL);
            }
            let _ = active.child.wait();
        }
    }
}

fn spawn_cmd(cmd: &str) -> io::Result<ActiveChild> {
    use std::os::fd::IntoRawFd;

    let mut child = Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;

    let pid = child.id() as i32;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing child stdout"))?;
    let fd = stdout.into_raw_fd();

    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
        let fd_flags = libc::fcntl(fd, libc::F_GETFD);
        if fd_flags >= 0 {
            libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
        }
    }

    Ok(ActiveChild {
        pid,
        fd,
        buf: Vec::new(),
        child,
    })
}

pub fn parse_output(mode: &str, json_path: Option<&str>, raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    match mode {
        "number" => {
            // Find the first numeric token (supports e.g. "42%", "temp: 54.5 C", "0.75").
            let num = extract_first_number(trimmed)?;
            if num.fract().abs() < 1e-9 && num >= i64::MIN as f64 && num <= i64::MAX as f64 {
                Some(Value::Number((num as i64).into()))
            } else {
                serde_json::Number::from_f64(num).map(Value::Number)
            }
        }
        "json" => {
            let val: Value = serde_json::from_str(trimmed).ok()?;
            if let Some(p) = json_path {
                let mut tmp = State::new();
                tmp.set("_r", val);
                let full = format!("_r.{p}");
                tmp.get_path(&full).cloned()
            } else {
                Some(val)
            }
        }
        "lines" => {
            let lines: Vec<Value> = raw
                .lines()
                .map(str::trim_end)
                .filter(|l| !l.is_empty())
                .map(|l| Value::String(l.to_string()))
                .collect();
            Some(Value::Array(lines))
        }
        _ => Some(Value::String(trimmed.to_string())),
    }
}

fn extract_first_number(s: &str) -> Option<f64> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let starts_num = c.is_ascii_digit()
            || (c == b'-' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit());
        if starts_num {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            if let Ok(n) = s[start..i].parse::<f64>() {
                return Some(n);
            }
        } else {
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_number_and_json_sources() {
        assert_eq!(
            parse_output("text", None, "  hello world \n"),
            Some(Value::String("hello world".into()))
        );
        assert_eq!(
            parse_output("number", None, "CPU: 47%"),
            Some(Value::Number(47.into()))
        );
        assert_eq!(
            parse_output("number", None, "Volume: 0.65\n"),
            Some(serde_json::json!(0.65))
        );
        assert_eq!(
            parse_output("json", Some("sys.host"), r#"{"sys":{"host":"box1"}}"#),
            Some(Value::String("box1".into()))
        );
    }

    #[test]
    fn spawns_reads_and_cleans_up_command() {
        let defs = vec![SourceDef {
            name: "greet".into(),
            cmd: "printf 'hi from sh'".into(),
            parse: "text".into(),
            every_ms: None,
            path: None,
        }];
        let mut used = HashSet::new();
        used.insert("greet".into());
        let mut mgr = SourceManager::new(&defs, &used);
        let mut st = State::new();
        mgr.spawn_due(Instant::now());

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if mgr.drain_ready(&mut st) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(st.interpolate("{greet}"), "hi from sh");
    }
}
