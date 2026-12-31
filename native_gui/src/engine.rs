//! Pure-Rust native Win32 engine extensions for TidyDriveNative GUI.
//!
//! Reuses `win_native` and `native_cleanup` from `../native_shell/src` and adds:
//! - Rich offline AI classification & Chinese folder-purpose hints
//! - Installed software & C-drive footprint scanner (Win32 Registry + directory sizing)
//! - Parallel directory breakdown / drilldown, large-file scanner, exact byte-verified dedup
//! - C-drive migration candidate detector
//! - Lightweight persistent snapshots (`native_snapshots.tsv`) & redacted Markdown export
//! - Live single-process memory telemetry (`K32GetProcessMemoryInfo`)

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, MAX_PATH};
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindFirstFileExW, FindNextFileW, FindExInfoBasic, FindExSearchNameMatch,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
    WIN32_FIND_DATAW,
};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, REG_EXPAND_SZ, REG_SZ,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::native_cleanup;
use crate::win_native::{self, VolumeStats};

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct FolderHint {
    pub category_id: &'static str,
    pub category_label: &'static str,
    pub badge_label: &'static str,
    pub title: &'static str,
    pub what_is_it: String,
    pub can_delete: &'static str,
    pub risk: &'static str,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct BreakdownItem {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_reparse: bool,
    pub size_bytes: u64,
    pub file_count: u64,
    pub category: &'static str,
    pub hint: &'static str,
}

#[derive(Debug, Clone)]
pub struct SegmentData {
    pub id: &'static str,
    pub label: &'static str,
    pub bytes: u64,
    pub pct: f32,
}

#[derive(Debug, Clone)]
pub struct DriveBreakdown {
    pub volume: VolumeStats,
    pub segments: Vec<SegmentData>,
    pub items: Vec<BreakdownItem>,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct CacheEntry {
    pub id: String,
    pub category: String,
    pub name: String,
    pub path: String,
    pub drive: String,
    pub risk: String,
    pub action: String,
    pub size_bytes: u64,
    pub file_count: u64,
    pub reason: String,
    pub selected: bool,
}

#[derive(Debug, Clone)]
pub struct AppFootprint {
    pub name: String,
    pub publisher: String,
    pub install_path: String,
    pub data_paths: Vec<(String, u64)>,
    pub total_bytes: u64,
    pub source: &'static str,
}

#[derive(Debug, Clone)]
pub struct LargeFileItem {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub category_label: &'static str,
}

#[derive(Debug, Clone)]
pub struct DupGroup {
    pub size_bytes: u64,
    pub paths: Vec<String>,
    pub wasted_bytes: u64,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct MigrationCandidate {
    pub name: String,
    pub path: String,
    pub suggested_rel: &'static str,
    pub size_bytes: u64,
    pub file_count: u64,
    pub safety_note: &'static str,
}

#[derive(Debug, Clone)]
pub struct SnapshotFrame {
    pub ts_secs: u64,
    pub drive: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub free_bytes: u64,
    pub top_entries: Vec<(String, u64)>,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn fmt_bytes(b: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let f = b as f64;
    if f >= GB {
        format!("{:.2} GB", f / GB)
    } else if f >= MB {
        format!("{:.1} MB", f / MB)
    } else if f >= KB {
        format!("{:.0} KB", f / KB)
    } else {
        format!("{b} B")
    }
}

pub fn query_self_memory_mb() -> f64 {
    let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc,
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    };
    if ok == 0 {
        0.0
    } else {
        pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)
    }
}

#[allow(dead_code)]
pub fn open_path_in_explorer_checked(path: &str, allowed_drives: &[String], select_parent: bool) {
    use std::sync::{Mutex, OnceLock};
    if !allowed_drives.is_empty() {
        let up = path.trim().to_uppercase();
        if up.len() >= 2 && up.as_bytes()[1] == b':' {
            let drv = &up[..2];
            if !allowed_drives.iter().any(|d| d.trim().trim_end_matches('\\').eq_ignore_ascii_case(drv)) {
                return;
            }
        }
    }
    static LAST: OnceLock<Mutex<(String, Instant)>> = OnceLock::new();
    let now = Instant::now();
    let lock = LAST.get_or_init(|| Mutex::new((String::new(), now - std::time::Duration::from_secs(10))));
    if let Ok(mut g) = lock.lock() {
        let elapsed = now.duration_since(g.1);
        if elapsed.as_millis() < 450 {
            return;
        }
        if g.0.eq_ignore_ascii_case(path) && elapsed.as_millis() < 1500 {
            return;
        }
        *g = (path.to_string(), now);
    }
    let p = Path::new(path);
    if select_parent {
        if p.exists() || crate::native_cleanup::is_reparse_point_path(p) {
            let _ = Command::new("explorer.exe").args(["/select,", path]).spawn();
        } else if let Some(par) = p.parent() {
            if par.exists() {
                let _ = Command::new("explorer.exe").arg(par).spawn();
            }
        }
        return;
    }
    if p.is_file() || crate::native_cleanup::is_reparse_point_path(p) {
        let _ = Command::new("explorer.exe").args(["/select,", path]).spawn();
    } else if p.exists() {
        let _ = Command::new("explorer.exe").arg(path).spawn();
    }
}

pub fn open_path_in_explorer(path: &str) {
    open_path_in_explorer_checked(path, &[], false);
}

pub fn open_recycle_bin() {
    use std::sync::{Mutex, OnceLock};
    static LAST_RB: OnceLock<Mutex<Instant>> = OnceLock::new();
    let now = Instant::now();
    let lock = LAST_RB.get_or_init(|| Mutex::new(now - std::time::Duration::from_secs(10)));
    if let Ok(mut g) = lock.lock() {
        if now.duration_since(*g).as_millis() < 1_800 {
            return;
        }
        *g = now;
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(cb: extern "system" fn(*mut core::ffi::c_void, isize) -> i32, lparam: isize) -> i32;
        fn IsWindowVisible(hwnd: *mut core::ffi::c_void) -> i32;
        fn IsIconic(hwnd: *mut core::ffi::c_void) -> i32;
        fn GetClassNameW(hwnd: *mut core::ffi::c_void, buf: *mut u16, max: i32) -> i32;
        fn GetWindowTextW(hwnd: *mut core::ffi::c_void, buf: *mut u16, max: i32) -> i32;
        fn ShowWindow(hwnd: *mut core::ffi::c_void, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: *mut core::ffi::c_void) -> i32;
        fn BringWindowToTop(hwnd: *mut core::ffi::c_void) -> i32;
        fn AllowSetForegroundWindow(pid: u32) -> i32;
        fn SetWindowPos(
            hwnd: *mut core::ffi::c_void,
            after: *mut core::ffi::c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
    }

    extern "system" fn find_rb_cb(hwnd: *mut core::ffi::c_void, lparam: isize) -> i32 {
        unsafe {
            if IsWindowVisible(hwnd) == 0 && IsIconic(hwnd) == 0 {
                return 1;
            }
            let mut cls = [0u16; 64];
            let cl = GetClassNameW(hwnd, cls.as_mut_ptr(), cls.len() as i32);
            if cl <= 0 {
                return 1;
            }
            let cls_s = String::from_utf16_lossy(&cls[..cl as usize]);
            if cls_s != "CabinetWClass" {
                return 1;
            }
            let mut ttl = [0u16; 256];
            let tl = GetWindowTextW(hwnd, ttl.as_mut_ptr(), ttl.len() as i32);
            if tl <= 0 {
                return 1;
            }
            let t = String::from_utf16_lossy(&ttl[..tl as usize]).to_lowercase();
            if t == "回收站" || t == "recycle bin" || t.starts_with("回收站") || t.starts_with("recycle bin") {
                let slot = lparam as *mut isize;
                if !slot.is_null() {
                    *slot = hwnd as isize;
                }
                return 0;
            }
            1
        }
    }

    let find_existing = || -> *mut core::ffi::c_void {
        let mut found: isize = 0;
        unsafe {
            EnumWindows(find_rb_cb, (&mut found as *mut isize) as isize);
        }
        found as *mut core::ffi::c_void
    };

    let raise_hwnd = |hwnd: *mut core::ffi::c_void| {
        const SW_RESTORE: i32 = 9;
        const SW_SHOW: i32 = 5;
        const ASFW_ANY: u32 = u32::MAX;
        const SWP_NOSIZE: u32 = 0x0001;
        const SWP_NOMOVE: u32 = 0x0002;
        const SWP_SHOWWINDOW: u32 = 0x0040;
        let hwnd_topmost = (-1isize) as *mut core::ffi::c_void;
        let hwnd_notopmost = (-2isize) as *mut core::ffi::c_void;
        unsafe {
            AllowSetForegroundWindow(ASFW_ANY);
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
            // Brief topmost -> notopmost nudge lifts Explorer reliably above our own window
            SetWindowPos(hwnd, hwnd_topmost, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
            SetWindowPos(hwnd, hwnd_notopmost, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
        }
    };

    let existing = find_existing();
    if !existing.is_null() {
        raise_hwnd(existing);
        return;
    }

    unsafe {
        AllowSetForegroundWindow(u32::MAX);
    }
    let _ = Command::new("explorer.exe").arg("shell:RecycleBinFolder").spawn();
    thread::spawn(move || {
        for _ in 0..25 {
            thread::sleep(std::time::Duration::from_millis(100));
            let h = find_existing();
            if !h.is_null() {
                raise_hwnd(h);
                break;
            }
        }
    });
}

const CAT_IDS: [&str; 6] = [
    "system_reserved",
    "apps_archives",
    "dev_ai",
    "media_video",
    "docs_office",
    "cache_temp",
];

fn cat_index(cat: &str) -> Option<usize> {
    match cat {
        "system_reserved" => Some(0),
        "apps_archives" => Some(1),
        "dev_ai" => Some(2),
        "media_video" => Some(3),
        "docs_office" => Some(4),
        "cache_temp" => Some(5),
        _ => None,
    }
}

fn ext_lower(low: &str) -> &str {
    let file_part = match low.rsplit_once('\\') {
        Some((_, f)) => f,
        None => low,
    };
    match file_part.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext,
        _ => "",
    }
}

fn has_any(hay: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| hay.contains(n))
}

fn is_system_path(low: &str) -> bool {
    has_any(
        low,
        &[
            "\\windows\\",
            "\\programdata\\",
            "\\recovery\\",
            "\\system volume information",
            "\\$recycle.bin",
        ],
    ) || low.ends_with("\\windows")
        || low.ends_with("\\programdata")
        || low.ends_with("\\recovery")
        || low.ends_with("\\pagefile.sys")
        || low.ends_with("\\hiberfil.sys")
        || low.ends_with("\\swapfile.sys")
}

fn is_dev_ai_path(low: &str) -> bool {
    has_any(
        low,
        &[
            "\\docker\\",
            "\\.docker\\",
            "\\ollama\\",
            "\\.ollama\\",
            "\\huggingface\\",
            "\\comfyui\\",
            "\\stable-diffusion",
            "\\lm-studio",
            "\\pytorch",
            "\\.venv\\",
            "\\venv\\",
            "\\node_modules\\",
            "\\.cargo\\",
            "\\.rustup\\",
            "\\conda",
            "\\miniconda",
            "\\anaconda",
            "\\pip\\",
            "\\uv\\",
            "\\.git\\",
            "\\.gradle\\",
            "\\.m2\\",
            "\\site-packages\\",
            "\\devcache\\",
            "\\toolchains\\",
            "\\target\\debug\\",
            "\\target\\release\\",
        ],
    ) || low.ends_with("\\.ollama")
        || low.ends_with("\\.docker")
        || low.ends_with("\\.cargo")
        || low.ends_with("\\.rustup")
        || low.ends_with("\\node_modules")
        || low.ends_with("\\.venv")
}

fn is_game_or_app_path(low: &str) -> bool {
    has_any(
        low,
        &[
            "\\steam",
            "\\epic games\\",
            "\\wegame",
            "\\riot games\\",
            "\\games\\",
            "\\mihoyo",
            "\\hoyoverse",
            "\\battle.net\\",
            "\\blizzard\\",
            "\\ubisoft\\",
            "\\ea games\\",
            "\\origin games\\",
            "\\gog galaxy\\",
            "\\xboxgames\\",
            "\\program files",
            "\\windowsapps\\",
            "\\永劫无间",
            "\\naraka",
            "\\王者万象棋",
            "\\王者荣耀",
            "\\原神",
            "\\genshin",
            "\\崩坏",
            "\\星穹铁道",
            "\\绝区零",
            "\\鸣潮",
            "\\无畏契约",
            "\\valorant",
            "\\英雄联盟",
            "\\三角洲",
            "\\黑神话",
            "\\minecraft",
        ],
    )
}

fn is_cache_temp_path(low: &str) -> bool {
    has_any(
        low,
        &[
            "\\temp\\",
            "\\cache\\",
            "\\cache_data\\",
            "\\code cache\\",
            "\\gpucache\\",
            "\\shadercache\\",
            "\\d3dscache\\",
            "\\dxcache\\",
            "\\crashdumps\\",
            "\\inetcache\\",
            "\\thumbnails\\",
            "\\thumbnailcache\\",
            "\\media cache",
            "\\disk cache",
            "\\peak files\\",
            "\\render cache\\",
            "\\preview files\\",
            "\\npm-cache\\",
            "\\pnpm\\store\\",
            "\\yarn\\cache\\",
        ],
    ) || low.ends_with("\\temp")
        || low.ends_with("\\cache")
        || low.ends_with("\\crashdumps")
        || low.ends_with("\\d3dscache")
        || low.ends_with("\\dxcache")
}

fn is_media_folder_path(low: &str) -> bool {
    has_any(
        low,
        &[
            "\\jianyingpro",
            "\\capcut",
            "\\adobe\\",
            "\\photoshop",
            "\\lightroom",
            "\\premiere",
            "\\after effects",
            "\\davinci",
            "\\blender",
            "\\videos",
            "\\movies",
            "\\pictures",
            "\\photos",
            "\\photo\\",
            "\\images",
            "\\image\\",
            "\\img\\",
            "\\pics\\",
            "\\music",
            "\\audio",
            "\\sound\\",
            "\\sounds\\",
            "\\podcasts",
            "\\dcim",
            "\\camera",
            "\\saved pictures",
            "\\screenshots",
            "\\screenrecord",
            "\\screen records",
            "\\screenrecordings",
            "\\captures",
            "\\obs\\",
            "\\obs-studio",
            "\\bandicam",
            "\\bilibili",
            "\\douyin",
            "\\kuaishou",
            "\\qqmusic",
            "\\cloudmusic",
            "\\netease",
            "\\spotify",
            "\\wallpaper",
            "\\footage",
            "\\b-roll",
            "\\albums",
            "\\album\\",
            "\\gallery",
            "\\相册",
            "\\照片",
            "\\相片",
            "\\图片",
            "\\图像",
            "\\图库",
            "\\视频",
            "\\电影",
            "\\影片",
            "\\短片",
            "\\音乐",
            "\\音频",
            "\\录音",
            "\\歌单",
            "\\录屏",
            "\\屏幕录制",
            "\\截图",
            "\\截屏",
            "\\素材",
            "\\剪辑",
            "\\成片",
            "\\导出",
            "\\壁纸",
            "\\摄影",
            "\\原图",
            "\\影像",
            "\\动漫",
            "\\番剧",
            "\\剧集",
            "\\直播回放",
            "\\配音",
            "\\音效",
            "\\海报",
            "\\设计稿",
            "\\达芬奇",
            "\\剪映",
            "msg\\video",
            "filestorage\\video",
            "filestorage\\image",
        ],
    ) || has_any(
        low,
        &[
            "相册", "照片", "图片", "图库", "视频", "电影", "录屏", "截图", "截屏", "素材",
            "剪辑", "成片", "壁纸", "摄影", "原图", "音乐", "音频", "录音",
        ],
    )
}

fn is_video_ext(ext: &str) -> bool {
    matches!(
        ext,
        "mp4" | "mkv" | "mov" | "avi" | "flv" | "wmv" | "webm" | "m4v" | "mpg" | "mpeg"
            | "rmvb" | "rm" | "3gp" | "3g2" | "m2ts" | "mts" | "vob" | "ogv" | "asf" | "f4v"
            | "swf" | "divx" | "mod" | "tod"
    )
}

fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        "jpg" | "jpeg" | "jfif" | "png" | "gif" | "webp" | "heic" | "heif" | "avif" | "bmp"
            | "dib" | "tif" | "tiff" | "svg" | "ico" | "cur" | "raw" | "cr2" | "cr3" | "nef"
            | "nrw" | "arw" | "dng" | "orf" | "rw2" | "pef" | "srw" | "raf" | "psd" | "psb"
            | "ai" | "eps" | "xcf" | "hdr" | "exr" | "tga" | "dds" | "jp2" | "jxl"
    )
}

fn is_audio_ext(ext: &str) -> bool {
    matches!(
        ext,
        "mp3" | "wav" | "flac" | "aac" | "m4a" | "ogg" | "oga" | "opus" | "wma" | "ape" | "alac"
            | "aiff" | "aif" | "mid" | "midi" | "amr" | "mka" | "ac3" | "dts" | "wv" | "mpc"
    )
}

fn is_creative_ext(ext: &str) -> bool {
    matches!(
        ext,
        "prproj" | "aep" | "aex" | "ffx" | "mogrt" | "prfpset" | "drp" | "veg" | "fcpbundle"
            | "blend" | "c4d" | "fbx" | "obj" | "glb" | "gltf" | "max" | "ma" | "mb" | "lrcat"
            | "dpx" | "cube" | "3dl" | "lut" | "spi3d" | "srt" | "ass" | "vtt" | "lrc"
    )
}

fn is_dev_code_context(low: &str) -> bool {
    has_any(
        low,
        &[
            "\\src\\", "\\lib\\", "\\components\\", "\\pages\\", "\\scripts\\", "\\tests\\",
            "\\frontend\\", "\\web\\", "\\client\\", "\\server\\", "\\packages\\", "\\types\\",
            "\\modules\\", "\\repo", "\\code", "\\dev\\",
        ],
    )
}

/// Classifies a file or folder path using priority rules:
/// System -> Dev/AI path -> Game/App path -> Cache/Temp path -> File extension -> Folder keyword.
/// This prevents Docker `.raw`, game `.bin`/`.png`, browser cache `.jpg`, or OS `.ico` from
/// being misclassified as personal media, while letting `Downloads\movie.mp4` and WeChat videos
/// be accurately recognized as `media_video`.
#[inline]
pub fn fold_path_ascii(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch == '/' {
            out.push('\\');
        } else if ch.is_ascii_uppercase() {
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_ascii() {
            out.push(ch);
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out
}

pub fn classify_file_with_size(path: &str, size_bytes: u64) -> &'static str {
    let low = fold_path_ascii(path);
    if is_system_path(&low) {
        return "system_reserved";
    }
    if is_dev_ai_path(&low) {
        return "dev_ai";
    }
    if is_game_or_app_path(&low) {
        return "apps_archives";
    }
    if is_cache_temp_path(&low) {
        return "cache_temp";
    }

    let ext = ext_lower(&low);
    if !ext.is_empty() {
        if is_video_ext(ext) || is_image_ext(ext) || is_audio_ext(ext) || is_creative_ext(ext) {
            return "media_video";
        }
        if ext == "ts" {
            return if is_media_folder_path(&low) || (size_bytes >= 5 * 1024 * 1024 && !is_dev_code_context(&low)) {
                "media_video"
            } else {
                "dev_ai"
            };
        }
        if matches!(
            ext,
            "gguf" | "safetensors" | "ckpt" | "pt" | "pth" | "onnx" | "vhdx" | "vmdk" | "qcow2"
                | "parquet" | "py" | "rs" | "tsx" | "jsx" | "c" | "cpp" | "cc" | "h" | "hpp"
                | "java" | "go" | "ipynb" | "whl" | "wasm"
        ) {
            return "dev_ai";
        }
        if matches!(
            ext,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "md" | "csv"
                | "epub" | "mobi" | "rtf" | "wps" | "et" | "dps" | "odt" | "ods" | "odp"
        ) {
            return "docs_office";
        }
        if matches!(
            ext,
            "exe" | "msi" | "msix" | "dll" | "iso" | "img" | "zip" | "rar" | "7z" | "tar" | "gz"
                | "xz" | "zst" | "pak" | "vpk" | "bundle" | "apk" | "cab" | "dmg" | "asar"
        ) {
            return "apps_archives";
        }
        if matches!(
            ext,
            "tmp" | "temp" | "dmp" | "log" | "bak" | "old" | "cache" | "crdownload" | "part"
                | "pek" | "cfa"
        ) {
            return "cache_temp";
        }
    }

    if is_media_folder_path(&low) {
        return "media_video";
    }
    if has_any(
        &low,
        &[
            "\\documents", "\\desktop", "\\downloads", "\\wechat", "\\xwechat", "\\tencent files",
            "\\larkshell", "\\feishu", "\\onedrive", "文档", "下载", "桌面", "资料", "课件",
            "论文", "简历", "电子书",
        ],
    ) {
        return "docs_office";
    }
    "other_used"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileSafetyInfo {
    pub tier: &'static str, // "system" | "game_app" | "review" | "user_safe"
    pub badge_zh: &'static str,
    pub badge_en: &'static str,
    pub allow_recycle: bool,
}

#[derive(Debug, Clone)]
pub struct InstalledAppMeta {
    pub name: String,
    pub publisher: String,
    pub install_loc: String,
    pub install_root_norm: String,
    pub est_bytes: u64,
    pub sys_comp: u32,
}

/// Shared cached registry-only Uninstall metadata crawl (120s TTL, zero disk I/O).
/// Used by safety roots, installed apps list, AND orphan detection (preventing `<50MB` / `#81+` false positives!).
pub fn collect_installed_app_metadata() -> Vec<InstalledAppMeta> {
    use std::sync::{Mutex, OnceLock};
    static META_CACHE: OnceLock<Mutex<Option<(Instant, Vec<InstalledAppMeta>)>>> = OnceLock::new();
    let lock = META_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(g) = lock.lock() {
        if let Some((ts, ref cached)) = *g {
            if ts.elapsed().as_secs() < 120 {
                return cached.clone();
            }
        }
    }
    let mut out = Vec::new();
    let hives = [
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
        (HKEY_CURRENT_USER, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
    ];
    for (hive, subkey) in hives {
        let wsub = to_wide_null(subkey);
        let mut hroot: HKEY = std::ptr::null_mut();
        if unsafe { RegOpenKeyExW(hive, wsub.as_ptr(), 0, KEY_READ, &mut hroot) } != 0 {
            continue;
        }
        let mut idx = 0u32;
        let mut name_buf = vec![0u16; 256];
        loop {
            let mut nlen = name_buf.len() as u32;
            if unsafe {
                RegEnumKeyExW(hroot, idx, name_buf.as_mut_ptr(), &mut nlen, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
            } != 0 {
                break;
            }
            idx += 1;
            let child = String::from_utf16_lossy(&name_buf[..nlen as usize]);
            let wchild = to_wide_null(&child);
            let mut hsub: HKEY = std::ptr::null_mut();
            if unsafe { RegOpenKeyExW(hroot, wchild.as_ptr(), 0, KEY_READ, &mut hsub) } != 0 {
                continue;
            }
            let dname = reg_read_string(hsub, "DisplayName").unwrap_or_default();
            let publisher = reg_read_string(hsub, "Publisher").unwrap_or_default();
            let install_loc = reg_read_string(hsub, "InstallLocation").unwrap_or_default();
            let sys_comp = reg_read_dword(hsub, "SystemComponent").unwrap_or(0);
            let est_kb = reg_read_dword(hsub, "EstimatedSize").unwrap_or(0) as u64;
            let install_root_norm = fold_path_ascii(install_loc.trim().trim_matches('"').trim_end_matches(&['\\', '/'][..]));
            if !dname.is_empty() || !install_root_norm.is_empty() {
                out.push(InstalledAppMeta {
                    name: dname,
                    publisher,
                    install_loc,
                    install_root_norm,
                    est_bytes: est_kb * 1024,
                    sys_comp,
                });
            }
            unsafe { RegCloseKey(hsub) };
        }
        unsafe { RegCloseKey(hroot) };
    }
    if let Ok(mut g) = lock.lock() {
        *g = Some((Instant::now(), out.clone()));
    }
    out
}

/// Fast (<0.05 ms cached) registry-only read of installed app `InstallLocation` roots (zero disk sizing!).
pub fn collect_installed_app_roots() -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for m in collect_installed_app_metadata() {
        let norm = &m.install_root_norm;
        if norm.len() >= 8 && norm.matches('\\').count() >= 1 && !norm.ends_with("\\users") && seen.insert(norm.clone()) {
            roots.push(norm.clone());
        }
    }
    roots
}

/// Unified 4-tier safety guardrail classifying OS core, installed apps/games, review items, and user files.
/// Blocks red Recycle buttons on Steam/Epic/Naraka game assets & installed program dirs outside `Program Files`!
pub fn classify_file_safety(path: &str, app_roots: &[String]) -> FileSafetyInfo {
    let p = Path::new(path);
    let low = fold_path_ascii(path);
    if !native_cleanup::is_safe_to_recycle(p)
        || native_cleanup::is_cloud_placeholder(p)
        || is_system_path(&low)
        || low.contains("\\windowsapps\\")
    {
        return FileSafetyInfo {
            tier: "system",
            badge_zh: "系统锁定",
            badge_en: "Locked",
            allow_recycle: false,
        };
    }

    let is_game_or_prog_path = has_any(
        &low,
        &[
            "\\steamlibrary\\",
            "\\steamapps\\common\\",
            "\\epic games\\",
            "\\wegameapps\\",
            "\\wegame\\",
            "\\riot games\\",
            "\\battle.net\\",
            "\\ubisoft game launcher\\",
            "\\gog galaxy\\games\\",
            "\\origin games\\",
            "\\ea games\\",
            "\\xboxgames\\",
            "\\appdata\\local\\programs\\",
            "\\program files\\",
            "\\program files (x86)\\",
            "_data\\streamingassets\\",
            "_data\\resources",
            "\\node_modules\\",
            "\\.venv\\",
            "\\site-packages\\",
            "\\target\\release\\",
            "\\target\\debug\\",
        ],
    );
    let hits_installed_root = app_roots.iter().any(|r| {
        !r.is_empty() && (low == *r || low.starts_with(&format!("{r}\\")))
    });
    let ext = ext_lower(&low);
    let is_game_pack_ext = matches!(
        ext,
        "ress" | "assets" | "pak" | "vpk" | "utoc" | "ucas" | "dll" | "so" | "sys" | "drv"
            | "bsa" | "ba2" | "rpf" | "pck" | "wad" | "npk" | "asar" | "bundle"
    );
    let in_user_drop = has_any(&low, &["\\downloads\\", "\\desktop\\", "\\temp\\", "\\tmp\\"]);
    if is_game_or_prog_path || hits_installed_root || (is_game_pack_ext && !in_user_drop) {
        return FileSafetyInfo {
            tier: "game_app",
            badge_zh: "游戏/软件·勿删",
            badge_en: "App/Game",
            allow_recycle: false,
        };
    }

    let is_engine_pack_name = low.contains("_data\\")
        && (ext.is_empty() || matches!(ext, "bin" | "dat" | "res" | "resource" | "sharedassets"));
    if is_engine_pack_name {
        return FileSafetyInfo {
            tier: "game_app",
            badge_zh: "游戏/软件·勿删",
            badge_en: "App/Game",
            allow_recycle: false,
        };
    }

    if matches!(ext, "vhdx" | "vmdk" | "qcow2" | "raw" | "gguf" | "safetensors" | "ckpt" | "pt" | "pth" | "onnx")
        || has_any(&low, &["\\appdata\\roaming\\", "\\appdata\\local\\", "\\.ollama\\", "\\.cache\\"])
    {
        return FileSafetyInfo {
            tier: "review",
            badge_zh: "先核对",
            badge_en: "Review",
            allow_recycle: true,
        };
    }

    FileSafetyInfo {
        tier: "user_safe",
        badge_zh: "可看看",
        badge_en: "User File",
        allow_recycle: true,
    }
}

/// Fast Win32 process snapshot returning lowercase process image names (e.g. `ugreen_nas_pro.exe`).
pub fn list_running_process_names_lower() -> Vec<String> {
    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessEntry32W {
        dwSize: u32,
        cntUsage: u32,
        th32ProcessID: u32,
        th32DefaultHeapID: usize,
        th32ModuleID: u32,
        cntThreads: u32,
        th32ParentProcessID: u32,
        pcPriClassBase: i32,
        dwFlags: u32,
        szExeFile: [u16; 260],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut core::ffi::c_void;
        fn Process32FirstW(h_snap: *mut core::ffi::c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snap: *mut core::ffi::c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(h: *mut core::ffi::c_void) -> i32;
    }
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap.is_null() || snap as isize == -1 {
            return out;
        }
        let mut pe: ProcessEntry32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let len = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(260);
                let nm = String::from_utf16_lossy(&pe.szExeFile[..len]).to_lowercase();
                if !nm.is_empty() {
                    out.push(nm);
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

fn folder_has_recent_write(root: &Path, max_age_days: u64, max_entries: usize) -> bool {
    let now = SystemTime::now();
    let cutoff = std::time::Duration::from_secs(max_age_days.saturating_mul(86_400));
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0usize;
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue; };
        for ent in rd.flatten() {
            seen += 1;
            if seen > max_entries {
                return true; // fail-safe: large active portable dirs must not be falsely flagged as stale orphans
            }
            if let Ok(md) = ent.metadata() {
                if let Ok(mt) = md.modified() {
                    if let Ok(age) = now.duration_since(mt) {
                        if age < cutoff {
                            return true;
                        }
                    }
                }
                if md.is_dir() && !native_cleanup::is_reparse_point_path(&ent.path()) {
                    stack.push(ent.path());
                }
            }
        }
    }
    false
}

pub fn classify_name(path: &str) -> &'static str {
    classify_file_with_size(path, 0)
}

fn dominant_category_hint(cat: &str) -> &'static str {
    match cat {
        "media_video" => "内含大量视频 / 图片 / 音频文件（按内容识别）",
        "dev_ai" => "内含大量代码 / AI 模型 / 开发数据",
        "apps_archives" => "内含大量安装包 / 压缩包 / 软件或游戏资源",
        "docs_office" => "内含大量文档 / 表格 / 演示或电子书",
        "cache_temp" => "内含大量临时文件 / 缓存或日志",
        "system_reserved" => "内含系统相关文件，请谨慎操作",
        _ => "普通文件夹，点开看里面",
    }
}

pub fn category_display(cat: &str) -> &'static str {
    match cat {
        "system_reserved" => "系统保留",
        "apps_archives" => "软件与游戏",
        "dev_ai" => "开发与 AI",
        "media_video" => "视频音频图片",
        "docs_office" => "文档与下载",
        "cache_temp" => "缓存与临时",
        "free" => "可用空间",
        _ => "其它已用空间",
    }
}

pub fn infer_short_hint(path: &str) -> &'static str {
    let low = path.to_lowercase().replace('/', "\\");
    let ext = ext_lower(&low);
    if low.ends_with("\\swapfile.sys") || low.ends_with("\\pagefile.sys") || low.ends_with("\\hiberfil.sys") {
        "Windows 虚拟内存 / 休眠系统文件，禁止删除"
    } else if low.contains("\\windows") {
        "Windows 核心系统文件，禁止删除"
    } else if low.contains("\\programdata") {
        "共享程序数据与系统缓存"
    } else if low.contains("\\d3dscache") || low.contains("\\dxcache") || low.contains("\\nvidia") {
        "显卡着色器缓存，可安全再生"
    } else if low.contains("\\crashdumps") {
        "软件闪退转储 (.dmp)，可安全清理"
    } else if low.contains("\\jianyingpro") && low.contains("\\cache")
        || low.contains("\\adobe") && (low.contains("\\media cache") || low.contains("\\disk cache"))
    {
        "剪辑软件渲染代理缓存，可安全再生"
    } else if is_cache_temp_path(&low) {
        "临时 / 缓存目录，占用中自动跳过"
    } else if low.contains("\\docker") {
        "Docker 镜像与虚拟盘 (VHDX)"
    } else if low.contains("\\ollama") || low.contains("\\huggingface") || low.contains("\\comfyui") {
        "AI 模型权重与缓存"
    } else if low.contains("\\pip") || low.contains("\\uv") || low.contains("\\npm-cache") {
        "开发包下载缓存，可按需清理"
    } else if low.contains("\\steam") || low.contains("\\wegame") || low.contains("\\epic games") {
        "游戏平台与本体资源，建议移至数据盘"
    } else if low.contains("\\program files") || low.contains("\\windowsapps") {
        "已安装软件程序目录"
    } else if is_game_or_app_path(&low) {
        "大型游戏客户端与本地资源目录（建议移至数据盘）"
    } else if is_video_ext(ext) || (ext == "ts" && is_media_folder_path(&low)) {
        "视频文件（录屏 / 电影 / 剪辑成片）"
    } else if is_image_ext(ext) {
        "图片 / 照片 / 截图 / 设计原稿"
    } else if is_audio_ext(ext) {
        "音频 / 音乐 / 录音文件"
    } else if is_creative_ext(ext) {
        "剪辑工程 / 三维模型 / 字幕文件"
    } else if low.contains("\\wechat") || low.contains("\\xwechat") || low.contains("\\tencent files") {
        "聊天与接收文件，建议迁盘勿直接删"
    } else if low.contains("\\larkshell") || low.contains("\\feishu") {
        "飞书本地缓存与数据，仅 cache/aha 可清"
    } else if low.contains("\\jianyingpro") || low.contains("\\capcut") {
        "剪映工程与素材数据"
    } else if low.contains("\\adobe") {
        "Adobe 软件工程与媒体文件"
    } else if is_media_folder_path(&low) {
        "图片 / 视频 / 音频媒体目录（相册/录屏/素材）"
    } else if low.contains("\\users") && low.ends_with("\\users") {
        "用户账户根目录（含桌面/下载/AppData）"
    } else if low.contains("\\downloads") {
        "下载目录，注意清理过期安装包"
    } else if low.contains("\\desktop") {
        "桌面文件，建议定期归档"
    } else if low.contains("\\documents") {
        "我的文档（含软件配置与存档）"
    } else if low.contains("\\appdata") {
        "应用配置与缓存目录"
    } else {
        "普通文件夹，点开看里面"
    }
}

fn extract_path_segment_tokens(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for seg in raw.replace('/', "\\").split('\\') {
        let s = seg.trim().to_lowercase();
        if s.is_empty() || (s.len() == 2 && s.ends_with(':')) { continue; }
        tokens.push(s.clone());
        for part in s.split(|c: char| !c.is_ascii_alphanumeric() && !(('\u{4e00}'..='\u{9fff}').contains(&c))) {
            if !part.is_empty() {
                tokens.push(part.to_string());
            }
        }
    }
    tokens
}

pub fn dir_has_protected_docs_or_repo(p: &Path) -> (bool, bool) {
    if !p.is_dir() { return (false, false); }
    let mut has_repo = false;
    let mut has_docs = false;
    if let Ok(rd) = fs::read_dir(p) {
        for ent in rd.flatten().take(120) {
            let nl = ent.file_name().to_string_lossy().to_lowercase();
            if matches!(nl.as_str(), ".git" | "package.json" | "pyproject.toml" | "cargo.toml") {
                has_repo = true;
            }
            if let Some(ext) = Path::new(&nl).extension().and_then(|e| e.to_str()) {
                if matches!(ext, "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "wps" | "psd" | "dwg" | "kdbx" | "pfx" | "pem" | "key" | "sqlite" | "db") {
                    has_docs = true;
                }
            }
            if has_repo && has_docs { break; }
        }
    }
    (has_repo, has_docs)
}

pub fn explain_path_offline(raw_path: &str) -> FolderHint {
    let trimmed = raw_path.trim();
    let low = trimmed.to_lowercase().replace('/', "\\");
    let cat = classify_name(trimmed);
    let safe = native_cleanup::is_safe_to_recycle(Path::new(trimmed));
    let p_obj = Path::new(trimmed);

    if native_cleanup::is_reparse_point_attr(p_obj) {
        return FolderHint {
            category_id: "system_reserved",
            category_label: "软连接入口",
            badge_label: "硬保护 · 已搬家联接",
            title: "NTFS 无损搬家目录联接点 (Junction)",
            what_is_it: "这是已完成无损迁移的 NTFS 软连接映射入口，真实数据保存在独立数据盘上。".to_string(),
            can_delete: "切勿直接删除该入口；如需改回原位请在「无损搬家 -> 软连接修复」点搬回原位。",
            risk: "L3",
        };
    }

    if !safe || low.contains("\\windows\\system32") || low.ends_with(":\\windows") {
        let is_user_lib = std::env::var("USERPROFILE").ok().is_some_and(|prof| {
            let p = prof.to_lowercase().replace('/', "\\");
            let p = p.trim_end_matches('\\');
            let tl = low.trim_end_matches('\\');
            tl == format!("{p}\\downloads")
                || tl == format!("{p}\\documents")
                || tl == format!("{p}\\pictures")
                || tl == format!("{p}\\videos")
                || tl == format!("{p}\\music")
                || tl == format!("{p}\\desktop")
        });
        if is_user_lib {
            return FolderHint {
                category_id: "docs_office",
                category_label: "个人常用目录",
                badge_label: "可整理/搬家 · 别整夹删",
                title: "个人常用文件夹（不要整文件夹删除）",
                what_is_it: format!("「{trimmed}」是你自己的下载/文档/桌面/图片/影音文件夹。里面通常存着重要文件，所以默认禁止一键整夹清空。"),
                can_delete: "可以进「自动整理」按类型分类，或点下方「搬家」把整个文件夹挪到 D/E 盘省空间。",
                risk: "L2",
            };
        }
        return FolderHint {
            category_id: "system_reserved",
            category_label: "系统保留",
            badge_label: "硬保护 · 禁止删",
            title: "受保护的系统 / 仓库核心路径",
            what_is_it: format!("「{trimmed}」命中 TidyDrive 不可变保护名单，属于系统运行、安装程序根目录、代码仓库或个人根目录。"),
            can_delete: "禁止直接删除。如空间吃紧，请查看内部具体的 Temp/Cache 子目录或通过系统卸载。",
            risk: "L3",
        };
    }

    let tokens = extract_path_segment_tokens(trimmed);
    let ext = ext_lower(&low);
    let (has_repo, has_dir_docs) = dir_has_protected_docs_or_repo(p_obj);
    if has_repo {
        return FolderHint {
            category_id: "dev_ai",
            category_label: "代码与工程",
            badge_label: "受保护 · 工程仓库",
            title: "软件代码仓库或开发项目目录",
            what_is_it: "检测到 .git / Cargo.toml / package.json / pyproject.toml 等工程清单文件，属于源代码项目。".to_string(),
            can_delete: "禁止整体清理；若膨胀严重仅清理里面的 node_modules / target / .venv 或整体搬家去数据盘。",
            risk: "L3",
        };
    }

    let is_doc_token = tokens.iter().any(|t| matches!(
        t.as_str(),
        "doc" | "docs" | "document" | "documents" | "contract" | "contracts" | "bid" | "bidding"
        | "tender" | "finance" | "invoice" | "project" | "projects" | "work" | "archive" | "backup"
        | "backups" | "合同" | "标书" | "投标" | "文档" | "财务" | "项目" | "资料" | "客户" | "档案"
    ));
    let is_doc_ext = matches!(ext, "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "wps" | "psd" | "dwg" | "kdbx" | "pfx" | "pem" | "key" | "sqlite" | "db");
    if is_doc_ext || is_doc_token || has_dir_docs {
        return FolderHint {
            category_id: "docs_office",
            category_label: "文档与资料",
            badge_label: "办公资料 · 禁误删",
            title: "办公文档 / 合同资料 / 个人核心文件",
            what_is_it: "检测到 PDF/Office 文档、密钥/数据库、或合同/项目资料目录特征，即使混杂少量 .log/.tmp 也不属纯缓存。".to_string(),
            can_delete: "禁止一键当作缓存清理；如需腾出 C 盘请先点「打开位置」人工核对或使用无损搬家。",
            risk: "L2",
        };
    }

    let is_strict_cache_token = tokens.iter().any(|t| matches!(
        t.as_str(),
        "d3dscache" | "dxcache" | "glcache" | "crashdumps" | "minidump" | "temp" | "tmp" | "gpucache" | "codecache" | "shadercache" | "cache" | "caches"
    ));
    if is_strict_cache_token || matches!(ext, "tmp" | "dmp") {
        return FolderHint {
            category_id: "cache_temp",
            category_label: "缓存与临时",
            badge_label: "放心清 · L1",
            title: "可再生临时文件 / 着色器 / 崩溃转储",
            what_is_it: "由 Windows、显卡驱动或应用程序运行过程中生成的临时数据，清理后系统会在需要时自动重建。".to_string(),
            can_delete: "可以安全移入回收站。正在被程序占用的文件会自动跳过。",
            risk: "L1",
        };
    }

    if low.contains("\\ollama")
        || low.contains("\\.ollama")
        || low.contains("\\huggingface")
        || low.contains("\\comfyui")
        || low.contains("\\docker")
        || low.contains("\\.docker")
    {
        return FolderHint {
            category_id: "dev_ai",
            category_label: "开发与 AI",
            badge_label: "核对后清 · 建议搬家",
            title: "AI 模型 / Docker 虚拟镜像数据",
            what_is_it: "通常是体积动辄数 GB 到数十 GB 的模型权重或容器虚拟磁盘，不属于垃圾文件，但极易撑爆 C 盘。".to_string(),
            can_delete: "不建议盲目删除；优先通过环境变量或搬家移至数据盘（如 D:/E:）。",
            risk: "L2",
        };
    }

    if low.contains("\\wechat") || low.contains("\\xwechat") || low.contains("\\tencent files") || low.contains("\\larkshell") {
        return FolderHint {
            category_id: "docs_office",
            category_label: "社交与办公",
            badge_label: "核对后清 · 勿删聊天",
            title: "即时通讯软件本地数据",
            what_is_it: "包含聊天记录、群图片、接收的文档和离线缓存。飞书仅 `LarkShell\\aha` 属离线缓存；微信整体禁止误删。".to_string(),
            can_delete: "建议在软件设置内迁移保存目录，或仅清理明确可再生的缓存子项。",
            risk: "L2",
        };
    }

    if low.contains("\\steam") || low.contains("\\wegame") || low.contains("\\epic games") || low.contains("\\mihoyo") || low.contains("\\games") {
        return FolderHint {
            category_id: "apps_archives",
            category_label: "软件与游戏",
            badge_label: "游戏资源 · 建议搬家",
            title: "游戏平台与大型安装包/资源",
            what_is_it: "属于游戏客户端、更新补丁或本地资源包，往往占用数十 GB，且后缀常见 `.bin`/`.pak`/`.raw`。".to_string(),
            can_delete: "若仍在玩请勿删，建议在平台设置中迁移库目录到其他盘；不再玩通过平台卸载。",
            risk: "L2",
        };
    }

    if low.contains("\\pip\\cache") || low.contains("\\uv\\cache") || low.contains("\\npm-cache") || low.contains("\\.cargo\\registry") {
        return FolderHint {
            category_id: "dev_ai",
            category_label: "开发与 AI",
            badge_label: "可清理 · L1/L2",
            title: "开发包管理器下载缓存",
            what_is_it: "pip / uv / npm / Cargo 下载依赖时保留的本地归档，后续安装可离线复用。".to_string(),
            can_delete: "联网环境下可安全清理（删后下次重下即可），建议先移入回收站。",
            risk: "L1",
        };
    }

    if low.contains("\\jianyingpro") && low.contains("\\cache")
        || low.contains("\\adobe") && (low.contains("\\media cache") || low.contains("\\disk cache"))
    {
        return FolderHint {
            category_id: "media_video",
            category_label: "视频音频图片",
            badge_label: "放心清 · 代理缓存",
            title: "剪辑软件渲染代理缓存",
            what_is_it: "剪映 / PR / AE 预览视频时生成的解码代理和峰值文件，不含原始素材与工程。".to_string(),
            can_delete: "可以安全清理；下次打开旧工程时软件会重新生成缓存。",
            risk: "L1",
        };
    }

    let ext = ext_lower(&low);
    if cat == "media_video" {
        let (title, desc) = if is_video_ext(ext) || (ext == "ts" && is_media_folder_path(&low)) {
            (
                "视频 / 录屏 / 剪辑成片文件",
                "按扩展名识别为视频媒体文件（常见于录屏、电影、手机备份或剪辑导出）。",
            )
        } else if is_image_ext(ext) {
            (
                "图片 / 照片 / 截图 / 设计原稿",
                "按扩展名识别为图片或摄影/设计原稿文件（含 RAW/PSD/HEIC/PNG/JPG 等）。",
            )
        } else if is_audio_ext(ext) {
            (
                "音频 / 音乐 / 录音文件",
                "按扩展名识别为音频或音乐文件（含 MP3/FLAC/WAV/AAC/M4A 等）。",
            )
        } else if is_creative_ext(ext) {
            (
                "剪辑工程 / 三维 / 字幕创作文件",
                "属于视频工程、三维建模或配套字幕文件，删除可能导致相关工程丢失链接。",
            )
        } else {
            (
                "图片 / 视频 / 音频媒体目录",
                "命中常见相册、截图、录屏、素材或音视频软件目录特征。",
            )
        };
        return FolderHint {
            category_id: "media_video",
            category_label: "视频音频图片",
            badge_label: "个人媒体 · 核对后清",
            title,
            what_is_it: format!("{desc} 未联网也未上传任何文件路径。"),
            can_delete: "属于个人内容或创作素材，请先「打开位置」确认；若占满 C 盘，建议搬家到 D:/E: 数据盘。",
            risk: "L2",
        };
    }

    let _ = explain_path_offline; // keep exported cleanly
    FolderHint {
        category_id: cat,
        category_label: category_display(cat),
        badge_label: "人工核对 · L2",
        title: infer_short_hint(trimmed),
        what_is_it: format!("离线规则已根据路径特征归类为「{}」，未联网也未上传任何文件路径。", category_display(cat)),
        can_delete: "建议先点击「打开位置」确认内部文件来源；删除时 TidyDrive 会先移入回收站。",
        risk: "L2",
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct DeepPathStats {
    pub exists: bool,
    pub total_bytes: u64,
    pub file_count: u64,
    pub top_exts: Vec<(String, u64)>,
}

/// Samples real size, file count & extension distribution on disk for rich AI path inspection.
#[allow(dead_code)]
pub fn inspect_path_deep(raw_path: &str) -> DeepPathStats {
    let p = Path::new(raw_path.trim());
    if !p.exists() {
        return DeepPathStats { exists: false, total_bytes: 0, file_count: 0, top_exts: Vec::new() };
    }
    if p.is_file() {
        let sz = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let ext = p.extension().and_then(|e| e.to_str()).map(|e| format!(".{}", e.to_lowercase())).unwrap_or_else(|| "(无后缀)".into());
        return DeepPathStats { exists: true, total_bytes: sz, file_count: 1, top_exts: vec![(ext, sz)] };
    }
    let mut queue = VecDeque::new();
    queue.push_back(p.to_string_lossy().into_owned());
    let mut total_bytes = 0u64;
    let mut file_count = 0u64;
    let mut visited = 0u64;
    let mut ext_map: HashMap<String, u64> = HashMap::new();
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    while let Some(cur) = queue.pop_front() {
        if visited >= 8_000 { break; }
        let pattern = if cur.ends_with('\\') { format!("{cur}*") } else { format!("{cur}\\*") };
        let wpat = to_wide_null(&pattern);
        let h = unsafe {
            FindFirstFileExW(wpat.as_ptr(), FindExInfoBasic, &mut data as *mut _ as *mut _, FindExSearchNameMatch, std::ptr::null(), FIND_FIRST_EX_LARGE_FETCH)
        };
        if h == INVALID_HANDLE_VALUE || h.is_null() { continue; }
        loop {
            let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(MAX_PATH as usize);
            let name = String::from_utf16_lossy(&data.cFileName[..len]);
            if name != "." && name != ".." {
                visited += 1;
                let attrs = data.dwFileAttributes;
                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
                let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
                if !is_reparse {
                    let full = if cur.ends_with('\\') { format!("{cur}{name}") } else { format!("{cur}\\{name}") };
                    if is_dir {
                        queue.push_back(full);
                    } else {
                        let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                        total_bytes = total_bytes.saturating_add(sz);
                        file_count += 1;
                        let ext = Path::new(&name).extension().and_then(|e| e.to_str()).map(|e| format!(".{}", e.to_lowercase())).unwrap_or_else(|| "(无后缀)".into());
                        *ext_map.entry(ext).or_insert(0) += sz;
                    }
                }
            }
            if visited >= 8_000 || unsafe { FindNextFileW(h, &mut data) } == 0 { break; }
        }
        unsafe { FindClose(h) };
    }
    let mut top_exts: Vec<(String, u64)> = ext_map.into_iter().collect();
    top_exts.sort_by(|a, b| b.1.cmp(&a.1));
    top_exts.truncate(5);
    DeepPathStats { exists: true, total_bytes, file_count, top_exts }
}

struct CatDirMeasure {
    total_bytes: u64,
    file_count: u64,
    cat_sums: [u64; 6],
}

fn measure_dir_with_categories(root: &Path, max_entries: u64) -> CatDirMeasure {
    let mut queue = VecDeque::new();
    queue.push_back(root.to_string_lossy().into_owned());
    let mut total_bytes: u64 = 0;
    let mut file_count: u64 = 0;
    let mut cat_sums = [0u64; 6];
    let mut visited: u64 = 0;

    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    while let Some(cur) = queue.pop_front() {
        if visited >= max_entries {
            break;
        }
        let pattern = if cur.ends_with('\\') {
            format!("{cur}*")
        } else {
            format!("{cur}\\*")
        };
        let wpat = to_wide_null(&pattern);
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
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            continue;
        }
        loop {
            let len = data
                .cFileName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(MAX_PATH as usize);
            let name = String::from_utf16_lossy(&data.cFileName[..len]);
            if name != "." && name != ".." {
                visited += 1;
                let attrs = data.dwFileAttributes;
                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
                let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
                if !is_reparse {
                    let child = if cur.ends_with('\\') {
                        format!("{cur}{name}")
                    } else {
                        format!("{cur}\\{name}")
                    };
                    if is_dir {
                        let nl = name.to_lowercase();
                        if nl != "$recycle.bin"
                    && nl != "system volume information"
                    && nl != ".git"
                    && !nl.contains(".__td_bak_")
                    && !nl.contains(".bak_migrate")
                    && !nl.contains(".restoring_")
                    && !nl.contains(".restored_old_")
                {
                            queue.push_back(child);
                        }
                    } else {
                        let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                        total_bytes = total_bytes.saturating_add(sz);
                        file_count += 1;
                        if let Some(ci) = cat_index(classify_file_with_size(&child, sz)) {
                            cat_sums[ci] = cat_sums[ci].saturating_add(sz);
                        }
                    }
                }
            }
            if visited >= max_entries {
                break;
            }
            if unsafe { FindNextFileW(h, &mut data) } == 0 {
                break;
            }
        }
        unsafe { FindClose(h) };
    }

    CatDirMeasure {
        total_bytes,
        file_count,
        cat_sums,
    }
}

/// Fairly splits budget across each user's top-level subfolders (Videos, Pictures, Downloads,
/// AppData, .ollama, etc.) so one huge folder cannot starve personal media files out of the
/// C: storage breakdown bar.
fn measure_users_root_categorized(users_root: &Path) -> CatDirMeasure {
    let mut sub_targets: Vec<(PathBuf, u64)> = Vec::new();
    let mut direct_bytes = 0u64;
    let mut direct_files = 0u64;
    let mut direct_cats = [0u64; 6];

    let Ok(users) = fs::read_dir(users_root) else {
        return measure_dir_with_categories(users_root, 12_000);
    };
    for uent in users.flatten() {
        let upath = uent.path();
        let Ok(umeta) = fs::symlink_metadata(&upath) else { continue; };
        if crate::native_cleanup::is_reparse_point_path(&upath) || !umeta.is_dir() {
            if umeta.is_file() {
                let sz = umeta.len();
                let pstr = upath.to_string_lossy().into_owned();
                direct_bytes = direct_bytes.saturating_add(sz);
                direct_files += 1;
                if let Some(ci) = cat_index(classify_file_with_size(&pstr, sz)) {
                    direct_cats[ci] = direct_cats[ci].saturating_add(sz);
                }
            }
            continue;
        }
        let uname = uent.file_name().to_string_lossy().to_lowercase();
        let is_sys_user = matches!(uname.as_str(), "default" | "default user" | "all users" | "public");
        if is_sys_user {
            sub_targets.push((upath, 2_000));
            continue;
        }
        let Ok(children) = fs::read_dir(&upath) else { continue; };
        for cent in children.flatten() {
            let cpath = cent.path();
            let Ok(cmeta) = fs::symlink_metadata(&cpath) else { continue; };
            if crate::native_cleanup::is_reparse_point_path(&cpath) {
                continue;
            }
            if cmeta.is_file() {
                let sz = cmeta.len();
                let pstr = cpath.to_string_lossy().into_owned();
                direct_bytes = direct_bytes.saturating_add(sz);
                direct_files += 1;
                if let Some(ci) = cat_index(classify_file_with_size(&pstr, sz)) {
                    direct_cats[ci] = direct_cats[ci].saturating_add(sz);
                }
                continue;
            }
            let cname = cent.file_name().to_string_lossy().to_lowercase();
            if cname == "appdata" {
                // Split AppData\Local & Roaming one level deeper per app so one huge cache never starves others.
                if let Ok(ap_ents) = fs::read_dir(&cpath) {
                    for aent in ap_ents.flatten() {
                        let ap = aent.path();
                        let Ok(ameta) = fs::symlink_metadata(&ap) else { continue; };
                        if crate::native_cleanup::is_reparse_point_path(&ap) || !ameta.is_dir() { continue; }
                        let aname = aent.file_name().to_string_lossy().to_lowercase();
                        if aname == "local" || aname == "roaming" {
                            if let Ok(app_dirs) = fs::read_dir(&ap) {
                                let mut app_count = 0usize;
                                for dent in app_dirs.flatten() {
                                    let dp = dent.path();
                                    let Ok(dmeta) = fs::symlink_metadata(&dp) else { continue; };
                                    if crate::native_cleanup::is_reparse_point_path(&dp) { continue; }
                                    if dmeta.is_file() {
                                        let sz = dmeta.len();
                                        let pstr = dp.to_string_lossy().into_owned();
                                        direct_bytes = direct_bytes.saturating_add(sz);
                                        direct_files += 1;
                                        if let Some(ci) = cat_index(classify_file_with_size(&pstr, sz)) {
                                            direct_cats[ci] = direct_cats[ci].saturating_add(sz);
                                        }
                                    } else if dmeta.is_dir() && app_count < 160 {
                                        app_count += 1;
                                        sub_targets.push((dp, 3_000));
                                    }
                                }
                            } else {
                                sub_targets.push((ap, 10_000));
                            }
                        } else {
                            sub_targets.push((ap, 2_500));
                        }
                    }
                }
            } else {
                let budget = match cname.as_str() {
                    "videos" | "pictures" | "music" | "downloads" | "desktop" | "documents" => 10_000,
                    ".ollama" | ".cache" => 6_000,
                    _ => 3_500,
                };
                sub_targets.push((cpath, budget));
            }
        }
    }

    let mut total_bytes = direct_bytes;
    let mut file_count = direct_files;
    let mut cat_sums = direct_cats;
    if !sub_targets.is_empty() {
        let workers = sub_targets.len().min(6).max(1);
        let chunk_size = (sub_targets.len() + workers - 1) / workers;
        thread::scope(|scope| {
            let handles: Vec<_> = sub_targets
                .chunks(chunk_size.max(1))
                .map(|chunk| {
                    scope.spawn(move || {
                        let mut loc = CatDirMeasure { total_bytes: 0, file_count: 0, cat_sums: [0; 6] };
                        for (p, budget) in chunk {
                            let m = measure_dir_with_categories(p, *budget);
                            loc.total_bytes = loc.total_bytes.saturating_add(m.total_bytes);
                            loc.file_count = loc.file_count.saturating_add(m.file_count);
                            for i in 0..6 {
                                loc.cat_sums[i] = loc.cat_sums[i].saturating_add(m.cat_sums[i]);
                            }
                        }
                        loc
                    })
                })
                .collect();
            for h in handles {
                if let Ok(part) = h.join() {
                    total_bytes = total_bytes.saturating_add(part.total_bytes);
                    file_count = file_count.saturating_add(part.file_count);
                    for i in 0..6 {
                        cat_sums[i] = cat_sums[i].saturating_add(part.cat_sums[i]);
                    }
                }
            }
        });
    }

    CatDirMeasure { total_bytes, file_count, cat_sums }
}

fn pick_dominant_category(base_cat: &'static str, base_hint: &'static str, m: &CatDirMeasure) -> (&'static str, &'static str) {
    if base_cat != "other_used" || m.total_bytes == 0 {
        return (base_cat, base_hint);
    }
    let mut best_i = 0usize;
    let mut best_b = 0u64;
    for (i, &b) in m.cat_sums.iter().enumerate() {
        if b > best_b {
            best_b = b;
            best_i = i;
        }
    }
    if best_b > 0 && (best_b as f64) >= (m.total_bytes as f64) * 0.45 {
        let dom = CAT_IDS[best_i];
        let hint = if base_hint == "普通文件夹，点开看里面" {
            dominant_category_hint(dom)
        } else {
            base_hint
        };
        (dom, hint)
    } else {
        (base_cat, base_hint)
    }
}

/// Instant non-recursive directory listing (< 2ms): shows real file sizes immediately
/// and marks subfolders as `"测算中…"` so UI never lags showing stale parent items.
#[allow(dead_code)]
pub fn list_children_shallow(root: &Path, top_n: usize) -> (Vec<BreakdownItem>, f64) {
    let t0 = Instant::now();
    let Ok(rd) = fs::read_dir(root) else {
        return (Vec::new(), 0.0);
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        let nl = name.to_lowercase();
        if nl == "$recycle.bin" || nl == "system volume information" {
            continue;
        }
        let path = ent.path();
        let Ok(meta) = fs::symlink_metadata(&path) else { continue; };
        let is_reparse = crate::native_cleanup::is_reparse_point_path(&path);
        let pstr = path.to_string_lossy().into_owned();
        if meta.is_dir() {
            dirs.push(BreakdownItem {
                name,
                category: classify_name(&pstr),
                hint: if is_reparse { "目录联接 / 符号链接（不重复计入）" } else { "正在后台测算体积…" },
                path: pstr,
                is_dir: true,
                is_reparse,
                size_bytes: 0,
                file_count: 0,
            });
        } else {
            let sz = meta.len();
            let cat = classify_file_with_size(&pstr, sz);
            files.push(BreakdownItem {
                name,
                hint: infer_short_hint(&pstr),
                path: pstr,
                is_dir: false,
                is_reparse,
                size_bytes: sz,
                file_count: 1,
                category: cat,
            });
        }
    }
    files.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    dirs.extend(files);
    dirs.truncate(top_n);
    (dirs, t0.elapsed().as_secs_f64() * 1000.0)
}

fn list_children_categorized_opts(
    root: &Path,
    max_entries_per_child: u64,
    top_n: usize,
    fair_users_root: bool,
    exclusions: &[String],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (Vec<BreakdownItem>, [u64; 6], f64) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let t0 = Instant::now();
    let entries = match fs::read_dir(root) {
        Ok(rd) => rd,
        Err(_) => return (Vec::new(), [0; 6], 0.0),
    };
    let mut raw: Vec<(String, PathBuf, bool, bool)> = Vec::new();
    for ent in entries.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        let nl = name.to_lowercase();
        if nl == "$recycle.bin" || nl == "system volume information" {
            continue;
        }
        if !exclusions.is_empty() && crate::native_cleanup::hits_user_exclusions(&path, exclusions) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let is_reparse = crate::native_cleanup::is_reparse_point_path(&path);
        let is_dir = meta.is_dir();
        raw.push((name, path, is_dir, is_reparse));
    }

    // Dynamic work-stealing queue eliminates tail latency when one giant folder shares a static chunk.
    let workers = raw.len().min(6).max(1);
    let next_idx = AtomicUsize::new(0);
    let raw_ref = &raw;
    let next_ref = &next_idx;
    let mut items = Vec::with_capacity(raw.len());
    let mut total_cats = [0u64; 6];
    thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(move || {
                    let mut local = Vec::new();
                    let mut loc_cats = [0u64; 6];
                    loop {
                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                            break;
                        }
                        let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= raw_ref.len() {
                            break;
                        }
                        let (name, path, is_dir, is_reparse) = &raw_ref[idx];
                        let pstr = path.to_string_lossy().into_owned();
                        if *is_dir && !*is_reparse {
                            let is_users = fair_users_root && name.eq_ignore_ascii_case("users");
                            let m = if is_users {
                                measure_users_root_categorized(path)
                            } else {
                                measure_dir_with_categories(path, max_entries_per_child)
                            };
                            for i in 0..6 {
                                loc_cats[i] = loc_cats[i].saturating_add(m.cat_sums[i]);
                            }
                            let (cat, mut hint) = pick_dominant_category(classify_name(&pstr), infer_short_hint(&pstr), &m);
                            if name.eq_ignore_ascii_case(".tidydrive_quarantine") {
                                hint = "TidyDrive 7天暂存箱（未删文件暂存此处，可随时恢复）";
                            }
                            local.push(BreakdownItem {
                                name: name.clone(),
                                path: pstr,
                                is_dir: true,
                                is_reparse: false,
                                size_bytes: m.total_bytes,
                                file_count: m.file_count,
                                category: cat,
                                hint,
                            });
                        } else if *is_dir {
                            local.push(BreakdownItem {
                                name: name.clone(),
                                path: pstr.clone(),
                                is_dir: true,
                                is_reparse: true,
                                size_bytes: 0,
                                file_count: 0,
                                category: classify_name(&pstr),
                                hint: "目录联接 / 符号链接（不重复计入）",
                            });
                        } else {
                            let sz = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                            let cat = classify_file_with_size(&pstr, sz);
                            let hint = infer_short_hint(&pstr);
                            if let Some(ci) = cat_index(cat) {
                                loc_cats[ci] = loc_cats[ci].saturating_add(sz);
                            }
                            local.push(BreakdownItem {
                                name: name.clone(),
                                path: pstr,
                                is_dir: false,
                                is_reparse: *is_reparse,
                                size_bytes: sz,
                                file_count: 1,
                                category: cat,
                                hint,
                            });
                        }
                    }
                    (local, loc_cats)
                })
            })
            .collect();
        for h in handles {
            if let Ok((mut part, pcats)) = h.join() {
                items.append(&mut part);
                for i in 0..6 {
                    total_cats[i] = total_cats[i].saturating_add(pcats[i]);
                }
            }
        }
    });

    items.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    items.truncate(top_n);
    (items, total_cats, t0.elapsed().as_secs_f64() * 1000.0)
}

fn list_children_categorized(root: &Path, max_entries_per_child: u64, top_n: usize, fair_users_root: bool) -> (Vec<BreakdownItem>, [u64; 6], f64) {
    list_children_categorized_opts(root, max_entries_per_child, top_n, fair_users_root, &[], None)
}

#[allow(dead_code)]
pub fn list_children_measured_opts(
    root: &Path,
    max_entries_per_child: u64,
    top_n: usize,
    exclusions: &[String],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (Vec<BreakdownItem>, f64) {
    let (items, _, ms) = list_children_categorized_opts(root, max_entries_per_child, top_n, false, exclusions, cancel);
    (items, ms)
}

pub fn list_children_measured(root: &Path, max_entries_per_child: u64, top_n: usize) -> (Vec<BreakdownItem>, f64) {
    list_children_measured_opts(root, max_entries_per_child, top_n, &[], None)
}

pub fn scan_drive_breakdown(drive: &str) -> DriveBreakdown {
    let drv = drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    let drv_norm = if drv.ends_with(':') { drv } else { format!("{drv}:") };
    let vol = win_native::get_volume_stats(&drv_norm).unwrap_or(VolumeStats {
        drive: drv_norm.clone(),
        total_bytes: 1,
        free_bytes: 1,
        used_bytes: 0,
        used_pct: 0.0,
    });
    let root = PathBuf::from(format!("{}\\", vol.drive));
    let (items, sums, elapsed_ms) = list_children_categorized(&root, 28_000, 30, true);
    let known: u64 = sums.iter().sum();
    let other_used = vol.used_bytes.saturating_sub(known);
    let total_f = vol.total_bytes.max(1) as f64;
    let seg = |id: &'static str, label: &'static str, bytes: u64| SegmentData {
        id,
        label,
        bytes,
        pct: ((bytes as f64 / total_f) * 100.0) as f32,
    };
    let segments = vec![
        seg("system_reserved", "系统保留", sums[0]),
        seg("apps_archives", "软件与游戏", sums[1]),
        seg("dev_ai", "开发与 AI", sums[2]),
        seg("media_video", "视频音频图片", sums[3]),
        seg("docs_office", "文档与下载", sums[4]),
        seg("cache_temp", "缓存与临时", sums[5]),
        seg("other_used", "未测完/其它", other_used),
        seg("free", "可用空间", vol.free_bytes),
    ];

    DriveBreakdown {
        volume: vol,
        segments,
        items,
        elapsed_ms,
    }
}

#[derive(Debug, Clone)]
pub struct EodTargetSpec {
    pub id: &'static str,
    pub bucket: &'static str,
    pub name: &'static str,
    pub env_var: &'static str,
    pub rel: &'static str,
    pub reason: &'static str,
}

/// Exact 9-item End-of-Day quick sweep matching Python `cache_auditor._EOD_TARGETS`.
pub const EOD_TARGETS: [EodTargetSpec; 9] = [
    EodTargetSpec { id: "eod_user_temp", bucket: "temp_render", name: "用户临时目录 (Temp)", env_var: "LOCALAPPDATA", rel: "Temp", reason: "当日解压与运行临时文件" },
    EodTargetSpec { id: "eod_d3d", bucket: "temp_render", name: "DirectX 着色器缓存", env_var: "LOCALAPPDATA", rel: "D3DSCache", reason: "图形着色器缓存" },
    EodTargetSpec { id: "eod_nv_dx", bucket: "temp_render", name: "NVIDIA DX 缓存", env_var: "LOCALAPPDATA", rel: r"NVIDIA\DXCache", reason: "显卡着色器缓存" },
    EodTargetSpec { id: "eod_crash", bucket: "temp_render", name: "崩溃转储 (CrashDumps)", env_var: "LOCALAPPDATA", rel: "CrashDumps", reason: "软件闪退 .dmp 文件" },
    EodTargetSpec { id: "eod_jianying_cache", bucket: "temp_render", name: "剪映解码与代理缓存", env_var: "LOCALAPPDATA", rel: r"JianyingPro\User Data\Cache", reason: "剪辑渲染代理缓存，可再生" },
    EodTargetSpec { id: "eod_adobe_media", bucket: "temp_render", name: "Adobe 媒体缓存", env_var: "APPDATA", rel: r"Adobe\Common\Media Cache Files", reason: "PR/AE 媒体缓存" },
    EodTargetSpec { id: "eod_pip", bucket: "dev_build", name: "pip 构建与下载缓存", env_var: "LOCALAPPDATA", rel: r"pip\cache", reason: "Python 包安装缓存" },
    EodTargetSpec { id: "eod_uv", bucket: "dev_build", name: "uv 包管理器缓存", env_var: "LOCALAPPDATA", rel: r"uv\cache", reason: "uv 依赖缓存（若需保留离线复用可跳过）" },
    EodTargetSpec { id: "eod_npm", bucket: "dev_build", name: "npm 依赖缓存", env_var: "APPDATA", rel: "npm-cache", reason: "Node.js 包缓存" },
];

#[allow(dead_code)]
pub fn scan_eod_caches_opts(
    allowed_drives: &[String],
    exclusions: &[String],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (Vec<CacheEntry>, f64) {
    use std::sync::atomic::Ordering;
    let t0 = Instant::now();
    let drive_ok = |p: &Path| -> bool {
        if allowed_drives.is_empty() { return true; }
        let up = p.to_string_lossy().to_uppercase();
        if up.len() >= 2 && up.as_bytes()[1] == b':' {
            allowed_drives.iter().any(|d| d.trim().trim_end_matches('\\').eq_ignore_ascii_case(&up[..2]))
        } else { true }
    };
    let mut out = Vec::new();
    let resolved: Vec<(&EodTargetSpec, PathBuf)> = EOD_TARGETS
        .iter()
        .filter_map(|s| {
            let base = std::env::var(s.env_var).ok()?;
            let p = PathBuf::from(base).join(s.rel);
            if p.is_dir() && drive_ok(&p) && !native_cleanup::hits_user_exclusions(&p, exclusions) {
                Some((s, p))
            } else { None }
        })
        .collect();
    let mut measured = Vec::new();
    thread::scope(|scope| {
        let handles: Vec<_> = resolved.iter().map(|(s, p)| {
            scope.spawn(move || {
                if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) { return None; }
                let (sz, fc) = if s.id == "eod_uv" || s.id == "eod_npm" {
                    let st = native_cleanup::measure_unique_physical_bytes(p, 3_000, 450);
                    (st.unique_bytes, st.file_count)
                } else {
                    let m = win_native::measure_dir_fast(p, 3_000);
                    (m.total_bytes, m.file_count)
                };
                if sz > 0 { Some((*s, p.clone(), sz, fc)) } else { None }
            })
        }).collect();
        for h in handles {
            if let Ok(Some(r)) = h.join() { measured.push(r); }
        }
    });
    for (s, p, sz, fc) in measured {
        let pstr = p.to_string_lossy().into_owned();
        let drv = pstr.get(..2).unwrap_or("C:").to_uppercase();
        out.push(CacheEntry {
            id: s.id.to_string(),
            category: if s.bucket == "dev_build" { "dev".to_string() } else { "temp".to_string() },
            name: s.name.to_string(),
            path: pstr,
            drive: drv,
            risk: "L1".to_string(),
            action: "clean_children".to_string(),
            size_bytes: sz,
            file_count: fc,
            reason: s.reason.to_string(),
            selected: true,
        });
    }
    // 7-day-old installers in Downloads (top-level only for <0.2s speed)
    if !cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
        if let Ok(prof) = std::env::var("USERPROFILE") {
            let dl = PathBuf::from(prof).join("Downloads");
            if dl.is_dir() && drive_ok(&dl) && !native_cleanup::hits_user_exclusions(&dl, exclusions) {
                let cutoff = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs().saturating_sub(7 * 86400)).unwrap_or(0);
                if let Ok(rd) = fs::read_dir(&dl) {
                    for ent in rd.flatten() {
                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) { break; }
                        let cp = ent.path();
                        if !cp.is_file() || native_cleanup::hits_user_exclusions(&cp, exclusions) { continue; }
                        let ext = cp.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
                        if !matches!(ext.as_str(), "exe" | "msi" | "msix" | "msixbundle") { continue; }
                        if let Ok(m) = ent.metadata() {
                            let mt = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(u64::MAX);
                            if mt <= cutoff && m.len() > 0 && native_cleanup::is_safe_to_recycle(&cp) {
                                let nm = cp.file_name().and_then(|s| s.to_str()).unwrap_or("").to_string();
                                let pstr = cp.to_string_lossy().into_owned();
                                let drv = pstr.get(..2).unwrap_or("C:").to_uppercase();
                                out.push(CacheEntry {
                                    id: format!("eod_inst_{nm}"),
                                    category: "apps".to_string(),
                                    name: format!("过期安装包: {nm}"),
                                    path: pstr,
                                    drive: drv,
                                    risk: "L2".to_string(),
                                    action: "clean_file".to_string(),
                                    size_bytes: m.len(),
                                    file_count: 1,
                                    reason: "下载超过 7 天的安装程序，移入回收站".to_string(),
                                    selected: false,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    (out, t0.elapsed().as_secs_f64() * 1000.0)
}

pub fn scan_caches(include_old_installers: bool) -> (Vec<CacheEntry>, f64) {
    scan_caches_filtered(include_old_installers, None, 0)
}

pub fn scan_caches_filtered(include_old_installers: bool, drive_filter: Option<&str>, min_age_days: u64) -> (Vec<CacheEntry>, f64) {
    scan_caches_full_opts(include_old_installers, drive_filter, min_age_days, 15_000, 8, &[], &[], None)
}

#[allow(clippy::too_many_arguments)]
pub fn scan_caches_full_opts(
    include_old_installers: bool,
    drive_filter: Option<&str>,
    min_age_days: u64,
    max_entries: u64,
    timeout_sec: u64,
    allowed_drives: &[String],
    exclusions: &[String],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (Vec<CacheEntry>, f64) {
    use std::sync::atomic::Ordering;
    let t0 = Instant::now();
    let entry_cap = max_entries.clamp(500, 100_000);
    let budget_ms = (timeout_sec.clamp(2, 60)) * 1000;
    let per_rule_ms = (budget_ms / 4).clamp(250, 1_200);
    let cutoff_age = if min_age_days > 0 {
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs().saturating_sub(min_age_days * 86400)).unwrap_or(0)
    } else {
        u64::MAX
    };
    let resolved: Vec<(native_cleanup::DynamicCacheSpec, PathBuf)> = native_cleanup::effective_cache_specs()
        .into_iter()
        .filter_map(|spec| {
            let p = native_cleanup::resolve_dynamic_cache_spec_path(&spec)?;
            let exists_ok = if spec.action == "inspect_only" { p.exists() } else { p.is_dir() };
            if !exists_ok {
                return None;
            }
            let pstr = p.to_string_lossy().to_uppercase();
            if !allowed_drives.is_empty() && pstr.len() >= 2 && pstr.as_bytes()[1] == b':' {
                let d = &pstr[..2];
                if !allowed_drives.iter().any(|ad| ad.trim().trim_end_matches('\\').eq_ignore_ascii_case(d)) {
                    return None;
                }
            }
            if !exclusions.is_empty() && native_cleanup::hits_user_exclusions(&p, exclusions) {
                return None;
            }
            if let Some(df) = drive_filter {
                if !pstr.starts_with(&df.to_uppercase()) {
                    return None;
                }
            }
            Some((spec, p))
        })
        .collect();

    let installer_days = if include_old_installers { 7 } else { 30 };
    let installer_cutoff = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().saturating_sub(installer_days * 86400))
        .unwrap_or(0);

    let mut out = Vec::new();
    let mut measured = Vec::new();
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let ni_ref = &next_idx;
    let res_ref = &resolved;
    let worker_count = resolved.len().min(8).max(1);
    thread::scope(|scope| {
        let handles: Vec<_> = (0..worker_count)
            .map(|_| {
                scope.spawn(move || {
                    let mut local = Vec::new();
                    loop {
                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                            || t0.elapsed().as_millis() as u64 >= budget_ms
                        {
                            break;
                        }
                        let idx = ni_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= res_ref.len() {
                            break;
                        }
                        let (spec, ref p) = &res_ref[idx];
                        let is_hardlink_heavy = {
                            let idl = spec.id.to_lowercase();
                            idl.contains("uv") || idl.contains("pnpm") || idl.contains("npm")
                        };
                        let r = match spec.action.as_str() {
                            "clean_old_installers" => {
                                let mut bytes = 0u64;
                                let mut files = 0u64;
                                if let Ok(rd) = fs::read_dir(p) {
                                    for ent in rd.flatten() {
                                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) { break; }
                                        let cp = ent.path();
                                        if native_cleanup::is_aged_installer_file(&cp, installer_cutoff) {
                                            bytes = bytes.saturating_add(ent.metadata().map(|m| m.len()).unwrap_or(0));
                                            files += 1;
                                        }
                                    }
                                }
                                (spec, p.clone(), bytes, files)
                            }
                            "clean_glob" => {
                                let mut bytes = 0u64;
                                let mut files = 0u64;
                                if let Ok(rd) = fs::read_dir(p) {
                                    for ent in rd.flatten() {
                                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) { break; }
                                        let cp = ent.path();
                                        if native_cleanup::is_new_leftover_name(&cp) {
                                            let m = if cp.is_dir() {
                                                win_native::measure_dir_fast(&cp, entry_cap.min(5_000))
                                            } else {
                                                win_native::DirMeasure {
                                                    total_bytes: ent.metadata().map(|m| m.len()).unwrap_or(0),
                                                    file_count: 1,
                                                    dir_count: 0,
                                                    elapsed_us: 0,
                                                }
                                            };
                                            bytes = bytes.saturating_add(m.total_bytes);
                                            files = files.saturating_add(m.file_count.max(1));
                                        }
                                    }
                                }
                                (spec, p.clone(), bytes, files)
                            }
                            "inspect_only" | "migrate_candidate" => {
                                if min_age_days > 0 {
                                    (spec, p.clone(), 0, 0)
                                } else if p.is_file() {
                                    let sz = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                                    (spec, p.clone(), sz, if sz > 0 { 1 } else { 0 })
                                } else if is_hardlink_heavy {
                                    let st = native_cleanup::measure_unique_physical_bytes(p, entry_cap.min(8_000) as usize, per_rule_ms);
                                    (spec, p.clone(), st.unique_bytes, st.file_count)
                                } else {
                                    let m = win_native::measure_dir_fast(p, entry_cap.min(8_000));
                                    (spec, p.clone(), m.total_bytes, m.file_count)
                                }
                            }
                            _ if min_age_days == 0 => {
                                if is_hardlink_heavy {
                                    let st = native_cleanup::measure_unique_physical_bytes(p, entry_cap.min(10_000) as usize, per_rule_ms);
                                    (spec, p.clone(), st.unique_bytes, st.file_count)
                                } else {
                                    let m = win_native::measure_dir_fast(p, entry_cap.min(10_000));
                                    (spec, p.clone(), m.total_bytes, m.file_count)
                                }
                            }
                            _ => {
                                let mut bytes = 0u64;
                                let mut files = 0u64;
                                if let Ok(rd) = fs::read_dir(p) {
                                    for ent in rd.flatten().take(4000) {
                                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                                            || t0.elapsed().as_millis() as u64 >= budget_ms
                                        {
                                            break;
                                        }
                                        let cp = ent.path();
                                        if let Ok(m) = ent.metadata() {
                                            if m.is_file() {
                                                let mt = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(u64::MAX);
                                                if mt <= cutoff_age {
                                                    bytes = bytes.saturating_add(m.len());
                                                    files += 1;
                                                }
                                            } else if !native_cleanup::dir_contains_newer_file_pub(&cp, cutoff_age, 1500) {
                                                bytes = bytes.saturating_add(win_native::measure_dir_fast(&cp, 2000).total_bytes);
                                                files += 1;
                                            }
                                        }
                                    }
                                }
                                (spec, p.clone(), bytes, files)
                            }
                        };
                        if r.2 > 0 {
                            local.push(r);
                        }
                    }
                    local
                })
            })
            .collect();
        for h in handles {
            if let Ok(mut part) = h.join() {
                measured.append(&mut part);
            }
        }
    });

    for (spec, p, sz, fc) in measured {
        let pstr = p.to_string_lossy().into_owned();
        let drv = if pstr.len() >= 2 && pstr.as_bytes()[1] == b':' {
            pstr[..2].to_uppercase()
        } else {
            "C:".to_string()
        };
        let action = if spec.action == "clean_children" && min_age_days >= 1 {
            format!("clean_children_aged:{min_age_days}")
        } else if spec.action == "clean_old_installers" && include_old_installers {
            "clean_old_installers_7".to_string()
        } else {
            spec.action.to_string()
        };
        let name = if spec.action == "clean_old_installers" && include_old_installers {
            format!("下载目录超 7 天旧安装包/压缩包 ({fc} 个)")
        } else {
            spec.name.clone()
        };
        let reason = if spec.action == "clean_children" && min_age_days > 0 {
            format!("{}（筛选 ≥{} 天前旧缓存）", spec.reason, min_age_days)
        } else {
            spec.reason.clone()
        };
        let selected = spec.risk == "L1" && spec.action == "clean_children";
        out.push(CacheEntry {
            id: spec.id.to_string(),
            category: spec.category.to_string(),
            name,
            path: pstr,
            drive: drv,
            risk: spec.risk.to_string(),
            action,
            size_bytes: sz,
            file_count: fc,
            reason,
            selected,
        });
    }

    out.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    (out, t0.elapsed().as_secs_f64() * 1000.0)
}

fn reg_read_string(hkey: HKEY, name: &str) -> Option<String> {
    let wname = to_wide_null(name);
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
    if rc != 0 || (dtype != REG_SZ && dtype != REG_EXPAND_SZ) {
        return None;
    }
    let words = (size as usize) / 2;
    let end = buf[..words.min(buf.len())]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(words.min(buf.len()));
    let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn reg_read_dword(hkey: HKEY, name: &str) -> Option<u32> {
    let wname = to_wide_null(name);
    let mut dtype: u32 = 0;
    let mut val: u32 = 0;
    let mut size: u32 = 4;
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            wname.as_ptr(),
            std::ptr::null(),
            &mut dtype,
            &mut val as *mut u32 as *mut u8,
            &mut size,
        )
    };
    if rc != 0 || dtype != REG_DWORD {
        None
    } else {
        Some(val)
    }
}

/// Scans installed Windows apps from Uninstall registry keys plus heavy C-drive AppData folders.
pub fn scan_installed_apps_and_sizes() -> (Vec<AppFootprint>, f64) {
    scan_installed_apps_and_sizes_cancel(None)
}

pub fn scan_installed_apps_and_sizes_cancel(cancel: Option<&AtomicBool>) -> (Vec<AppFootprint>, f64) {
    let t0 = Instant::now();
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut apps: Vec<AppFootprint> = Vec::new();
    for m in collect_installed_app_metadata() {
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break;
        }
        if m.name.is_empty() || m.sys_comp != 0 {
            continue;
        }
        let norm = m.name.to_lowercase();
        if !seen_names.contains(&norm) && (m.est_bytes >= 50 * 1024 * 1024 || !m.install_loc.is_empty()) {
            seen_names.insert(norm);
            let mut data_paths = Vec::new();
            if !m.install_loc.is_empty() {
                data_paths.push((m.install_loc.clone(), m.est_bytes));
            }
            apps.push(AppFootprint {
                name: m.name,
                publisher: m.publisher,
                install_path: m.install_loc,
                data_paths,
                total_bytes: m.est_bytes,
                source: "注册表",
            });
        }
    }

    // Measure AppData + common heavy user/AI folders to catch portable apps, updaters & chat suites
    let mut extra_dirs: Vec<PathBuf> = Vec::new();
    let mut seen_extra: HashSet<String> = HashSet::new();
    let mut push_extra = |p: PathBuf| {
        if p.is_dir() {
            let k = p.to_string_lossy().to_lowercase();
            if seen_extra.insert(k) {
                extra_dirs.push(p);
            }
        }
    };
    if let Ok(prof) = std::env::var("USERPROFILE") {
        for rel in [
            r"Documents\WeChat Files",
            r"Documents\xwechat_files",
            r"Documents\Tencent Files",
            r".ollama\models",
            r".cache\huggingface",
        ] {
            push_extra(PathBuf::from(&prof).join(rel));
        }
    }
    if let Ok(pd) = std::env::var("ProgramData") {
        push_extra(PathBuf::from(pd).join("Docker"));
    }
    for env_key in ["LOCALAPPDATA", "APPDATA"] {
        if let Ok(base) = std::env::var(env_key) {
            if let Ok(rd) = fs::read_dir(&base) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    let nl = ent.file_name().to_string_lossy().to_lowercase();
                    if !matches!(nl.as_str(), "microsoft" | "packages" | "temp" | "crashdumps" | "d3dscache" | "squirreltemp") {
                        push_extra(p);
                    }
                }
            }
        }
    }
    extra_dirs.truncate(140);

    let mut measured_appdata: Vec<(PathBuf, u64)> = Vec::new();
    thread::scope(|scope| {
        let handles: Vec<_> = extra_dirs
            .chunks(extra_dirs.len().div_ceil(8).max(1))
            .map(|chunk| {
                scope.spawn(move || {
                    let mut loc = Vec::new();
                    for p in chunk {
                        let m = win_native::measure_dir_fast(p, 4_000);
                        if m.total_bytes >= 80 * 1024 * 1024 {
                            loc.push((p.clone(), m.total_bytes));
                        }
                    }
                    loc
                })
            })
            .collect();
        for h in handles {
            if let Ok(mut part) = h.join() {
                measured_appdata.append(&mut part);
            }
        }
    });

    for (p, sz) in measured_appdata {
        let dir_name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let dlow = dir_name.to_lowercase();
        let pstr = p.to_string_lossy().into_owned();
        let is_updater = dlow.contains("updater") || dlow.contains("squirrel");
        if let Some(existing) = apps.iter_mut().find(|a| {
            let al = a.name.to_lowercase();
            dlow.len() >= 4 && (al.contains(&dlow) || dlow.contains(&al))
        }) {
            if !existing.data_paths.iter().any(|(ep, _)| ep.eq_ignore_ascii_case(&pstr)) {
                existing.data_paths.push((pstr, sz));
                existing.total_bytes = existing.total_bytes.saturating_add(sz);
            }
        } else {
            apps.push(AppFootprint {
                name: dir_name,
                publisher: if is_updater { "软件升级器残留，建议去智能瘦身清理".to_string() } else { "用户/应用数据目录".to_string() },
                install_path: pstr.clone(),
                data_paths: vec![(pstr, sz)],
                total_bytes: sz,
                source: if is_updater { "建议清理" } else { "AppData" },
            });
        }
    }

    apps.retain(|a| a.total_bytes >= 50 * 1024 * 1024);
    apps.sort_by(|a, b| b.total_bytes.cmp(&a.total_bytes));
    apps.truncate(80);
    (apps, t0.elapsed().as_secs_f64() * 1000.0)
}

fn walk_files_bounded_opts(
    root: &Path,
    min_bytes: u64,
    max_entries: u64,
    exclusions: &[String],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Vec<(PathBuf, u64)> {
    use std::sync::atomic::Ordering;
    let mut out = Vec::new();
    let mut stack = vec![root.to_string_lossy().into_owned()];
    let mut visited = 0u64;
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };

    while let Some(cur) = stack.pop() {
        if visited >= max_entries || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break;
        }
        let pattern = if cur.ends_with('\\') {
            format!("{cur}*")
        } else {
            format!("{cur}\\*")
        };
        let wpat = to_wide_null(&pattern);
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
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            continue;
        }
        loop {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                break;
            }
            let len = data
                .cFileName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(MAX_PATH as usize);
            let name = String::from_utf16_lossy(&data.cFileName[..len]);
            if name != "." && name != ".." {
                visited += 1;
                let nl = name.to_lowercase();
                if nl != "$recycle.bin"
                    && nl != "system volume information"
                    && nl != ".git"
                    && !nl.contains(".__td_bak_")
                    && !nl.contains(".bak_migrate")
                    && !nl.contains(".restoring_")
                    && !nl.contains(".restored_old_")
                {
                    let attrs = data.dwFileAttributes;
                    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
                    let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
                    if !is_reparse {
                        let full = if cur.ends_with('\\') {
                            format!("{cur}{name}")
                        } else {
                            format!("{cur}\\{name}")
                        };
                        let fp = PathBuf::from(&full);
                        if !exclusions.is_empty() && crate::native_cleanup::hits_user_exclusions(&fp, exclusions) {
                            continue;
                        }
                        if is_dir {
                            stack.push(full);
                        } else {
                            let is_cloud = (attrs & 0x0044_1000) != 0;
                            if !is_cloud {
                                let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                                if sz >= min_bytes {
                                    out.push((fp, sz));
                                }
                            }
                        }
                    }
                }
            }
            if visited >= max_entries {
                break;
            }
            if unsafe { FindNextFileW(h, &mut data) } == 0 {
                break;
            }
        }
        unsafe { FindClose(h) };
    }
    out
}

#[allow(dead_code)]
fn walk_files_bounded_excl(root: &Path, min_bytes: u64, max_entries: u64, exclusions: &[String]) -> Vec<(PathBuf, u64)> {
    walk_files_bounded_opts(root, min_bytes, max_entries, exclusions, None)
}

#[allow(dead_code)]
fn walk_files_bounded(root: &Path, min_bytes: u64, max_entries: u64) -> Vec<(PathBuf, u64)> {
    walk_files_bounded_opts(root, min_bytes, max_entries, &[], None)
}

#[allow(dead_code)]
pub fn scan_large_files_multi_opts(
    drives: &[String],
    min_mb: u64,
    limit: usize,
    exclusions: &[String],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (Vec<LargeFileItem>, f64) {
    let t0 = Instant::now();
    let mut all = Vec::new();
    thread::scope(|scope| {
        let handles: Vec<_> = drives
            .iter()
            .map(|d| {
                scope.spawn(move || {
                    let (part, _) = scan_large_files_opts(Path::new(&format!("{d}\\")), min_mb, 40, exclusions, cancel);
                    part
                })
            })
            .collect();
        for h in handles {
            if let Ok(mut part) = h.join() {
                all.append(&mut part);
            }
        }
    });
    all.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    all.truncate(limit);
    (all, t0.elapsed().as_secs_f64() * 1000.0)
}

#[allow(dead_code)]
pub fn scan_large_files_opts(
    root: &Path,
    min_mb: u64,
    limit: usize,
    exclusions: &[String],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (Vec<LargeFileItem>, f64) {
    let t0 = Instant::now();
    let min_bytes = min_mb.max(1) * 1024 * 1024;
    let mut files = walk_files_bounded_opts(root, min_bytes, 60_000, exclusions, cancel);
    files.sort_by(|a, b| b.1.cmp(&a.1));
    files.truncate(limit);
    let items = files
        .into_iter()
        .map(|(p, sz)| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            let pstr = p.to_string_lossy().into_owned();
            let cat = category_display(classify_file_with_size(&pstr, sz));
            LargeFileItem {
                name,
                path: pstr,
                size_bytes: sz,
                category_label: cat,
            }
        })
        .collect();
    (items, t0.elapsed().as_secs_f64() * 1000.0)
}

pub fn scan_large_files_excl(root: &Path, min_mb: u64, limit: usize, exclusions: &[String]) -> (Vec<LargeFileItem>, f64) {
    scan_large_files_opts(root, min_mb, limit, exclusions, None)
}

pub fn scan_large_files(root: &Path, min_mb: u64, limit: usize) -> (Vec<LargeFileItem>, f64) {
    scan_large_files_excl(root, min_mb, limit, &[])
}

#[allow(dead_code)]
fn quick_edge_hash(path: &Path, size: u64) -> Option<u64> {
    let mut f = File::open(path).ok()?;
    let mut h: u64 = 0xcbf29ce484222325;
    let feed = |h: &mut u64, buf: &[u8]| {
        for &b in buf {
            *h ^= b as u64;
            *h = h.wrapping_mul(0x100000001b3);
        }
    };
    let mut buf = vec![0u8; 65536];
    let n = f.read(&mut buf).ok()?;
    feed(&mut h, &buf[..n]);
    if size > 65536 {
        let seek_pos = size.saturating_sub(65536);
        if f.seek(SeekFrom::Start(seek_pos)).is_ok() {
            if let Ok(m) = f.read(&mut buf) {
                feed(&mut h, &buf[..m]);
            }
        }
    }
    Some(h)
}

#[allow(dead_code)]
fn files_identical_exact(a: &Path, b: &Path) -> bool {
    let (Ok(mut fa), Ok(mut fb)) = (File::open(a), File::open(b)) else {
        return false;
    };
    let mut ba = vec![0u8; 65536];
    let mut bb = vec![0u8; 65536];
    loop {
        let (Ok(na), Ok(nb)) = (fa.read(&mut ba), fb.read(&mut bb)) else {
            return false;
        };
        if na != nb || ba[..na] != bb[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

/// Returns physical NTFS `(volume_serial, file_index, link_count)` via `GetFileInformationByHandle`
/// so already-hardlinked files are never falsely flagged as duplicates.
pub fn file_link_identity(path: &Path) -> Option<(u32, u64, u32)> {
    #[repr(C)]
    struct ByHandleFileInfo {
        dw_file_attributes: u32,
        ft_creation_time: [u32; 2],
        ft_last_access_time: [u32; 2],
        ft_last_write_time: [u32; 2],
        dw_volume_serial_number: u32,
        n_file_size_high: u32,
        n_file_size_low: u32,
        n_number_of_links: u32,
        n_file_index_high: u32,
        n_file_index_low: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const core::ffi::c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *mut core::ffi::c_void,
        ) -> *mut core::ffi::c_void;
        fn GetFileInformationByHandle(
            h_file: *mut core::ffi::c_void,
            lp_file_info: *mut ByHandleFileInfo,
        ) -> i32;
        fn CloseHandle(h: *mut core::ffi::c_void) -> i32;
    }
    let w = to_wide_null(&path.to_string_lossy());
    let h = unsafe { CreateFileW(w.as_ptr(), 0, 7, std::ptr::null(), 3, 0x0220_0000, std::ptr::null_mut()) };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut info: ByHandleFileInfo = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(h, &mut info) };
    unsafe { CloseHandle(h) };
    if ok == 0 {
        None
    } else {
        let idx = ((info.n_file_index_high as u64) << 32) | (info.n_file_index_low as u64);
        Some((info.dw_volume_serial_number, idx, info.n_number_of_links))
    }
}

fn file_mtime_ns(p: &Path) -> u64 {
    fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

fn hash_cache_file_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("TidyDrive");
    let _ = fs::create_dir_all(&dir);
    Some(dir.join("native_hash_cache.tsv"))
}

fn load_hash_cache_from(fp: &Path) -> HashMap<String, (u64, u64, String)> {
    let mut map = HashMap::new();
    let Ok(txt) = fs::read_to_string(fp) else { return map; };
    for line in txt.lines() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() >= 4 && p[3].len() == 64 {
            if let (Ok(sz), Ok(mt)) = (p[1].parse(), p[2].parse()) {
                map.insert(p[0].to_string(), (sz, mt, p[3].to_string()));
            }
        }
    }
    map
}

fn save_hash_cache_to(fp: &Path, map: &HashMap<String, (u64, u64, String)>) {
    let mut out = String::with_capacity(map.len().min(50_000) * 128);
    for (k, (sz, mt, eh)) in map.iter().take(50_000) {
        out.push_str(&format!("{k}\t{sz}\t{mt}\t{eh}\n"));
    }
    let _ = crate::atomic_io::with_file_lock(fp, 4000, || crate::atomic_io::write_text_atomic(fp, &out));
}

fn cached_or_compute_edge_hash(
    p: &Path,
    sz: u64,
    cache: &mut HashMap<String, (u64, u64, String)>,
    cache_dirty: &mut bool,
) -> Option<String> {
    let key = p.to_string_lossy().to_lowercase();
    let mt = file_mtime_ns(p);
    if let Some((c_sz, c_mt, c_hash)) = cache.get(&key) {
        if *c_sz == sz && *c_mt == mt && mt != 0 {
            return Some(c_hash.clone());
        }
    }
    let h = crate::sha256::sha256_edge_128k(p, sz).ok()?;
    cache.insert(key, (sz, mt, h.clone()));
    *cache_dirty = true;
    Some(h)
}

/// P0-4: Enforces "keep at least 1 physical copy per duplicate group", blocks deleting any
/// file under locked reference prefixes, and live-verifies SHA-256 content equality against
/// the surviving keeper before sending duplicates to Recycle Bin.
#[allow(dead_code)]
pub fn enforce_dup_keep_one(
    selected: &HashSet<String>,
    groups: &[DupGroup],
    lock_prefix: &str,
) -> (Vec<crate::native_cleanup::CleanupItem>, usize, usize) {
    let lk = lock_prefix.trim().to_lowercase().replace('/', "\\");
    let mut items = Vec::new();
    let mut blocked_keep_one = 0usize;
    let mut blocked_changed = 0usize;
    for g in groups {
        let mut keep_path: Option<&str> = None;
        if !lk.is_empty() {
            keep_path = g
                .paths
                .iter()
                .find(|p| p.to_lowercase().replace('/', "\\").starts_with(&lk))
                .map(|s| s.as_str());
        }
        if keep_path.is_none() {
            keep_path = g.paths.iter().find(|p| !selected.contains(*p)).map(|s| s.as_str());
        }
        if keep_path.is_none() {
            // User selected ALL copies in this group: force keep index 0!
            keep_path = g.paths.first().map(|s| s.as_str());
            blocked_keep_one += 1;
        }
        let Some(keeper) = keep_path else { continue; };
        // R-7: if the surviving keeper cannot be hashed/read, NEVER blindly recycle duplicates!
        let Ok(kh) = crate::sha256::sha256_file(Path::new(keeper)) else {
            blocked_changed += g.paths.iter().filter(|p| selected.contains(*p) && !p.eq_ignore_ascii_case(keeper)).count();
            continue;
        };
        for p in &g.paths {
            if !selected.contains(p) {
                continue;
            }
            if p.eq_ignore_ascii_case(keeper)
                || (!lk.is_empty() && p.to_lowercase().replace('/', "\\").starts_with(&lk))
            {
                blocked_keep_one += 1;
                continue;
            }
            match crate::sha256::sha256_file(Path::new(p)) {
                Ok(dh) if dh == kh => {}
                _ => {
                    blocked_changed += 1;
                    continue;
                }
            }
            items.push(crate::native_cleanup::CleanupItem {
                path: p.clone(),
                action: "clean_file".into(),
            });
        }
    }
    (items, blocked_keep_one, blocked_changed)
}

pub fn scan_duplicates_with_refs_excl(
    target_roots: &[PathBuf],
    ref_roots: &[PathBuf],
    min_mb: u64,
    exclusions: &[String],
    on_progress: &dyn Fn(&str, f32),
) -> (Vec<DupGroup>, f64) {
    scan_duplicates_with_refs_excl_cancel(target_roots, ref_roots, min_mb, exclusions, None, on_progress)
}

pub fn scan_duplicates_with_refs_excl_cancel(
    target_roots: &[PathBuf],
    ref_roots: &[PathBuf],
    min_mb: u64,
    exclusions: &[String],
    cancel: Option<&AtomicBool>,
    on_progress: &dyn Fn(&str, f32),
) -> (Vec<DupGroup>, f64) {
    scan_duplicates_smart(target_roots, ref_roots, min_mb, exclusions, &[], false, cancel, on_progress)
}

/// Zero-false-positive duplicate finder with optional game/app-root exclusion, cooperative cancellation & SHA-256 cache.
#[allow(clippy::too_many_arguments)]
pub fn scan_duplicates_smart(
    target_roots: &[PathBuf],
    ref_roots: &[PathBuf],
    min_mb: u64,
    exclusions: &[String],
    app_roots: &[String],
    include_apps_games: bool,
    cancel: Option<&AtomicBool>,
    on_progress: &dyn Fn(&str, f32),
) -> (Vec<DupGroup>, f64) {
    let t0 = Instant::now();
    let is_cancelled = || cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    on_progress("正在扫描目标与只读参照目录大小分布...", 0.12);
    // Wave 2: support min_mb == 0 (skip only 0-byte empty files!)
    let min_bytes = if min_mb == 0 { 1 } else { min_mb * 1024 * 1024 };
    let total_roots = (target_roots.len() + ref_roots.len()).max(1);
    let per_root_cap = (45_000 / total_roots).max(12_000) as u64;

    let ref_norms: Vec<String> = ref_roots
        .iter()
        .map(|r| r.to_string_lossy().trim_end_matches('\\').to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let is_in_ref = |p: &Path| -> bool {
        let pl = p.to_string_lossy().to_lowercase();
        ref_norms.iter().any(|rn| pl == *rn || pl.starts_with(&format!("{rn}\\")))
    };

    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut by_size: HashMap<u64, Vec<(PathBuf, bool)>> = HashMap::new();
    for (ri, r) in ref_roots.iter().enumerate() {
        if is_cancelled() {
            return (Vec::new(), t0.elapsed().as_secs_f64() * 1000.0);
        }
        on_progress(&format!("正在扫描只读参照目录 ({}/{})...", ri + 1, ref_roots.len()), 0.16);
        for (p, sz) in walk_files_bounded_opts(r, min_bytes, per_root_cap, exclusions, cancel) {
            if !include_apps_games && !classify_file_safety(&p.to_string_lossy(), app_roots).allow_recycle {
                continue;
            }
            if seen_paths.insert(p.to_string_lossy().to_lowercase()) {
                by_size.entry(sz).or_default().push((p, true));
            }
        }
    }
    for (ti, r) in target_roots.iter().enumerate() {
        if is_cancelled() {
            return (Vec::new(), t0.elapsed().as_secs_f64() * 1000.0);
        }
        let frac = 0.22 + 0.22 * ((ti + 1) as f32 / target_roots.len().max(1) as f32);
        on_progress(&format!("正在扫描目标目录 ({}/{})...", ti + 1, target_roots.len()), frac);
        for (p, sz) in walk_files_bounded_opts(r, min_bytes, per_root_cap, exclusions, cancel) {
            if !include_apps_games && !classify_file_safety(&p.to_string_lossy(), app_roots).allow_recycle {
                continue;
            }
            if seen_paths.insert(p.to_string_lossy().to_lowercase()) {
                let in_ref = is_in_ref(&p);
                by_size.entry(sz).or_default().push((p, in_ref));
            }
        }
    }

    let mut hcache = hash_cache_file_path().map(|fp| load_hash_cache_from(&fp)).unwrap_or_default();
    let mut cache_dirty = false;

    on_progress("正在排查 NTFS 硬链与计算 SHA-256 指纹...", 0.55);
    let cand_buckets: Vec<(u64, Vec<(PathBuf, bool)>)> = by_size.into_iter().filter(|(_, v)| v.len() >= 2).collect();
    let total_buckets = cand_buckets.len().max(1);
    let mut groups: Vec<DupGroup> = Vec::new();
    for (bi, (sz, mut list)) in cand_buckets.into_iter().enumerate() {
        if is_cancelled() {
            break;
        }
        if bi % 8 == 0 {
            on_progress("正在比对 SHA-256 并校验物理硬链...", 0.55 + 0.40 * ((bi + 1) as f32 / total_buckets as f32));
        }
        list.sort_by_key(|(_, is_ref)| !*is_ref); // Reference copies always come first!
        let mut physical_unique: Vec<(PathBuf, bool)> = Vec::with_capacity(list.len());
        let mut seen_inodes: HashSet<(u32, u64)> = HashSet::new();
        for (p, is_ref) in list {
            if let Some((vol, fid, _links)) = file_link_identity(&p) {
                if !seen_inodes.insert((vol, fid)) {
                    continue;
                }
            }
            physical_unique.push((p, is_ref));
        }
        if physical_unique.len() < 2 {
            continue;
        }
        // Parallel O(K) edge-128k hash + parallel O(K) full 1 MiB CNG SHA-256 (eliminates O(K²) pairwise reads!).
        let edge_results: Vec<(PathBuf, bool, String)> = if physical_unique.len() >= 4 {
            std::thread::scope(|sc| {
                let workers = physical_unique.len().clamp(1, 6);
                let csz = physical_unique.len().div_ceil(workers).max(1);
                let handles: Vec<_> = physical_unique
                    .chunks(csz)
                    .map(|chunk| {
                        sc.spawn(move || {
                            let mut loc = Vec::new();
                            for (p, is_ref) in chunk {
                                if is_cancelled() { break; }
                                if let Ok(h) = crate::sha256::sha256_edge_128k(p, sz) {
                                    loc.push((p.clone(), *is_ref, h));
                                }
                            }
                            loc
                        })
                    })
                    .collect();
                let mut all = Vec::new();
                for h in handles {
                    if let Ok(mut part) = h.join() { all.append(&mut part); }
                }
                all
            })
        } else {
            let mut v = Vec::new();
            for (p, is_ref) in physical_unique {
                if is_cancelled() { break; }
                if let Some(h) = cached_or_compute_edge_hash(&p, sz, &mut hcache, &mut cache_dirty) {
                    v.push((p, is_ref, h));
                }
            }
            v
        };
        let mut by_hash: HashMap<String, Vec<(PathBuf, bool)>> = HashMap::new();
        for (p, is_ref, h) in edge_results {
            let key = p.to_string_lossy().to_lowercase();
            let mt = file_mtime_ns(&p);
            if mt != 0 {
                hcache.insert(key, (sz, mt, h.clone()));
                cache_dirty = true;
            }
            by_hash.entry(h).or_default().push((p, is_ref));
        }
        for (_, cand) in by_hash {
            if is_cancelled() { break; }
            if cand.len() < 2 { continue; }
            // Full CNG hardware-accelerated SHA-256 once per candidate file (O(K), zero pairwise quadratic reads!).
            let full_hashes: Vec<(PathBuf, bool, String)> = std::thread::scope(|sc| {
                let workers = cand.len().clamp(1, 4);
                let csz = cand.len().div_ceil(workers).max(1);
                let handles: Vec<_> = cand
                    .chunks(csz)
                    .map(|chunk| {
                        sc.spawn(move || {
                            let mut loc = Vec::new();
                            for (p, is_ref) in chunk {
                                if is_cancelled() { break; }
                                if let Ok(fh) = crate::sha256::sha256_file(p) {
                                    loc.push((p.clone(), *is_ref, fh));
                                }
                            }
                            loc
                        })
                    })
                    .collect();
                let mut all = Vec::new();
                for h in handles {
                    if let Ok(mut part) = h.join() { all.append(&mut part); }
                }
                all
            });
            let mut by_full: HashMap<String, Vec<(PathBuf, bool)>> = HashMap::new();
            for (p, is_ref, fh) in full_hashes {
                by_full.entry(fh).or_default().push((p, is_ref));
            }
            for (_, mut cl) in by_full {
                if cl.len() < 2 { continue; }
                if !ref_norms.is_empty() && cl.iter().all(|(_, is_r)| *is_r) { continue; }
                cl.sort_by_key(|(_, is_r)| !*is_r);
                let wasted = sz.saturating_mul((cl.len() - 1) as u64);
                groups.push(DupGroup {
                    size_bytes: sz,
                    paths: cl.into_iter().map(|(p, _)| p.to_string_lossy().into_owned()).collect(),
                    wasted_bytes: wasted,
                });
            }
        }
    }

    if cache_dirty {
        if let Some(fp) = hash_cache_file_path() {
            save_hash_cache_to(&fp, &hcache);
        }
    }

    groups.sort_by(|a, b| b.wasted_bytes.cmp(&a.wasted_bytes));
    groups.truncate(1000);
    on_progress("去重比对完成", 1.0);
    (groups, t0.elapsed().as_secs_f64() * 1000.0)
}

pub fn scan_duplicates_with_refs(
    target_roots: &[PathBuf],
    ref_roots: &[PathBuf],
    min_mb: u64,
    on_progress: &dyn Fn(&str, f32),
) -> (Vec<DupGroup>, f64) {
    scan_duplicates_with_refs_excl(target_roots, ref_roots, min_mb, &[], on_progress)
}

pub fn scan_duplicates_multi(roots: &[PathBuf], min_mb: u64) -> (Vec<DupGroup>, f64) {
    scan_duplicates_with_refs(roots, &[], min_mb, &|_, _| {})
}

pub fn scan_duplicates(root: &Path, min_mb: u64) -> (Vec<DupGroup>, f64) {
    scan_duplicates_multi(&[root.to_path_buf()], min_mb)
}

/// Lists immediate subfolders/files inside a cache directory (filtering to matched items for constrained rules).
#[allow(dead_code)]
pub fn inspect_cache_children(dir: &Path, limit: usize) -> Vec<BreakdownItem> {
    list_children_measured(dir, 4_000, limit).0
}

#[allow(dead_code)]
pub fn inspect_cache_children_for(dir: &Path, action: &str, limit: usize) -> Vec<BreakdownItem> {
    if !matches!(action, "clean_old_installers" | "clean_old_installers_7" | "clean_glob") {
        return list_children_measured(dir, 4_000, limit).0;
    }
    let days = if action == "clean_old_installers_7" { 7 } else { 30 };
    let cutoff = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().saturating_sub(days * 86400))
        .unwrap_or(0);
    let mut items = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            let matched = if action == "clean_glob" {
                native_cleanup::is_new_leftover_name(&p)
            } else {
                native_cleanup::is_aged_installer_file(&p, cutoff)
            };
            if !matched { continue; }
            let is_dir = p.is_dir();
            let (sz, fc) = if is_dir {
                let m = win_native::measure_dir_fast(&p, 5_000);
                (m.total_bytes, m.file_count)
            } else {
                (ent.metadata().map(|m| m.len()).unwrap_or(0), 1)
            };
            if sz == 0 { continue; }
            let pstr = p.to_string_lossy().into_owned();
            let name = ent.file_name().to_string_lossy().into_owned();
            items.push(BreakdownItem {
                name,
                path: pstr,
                is_dir,
                is_reparse: false,
                size_bytes: sz,
                file_count: fc,
                category: "apps_archives",
                hint: if action == "clean_glob" { "升级残留 (*.new*)" } else { "过期旧安装包/压缩包" },
            });
        }
    }
    items.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    items.truncate(limit);
    items
}

/// Collects real high-impact folders/items on `drive` matching `category` (for stacked Storage Bar click drilldown).
pub fn collect_category_hotspots(drive: &str, category: &str, top_items: &[BreakdownItem]) -> Vec<BreakdownItem> {
    let mut out: Vec<BreakdownItem> = top_items.iter().filter(|it| it.category == category).cloned().collect();
    let d_norm = drive.trim().trim_end_matches('\\').to_uppercase();
    let mut seen: HashSet<String> = out.iter().map(|i| i.path.to_lowercase()).collect();

    let mut push_if_match = |p: PathBuf, label_hint: &'static str, forced_cat: Option<&'static str>| {
        let Ok(meta) = fs::symlink_metadata(&p) else { return; };
        if crate::native_cleanup::is_reparse_point_path(&p) { return; }
        let pstr = p.to_string_lossy().into_owned();
        if !pstr.to_uppercase().starts_with(&d_norm) { return; }
        if !seen.insert(pstr.to_lowercase()) { return; }
        let is_dir = meta.is_dir();
        let (sz, fc) = if !is_dir {
            (meta.len(), 1)
        } else {
            let st = win_native::measure_dir_fast(&p, 6_000);
            (st.total_bytes, st.file_count)
        };
        if sz == 0 { return; }
        let cat = forced_cat.unwrap_or_else(|| classify_file_with_size(&pstr, sz));
        if cat != category { return; }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or(&pstr).to_string();
        out.push(BreakdownItem {
            name,
            path: pstr,
            is_dir,
            is_reparse: false,
            size_bytes: sz,
            file_count: fc,
            category: cat,
            hint: label_hint,
        });
    };

    if let Ok(prof) = std::env::var("USERPROFILE") {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let roam = std::env::var("APPDATA").unwrap_or_default();
        for (p, h, fc) in [
            (PathBuf::from(&prof).join("Downloads"), "下载目录（文档 / 安装包热点）", Some("docs_office")),
            (PathBuf::from(&prof).join("Documents"), "文档根目录（含办公文档/微信）", Some("docs_office")),
            (PathBuf::from(&prof).join("Desktop"), "桌面文件（可整理或搬走）", Some("docs_office")),
            (PathBuf::from(&prof).join("Videos"), "视频录屏素材目录", Some("media_video")),
            (PathBuf::from(&prof).join("Pictures"), "相册与截图图片目录", Some("media_video")),
            (PathBuf::from(&prof).join(r".ollama\models"), "Ollama 本地大模型权重", Some("dev_ai")),
            (PathBuf::from(&prof).join(r".cache\huggingface"), "HuggingFace 模型与缓存", Some("dev_ai")),
            (PathBuf::from(&local).join("Temp"), "用户临时文件缓存目录", Some("cache_temp")),
            (PathBuf::from(&local).join("pip\\cache"), "Python pip 下载包缓存", Some("cache_temp")),
            (PathBuf::from(&local).join("Docker"), "Docker / WSL 虚拟磁盘与容器镜像", Some("dev_ai")),
            (PathBuf::from(&local).join("JianyingPro"), "剪映工程与渲染代理缓存", Some("media_video")),
            (PathBuf::from(&roam).join("LarkShell\\aha"), "飞书离线缓存（非聊天记录）", Some("cache_temp")),
        ] {
            push_if_match(p, h, fc);
        }
    }
    if d_norm == "C:" {
        push_if_match(PathBuf::from(r"C:\Windows\SoftwareDistribution\Download"), "Windows 更新下载缓存", Some("cache_temp"));
        push_if_match(PathBuf::from(r"C:\Windows\Temp"), "Windows 系统临时目录", Some("cache_temp"));
        push_if_match(PathBuf::from(r"C:\ProgramData\Docker"), "Docker 共享镜像目录", Some("dev_ai"));
    }

    if category == "cache_temp" {
        let (caches, _) = scan_caches_filtered(false, Some(&d_norm), 0);
        for c in caches {
            if seen.insert(c.path.to_lowercase()) {
                out.push(BreakdownItem {
                    name: c.name,
                    path: c.path,
                    is_dir: true,
                    is_reparse: false,
                    size_bytes: c.size_bytes,
                    file_count: c.file_count,
                    category: "cache_temp",
                    hint: "常见应用/系统安全清理缓存目录",
                });
            }
        }
    }

    out.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    out.truncate(30);
    out
}

pub fn scan_migration_candidates() -> (Vec<MigrationCandidate>, f64) {
    let t0 = Instant::now();
    let profile = std::env::var("USERPROFILE").unwrap_or_default();
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let roam = std::env::var("APPDATA").unwrap_or_default();

    let specs: &[(&str, PathBuf, &'static str, &'static str)] = &[
        ("下载文件夹 (Downloads)", PathBuf::from(&profile).join("Downloads"), "UserData\\Downloads", "最推荐迁出，直接在属性→位置修改即可无损迁移"),
        ("我的文档 (Documents)", PathBuf::from(&profile).join("Documents"), "UserData\\Documents", "注意含游戏存档与微信默认目录，迁前关闭相关软件"),
        ("视频目录 (Videos)", PathBuf::from(&profile).join("Videos"), "UserData\\Videos", "录屏/剪辑成片大户，极适合放数据盘"),
        ("图片目录 (Pictures)", PathBuf::from(&profile).join("Pictures"), "UserData\\Pictures", "截图与相册数据"),
        ("微信默认文件 (WeChat Files)", PathBuf::from(&profile).join("Documents\\WeChat Files"), "AppData\\WeChat Files", "建议直接在微信设置→文件管理修改保存位置"),
        ("新版微信数据 (xwechat_files)", PathBuf::from(&profile).join("Documents\\xwechat_files"), "AppData\\xwechat_files", "建议通过微信设置迁移，勿强行剪切"),
        ("腾讯客户端 (Tencent)", PathBuf::from(&roam).join("Tencent"), "AppData\\Tencent", "含 QQ/微信共享数据，迁前完全退出客户端"),
        ("飞书本地数据 (LarkShell)", PathBuf::from(&roam).join("LarkShell"), "AppData\\LarkShell", "如已迁移则跳过；aha 目录属可清缓存"),
        ("Claude 桌面版 (AnthropicClaude)", PathBuf::from(&local).join("AnthropicClaude"), "AppData\\AnthropicClaude", "Electron 客户端目录，可无损迁往数据盘"),
        ("Postman 数据 (Postman)", PathBuf::from(&local).join("Postman"), "AppData\\Postman", "API 客户端程序与缓存目录"),
        ("uv 包缓存 (uv\\cache)", PathBuf::from(&local).join("uv\\cache"), "DevCache\\uv", "推荐直接设置 UV_CACHE_DIR 环境变量"),
        ("Ollama 模型库", PathBuf::from(&profile).join(".ollama"), "AIModels\\ollama", "可设环境变量 OLLAMA_MODELS 指向数据盘"),
        ("HuggingFace 缓存", PathBuf::from(&profile).join(".cache\\huggingface"), "AIModels\\huggingface", "可设 HF_HOME 环境变量重定向"),
        ("Docker 数据目录", PathBuf::from(&local).join("Docker"), "DevData\\Docker", "建议使用 Docker Desktop 设置迁移 VHDX"),
        ("剪映用户数据 (JianyingPro)", PathBuf::from(&local).join("JianyingPro"), "Media\\JianyingPro", "工程和代理缓存常占数十 GB"),
        ("Cargo 缓存 (.cargo)", PathBuf::from(&profile).join(".cargo"), "DevCache\\cargo", "可设 CARGO_HOME 环境变量重定向"),
        ("Rustup 工具链 (.rustup)", PathBuf::from(&profile).join(".rustup"), "DevCache\\rustup", "可设 RUSTUP_HOME 环境变量重定向"),
    ];

    let mut seen_norm: HashSet<String> = specs
        .iter()
        .map(|(_, p, _, _)| p.to_string_lossy().trim_end_matches('\\').to_lowercase())
        .collect();
    let skip_auto = [
        "microsoft", "windows", "packages", "temp", "programs", "cache", "d3dscache",
        "crashdumps", "comms", "connecteddevicesplatform", "nvidia", "intel", "amd",
        "realtek", "squirreltemp", "fontcache", "iconcache", "history", "speech",
        "publishers", "virtualstore", "elevateddiagnostics", "cef", "tidydrive",
        "google", "mozilla", "pip", "npm-cache", "uv",
    ];
    let mut auto_dirs: Vec<(String, PathBuf)> = Vec::new();
    for base in [&local, &roam] {
        if base.is_empty() { continue; }
        if let Ok(rd) = fs::read_dir(base) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_dir() || native_cleanup::is_reparse_point_path(&p) { continue; }
                let nm = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
                let nl = nm.to_lowercase();
                if nl.len() < 2 || nl.starts_with('.') || nl.contains(".bak_migrate") || nl.contains(".__td_bak_") || skip_auto.contains(&nl.as_str()) {
                    continue;
                }
                let pnorm = p.to_string_lossy().trim_end_matches('\\').to_lowercase();
                if seen_norm.insert(pnorm) {
                    auto_dirs.push((nm, p));
                }
            }
        }
    }

    let mut out = Vec::new();
    thread::scope(|scope| {
        let handles: Vec<_> = specs
            .iter()
            .filter(|(_, p, _, _)| p.is_dir())
            .map(|(name, p, rel, note)| {
                scope.spawn(move || {
                    let m = win_native::measure_dir_fast(p, 10_000);
                    if m.total_bytes >= 20 * 1024 * 1024 {
                        Some(MigrationCandidate {
                            name: (*name).to_string(),
                            path: p.to_string_lossy().into_owned(),
                            suggested_rel: rel,
                            size_bytes: m.total_bytes,
                            file_count: m.file_count,
                            safety_note: note,
                        })
                    } else {
                        None
                    }
                })
            })
            .collect();
        for h in handles {
            if let Ok(Some(c)) = h.join() {
                out.push(c);
            }
        }
    });
    thread::scope(|scope| {
        let handles: Vec<_> = auto_dirs
            .chunks(auto_dirs.len().div_ceil(6).max(1))
            .map(|chunk| {
                scope.spawn(move || {
                    let mut loc = Vec::new();
                    for (nm, p) in chunk {
                        let m = win_native::measure_dir_fast(p, 6_000);
                        if m.total_bytes >= 200 * 1024 * 1024 {
                            loc.push(MigrationCandidate {
                                name: format!("{nm} (自动发现)"),
                                path: p.to_string_lossy().into_owned(),
                                suggested_rel: "AppData\\Auto",
                                size_bytes: m.total_bytes,
                                file_count: m.file_count,
                                safety_note: "AppData >200MB 大目录，关闭对应软件后可搬往数据盘",
                            });
                        }
                    }
                    loc
                })
            })
            .collect();
        for h in handles {
            if let Ok(mut part) = h.join() {
                out.append(&mut part);
            }
        }
    });

    out.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    (out, t0.elapsed().as_secs_f64() * 1000.0)
}

/// Measures user-pinned migration folders and merges them into the main recommended list
/// (deduplicated against built-in paths, pinned entries prioritized at top, then by size desc).
pub fn merge_custom_mig_pins(items: &mut Vec<MigrationCandidate>, pins: &[(String, String)]) {
    if pins.is_empty() {
        return;
    }
    let mut existing: HashSet<String> = items
        .iter()
        .map(|c| fold_path_ascii(&c.path).trim_end_matches('\\').to_string())
        .collect();
    let mut to_add = Vec::new();
    for (name, path) in pins {
        let trimmed = path.trim();
        let p = Path::new(trimmed);
        if trimmed.is_empty() || !p.is_dir() {
            continue;
        }
        let norm = fold_path_ascii(trimmed).trim_end_matches('\\').to_string();
        if existing.contains(&norm) {
            if let Some(hit) = items
                .iter_mut()
                .find(|c| fold_path_ascii(&c.path).trim_end_matches('\\') == norm)
            {
                hit.suggested_rel = "Pinned";
            }
            continue;
        }
        existing.insert(norm);
        let m = win_native::measure_dir_fast(p, 8_000);
        let disp = if name.trim().is_empty() {
            p.file_name().and_then(|s| s.to_str()).unwrap_or("自定义目录").to_string()
        } else {
            name.trim().to_string()
        };
        to_add.push(MigrationCandidate {
            name: disp,
            path: trimmed.to_string(),
            suggested_rel: "Pinned",
            size_bytes: m.total_bytes,
            file_count: m.file_count,
            safety_note: "用户置顶关注目录，迁前请确认已退出相关软件",
        });
    }
    items.extend(to_add);
    items.sort_by(|a, b| {
        let ap = a.suggested_rel == "Pinned";
        let bp = b.suggested_rel == "Pinned";
        bp.cmp(&ap).then_with(|| b.size_bytes.cmp(&a.size_bytes))
    });
}

#[allow(dead_code)]
pub fn scan_migration_candidates_with_pins(pins: &[(String, String)]) -> (Vec<MigrationCandidate>, f64) {
    let t0 = Instant::now();
    let (mut items, _) = scan_migration_candidates();
    merge_custom_mig_pins(&mut items, pins);
    (items, t0.elapsed().as_secs_f64() * 1000.0)
}

#[allow(dead_code)]
pub fn scan_uninstall_orphans() -> (Vec<CacheEntry>, f64) {
    scan_uninstall_orphans_opts(&[], None)
}

/// Cross-references Uninstall registry display/install names vs AppData folders to spot likely uninstalled leftovers.
pub fn scan_uninstall_orphans_opts(
    exclusions: &[String],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (Vec<CacheEntry>, f64) {
    use std::sync::atomic::Ordering;
    let t0 = Instant::now();
    let known_cache_norms: HashSet<String> = native_cleanup::CACHE_SPECS
        .iter()
        .filter_map(native_cleanup::resolve_cache_spec_path)
        .map(|p| native_cleanup::normalize_win_path_strict(&p).trim_end_matches('\\').to_string())
        .collect();
    // Use FULL cached Uninstall metadata (including <50 MB & #81+ apps!) — zero duplicate disk crawl, zero false positives!
    let all_meta = collect_installed_app_metadata();
    let app_tokens: Vec<String> = all_meta
        .iter()
        .flat_map(|a| [a.name.to_lowercase(), a.publisher.to_lowercase()])
        .filter(|s| s.len() >= 3)
        .collect();

    let mut cands: Vec<PathBuf> = Vec::new();
    for k in ["LOCALAPPDATA", "APPDATA"] {
        if let Ok(base) = std::env::var(k) {
            if let Ok(rd) = fs::read_dir(base) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() && !crate::native_cleanup::is_reparse_point_path(&p) {
                        cands.push(p);
                    }
                }
            }
        }
    }

    let app_roots = collect_installed_app_roots();
    let running_procs = list_running_process_names_lower();
    let safe_exact = [
        "microsoft", "windows", "google", "mozilla", "nvidia", "nvidia corporation", "intel", "amd", "realtek",
        "qualcomm", "adobe", "com.adobe.dunamis", "apple", "steam", "valve", "epic", "riot games", "unity", "unreal",
        "tencent", "wechat", "xwechat", "qqex", "larkshell", "feishu", "bytedance", "douyin", "jianyingpro", "capcut",
        "dingtalk", "alipan", "quark", "baidu", "thunder", "xunlei", "bilibili", "netease", "ugreen", "ugreen_nas_pro",
        "tidydrive", "packages", "temp", "programs", "pip", "uv", "npm", "npm-cache", "cargo", "rust", "rustup",
        "python", "node", "jetbrains", "vscode", "code", "cursor", "antigravity", "gemini", "ccswitch",
        "com.ccswitch.desktop", "utforpc", "os-launcher", "obsidian", "notion", "spotify", "discord", "telegram",
        "slack", "zoom", "obs", "potplayer", "vlc", "7-zip", "winrar", "bandizip", "clash", "v2ray", "mihomo",
        "logitech", "razer", "corsair", "asus", "lenovo", "dell", "hp", "huawei", "xiaomi", "cache", "d3dscache",
        "crashdumps", "comms", "connecteddevicesplatform", "squirreltemp", "cef", "history", "speech", "publishers",
        "virtualstore", "elevateddiagnostics", "fontcache", "iconcache", "onedrive", "docker", "ollama", "huggingface",
        "playwright", "ms-playwright", "pnpm", "yarn", "gradle", "go-build", "github", "git",
    ];

    let mut results: Vec<(PathBuf, String, u64, u64)> = Vec::new();
    thread::scope(|scope| {
        let handles: Vec<_> = cands
            .chunks(cands.len().div_ceil(6).max(1))
            .map(|chunk| {
                let app_tokens = &app_tokens;
                let known_cache_norms = &known_cache_norms;
                let running_procs = &running_procs;
                let app_roots = &app_roots;
                scope.spawn(move || {
                    let mut loc = Vec::new();
                    for p in chunk {
                        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
                        let nl = name.to_lowercase();
                        if nl.len() < 3
                            || nl.starts_with('.')
                            || nl.contains(".__td_bak_")
                            || nl.contains(".bak_migrate")
                            || safe_exact.contains(&nl.as_str())
                        {
                            continue;
                        }
                        // Skip vendor/hardware/cloud/active app prefixes
                        if nl.starts_with("ugreen") || nl.starts_with("nvidia") || nl.starts_with("com.adobe.")
                            || nl.starts_with("com.microsoft.") || nl.starts_with("com.google.")
                            || nl.starts_with("com.apple.") || nl.contains("nas_pro") || nl.contains("syncspace")
                        {
                            continue;
                        }
                        let matched_installed = app_tokens.iter().any(|t| t.contains(&nl) || nl.contains(t));
                        if matched_installed {
                            continue;
                        }
                        // Skip if a running process name shares a meaningful token (e.g. `douyin.exe` -> `douyin`)
                        let nl_compact: String = nl.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                        let proc_active = nl_compact.len() >= 4
                            && running_procs.iter().any(|pn| {
                                let pstem = pn.trim_end_matches(".exe");
                                let pcomp: String = pstem.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                                pcomp.len() >= 4 && (pcomp.contains(&nl_compact) || nl_compact.contains(&pcomp))
                            });
                        if proc_active {
                            continue;
                        }
                        let pnorm = native_cleanup::normalize_win_path_strict(p).trim_end_matches('\\').to_string();
                        if cancel.is_some_and(|c| c.load(Ordering::Relaxed))
                            || (!exclusions.is_empty() && native_cleanup::hits_user_exclusions(p, exclusions))
                            || known_cache_norms.iter().any(|kn| kn == &pnorm || kn.starts_with(&format!("{pnorm}\\")) || pnorm.starts_with(&format!("{kn}\\")))
                            || app_roots.iter().any(|ar| pnorm == *ar || pnorm.starts_with(&format!("{ar}\\")))
                        {
                            continue;
                        }
                        // Skip folders written within the last 14 days (actively in use even if portable!)
                        if folder_has_recent_write(p, 14, 180) {
                            continue;
                        }
                        let m = win_native::measure_dir_fast(p, 3_500);
                        if m.total_bytes >= 20 * 1024 * 1024 {
                            loc.push((p.clone(), name, m.total_bytes, m.file_count));
                        }
                    }
                    loc
                })
            })
            .collect();
        for h in handles {
            if let Ok(mut part) = h.join() {
                results.append(&mut part);
            }
        }
    });

    results.sort_by(|a, b| b.2.cmp(&a.2));
    results.truncate(35);
    let out = results
        .into_iter()
        .map(|(p, name, sz, fc)| {
            let pstr = p.to_string_lossy().into_owned();
            CacheEntry {
                id: format!("orphan_{name}"),
                category: "orphan".to_string(),
                name: format!("疑似卸载残留: {name}"),
                path: pstr.clone(),
                drive: pstr.get(..2).unwrap_or("C:").to_uppercase(),
                risk: "L2".to_string(),
                action: "clean_file".to_string(),
                size_bytes: sz,
                file_count: fc,
                reason: "停更 ≥14 天 · 未匹配已安装软件与运行进程（建议先存暂存箱 7 天）".to_string(),
                selected: false,
            }
        })
        .collect();
    (out, t0.elapsed().as_secs_f64() * 1000.0)
}

fn snapshot_file_path() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("TidyDrive");
    let _ = fs::create_dir_all(&dir);
    Some(dir.join("native_snapshots.tsv"))
}

pub fn load_snapshots(drive: &str) -> Vec<SnapshotFrame> {
    let Some(fp) = snapshot_file_path() else {
        return Vec::new();
    };
    let Ok(txt) = fs::read_to_string(fp) else {
        return Vec::new();
    };
    let dnorm = drive.trim().trim_end_matches('\\').to_uppercase();
    let mut frames = Vec::new();
    for line in txt.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 5 {
            continue;
        }
        if parts[1].to_uppercase() != dnorm {
            continue;
        }
        let ts = parts[0].parse::<u64>().unwrap_or(0);
        let total = parts[2].parse::<u64>().unwrap_or(0);
        let used = parts[3].parse::<u64>().unwrap_or(0);
        let free = parts[4].parse::<u64>().unwrap_or(0);
        let mut top_entries = Vec::new();
        if parts.len() >= 6 && !parts[5].is_empty() {
            for pair in parts[5].split('|') {
                if let Some((k, v)) = pair.rsplit_once('=') {
                    if let Ok(sz) = v.parse::<u64>() {
                        top_entries.push((k.to_string(), sz));
                    }
                }
            }
        }
        frames.push(SnapshotFrame {
            ts_secs: ts,
            drive: parts[1].to_string(),
            total_bytes: total,
            used_bytes: used,
            free_bytes: free,
            top_entries,
        });
    }
    frames.sort_by_key(|f| f.ts_secs);
    frames
}

fn write_all_snapshots(all: &[SnapshotFrame]) {
    let Some(fp) = snapshot_file_path() else {
        return;
    };
    let mut out = String::new();
    for f in all {
        let top = f
            .top_entries
            .iter()
            .take(20)
            .map(|(k, v)| format!("{}={v}", k.replace(['\t', '|', '\n', '\r'], " ")))
            .collect::<Vec<_>>()
            .join("|");
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\t{}\n",
            f.ts_secs, f.drive, f.total_bytes, f.used_bytes, f.free_bytes, top
        ));
    }
    let _ = crate::atomic_io::with_file_lock(&fp, 4000, || crate::atomic_io::write_text_atomic(&fp, &out));
}

fn load_all_snapshots_raw() -> Vec<SnapshotFrame> {
    let Some(fp) = snapshot_file_path() else {
        return Vec::new();
    };
    let Ok(txt) = fs::read_to_string(fp) else {
        return Vec::new();
    };
    let mut frames = Vec::new();
    for line in txt.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 5 {
            continue;
        }
        let mut top_entries = Vec::new();
        if parts.len() >= 6 && !parts[5].is_empty() {
            for pair in parts[5].split('|') {
                if let Some((k, v)) = pair.rsplit_once('=') {
                    if let Ok(sz) = v.parse::<u64>() {
                        top_entries.push((k.to_string(), sz));
                    }
                }
            }
        }
        frames.push(SnapshotFrame {
            ts_secs: parts[0].parse().unwrap_or(0),
            drive: parts[1].to_string(),
            total_bytes: parts[2].parse().unwrap_or(0),
            used_bytes: parts[3].parse().unwrap_or(0),
            free_bytes: parts[4].parse().unwrap_or(0),
            top_entries,
        });
    }
    frames
}

pub fn save_snapshot_from_breakdown(bd: &DriveBreakdown) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut all = load_all_snapshots_raw();
    let frame = SnapshotFrame {
        ts_secs: ts,
        drive: bd.volume.drive.clone(),
        total_bytes: bd.volume.total_bytes,
        used_bytes: bd.volume.used_bytes,
        free_bytes: bd.volume.free_bytes,
        top_entries: bd
            .items
            .iter()
            .take(20)
            .map(|it| (it.path.clone(), it.size_bytes))
            .collect(),
    };
    all.push(frame);
    write_all_snapshots(&all);
}

/// Wave 2: Auto-snapshot trigger (`age >= 7200s` OR `|delta_free| >= 500 MB`) with silent compaction.
#[allow(dead_code)]
pub fn maybe_auto_snapshot(bd: &DriveBreakdown) -> bool {
    let frames = load_snapshots(&bd.volume.drive);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let should = match frames.last() {
        None => true,
        Some(last) => {
            let age = now.saturating_sub(last.ts_secs);
            let delta = (bd.volume.free_bytes as i128 - last.free_bytes as i128).abs();
            age >= 7200 || delta >= 500 * 1024 * 1024
        }
    };
    if should {
        save_snapshot_from_breakdown(bd);
        let _ = compact_snapshots(&bd.volume.drive);
    }
    should
}

pub fn compact_snapshots(drive: &str) -> usize {
    let dnorm = drive.trim().trim_end_matches('\\').to_uppercase();
    let all = load_all_snapshots_raw();
    let mut others = Vec::new();
    let mut target = Vec::new();
    for f in all {
        if f.drive.to_uppercase() == dnorm {
            target.push(f);
        } else {
            others.push(f);
        }
    }
    target.sort_by_key(|f| f.ts_secs);
    let before = target.len();
    if before <= 2 {
        return 0;
    }
    let mut kept = Vec::new();
    let latest2: Vec<SnapshotFrame> = target.split_off(target.len() - 2);
    let mut seen_days: HashSet<u64> = HashSet::new();
    for f in target.into_iter().rev() {
        let day = f.ts_secs / 86400;
        if seen_days.insert(day) {
            kept.push(f);
        }
        if kept.len() >= 12 {
            break;
        }
    }
    kept.reverse();
    kept.extend(latest2);
    let removed = before.saturating_sub(kept.len());
    others.extend(kept);
    write_all_snapshots(&others);
    removed
}

pub fn clear_old_snapshots(drive: &str) -> usize {
    let dnorm = drive.trim().trim_end_matches('\\').to_uppercase();
    let all = load_all_snapshots_raw();
    let mut others = Vec::new();
    let mut target = Vec::new();
    for f in all {
        if f.drive.to_uppercase() == dnorm {
            target.push(f);
        } else {
            others.push(f);
        }
    }
    let before = target.len();
    if before <= 1 {
        return 0;
    }
    target.sort_by_key(|f| f.ts_secs);
    let last = target.pop().unwrap();
    others.push(last);
    write_all_snapshots(&others);
    before - 1
}

/// Computes sorted per-directory deltas between the two most recent snapshot frames.
#[allow(dead_code)]
pub fn compute_snapshot_deltas(frames: &[SnapshotFrame]) -> Vec<(String, u64, u64, i128)> {
    if frames.len() < 2 {
        return Vec::new();
    }
    let prev = &frames[frames.len() - 2];
    let curr = &frames[frames.len() - 1];
    let pmap: HashMap<&str, u64> = prev.top_entries.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    let mut rows = Vec::new();
    for (k, cv) in &curr.top_entries {
        let pv = pmap.get(k.as_str()).copied().unwrap_or(0);
        let d = *cv as i128 - pv as i128;
        rows.push((k.clone(), pv, *cv, d));
    }
    rows.sort_by(|a, b| b.3.abs().cmp(&a.3.abs()));
    rows
}

pub fn format_ts_relative_lang(ts_secs: u64, is_en: bool) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let diff = now.saturating_sub(ts_secs);
    if is_en {
        if diff < 60 {
            "just now".to_string()
        } else if diff < 3600 {
            format!("{}m ago", diff / 60)
        } else if diff < 86400 {
            format!("{}h ago", diff / 3600)
        } else {
            format!("{}d ago", diff / 86400)
        }
    } else if diff < 60 {
        "刚刚".to_string()
    } else if diff < 3600 {
        format!("{} 分钟前", diff / 60)
    } else if diff < 86400 {
        format!("{} 小时前", diff / 3600)
    } else {
        format!("{} 天前", diff / 86400)
    }
}

pub fn format_ts_relative(ts_secs: u64) -> String {
    format_ts_relative_lang(ts_secs, false)
}

pub fn redact_username_in_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    let is_stop = |b: u8| matches!(b, b'\\' | b'/' | b'\r' | b'\n' | b'\t' | b'|' | b',' | b';' | b')' | b']' | b'"' | b'\'');
    while i < bytes.len() {
        let matched_drive_users = raw.is_char_boundary(i)
            && i + 9 < bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && (bytes[i + 1..i + 9].eq_ignore_ascii_case(b":\\users\\")
                || bytes[i + 1..i + 9].eq_ignore_ascii_case(b":/users/"));
        let matched_unc_users = raw.is_char_boundary(i)
            && i + 7 < bytes.len()
            && (bytes[i..i + 7].eq_ignore_ascii_case(b"\\users\\")
                || bytes[i..i + 7].eq_ignore_ascii_case(b"/users/"));
        let matched_c_dollar = raw.is_char_boundary(i)
            && i + 10 < bytes.len()
            && (bytes[i..i + 10].eq_ignore_ascii_case(b"c$\\users\\")
                || bytes[i..i + 10].eq_ignore_ascii_case(b"c$/users/"));
        let adv = if matched_drive_users {
            9
        } else if matched_c_dollar {
            10
        } else if matched_unc_users && i > 0 && (bytes[i - 1] == b'\\' || bytes[i - 1] == b'/' || raw[..i].contains(r"\\")) {
            7
        } else {
            0
        };
        if adv > 0 {
            out.push_str(&raw[i..i + adv]);
            out.push_str("<USER>");
            i += adv;
            while i < bytes.len() && !is_stop(bytes[i]) {
                let ch = raw[i..].chars().next().unwrap();
                if matches!(ch, '·' | '（' | '）') {
                    break;
                }
                i += ch.len_utf8();
            }
        } else {
            let ch = raw[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

pub fn build_redacted_report_markdown(
    bd: Option<&DriveBreakdown>,
    caches: &[CacheEntry],
    broken_links: usize,
    low_space_gb: f64,
) -> String {
    let drives = win_native::list_fixed_drives();
    let mut md = String::from(
        "# TidyDrive 纯原生版 · 磁盘健康体检单（脱敏版）\n\n> 由纯 Rust Win32 引擎本地生成，已自动隐去 Windows 用户名与隐私文件明细。\n\n## 1. 磁盘容量概览\n| 盘符 | 总容量 | 已用 | 可用 | 使用率 | 状态 |\n| --- | ---: | ---: | ---: | ---: | --- |\n",
    );
    for d in &drives {
        if let Some(s) = win_native::get_volume_stats(d) {
            let fg = s.free_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
            let status = if fg <= low_space_gb { "⚠️ 空间偏低" } else { "✅ 正常" };
            md.push_str(&format!(
                "| {} | {} | {} | {} | {:.1}% | {} |\n",
                s.drive,
                fmt_bytes(s.total_bytes),
                fmt_bytes(s.used_bytes),
                fmt_bytes(s.free_bytes),
                s.used_pct,
                status
            ));
        }
    }
    if let Some(b) = bd {
        md.push_str(&format!("\n## 2. {} 占用分类明细\n", b.volume.drive));
        for seg in &b.segments {
            if seg.bytes > 0 {
                md.push_str(&format!("- **{}**：{} ({:.1}%)\n", seg.label, fmt_bytes(seg.bytes), seg.pct));
            }
        }
    }
    let rec_l1: u64 = caches.iter().filter(|c| c.risk == "L1").map(|c| c.size_bytes).sum();
    let rec_all: u64 = caches.iter().filter(|c| c.action != "inspect_only" && c.action != "migrate_candidate").map(|c| c.size_bytes).sum();
    if rec_all > 0 || broken_links > 0 {
        md.push_str("\n## 3. 可清理缓存与软连接巡检摘要\n");
        if rec_all > 0 {
            md.push_str(&format!("- **放心可清 (L1)**：{} · **全部可清缓存**：{}\n", fmt_bytes(rec_l1), fmt_bytes(rec_all)));
        }
        md.push_str(&format!("- **NTFS Junction 异常断链**：{broken_links} 处\n"));
    }
    redact_username_in_text(&md)
}

pub fn export_redacted_report_with_thresh(
    bd: Option<&DriveBreakdown>,
    caches: &[CacheEntry],
    broken_links: usize,
    low_space_gb: f64,
) -> Result<PathBuf, String> {
    let md = build_redacted_report_markdown(bd, caches, broken_links, low_space_gb);
    let profile = std::env::var("USERPROFILE").map_err(|_| "未找到 USERPROFILE".to_string())?;
    let desktop = PathBuf::from(&profile).join("Desktop");
    let target_dir = if desktop.is_dir() { desktop } else { PathBuf::from(profile) };
    let out = target_dir.join("TidyDrive_体检单_纯原生版.md");
    crate::atomic_io::write_text_atomic(&out, &md)?;
    Ok(out)
}

pub fn export_redacted_report_with_details(
    bd: Option<&DriveBreakdown>,
    caches: &[CacheEntry],
    broken_links: usize,
) -> Result<PathBuf, String> {
    export_redacted_report_with_thresh(bd, caches, broken_links, 20.0)
}

#[allow(dead_code)]
pub fn export_redacted_report() -> Result<PathBuf, String> {
    export_redacted_report_with_details(None, &[], 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_safety_blocks_games_installed_apps_and_system_while_allowing_user_media() {
        let app_roots = vec![r"d:\software_installs\pr".to_string()];
        let steam = classify_file_safety(r"F:\SteamLibrary\steamapps\common\Sons Of The Forest\SonsOfTheForest_Data\resources.assets.resS", &app_roots);
        assert_eq!(steam.tier, "game_app");
        assert!(!steam.allow_recycle);

        let naraka = classify_file_safety(r"F:\永劫无间\program\NarakaBladepoint_Data\StreamingAssets\c\o\common_scenetga_res", &app_roots);
        assert_eq!(naraka.tier, "game_app");
        assert!(!naraka.allow_recycle);

        let pr = classify_file_safety(r"D:\Software_Installs\PR\Adobe Premiere Pro.exe", &app_roots);
        assert_eq!(pr.tier, "game_app");
        assert!(!pr.allow_recycle);

        let page = classify_file_safety(r"E:\pagefile.sys", &app_roots);
        assert_eq!(page.tier, "system");
        assert!(!page.allow_recycle);

        let vid = classify_file_safety(r"D:\Videos\vacation.mp4", &app_roots);
        assert_eq!(vid.tier, "user_safe");
        assert!(vid.allow_recycle);

        let inst = classify_file_safety(r"C:\Users\Demo\Downloads\setup.exe", &app_roots);
        assert_eq!(inst.tier, "user_safe");
        assert!(inst.allow_recycle);
    }

    #[test]
    fn offline_ai_distinguishes_protected_cache_and_ai_models() {
        assert_eq!(explain_path_offline(r"C:\Windows\System32").risk, "L3");
        assert_eq!(explain_path_offline(r"C:\Users\Demo\AppData\Local\Temp").risk, "L1");
        assert_eq!(explain_path_offline(r"C:\Users\Demo\.ollama\models").category_id, "dev_ai");
        assert!(explain_path_offline(r"C:\Users\Demo\.ollama\models").title.contains("AI 模型"));
        assert_eq!(explain_path_offline(r"D:\SteamLibrary\steamapps").category_id, "apps_archives");
        // Catalog must never match "log" substring; contract/pdf dirs must be protected BEFORE cache heuristics!
        let cat_hint = explain_path_offline(r"D:\Catalog\readme.txt");
        assert_ne!(cat_hint.risk, "L1", "Catalog must not substring-match cache log heuristic");
        let doc_hint = explain_path_offline(r"D:\合同归档\Temp_exports.pdf");
        assert_eq!(doc_hint.risk, "L2");
        assert_eq!(doc_hint.category_id, "docs_office");
    }

    #[test]
    fn media_recognition_handles_extensions_folders_and_priority_guards() {
        // Video, image, audio, creative extensions (including inside Downloads / WeChat / generic dirs)
        for p in [
            r"D:\新建文件夹\vacation.mp4",
            r"C:\Users\Demo\Downloads\movie.mkv",
            r"D:\备份\clip.MOV",
            r"C:\Users\Demo\Pictures\IMG_0001.HEIC",
            r"C:\Users\Demo\Screenshots\2026.png",
            r"D:\摄影\raw_shot.cr2",
            r"D:\设计\poster.psd",
            r"D:\music_box\song.flac",
            r"D:\录音\memo.m4a",
            r"D:\剪辑工程\main.prproj",
            r"C:\Users\Demo\Documents\WeChat Files\wxid\FileStorage\Video\abc.mp4",
            r"D:\我的素材\未分类目录",
            r"D:\相册\2026",
            r"D:\录屏",
        ] {
            assert_eq!(classify_name(p), "media_video", "expected media_video for {p}");
        }
        assert!(explain_path_offline(r"D:\新建文件夹\vacation.mp4").title.contains("视频"));
        assert!(explain_path_offline(r"C:\Users\Demo\Pictures\a.heic").title.contains("图片"));
        assert!(explain_path_offline(r"D:\录音\demo.flac").title.contains("音频"));
        assert_eq!(explain_path_offline(r"C:\Users\Demo\AppData\Local\JianyingPro\Cache\proxy.mp4").risk, "L1");

        // .ts disambiguation: large video in neutral/media dir vs small TypeScript source file
        assert_eq!(classify_file_with_size(r"D:\Downloads\show.ts", 20 * 1024 * 1024), "media_video");
        assert_eq!(classify_file_with_size(r"D:\proj\src\app.ts", 4 * 1024), "dev_ai");

        // Priority invariants: never steal Docker, game assets, browser cache, or Windows files
        assert_eq!(classify_name(r"D:\Docker\data\ext4.raw"), "dev_ai");
        assert_eq!(classify_name(r"D:\WeGameApps\lol\data.bin"), "apps_archives");
        assert_eq!(classify_name(r"D:\SteamLibrary\steamapps\common\Game\ui.png"), "apps_archives");
        assert_eq!(classify_name(r"F:\王者万象棋\data\pack.db"), "apps_archives");
        assert_eq!(classify_name(r"F:\永劫无间\Naraka"), "apps_archives");
        assert_eq!(classify_name(r"D:\LUTs\cinema.cube"), "media_video");
        assert_ne!(classify_name(r"D:\App\config.json"), "dev_ai");
        assert_eq!(classify_name(r"C:\Users\A\AppData\Local\Google\Chrome\User Data\Default\Cache\x.jpg"), "cache_temp");
        assert_eq!(classify_name(r"C:\Windows\Web\Wallpaper\img0.jpg"), "system_reserved");
        assert_eq!(classify_name(r"C:\Users\Demo\Downloads\report.pdf"), "docs_office");
    }

    #[test]
    fn ambiguous_folder_infers_media_category_from_real_files() {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("td_media_infer_test");
        let _ = fs::remove_dir_all(&base);
        let misc = base.join("新建文件夹");
        fs::create_dir_all(&misc).unwrap();
        fs::write(misc.join("a.mp4"), vec![0u8; 600_000]).unwrap();
        fs::write(misc.join("b.png"), vec![0u8; 300_000]).unwrap();
        fs::write(misc.join("readme.txt"), vec![0u8; 1_000]).unwrap();

        let (items, cats, _) = list_children_categorized(&base, 1_000, 10, false);
        let _ = fs::remove_dir_all(&base);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].category, "media_video");
        assert!(items[0].hint.contains("视频 / 图片 / 音频"));
        assert_eq!(cats[3], 900_000, "media_video bytes should equal a.mp4 + b.png");
        assert_eq!(cats[4], 1_000, "docs_office bytes should equal readme.txt");
    }

    #[test]
    fn reports_real_drive_media_breakdown() {
        for drv in win_native::list_fixed_drives() {
            let bd = scan_drive_breakdown(&drv);
            let segs: Vec<String> = bd
                .segments
                .iter()
                .map(|s| format!("{}={}", s.label, fmt_bytes(s.bytes)))
                .collect();
            println!(
                "REAL_BREAKDOWN {drv}: {:.0}ms | {}",
                bd.elapsed_ms,
                segs.join(", ")
            );
            for it in bd.items.iter().take(6) {
                println!(
                    "  TOP {drv} {} [{}] {} — {}",
                    it.name,
                    category_display(it.category),
                    fmt_bytes(it.size_bytes),
                    it.hint
                );
            }
        }
    }

    #[test]
    fn duplicate_scanner_ignores_already_hardlinked_files() {
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateHardLinkW(lp_file_name: *const u16, lp_existing: *const u16, sec: *mut core::ffi::c_void) -> i32;
        }
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("td_hl_dup_guard");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let a = base.join("orig.bin");
        let b = base.join("hl_same_inode.bin");
        let payload = vec![5u8; 1024 * 1024 + 64];
        fs::write(&a, &payload).unwrap();
        let wa = to_wide_null(&a.to_string_lossy());
        let wb = to_wide_null(&b.to_string_lossy());
        let ok = unsafe { CreateHardLinkW(wb.as_ptr(), wa.as_ptr(), std::ptr::null_mut()) };
        let (groups, _) = scan_duplicates(&base, 1);
        let _ = fs::remove_dir_all(&base);
        if ok != 0 {
            assert!(groups.is_empty(), "already hardlinked paths must not be flagged as duplicate");
        }
    }

    #[test]
    fn duplicate_scanner_has_zero_false_positives() {
        let base = std::env::temp_dir().join("tidydrive_pure_gui_dup_test");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let sz = 1024 * 1024 + 128; // > 1 MB
        let mut a_bytes = vec![1u8; sz];
        let b_bytes = a_bytes.clone();
        // Same size, same head/tail, different middle byte -> must NOT be flagged duplicate!
        let mut c_bytes = a_bytes.clone();
        c_bytes[sz / 2] = 9;
        a_bytes[sz / 2] = 1;

        fs::write(base.join("a.bin"), &a_bytes).unwrap();
        fs::write(base.join("b.bin"), &b_bytes).unwrap();
        fs::write(base.join("c_diff_mid.bin"), &c_bytes).unwrap();

        let (groups, ms) = scan_duplicates(&base, 1);
        let _ = fs::remove_dir_all(&base);
        assert_eq!(groups.len(), 1, "expected 1 exact dup group, got {groups:?}");
        assert_eq!(groups[0].paths.len(), 2, "c_diff_mid.bin must not collide");
        println!("DUP_TEST_OK: elapsed={ms:.1}ms wasted={}", groups[0].wasted_bytes);
    }

    #[test]
    fn scans_real_apps_and_migration_candidates() {
        let (apps, ams) = scan_installed_apps_and_sizes();
        let (migs, mms) = scan_migration_candidates();
        println!("APPS_SCAN: count={} elapsed={ams:.1}ms", apps.len());
        println!("MIG_SCAN: count={} elapsed={mms:.1}ms", migs.len());
        assert!(!apps.is_empty(), "expected installed apps from Windows registry/AppData");
    }

    #[test]
    fn collects_category_hotspots_and_skips_bak_in_duplicates() {
        let spots = collect_category_hotspots("C:", "cache_temp", &[]);
        assert!(spots.iter().all(|s| s.category == "cache_temp"));

        let base = std::env::temp_dir().join("tidydrive_bak_skip_test");
        let _ = fs::remove_dir_all(&base);
        let a = base.join("orig");
        let b = base.join("orig.__td_bak_12345");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let payload = vec![11u8; 1024 * 1024 + 32];
        fs::write(a.join("f.bin"), &payload).unwrap();
        fs::write(b.join("f.bin"), &payload).unwrap();
        let (groups, _) = scan_duplicates(&base, 1);
        let _ = fs::remove_dir_all(&base);
        assert!(groups.is_empty(), "backup dirs ending in .__td_bak_ must never trigger duplicate flags");

        // Verify reference dir protection & hash cache tamper invalidation
        let ref_test = std::env::temp_dir().join("tidydrive_ref_hashcache_test");
        let _ = fs::remove_dir_all(&ref_test);
        let rdir = ref_test.join("ref");
        let tdir = ref_test.join("target");
        fs::create_dir_all(&rdir).unwrap();
        fs::create_dir_all(&tdir).unwrap();
        let bytes_dup = vec![42u8; 1024 * 1024 + 64];
        fs::write(rdir.join("ref_a.bin"), &bytes_dup).unwrap();
        fs::write(rdir.join("ref_b.bin"), &bytes_dup).unwrap();
        fs::write(tdir.join("tgt_c.bin"), &bytes_dup).unwrap();
        // When both copies are only in ref_roots, must drop; when target copy exists, ref comes FIRST!
        let (gr_ref, _) = scan_duplicates_with_refs(&[tdir.clone()], &[rdir.clone()], 1, &|_, _| {});
        assert_eq!(gr_ref.len(), 1);
        assert!(gr_ref[0].paths[0].to_lowercase().contains("\\ref\\"), "reference path must be kept at index 0");

        let hc_fp = ref_test.join("hc.tsv");
        let mut hc = HashMap::new();
        let mut dirty = false;
        let sample = tdir.join("tgt_c.bin");
        let h1 = cached_or_compute_edge_hash(&sample, bytes_dup.len() as u64, &mut hc, &mut dirty).unwrap();
        save_hash_cache_to(&hc_fp, &hc);
        let mut hc2 = load_hash_cache_from(&hc_fp);
        assert_eq!(cached_or_compute_edge_hash(&sample, bytes_dup.len() as u64, &mut hc2, &mut dirty).unwrap(), h1);
        assert_eq!(h1.len(), 64, "hash cache must store full 64-hex SHA-256");

        // P0-4: enforce keep-at-least-1 copy invariant + lock_prefix + tamper rejection
        let all_sel: HashSet<String> = gr_ref[0].paths.iter().cloned().collect();
        let (items_ok, kept_n, _) = enforce_dup_keep_one(&all_sel, &gr_ref, "");
        assert!(kept_n >= 1);
        assert!(items_ok.len() < gr_ref[0].paths.len(), "must never recycle every copy in a group");

        let ref_pfx = ref_test.to_string_lossy().into_owned();
        let (items_lk, kept_lk, _) = enforce_dup_keep_one(&all_sel, &gr_ref, &ref_pfx);
        assert!(kept_lk >= 1);
        assert!(items_lk.iter().all(|it| !it.path.to_lowercase().starts_with(&ref_pfx.to_lowercase())));

        // R-7: tampered duplicate content must be blocked before recycle
        let orig_bytes = fs::read(&sample).unwrap();
        let mut tampered = orig_bytes.clone();
        tampered[0] ^= 0xFF;
        fs::write(&sample, &tampered).unwrap();
        let (items_t, _, chg_t) = enforce_dup_keep_one(&all_sel, &gr_ref, "");
        assert!(chg_t >= 1 || items_t.is_empty());
        fs::write(&sample, &orig_bytes).unwrap();

        let red = redact_username_in_text(r"C:\Users\Secret Bob\Downloads\a.zip & E:/Users/Alice/b.txt | \\localhost\C$\Users\Mallory\x.log | \\nas\Users\Charlie\y.bin");
        assert!(red.contains(r"C:\Users\<USER>\Downloads\a.zip"));
        assert!(red.contains(r"E:/Users/<USER>/b.txt"));
        assert!(!red.contains("Secret Bob") && !red.contains("Alice") && !red.contains("Mallory") && !red.contains("Charlie"));
        assert_eq!(EOD_TARGETS.len(), 9, "must match Python 9 EOD quick-check targets");
        // Verify instant shallow directory preview & cancellable work-stealing drill
        let d_sh = std::env::temp_dir().join(format!("tidydrive_shallow_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d_sh);
        fs::create_dir_all(d_sh.join("sub")).unwrap();
        fs::write(d_sh.join("file.bin"), vec![1u8; 4096]).unwrap();
        fs::write(d_sh.join("sub").join("inner.bin"), vec![2u8; 8192]).unwrap();
        let (sh, _) = list_children_shallow(&d_sh, 20);
        assert_eq!(sh.len(), 2);
        assert!(sh.iter().any(|it| it.name == "file.bin" && it.size_bytes == 4096));
        assert!(sh.iter().any(|it| it.name == "sub" && it.is_dir));
        let (full, _) = list_children_measured_opts(&d_sh, 100, 20, &[], None);
        assert!(full.iter().any(|it| it.name == "sub" && it.size_bytes == 8192));
        let pre_cancel = std::sync::atomic::AtomicBool::new(true);
        let (canc, _) = list_children_measured_opts(&d_sh, 100, 20, &[], Some(&pre_cancel));
        assert!(canc.is_empty());
        let _ = fs::remove_dir_all(&d_sh);
        let _ = fs::remove_dir_all(&ref_test);
    }

    #[test]
    fn merge_custom_mig_pins_measures_dedups_and_sorts() {
        let base = std::env::temp_dir().join(format!("tidydrive_pin_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let pin_dir = base.join("MyBigPin");
        let built_dir = base.join("Existing");
        fs::create_dir_all(&pin_dir).unwrap();
        fs::create_dir_all(&built_dir).unwrap();
        fs::write(pin_dir.join("data.bin"), vec![7u8; 8192]).unwrap();
        let mut items = vec![MigrationCandidate {
            name: "Existing".into(),
            path: built_dir.to_string_lossy().into_owned(),
            suggested_rel: "AppData\\Existing",
            size_bytes: 999_999,
            file_count: 1,
            safety_note: "builtin",
        }];
        let pins = vec![
            ("Custom Pin".into(), pin_dir.to_string_lossy().into_owned()),
            ("Dup Builtin".into(), built_dir.to_string_lossy().into_owned()),
            ("Missing Dir".into(), base.join("DoesNotExist").to_string_lossy().into_owned()),
        ];
        merge_custom_mig_pins(&mut items, &pins);
        assert_eq!(items.len(), 2, "must add valid pin, dedup existing, skip missing");
        assert_eq!(items[0].suggested_rel, "Pinned");
        assert_eq!(items[1].suggested_rel, "Pinned");
        assert_eq!(items[0].name, "Existing");
        assert_eq!(items[1].name, "Custom Pin");
        assert_eq!(items[1].size_bytes, 8192);
        let _ = fs::remove_dir_all(&base);
    }
}
