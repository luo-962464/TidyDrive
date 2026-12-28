//! uBlock-style declarative community rule pack loader (`rulepack.json`).
//!
//! Keeps the core binary tiny & generic while letting users / open-source contributors extend
//! cache signatures declaratively with SHA-256 integrity checking and strict safety validation.

use std::fs;
use std::path::{Path, PathBuf};

use crate::native_cleanup;
use crate::sha256;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct RulePackEntry {
    pub id: String,
    pub name: String,
    pub env_base: String,   // "LOCALAPPDATA" | "APPDATA" | "USERPROFILE" | "ALL_DRIVES"
    pub rel_pattern: String, // supports `*` wildcard in single segment
    pub risk: String,        // always clamped to "L2" for external packs
    pub enabled: bool,
}

const STARTER_RULEPACK_JSON: &str = r#"{
  "schema_version": 1,
  "pack_name": "TidyDrive Universal Community Starter",
  "rules": [
    { "id": "electron_updaters", "name": "Electron *-updater caches", "env_base": "LOCALAPPDATA", "rel_pattern": "*-updater", "enabled": true },
    { "id": "named_updaters", "name": "Generic *Updater caches", "env_base": "LOCALAPPDATA", "rel_pattern": "*Updater", "enabled": true },
    { "id": "adobe_media_cache", "name": "Adobe Common Media Cache", "env_base": "APPDATA", "rel_pattern": "Adobe\\Common\\Media Cache Files", "enabled": true },
    { "id": "delivery_opt_root", "name": "DeliveryOptimization Cache", "env_base": "ALL_DRIVES", "rel_pattern": "DeliveryOptimization\\Cache", "enabled": true }
  ]
}
"#;

pub fn rulepack_file_path() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var("LOCALAPPDATA").ok()?).join("TidyDrive");
    let _ = fs::create_dir_all(&base);
    Some(base.join("rulepack.json"))
}

pub fn export_starter_rulepack() -> Result<PathBuf, String> {
    let fp = rulepack_file_path().ok_or("未找到 LOCALAPPDATA")?;
    crate::atomic_io::write_text_atomic(&fp, STARTER_RULEPACK_JSON)?;
    Ok(fp)
}

#[allow(dead_code)]
pub fn verify_rulepack_sha256(path: &Path, expected_hex: &str) -> Result<bool, String> {
    let actual = sha256::sha256_file(path)?;
    Ok(actual.eq_ignore_ascii_case(expected_hex.trim()))
}

fn json_str(obj: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let pos = obj.find(&needle)?;
    let bytes = obj.as_bytes();
    let mut i = pos + needle.len();
    while i < bytes.len() && (bytes[i] == b':' || bytes[i].is_ascii_whitespace()) { i += 1; }
    if i >= bytes.len() || bytes[i] != b'"' { return None; }
    i += 1;
    let mut out = String::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            let nxt = bytes[i + 1];
            match nxt {
                b'\\' => out.push('\\'),
                b'"' => out.push('"'),
                _ => out.push(nxt as char),
            }
            i += 2;
            continue;
        }
        if b == b'"' { break; }
        let ch = obj[i..].chars().next()?;
        out.push(ch);
        i += ch.len_utf8();
    }
    Some(out)
}

pub fn parse_rulepack_json(json: &str) -> Vec<RulePackEntry> {
    let mut out = Vec::new();
    let Some(arr_pos) = json.find("\"rules\"") else { return out; };
    let tail = &json[arr_pos..];
    let mut cur = 0usize;
    while let Some(rel_s) = tail[cur..].find('{') {
        let start = cur + rel_s;
        let Some(rel_e) = tail[start..].find('}') else { break; };
        let obj = &tail[start..=start + rel_e];
        cur = start + rel_e + 1;

        let Some(id) = json_str(obj, "id") else { continue; };
        let Some(rel_pattern) = json_str(obj, "rel_pattern") else { continue; };
        // Security invariant: disallow `..`, rooted paths, or empty wildcards in external packs.
        if rel_pattern.trim().is_empty()
            || rel_pattern.contains("..")
            || rel_pattern.trim() == "*"
            || rel_pattern.contains(':')
        {
            continue;
        }
        let env_base = json_str(obj, "env_base").unwrap_or_else(|| "LOCALAPPDATA".into()).to_uppercase();
        let name = json_str(obj, "name").unwrap_or_else(|| id.clone());
        let enabled = !obj.contains("\"enabled\": false") && !obj.contains("\"enabled\":false");
        out.push(RulePackEntry {
            id,
            name,
            env_base,
            rel_pattern,
            risk: "L2".into(), // External packs are ALWAYS clamped to L2 (never auto-checked!)
            enabled,
        });
    }
    out
}

pub fn load_active_rulepack() -> Vec<RulePackEntry> {
    let txt = rulepack_file_path()
        .and_then(|fp| fs::read_to_string(fp).ok())
        .unwrap_or_else(|| STARTER_RULEPACK_JSON.to_string());
    parse_rulepack_json(&txt).into_iter().filter(|r| r.enabled).collect()
}

#[allow(dead_code)]
pub fn import_rulepack_from_file(src: &Path) -> Result<usize, String> {
    let txt = fs::read_to_string(src).map_err(|e| format!("读取规则包失败: {e}"))?;
    import_rulepack_json_verified(&txt, None)
}

pub fn active_rulepack_summary() -> (usize, String, bool) {
    let custom = rulepack_file_path().and_then(|fp| fs::read_to_string(fp).ok());
    let is_custom = custom.is_some();
    let txt = custom.unwrap_or_else(|| STARTER_RULEPACK_JSON.to_string());
    let cnt = parse_rulepack_json(&txt).into_iter().filter(|r| r.enabled).count();
    let hex = sha256::sha256_hex(txt.as_bytes());
    (cnt, hex, is_custom)
}

pub fn import_rulepack_json_verified(txt: &str, expected_sha256: Option<&str>) -> Result<usize, String> {
    if let Some(want) = expected_sha256.map(str::trim).filter(|s| !s.is_empty()) {
        if want.len() != 64 || !want.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("SHA-256 校验值须为 64 位十六进制字符".into());
        }
        let actual = sha256::sha256_hex(txt.as_bytes());
        if !actual.eq_ignore_ascii_case(want) {
            return Err(format!("SHA-256 校验失败（实际 {}...）", &actual[..12]));
        }
    }
    let parsed = parse_rulepack_json(txt);
    if parsed.is_empty() {
        return Err("规则包为空或格式无效（需要 schema_version / rules[]）".into());
    }
    let dst = rulepack_file_path().ok_or("未找到 LOCALAPPDATA")?;
    crate::atomic_io::write_text_atomic(&dst, txt)?;
    Ok(parsed.len())
}

pub fn fetch_rulepack_from_https(url: &str, expected_sha256: &str) -> Result<usize, String> {
    let u = url.trim();
    if !u.to_lowercase().starts_with("https://") {
        return Err("安全限制：仅允许 https:// 订阅地址".into());
    }
    let sha = expected_sha256.trim();
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("在线订阅必须填写完整的 64 位 SHA-256 校验值以防篡改".into());
    }
    let body = crate::ai_client::http_get_https(u, 15, 512 * 1024)?;
    import_rulepack_json_verified(&body, Some(sha))
}

fn match_simple_glob(pattern: &str, name: &str) -> bool {
    let pl = pattern.to_lowercase();
    let nl = name.to_lowercase();
    if !pl.contains('*') { return nl == pl; }
    let parts: Vec<&str> = pl.split('*').collect();
    if parts.len() == 2 {
        return nl.starts_with(parts[0]) && nl.ends_with(parts[1]) && nl.len() >= parts[0].len() + parts[1].len();
    }
    let mut idx = 0usize;
    for part in parts {
        if part.is_empty() { continue; }
        match nl[idx..].find(part) {
            Some(off) => idx += off + part.len(),
            None => return false,
        }
    }
    true
}

fn expand_glob_rel(base: &Path, segs: &[&str], out: &mut Vec<PathBuf>) {
    if segs.is_empty() {
        if base.is_dir() { out.push(base.to_path_buf()); }
        return;
    }
    let head = segs[0];
    let rest = &segs[1..];
    if !head.contains('*') {
        let next = base.join(head);
        if next.is_dir() { expand_glob_rel(&next, rest, out); }
        return;
    }
    let Ok(rd) = fs::read_dir(base) else { return; };
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_dir() || native_cleanup::is_reparse_point_path(&p) { continue; }
        let nm = ent.file_name().to_string_lossy().into_owned();
        if match_simple_glob(head, &nm) {
            expand_glob_rel(&p, rest, out);
        }
    }
}

pub fn scan_rulepack_hits(allowed_drives: &[String], exclusions: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for rule in load_active_rulepack() {
        let segs: Vec<&str> = rule.rel_pattern.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
        let bases: Vec<PathBuf> = match rule.env_base.as_str() {
            "ALL_DRIVES" => crate::win_native::list_fixed_drives()
                .into_iter()
                .filter(|d| allowed_drives.is_empty() || allowed_drives.iter().any(|a| a.eq_ignore_ascii_case(d)))
                .map(|d| PathBuf::from(format!("{d}\\")))
                .collect(),
            env_k @ ("LOCALAPPDATA" | "APPDATA" | "USERPROFILE") => {
                std::env::var(env_k).ok().map(PathBuf::from).into_iter().collect()
            }
            _ => Vec::new(),
        };
        for b in bases {
            let mut hits = Vec::new();
            expand_glob_rel(&b, &segs, &mut hits);
            for h in hits {
                if !native_cleanup::hits_user_exclusions(&h, exclusions) && native_cleanup::is_safe_to_recycle(&h) {
                    out.push(h);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rulepack_clamps_to_l2_and_blocks_traversal() {
        let bad = r#"{"schema_version":1,"rules":[
            {"id":"evil","env_base":"LOCALAPPDATA","rel_pattern":"..\\..\\Windows","risk":"L1"},
            {"id":"ok","name":"Good","env_base":"LOCALAPPDATA","rel_pattern":"*-updater","risk":"L1"}
        ]}"#;
        let parsed = parse_rulepack_json(bad);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "ok");
        assert_eq!(parsed[0].risk, "L2", "external rule packs must always clamp to L2");
        assert!(match_simple_glob("*-updater", "obsidian-updater"));
        assert!(!match_simple_glob("*-updater", "obsidian"));
        assert!(!parse_rulepack_json(STARTER_RULEPACK_JSON).is_empty());
        assert!(fetch_rulepack_from_https("http://example.com/r.json", "0").is_err(), "non-https must be rejected");
        assert!(import_rulepack_json_verified(STARTER_RULEPACK_JSON, Some("0000000000000000000000000000000000000000000000000000000000000000")).is_err(), "bad sha256 must fail");
    }
}
