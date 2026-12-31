//! Everyday-user helpers:
//! 1. Friendly blocking-process detection + graceful close (WM_CLOSE, no `/F` force-kill) & Task Manager launcher
//! 2. Dedicated domestic app cleaner scanner (WeChat / QQ / Feishu / JianyingPro) split into 3 safety tiers
//! 3. Safe CNB/GitHub Releases browser opener (`ShellExecuteW`)
//! 4. Optional, default-OFF lightweight weekly low-space scheduled task (`schtasks`)

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{migrator, native_cleanup, win_native};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const CNB_RELEASES_URL: &str = "https://cnb.cool/luo-962464/TidyDrive/-/releases";
const WEEKLY_TASK_NAME: &str = "TidyDrive_WeeklyLowSpace";

const ALLOWED_GRACEFUL_APPS: &[(&str, &str)] = &[
    ("wechat.exe", "微信"),
    ("weixin.exe", "微信"),
    ("wechatappex.exe", "微信内置浏览器"),
    ("qq.exe", "QQ"),
    ("qqnt.exe", "QQ"),
    ("feishu.exe", "飞书"),
    ("lark.exe", "飞书"),
    ("larkshell.exe", "飞书"),
    ("dingtalk.exe", "钉钉"),
    ("jianyingpro.exe", "剪映"),
    ("vedetector.exe", "剪映组件"),
    ("quark.exe", "夸克"),
    ("chrome.exe", "Chrome 浏览器"),
    ("msedge.exe", "Edge 浏览器"),
    ("firefox.exe", "Firefox 浏览器"),
    ("baidunetdisk.exe", "百度网盘"),
    ("baidunetdiskhost.exe", "百度网盘"),
    ("cloudmusic.exe", "网易云音乐"),
    ("bilibili.exe", "B站客户端"),
    ("xunlei.exe", "迅雷"),
    ("thunder.exe", "迅雷"),
    ("code.exe", "VS Code"),
    ("cursor.exe", "Cursor"),
    ("ollama.exe", "Ollama"),
    ("ollama app.exe", "Ollama"),
    ("steam.exe", "Steam"),
    ("discord.exe", "Discord"),
    ("telegram.exe", "Telegram"),
    ("spotify.exe", "Spotify"),
    ("slack.exe", "Slack"),
    ("ms-teams.exe", "Microsoft Teams"),
    ("teams.exe", "Microsoft Teams"),
    ("whatsapp.exe", "WhatsApp"),
    ("notion.exe", "Notion"),
    ("obsidian.exe", "Obsidian"),
    ("zoom.exe", "Zoom"),
    ("brave.exe", "Brave 浏览器"),
    ("opera.exe", "Opera 浏览器"),
    ("vivaldi.exe", "Vivaldi 浏览器"),
];

pub fn friendly_app_name(exe: &str) -> &'static str {
    let low = exe.trim().to_lowercase();
    for &(k, name) in ALLOWED_GRACEFUL_APPS {
        if low == k {
            return name;
        }
    }
    "对应软件"
}

pub fn is_allowed_graceful_exe(exe: &str) -> bool {
    let low = exe.trim().to_lowercase();
    ALLOWED_GRACEFUL_APPS.iter().any(|&(k, _)| k == low)
}

pub fn find_blocking_apps_friendly(src_path: &str) -> Vec<(String, &'static str)> {
    let mut exes = migrator::find_blocking_processes(src_path);
    let low = src_path.to_lowercase();
    let procs = migrator::list_running_process_names();
    for (kw, targets) in [
        ("chrome", &["chrome.exe"][..]),
        ("edge", &["msedge.exe"][..]),
        ("firefox", &["firefox.exe"][..]),
    ] {
        if low.contains(kw) {
            for p in &procs {
                let pl = p.to_lowercase();
                if targets.iter().any(|t| *t == pl) && !exes.iter().any(|x| x.eq_ignore_ascii_case(p)) {
                    exes.push(p.clone());
                }
            }
        }
    }
    exes.into_iter()
        .filter(|e| is_allowed_graceful_exe(e))
        .map(|e| {
            let lbl = friendly_app_name(&e);
            (e, lbl)
        })
        .collect()
}

pub fn infer_blocked_apps_from_skips(skipped: &[(String, String)]) -> Vec<(String, &'static str)> {
    let mut out: Vec<(String, &'static str)> = Vec::new();
    for (path, reason) in skipped {
        let rl = reason.to_lowercase();
        let locked = rl.contains("占用")
            || rl.contains("os error 32")
            || rl.contains("being used")
            || rl.contains("access is denied")
            || rl.contains("拒绝访问");
        if !locked {
            continue;
        }
        for (exe, lbl) in find_blocking_apps_friendly(path) {
            if !out.iter().any(|(e, _)| e.eq_ignore_ascii_case(&exe)) {
                out.push((exe, lbl));
            }
        }
    }
    out
}

/// Sends polite WM_CLOSE (`taskkill /IM <exe>` WITHOUT `/F`) so apps can save work safely.
/// Strictly rejects any process not in `ALLOWED_GRACEFUL_APPS`.
pub fn graceful_close_processes(exe_names: &[String]) -> usize {
    let mut sent = 0usize;
    let mut seen: Vec<String> = Vec::new();
    for raw in exe_names {
        let clean = raw.trim().to_lowercase();
        if !is_allowed_graceful_exe(&clean) || seen.contains(&clean) {
            continue;
        }
        seen.push(clean.clone());
        let ok = Command::new("taskkill")
            .args(["/IM", &clean])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            sent += 1;
        }
    }
    sent
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: *mut core::ffi::c_void,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

pub fn open_url_safe(url: &str) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return false;
    }
    let op: Vec<u16> = OsStr::new("open").encode_wide().chain(std::iter::once(0)).collect();
    let target: Vec<u16> = OsStr::new(url).encode_wide().chain(std::iter::once(0)).collect();
    unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), 1) > 32 }
}

pub fn open_task_manager() -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    let op: Vec<u16> = OsStr::new("open").encode_wide().chain(std::iter::once(0)).collect();
    let target: Vec<u16> = OsStr::new("taskmgr.exe").encode_wide().chain(std::iter::once(0)).collect();
    unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), 1) > 32 }
}

/// Opens only strictly allowlisted Windows Settings pages (`appsfeatures` / `startupapps`).
pub fn open_ms_settings(uri: &str) -> bool {
    if !matches!(uri, "ms-settings:appsfeatures" | "ms-settings:startupapps") {
        return false;
    }
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    let op: Vec<u16> = OsStr::new("open").encode_wide().chain(std::iter::once(0)).collect();
    let target: Vec<u16> = OsStr::new(uri).encode_wide().chain(std::iter::once(0)).collect();
    unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), 1) > 32 }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupEntry {
    pub name: String,
    pub scope: &'static str,
    pub command: String,
}

/// Pure parser for `reg.exe query ...\Run` output (read-only).
#[allow(dead_code)]
pub fn parse_reg_run_output(raw: &str, scope: &'static str) -> Vec<StartupEntry> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("HKEY_") || trimmed.starts_with("ERROR:") {
            continue;
        }
        let marker = if let Some(idx) = trimmed.find("    REG_EXPAND_SZ    ") {
            Some((idx, "    REG_EXPAND_SZ    ".len()))
        } else if let Some(idx) = trimmed.find("    REG_SZ    ") {
            Some((idx, "    REG_SZ    ".len()))
        } else {
            None
        };
        let Some((idx, mlen)) = marker else { continue; };
        let name = trimmed[..idx].trim();
        let cmd = trimmed[idx + mlen..].trim();
        if name.is_empty() || name.eq_ignore_ascii_case("(Default)") || name == "(默认)" || cmd.is_empty() {
            continue;
        }
        out.push(StartupEntry {
            name: name.to_string(),
            scope,
            command: cmd.to_string(),
        });
    }
    out
}

/// Read-only inspection of `HKCU` / `HKLM` Run keys via direct Win32 `advapi32` (UTF-16, zero subprocess).
pub fn query_startup_apps() -> Vec<StartupEntry> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            h_key: isize,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> i32;
        fn RegEnumValueW(
            h_key: isize,
            dw_index: u32,
            lp_value_name: *mut u16,
            lpcch_value_name: *mut u32,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(h_key: isize) -> i32;
    }
    const HKEY_CURRENT_USER: isize = 0x8000_0001u32 as i32 as isize;
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002u32 as i32 as isize;
    const KEY_READ: u32 = 0x20019;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_MORE_DATA: i32 = 234;
    const ERROR_NO_MORE_ITEMS: i32 = 259;

    let keys: &[(isize, &str, &'static str)] = &[
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run", "当前用户"),
        (HKEY_LOCAL_MACHINE, r"Software\Microsoft\Windows\CurrentVersion\Run", "系统全局"),
        (HKEY_LOCAL_MACHINE, r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", "系统全局"),
    ];
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for &(hive, subkey, scope) in keys {
        let wide: Vec<u16> = OsStr::new(subkey).encode_wide().chain(std::iter::once(0)).collect();
        let mut hkey: isize = 0;
        if unsafe { RegOpenKeyExW(hive, wide.as_ptr(), 0, KEY_READ, &mut hkey) } != ERROR_SUCCESS || hkey == 0 {
            continue;
        }
        let mut idx = 0u32;
        let mut name_buf = vec![0u16; 1024];
        let mut data_buf = vec![0u8; 4096];
        loop {
            let mut name_len = name_buf.len() as u32;
            let mut data_len = data_buf.len() as u32;
            let mut val_type = 0u32;
            let rc = unsafe {
                RegEnumValueW(
                    hkey,
                    idx,
                    name_buf.as_mut_ptr(),
                    &mut name_len,
                    std::ptr::null_mut(),
                    &mut val_type,
                    data_buf.as_mut_ptr(),
                    &mut data_len,
                )
            };
            if rc == ERROR_MORE_DATA {
                if name_len as usize >= name_buf.len() {
                    name_buf.resize((name_len as usize + 2).min(32_768), 0);
                }
                if data_len as usize > data_buf.len() {
                    data_buf.resize((data_len as usize + 4).min(65_536), 0);
                }
                continue;
            }
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            idx += 1;
            if rc != ERROR_SUCCESS || (val_type != REG_SZ && val_type != REG_EXPAND_SZ) {
                continue;
            }
            let name = String::from_utf16_lossy(&name_buf[..(name_len as usize).min(name_buf.len())]).trim().to_string();
            if name.is_empty() || name.eq_ignore_ascii_case("(Default)") || name == "(默认)" {
                continue;
            }
            let u16_cnt = (data_len as usize).min(data_buf.len()) / 2;
            let mut u16s = Vec::with_capacity(u16_cnt);
            for chunk in data_buf[..u16_cnt * 2].chunks_exact(2) {
                let w = u16::from_le_bytes([chunk[0], chunk[1]]);
                if w == 0 { break; }
                u16s.push(w);
            }
            let cmd = String::from_utf16_lossy(&u16s).trim().to_string();
            if cmd.is_empty() {
                continue;
            }
            let dk = format!("{}|{}", scope, name.to_lowercase());
            if seen.insert(dk) {
                out.push(StartupEntry { name, scope, command: cmd });
            }
        }
        unsafe { RegCloseKey(hkey) };
    }
    out.sort_by(|a, b| a.scope.cmp(b.scope).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    out
}

// ─── Dedicated Domestic App Cleaner (WeChat / QQ / Feishu / JianyingPro) ───

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTierKind {
    SafeCache,   // 🟢 pure cache / thumbnails
    ReviewMedia, // 🟡 received videos / files / drafts
    LockedChat,  // 🔒 chat database (hard-locked, never delete)
}

#[derive(Debug, Clone)]
pub struct DomesticAppRow {
    pub app: String,
    pub label_zh: String,
    pub label_en: String,
    pub tier: AppTierKind,
    pub path: String,
    pub bytes: u64,
    pub files: u64,
}

fn norm_key(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

pub fn is_forbidden_browser_state_path(path: &Path) -> bool {
    let low = format!("{}\\", norm_key(path));
    const BLOCKED: &[&str] = &[
        "\\cookies\\",
        "\\login data\\",
        "\\local storage\\",
        "\\session storage\\",
        "\\indexeddb\\",
        "\\bookmarks\\",
        "\\web data\\",
        "\\passwords\\",
        "\\db_storage\\",
        "\\msg\\",
        "\\nt_db\\",
        "\\localstate\\",
        "\\.git\\",
        "\\node_modules\\",
    ];
    if BLOCKED.iter().any(|t| low.contains(t)) {
        return true;
    }
    // Block Telegram `tdata` root & login keys, while explicitly allowing `tdata\user_data\cache` & `media_cache` (including numbered `user_data#N`).
    if low.contains("\\tdata\\") {
        let is_tg_cache = low.contains("\\tdata\\user_data\\cache\\")
            || low.contains("\\tdata\\user_data\\media_cache\\")
            || (low.contains("\\tdata\\user_data#")
                && (low.contains("\\cache\\") || low.contains("\\media_cache\\")));
        if !is_tg_cache {
            return true;
        }
    }
    false
}

fn is_chromium_cache_dir_name(name_low: &str, parent_low: &str) -> bool {
    matches!(
        name_low,
        "code cache" | "gpucache" | "grshadercache" | "dawnwebgpucache" | "dawncache"
    ) || (name_low == "cache_data" && parent_low == "cache")
        || (name_low == "cachestorage" && parent_low == "service worker")
}

fn is_system_msix_package(pkg_name: &str) -> bool {
    let l = pkg_name.to_lowercase();
    l.starts_with("microsoft.windows.")
        || l.starts_with("microsoftwindows.")
        || l.starts_with("microsoft.aad.")
        || l.starts_with("microsoft.bioenrollment")
        || l.starts_with("microsoft.ecapp")
        || l.starts_with("microsoft.lockapp")
        || l.starts_with("microsoft.sechealthui")
        || l.starts_with("microsoft.desktopappinstaller")
}

fn short_app_label_from_root(root_name: &str) -> String {
    let trimmed = root_name.split('_').next().unwrap_or(root_name);
    let clean = trimmed
        .strip_prefix("Microsoft.")
        .or_else(|| trimmed.strip_prefix("SpotifyAB."))
        .unwrap_or(trimmed);
    clean.chars().take(28).collect()
}

/// Layer 1: Parallel universal Chromium / Electron / WebView2 / MSIX `LocalCache` pure-cache detector.
/// Uses per-app visited budgets & depth 7 so one huge app never starves siblings.
pub fn scan_universal_webview_caches(
    bases: &[PathBuf],
    is_packages_root: bool,
    min_bytes: u64,
    seen: &mut std::collections::HashSet<String>,
) -> Vec<DomesticAppRow> {
    let mut app_entries: Vec<(String, PathBuf)> = Vec::new();
    for base in bases {
        if !base.is_dir() || native_cleanup::is_reparse_point_attr(base) {
            continue;
        }
        let Ok(top_rd) = fs::read_dir(base) else { continue; };
        for top_ent in top_rd.flatten().take(260) {
            let app_root = top_ent.path();
            if !app_root.is_dir() || native_cleanup::is_reparse_point_attr(&app_root) {
                continue;
            }
            let raw_name = top_ent.file_name().to_string_lossy().into_owned();
            if is_packages_root && is_system_msix_package(&raw_name) {
                continue;
            }
            let app_label = short_app_label_from_root(&raw_name);
            let walk_start = if is_packages_root {
                let lc = app_root.join("LocalCache");
                if !lc.is_dir() || native_cleanup::is_reparse_point_attr(&lc) {
                    continue;
                }
                lc
            } else {
                app_root
            };
            app_entries.push((app_label, walk_start));
        }
    }
    let found_hits: Vec<(String, String, PathBuf)> = std::thread::scope(|sc| {
        let workers = app_entries.len().clamp(1, 8);
        let chunk_sz = app_entries.len().div_ceil(workers).max(1);
        let handles: Vec<_> = app_entries
            .chunks(chunk_sz)
            .map(|chunk| {
                sc.spawn(move || {
                    let mut local = Vec::new();
                    for (app_label, walk_start) in chunk {
                        let mut stack = vec![(walk_start.clone(), 0usize)];
                        let mut visited = 0usize;
                        while let Some((dir, depth)) = stack.pop() {
                            if visited >= 450 || depth > 7 {
                                break;
                            }
                            visited += 1;
                            let Ok(rd) = fs::read_dir(&dir) else { continue; };
                            let parent_low = dir.file_name().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
                            for ent in rd.flatten() {
                                let cp = ent.path();
                                if !cp.is_dir()
                                    || native_cleanup::is_reparse_point_attr(&cp)
                                    || native_cleanup::is_game_or_program_asset_blocked(&cp)
                                    || is_forbidden_browser_state_path(&cp)
                                {
                                    continue;
                                }
                                let nm = ent.file_name().to_string_lossy().into_owned();
                                let nl = nm.to_lowercase();
                                if is_chromium_cache_dir_name(&nl, &parent_low) {
                                    local.push((app_label.clone(), nm, cp));
                                } else if depth < 7 && !matches!(nl.as_str(), "extensions" | "themes" | "dictionaries" | "user scripts") {
                                    stack.push((cp, depth + 1));
                                }
                            }
                        }
                    }
                    local
                })
            })
            .collect();
        let mut all = Vec::new();
        for h in handles {
            if let Ok(mut part) = h.join() {
                all.append(&mut part);
            }
        }
        all
    });

    let mut unique_to_measure = Vec::new();
    for (app_label, nm, cp) in found_hits {
        let key = norm_key(&cp);
        if seen.insert(key) {
            unique_to_measure.push((app_label, nm, cp));
        }
    }
    std::thread::scope(|sc| {
        let workers = unique_to_measure.len().clamp(1, 8);
        let chunk_sz = unique_to_measure.len().div_ceil(workers).max(1);
        let handles: Vec<_> = unique_to_measure
            .chunks(chunk_sz)
            .map(|chunk| {
                sc.spawn(move || {
                    let mut loc = Vec::new();
                    for (app_label, nm, cp) in chunk {
                        let m = win_native::measure_dir_fast(cp, 8_000);
                        if m.total_bytes >= min_bytes {
                            let nl = nm.to_lowercase();
                            let kind_zh = if nl == "cache_data" {
                                "网页缓存"
                            } else if nl == "code cache" {
                                "脚本编译缓存"
                            } else if nl == "cachestorage" {
                                "离线脚本缓存"
                            } else {
                                "显卡着色缓存"
                            };
                            loc.push(DomesticAppRow {
                                app: app_label.clone(),
                                label_zh: format!("{app_label} · {kind_zh}"),
                                label_en: format!("{app_label} · {nm}"),
                                tier: AppTierKind::SafeCache,
                                path: cp.to_string_lossy().into_owned(),
                                bytes: m.total_bytes,
                                files: m.file_count,
                            });
                        }
                    }
                    loc
                })
            })
            .collect();
        let mut out = Vec::new();
        for h in handles {
            if let Ok(mut part) = h.join() {
                out.append(&mut part);
            }
        }
        out
    })
}

fn walk_sub_account_dirs(base: &Path, max_depth: usize, out: &mut Vec<PathBuf>) {
    if !base.is_dir() || max_depth == 0 {
        return;
    }
    let Ok(rd) = fs::read_dir(base) else { return; };
    for ent in rd.flatten().take(12) {
        let p = ent.path();
        if p.is_dir() && !native_cleanup::is_reparse_point_attr(&p) {
            out.push(p);
        }
    }
}

fn queue_app_row(
    app: &str,
    label_zh: &str,
    label_en: &str,
    tier: AppTierKind,
    p: &Path,
    seen: &mut std::collections::HashSet<String>,
    jobs: &mut Vec<(String, String, String, AppTierKind, PathBuf)>,
) {
    if !p.is_dir() || native_cleanup::is_reparse_point_attr(p) {
        return;
    }
    if tier == AppTierKind::SafeCache && is_forbidden_browser_state_path(p) {
        return;
    }
    if seen.insert(norm_key(p)) {
        jobs.push((app.to_string(), label_zh.to_string(), label_en.to_string(), tier, p.to_path_buf()));
    }
}

pub fn scan_domestic_apps() -> Vec<DomesticAppRow> {
    scan_domestic_apps_cached(false)
}

pub fn scan_domestic_apps_cached(force_refresh: bool) -> Vec<DomesticAppRow> {
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;
    static CACHE: OnceLock<Mutex<Option<(Instant, Vec<DomesticAppRow>)>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(None));
    if !force_refresh {
        if let Ok(guard) = lock.lock() {
            if let Some((ts, ref cached)) = *guard {
                if ts.elapsed().as_secs() < 60 {
                    return cached.clone();
                }
            }
        }
    }

    let mut jobs: Vec<(String, String, String, AppTierKind, PathBuf)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let prof = std::env::var("USERPROFILE").unwrap_or_default();
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let roam = std::env::var("APPDATA").unwrap_or_default();

    // 1. WeChat / xWeChat / QQ
    if !prof.is_empty() {
        let wc_root = PathBuf::from(&prof).join("Documents").join("WeChat Files");
        let mut wc_accts = Vec::new();
        walk_sub_account_dirs(&wc_root, 1, &mut wc_accts);
        for acct in wc_accts {
            let name = acct.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if matches!(name, "All Users" | "Applet" | "WMPF") { continue; }
            queue_app_row("微信", "微信图片/网页缓存", "WeChat Cache", AppTierKind::SafeCache, &acct.join("FileStorage").join("Cache"), &mut seen, &mut jobs);
            queue_app_row("微信", "微信临时文件", "WeChat Temp", AppTierKind::SafeCache, &acct.join("FileStorage").join("Temp"), &mut seen, &mut jobs);
            queue_app_row("微信", "收到的视频（请自查）", "WeChat Videos (Review)", AppTierKind::ReviewMedia, &acct.join("FileStorage").join("Video"), &mut seen, &mut jobs);
            queue_app_row("微信", "收到的文件（请自查）", "WeChat Files (Review)", AppTierKind::ReviewMedia, &acct.join("FileStorage").join("File"), &mut seen, &mut jobs);
            queue_app_row("微信", "聊天记录数据库（已锁）", "WeChat Chat DB (Locked)", AppTierKind::LockedChat, &acct.join("Msg"), &mut seen, &mut jobs);
        }

        let xwc_root = PathBuf::from(&prof).join("Documents").join("xwechat_files");
        let mut xwc_accts = Vec::new();
        walk_sub_account_dirs(&xwc_root, 1, &mut xwc_accts);
        for acct in xwc_accts {
            queue_app_row("微信 4", "微信 4 缓存缩略图", "WeChat4 Cache", AppTierKind::SafeCache, &acct.join("cache"), &mut seen, &mut jobs);
            queue_app_row("微信 4", "微信 4 接收视频（请自查）", "WeChat4 Videos (Review)", AppTierKind::ReviewMedia, &acct.join("msg").join("video"), &mut seen, &mut jobs);
            queue_app_row("微信 4", "微信 4 接收文件（请自查）", "WeChat4 Files (Review)", AppTierKind::ReviewMedia, &acct.join("msg").join("file"), &mut seen, &mut jobs);
            queue_app_row("微信 4", "微信 4 聊天数据库（已锁）", "WeChat4 DB (Locked)", AppTierKind::LockedChat, &acct.join("db_storage"), &mut seen, &mut jobs);
        }

        let qq_root = PathBuf::from(&prof).join("Documents").join("Tencent Files");
        let mut qq_accts = Vec::new();
        walk_sub_account_dirs(&qq_root, 1, &mut qq_accts);
        for acct in qq_accts {
            queue_app_row("QQ", "QQ 临时缓存", "QQ Temp Cache", AppTierKind::SafeCache, &acct.join("nt_qq").join("global").join("nt_temp"), &mut seen, &mut jobs);
            queue_app_row("QQ", "QQ 图片/视频（请自查）", "QQ Media (Review)", AppTierKind::ReviewMedia, &acct.join("nt_qq").join("global").join("nt_data").join("Video"), &mut seen, &mut jobs);
            queue_app_row("QQ", "QQ 聊天数据库（已锁）", "QQ Chat DB (Locked)", AppTierKind::LockedChat, &acct.join("nt_qq").join("nt_db"), &mut seen, &mut jobs);
        }
    }

    // 2. Feishu / DingTalk / VS Code / Cursor / Bilibili / CloudMusic / BaiduNetdisk / International Roaming Apps
    if !roam.is_empty() {
        let r = PathBuf::from(&roam);
        queue_app_row("飞书", "飞书离线缓存（非聊天）", "Feishu Offline Cache", AppTierKind::SafeCache, &r.join("LarkShell").join("aha"), &mut seen, &mut jobs);
        queue_app_row("飞书", "飞书网页缓存", "Feishu Web Cache", AppTierKind::SafeCache, &r.join("LarkShell").join("Cache"), &mut seen, &mut jobs);
        queue_app_row("钉钉", "钉钉缓存", "DingTalk Cache", AppTierKind::SafeCache, &r.join("DingTalk").join("Cache"), &mut seen, &mut jobs);
        queue_app_row("哔哩哔哩", "B站桌面端缓存", "Bilibili Cache", AppTierKind::SafeCache, &r.join("bilibili").join("Cache"), &mut seen, &mut jobs);
        queue_app_row("百度网盘", "百度网盘网页缓存", "BaiduNetdisk Cache", AppTierKind::SafeCache, &r.join("baidunetdisk").join("Cache"), &mut seen, &mut jobs);
        for (app, folder) in [("VS Code", "Code"), ("Cursor", "Cursor")] {
            for sub in ["Cache", "CachedData", "Code Cache", "GPUCache"] {
                queue_app_row(app, &format!("{app} {sub} 缓存"), &format!("{app} {sub}"), AppTierKind::SafeCache, &r.join(folder).join(sub), &mut seen, &mut jobs);
            }
        }
        for sub in ["Cache", "Code Cache", "GPUCache", "DawnWebGPUCache"] {
            queue_app_row("Discord", &format!("Discord {sub} 缓存"), &format!("Discord {sub}"), AppTierKind::SafeCache, &r.join("discord").join(sub), &mut seen, &mut jobs);
        }
        let tg = r.join("Telegram Desktop").join("tdata");
        queue_app_row("Telegram", "Telegram 媒体缓存（不掉登录）", "Telegram Cache", AppTierKind::SafeCache, &tg.join("user_data").join("cache"), &mut seen, &mut jobs);
        queue_app_row("Telegram", "Telegram 影音缓存（不掉登录）", "Telegram Media Cache", AppTierKind::SafeCache, &tg.join("user_data").join("media_cache"), &mut seen, &mut jobs);
        queue_app_row("Telegram", "Telegram 登录态/数据库（已锁）", "Telegram tdata (Locked)", AppTierKind::LockedChat, &tg, &mut seen, &mut jobs);
        for (app, folder) in [("Slack", "Slack"), ("Notion", "Notion"), ("Teams", "Microsoft\\Teams")] {
            for sub in ["Cache", "Code Cache", "GPUCache"] {
                queue_app_row(app, &format!("{app} {sub} 缓存"), &format!("{app} {sub}"), AppTierKind::SafeCache, &r.join(folder).join(sub), &mut seen, &mut jobs);
            }
        }
    }

    // 3. Local Apps: JianyingPro, Quark, Chrome, Edge, Steam, CloudMusic, Spotify, Brave, Firefox, Store Packages
    let mut pkgs_dir: Option<PathBuf> = None;
    if !local.is_empty() {
        let l = PathBuf::from(&local);
        queue_app_row("剪映", "剪映渲染代理缓存", "Jianying Render Cache", AppTierKind::SafeCache, &l.join("JianyingPro").join("User Data").join("Cache"), &mut seen, &mut jobs);
        queue_app_row("剪映", "剪映工程草稿（请自查）", "Jianying Projects (Review)", AppTierKind::ReviewMedia, &l.join("JianyingPro").join("User Data").join("Projects"), &mut seen, &mut jobs);
        queue_app_row("夸克", "夸克浏览器网页缓存", "Quark Web Cache", AppTierKind::SafeCache, &l.join("Quark").join("User Data").join("Default").join("Cache"), &mut seen, &mut jobs);
        queue_app_row("Chrome", "Chrome 网页缓存", "Chrome Cache", AppTierKind::SafeCache, &l.join("Google").join("Chrome").join("User Data").join("Default").join("Cache"), &mut seen, &mut jobs);
        queue_app_row("Edge", "Edge 网页缓存", "Edge Cache", AppTierKind::SafeCache, &l.join("Microsoft").join("Edge").join("User Data").join("Default").join("Cache"), &mut seen, &mut jobs);
        queue_app_row("Steam", "Steam 网页缓存", "Steam htmlcache", AppTierKind::SafeCache, &l.join("Steam").join("htmlcache"), &mut seen, &mut jobs);
        queue_app_row("网易云音乐", "网易云听歌缓存", "CloudMusic Cache", AppTierKind::SafeCache, &l.join("NetEase").join("CloudMusic").join("Cache"), &mut seen, &mut jobs);
        queue_app_row("Spotify", "Spotify 网页缓存", "Spotify Browser Cache", AppTierKind::SafeCache, &l.join("Spotify").join("Browser").join("Cache"), &mut seen, &mut jobs);
        queue_app_row("Spotify", "Spotify 听歌/离线缓存（建议在软件内清）", "Spotify Data (Review)", AppTierKind::ReviewMedia, &l.join("Spotify").join("Data"), &mut seen, &mut jobs);
        queue_app_row("Brave", "Brave 浏览器缓存", "Brave Cache", AppTierKind::SafeCache, &l.join("BraveSoftware").join("Brave-Browser").join("User Data").join("Default").join("Cache"), &mut seen, &mut jobs);

        let ff_root = l.join("Mozilla").join("Firefox").join("Profiles");
        let mut ff_profs = Vec::new();
        walk_sub_account_dirs(&ff_root, 1, &mut ff_profs);
        for pf in ff_profs {
            queue_app_row("Firefox", "Firefox 网页缓存", "Firefox cache2", AppTierKind::SafeCache, &pf.join("cache2"), &mut seen, &mut jobs);
        }

        let pkgs = l.join("Packages");
        if pkgs.is_dir() {
            if let Ok(rd) = fs::read_dir(&pkgs) {
                for ent in rd.flatten().take(220) {
                    let pkg = ent.path();
                    if !pkg.is_dir() || native_cleanup::is_reparse_point_attr(&pkg) { continue; }
                    let pnm = ent.file_name().to_string_lossy().to_lowercase();
                    if pnm.contains("whatsappdesktop") {
                        queue_app_row("WhatsApp", "WhatsApp 登录态/消息（已锁）", "WhatsApp State (Locked)", AppTierKind::LockedChat, &pkg.join("LocalState"), &mut seen, &mut jobs);
                    } else if pnm.contains("twitter") {
                        queue_app_row("X (Twitter)", "X/Twitter 登录态（已锁）", "X/Twitter State (Locked)", AppTierKind::LockedChat, &pkg.join("LocalState"), &mut seen, &mut jobs);
                    } else if pnm.contains("spotifyab.spotifymusic") {
                        queue_app_row("Spotify", "Spotify 商店版听歌缓存（请自查）", "Spotify Store Data (Review)", AppTierKind::ReviewMedia, &pkg.join("LocalCache").join("Spotify").join("Data"), &mut seen, &mut jobs);
                    }
                }
            }
            pkgs_dir = Some(pkgs);
        }
    }

    // Parallel measurement of all known app dirs + parallel universal Chromium/WebView2/MSIX crawl.
    let mut rows: Vec<DomesticAppRow> = std::thread::scope(|sc| {
        let workers = jobs.len().clamp(1, 8);
        let chunk_sz = jobs.len().div_ceil(workers).max(1);
        let handles: Vec<_> = jobs
            .chunks(chunk_sz)
            .map(|chunk| {
                sc.spawn(move || {
                    let mut loc = Vec::new();
                    for (app, lz, le, tier, p) in chunk {
                        let m = win_native::measure_dir_fast(p, 12_000);
                        if m.total_bytes == 0 && *tier != AppTierKind::LockedChat {
                            continue;
                        }
                        loc.push(DomesticAppRow {
                            app: app.clone(),
                            label_zh: lz.clone(),
                            label_en: le.clone(),
                            tier: *tier,
                            path: p.to_string_lossy().into_owned(),
                            bytes: m.total_bytes,
                            files: m.file_count,
                        });
                    }
                    loc
                })
            })
            .collect();
        let mut all = Vec::new();
        for h in handles {
            if let Ok(mut part) = h.join() {
                all.append(&mut part);
            }
        }
        all
    });

    if !local.is_empty() {
        let mut app_roots = vec![PathBuf::from(&local)];
        if !roam.is_empty() {
            app_roots.push(PathBuf::from(&roam));
        }
        let mut univ = scan_universal_webview_caches(&app_roots, false, 10 * 1024 * 1024, &mut seen);
        if let Some(pkgs) = pkgs_dir {
            univ.extend(scan_universal_webview_caches(&[pkgs], true, 10 * 1024 * 1024, &mut seen));
        }
        if !univ.is_empty() {
            let child_lows: Vec<String> = univ.iter().map(|u| norm_key(Path::new(&u.path))).collect();
            rows.retain(|r| {
                if r.tier != AppTierKind::SafeCache {
                    return true;
                }
                let p_pref = format!("{}\\", norm_key(Path::new(&r.path)));
                !child_lows.iter().any(|cl| cl.starts_with(&p_pref))
            });
        }
        rows.extend(univ);
    }

    rows.sort_by(|a, b| {
        let rank = |t: AppTierKind| match t {
            AppTierKind::SafeCache => 0u8,
            AppTierKind::ReviewMedia => 1,
            AppTierKind::LockedChat => 2,
        };
        rank(a.tier).cmp(&rank(b.tier)).then_with(|| b.bytes.cmp(&a.bytes))
    });
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((Instant::now(), rows.clone()));
    }
    rows
}

// ─── Optional Lightweight Weekly Low-Space Reminder (Default OFF) ───

pub fn weekly_reminder_script_path() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("TidyDrive");
    let _ = fs::create_dir_all(&dir);
    Some(dir.join("low_space_check.ps1"))
}

pub fn build_weekly_check_script(threshold_gb: u64, exe_path: &Path) -> String {
    let exe_esc = exe_path.to_string_lossy().replace('\'', "''");
    format!(
        "\u{FEFF}$free = [math]::Round((New-Object System.IO.DriveInfo 'C').AvailableFreeSpace / 1GB, 1)\r\n\
if ($free -lt {threshold_gb}) {{\r\n\
  Add-Type -AssemblyName System.Windows.Forms\r\n\
  $r = [System.Windows.Forms.MessageBox]::Show(\"C 盘仅剩 $free GB（低于 {threshold_gb} GB），是否打开 TidyDrive 安全清理？\", \"TidyDrive 空间提醒\", 'YesNo', 'Warning')\r\n\
  if ($r -eq 'Yes' -and (Test-Path '{exe_esc}')) {{ Start-Process '{exe_esc}' }}\r\n\
}}\r\n"
    )
}

pub fn refresh_weekly_script_if_enabled(enabled: bool, threshold_gb: u64, exe_path: &Path) {
    if !enabled {
        return;
    }
    if let Some(sp) = weekly_reminder_script_path() {
        if sp.is_file() {
            let body = build_weekly_check_script(threshold_gb.clamp(5, 200), exe_path);
            let _ = fs::write(&sp, body);
        }
    }
}

pub fn set_weekly_low_space_task(enabled: bool, threshold_gb: u64, exe_path: &Path) -> Result<String, String> {
    if !enabled {
        let _ = Command::new("schtasks")
            .args(["/Delete", "/TN", WEEKLY_TASK_NAME, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        if let Some(sp) = weekly_reminder_script_path() {
            let _ = fs::remove_file(sp);
        }
        return Ok("已关闭每周 C 盘空间提醒（已清理计划任务）".into());
    }
    let sp = weekly_reminder_script_path().ok_or("未找到 LOCALAPPDATA")?;
    let body = build_weekly_check_script(threshold_gb.clamp(5, 200), exe_path);
    fs::write(&sp, body).map_err(|e| format!("写入提醒脚本失败: {e}"))?;
    let tr = format!(
        "powershell.exe -NoProfile -WindowStyle Hidden -ExecutionPolicy Bypass -File \"{}\"",
        sp.to_string_lossy()
    );
    let out = Command::new("schtasks")
        .args(["/Create", "/TN", WEEKLY_TASK_NAME, "/SC", "WEEKLY", "/D", "MON", "/ST", "10:00", "/F", "/TR", &tr])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("创建每周提醒任务失败: {e}"))?;
    if !out.status.success() {
        return Err("系统未允许创建计划任务（可稍后重试或用管理员模式开启）".into());
    }
    Ok(format!("已开启：每周一 10:00 仅检查一次 C 盘（低于 {threshold_gb} GB 才提醒）"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graceful_whitelist_blocks_arbitrary_and_system_processes() {
        assert!(is_allowed_graceful_exe("Feishu.exe"));
        assert!(is_allowed_graceful_exe("quark.exe"));
        assert!(!is_allowed_graceful_exe("explorer.exe"));
        assert!(!is_allowed_graceful_exe("svchost.exe"));
        assert!(!is_allowed_graceful_exe("cmd.exe & calc.exe"));
        assert_eq!(graceful_close_processes(&["explorer.exe".into(), "svchost.exe".into()]), 0);
        assert_eq!(friendly_app_name("Weixin.exe"), "微信");
    }

    #[test]
    fn weekly_script_escapes_quotes_and_checks_threshold() {
        let s = build_weekly_check_script(25, Path::new(r"E:\Tools\Bob's\TidyDrive.exe"));
        assert!(s.contains("-lt 25"));
        assert!(s.contains("Bob''s"));
    }

    #[test]
    fn infer_blocked_apps_ignores_unrelated_skip_reasons() {
        let out = infer_blocked_apps_from_skips(&[
            (r"C:\Windows\System32\foo.dll".into(), "命中保护名单".into()),
        ]);
        assert!(out.is_empty());
    }

    #[test]
    fn browser_state_guard_protects_logins_and_universal_scanner_catches_unknown_electron_and_msix() {
        assert!(is_forbidden_browser_state_path(Path::new(r"C:\Users\A\AppData\Roaming\discord\Local Storage")));
        assert!(is_forbidden_browser_state_path(Path::new(r"C:\Users\A\AppData\Roaming\discord\Cookies")));
        assert!(is_forbidden_browser_state_path(Path::new(r"C:\Users\A\AppData\Roaming\discord\IndexedDB")));
        assert!(is_forbidden_browser_state_path(Path::new(r"C:\Users\A\AppData\Roaming\Telegram Desktop\tdata")));
        assert!(!is_forbidden_browser_state_path(Path::new(r"C:\Users\A\AppData\Roaming\Telegram Desktop\tdata\user_data\cache")));
        assert!(!is_forbidden_browser_state_path(Path::new(r"C:\Users\A\AppData\Roaming\discord\Cache\Cache_Data")));

        assert!(is_allowed_graceful_exe("discord.exe"));
        assert!(is_allowed_graceful_exe("telegram.exe"));
        assert!(is_allowed_graceful_exe("spotify.exe"));
        assert!(is_allowed_graceful_exe("slack.exe"));

        let base = std::env::temp_dir().join(format!("tidydrive_univ_cache_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let elec = base.join("UnknownElectronApp");
        fs::create_dir_all(elec.join("Cache").join("Cache_Data")).unwrap();
        fs::create_dir_all(elec.join("Code Cache")).unwrap();
        fs::create_dir_all(elec.join("Cookies")).unwrap();
        fs::create_dir_all(elec.join("Local Storage")).unwrap();
        fs::write(elec.join("Cache").join("Cache_Data").join("data_1"), vec![7u8; 4096]).unwrap();
        fs::write(elec.join("Code Cache").join("js_blob"), vec![9u8; 2048]).unwrap();
        fs::write(elec.join("Cookies").join("db"), vec![1u8; 4096]).unwrap();

        let mut seen = std::collections::HashSet::new();
        let hits = scan_universal_webview_caches(&[base.clone()], false, 1024, &mut seen);
        assert!(hits.iter().any(|h| h.path.ends_with("Cache_Data")));
        assert!(hits.iter().any(|h| h.path.ends_with("Code Cache")));
        assert!(!hits.iter().any(|h| h.path.contains("Cookies")));
        assert!(!hits.iter().any(|h| h.path.contains("Local Storage")));

        let pkgs = base.join("Packages");
        let x_pkg = pkgs.join("FakeCorp.FakeTwitter_12345").join("LocalCache").join("EBWebView").join("Default").join("Service Worker").join("CacheStorage");
        let os_pkg = pkgs.join("Microsoft.Windows.ShellExperienceHost_123").join("LocalCache").join("Code Cache");
        fs::create_dir_all(&x_pkg).unwrap();
        fs::create_dir_all(&os_pkg).unwrap();
        fs::write(x_pkg.join("chunk"), vec![3u8; 4096]).unwrap();
        fs::write(os_pkg.join("chunk"), vec![3u8; 4096]).unwrap();
        let msix_hits = scan_universal_webview_caches(&[pkgs], true, 1024, &mut seen);
        assert!(msix_hits.iter().any(|h| h.app.contains("FakeTwitter") && h.path.ends_with("CacheStorage")));
        assert!(!msix_hits.iter().any(|h| h.path.contains("ShellExperienceHost")));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn startup_parser_and_ms_settings_allowlist_work() {
        assert!(!open_ms_settings("cmd.exe"));
        assert!(!open_ms_settings("ms-settings:windowsupdate"));
        let sample = "\
HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n\
    (Default)    REG_SZ    (value not set)\r\n\
    OneDrive    REG_SZ    \"C:\\Users\\A\\OneDrive.exe\" /background\r\n\
    CustomTool    REG_EXPAND_SZ    %LOCALAPPDATA%\\Custom\\tool.exe\r\n\
    BadLineWithoutMarker\r\n";
        let rows = parse_reg_run_output(sample, "当前用户");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "OneDrive");
        assert_eq!(rows[0].scope, "当前用户");
        assert_eq!(rows[1].name, "CustomTool");
        assert!(rows[1].command.contains("tool.exe"));
    }
}
