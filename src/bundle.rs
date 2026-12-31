//! Standalone binary packer & loader for precompiled QuickJS JSX bytecode bundles.
//!
//! Appends a self-describing payload trailer (`APNLBC01`) to a copy of the `apanel`
//! native executable so compiled applets start directly from QuickJS binary bytecode
//! with zero `.tsx` parsing or JS source compilation at launch.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::runtime::{compile_js_bytecode, JSX_SHIM_JS};
use crate::tsx;

const MAGIC: &[u8; 8] = b"APNLBC01";

#[derive(Clone, Debug)]
pub struct EmbeddedBundle {
    pub shim_bc: Vec<u8>,
    pub entries: Vec<(String, Vec<u8>)>,
}

impl EmbeddedBundle {
    pub fn default_entry(&self) -> Option<(&str, &[u8])> {
        self.entries.first().map(|(n, b)| (n.as_str(), b.as_slice()))
    }

    pub fn find(&self, target: &str) -> Option<&[u8]> {
        let norm = Path::new(target)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(target);
        self.entries
            .iter()
            .find(|(n, _)| n == target || n == norm)
            .map(|(_, b)| b.as_slice())
    }
}

static SELF_BUNDLE: OnceLock<Option<EmbeddedBundle>> = OnceLock::new();

pub fn self_bundle() -> Option<&'static EmbeddedBundle> {
    SELF_BUNDLE.get_or_init(load_self_bundle).as_ref()
}

fn find_trailer_range(file: &mut fs::File) -> Option<(u64, u64)> {
    let total = file.metadata().ok()?.len();
    if total < 16 {
        return None;
    }
    file.seek(SeekFrom::End(-16)).ok()?;
    let mut tail = [0u8; 16];
    file.read_exact(&mut tail).ok()?;
    if &tail[8..16] != MAGIC {
        return None;
    }
    let payload_len = u64::from_le_bytes(tail[0..8].try_into().ok()?);
    if payload_len == 0 || payload_len + 16 > total {
        return None;
    }
    let payload_start = total - 16 - payload_len;
    Some((payload_start, payload_len))
}

fn load_self_bundle() -> Option<EmbeddedBundle> {
    let exe = std::env::current_exe().ok()?;
    let mut file = fs::File::open(exe).ok()?;
    let (payload_start, payload_len) = find_trailer_range(&mut file)?;
    file.seek(SeekFrom::Start(payload_start)).ok()?;
    let mut buf = vec![0u8; payload_len as usize];
    file.read_exact(&mut buf).ok()?;
    decode_payload(&buf)
}

fn read_u32(cur: &mut &[u8]) -> Option<u32> {
    if cur.len() < 4 {
        return None;
    }
    let v = u32::from_le_bytes(cur[..4].try_into().ok()?);
    *cur = &cur[4..];
    Some(v)
}

fn read_u64(cur: &mut &[u8]) -> Option<u64> {
    if cur.len() < 8 {
        return None;
    }
    let v = u64::from_le_bytes(cur[..8].try_into().ok()?);
    *cur = &cur[8..];
    Some(v)
}

fn read_bytes<'a>(cur: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
    if cur.len() < len {
        return None;
    }
    let out = &cur[..len];
    *cur = &cur[len..];
    Some(out)
}

fn encode_payload(shim_bc: &[u8], entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(shim_bc.len() as u64).to_le_bytes());
    out.extend_from_slice(shim_bc);
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for (name, bc) in entries {
        let nb = name.as_bytes();
        out.extend_from_slice(&(nb.len() as u32).to_le_bytes());
        out.extend_from_slice(nb);
        out.extend_from_slice(&(bc.len() as u64).to_le_bytes());
        out.extend_from_slice(bc);
    }
    out
}

fn decode_payload(raw: &[u8]) -> Option<EmbeddedBundle> {
    let mut cur = raw;
    let shim_len = read_u64(&mut cur)? as usize;
    let shim_bc = read_bytes(&mut cur, shim_len)?.to_vec();
    let count = read_u32(&mut cur)? as usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let name_len = read_u32(&mut cur)? as usize;
        let name = std::str::from_utf8(read_bytes(&mut cur, name_len)?).ok()?.to_string();
        let bc_len = read_u64(&mut cur)? as usize;
        let bc = read_bytes(&mut cur, bc_len)?.to_vec();
        entries.push((name, bc));
    }
    Some(EmbeddedBundle { shim_bc, entries })
}

fn scan_open_targets(js: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let bytes = js.as_bytes();
    let mut i = 0;
    while i + 6 < bytes.len() {
        if &bytes[i..i + 4] == b"open" {
            let prev_ok = i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_');
            if prev_ok {
                let mut j = i + 4;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                        let q = bytes[j];
                        j += 1;
                        let start = j;
                        while j < bytes.len() && bytes[j] != q && bytes[j] != b'\n' {
                            j += 1;
                        }
                        if j < bytes.len() && bytes[j] == q {
                            let val = &js[start..j];
                            if !val.is_empty() && !val.starts_with(':') {
                                targets.push(val.to_string());
                            }
                        }
                    }
                }
            }
        }
        i += 1;
    }
    targets
}

fn resolve_sibling(dir: &Path, target: &str) -> Option<PathBuf> {
    for ext in ["tsx", "jsx", "ts", "js"] {
        let p = dir.join(format!("{target}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    let direct = dir.join(target);
    if direct.is_file()
        && matches!(
            direct.extension().and_then(|e| e.to_str()),
            Some("tsx" | "jsx" | "ts" | "js")
        )
    {
        return Some(direct);
    }
    None
}

/// Compiles the layouts to bytecode and appends them to a copy of apanel.
pub fn build_executable(
    entry: &Path,
    extras: &[PathBuf],
    out_path: &Path,
) -> Result<(u64, Vec<String>), String> {
    let entry_abs = fs::canonicalize(entry)
        .map_err(|e| format!("cannot open `{}`: {e}", entry.display()))?;
    let entry_dir = entry_abs
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));

    let shim_bc = compile_js_bytecode("<jsx_shim>", JSX_SHIM_JS)?;

    let mut queue: Vec<PathBuf> = vec![entry_abs.clone()];
    for p in extras {
        let abs = fs::canonicalize(p)
            .map_err(|e| format!("cannot open `{}`: {e}", p.display()))?;
        queue.push(abs);
    }

    let mut seen = HashSet::new();
    let mut entries = Vec::new();
    let mut idx = 0usize;
    while idx < queue.len() {
        let path = queue[idx].clone();
        idx += 1;
        if !seen.insert(path.clone()) {
            continue;
        }
        let module = tsx::load_module(&path)?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("app")
            .to_string();

        for target in scan_open_targets(&module.code) {
            if let Some(sib) = resolve_sibling(&entry_dir, &target) {
                if let Ok(abs) = fs::canonicalize(&sib) {
                    if !seen.contains(&abs) {
                        queue.push(abs);
                    }
                }
            }
        }

        let bc = compile_js_bytecode(&module.file, &module.code)?;
        entries.push((stem, bc));
    }

    let exe = std::env::current_exe()
        .map_err(|e| format!("failed to locate current apanel executable: {e}"))?;
    let mut exe_file = fs::File::open(&exe)
        .map_err(|e| format!("failed to open `{}`: {e}", exe.display()))?;
    let base_len = match find_trailer_range(&mut exe_file) {
        Some((start, _)) => start,
        None => exe_file
            .metadata()
            .map_err(|e| format!("failed to stat `{}`: {e}", exe.display()))?
            .len(),
    };
    exe_file
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("seek failed: {e}"))?;
    let mut base_bytes = vec![0u8; base_len as usize];
    exe_file
        .read_exact(&mut base_bytes)
        .map_err(|e| format!("read failed: {e}"))?;

    let payload = encode_payload(&shim_bc, &entries);
    let payload_len = payload.len() as u64;

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed creating output directory: {e}"))?;
        }
    }
    let tmp_path = out_path.with_extension("tmp");
    {
        let mut out = fs::File::create(&tmp_path)
            .map_err(|e| format!("failed creating `{}`: {e}", out_path.display()))?;
        out.write_all(&base_bytes)
            .and_then(|_| out.write_all(&payload))
            .and_then(|_| out.write_all(&payload_len.to_le_bytes()))
            .and_then(|_| out.write_all(MAGIC))
            .map_err(|e| format!("failed writing `{}`: {e}", out_path.display()))?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755));
    }

    fs::rename(&tmp_path, out_path)
        .map_err(|e| format!("failed moving binary to `{}`: {e}", out_path.display()))?;

    let final_size = base_len + payload_len + 16;
    let names = entries.into_iter().map(|(n, _)| n).collect();
    Ok((final_size, names))
}
