//! Zero-hardcode, cross-machine 4D heuristic cache discovery, ghost-twin detector,
//! and strictly redacted grey-zone AI judge dossier builder.
//!
//! Safety invariants:
//! - NEVER hardcodes personal folder names, usernames, or specific data drive letters.
//! - NEVER auto-checks findings (always surfaced as L2 evidence-backed candidates).
//! - Hard-blocks OS core, Program Files, `.git`, `.ssh`, `.TidyDrive_Quarantine`, reparse points,
//!   and folders dominated by source code, office documents, or personal photos/videos (unless inside
//!   an explicitly named cache dir).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::engine;
use crate::migrator;
use crate::native_cleanup;
use crate::rulepack;
use crate::win_native;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct HeuristicFinding {
    pub path: String,
    pub drive: String,
    pub size_bytes: u64,
    pub file_count: u64,
    /// 0..=100 transparent 4-dimension confidence score.
    pub score: u8,
    pub s_semantic: u8,
    pub s_content: u8,
    pub s_stale: u8,
    pub s_twin: u8,
    pub stale_days: u64,
    pub ghost_twin: bool,
    pub twin_newer_path: String,
    pub twin_gap_days: u64,
    pub running_conflict: bool,
    pub kind_tag: &'static str, // "updater" | "upgrade_leftover" | "cache_dir" | "ext_cache" | "version_pkg" | "rulepack"
    pub evidence: String,
    pub top_exts: Vec<(String, u64)>,
    pub hex_hash_pct: u8,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct HeuristicScanStats {
    pub findings: Vec<HeuristicFinding>,
    pub total_bytes: u64,
    pub dirs_inspected: usize,
    pub elapsed_ms: f64,
}

const REGEN_EXTS: &[&str] = &[
    "aecache", "cfa", "pek", "ims", "tmp", "temp", "dmp", "mdmp", "etl", "log",
    "crdownload", "part", "cache", "nvph", "toc", "mcf", "prv", "brawcache", "fcpevent",
    "pyc", "pyo", "o", "obj", "pch", "tlog",
];

const ARCHIVE_INST_EXTS: &[&str] = &["exe", "msi", "msix", "msixbundle", "zip", "7z", "rar", "nupkg", "dmg", "pkg"];
const DOC_EXTS: &[&str] = &["doc", "docx", "xls", "xlsx", "ppt", "pptx", "pdf", "md", "txt", "odt", "wps", "et", "dps"];
const CODE_EXTS: &[&str] = &["rs", "py", "js", "ts", "tsx", "jsx", "go", "java", "cpp", "c", "h", "hpp", "cs", "vue", "sql"];
const MEDIA_EXTS: &[&str] = &["jpg", "jpeg", "png", "heic", "raw", "cr2", "nef", "arw", "mp4", "mov", "mkv", "avi", "wav", "flac", "mp3"];

const SEMANTIC_CACHE_WORDS: &[&str] = &[
    "cache", "caches", "缓存", "dxcache", "glcache", "gpucache", "shadercache",
    "code cache", "cachestorage", "gpucache", "grshadercache", "dawnwebgpucache",
    "deliveryoptimization", "crashdumps", "minidump", "inetcache", "webcache",
    "mediacache", "media cache", "aha", "diskcache", "tmp", "temp",
];

const SKIP_DIR_NAMES: &[&str] = &[
    "$recycle.bin", "system volume information", "windows", "winsxs",
    "program files", "program files (x86)", "programdata", "recovery",
    "perflogs", "msocache", ".git", ".ssh", ".gnupg", ".tidydrive_quarantine",
    "node_modules", "target", "venv", ".venv", "__pycache__", "site-packages",
    "documents", "pictures", "music", "desktop", "onedrive", "icloud",
];

fn is_hex_hash_name(stem: &str) -> bool {
    stem.len() >= 16 && stem.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-' || b == b'_')
}

fn is_version_like(name: &str) -> bool {
    let mut digits = 0usize;
    let mut dots = 0usize;
    for b in name.bytes() {
        if b.is_ascii_digit() { digits += 1; }
        else if b == b'.' || b == b'-' || b == b'_' { dots += 1; }
        else if !matches!(b, b'v' | b'V') { return false; }
    }
    digits >= 2 && dots >= 1
}

fn is_upgrade_leftover_name(name_low: &str) -> bool {
    name_low.contains(".new-")
        || name_low.ends_with(".new")
        || name_low.contains(".old-")
        || name_low.ends_with(".old_app")
        || name_low.contains(".pending-")
}

fn is_updater_dir_name(name_low: &str) -> bool {
    name_low.ends_with("-updater")
        || name_low.ends_with("_updater")
        || name_low.ends_with("updater") && name_low.len() > 7
        || name_low == "squirreltemp"
}

fn is_semantic_cache_dir(name_low: &str) -> bool {
    if name_low == "versions" {
        return false;
    }
    SEMANTIC_CACHE_WORDS.iter().any(|w| {
        name_low == *w
            || name_low.ends_with(&format!(" {w}"))
            || name_low.ends_with(&format!("_{w}"))
            || name_low.ends_with(&format!("-{w}"))
            || (w.len() >= 2 && !w.is_ascii() && name_low.contains(w))
    })
}

fn path_drive(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.len() >= 2 && s.as_bytes()[1] == b':' {
        s[..2].to_uppercase()
    } else {
        "C:".into()
    }
}

fn drive_allowed(p: &Path, allowed_drives: &[String]) -> bool {
    if allowed_drives.is_empty() { return true; }
    let d = path_drive(p);
    allowed_drives.iter().any(|ad| ad.trim().trim_end_matches('\\').eq_ignore_ascii_case(&d))
}

#[derive(Default)]
struct DirSample {
    total_bytes: u64,
    file_count: u64,
    newest_mtime: u64,
    regen_bytes: u64,
    inst_bytes: u64,
    hex_bytes: u64,
    doc_bytes: u64,
    media_bytes: u64,
    code_files: u32,
    has_vcs_or_secret: bool,
    ext_map: HashMap<String, u64>,
    version_inst_bytes: u64,
    truncated: bool,
}

fn sample_directory(root: &Path, max_files: usize, deadline: Instant, cancel: Option<&AtomicBool>) -> DirSample {
    let mut ds = DirSample::default();
    let mut stack = vec![root.to_path_buf()];
    let mut dirs_seen = 0usize;
    while let Some(cur) = stack.pop() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) || Instant::now() >= deadline {
            ds.truncated = true;
            break;
        }
        if dirs_seen > 400 || ds.file_count as usize >= max_files {
            ds.truncated = true;
            break;
        }
        dirs_seen += 1;
        let Ok(rd) = fs::read_dir(&cur) else { continue; };
        for ent in rd.flatten() {
            if ds.file_count as usize >= max_files || Instant::now() >= deadline {
                ds.truncated = true;
                break;
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            let nl = name.to_lowercase();
            if nl == ".git" || nl == ".ssh" || nl == ".gnupg" {
                ds.has_vcs_or_secret = true;
                return ds;
            }
            let cp = ent.path();
            if native_cleanup::is_reparse_point_path(&cp) {
                continue;
            }
            let Ok(meta) = ent.metadata() else { continue; };
            let mt = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            if mt > ds.newest_mtime { ds.newest_mtime = mt; }
            if meta.is_dir() {
                stack.push(cp);
                continue;
            }
            let sz = meta.len();
            ds.file_count += 1;
            ds.total_bytes = ds.total_bytes.saturating_add(sz);
            let ext = cp.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            let stem = cp.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if !ext.is_empty() {
                *ds.ext_map.entry(format!(".{ext}")).or_insert(0) += sz;
            } else {
                *ds.ext_map.entry("(no-ext)".into()).or_insert(0) += sz;
            }
            if REGEN_EXTS.contains(&ext.as_str()) {
                ds.regen_bytes = ds.regen_bytes.saturating_add(sz);
            }
            if ARCHIVE_INST_EXTS.contains(&ext.as_str()) {
                ds.inst_bytes = ds.inst_bytes.saturating_add(sz);
                if is_version_like(stem) {
                    ds.version_inst_bytes = ds.version_inst_bytes.saturating_add(sz);
                }
            }
            if ext.is_empty() && is_hex_hash_name(stem) {
                ds.hex_bytes = ds.hex_bytes.saturating_add(sz);
            }
            if DOC_EXTS.contains(&ext.as_str()) {
                ds.doc_bytes = ds.doc_bytes.saturating_add(sz);
            }
            if MEDIA_EXTS.contains(&ext.as_str()) {
                ds.media_bytes = ds.media_bytes.saturating_add(sz);
            }
            if CODE_EXTS.contains(&ext.as_str()) {
                ds.code_files += 1;
            }
        }
    }
    ds
}

fn measure_full_if_truncated(root: &Path, sample: &DirSample) -> (u64, u64) {
    if !sample.truncated {
        return (sample.total_bytes, sample.file_count);
    }
    let m = win_native::measure_dir_fast(root, 120_000);
    (m.total_bytes.max(sample.total_bytes), m.file_count.max(sample.file_count))
}

/// Evaluates a single candidate folder with the universal 4D scoring model (without S4 twin pass).
fn score_candidate(
    path: &Path,
    kind_hint: &'static str,
    now_secs: u64,
    min_bytes: u64,
    running_procs: &[String],
    max_files: usize,
    budget_ms: u64,
    cancel: Option<&AtomicBool>,
) -> Option<(HeuristicFinding, u64, String)> {
    if native_cleanup::is_reparse_point_path(path) || !path.is_dir() {
        return None;
    }
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
    let nl = name.to_lowercase();
    let parent_low = path.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str()).unwrap_or("").to_lowercase();

    let is_cache_name = is_semantic_cache_dir(&nl) || kind_hint == "cache_dir" || kind_hint == "rulepack";
    let is_updater = is_updater_dir_name(&nl) || kind_hint == "updater";
    let is_leftover = is_upgrade_leftover_name(&nl) || kind_hint == "upgrade_leftover";
    let is_versions = nl == "versions" || kind_hint == "version_pkg";

    let deadline = Instant::now() + std::time::Duration::from_millis(budget_ms);
    let sample = sample_directory(path, max_files, deadline, cancel);
    if sample.has_vcs_or_secret || sample.file_count == 0 {
        return None;
    }
    // Safety penalty: protect code repos, office docs, and personal media libraries (unless explicitly named cache dirs).
    if sample.code_files >= 8 && !is_cache_name && !is_leftover {
        return None;
    }
    let denom = sample.total_bytes.max(1) as f64;
    let doc_pct = (sample.doc_bytes as f64 / denom) * 100.0;
    let media_pct = (sample.media_bytes as f64 / denom) * 100.0;
    if !is_cache_name && !is_updater && !is_leftover && (doc_pct > 15.0 || media_pct > 25.0) {
        return None;
    }

    let (real_bytes, real_files) = measure_full_if_truncated(path, &sample);
    if real_bytes < min_bytes {
        return None;
    }

    let regen_pct = (sample.regen_bytes as f64 / denom) * 100.0;
    let inst_pct = (sample.inst_bytes as f64 / denom) * 100.0;
    let hex_pct = (sample.hex_bytes as f64 / denom) * 100.0;
    let ver_inst_pct = (sample.version_inst_bytes as f64 / denom) * 100.0;

    // S1: Semantic & structure (0..=35)
    let s1: u8 = if is_updater {
        32
    } else if is_leftover {
        34
    } else if kind_hint == "rulepack" {
        30
    } else if is_cache_name {
        if nl == "deliveryoptimization" || nl == "crashdumps" || nl == "dxcache" || nl == "code cache" || nl == "cachestorage" {
            34
        } else if parent_low == "deliveryoptimization" && nl == "cache" {
            35
        } else {
            28
        }
    } else if is_versions && ver_inst_pct >= 40.0 {
        26
    } else if regen_pct >= 70.0 {
        18
    } else {
        0
    };

    // S2: Content purity & extensionless hex chunks (0..=35)
    let s2: u8 = if regen_pct >= 80.0 {
        35
    } else if regen_pct >= 50.0 {
        26
    } else if (is_updater || is_leftover) && inst_pct >= 50.0 {
        32
    } else if is_versions && ver_inst_pct >= 40.0 {
        28
    } else if hex_pct >= 45.0 {
        30
    } else if hex_pct >= 20.0 {
        20
    } else if regen_pct >= 25.0 {
        14
    } else if is_cache_name {
        10
    } else {
        0
    };

    if s1 == 0 && s2 < 26 {
        return None;
    }

    // S3: Staleness / inactivity (0..=20)
    let stale_days = if sample.newest_mtime > 0 && now_secs > sample.newest_mtime {
        (now_secs - sample.newest_mtime) / 86400
    } else {
        0
    };
    let s3: u8 = if stale_days >= 180 {
        20
    } else if stale_days >= 90 {
        15
    } else if stale_days >= 30 {
        10
    } else if stale_days >= 7 {
        4
    } else {
        0
    };

    let base_score = (s1 as u16 + s2 as u16 + s3 as u16).min(100) as u8;
    if base_score < 32 {
        return None;
    }

    // Determine effective kind tag
    let kind_tag = if is_updater {
        "updater"
    } else if is_leftover {
        "upgrade_leftover"
    } else if is_versions {
        "version_pkg"
    } else if kind_hint == "rulepack" {
        "rulepack"
    } else if is_cache_name {
        "cache_dir"
    } else {
        "ext_cache"
    };

    // Build top extensions
    let mut ext_vec: Vec<(String, u64)> = sample.ext_map.into_iter().collect();
    ext_vec.sort_by(|a, b| b.1.cmp(&a.1));
    ext_vec.truncate(4);

    let mut ev = Vec::new();
    match kind_tag {
        "updater" => ev.push("Electron/通用更新器缓存".to_string()),
        "upgrade_leftover" => ev.push("升级残留 *.new/*.old".to_string()),
        "version_pkg" => ev.push("版本目录旧安装包".to_string()),
        "rulepack" => ev.push("社区规则包命中".to_string()),
        _ => {}
    }
    if regen_pct >= 25.0 {
        if let Some((e0, _)) = ext_vec.first() {
            ev.push(format!("再生后缀 {regen_pct:.0}% ({e0})"));
        }
    } else if hex_pct >= 20.0 {
        ev.push(format!("无扩展名哈希块 {hex_pct:.0}%"));
    } else if inst_pct >= 50.0 {
        ev.push(format!("安装包/压缩包 {inst_pct:.0}%"));
    } else if is_cache_name {
        ev.push("语义缓存目录名".to_string());
    }
    if stale_days >= 7 {
        ev.push(format!("停更 {stale_days} 天"));
    } else {
        ev.push("近期活跃".to_string());
    }

    // Lightweight running process match using parent/dir tokens
    let probe_tok = if is_updater {
        nl.trim_end_matches("-updater").trim_end_matches("_updater").trim_end_matches("updater")
            .split('-').next_back().unwrap_or("").to_string()
    } else if !is_cache_name {
        nl.clone()
    } else {
        parent_low.clone()
    };
    let running_conflict = probe_tok.len() >= 4 && running_procs.iter().any(|rp| rp.contains(&probe_tok));
    if running_conflict {
        ev.push("疑似有同名进程运行中".to_string());
    }

    // Normalized twin key (machine-agnostic!) for S4 ghost-twin detection
    let twin_key = normalize_twin_key(&nl, &parent_low, &ext_vec, kind_tag);

    let finding = HeuristicFinding {
        path: path.to_string_lossy().into_owned(),
        drive: path_drive(path),
        size_bytes: real_bytes,
        file_count: real_files,
        score: base_score,
        s_semantic: s1,
        s_content: s2,
        s_stale: s3,
        s_twin: 0,
        stale_days,
        ghost_twin: false,
        twin_newer_path: String::new(),
        twin_gap_days: 0,
        running_conflict,
        kind_tag,
        evidence: ev.join(" · "),
        top_exts: ext_vec,
        hex_hash_pct: hex_pct.round().clamp(0.0, 100.0) as u8,
    };
    Some((finding, sample.newest_mtime, twin_key))
}

fn normalize_twin_key(name_low: &str, parent_low: &str, top_exts: &[(String, u64)], kind_tag: &str) -> String {
    if matches!(kind_tag, "updater" | "upgrade_leftover" | "version_pkg") {
        return String::new();
    }
    let clean_name = name_low
        .replace("缓存", "cache")
        .replace("临时", "temp")
        .trim()
        .to_string();
    let dom_ext = top_exts.first().map(|(e, _)| e.as_str()).unwrap_or("");
    if clean_name == "aha" {
        return format!("name:aha|{dom_ext}");
    }
    if clean_name == "cache" || clean_name == "caches" {
        let p_norm = parent_low
            .replace("飞书", "lark")
            .replace("larkshell", "lark")
            .replace("微信", "wechat")
            .replace("剪映", "jianying");
        if p_norm.len() >= 3 && !matches!(p_norm.as_str(), "user data" | "default" | "local" | "roaming") {
            return format!("parent:{p_norm}|cache|{dom_ext}");
        }
    }
    if clean_name.contains("cache") && clean_name.len() >= 7 {
        let core = clean_name
            .replace("飞书", "lark")
            .replace("微信", "wechat")
            .replace("缓存", "cache");
        return format!("core:{core}|{dom_ext}");
    }
    String::new()
}

/// Applies S4 ghost-twin bonus across all findings from ALL drives (works for any app on any PC!).
pub fn apply_ghost_twin_pass(items: &mut [(HeuristicFinding, u64, String)]) {
    let mut by_key: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, (_, _, key)) in items.iter().enumerate() {
        if !key.is_empty() {
            by_key.entry(key.clone()).or_default().push(idx);
        }
    }
    for idxs in by_key.values() {
        if idxs.len() < 2 { continue; }
        let Some(&newest_idx) = idxs.iter().max_by_key(|&&i| items[i].1) else { continue; };
        let newest_mt = items[newest_idx].1;
        let newest_path = items[newest_idx].0.path.clone();
        for &i in idxs {
            if i == newest_idx { continue; }
            let mt = items[i].1;
            if newest_mt > mt {
                let gap_days = (newest_mt - mt) / 86400;
                if gap_days >= 14 {
                    let f = &mut items[i].0;
                    f.ghost_twin = true;
                    f.s_twin = 25;
                    f.score = (f.score as u16 + 25).min(100) as u8;
                    f.twin_newer_path = newest_path.clone();
                    f.twin_gap_days = gap_days;
                    f.evidence = format!("幽灵旧分身(落后 {gap_days}d) · {}", f.evidence);
                }
            }
        }
    }
}

fn should_skip_walk_dir(name_low: &str) -> bool {
    name_low.starts_with('.') && name_low != ".cache"
        || SKIP_DIR_NAMES.contains(&name_low)
        || name_low.contains(".__td_bak_")
        || name_low.contains(".bak_migrate")
}

/// Runs the full universal cross-drive heuristic scan + declarative rulepack + ghost-twin pass.
pub fn scan_heuristic_all_drives(
    allowed_drives: &[String],
    exclusions: &[String],
    min_mb: u64,
    known_covered_paths: &[String],
    cancel: Option<&AtomicBool>,
) -> HeuristicScanStats {
    let t0 = Instant::now();
    let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let min_bytes = min_mb.max(20) * 1024 * 1024;
    let running_procs: Vec<String> = migrator::list_running_process_names()
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();

    let covered_norms: HashSet<String> = known_covered_paths
        .iter()
        .map(|p| native_cleanup::normalize_win_path_strict(Path::new(p)).trim_end_matches('\\').to_string())
        .collect();

    let mut candidates: Vec<(PathBuf, &'static str)> = Vec::new();
    let mut seen_cand: HashSet<String> = HashSet::new();
    let mut push_cand = |p: PathBuf, kind: &'static str| {
        if !drive_allowed(&p, allowed_drives) || native_cleanup::hits_user_exclusions(&p, exclusions) {
            return;
        }
        let norm = native_cleanup::normalize_win_path_strict(&p).trim_end_matches('\\').to_string();
        if norm.is_empty() || covered_norms.contains(&norm) || !seen_cand.insert(norm) {
            return;
        }
        if native_cleanup::is_reparse_point_path(&p) || !native_cleanup::is_safe_to_recycle(&p) {
            return;
        }
        candidates.push((p, kind));
    };

    // 1) `%LOCALAPPDATA%` & `%APPDATA%` generic patterns (`*-updater`, `*Updater`, `*.new-*`, semantic caches)
    for k in ["LOCALAPPDATA", "APPDATA"] {
        if let Ok(base) = std::env::var(k) {
            if let Ok(rd) = fs::read_dir(&base) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if !p.is_dir() { continue; }
                    let nl = ent.file_name().to_string_lossy().to_lowercase();
                    if is_updater_dir_name(&nl) {
                        push_cand(p, "updater");
                    } else if is_upgrade_leftover_name(&nl) {
                        push_cand(p, "upgrade_leftover");
                    } else if is_semantic_cache_dir(&nl) {
                        push_cand(p, "cache_dir");
                    } else if !should_skip_walk_dir(&nl) {
                        // One level deeper for generic `app\aha` / `app\Cache` / `app\versions`
                        if let Ok(rd2) = fs::read_dir(&p) {
                            for ent2 in rd2.flatten() {
                                let p2 = ent2.path();
                                if !p2.is_dir() { continue; }
                                let n2 = ent2.file_name().to_string_lossy().to_lowercase();
                                if is_semantic_cache_dir(&n2) {
                                    push_cand(p2, "cache_dir");
                                } else if is_upgrade_leftover_name(&n2) {
                                    push_cand(p2, "upgrade_leftover");
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2) Walk ALL fixed drives IN PARALLEL using Win32 FindFirstFileExW (zero per-entry metadata() syscall!)
    let drives_to_walk: Vec<String> = win_native::list_fixed_drives()
        .into_iter()
        .filter(|drv| drive_allowed(&PathBuf::from(format!("{drv}\\")), allowed_drives))
        .collect();
    let walk_deadline = Instant::now() + std::time::Duration::from_secs(6);
    let dirs_inspected_atom = std::sync::atomic::AtomicUsize::new(0);
    let di_ref = &dirs_inspected_atom;
    let mut drive_cands: Vec<Vec<(PathBuf, &'static str)>> = Vec::new();
    std::thread::scope(|scope| {
        let handles: Vec<_> = drives_to_walk
            .iter()
            .map(|drv| {
                scope.spawn(move || {
                    use std::os::windows::ffi::OsStrExt;
                    use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, MAX_PATH};
                    use windows_sys::Win32::Storage::FileSystem::{
                        FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW,
                        FindNextFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
                        FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
                    };
                    let mut local_cands = Vec::new();
                    let mut local_dirs = 0usize;
                    let is_c = drv.eq_ignore_ascii_case("C:");
                    let mut stack: Vec<(String, u8)> = vec![(format!("{drv}\\"), 0)];
                    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
                    while let Some((cur, depth)) = stack.pop() {
                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                            || Instant::now() >= walk_deadline
                            || local_dirs >= 2_500
                        {
                            break;
                        }
                        if depth >= 4 { continue; }
                        let pattern = if cur.ends_with('\\') { format!("{cur}*") } else { format!("{cur}\\*") };
                        let wpat: Vec<u16> = std::ffi::OsStr::new(&pattern)
                            .encode_wide()
                            .chain(std::iter::once(0))
                            .collect();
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
                        if h == INVALID_HANDLE_VALUE || h.is_null() { continue; }
                        loop {
                            let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(MAX_PATH as usize);
                            let name = String::from_utf16_lossy(&data.cFileName[..len]);
                            if name != "." && name != ".." {
                                let attrs = data.dwFileAttributes;
                                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
                                let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
                                if is_dir && !is_reparse {
                                    local_dirs += 1;
                                    let nl = name.to_lowercase();
                                    if !should_skip_walk_dir(&nl) && !(is_c && depth == 0 && nl == "users") {
                                        let full = if cur.ends_with('\\') {
                                            format!("{cur}{name}")
                                        } else {
                                            format!("{cur}\\{name}")
                                        };
                                        if is_upgrade_leftover_name(&nl) {
                                            local_cands.push((PathBuf::from(full), "upgrade_leftover"));
                                        } else if is_updater_dir_name(&nl) {
                                            local_cands.push((PathBuf::from(full), "updater"));
                                        } else if nl == "versions" {
                                            local_cands.push((PathBuf::from(full), "version_pkg"));
                                        } else if is_semantic_cache_dir(&nl) {
                                            local_cands.push((PathBuf::from(full), "cache_dir"));
                                        } else if depth < 3 {
                                            stack.push((full, depth + 1));
                                        }
                                    }
                                }
                            }
                            if local_dirs >= 2_500 || unsafe { FindNextFileW(h, &mut data) } == 0 {
                                break;
                            }
                        }
                        unsafe { FindClose(h) };
                    }
                    di_ref.fetch_add(local_dirs, Ordering::Relaxed);
                    local_cands
                })
            })
            .collect();
        for h in handles {
            if let Ok(c) = h.join() {
                drive_cands.push(c);
            }
        }
    });
    let dirs_inspected = dirs_inspected_atom.load(Ordering::Relaxed);
    for list in drive_cands {
        for (p, kind) in list {
            push_cand(p, kind);
        }
    }

    // 3) Include declarative community rulepack matches (zero personal paths in binary!)
    for rp_path in rulepack::scan_rulepack_hits(allowed_drives, exclusions) {
        push_cand(rp_path, "rulepack");
    }

    // Score candidates in parallel using bounded sampling
    let mut scored: Vec<(HeuristicFinding, u64, String)> = Vec::new();
    let cand_ref = &candidates;
    let rp_ref = &running_procs;
    let next_i = std::sync::atomic::AtomicUsize::new(0);
    let ni_ref = &next_i;
    std::thread::scope(|scope| {
        let workers = cand_ref.len().min(6).max(1);
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(move || {
                    let mut loc = Vec::new();
                    loop {
                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) { break; }
                        let idx = ni_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= cand_ref.len() { break; }
                        let (ref p, kind) = cand_ref[idx];
                        if let Some(res) = score_candidate(p, kind, now_secs, min_bytes, rp_ref, 1_500, 400, cancel) {
                            loc.push(res);
                        }
                    }
                    loc
                })
            })
            .collect();
        for h in handles {
            if let Ok(mut part) = h.join() {
                scored.append(&mut part);
            }
        }
    });

    // 4) Cross-drive Ghost-Twin duplicate pass (S4!)
    apply_ghost_twin_pass(&mut scored);

    // 5) Deduplicate nested child under an already-reported parent
    scored.sort_by(|a, b| a.0.path.len().cmp(&b.0.path.len()));
    let mut kept_prefixes: Vec<String> = Vec::new();
    let mut filtered = Vec::new();
    for item in scored {
        let pl = native_cleanup::normalize_win_path_strict(Path::new(&item.0.path)).trim_end_matches('\\').to_string();
        if kept_prefixes.iter().any(|kp| pl.starts_with(&format!("{kp}\\"))) {
            continue;
        }
        kept_prefixes.push(pl);
        filtered.push(item.0);
    }

    // Sort highest value first (ghost twins & high confidence prioritized alongside size)
    filtered.sort_by(|a, b| {
        let wa = (a.size_bytes / (1024 * 1024)).saturating_mul((a.score as u64).max(1));
        let wb = (b.size_bytes / (1024 * 1024)).saturating_mul((b.score as u64).max(1));
        wb.cmp(&wa)
    });
    filtered.truncate(120);

    let total_bytes = filtered.iter().map(|f| f.size_bytes).sum();
    HeuristicScanStats {
        findings: filtered,
        total_bytes,
        dirs_inspected,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
    }
}

/// Builds a strictly privacy-redacted structural dossier for the AI grey-zone judge.
/// When `include_names` is false (default!), omits child filenames completely and only shares numeric stats & extensions.
pub fn build_grey_zone_dossier_opts(f: &HeuristicFinding, include_names: bool) -> String {
    let safe_path = if include_names {
        engine::redact_username_in_text(&f.path)
    } else {
        let drv = Path::new(&f.path).to_string_lossy().chars().take(2).collect::<String>();
        format!("{drv}\\<已隐私脱敏目录>")
    };
    let mut child_count = 0usize;
    let mut top_children = Vec::new();
    if let Ok(rd) = fs::read_dir(&f.path) {
        let mut ents: Vec<(String, u64, bool)> = rd
            .flatten()
            .take(40)
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((e.file_name().to_string_lossy().into_owned(), if m.is_dir() { 0 } else { m.len() }, m.is_dir()))
            })
            .collect();
        child_count = ents.len();
        if include_names {
            ents.sort_by(|a, b| b.1.cmp(&a.1));
            for (nm, sz, is_d) in ents.into_iter().take(10) {
                if is_d {
                    top_children.push(format!("[DIR] {nm}"));
                } else {
                    top_children.push(format!("{nm} ({})", engine::fmt_bytes(sz)));
                }
            }
        }
    }
    let exts = f
        .top_exts
        .iter()
        .map(|(e, b)| format!("{e}={}", engine::fmt_bytes(*b)))
        .collect::<Vec<_>>()
        .join(", ");
    let sample_line = if include_names {
        format!("顶层样例(最多10项)：{}", top_children.join(" | "))
    } else {
        format!("顶层项数(已隐藏文件名)：{child_count} 项")
    };
    format!(
        "请判断该灰区目录是否为可安全隔离清理的缓存/残留，并严格输出 JSON：{{\"risk\":\"L1|L2|L3\",\"summary\":\"是什么\",\"advice\":\"清理/隔离/搬家/保留建议\"}}\n\
         路径(已脱敏)：{safe_path}\n\
         体积：{} · 文件数：{}\n\
         4维评分：{}/100 (语义={} 内容={} 停更={} 分身={})\n\
         停更天数：{} 天 · 无扩展名哈希块占比：{}%\n\
         幽灵旧分身：{}{}\n\
         顶层扩展名：{exts}\n\
         {sample_line}",
        engine::fmt_bytes(f.size_bytes),
        f.file_count,
        f.score,
        f.s_semantic,
        f.s_content,
        f.s_stale,
        f.s_twin,
        f.stale_days,
        f.hex_hash_pct,
        if f.ghost_twin { "是" } else { "否" },
        if f.ghost_twin { format!(" (更活跃副本领先 {} 天)", f.twin_gap_days) } else { String::new() },
    )
}

#[allow(dead_code)]
pub fn build_grey_zone_dossier(f: &HeuristicFinding) -> String {
    build_grey_zone_dossier_opts(f, false)
}

/// Offline deterministic judge when no online LLM API key is configured.
pub fn offline_grey_zone_verdict(f: &HeuristicFinding) -> String {
    let rec = if f.running_conflict {
        "检测到疑似同名进程运行中，请先完全退出对应软件后再放入「7 天隔离仓」。"
    } else if f.score >= 70 || f.ghost_twin {
        "高置信度可逆候选：建议先移入「7 天隔离仓」（0.1 ms 同盘零拷贝），正常使用一周无异常后再永久清空。"
    } else if f.score >= 45 {
        "灰区需核对：先点击「打开」查看内部文件；若确认非个人工程/聊天库，可试放入「7 天隔离仓」观察。"
    } else {
        "低置信度：建议默认保留，或先确认软件缓存设置。"
    };
    format!(
        "【离线判官 · 置信分 {}/100】\n判定依据：{}\n建议动作：{rec}",
        f.score, f.evidence
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_generic_caches_protects_code_and_detects_ghost_twins() {
        let base = std::env::temp_dir().join(format!("tidydrive_heur_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let ae_cache = base.join("VideoApp").join("Cache");
        let code_repo = base.join("MyProject");
        let updater = base.join("demo-app-updater");
        fs::create_dir_all(&ae_cache).unwrap();
        fs::create_dir_all(&code_repo).unwrap();
        fs::create_dir_all(&updater).unwrap();

        fs::write(ae_cache.join("frame01.aecache"), vec![1u8; 4096]).unwrap();
        fs::write(ae_cache.join("audio01.cfa"), vec![2u8; 2048]).unwrap();
        for i in 0..10 {
            fs::write(code_repo.join(format!("mod{i}.rs")), b"fn main() {}").unwrap();
        }
        fs::write(updater.join("installer.exe"), vec![3u8; 8192]).unwrap();

        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let f_cache = score_candidate(&ae_cache, "cache_dir", now, 1024, &[], 100, 1000, None).expect("cache must score");
        assert!(f_cache.0.score >= 55);
        assert!(score_candidate(&code_repo, "auto", now, 100, &[], 100, 1000, None).is_none(), "code repo must be blocked");
        let f_upd = score_candidate(&updater, "updater", now, 1024, &[], 100, 1000, None).expect("updater must score");
        assert_eq!(f_upd.0.kind_tag, "updater");
        assert!(f_upd.0.score >= 60);

        // Ghost-twin test: two "aha" cache dirs separated by 120 days -> older one gets S4 bonus!
        let old_aha = base.join("old_loc").join("aha");
        let new_aha = base.join("new_loc").join("aha");
        fs::create_dir_all(&old_aha).unwrap();
        fs::create_dir_all(&new_aha).unwrap();
        fs::write(old_aha.join("deadbeef0123456789abcdef"), vec![5u8; 4096]).unwrap();
        fs::write(new_aha.join("feedface0123456789abcdef"), vec![6u8; 4096]).unwrap();
        let mut a = score_candidate(&old_aha, "cache_dir", now, 1024, &[], 100, 1000, None).unwrap();
        let b = score_candidate(&new_aha, "cache_dir", now, 1024, &[], 100, 1000, None).unwrap();
        a.1 = now.saturating_sub(120 * 86400); // simulate 120 days older
        let mut list = vec![a, b];
        apply_ghost_twin_pass(&mut list);
        assert!(list[0].0.ghost_twin, "older twin must be flagged");
        assert_eq!(list[0].0.twin_gap_days, 120);
        assert!(!list[1].0.ghost_twin, "newest active copy must not be flagged as ghost twin");
        let dossier_strict = build_grey_zone_dossier_opts(&list[0].0, false);
        assert!(dossier_strict.contains("幽灵旧分身：是"));
        assert!(dossier_strict.contains("已隐藏文件名"));
        assert!(!dossier_strict.contains("deadbeef0123456789abcdef"), "strict dossier must omit raw child filenames");
        let dossier_named = build_grey_zone_dossier_opts(&list[0].0, true);
        assert!(dossier_named.contains("deadbeef0123456789abcdef"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn real_pc_heuristic_smoke_finds_candidates_without_hardcoding() {
        // Read-only diagnostic check on real machine (never deletes or modifies anything).
        let stats = scan_heuristic_all_drives(&[], &[], 200, &[], None);
        println!(
            "HEURISTIC_REAL_PC: findings={} total_gb={:.2} dirs={} ms={:.0}",
            stats.findings.len(),
            stats.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            stats.dirs_inspected,
            stats.elapsed_ms
        );
        for f in stats.findings.iter().take(12) {
            println!(
                "  [{} | twin={}] {:.2} GB | {} | {}",
                f.score,
                f.ghost_twin,
                f.size_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                f.path,
                f.evidence
            );
        }
    }
}
