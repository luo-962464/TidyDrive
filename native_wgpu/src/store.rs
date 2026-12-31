//! Pure-Rust persistent settings, protection exclusions, custom cleanup rules, custom migration
//! presets, and fast TSV multi-drive local search index (`%LOCALAPPDATA%\TidyDrive`).

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::atomic_io;
use crate::engine::{self, AppFootprint, BreakdownItem, CacheEntry, DriveBreakdown, SegmentData};
use crate::native_cleanup;
use crate::win_native::{self, VolumeStats};

#[derive(Debug, Clone)]
pub struct AppSettings {
    pub schema_version: u32,
    pub theme: String, // "light" | "dark"
    pub lang: String,  // "zh-CN" | "en"
    pub default_drive: String,
    pub low_space_gb: u64,
    pub large_min_mb: u64,
    pub dup_min_mb: u64,
    pub preferred_mig: String,
    pub bento_hide_names: bool,
    pub allowed_drives: Vec<String>,
    pub disclaimer_accepted: bool,
    pub rule_preview_timeout_sec: u32,
    pub rule_preview_max_entries: usize,
    pub dry_run: bool,
    pub low_space_alert: bool,
    pub weekly_reminder: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: 2,
            theme: "light".into(),
            lang: "zh-CN".into(),
            default_drive: "C:".into(),
            low_space_gb: 20,
            large_min_mb: 100,
            dup_min_mb: 20,
            preferred_mig: String::new(),
            bento_hide_names: false,
            allowed_drives: Vec::new(),
            disclaimer_accepted: false,
            rule_preview_timeout_sec: 8,
            rule_preview_max_entries: 15_000,
            dry_run: false,
            low_space_alert: false,
            weekly_reminder: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CustomRule {
    pub name: String,
    pub path: String,
    pub risk: String,   // "L1" | "L2"
    pub action: String, // "clean_children" | "clean_file"
    pub reason: String,
    pub min_age_days: f64,
}

#[derive(Debug, Clone)]
pub struct CustomMigPreset {
    pub id: String,
    pub name: String,
    pub path: String,
    pub hint: String,
}

#[derive(Debug, Clone)]
pub struct IndexedEntry {
    pub drive: String,
    pub size_bytes: u64,
    pub category: String,
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub mtime_secs: u64,
}

#[derive(Debug, Clone)]
pub struct IndexSummary {
    pub total_entries: usize,
    pub built_at_secs: u64,
    pub drives: Vec<String>,
    pub elapsed_ms: f64,
    pub usn_cursors: Vec<(String, u64, i64)>,
}

fn store_dir() -> Option<PathBuf> {
    if cfg!(test) {
        let p = std::env::temp_dir().join("tidydrive_store_test");
        let _ = fs::create_dir_all(&p);
        return Some(p);
    }
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("TidyDrive");
    let _ = fs::create_dir_all(&dir);
    Some(dir)
}

fn clean_field(s: &str) -> String {
    s.replace(['\t', '\r', '\n'], " ").trim().to_string()
}

// ─── 1. Persistent Settings ───

pub fn load_settings() -> AppSettings {
    let mut cfg = AppSettings::default();
    if cfg!(test) { return cfg; }
    let Some(fp) = store_dir().map(|d| d.join("native_settings.tsv")) else { return cfg; };
    let Ok(txt) = fs::read_to_string(&fp) else { return cfg; };
    let mut valid_lines = 0usize;
    let mut non_empty = 0usize;
    for line in txt.lines() {
        if line.trim().is_empty() { continue; }
        non_empty += 1;
        let Some((k, v)) = line.split_once('\t') else { continue; };
        valid_lines += 1;
        match k {
            "schema_version" => cfg.schema_version = v.parse().unwrap_or(2),
            "theme" if matches!(v, "light" | "dark") => cfg.theme = v.to_string(),
            "lang" if matches!(v, "zh-CN" | "en") => cfg.lang = v.to_string(),
            "default_drive" if !v.is_empty() => cfg.default_drive = v.to_string(),
            "low_space_gb" => cfg.low_space_gb = v.parse().unwrap_or(20).clamp(1, 500),
            "large_min_mb" => cfg.large_min_mb = v.parse().unwrap_or(100).clamp(1, 10240),
            "dup_min_mb" => cfg.dup_min_mb = v.parse().unwrap_or(20).clamp(1, 10240),
            "preferred_mig" => cfg.preferred_mig = v.to_string(),
            "bento_hide_names" => cfg.bento_hide_names = v == "1",
            "allowed_drives" => {
                cfg.allowed_drives = v.split(',').map(|s| s.trim().to_uppercase()).filter(|s| s.len() >= 2).collect();
            }
            "disclaimer_accepted" => cfg.disclaimer_accepted = v == "1",
            "rule_preview_timeout_sec" => cfg.rule_preview_timeout_sec = v.parse().unwrap_or(8).clamp(2, 60),
            "rule_preview_max_entries" => cfg.rule_preview_max_entries = v.parse().unwrap_or(15_000).clamp(500, 100_000),
            "dry_run" => cfg.dry_run = v == "1",
            "low_space_alert" => cfg.low_space_alert = v == "1",
            "weekly_reminder" => cfg.weekly_reminder = v == "1",
            _ => {}
        }
    }
    if non_empty > 0 && valid_lines == 0 {
        let _ = atomic_io::backup_corrupt_file(&fp);
    }
    cfg
}

pub fn save_settings(cfg: &AppSettings) -> Result<(), String> {
    if cfg!(test) { return Ok(()); }
    let fp = store_dir().ok_or("未找到 LOCALAPPDATA")?.join("native_settings.tsv");
    let ad = cfg.allowed_drives.join(",");
    let txt = format!(
        "schema_version\t{}\ntheme\t{}\nlang\t{}\ndefault_drive\t{}\nlow_space_gb\t{}\nlarge_min_mb\t{}\ndup_min_mb\t{}\npreferred_mig\t{}\nbento_hide_names\t{}\nallowed_drives\t{}\ndisclaimer_accepted\t{}\nrule_preview_timeout_sec\t{}\nrule_preview_max_entries\t{}\ndry_run\t{}\nlow_space_alert\t{}\nweekly_reminder\t{}\n",
        cfg.schema_version,
        clean_field(&cfg.theme),
        clean_field(&cfg.lang),
        clean_field(&cfg.default_drive),
        cfg.low_space_gb,
        cfg.large_min_mb,
        cfg.dup_min_mb,
        clean_field(&cfg.preferred_mig),
        if cfg.bento_hide_names { "1" } else { "0" },
        clean_field(&ad),
        if cfg.disclaimer_accepted { "1" } else { "0" },
        cfg.rule_preview_timeout_sec.clamp(2, 60),
        cfg.rule_preview_max_entries.clamp(500, 100_000),
        if cfg.dry_run { "1" } else { "0" },
        if cfg.low_space_alert { "1" } else { "0" },
        if cfg.weekly_reminder { "1" } else { "0" },
    );
    atomic_io::with_file_lock(&fp, 4000, || atomic_io::write_text_atomic(&fp, &txt))?
}

// ─── 2. Custom Protection Whitelist (Exclusions) ───

pub fn load_exclusions_from(fp: &Path) -> Vec<String> {
    let Ok(txt) = fs::read_to_string(fp) else { return Vec::new(); };
    txt.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
}

pub fn save_exclusions_to(fp: &Path, items: &[String]) -> Result<(), String> {
    let body = items.iter().map(|s| clean_field(s)).collect::<Vec<_>>().join("\n");
    atomic_io::with_file_lock(fp, 4000, || atomic_io::write_text_atomic(fp, &body))?
}

pub fn load_exclusions() -> Vec<String> {
    if cfg!(test) { return Vec::new(); }
    store_dir().map(|d| load_exclusions_from(&d.join("native_exclusions.txt"))).unwrap_or_default()
}

pub fn save_exclusions(items: &[String]) -> Result<(), String> {
    if cfg!(test) { return Ok(()); }
    let fp = store_dir().ok_or("未找到 LOCALAPPDATA")?.join("native_exclusions.txt");
    save_exclusions_to(&fp, items)
}

// ─── 3. Custom Cleanup Rules ───

pub fn load_custom_rules_from(fp: &Path) -> Vec<CustomRule> {
    let Ok(txt) = fs::read_to_string(fp) else { return Vec::new(); };
    let mut out = Vec::new();
    for line in txt.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() >= 5 && !p[1].trim().is_empty() {
            out.push(CustomRule {
                name: p[0].to_string(),
                path: p[1].to_string(),
                risk: p[2].to_string(),
                action: p[3].to_string(),
                reason: p[4].to_string(),
                min_age_days: p.get(5).and_then(|s| s.parse().ok()).unwrap_or(0.0),
            });
        }
    }
    out
}

pub fn save_custom_rules_to(fp: &Path, rules: &[CustomRule]) -> Result<(), String> {
    let mut out = String::new();
    for r in rules {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            clean_field(&r.name),
            clean_field(&r.path),
            clean_field(&r.risk),
            clean_field(&r.action),
            clean_field(&r.reason),
            r.min_age_days.max(0.0),
        ));
    }
    atomic_io::with_file_lock(fp, 4000, || atomic_io::write_text_atomic(fp, &out))?
}

pub fn load_custom_rules() -> Vec<CustomRule> {
    if cfg!(test) { return Vec::new(); }
    store_dir().map(|d| load_custom_rules_from(&d.join("native_custom_rules.tsv"))).unwrap_or_default()
}

pub fn save_custom_rules(rules: &[CustomRule]) -> Result<(), String> {
    if cfg!(test) { return Ok(()); }
    let fp = store_dir().ok_or("未找到 LOCALAPPDATA")?.join("native_custom_rules.tsv");
    save_custom_rules_to(&fp, rules)
}

pub fn measure_custom_rules_as_caches_filtered(rules: &[CustomRule], allowed_drives: &[String], exclusions: &[String]) -> Vec<CacheEntry> {
    let mut out = Vec::new();
    for (idx, r) in rules.iter().enumerate() {
        let expanded = expand_env_vars(&r.path);
        let p = Path::new(&expanded);
        if !p.exists() || native_cleanup::is_reparse_point_path(p) || native_cleanup::hits_user_exclusions(p, exclusions) {
            continue;
        }
        let drv = expanded.get(..2).unwrap_or("C:").to_uppercase();
        if !allowed_drives.is_empty() && !allowed_drives.iter().any(|d| d.eq_ignore_ascii_case(&drv)) {
            continue;
        }
        let (sz, fc) = if p.is_file() {
            (fs::metadata(p).map(|m| m.len()).unwrap_or(0), 1)
        } else {
            let m = win_native::measure_dir_fast(p, 10_000);
            (m.total_bytes, m.file_count)
        };
        if sz == 0 { continue; }
        let act = if r.min_age_days >= 1.0 && r.action == "clean_children" {
            format!("clean_children_aged:{}", r.min_age_days.round() as u64)
        } else {
            r.action.clone()
        };
        out.push(CacheEntry {
            id: format!("custom_rule_{idx}"),
            category: "app".into(),
            name: format!("[自定义] {}", r.name),
            path: expanded.clone(),
            drive: drv,
            risk: r.risk.clone(),
            action: act,
            size_bytes: sz,
            file_count: fc,
            reason: r.reason.clone(),
            selected: r.risk == "L1",
        });
    }
    out
}

#[allow(dead_code)]
pub fn measure_custom_rules_as_caches(rules: &[CustomRule]) -> Vec<CacheEntry> {
    measure_custom_rules_as_caches_filtered(rules, &[], &[])
}

pub fn expand_env_vars(raw: &str) -> String {
    let mut out = raw.trim().to_string();
    for k in ["LOCALAPPDATA", "APPDATA", "USERPROFILE", "TEMP", "TMP", "ProgramData"] {
        if let Ok(v) = std::env::var(k) {
            let pat_u = format!("%{}%", k.to_uppercase());
            let pat_l = format!("%{}%", k.to_lowercase());
            let pat_m = format!("%{k}%");
            out = out.replace(&pat_u, &v).replace(&pat_l, &v).replace(&pat_m, &v);
        }
    }
    out
}

// ─── 4. Custom Migration Shortcuts ───

pub fn load_custom_mig_presets() -> Vec<CustomMigPreset> {
    if cfg!(test) { return Vec::new(); }
    let Some(fp) = store_dir().map(|d| d.join("native_mig_presets.tsv")) else { return Vec::new(); };
    let Ok(txt) = fs::read_to_string(fp) else { return Vec::new(); };
    let mut out = Vec::new();
    for (i, line) in txt.lines().enumerate() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() >= 4 && !p[2].trim().is_empty() {
            out.push(CustomMigPreset {
                id: p[0].to_string(),
                name: p[1].to_string(),
                path: p[2].to_string(),
                hint: p[3].to_string(),
            });
        } else if p.len() >= 2 && !p[1].trim().is_empty() {
            out.push(CustomMigPreset {
                id: format!("pin_{i}"),
                name: p[0].to_string(),
                path: p[1].to_string(),
                hint: p.get(2).copied().unwrap_or("用户关注目录").to_string(),
            });
        }
    }
    out
}

pub fn save_custom_mig_presets(list: &[CustomMigPreset]) -> Result<(), String> {
    if cfg!(test) { return Ok(()); }
    let fp = store_dir().ok_or("未找到 LOCALAPPDATA")?.join("native_mig_presets.tsv");
    let mut out = String::new();
    for item in list {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            clean_field(&item.id),
            clean_field(&item.name),
            clean_field(&item.path),
            clean_field(&item.hint)
        ));
    }
    atomic_io::with_file_lock(&fp, 4000, || atomic_io::write_text_atomic(&fp, &out))?
}

// ─── 5. Persistent Multi-Drive File Index (Fast <15ms search across all drives!) ───

fn index_file_path() -> Option<PathBuf> {
    store_dir().map(|d| d.join("native_file_index.tsv"))
}

pub fn load_file_index_summary_only() -> (Vec<IndexedEntry>, Option<IndexSummary>) {
    if cfg!(test) { return (Vec::new(), None); }
    let Some(fp) = index_file_path() else { return (Vec::new(), None); };
    let Ok(f) = fs::File::open(fp) else { return (Vec::new(), None); };
    use std::io::{BufRead, BufReader};
    let mut br = BufReader::new(f);
    let mut first = String::new();
    if br.read_line(&mut first).unwrap_or(0) == 0 || !first.starts_with("#META\t") {
        return (Vec::new(), None);
    }
    let parts: Vec<&str> = first.trim_end().split('\t').collect();
    let ts = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut usn_cursors = Vec::new();
    if let Some(raw_usn) = parts.get(2) {
        for seg in raw_usn.split(';') {
            let s: Vec<&str> = seg.split('=').collect();
            if s.len() == 2 {
                let vals: Vec<&str> = s[1].split(':').collect();
                if vals.len() == 2 {
                    if let (Ok(jid), Ok(nu)) = (vals[0].parse::<u64>(), vals[1].parse::<i64>()) {
                        usn_cursors.push((s[0].to_string(), jid, nu));
                    }
                }
            }
        }
    }
    let drives: Vec<String> = usn_cursors.iter().map(|(d, _, _)| d.clone()).collect();
    (Vec::new(), Some(IndexSummary {
        total_entries: 0,
        drives,
        built_at_secs: ts,
        elapsed_ms: 0.0,
        usn_cursors,
    }))
}

pub fn load_file_index() -> (Vec<IndexedEntry>, Option<IndexSummary>) {
    if cfg!(test) { return (Vec::new(), None); }
    let Some(fp) = index_file_path() else { return (Vec::new(), None); };
    let Ok(txt) = fs::read_to_string(fp) else { return (Vec::new(), None); };
    let mut entries = Vec::with_capacity(txt.lines().count());
    let mut drives_set: HashSet<String> = HashSet::new();
    let mut ts = 0u64;
    let mut usn_cursors: Vec<(String, u64, i64)> = Vec::new();
    for (i, line) in txt.lines().enumerate() {
        if i == 0 && line.starts_with("#META\t") {
            let parts: Vec<&str> = line.split('\t').collect();
            ts = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            if let Some(raw_usn) = parts.get(2) {
                for seg in raw_usn.split(';') {
                    let s: Vec<&str> = seg.split('=').collect();
                    if s.len() == 2 {
                        let vals: Vec<&str> = s[1].split(':').collect();
                        if vals.len() == 2 {
                            if let (Ok(jid), Ok(nu)) = (vals[0].parse::<u64>(), vals[1].parse::<i64>()) {
                                usn_cursors.push((s[0].to_string(), jid, nu));
                            }
                        }
                    }
                }
            }
            continue;
        }
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() >= 5 {
            drives_set.insert(p[0].to_string());
            entries.push(IndexedEntry {
                drive: p[0].to_string(),
                size_bytes: p[1].parse().unwrap_or(0),
                category: p[2].to_string(),
                name: p[3].to_string(),
                path: p[4].to_string(),
                is_dir: p.get(5).is_some_and(|v| *v == "1"),
                mtime_secs: p.get(6).and_then(|v| v.parse().ok()).unwrap_or(0),
            });
        }
    }
    let mut drives: Vec<String> = drives_set.into_iter().collect();
    drives.sort();
    let summary = if entries.is_empty() {
        None
    } else {
        Some(IndexSummary { total_entries: entries.len(), built_at_secs: ts, drives, elapsed_ms: 0.0, usn_cursors })
    };
    (entries, summary)
}

pub fn save_file_index_to(fp: &Path, all: &[IndexedEntry], ts: u64, usn_cursors: &[(String, u64, i64)]) -> Result<(), String> {
    let meta_usn = usn_cursors
        .iter()
        .map(|(d, jid, nu)| format!("{d}={jid}:{nu}"))
        .collect::<Vec<_>>()
        .join(";");
    let mut out = String::with_capacity(all.len() * 64 + 64);
    out.push_str(&format!("#META\t{ts}\t{meta_usn}\n"));
    for e in all {
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            e.drive,
            e.size_bytes,
            e.category,
            clean_field(&e.name),
            clean_field(&e.path),
            if e.is_dir { "1" } else { "0" },
            e.mtime_secs,
        ));
    }
    atomic_io::with_file_lock(fp, 8000, || atomic_io::write_text_atomic(fp, &out))?
}

pub fn merge_drive_index_entries_to(
    fp: &Path,
    drive: &str,
    new_entries: &[IndexedEntry],
    new_usn_cursor: Option<(u64, i64)>,
) -> Result<(Vec<IndexedEntry>, IndexSummary), String> {
    // R-2: replace ONLY the scanned drive's rows & USN cursor; preserve all other drives!
    let drv_norm = drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    let drv_key = if drv_norm.ends_with(':') { drv_norm } else { format!("{drv_norm}:") };
    let (existing, old_sum) = load_file_index_from(fp);
    let mut merged: Vec<IndexedEntry> = existing
        .into_iter()
        .filter(|e| !e.drive.eq_ignore_ascii_case(&drv_key))
        .collect();
    merged.extend(new_entries.iter().cloned());
    merged.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));

    let mut cursors: Vec<(String, u64, i64)> = old_sum
        .as_ref()
        .map(|s| {
            s.usn_cursors
                .iter()
                .filter(|(d, _, _)| !d.eq_ignore_ascii_case(&drv_key))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if let Some((jid, nu)) = new_usn_cursor {
        cursors.push((drv_key.clone(), jid, nu));
    }

    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    save_file_index_to(fp, &merged, ts, &cursors)?;
    let mut drives: Vec<String> = merged.iter().map(|e| e.drive.clone()).collect();
    drives.sort();
    drives.dedup();
    let sum = IndexSummary {
        total_entries: merged.len(),
        built_at_secs: ts,
        drives,
        elapsed_ms: 0.0,
        usn_cursors: cursors,
    };
    Ok((merged, sum))
}

fn load_file_index_from(fp: &Path) -> (Vec<IndexedEntry>, Option<IndexSummary>) {
    let Ok(txt) = fs::read_to_string(fp) else { return (Vec::new(), None); };
    let mut ts = 0u64;
    let mut usn_cursors = Vec::new();
    let mut entries = Vec::new();
    for line in txt.lines() {
        if let Some(rest) = line.strip_prefix("#META\t") {
            let parts: Vec<&str> = rest.split('\t').collect();
            if let Some(t) = parts.first() { ts = t.parse().unwrap_or(0); }
            if let Some(us) = parts.get(1) {
                for seg in us.split(';').filter(|s| !s.is_empty()) {
                    if let Some((drv, pair)) = seg.split_once('=') {
                        if let Some((jid, nu)) = pair.split_once(':') {
                            usn_cursors.push((drv.to_string(), jid.parse().unwrap_or(0), nu.parse().unwrap_or(0)));
                        }
                    }
                }
            }
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() >= 5 {
            entries.push(IndexedEntry {
                drive: cols[0].to_string(),
                size_bytes: cols[1].parse().unwrap_or(0),
                category: cols[2].to_string(),
                name: cols[3].to_string(),
                path: cols[4].to_string(),
                is_dir: cols.get(5).is_some_and(|v| *v == "1"),
                mtime_secs: cols.get(6).and_then(|v| v.parse().ok()).unwrap_or(0),
            });
        }
    }
    let summary = if entries.is_empty() {
        None
    } else {
        let mut drives: Vec<String> = entries.iter().map(|e| e.drive.clone()).collect();
        drives.sort();
        drives.dedup();
        Some(IndexSummary { total_entries: entries.len(), built_at_secs: ts, drives, elapsed_ms: 0.0, usn_cursors })
    };
    (entries, summary)
}

pub fn merge_drive_index_entries(
    drive: &str,
    entries: &[IndexedEntry],
    new_usn_cursor: Option<(u64, i64)>,
) -> Option<(Vec<IndexedEntry>, IndexSummary)> {
    if cfg!(test) || entries.is_empty() {
        return None;
    }
    let fp = index_file_path()?;
    merge_drive_index_entries_to(&fp, drive, entries, new_usn_cursor).ok()
}

#[allow(dead_code)]
pub fn save_file_index_entries(entries: &[IndexedEntry], usn_cursors: &[(String, u64, i64)]) {
    if cfg!(test) || entries.is_empty() {
        return;
    }
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Some(fp) = index_file_path() {
        let _ = save_file_index_to(&fp, entries, ts, usn_cursors);
    }
}

pub fn rebuild_file_index_with_opts(
    drives: &[String],
    max_per_drive: usize,
    exclusions: &[String],
    cancel: &AtomicBool,
    out_path_override: Option<&Path>,
) -> Result<(Vec<IndexedEntry>, IndexSummary), String> {
    let t0 = Instant::now();
    // P1-7: Never overwrite existing index if zero valid drive roots exist.
    let valid_drives: Vec<String> = drives
        .iter()
        .filter(|d| Path::new(&format!("{d}\\")).is_dir())
        .cloned()
        .collect();
    if valid_drives.is_empty() {
        return Err("未找到任何有效可访问盘符，已保留原有索引未被覆盖".into());
    }
    let mut all: Vec<IndexedEntry> = Vec::with_capacity(valid_drives.len() * 8_000);
    #[cfg(target_os = "windows")]
    let enum_dir_fast = |dir: &Path| -> Vec<(String, PathBuf, bool, bool, u64, u64)> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, MAX_PATH};
        use windows_sys::Win32::Storage::FileSystem::{
            FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
            WIN32_FIND_DATAW,
        };
        let ds = dir.to_string_lossy();
        let pat_raw = if ds.ends_with('\\') { format!("{ds}*") } else { format!("{ds}\\*") };
        let pat_s = if pat_raw.encode_utf16().count() >= 240 && !pat_raw.starts_with(r"\\?\") {
            format!(r"\\?\{}", pat_raw.replace('/', "\\"))
        } else {
            pat_raw
        };
        let wpat: Vec<u16> = std::ffi::OsStr::new(&pat_s).encode_wide().chain(std::iter::once(0)).collect();
        let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
        let h = unsafe {
            FindFirstFileExW(
                wpat.as_ptr(),
                FindExInfoBasic,
                &mut data as *mut _ as *mut _,
                FindExSearchNameMatch,
                std::ptr::null(),
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };
        let mut out = Vec::new();
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return out;
        }
        let base_s = ds.trim_end_matches('\\');
        loop {
            let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(MAX_PATH as usize);
            let name = String::from_utf16_lossy(&data.cFileName[..len]);
            if name != "." && name != ".." {
                let attrs = data.dwFileAttributes;
                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
                let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
                let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                let ft = ((data.ftLastWriteTime.dwHighDateTime as u64) << 32) | (data.ftLastWriteTime.dwLowDateTime as u64);
                let mt = ft.saturating_sub(116_444_736_000_000_000) / 10_000_000;
                let full = PathBuf::from(format!("{base_s}\\{name}"));
                out.push((name, full, is_dir, is_reparse, sz, mt));
            }
            if unsafe { FindNextFileW(h, &mut data) } == 0 {
                break;
            }
        }
        unsafe { FindClose(h) };
        out
    };
    for drv in &valid_drives {
        if cancel.load(Ordering::Relaxed) {
            return Err("已取消索引构建".into());
        }
        let mut queue = VecDeque::new();
        // Seed user dirs FIRST without re-entering C:\Users or USERPROFILE twice.
        if drv.eq_ignore_ascii_case("C:") {
            if let Ok(prof) = std::env::var("USERPROFILE") {
                queue.push_back(PathBuf::from(prof));
            }
        }
        queue.push_back(PathBuf::from(format!("{drv}\\")));
        let mut visited_dirs: HashSet<String> = HashSet::new();
        let mut count = 0usize;
        let drv_up = drv.to_uppercase();
        while let Some(cur) = queue.pop_front() {
            if count >= max_per_drive || cancel.load(Ordering::Relaxed) { break; }
            let cur_low = cur.to_string_lossy().trim_end_matches('\\').to_lowercase();
            if !visited_dirs.insert(cur_low) { continue; }
            if native_cleanup::hits_user_exclusions(&cur, exclusions) { continue; }
            for (name, p, is_dir, is_reparse, sz, mtime_secs) in enum_dir_fast(&cur) {
                if count >= max_per_drive || cancel.load(Ordering::Relaxed) { break; }
                let nl = name.to_lowercase();
                if nl == "$recycle.bin" || nl == "system volume information" || nl == "winsxs" { continue; }
                if is_reparse { continue; }
                if !exclusions.is_empty() && native_cleanup::hits_user_exclusions(&p, exclusions) { continue; }
                if is_dir {
                    all.push(IndexedEntry {
                        drive: drv_up.clone(),
                        size_bytes: 0,
                        category: "dir".into(),
                        name,
                        path: p.to_string_lossy().into_owned(),
                        is_dir: true,
                        mtime_secs,
                    });
                    queue.push_back(p);
                } else {
                    count += 1;
                    let pstr = p.to_string_lossy().into_owned();
                    let cat = engine::classify_file_with_size(&pstr, sz).to_string();
                    all.push(IndexedEntry {
                        drive: drv_up.clone(),
                        size_bytes: sz,
                        category: cat,
                        name,
                        path: pstr,
                        is_dir: false,
                        mtime_secs,
                    });
                }
            }
        }
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("已取消索引构建".into());
    }
    all.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut usn_cursors: Vec<(String, u64, i64)> = Vec::new();
    for d in &valid_drives {
        let u = crate::ntfs_mft::query_usn_status(d);
        if u.active {
            usn_cursors.push((d.to_uppercase(), u.journal_id, u.next_usn));
        }
    }
    if let Some(fp) = out_path_override {
        let _ = save_file_index_to(fp, &all, ts, &usn_cursors);
    } else if !cfg!(test) {
        if let Some(fp) = index_file_path() {
            let _ = save_file_index_to(&fp, &all, ts, &usn_cursors);
        }
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let summary = IndexSummary { total_entries: all.len(), built_at_secs: ts, drives: valid_drives, elapsed_ms, usn_cursors };
    Ok((all, summary))
}

#[allow(dead_code)]
pub fn rebuild_file_index(drives: &[String], max_per_drive: usize) -> (Vec<IndexedEntry>, IndexSummary) {
    let cancel = AtomicBool::new(false);
    rebuild_file_index_with_opts(drives, max_per_drive, &[], &cancel, None).unwrap_or_else(|_| {
        (Vec::new(), IndexSummary { total_entries: 0, built_at_secs: 0, drives: Vec::new(), elapsed_ms: 0.0, usn_cursors: Vec::new() })
    })
}

pub fn check_index_freshness(summary: Option<&IndexSummary>) -> (bool, String) {
    check_index_freshness_lang(summary, false)
}

pub fn check_index_freshness_lang(summary: Option<&IndexSummary>, is_en: bool) -> (bool, String) {
    let Some(s) = summary else {
        return (false, if is_en { "Not indexed".into() } else { "未建索引".into() });
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let age_secs = now.saturating_sub(s.built_at_secs);
    if !s.usn_cursors.is_empty() {
        let mut stale_drives = Vec::new();
        let mut checked_any = false;
        for (drv, jid, next_usn) in &s.usn_cursors {
            let live = crate::ntfs_mft::query_usn_status(drv);
            if !live.active {
                continue;
            }
            checked_any = true;
            if live.journal_id != *jid || live.next_usn > *next_usn + 65536 {
                stale_drives.push(drv.clone());
            }
        }
        if checked_any {
            if !stale_drives.is_empty() {
                return (
                    false,
                    if is_en {
                        format!("{} changed · refresh", stale_drives.join("/"))
                    } else {
                        format!("{} USN 有新写入，可刷新", stale_drives.join("/"))
                    },
                );
            }
            return (true, if is_en { "USN fresh".into() } else { "USN 校验最新".into() });
        }
    }
    if age_secs > 12 * 3600 {
        (
            false,
            if is_en {
                format!("{}h ago · refresh", age_secs / 3600)
            } else {
                format!("已建于 {} 小时前，建议更新", age_secs / 3600)
            },
        )
    } else if age_secs < 60 {
        (true, if is_en { "Just built".into() } else { "刚刚构建 · 最新".into() })
    } else {
        (
            true,
            if is_en {
                format!("{}m ago", age_secs / 60)
            } else {
                format!("建于 {} 分钟前", age_secs / 60)
            },
        )
    }
}

pub fn search_file_index_ext(
    index: &[IndexedEntry],
    query: &str,
    drive_filter: Option<&str>,
    min_mb: u64,
    cat_filter: Option<&str>,
    ext_csv: &str,
    limit: usize,
) -> (Vec<IndexedEntry>, f64) {
    let t0 = Instant::now();
    let q = query.trim().to_lowercase();
    let min_b = min_mb.saturating_mul(1024 * 1024);
    let exts: Vec<String> = ext_csv
        .split(',')
        .map(|s| s.trim().trim_start_matches('.').to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let mut hits = Vec::new();
    for e in index {
        if e.size_bytes < min_b { continue; }
        if let Some(d) = drive_filter {
            if !e.drive.eq_ignore_ascii_case(d) { continue; }
        }
        if let Some(cat) = cat_filter {
            if e.category != cat { continue; }
        }
        if !exts.is_empty() {
            let nl = e.name.to_lowercase();
            if !exts.iter().any(|ex| nl.ends_with(&format!(".{ex}"))) {
                continue;
            }
        }
        if !q.is_empty() && !e.name.to_lowercase().contains(&q) && !e.path.to_lowercase().contains(&q) {
            continue;
        }
        hits.push(e.clone());
        if hits.len() >= limit { break; }
    }
    (hits, t0.elapsed().as_secs_f64() * 1000.0)
}

pub fn search_file_index(
    index: &[IndexedEntry],
    query: &str,
    drive_filter: Option<&str>,
    min_mb: u64,
    cat_filter: Option<&str>,
    limit: usize,
) -> (Vec<IndexedEntry>, f64) {
    search_file_index_ext(index, query, drive_filter, min_mb, cat_filter, "", limit)
}

// ─── 6. Instant Startup UI Snapshot Cache (`ui_snapshots` equivalent) ───

fn static_cat_id(raw: &str) -> &'static str {
    match raw {
        "system_reserved" => "system_reserved",
        "apps_archives" => "apps_archives",
        "dev_ai" => "dev_ai",
        "media_video" => "media_video",
        "docs_office" => "docs_office",
        "cache_temp" => "cache_temp",
        "free" => "free",
        _ => "other_used",
    }
}

fn ui_cache_path(drive: &str) -> Option<PathBuf> {
    if cfg!(test) { return None; }
    let ltr = drive.chars().next()?.to_ascii_uppercase();
    store_dir().map(|d| d.join(format!("native_ui_cache_{ltr}.tsv")))
}

pub fn save_ui_breakdown_cache_to(fp: &Path, bd: &DriveBreakdown) {
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut out = format!(
        "META\t{ts}\nVOL\t{}\t{}\t{}\t{}\t{}\n",
        bd.volume.drive, bd.volume.total_bytes, bd.volume.free_bytes, bd.volume.used_bytes, bd.volume.used_pct
    );
    for s in &bd.segments {
        out.push_str(&format!("SEG\t{}\t{}\t{:.2}\n", s.id, s.bytes, s.pct));
    }
    for it in &bd.items {
        out.push_str(&format!(
            "ITM\t{}\t{}\t{}\t{}\t{}\t{}\n",
            if it.is_dir { "1" } else { "0" },
            it.size_bytes,
            it.file_count,
            it.category,
            clean_field(&it.name),
            clean_field(&it.path),
        ));
    }
    let _ = atomic_io::with_file_lock(fp, 3000, || atomic_io::write_text_atomic(fp, &out));
}

pub fn load_ui_breakdown_cache_from_max_age(fp: &Path, max_age_secs: u64) -> Option<DriveBreakdown> {
    let txt = fs::read_to_string(fp).ok()?;
    let mut vol: Option<VolumeStats> = None;
    let mut segments = Vec::new();
    let mut items = Vec::new();
    let mut saw_meta = false;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    for line in txt.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        match p.first().copied() {
            Some("META") if p.len() >= 2 => {
                if let Ok(ts) = p[1].parse::<u64>() {
                    saw_meta = true;
                    if max_age_secs > 0 && now.saturating_sub(ts) > max_age_secs {
                        return None;
                    }
                }
            }
            Some("VOL") if p.len() >= 6 => {
                vol = Some(VolumeStats {
                    drive: p[1].to_string(),
                    total_bytes: p[2].parse().ok()?,
                    free_bytes: p[3].parse().ok()?,
                    used_bytes: p[4].parse().ok()?,
                    used_pct: p[5].parse().unwrap_or(0.0),
                });
            }
            Some("SEG") if p.len() >= 4 => {
                let id = static_cat_id(p[1]);
                segments.push(SegmentData {
                    id,
                    label: engine::category_display(id),
                    bytes: p[2].parse().unwrap_or(0),
                    pct: p[3].parse().unwrap_or(0.0),
                });
            }
            Some("ITM") if p.len() >= 7 => {
                let path = p[6].to_string();
                let cat = static_cat_id(p[4]);
                items.push(BreakdownItem {
                    name: p[5].to_string(),
                    hint: engine::infer_short_hint(&path),
                    path,
                    is_dir: p[1] == "1",
                    is_reparse: false,
                    size_bytes: p[2].parse().unwrap_or(0),
                    file_count: p[3].parse().unwrap_or(0),
                    category: cat,
                });
            }
            _ => {}
        }
    }
    let volume = vol?;
    if segments.is_empty() || (max_age_secs > 0 && !saw_meta) { return None; }
    Some(DriveBreakdown { volume, segments, items, elapsed_ms: 0.0 })
}

#[allow(dead_code)]
pub fn load_ui_breakdown_cache_from(fp: &Path) -> Option<DriveBreakdown> {
    load_ui_breakdown_cache_from_max_age(fp, 0)
}

pub fn save_ui_breakdown_cache(bd: &DriveBreakdown) {
    if let Some(fp) = ui_cache_path(&bd.volume.drive) {
        save_ui_breakdown_cache_to(&fp, bd);
    }
}

pub fn load_ui_breakdown_cache(drive: &str) -> Option<DriveBreakdown> {
    ui_cache_path(drive).and_then(|fp| load_ui_breakdown_cache_from_max_age(&fp, 7 * 86400))
}

pub fn invalidate_ui_caches() {
    if cfg!(test) { return; }
    let Some(dir) = store_dir() else { return; };
    if let Ok(rd) = fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let n = ent.file_name().to_string_lossy().into_owned();
            if n.starts_with("native_ui_cache_") && n.ends_with(".tsv") {
                let _ = fs::remove_file(ent.path());
            }
        }
    }
}

// ─── 7. Software Audit Snapshot Cache ───

fn apps_cache_path() -> Option<PathBuf> {
    if cfg!(test) { return None; }
    store_dir().map(|d| d.join("native_apps_cache.tsv"))
}

pub fn save_apps_cache_to(fp: &Path, apps: &[AppFootprint]) {
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut out = format!("META\t{ts}\n");
    for a in apps {
        let paths = a
            .data_paths
            .iter()
            .map(|(p, sz)| format!("{}::{}", clean_field(p).replace('|', " "), sz))
            .collect::<Vec<_>>()
            .join("|");
        out.push_str(&format!(
            "APP\t{}\t{}\t{}\t{}\t{}\t{}\n",
            clean_field(&a.name),
            clean_field(&a.publisher),
            clean_field(&a.install_path),
            a.total_bytes,
            clean_field(a.source),
            paths,
        ));
    }
    let _ = atomic_io::with_file_lock(fp, 3000, || atomic_io::write_text_atomic(fp, &out));
}

pub fn load_apps_cache_from(fp: &Path, max_age_secs: u64) -> Option<Vec<AppFootprint>> {
    let txt = fs::read_to_string(fp).ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut saw_meta = false;
    let mut out = Vec::new();
    for line in txt.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        match p.first().copied() {
            Some("META") if p.len() >= 2 => {
                if let Ok(ts) = p[1].parse::<u64>() {
                    saw_meta = true;
                    if max_age_secs > 0 && now.saturating_sub(ts) > max_age_secs {
                        return None;
                    }
                }
            }
            Some("APP") if p.len() >= 7 => {
                let data_paths = p[6]
                    .split('|')
                    .filter_map(|seg| {
                        let (path, sz) = seg.rsplit_once("::")?;
                        Some((path.to_string(), sz.parse::<u64>().unwrap_or(0)))
                    })
                    .collect();
                let source: &'static str = match p[5] {
                    "注册表" => "注册表",
                    "建议清理" => "建议清理",
                    _ => "AppData",
                };
                out.push(AppFootprint {
                    name: p[1].to_string(),
                    publisher: p[2].to_string(),
                    install_path: p[3].to_string(),
                    total_bytes: p[4].parse().unwrap_or(0),
                    source,
                    data_paths,
                });
            }
            _ => {}
        }
    }
    if out.is_empty() || (max_age_secs > 0 && !saw_meta) { None } else { Some(out) }
}

pub fn save_apps_cache(apps: &[AppFootprint]) {
    if let Some(fp) = apps_cache_path() {
        save_apps_cache_to(&fp, apps);
    }
}

pub fn load_apps_cache() -> Option<Vec<AppFootprint>> {
    apps_cache_path().and_then(|fp| load_apps_cache_from(&fp, 24 * 3600))
}

#[allow(dead_code)]
pub fn invalidate_apps_cache() {
    if let Some(fp) = apps_cache_path() {
        let _ = fs::remove_file(fp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_exclusions_custom_rules_and_search_index_work() {
        let dir = std::env::temp_dir().join("tidydrive_store_unit");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let ex_fp = dir.join("ex.txt");
        save_exclusions_to(&ex_fp, &[r"D:\MyImportant".into()]).unwrap();
        assert_eq!(load_exclusions_from(&ex_fp), vec![r"D:\MyImportant"]);

        let rl_fp = dir.join("rules.tsv");
        save_custom_rules_to(
            &rl_fp,
            &[CustomRule { name: "TestCache".into(), path: dir.to_string_lossy().into(), risk: "L1".into(), action: "clean_children".into(), reason: "demo".into(), min_age_days: 7.0 }],
        ).unwrap();
        assert_eq!(load_custom_rules_from(&rl_fp).len(), 1);
        assert_eq!(load_custom_rules_from(&rl_fp)[0].min_age_days, 7.0);

        let idx = vec![
            IndexedEntry { drive: "E:".into(), size_bytes: 500 * 1024 * 1024, category: "media_video".into(), name: "demo.mp4".into(), path: r"E:\demo.mp4".into(), is_dir: false, mtime_secs: 1700000000 },
            IndexedEntry { drive: "C:".into(), size_bytes: 200 * 1024 * 1024, category: "dev_ai".into(), name: "model.gguf".into(), path: r"C:\model.gguf".into(), is_dir: false, mtime_secs: 1700000100 },
        ];
        let (hits, ms) = search_file_index(&idx, "", Some("E:"), 100, Some("media_video"), 50);
        assert_eq!(hits.len(), 1);
        assert!(ms < 50.0);
        let (ext_hits, _) = search_file_index_ext(&idx, "", None, 0, None, "mp4,mkv", 50);
        assert_eq!(ext_hits.len(), 1);
        assert_eq!(ext_hits[0].name, "demo.mp4");

        // Missing root must NEVER overwrite an existing index file (P1-7)
        let idx_fp = dir.join("idx.tsv");
        save_file_index_to(&idx_fp, &idx, 1, &[]).unwrap();
        let cancel = AtomicBool::new(false);
        assert!(rebuild_file_index_with_opts(&["Z:".into()], 100, &[], &cancel, Some(&idx_fp)).is_err());
        assert!(fs::read_to_string(&idx_fp).unwrap().contains("demo.mp4"));

        // Apps snapshot cache roundtrip
        let apps_fp = dir.join("apps.tsv");
        save_apps_cache_to(&apps_fp, &[AppFootprint {
            name: "DemoApp".into(),
            publisher: "Acme".into(),
            install_path: r"C:\Program Files\Demo".into(),
            total_bytes: 123456,
            source: "注册表",
            data_paths: vec![(r"C:\Demo".into(), 123456)],
        }]);
        assert_eq!(load_apps_cache_from(&apps_fp, 3600).unwrap().len(), 1);

        let bd = DriveBreakdown {
            volume: VolumeStats { drive: "C:".into(), total_bytes: 1000, free_bytes: 400, used_bytes: 600, used_pct: 60.0 },
            segments: vec![SegmentData { id: "media_video", label: "视频音频图片", bytes: 200, pct: 20.0 }],
            items: vec![BreakdownItem { name: "Videos".into(), path: r"C:\Users\Demo\Videos".into(), is_dir: true, is_reparse: false, size_bytes: 200, file_count: 5, category: "media_video", hint: "x" }],
            elapsed_ms: 1.0,
        };
        let ui_fp = dir.join("ui.tsv");
        save_ui_breakdown_cache_to(&ui_fp, &bd);
        // R-2: single-drive MFT backfill merges ONLY that drive, preserving other drives & USN cursors
        save_file_index_to(&idx_fp, &idx, 10, &[("E:".into(), 11, 222)]).unwrap();
        let c_only = vec![IndexedEntry { drive: "C:".into(), size_bytes: 50_000, category: "dev_ai".into(), name: "model.bin".into(), path: r"C:\model.bin".into(), is_dir: false, mtime_secs: 1700000200 }];
        let (merged, msum) = merge_drive_index_entries_to(&idx_fp, "C:", &c_only, Some((99, 1000))).unwrap();
        assert_eq!(merged.len(), 2, "R-2: merge must preserve E: entry when updating C:");
        assert!(msum.usn_cursors.iter().any(|(d, _, _)| d == "E:"));
        assert!(msum.usn_cursors.iter().any(|(d, _, _)| d == "C:"));
        assert_eq!(merged.iter().find(|e| e.name == "model.bin").unwrap().mtime_secs, 1700000200);

        // Verify backward compatibility with 5-column v1 TSV index files!
        let v1_fp = dir.join("idx_v1.tsv");
        fs::write(&v1_fp, "#META\t10\t\nC:\t1234\tdev_ai\told.bin\tC:\\old.bin\n").unwrap();
        let (v1_entries, _) = load_file_index_from(&v1_fp);
        assert_eq!(v1_entries.len(), 1);
        assert!(!v1_entries[0].is_dir && v1_entries[0].mtime_secs == 0);

        // R-2b: cache TTL must reject files missing META header when max_age_secs > 0
        let stale_ui = dir.join("no_meta.tsv");
        fs::write(&stale_ui, "VOL\tC:\t1000\t400\t600\t60.0\nSEG\tmedia_video\t200\t20.0\n").unwrap();
        assert!(load_ui_breakdown_cache_from_max_age(&stale_ui, 3600).is_none());

        let loaded_bd = load_ui_breakdown_cache_from(&ui_fp).expect("ui snapshot roundtrip");
        assert_eq!(loaded_bd.volume.drive, "C:");
        assert_eq!(loaded_bd.items.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
