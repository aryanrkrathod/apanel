//! JSON state store with dot/index path lookup (`{a.b}`, `{items[0].name}`),
//! template interpolation, scoped component/loop bindings, and `when` expressions.

use serde_json::{Map, Value};

#[derive(Clone, Debug, Default)]
pub struct State {
    root: Map<String, Value>,
}

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn root_map(&self) -> &Map<String, Value> {
        &self.root
    }

    pub fn with_builtins() -> Self {
        let mut s = Self::new();
        s.refresh_clock();
        s
    }

    pub fn refresh_clock(&mut self) {
        let now = unsafe { libc::time(std::ptr::null_mut()) };
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe {
            libc::localtime_r(&now, &mut tm);
        }
        let hm = format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
        let hms = format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec);
        let date = format!(
            "{:04}-{:02}-{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday
        );
        const WDAYS: [&str; 7] = [
            "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
        ];
        const MONTHS: [&str; 12] = [
            "January", "February", "March", "April", "May", "June", "July", "August",
            "September", "October", "November", "December",
        ];
        let wd = WDAYS.get(tm.tm_wday as usize).copied().unwrap_or("");
        let mo = MONTHS.get(tm.tm_mon as usize).copied().unwrap_or("");
        let date_long = format!("{wd}, {} {mo} {}", tm.tm_mday, tm.tm_year + 1900);
        self.root.insert("time".into(), Value::String(hm));
        self.root.insert("time_sec".into(), Value::String(hms));
        self.root.insert("date".into(), Value::String(date));
        self.root.insert("weekday".into(), Value::String(wd.into()));
        self.root.insert("date_long".into(), Value::String(date_long));
    }

    pub fn set(&mut self, key: impl Into<String>, value: Value) {
        self.root.insert(key.into(), value);
    }

    pub fn set_var_kv(&mut self, kv: &str) -> Result<(), String> {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| format!("invalid --var `{kv}` (expected key=value)"))?;
        if k.is_empty() {
            return Err("variable name cannot be empty".into());
        }
        let val = parse_scalar(v);
        self.set(k.trim(), val);
        Ok(())
    }

    pub fn set_var_json_kv(&mut self, kv: &str) -> Result<(), String> {
        let (k, v) = kv
            .split_once('=')
            .ok_or_else(|| format!("invalid --var-json `{kv}` (expected key=<json>)"))?;
        if k.is_empty() {
            return Err("variable name cannot be empty".into());
        }
        let val: Value = serde_json::from_str(v)
            .map_err(|e| format!("invalid JSON for `--var-json {k}`: {e}"))?;
        self.set(k.trim(), val);
        Ok(())
    }

    pub fn merge_json(&mut self, val: Value) -> Result<(), String> {
        match val {
            Value::Object(map) => {
                for (k, v) in map {
                    self.root.insert(k, v);
                }
                Ok(())
            }
            arr @ Value::Array(_) => {
                self.root.insert("items".into(), arr);
                Ok(())
            }
            other => Err(format!(
                "expected JSON object (or array -> `items`), got {}",
                json_type(&other)
            )),
        }
    }

    /// Creates a child scope overlaying `bindings` on top of `self`.
    #[allow(dead_code)]
    pub fn scoped(&self, bindings: &Map<String, Value>) -> Self {
        let mut root = self.root.clone();
        for (k, v) in bindings {
            root.insert(k.clone(), v.clone());
        }
        Self { root }
    }

    /// Looks up a path like `cpu`, `sys.mem.used`, or `items[0].title`.
    pub fn get_path(&self, path: &str) -> Option<&Value> {
        let path = path.trim();
        if path.is_empty() {
            return None;
        }
        let mut cur: Option<&Value> = None;
        let mut rest = path;
        let mut first = true;

        while !rest.is_empty() {
            if let Some(after_dot) = rest.strip_prefix('.') {
                rest = after_dot;
                continue;
            }
            if let Some(after_br) = rest.strip_prefix('[') {
                let end = after_br.find(']')?;
                let idx: usize = after_br[..end].trim().parse().ok()?;
                cur = cur?.as_array()?.get(idx);
                rest = &after_br[end + 1..];
                continue;
            }
            let seg_end = rest.find(['.', '[']).unwrap_or(rest.len());
            let seg = &rest[..seg_end];
            rest = &rest[seg_end..];
            if first {
                first = false;
                cur = self.root.get(seg);
            } else {
                let v = cur?;
                cur = match v {
                    Value::Object(map) => map.get(seg),
                    Value::Array(arr) => seg.parse::<usize>().ok().and_then(|i| arr.get(i)),
                    _ => None,
                };
            }
        }
        cur
    }

    /// Replaces `{path}` placeholders; supports `{{` and `}}` literal braces.
    pub fn interpolate(&self, template: &str) -> String {
        if !template.contains('{') && !template.contains('}') {
            return template.to_string();
        }
        let mut out = String::with_capacity(template.len());
        let bytes = template.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'{' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => {
                    out.push('{');
                    i += 2;
                }
                b'}' if i + 1 < bytes.len() && bytes[i + 1] == b'}' => {
                    out.push('}');
                    i += 2;
                }
                b'{' => {
                    if let Some(rel_end) = template[i + 1..].find('}') {
                        let expr = &template[i + 1..i + 1 + rel_end];
                        if let Some(v) = self.get_path(expr) {
                            out.push_str(&format_value(v));
                        }
                        i += rel_end + 2;
                    } else {
                        out.push('{');
                        i += 1;
                    }
                }
                _ => {
                    let ch = template[i..].chars().next().unwrap();
                    out.push(ch);
                    i += ch.len_utf8();
                }
            }
        }
        out
    }
}

pub fn format_value(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                if (f.fract()).abs() < 1e-9 {
                    format!("{f:.0}")
                } else {
                    let s = format!("{f:.2}");
                    s.trim_end_matches('0').trim_end_matches('.').to_string()
                }
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => v.to_string(),
    }
}

pub fn value_to_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().trim_end_matches('%').trim().parse().ok(),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

pub fn is_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty() && s != "false" && s != "0",
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}

fn parse_scalar(s: &str) -> Value {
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

fn json_type(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn path_and_interpolation() {
        let mut s = State::new();
        s.merge_json(json!({
            "cpu": 42,
            "sys": { "host": "arch", "mem": 63.5 },
            "items": [{ "name": "alpha" }, { "name": "beta" }]
        }))
        .unwrap();

        assert_eq!(s.interpolate("CPU {cpu}% on {sys.host}"), "CPU 42% on arch");
        assert_eq!(s.interpolate("{items[1].name}"), "beta");
        assert_eq!(s.interpolate("{{literal}} {missing}"), "{literal} ");
    }
}
