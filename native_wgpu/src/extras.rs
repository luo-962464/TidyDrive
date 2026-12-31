//! Native Rust feature parity modules matching GitHub TidyDrive README:
//! - Same-volume NTFS zero-loss hardlink deduplication (`CreateHardLinkW` + atomic swap)
//! - Downloads / Desktop smart archiving (conflict renaming `name (1).ext`, zero overwrite)
//! - 7 dev/AI environment variable redirection (`HKCU\Environment` + `WM_SETTINGCHANGE`)
//! - "Who stole my space" snapshot delta detector
//! - Lightweight persistent operation ledger (`native_ledger.tsv`)

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, KEY_WRITE, REG_EXPAND_SZ, REG_SZ,
};

use crate::atomic_io;
use crate::engine::{self, SnapshotFrame};
use crate::native_cleanup;

#[link(name = "kernel32")]
extern "system" {
    fn CreateHardLinkW(
        lp_file_name: *const u16,
        lp_existing_file_name: *const u16,
        lp_security_attributes: *mut core::ffi::c_void,
    ) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn SendMessageTimeoutW(
        hwnd: *mut core::ffi::c_void,
        msg: u32,
        wparam: usize,
        lparam: *const u16,
        fu_flags: u32,
        u_timeout: u32,
        lpdw_result: *mut usize,
    ) -> isize;
}

const HWND_BROADCAST: isize = 0xffff;
const WM_SETTINGCHANGE: u32 = 0x001A;
const SMTO_ABORTIFHUNG: u32 = 0x0002;

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

// ─── 1. Same-volume NTFS Zero-Loss Hardlink Deduplication ───

#[allow(dead_code)]
fn hardlink_journal_path() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var("LOCALAPPDATA").ok()?).join("TidyDrive");
    let _ = fs::create_dir_all(&base);
    Some(base.join("hardlink_txn.tsv"))
}

fn record_hardlink_txn(journal: &Path, id: &str, dup: &str, tmp_bak: &str, tmp_link: &str) -> Result<(), String> {
    let line = format!(
        "{}\t{}\t{}\t{}\n",
        dup.replace(['\t', '\r', '\n'], " "),
        tmp_bak.replace(['\t', '\r', '\n'], " "),
        tmp_link.replace(['\t', '\r', '\n'], " "),
        id.replace(['\t', '\r', '\n'], " "),
    );
    crate::atomic_io::append_line_locked(journal, &line)
}

fn clear_hardlink_txn_by_id(journal: &Path, id: &str) {
    let _ = crate::atomic_io::with_file_lock(journal, 4000, || {
        let Ok(txt) = fs::read_to_string(journal) else { return; };
        let mut keep = String::new();
        for ln in txt.lines() {
            let cols: Vec<&str> = ln.split('\t').collect();
            let row_id = cols.get(3).copied().unwrap_or("");
            if !row_id.is_empty() && row_id != id {
                keep.push_str(ln);
                keep.push('\n');
            }
        }
        if keep.is_empty() {
            let _ = fs::remove_file(journal);
        } else {
            let _ = crate::atomic_io::write_text_atomic(journal, &keep);
        }
    });
}

/// Self-heals interrupted hardlink swaps recorded in `hardlink_txn.tsv` (W3):
/// if power failed after `rename(dup, tmp_bak)` and before `rename(tmp_link, dup)`, restores `dup`.
pub fn recover_interrupted_hardlinks_at(journal: &Path) -> usize {
    let Ok(txt) = fs::read_to_string(journal) else { return 0; };
    let mut healed = 0usize;
    let mut unresolved = String::new();
    for line in txt.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 3 { continue; }
        let dup = Path::new(cols[0]);
        let bak = Path::new(cols[1]);
        let tmp = Path::new(cols[2]);
        if !dup.exists() && bak.is_file() {
            if crate::atomic_io::rename_no_replace(bak, dup, 5).is_ok() {
                healed += 1;
                if tmp.is_file() { let _ = fs::remove_file(tmp); }
            } else {
                unresolved.push_str(line);
                unresolved.push('\n');
            }
        } else {
            if tmp.is_file() { let _ = fs::remove_file(tmp); }
            if dup.exists() && bak.is_file() { let _ = fs::remove_file(bak); }
        }
    }
    if unresolved.is_empty() {
        let _ = fs::remove_file(journal);
    } else {
        let _ = crate::atomic_io::write_text_atomic(journal, &unresolved);
    }
    healed
}

pub fn recover_interrupted_hardlinks() -> usize {
    hardlink_journal_path()
        .map(|p| recover_interrupted_hardlinks_at(&p))
        .unwrap_or(0)
}

#[allow(dead_code)]
pub fn merge_duplicate_hardlink_opts(keep_path: &str, dup_path: &str, exclusions: &[String], dry_run: bool) -> Result<u64, String> {
    let keep = Path::new(keep_path);
    let dup = Path::new(dup_path);
    if !exclusions.is_empty() && (native_cleanup::hits_user_exclusions(keep, exclusions) || native_cleanup::hits_user_exclusions(dup, exclusions)) {
        return Err("命中用户保护白名单，已拦截硬链合体".into());
    }
    if dry_run {
        if !keep.is_file() || !dup.is_file() { return Err("源文件或副本不存在".into()); }
        if native_cleanup::is_reparse_point_path(keep) || native_cleanup::is_reparse_point_path(dup) {
            return Err("源文件或副本是软连接/联接点，已拦截硬链合并".into());
        }
        if !native_cleanup::is_safe_to_recycle(dup) {
            return Err("副本路径命中安全保护名单，已拦截".into());
        }
        let km = fs::metadata(keep).map_err(|e| format!("读取主文件失败: {e}"))?;
        let dm = fs::metadata(dup).map_err(|e| format!("读取副本失败: {e}"))?;
        if km.len() != dm.len() { return Err("文件体积不一致，拒绝硬链接替换".into()); }
        if crate::sha256::sha256_file(keep)? != crate::sha256::sha256_file(dup)? {
            return Err("文件内容 SHA-256 不一致（同大小不同内容），已硬阻断以防丢数据".into());
        }
        return Ok(dm.len());
    }
    merge_duplicate_hardlink_guarded(keep_path, dup_path, exclusions)
}

#[allow(dead_code)]
pub fn merge_duplicate_hardlink(keep_path: &str, dup_path: &str) -> Result<u64, String> {
    merge_duplicate_hardlink_guarded(keep_path, dup_path, &[])
}

pub fn merge_duplicate_hardlink_guarded(keep_path: &str, dup_path: &str, exclusions: &[String]) -> Result<u64, String> {
    let keep = Path::new(keep_path);
    let dup = Path::new(dup_path);
    if !keep.is_file() || !dup.is_file() {
        return Err("源文件或副本不存在".into());
    }
    if !exclusions.is_empty() && (native_cleanup::hits_user_exclusions(keep, exclusions) || native_cleanup::hits_user_exclusions(dup, exclusions)) {
        return Err("命中用户保护白名单，已拦截硬链合体".into());
    }
    if native_cleanup::is_reparse_point_path(keep) || native_cleanup::is_reparse_point_path(dup) {
        return Err("源文件或副本是软连接/联接点，已拦截硬链合并".into());
    }
    if keep_path.eq_ignore_ascii_case(dup_path) {
        return Err("保留路径与副本路径相同".into());
    }
    let dl = dup_path.to_lowercase();
    if dl.contains(".__td_bak_") || dl.contains(".bak_migrate") || dl.contains(".restoring_") || dl.contains(".restored_old_") {
        return Err("副本位于搬家备份目录中，禁止硬链替换".into());
    }
    if !native_cleanup::is_safe_to_recycle(dup) {
        return Err("副本路径命中安全保护名单，已拦截".into());
    }
    let kn = native_cleanup::normalize_win_path_strict(keep);
    let dn = native_cleanup::normalize_win_path_strict(dup);
    if kn.starts_with(r"\\") || dn.starts_with(r"\\") {
        return Err("网络 UNC 路径不支持硬链接合体".into());
    }
    let kd = kn.get(..2).unwrap_or("");
    let dd = dn.get(..2).unwrap_or("");
    if kd.len() != 2 || !kd.as_bytes()[0].is_ascii_alphabetic() || kd != dd {
        return Err("硬链接合体仅支持同一磁盘卷（跨盘请改用回收站）".into());
    }
    if let (Some(ki), Some(di)) = (engine::file_link_identity(keep), engine::file_link_identity(dup)) {
        if ki == di {
            return Err("两个路径已经是同一物理硬链接，无需重复合体".into());
        }
    }
    let km = fs::metadata(keep).map_err(|e| format!("读取主文件失败: {e}"))?;
    let dm = fs::metadata(dup).map_err(|e| format!("读取副本失败: {e}"))?;
    if km.len() != dm.len() {
        return Err("文件体积不一致，拒绝硬链接替换".into());
    }
    // P0-1: Always verify FULL SHA-256 content equality before replacing any file!
    let kh = crate::sha256::sha256_file(keep)?;
    let dh = crate::sha256::sha256_file(dup)?;
    if kh != dh {
        return Err("文件内容 SHA-256 不一致（同大小不同内容），已硬阻断以防丢数据".into());
    }
    let dm2 = fs::metadata(dup).map_err(|e| format!("复核副本状态失败: {e}"))?;
    if dm2.len() != dm.len() || dm2.modified().ok() != dm.modified().ok() {
        return Err("副本在校验期间发生变更，已安全中止硬链合体".into());
    }
    let saved = dm.len();
    let parent = dup.parent().ok_or("无法获取副本目录")?;
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let txn_id = format!("hl_{}_{ts}", std::process::id());
    let tmp_link = parent.join(format!(".td_hl_tmp_{ts}"));
    let tmp_bak = parent.join(format!(".td_hl_bak_{ts}"));

    let wl = to_wide(&tmp_link.to_string_lossy());
    let wk = to_wide(keep_path);
    if unsafe { CreateHardLinkW(wl.as_ptr(), wk.as_ptr(), std::ptr::null_mut()) } == 0 {
        return Err("CreateHardLinkW 失败（可能非 NTFS 卷或无权限）".into());
    }

    // Move original duplicate aside, record durable multi-entry WAL journal (W3), swap hardlink in, then clear.
    let jpath = hardlink_journal_path();
    if let Some(jp) = &jpath {
        let _ = record_hardlink_txn(jp, &txn_id, dup_path, &tmp_bak.to_string_lossy(), &tmp_link.to_string_lossy());
    }
    if let Err(e) = crate::atomic_io::rename_no_replace(dup, &tmp_bak, 6) {
        if let Some(jp) = &jpath { clear_hardlink_txn_by_id(jp, &txn_id); }
        let _ = fs::remove_file(&tmp_link);
        return Err(format!("无法替换副本（可能被占用）: {e}"));
    }
    if let Err(e) = crate::atomic_io::rename_no_replace(&tmp_link, dup, 6) {
        let rb_ok = crate::atomic_io::rename_no_replace(&tmp_bak, dup, 6).is_ok();
        let _ = fs::remove_file(&tmp_link);
        if rb_ok {
            if let Some(jp) = &jpath { clear_hardlink_txn_by_id(jp, &txn_id); }
            return Err(format!("硬链接原子切换失败，已回滚: {e}"));
        }
        return Err(format!("严重错误：硬链接切换及回滚均失败（{e}），原文件保留在 {}", tmp_bak.display()));
    }
    if fs::remove_file(&tmp_bak).is_ok() {
        if let Some(jp) = &jpath { clear_hardlink_txn_by_id(jp, &txn_id); }
    }
    let _ = dm.file_attributes();
    append_ledger("硬链合体", dup_path, saved, "同盘 NTFS 零损合并（SHA-256 已校验）");
    Ok(saved)
}

// ─── 2. Smart Archiving (Downloads / Desktop, zero overwrite) ───

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ArchiveMove {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub category: &'static str,
    pub size_bytes: u64,
}

fn archive_bucket(ext: &str) -> &'static str {
    match ext {
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "csv" | "epub" => "01_文档资料",
        "exe" | "msi" | "msix" | "msixbundle" | "appx" | "dmg" | "pkg" => "02_安装包",
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" | "iso" => "03_压缩包",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg" | "mp4" | "mkv" | "mov" | "avi" | "webm" | "mp3" | "wav" | "flac" => "04_图片影音",
        "py" | "rs" | "js" | "ts" | "json" | "yaml" | "yml" | "toml" | "sql" | "db" | "sqlite" | "xml" | "ipynb" | "html" | "css" => "05_代码与数据",
        _ => "06_其它",
    }
}

fn unique_dest_path(target_dir: &Path, filename: &str) -> PathBuf {
    let cand = target_dir.join(filename);
    if !cand.exists() {
        return cand;
    }
    let p = Path::new(filename);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(filename);
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("");
    for i in 1..10_000 {
        let next_name = if ext.is_empty() {
            format!("{stem} ({i})")
        } else {
            format!("{stem} ({i}).{ext}")
        };
        let next = target_dir.join(next_name);
        if !next.exists() {
            return next;
        }
    }
    cand
}

pub fn preview_smart_archive_filtered_cat(dir: &Path, exclusions: &[String], min_age_days: u64, only_category: Option<&str>) -> Vec<ArchiveMove> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new(); };
    let cutoff = if min_age_days > 0 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs().saturating_sub(min_age_days * 86400))
            .unwrap_or(0)
    } else {
        u64::MAX
    };
    let mut plan = Vec::new();
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_file() || native_cleanup::is_reparse_point_path(&p) || native_cleanup::hits_user_exclusions(&p, exclusions) {
            continue;
        }
        let fname = ent.file_name().to_string_lossy().into_owned();
        if fname.starts_with('.')
            || fname.eq_ignore_ascii_case("desktop.ini")
            || fname.eq_ignore_ascii_case("thumbs.db")
        {
            continue;
        }
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
        let cat = archive_bucket(&ext);
        if only_category.is_some_and(|c| c != cat) {
            continue;
        }
        let Ok(meta) = ent.metadata() else { continue; };
        if cutoff < u64::MAX {
            let mt = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(u64::MAX);
            if mt > cutoff {
                continue;
            }
        }
        let dst_dir = dir.join(cat);
        let dst = unique_dest_path(&dst_dir, &fname);
        plan.push(ArchiveMove { src: p, dst, category: cat, size_bytes: meta.len() });
    }
    plan.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    plan.truncate(200);
    plan
}

pub fn preview_smart_archive_filtered(dir: &Path, exclusions: &[String], min_age_days: u64) -> Vec<ArchiveMove> {
    preview_smart_archive_filtered_cat(dir, exclusions, min_age_days, None)
}

#[allow(dead_code)]
pub fn preview_smart_archive(dir: &Path) -> Vec<ArchiveMove> {
    preview_smart_archive_filtered(dir, &[], 0)
}

#[allow(dead_code)]
pub fn execute_smart_archive(dir: &Path) -> Result<(usize, u64), String> {
    execute_smart_archive_selected(dir, &HashSet::new(), None)
}

pub fn execute_smart_archive_selected_filtered(
    dir: &Path,
    exclusions: &[String],
    min_age_days: u64,
    excluded_srcs: &HashSet<PathBuf>,
    only_category: Option<&str>,
) -> Result<(usize, u64, usize), String> {
    let plan: Vec<ArchiveMove> = preview_smart_archive_filtered_cat(dir, exclusions, min_age_days, only_category)
        .into_iter()
        .filter(|m| !excluded_srcs.contains(&m.src))
        .collect();
    if plan.is_empty() {
        return Err("没有可归档的已勾选项".into());
    }
    let mut moved = 0usize;
    let mut total_b = 0u64;
    let mut skipped = 0usize;
    for mv in plan {
        if native_cleanup::is_reparse_point_path(&mv.src) || native_cleanup::hits_user_exclusions(&mv.src, exclusions) {
            skipped += 1;
            continue;
        }
        if let Some(parent) = mv.dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut moved_ok = false;
        let mut last_err = String::new();
        let fname = mv.src.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut dst_cand = unique_dest_path(mv.dst.parent().unwrap_or(dir), &fname);
        for _ in 0..5 {
            match atomic_io::rename_no_replace(&mv.src, &dst_cand, 3) {
                Ok(()) => { moved_ok = true; break; }
                Err(e) => {
                    last_err = e;
                    dst_cand = unique_dest_path(mv.dst.parent().unwrap_or(dir), &fname);
                }
            }
        }
        if moved_ok {
            moved += 1;
            total_b = total_b.saturating_add(mv.size_bytes);
            append_ledger_status(
                "智能归档",
                &mv.src.to_string_lossy(),
                mv.size_bytes,
                &format!("dest={}", dst_cand.display()),
                "ok",
            );
        } else {
            skipped += 1;
            append_ledger_status("智能归档", &mv.src.to_string_lossy(), mv.size_bytes, &last_err, "error");
        }
    }
    Ok((moved, total_b, skipped))
}

#[allow(dead_code)]
pub fn execute_smart_archive_selected(
    dir: &Path,
    excluded_srcs: &HashSet<PathBuf>,
    only_category: Option<&str>,
) -> Result<(usize, u64), String> {
    let (m, b, _) = execute_smart_archive_selected_filtered(dir, &[], 0, excluded_srcs, only_category)?;
    Ok((m, b))
}

// ─── 3. New-PC Anti-Bloat: 7 Dev/AI Env Var Redirects (HKCU\Environment) ───

#[derive(Debug, Clone)]
pub struct EnvRedirectStatus {
    pub var_name: &'static str,
    pub label: &'static str,
    pub rel_dir: &'static str,
    pub current_value: String,
    pub on_data_drive: bool,
}

pub const ENV_SPECS: &[(&str, &str, &str)] = &[
    ("UV_CACHE_DIR", "uv 依赖缓存", "DevCache\\uv"),
    ("PIP_CACHE_DIR", "pip 包缓存", "DevCache\\pip"),
    ("NPM_CONFIG_CACHE", "npm 包缓存", "DevCache\\npm"),
    ("HF_HOME", "HuggingFace 模型缓存", "AIModels\\huggingface"),
    ("OLLAMA_MODELS", "Ollama 模型库", "AIModels\\ollama"),
    ("CARGO_HOME", "Cargo 缓存", "DevCache\\cargo"),
    ("GRADLE_USER_HOME", "Gradle 缓存", "DevCache\\gradle"),
];

pub fn get_env_redirect_statuses() -> Vec<EnvRedirectStatus> {
    let mut out = Vec::new();
    let wsub = to_wide("Environment");
    let mut hkey: HKEY = std::ptr::null_mut();
    let opened = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wsub.as_ptr(), 0, KEY_READ, &mut hkey) } == 0;

    for &(var_name, label, rel_dir) in ENV_SPECS {
        let mut val = String::new();
        if opened {
            let wname = to_wide(var_name);
            let mut dtype: u32 = 0;
            let mut buf = vec![0u16; 512];
            let mut size = (buf.len() * 2) as u32;
            let rc = unsafe {
                RegQueryValueExW(
                    hkey,
                    wname.as_ptr(),
                    std::ptr::null(),
                    &mut dtype,
                    buf.as_mut_ptr() as *mut u8,
                    &mut size,
                )
            };
            if rc == 0 && (dtype == REG_SZ || dtype == REG_EXPAND_SZ) {
                let words = (size as usize) / 2;
                let end = buf[..words.min(buf.len())].iter().position(|&c| c == 0).unwrap_or(words.min(buf.len()));
                val = String::from_utf16_lossy(&buf[..end]).trim().to_string();
            }
        }
        let on_data_drive = val.len() >= 2 && val.as_bytes()[1] == b':' && !val.to_lowercase().starts_with("c:");
        out.push(EnvRedirectStatus { var_name, label, rel_dir, current_value: val, on_data_drive });
    }
    if opened {
        unsafe { RegCloseKey(hkey) };
    }
    out
}

fn write_hkcu_env_vars(pairs: &[(&str, String)]) -> Result<usize, String> {
    let wsub = to_wide("Environment");
    let mut hkey: HKEY = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wsub.as_ptr(), 0, KEY_WRITE | KEY_READ, &mut hkey) } != 0 {
        return Err("无法打开 HKCU\\Environment 注册表项".into());
    }
    let mut changed = 0usize;
    for (var_name, dest) in pairs {
        let _ = fs::create_dir_all(dest);
        let wname = to_wide(var_name);
        let wval = to_wide(dest);
        let rc = unsafe {
            RegSetValueExW(hkey, wname.as_ptr(), 0, REG_SZ, wval.as_ptr() as *const u8, (wval.len() * 2) as u32)
        };
        if rc == 0 {
            std::env::set_var(var_name, dest);
            changed += 1;
        }
    }
    unsafe { RegCloseKey(hkey) };
    if changed > 0 {
        let env_w = to_wide("Environment");
        let mut res: usize = 0;
        unsafe {
            let _ = SendMessageTimeoutW(
                HWND_BROADCAST as *mut core::ffi::c_void,
                WM_SETTINGCHANGE,
                0,
                env_w.as_ptr(),
                SMTO_ABORTIFHUNG,
                2000,
                &mut res,
            );
        }
    }
    Ok(changed)
}

pub fn apply_env_redirects(target_drive: &str) -> Result<usize, String> {
    let drv = target_drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    if drv == "C:" || drv.len() != 2 || !drv.ends_with(':') || !drv.as_bytes()[0].is_ascii_alphabetic() {
        return Err("防爆重定向目标必须是有效数据盘（禁止选 C 盘）".into());
    }
    let pairs: Vec<(&str, String)> = ENV_SPECS.iter().map(|&(v, _, rel)| (v, format!("{drv}\\{rel}"))).collect();
    let changed = write_hkcu_env_vars(&pairs)?;
    append_ledger("防爆重定向", &format!("{drv}\\"), 0, &format!("批量设置 {changed} 项环境变量"));
    Ok(changed)
}

#[derive(Debug, Clone)]
pub struct PreMountStatus {
    pub id: &'static str,
    pub name: &'static str,
    pub src_path: String,
    pub dst_rel: &'static str,
    pub state: &'static str, // "already_linked" | "ready_to_premount" | "has_existing_data"
}

pub fn get_premount_statuses() -> Vec<PreMountStatus> {
    crate::migrator::premount_specs()
        .into_iter()
        .map(|s| {
            let state = if crate::migrator::is_reparse_point(&s.src) {
                "already_linked"
            } else if s.src.exists() {
                "has_existing_data"
            } else {
                "ready_to_premount"
            };
            PreMountStatus {
                id: s.id,
                name: s.name,
                src_path: s.src.to_string_lossy().into_owned(),
                dst_rel: s.rel_dst,
                state,
            }
        })
        .collect()
}

#[allow(dead_code)]
pub fn apply_single_env_redirect_opts(var_name: &str, target_drive: &str, dry_run: bool) -> Result<String, String> {
    let drv = target_drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    if drv == "C:" || drv.len() != 2 || !drv.ends_with(':') {
        return Err("请选择有效数据盘（禁止选 C 盘）".into());
    }
    let &(_, _, rel_dir) = ENV_SPECS.iter().find(|&&(v, _, _)| v == var_name).ok_or("未知环境变量规格")?;
    let dest = format!("{drv}\\{rel_dir}");
    if dry_run {
        return Ok(dest);
    }
    let changed = write_hkcu_env_vars(&[(var_name, dest.clone())])?;
    if changed == 0 {
        return Err(format!("写入 {var_name} 失败"));
    }
    append_ledger("单项重定向", &dest, 0, &format!("设置 {var_name}={dest}"));
    Ok(dest)
}

pub fn apply_single_env_redirect(var_name: &str, target_drive: &str) -> Result<String, String> {
    apply_single_env_redirect_opts(var_name, target_drive, false)
}

// ─── 4. "Who Stole My Space" Snapshot Delta Detector ───

#[derive(Debug, Clone)]
pub struct SpaceSuspect {
    pub label: &'static str,
    pub path: String,
    pub size_bytes: u64,
    pub diagnosis: &'static str,
    pub action_kind: &'static str, // "cleanup" | "migrate" | "inspect"
    pub severity: &'static str,    // "high" | "medium" | "info"
}

pub fn classify_bloat_culprit(path_str: &str) -> (&'static str, &'static str) {
    let low = path_str.to_lowercase();
    if low.contains("crashdump") || low.contains("minidump") || low.ends_with(".dmp") {
        ("疑似软件或系统崩溃转储 (.dmp) 暴涨", "cleanup")
    } else if low.contains("docker") || low.contains("vhdx") {
        ("Docker / WSL 虚拟磁盘镜像膨胀", "migrate")
    } else if low.contains("temp") || low.contains("d3dscache") || low.contains("dxcache") || low.contains("cache") {
        ("临时文件或渲染/编译缓存堆积", "cleanup")
    } else if low.contains(".ollama") || low.contains("huggingface") || low.contains("\\uv") || low.contains("\\pip") {
        ("AI 模型权重或开发包缓存增长", "migrate")
    } else if low.contains("wechat") || low.contains("xwechat") || low.contains("tencent") || low.contains("jianying") || low.contains("larkshell") {
        ("聊天媒体或剪辑工程目录增长", "migrate")
    } else {
        ("目录体积显著增长，建议下钻核验", "inspect")
    }
}

pub fn scan_sudden_bloat_suspects(drive: &str) -> Vec<SpaceSuspect> {
    if !drive.eq_ignore_ascii_case("C:") {
        return Vec::new();
    }
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let roam = std::env::var("APPDATA").unwrap_or_default();
    let specs = [
        ("CrashDumps 崩溃转储", PathBuf::from(&local).join("CrashDumps"), "软件闪退遗留的大型 .dmp 转储文件，可安全清理", "cleanup"),
        ("Windows Minidump", PathBuf::from(r"C:\Windows\Minidump"), "系统蓝屏小转储记录目录", "inspect"),
        ("用户 Temp 临时目录", PathBuf::from(&local).join("Temp"), "安装解包/软件运行时积累的热临时文件", "cleanup"),
        ("剪映渲染代理缓存", PathBuf::from(&local).join(r"JianyingPro\User Data\Cache"), "剪映高清代理与预览缓存，可清理或搬往数据盘", "cleanup"),
        ("Docker WSL 虚拟磁盘", PathBuf::from(&local).join(r"Docker\wsl"), "Docker/WSL 镜像文件持续增长大户，适合整盘搬家", "migrate"),
        ("飞书离线资源缓存", PathBuf::from(&roam).join(r"LarkShell\aha"), "飞书静态/图片离线缓存（清理不丢聊天记录）", "cleanup"),
        ("Windows 更新下载缓存", PathBuf::from(r"C:\Windows\SoftwareDistribution\Download"), "已下载的 Windows 系统更新包缓存", "inspect"),
    ];
    let mut out = Vec::new();
    for (label, p, diag, act) in specs {
        if !p.is_dir() { continue; }
        let m = crate::win_native::measure_dir_fast(&p, 3_500);
        if m.total_bytes >= 32 * 1024 * 1024 {
            let severity = if m.total_bytes >= 2 * 1024 * 1024 * 1024 {
                "high"
            } else if m.total_bytes >= 500 * 1024 * 1024 {
                "medium"
            } else {
                "info"
            };
            out.push(SpaceSuspect {
                label,
                path: p.to_string_lossy().into_owned(),
                size_bytes: m.total_bytes,
                diagnosis: diag,
                action_kind: act,
                severity,
            });
        }
    }
    out.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    out
}

fn norm_snap_key(raw: &str) -> String {
    let trimmed = raw.trim().replace('/', "\\");
    let no_drv = if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
        trimmed[2..].trim_start_matches('\\')
    } else {
        trimmed.trim_start_matches('\\')
    };
    no_drv.trim_end_matches('\\').to_lowercase()
}

pub fn detect_space_thieves_between(frames: &[SnapshotFrame], base_idx: usize, curr_idx: usize) -> Vec<(String, u64, u64, i128)> {
    if frames.len() < 2 || base_idx >= frames.len() || curr_idx >= frames.len() || base_idx == curr_idx {
        return Vec::new();
    }
    let prev = &frames[base_idx];
    let curr = &frames[curr_idx];
    let mut pmap: HashMap<String, u64> = HashMap::with_capacity(prev.top_entries.len());
    for (k, v) in &prev.top_entries {
        let nk = norm_snap_key(k);
        pmap.entry(nk).and_modify(|cur| *cur = (*cur).max(*v)).or_insert(*v);
    }
    let mut rows = Vec::new();
    for (k, cv) in &curr.top_entries {
        let nk = norm_snap_key(k);
        let pv = pmap.get(&nk).copied().unwrap_or(0);
        let d = *cv as i128 - pv as i128;
        if d.abs() >= 1024 * 1024 {
            rows.push((k.clone(), pv, *cv, d));
        }
    }
    rows.sort_by(|a, b| b.3.cmp(&a.3));
    rows
}

// ─── 5. Persistent Local Operation Ledger (native_ledger.tsv) ───

#[derive(Debug, Clone)]
pub struct LedgerEntry {
    pub ts_secs: u64,
    pub op: String,
    pub target: String,
    pub bytes: u64,
    pub note: String,
    pub status: String,
}

fn ledger_path() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("TidyDrive");
    let _ = fs::create_dir_all(&dir);
    Some(dir.join("native_ledger.tsv"))
}

pub fn append_ledger_status(op: &str, target: &str, bytes: u64, note: &str, status: &str) {
    if cfg!(test) {
        return;
    }
    let Some(fp) = ledger_path() else { return; };
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
    let line = format!("{ts}\t{}\t{}\t{bytes}\t{}\t{}\n", clean(op), clean(target), clean(note), clean(status));
    let _ = crate::atomic_io::append_line_locked(&fp, &line);
    // Lightweight rotation if ledger grows beyond 5000 lines
    if fs::metadata(&fp).map(|m| m.len() > 1_200_000).unwrap_or(false) {
        let _ = crate::atomic_io::with_file_lock(&fp, 4000, || {
            if let Ok(txt) = fs::read_to_string(&fp) {
                let lines: Vec<&str> = txt.lines().collect();
                if lines.len() > 5000 {
                    let keep = lines[lines.len() - 4000..].join("\n") + "\n";
                    let _ = crate::atomic_io::write_text_atomic(&fp, &keep);
                }
            }
        });
    }
}

pub fn append_ledger(op: &str, target: &str, bytes: u64, note: &str) {
    append_ledger_status(op, target, bytes, note, "ok");
}

pub fn load_ledger(limit: usize) -> Vec<LedgerEntry> {
    let Some(fp) = ledger_path() else { return Vec::new(); };
    let Ok(txt) = fs::read_to_string(fp) else { return Vec::new(); };
    let mut out = Vec::new();
    for line in txt.lines().rev().take(limit) {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() >= 5 {
            out.push(LedgerEntry {
                ts_secs: p[0].parse().unwrap_or(0),
                op: p[1].into(),
                target: p[2].into(),
                bytes: p[3].parse().unwrap_or(0),
                note: p[4].into(),
                status: p.get(5).copied().unwrap_or("ok").into(),
            });
        }
    }
    out
}

pub fn format_rel(ts: u64) -> String {
    engine::format_ts_relative(ts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardlink_merge_keeps_both_paths_readable() {
        let base = std::env::temp_dir().join("tidydrive_hl_test_v23");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let a = base.join("keep.bin");
        let b = base.join("dup.bin");
        let payload = vec![42u8; 8192];
        fs::write(&a, &payload).unwrap();
        fs::write(&b, &payload).unwrap();

        let saved = merge_duplicate_hardlink(&a.to_string_lossy(), &b.to_string_lossy()).expect("hardlink ok");
        assert_eq!(saved, 8192);
        assert_eq!(fs::read(&a).unwrap(), payload);
        assert_eq!(fs::read(&b).unwrap(), payload);
        // Same-inode repeat must be refused cleanly
        assert!(merge_duplicate_hardlink(&a.to_string_lossy(), &b.to_string_lossy()).is_err());

        // P0-1: same size, DIFFERENT content MUST be hard-blocked!
        let c = base.join("same_size_diff.bin");
        let mut diff_payload = payload.clone();
        diff_payload[4096] ^= 0xFF;
        fs::write(&c, &diff_payload).unwrap();
        assert!(merge_duplicate_hardlink(&a.to_string_lossy(), &c.to_string_lossy()).is_err());
        assert_eq!(fs::read(&c).unwrap(), diff_payload, "differing file must remain untouched");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn smart_archive_renames_on_conflict_without_overwrite() {
        let base = std::env::temp_dir().join("tidydrive_archive_test_v23");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("01_文档资料")).unwrap();
        fs::write(base.join("01_文档资料").join("note.pdf"), b"existing").unwrap();
        fs::write(base.join("note.pdf"), b"incoming").unwrap();
        fs::write(base.join("pic.png"), b"img").unwrap();

        let plan = preview_smart_archive(&base);
        assert_eq!(plan.len(), 2);
        let (moved, _) = execute_smart_archive(&base).expect("archive ok");
        assert_eq!(moved, 2);
        assert_eq!(fs::read(base.join("01_文档资料").join("note.pdf")).unwrap(), b"existing");
        assert_eq!(fs::read(base.join("01_文档资料").join("note (1).pdf")).unwrap(), b"incoming");
        assert!(base.join("04_图片影音").join("pic.png").is_file());
        // R-1: verify execute_smart_archive_selected_filtered respects exclusions & keeps protected file untouched
        let prot = base.join("keep_me.pdf");
        fs::write(&prot, b"secret").unwrap();
        let excl = vec![prot.to_string_lossy().into_owned()];
        assert!(execute_smart_archive_selected_filtered(&base, &excl, 0, &HashSet::new(), None).is_err());
        assert!(prot.is_file(), "R-1: excluded file must NEVER be moved by execute_smart_archive_selected_filtered");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn env_statuses_list_all_seven_vars_and_thief_detector_works() {
        let list = get_env_redirect_statuses();
        assert_eq!(list.len(), 7);
        assert!(apply_single_env_redirect("PIP_CACHE_DIR", "C:").is_err());

        let f0 = SnapshotFrame {
            drive: "C:".into(),
            ts_secs: 100,
            total_bytes: 1000,
            used_bytes: 500,
            free_bytes: 500,
            top_entries: vec![("Users".into(), 10 * 1024 * 1024), ("Temp".into(), 2 * 1024 * 1024)],
        };
        let f1 = SnapshotFrame {
            drive: "C:".into(),
            ts_secs: 200,
            total_bytes: 1000,
            used_bytes: 700,
            free_bytes: 300,
            top_entries: vec![("Users".into(), 80 * 1024 * 1024), ("Temp".into(), 2 * 1024 * 1024)],
        };
        let res = detect_space_thieves_between(&[f0, f1], 0, 1);
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].0, "Users");
        assert_eq!(res[0].3, 70 * 1024 * 1024);
        assert_eq!(classify_bloat_culprit(r"C:\Docker\ext4.vhdx").1, "migrate");
        assert_eq!(classify_bloat_culprit(r"C:\Users\Demo\AppData\Local\CrashDumps").1, "cleanup");
        // Smart archive fallback "06_其它" + dry-run env redirect + hardlink exclusion guard
        assert_eq!(archive_bucket("xyzbin"), "06_其它");
        let dry_env = apply_single_env_redirect_opts("PIP_CACHE_DIR", "D:", true).expect("dry-run env ok");
        assert!(dry_env.starts_with("D:\\"));
        let d_hl = std::env::temp_dir().join(format!("tidydrive_hl_excl_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d_hl);
        fs::create_dir_all(&d_hl).unwrap();
        let f_a = d_hl.join("a.bin");
        let f_b = d_hl.join("b.bin");
        fs::write(&f_a, vec![3u8; 2048]).unwrap();
        fs::write(&f_b, vec![3u8; 2048]).unwrap();
        assert_eq!(merge_duplicate_hardlink_opts(&f_a.to_string_lossy(), &f_b.to_string_lossy(), &[], true).unwrap(), 2048);
        assert!(merge_duplicate_hardlink_opts(&f_a.to_string_lossy(), &f_b.to_string_lossy(), &[f_b.to_string_lossy().into_owned()], true).is_err());
        let _ = fs::remove_dir_all(&d_hl);
    }

    #[test]
    fn detect_space_thieves_normalizes_drive_prefix() {
        let f_old = SnapshotFrame {
            drive: "C:".into(),
            ts_secs: 100,
            total_bytes: 1000,
            used_bytes: 500,
            free_bytes: 500,
            top_entries: vec![
                ("Program Files".into(), 10 * 1024 * 1024 * 1024),
                ("Users".into(), 15 * 1024 * 1024 * 1024),
            ],
        };
        let f_new = SnapshotFrame {
            drive: "C:".into(),
            ts_secs: 200,
            total_bytes: 1000,
            used_bytes: 502,
            free_bytes: 498,
            top_entries: vec![
                (r"C:\Program Files".into(), 10 * 1024 * 1024 * 1024),
                (r"C:\Users".into(), 15 * 1024 * 1024 * 1024 + 50 * 1024 * 1024),
            ],
        };
        let res = detect_space_thieves_between(&[f_old, f_new], 0, 1);
        assert_eq!(res.len(), 1, "unchanged Program Files must NOT be flagged as growing from 0");
        assert_eq!(res[0].0, r"C:\Users");
        assert_eq!(res[0].3, 50 * 1024 * 1024);
    }

    #[test]
    fn hardlink_journal_auto_heals_interrupted_swap() {
        let base = std::env::temp_dir().join(format!("tidydrive_hl_wal_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let dup = base.join("dup.bin");
        let bak = base.join(".td_hl_bak_123");
        let tmp = base.join(".td_hl_tmp_123");
        let journal = base.join("hardlink_txn.tsv");
        fs::write(&bak, b"original-payload").unwrap();
        fs::write(&tmp, b"partial-link").unwrap();
        record_hardlink_txn(&journal, "t1", &dup.to_string_lossy(), &bak.to_string_lossy(), &tmp.to_string_lossy()).unwrap();

        assert_eq!(recover_interrupted_hardlinks_at(&journal), 1);
        assert_eq!(fs::read(&dup).unwrap(), b"original-payload");
        assert!(!bak.exists() && !tmp.exists() && !journal.exists());
        let _ = fs::remove_dir_all(&base);
    }
}
