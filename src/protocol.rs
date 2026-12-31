//! 7-message JSON-lines protocol for `apanel run <script>`.
//! Script -> apanel: `layout`, `set`, `close`
//! apanel -> script: `click`, `change`, `select`, `key`

use std::io::{self, Write};
use std::os::fd::{IntoRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum ScriptCmd {
    LayoutFile {
        file: String,
        window: Option<String>,
    },
    LayoutSource {
        src: String,
        window: Option<String>,
    },
    SetVar {
        var: String,
        value: Value,
    },
    SetBatch(serde_json::Map<String, Value>),
    Close {
        result: Option<Value>,
    },
}

pub enum ScriptEvent<'a> {
    Click { id: &'a str },
    Change { id: &'a str, value: &'a Value },
    Select { id: &'a str, value: &'a Value },
    Key { key: &'a str },
}

pub struct ScriptBridge {
    pid: i32,
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_fd: RawFd,
    buf: Vec<u8>,
    pub script_dir: Option<PathBuf>,
}

impl ScriptBridge {
    pub fn spawn(cmd: &str, args: &[String]) -> io::Result<Self> {
        let mut proc_cmd = if args.is_empty() && cmd.contains([' ', '\t', '|', ';', '&']) {
            let mut c = Command::new("sh");
            c.arg("-c").arg(cmd);
            c
        } else {
            let mut c = Command::new(cmd);
            c.args(args);
            c
        };

        let script_dir = std::path::Path::new(cmd)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(PathBuf::from);

        let mut child = proc_cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0)
            .spawn()?;

        let pid = child.id() as i32;
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing script stdout"))?;
        let stdout_fd = stdout.into_raw_fd();

        unsafe {
            let flags = libc::fcntl(stdout_fd, libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(stdout_fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
            let fd_flags = libc::fcntl(stdout_fd, libc::F_GETFD);
            if fd_flags >= 0 {
                libc::fcntl(stdout_fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
            }
        }

        Ok(Self {
            pid,
            child,
            stdin,
            stdout_fd,
            buf: Vec::new(),
            script_dir,
        })
    }

    pub fn stdout_fd(&self) -> RawFd {
        self.stdout_fd
    }

    /// Sends one JSON-lines event to the script's stdin. Returns `false` if pipe closed.
    pub fn send_event(&mut self, ev: ScriptEvent<'_>) -> bool {
        let Some(stdin) = &mut self.stdin else {
            return false;
        };
        let obj = match ev {
            ScriptEvent::Click { id } => json!({ "ev": "click", "id": id }),
            ScriptEvent::Change { id, value } => {
                json!({ "ev": "change", "id": id, "value": value })
            }
            ScriptEvent::Select { id, value } => {
                json!({ "ev": "select", "id": id, "value": value })
            }
            ScriptEvent::Key { key } => json!({ "ev": "key", "key": key }),
        };
        let line = format!("{obj}\n");
        if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
            self.stdin = None;
            return false;
        }
        true
    }

    /// Drains non-blocking stdout and returns `(parsed_commands, eof)`.
    pub fn drain_commands(&mut self) -> (Vec<ScriptCmd>, bool) {
        let mut eof = false;
        let mut tmp = [0u8; 4096];
        loop {
            let n = unsafe {
                libc::read(
                    self.stdout_fd,
                    tmp.as_mut_ptr() as *mut libc::c_void,
                    tmp.len(),
                )
            };
            if n > 0 {
                let remain = (2 * 1024 * 1024usize).saturating_sub(self.buf.len());
                let take = (n as usize).min(remain);
                self.buf.extend_from_slice(&tmp[..take]);
            } else if n == 0 {
                eof = true;
                break;
            } else {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                eof = true;
                break;
            }
        }

        let mut cmds = Vec::new();
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match parse_command_line(trimmed) {
                Ok(cmd) => cmds.push(cmd),
                Err(e) => eprintln!("warn: script protocol: {e}"),
            }
        }
        if eof && !self.buf.is_empty() {
            let line = String::from_utf8_lossy(&self.buf).trim().to_string();
            self.buf.clear();
            if !line.is_empty() {
                if let Ok(cmd) = parse_command_line(&line) {
                    cmds.push(cmd);
                }
            }
        }
        (cmds, eof)
    }
}

impl Drop for ScriptBridge {
    fn drop(&mut self) {
        self.stdin = None;
        unsafe {
            libc::close(self.stdout_fd);
            libc::kill(-self.pid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(80);
        let mut exited = false;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        if !exited {
            unsafe {
                libc::kill(-self.pid, libc::SIGKILL);
            }
            let _ = self.child.wait();
        }
    }
}

pub fn parse_command_line(line: &str) -> Result<ScriptCmd, String> {
    let val: Value = serde_json::from_str(line).map_err(|e| format!("invalid JSON: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "protocol message must be a JSON object".to_string())?;
    let op = obj
        .get("op")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing string field `op`".to_string())?;

    match op {
        "layout" => {
            let window = obj
                .get("window")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            if let Some(file) = obj.get("file").and_then(|v| v.as_str()) {
                Ok(ScriptCmd::LayoutFile {
                    file: file.to_string(),
                    window,
                })
            } else if let Some(src) = obj
                .get("tsx")
                .or_else(|| obj.get("jsx"))
                .or_else(|| obj.get("kdl"))
                .and_then(|v| v.as_str())
            {
                Ok(ScriptCmd::LayoutSource {
                    src: src.to_string(),
                    window,
                })
            } else {
                Err("`layout` requires `file` or `tsx`".into())
            }
        }
        "set" => {
            if let Some(vars) = obj.get("vars").and_then(|v| v.as_object()) {
                return Ok(ScriptCmd::SetBatch(vars.clone()));
            }
            let var = obj
                .get("var")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "`set` requires `var` (or `vars`)".to_string())?;
            let value = obj.get("value").cloned().unwrap_or(Value::Null);
            Ok(ScriptCmd::SetVar {
                var: var.to_string(),
                value,
            })
        }
        "close" => Ok(ScriptCmd::Close {
            result: obj.get("result").cloned(),
        }),
        other => Err(format!("unknown protocol op `{other}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_script_to_apanel_messages() {
        assert_eq!(
            parse_command_line(r#"{"op":"layout","file":"power.kdl"}"#).unwrap(),
            ScriptCmd::LayoutFile {
                file: "power.kdl".into(),
                window: None
            }
        );
        assert_eq!(
            parse_command_line(r#"{"op":"layout","tsx":"export default function App(){ return <popup><text>hi</text></popup> }"}"#).unwrap(),
            ScriptCmd::LayoutSource {
                src: "export default function App(){ return <popup><text>hi</text></popup> }".into(),
                window: None
            }
        );
        assert_eq!(
            parse_command_line(r#"{"op":"set","var":"cpu","value":77}"#).unwrap(),
            ScriptCmd::SetVar {
                var: "cpu".into(),
                value: json!(77)
            }
        );
        assert_eq!(
            parse_command_line(r#"{"op":"close","result":"off"}"#).unwrap(),
            ScriptCmd::Close {
                result: Some(json!("off"))
            }
        );
    }
}
