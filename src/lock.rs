//! Lock-file based instance guard for `apanel open` and `apanel toggle`.
//! No daemon, no socket: each active window writes its PID and identity metadata
//! under `$XDG_RUNTIME_DIR/apanel/<key>.lock`.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct LockGuard {
    path: PathBuf,
    pid: u32,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        if read_meta(&self.path).is_some_and(|m| m.pid == self.pid) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[derive(Clone, Debug, Default)]
struct LockMeta {
    pid: u32,
    window: String,
    canonical: String,
    stem: String,
}

fn lock_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("apanel");
        }
    }
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/apanel-{uid}"))
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn lock_path(name: &str) -> PathBuf {
    lock_dir().join(format!("{}.lock", sanitize(name)))
}

fn read_meta(path: &Path) -> Option<LockMeta> {
    let mut s = String::new();
    fs::File::open(path).ok()?.read_to_string(&mut s).ok()?;
    let mut lines = s.lines();
    let pid = lines.next()?.trim().parse::<u32>().ok()?;
    let mut meta = LockMeta {
        pid,
        ..Default::default()
    };
    for line in lines {
        if let Some(v) = line.strip_prefix("window=") {
            meta.window = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("path=") {
            meta.canonical = v.trim().to_string();
        } else if let Some(v) = line.strip_prefix("stem=") {
            meta.stem = v.trim().to_string();
        }
    }
    Some(meta)
}

fn is_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn terminate_pid(pid: u32, path: &Path) -> bool {
    if !is_alive(pid) {
        let _ = fs::remove_file(path);
        return false;
    }
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_millis(750);
    while Instant::now() < deadline {
        if !is_alive(pid) {
            let _ = fs::remove_file(path);
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
    let _ = fs::remove_file(path);
    true
}

/// Closes an existing instance matching `name` (or matching any of `aliases` against
/// recorded `window`, `canonical`, or `stem` metadata across active lock files).
/// If `name` is empty and no aliases match, closes the most recent live lock file if one exists.
pub fn close_existing_matching(name: &str, aliases: &[&str]) -> io::Result<bool> {
    if !name.is_empty() {
        let path = lock_path(name);
        if let Some(meta) = read_meta(&path) {
            if terminate_pid(meta.pid, &path) {
                return Ok(true);
            }
        }
    }

    let dir = lock_dir();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Ok(false);
    };

    let want: Vec<String> = aliases
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();

    let mut fallback: Option<(u32, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        let Some(meta) = read_meta(&path) else {
            let _ = fs::remove_file(&path);
            continue;
        };
        if !is_alive(meta.pid) {
            let _ = fs::remove_file(&path);
            continue;
        }
        let matched = want.iter().any(|w| {
            (!meta.canonical.is_empty() && meta.canonical == *w)
                || (!meta.window.is_empty() && meta.window == *w)
                || (!meta.stem.is_empty() && meta.stem == *w)
        });
        if matched {
            if terminate_pid(meta.pid, &path) {
                return Ok(true);
            }
        } else if name.is_empty() && want.is_empty() && fallback.is_none() {
            fallback = Some((meta.pid, path));
        }
    }

    if let Some((pid, path)) = fallback {
        if terminate_pid(pid, &path) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Terminates a running instance called `name`, if there is one.
#[allow(dead_code)]
pub fn close_existing(name: &str) -> io::Result<bool> {
    close_existing_matching(name, &[name])
}

/// Acquires the lock file for `name` and records metadata so `toggle` works regardless of
/// whether the caller uses a relative path, absolute path, window name, or bundled binary.
pub fn acquire_with_meta(
    name: &str,
    window: &str,
    canonical: &str,
    stem: &str,
) -> io::Result<LockGuard> {
    let dir = lock_dir();
    fs::create_dir_all(&dir)?;
    let path = lock_path(name);
    let pid = std::process::id();

    for _ in 0..2 {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut f) => {
                writeln!(f, "{pid}")?;
                writeln!(f, "window={window}")?;
                writeln!(f, "path={canonical}")?;
                writeln!(f, "stem={stem}")?;
                return Ok(LockGuard { path, pid });
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if let Some(other) = read_meta(&path) {
                    if is_alive(other.pid) {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            format!("window `{name}` is already open (pid {})", other.pid),
                        ));
                    }
                }
                let _ = fs::remove_file(&path);
            }
            Err(e) => return Err(e),
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("could not acquire lock for `{name}`"),
    ))
}

pub fn acquire(name: &str) -> io::Result<LockGuard> {
    acquire_with_meta(name, name, "", "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_meta_roundtrip_and_canonical_matching() {
        let name = format!("unit_test_lock_{}", std::process::id());
        let path = lock_path(&name);
        let _ = fs::remove_file(&path);
        let guard = acquire_with_meta(
            &name,
            "control_centre",
            "/tmp/examples/control_centre.tsx",
            "control_centre",
        )
        .unwrap();
        let meta = read_meta(&guard.path).unwrap();
        assert_eq!(meta.pid, std::process::id());
        assert_eq!(meta.window, "control_centre");
        assert_eq!(meta.canonical, "/tmp/examples/control_centre.tsx");
        assert_eq!(meta.stem, "control_centre");
        drop(guard);
        assert!(!path.exists());
    }
}
