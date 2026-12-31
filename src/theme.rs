//! Theme tokens, optional pywal loading, and `#rrggbb` / `name/alpha` color parser.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::ffi::Rgba;

#[derive(Clone, Debug)]
pub struct Theme {
    pub pywal: bool,
    pub colors: HashMap<String, u32>,
}

impl Default for Theme {
    fn default() -> Self {
        let mut colors = HashMap::new();
        colors.insert("bg".into(), 0x14161b);
        colors.insert("surface".into(), 0x1d2028);
        colors.insert("border".into(), 0x2a2f3a);
        colors.insert("fg".into(), 0xe6e6e6);
        colors.insert("muted".into(), 0x8a92a6);
        colors.insert("accent".into(), 0x7aa2f7);
        colors.insert("track".into(), 0x2c3240);
        colors.insert("ok".into(), 0x9ece6a);
        colors.insert("warn".into(), 0xe0af68);
        colors.insert("danger".into(), 0xf7768e);
        Self {
            pywal: false,
            colors,
        }
    }
}

impl Theme {
    pub fn load_pywal(&mut self) {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let path = PathBuf::from(home).join(".cache/wal/colors.json");
        let Ok(raw) = std::fs::read_to_string(path) else {
            return;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return;
        };
        if let Some(special) = val.get("special").and_then(|v| v.as_object()) {
            if let Some(rgb) = special
                .get("background")
                .and_then(|v| v.as_str())
                .and_then(parse_hex)
            {
                self.colors.insert("bg".into(), rgb.0);
            }
            if let Some(rgb) = special
                .get("foreground")
                .and_then(|v| v.as_str())
                .and_then(parse_hex)
            {
                self.colors.insert("fg".into(), rgb.0);
            }
        }
        if let Some(map) = val.get("colors").and_then(|v| v.as_object()) {
            for (k, v) in map {
                if let Some((rgb, _)) = v.as_str().and_then(parse_hex) {
                    self.colors.insert(k.clone(), rgb);
                }
            }
            if let Some(c4) = self.colors.get("color4").copied() {
                self.colors.insert("accent".into(), c4);
            }
        }
    }

    pub fn set_token(&mut self, name: &str, value: &str) -> Result<(), String> {
        let (rgb, _) = parse_hex(value)
            .ok_or_else(|| format!("invalid color `{value}` for theme token `{name}`"))?;
        self.colors.insert(name.to_string(), rgb);
        Ok(())
    }

    /// Parses `#rrggbb`, `#rrggbbaa`, `#rgb`, theme names (`accent`), pywal (`color4`),
    /// and optional opacity suffix (`accent/40` = 40% opacity).
    pub fn resolve(&self, spec: &str) -> Option<Rgba> {
        let spec = spec.trim();
        if spec.is_empty() {
            return None;
        }
        if spec == "transparent" || spec == "none" {
            return Some(Rgba::new(0.0, 0.0, 0.0, 0.0));
        }
        let (base, alpha_override) = match spec.split_once('/') {
            Some((b, a)) => {
                let pct: f64 = a.trim().parse().ok()?;
                (b.trim(), Some((pct / 100.0).clamp(0.0, 1.0)))
            }
            None => (spec, None),
        };
        let (rgb, base_alpha) = if let Some(pair) = parse_hex(base) {
            pair
        } else {
            let rgb = *self.colors.get(base)?;
            (rgb, 1.0)
        };
        Some(Rgba::hex(rgb, alpha_override.unwrap_or(base_alpha)))
    }
}

fn parse_hex(s: &str) -> Option<(u32, f64)> {
    let h = s.trim().strip_prefix('#')?;
    match h.len() {
        3 => {
            let r = u32::from_str_radix(&h[0..1], 16).ok()? * 17;
            let g = u32::from_str_radix(&h[1..2], 16).ok()? * 17;
            let b = u32::from_str_radix(&h[2..3], 16).ok()? * 17;
            Some(((r << 16) | (g << 8) | b, 1.0))
        }
        6 => {
            let rgb = u32::from_str_radix(h, 16).ok()?;
            Some((rgb, 1.0))
        }
        8 => {
            let rgba = u32::from_str_radix(h, 16).ok()?;
            let rgb = rgba >> 8;
            let a = (rgba & 0xff) as f64 / 255.0;
            Some((rgb, a))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_hex_tokens_and_opacity() {
        let t = Theme::default();
        let c = t.resolve("accent/50").unwrap();
        assert!((c.a - 0.5).abs() < 1e-6);
        let h = t.resolve("#ff008880").unwrap();
        assert!((h.r - 1.0).abs() < 1e-6);
        assert!(h.g.abs() < 1e-6);
        assert!((h.a - 128.0 / 255.0).abs() < 1e-4);
        assert!(t.resolve("#0f0").is_some());
        assert!(t.resolve("unknown_token").is_none());
    }
}
