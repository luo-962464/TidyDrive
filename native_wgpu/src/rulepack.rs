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
        let ch = obj[i..].chars().next()?;
        i += ch.len_utf8();
        if ch == '\\' {
            let esc = obj[i..].chars().next()?;
            i += esc.len_utf8();
            match esc {
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex = obj.get(i..i + 4)?;
                    let cp = u32::from_str_radix(hex, 16).ok()?;
                    if let Some(c) = char::from_u32(cp) { out.push(c); }
                    i += 4;
                }
                other => out.push(other),
            }
            continue;
        }
        if ch == '"' { break; }
        out.push(ch);
    }
    Some(out)
}

fn json_bool(obj: &str, key: &str) -> Option<bool> {
    let needle = format!("\"{key}\"");
    let pos = obj.find(&needle)?;
    let rest = obj.get(pos + needle.len()..)?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    if rest.starts_with("true") { Some(true) }
    else if rest.starts_with("false") { Some(false) }
    else { None }
}

pub fn parse_rulepack_json(json: &str) -> Vec<RulePackEntry> {
    let mut out = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    let Some(arr_pos) = json.find("\"rules\"") else { return out; };
    let tail = &json[arr_pos..];
    let Some(arr_open) = tail.find('[') else { return out; };
    let arr = &tail[arr_open..];
    let mut cur = 0usize;
    let mut in_str = false;
    let mut esc = false;
    let mut depth_arr = 0usize;
    let mut obj_start: Option<usize> = None;
    let bytes = arr.as_bytes();
    while cur < bytes.len() {
        let b = bytes[cur];
        if in_str {
            if esc { esc = false; }
            else if b == b'\\' { esc = true; }
            else if b == b'"' { in_str = false; }
            cur += 1;
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'[' => depth_arr += 1,
            b']' => {
                depth_arr = depth_arr.saturating_sub(1);
                if depth_arr == 0 { break; }
            }
            b'{' if obj_start.is_none() => obj_start = Some(cur),
            b'}' => {
                if let Some(st) = obj_start.take() {
                    let obj = &arr[st..=cur];
                    if out.len() >= 128 { break; }
                    let Some(id) = json_str(obj, "id") else { cur += 1; continue; };
                    let Some(rel_pattern) = json_str(obj, "rel_pattern") else { cur += 1; continue; };
                    let rt = rel_pattern.trim();
                    if rt.is_empty()
                        || rt.len() > 220
                        || rt.contains("..")
                        || rt.contains(':')
                        || rt.starts_with(['\\', '/'])
                        || rt == "*"
                        || rt.contains("**")
                        || rt.split(['\\', '/']).any(|s| s == "." || s.trim().is_empty())
                        || rt.to_lowercase().contains("program files")
                        || rt.to_lowercase().contains("windows\\")
                    {
                        cur += 1;
                        continue;
                    }
                    let env_base = json_str(obj, "env_base").unwrap_or_else(|| "LOCALAPPDATA".into()).to_uppercase();
                    if !matches!(env_base.as_str(), "LOCALAPPDATA" | "APPDATA" | "USERPROFILE" | "ALL_DRIVES") {
                        cur += 1;
                        continue;
                    }
                    if !seen_ids.insert(id.to_lowercase()) {
                        cur += 1;
                        continue;
                    }
                    let name = json_str(obj, "name").unwrap_or_else(|| id.clone());
                    let enabled = json_bool(obj, "enabled").unwrap_or(true);
                    out.push(RulePackEntry {
                        id,
                        name,
                        env_base,
                        rel_pattern: rt.to_string(),
                        risk: "L2".into(), // External packs are ALWAYS clamped to L2 (never auto-checked!)
                        enabled,
                    });
                }
            }
            _ => {}
        }
        cur += 1;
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
    let len = fs::metadata(src).map(|m| m.len()).map_err(|e| format!("读取规则包失败: {e}"))?;
    if len > 512 * 1024 {
        return Err("规则包超过大小上限 (512 KB)".into());
    }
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
    Ok(parsed.iter().filter(|r| r.enabled).count())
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
    let first = parts[0];
    if !first.is_empty() && !nl.starts_with(first) {
        return false;
    }
    let last = parts[parts.len() - 1];
    if !last.is_empty() && !nl.ends_with(last) {
        return false;
    }
    let mut idx = first.len();
    let end_limit = nl.len().saturating_sub(last.len());
    for part in &parts[1..parts.len() - 1] {
        if part.is_empty() { continue; }
        match nl.get(idx..end_limit).and_then(|s| s.find(part)) {
            Some(off) => idx += off + part.len(),
            None => return false,
        }
    }
    true
}

fn expand_glob_rel(base: &Path, segs: &[&str], visited: &mut usize, out: &mut Vec<PathBuf>) {
    if *visited >= 2_500 || out.len() >= 120 {
        return;
    }
    if native_cleanup::is_reparse_point_path(base) {
        return;
    }
    if segs.is_empty() {
        if base.is_dir() { out.push(base.to_path_buf()); }
        return;
    }
    let head = segs[0];
    let rest = &segs[1..];
    if !head.contains('*') {
        let next = base.join(head);
        *visited += 1;
        if !native_cleanup::is_reparse_point_path(&next) && next.is_dir() {
            expand_glob_rel(&next, rest, visited, out);
        }
        return;
    }
    let Ok(rd) = fs::read_dir(base) else { return; };
    for ent in rd.flatten() {
        if *visited >= 2_500 || out.len() >= 120 { break; }
        *visited += 1;
        let p = ent.path();
        if native_cleanup::is_reparse_point_path(&p) || !p.is_dir() { continue; }
        let nm = ent.file_name().to_string_lossy().into_owned();
        if match_simple_glob(head, &nm) {
            expand_glob_rel(&p, rest, visited, out);
        }
    }
}

pub fn scan_rulepack_hits(allowed_drives: &[String], exclusions: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for rule in load_active_rulepack() {
        let segs: Vec<&str> = rule.rel_pattern.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
        if segs.len() > 8 { continue; }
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
            let mut visited = 0usize;
            expand_glob_rel(&b, &segs, &mut visited, &mut hits);
            for h in hits {
                if !native_cleanup::hits_user_exclusions(&h, exclusions)
                    && !native_cleanup::is_game_or_program_asset_blocked(&h)
                    && !native_cleanup::is_cloud_placeholder(&h)
                    && native_cleanup::is_safe_to_recycle(&h)
                {
                    let key = native_cleanup::normalize_win_path_strict(&h);
                    if seen.insert(key) {
                        out.push(h);
                    }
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

        // Regression: spaced `"enabled" : false` must be honored, multi-`*` must stay anchored, UTF-8 must not panic.
        let spaced = r#"{"schema_version":1,"rules":[
            {"id":"off","name":"中文测试","env_base":"LOCALAPPDATA","rel_pattern":"*-cache","enabled" : false},
            {"id":"on","name":"中文开启","env_base":"LOCALAPPDATA","rel_pattern":"*-cache"}
        ]}"#;
        let p2 = parse_rulepack_json(spaced);
        assert_eq!(p2.len(), 2);
        assert!(!p2[0].enabled, "spaced 'enabled' : false must parse as false");
        assert!(p2[1].enabled);
        assert_eq!(p2.iter().filter(|r| r.enabled).count(), 1);
        assert!(match_simple_glob("a*b*c", "axxxbyyyc"));
        assert!(!match_simple_glob("a*b*c", "zaaaabbbbc"));
        assert!(!match_simple_glob("a*b*c", "axxxbyyycz"));
    }
}
