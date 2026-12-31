//! Pro native features completing parity with GitHub TidyDrive README:
//! - True-typography Redacted Bento share-card PNG export (`3:4` / `16:9` / `1:1`, `Microsoft YaHei` via `glyphon`)
//! - Hot/cold drive presets (Steam / Epic / Ollama / HuggingFace / ComfyUI / Docker / WeChat)
//! - Full NTFS Junction inventory & broken-link health check across UserProfile/AppData
//! - Fast BFS user-priority file search (single drive or ALL fixed drives + optional ext filter)
//! - Real Win32 elevation check (`OpenProcessToken` + `GetTokenInformation`)

use std::collections::{HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use glyphon::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};
use image::{Rgba, RgbaImage};

use crate::engine::{self, DriveBreakdown};
use crate::migrator;
use crate::win_native;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct JunctionHealth {
    pub path: String,
    pub target: String,
    pub healthy: bool,
    pub state: &'static str, // "healthy" | "dangling_target_missing" | "overwritten_by_updater" | "target_orphan_only"
    pub link_kind: &'static str, // "junction" | "symlink" | "other_reparse" | "none"
}

/// Inspects the exact Win32 reparse tag via `FindFirstFileW` `dwReserved0` without following the link.
pub fn reparse_link_kind(path: &Path) -> &'static str {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct FindDataW {
        dw_file_attributes: u32,
        ft_c: [u32; 2],
        ft_a: [u32; 2],
        ft_w: [u32; 2],
        sz_hi: u32,
        sz_lo: u32,
        dw_reserved0: u32,
        dw_reserved1: u32,
        name: [u16; 260],
        alt: [u16; 14],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn FindFirstFileW(lp: *const u16, data: *mut FindDataW) -> isize;
        fn FindClose(h: isize) -> i32;
    }
    let clean = path.to_string_lossy().trim_end_matches('\\').to_string();
    let w: Vec<u16> = OsStr::new(&clean).encode_wide().chain(std::iter::once(0)).collect();
    let mut fd = std::mem::MaybeUninit::<FindDataW>::zeroed();
    let h = unsafe { FindFirstFileW(w.as_ptr(), fd.as_mut_ptr()) };
    if h == -1 || h == 0 {
        return "none";
    }
    unsafe { FindClose(h) };
    let fd = unsafe { fd.assume_init() };
    if (fd.dw_file_attributes & 0x0400) == 0 {
        return "none";
    }
    match fd.dw_reserved0 {
        0xA000_0003 => "junction",
        0xA000_000C => "symlink",
        _ => "other_reparse",
    }
}

#[derive(Debug, Clone)]
pub struct HotColdPreset {
    pub name: &'static str,
    pub kind: &'static str, // "游戏" | "AI 模型" | "开发" | "聊天"
    pub path: String,
    pub drive: String,
    pub is_junction: bool,
    pub size_bytes: u64,
    pub advice: &'static str,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
}

/// Pure Win32 elevation check (`TokenElevation` = 20) via `advapi32` / `kernel32`.
pub fn is_process_elevated() -> bool {
    #[repr(C)]
    struct TokenElevation {
        token_is_elevated: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn CloseHandle(h: *mut core::ffi::c_void) -> i32;
    }
    #[link(name = "advapi32")]
    extern "system" {
        fn OpenProcessToken(
            process: *mut core::ffi::c_void,
            desired_access: u32,
            token: *mut *mut core::ffi::c_void,
        ) -> i32;
        fn GetTokenInformation(
            token: *mut core::ffi::c_void,
            class: u32,
            info: *mut core::ffi::c_void,
            len: u32,
            ret_len: *mut u32,
        ) -> i32;
    }
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_ELEVATION_CLASS: u32 = 20;

    unsafe {
        let mut token: *mut core::ffi::c_void = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elev = TokenElevation { token_is_elevated: 0 };
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TOKEN_ELEVATION_CLASS,
            &mut elev as *mut _ as *mut _,
            std::mem::size_of::<TokenElevation>() as u32,
            &mut ret_len,
        );
        CloseHandle(token);
        ok != 0 && elev.token_is_elevated != 0
    }
}

pub fn is_windows_compat_junction(path: &str) -> bool {
    let low = path.to_lowercase().replace('/', "\\");
    let trimmed = low.trim_end_matches('\\');
    let name = trimmed.rsplit_once('\\').map(|(_, n)| n).unwrap_or(trimmed);
    matches!(
        name,
        "application data"
            | "cookies"
            | "local settings"
            | "my documents"
            | "nethood"
            | "printhood"
            | "recent"
            | "sendto"
            | "templates"
            | "start menu"
            | "「开始」菜单"
            | "my music"
            | "my pictures"
            | "my videos"
            | "all users"
            | "default user"
    )
}

pub fn check_junction_health(candidate_paths: &[String]) -> Vec<JunctionHealth> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for raw in candidate_paths {
        if is_windows_compat_junction(raw) {
            continue;
        }
        let norm = raw.to_lowercase();
        if !seen.insert(norm) {
            continue;
        }
        let p = Path::new(raw);
        if migrator::is_reparse_point(p) {
            let link_kind = reparse_link_kind(p);
            match fs::read_link(p) {
                Ok(tgt) => {
                    let clean_tgt = tgt.to_string_lossy().trim_start_matches(r"\\?\").to_string();
                    let tp = Path::new(&clean_tgt);
                    let drive_mounted = clean_tgt
                        .get(..2)
                        .filter(|d| d.as_bytes()[0].is_ascii_alphabetic() && d.as_bytes()[1] == b':')
                        .is_none_or(|d| Path::new(&format!("{d}\\")).exists());
                    let healthy = if drive_mounted { tp.is_dir() || tp.is_file() } else { false };
                    out.push(JunctionHealth {
                        path: raw.clone(),
                        target: clean_tgt,
                        healthy,
                        state: if healthy { "healthy" } else { "dangling_target_missing" },
                        link_kind,
                    });
                }
                Err(_) => {
                    out.push(JunctionHealth {
                        path: raw.clone(),
                        target: "无法解析目标路径".into(),
                        healthy: false,
                        state: "dangling_target_missing",
                        link_kind,
                    });
                }
            }
        }
    }
    out
}

/// Scans common user & AppData directories (2 levels under vendor folders) + migration history
/// + `<drive>\MigratedFromC\*` orphan targets for full 4-state Junction health diagnostics.
pub fn scan_junction_inventory(candidate_paths: &[String]) -> Vec<JunctionHealth> {
    let mut scan_list: Vec<String> = candidate_paths.to_vec();
    let prof = std::env::var("USERPROFILE").unwrap_or_default();
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let roam = std::env::var("APPDATA").unwrap_or_default();
    for base in [
        prof.clone(),
        format!("{prof}\\Documents"),
        format!("{prof}\\.cache"),
        local.clone(),
        roam.clone(),
    ] {
        if base.is_empty() { continue; }
        if let Ok(rd) = fs::read_dir(&base) {
            for ent in rd.flatten() {
                let p = ent.path();
                if migrator::is_reparse_point(&p) {
                    scan_list.push(p.to_string_lossy().into_owned());
                } else if p.is_dir() {
                    let nl = ent.file_name().to_string_lossy().to_lowercase();
                    if matches!(nl.as_str(), "tencent" | "google" | "microsoft" | "larkshell" | "docker" | "jetbrains") {
                        if let Ok(rd2) = fs::read_dir(&p) {
                            for ent2 in rd2.flatten() {
                                let p2 = ent2.path();
                                if migrator::is_reparse_point(&p2) {
                                    scan_list.push(p2.to_string_lossy().into_owned());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut out = check_junction_health(&scan_list);
    let mut seen_src: HashSet<String> = out.iter().map(|h| h.path.to_lowercase()).collect();
    let mut seen_dst: HashSet<String> = out.iter().map(|h| h.target.trim_end_matches('\\').to_lowercase()).collect();

    // Detect `overwritten_by_updater` from migration history (src became a real dir again while dst still exists)
    for h in migrator::load_mig_history(100) {
        if h.status == "rolled_back" || h.src.is_empty() || h.dst.is_empty() {
            continue;
        }
        let sp = Path::new(&h.src);
        let dp = Path::new(&h.dst);
        let sl = h.src.to_lowercase();
        if !seen_src.contains(&sl) && sp.is_dir() && !migrator::is_reparse_point(sp) && dp.is_dir() {
            seen_src.insert(sl);
            seen_dst.insert(h.dst.trim_end_matches('\\').to_lowercase());
            out.push(JunctionHealth {
                path: h.src,
                target: h.dst,
                healthy: false,
                state: "overwritten_by_updater",
                link_kind: "none",
            });
        } else if !sp.exists() && !migrator::is_reparse_point(sp) && dp.is_dir() && !seen_src.contains(&sl) {
            seen_src.insert(sl);
            seen_dst.insert(h.dst.trim_end_matches('\\').to_lowercase());
            out.push(JunctionHealth {
                path: h.src,
                target: h.dst,
                healthy: false,
                state: "target_orphan_only",
                link_kind: "none",
            });
        }
    }

    // Also scan `<drive>\MigratedFromC\*` and `<drive>\TidyDrive\PreMount\*` for orphan target folders
    for drv in win_native::list_fixed_drives() {
        if drv.eq_ignore_ascii_case("C:") { continue; }
        for rel in ["MigratedFromC", r"TidyDrive\UserData", r"TidyDrive\AppData", r"TidyDrive\Custom", r"TidyDrive\PreMount"] {
            let root = PathBuf::from(format!("{drv}\\{rel}"));
            if let Ok(rd) = fs::read_dir(&root) {
                for ent in rd.flatten() {
                    let tp = ent.path();
                    if !tp.is_dir() { continue; }
                    let ts = tp.to_string_lossy().into_owned();
                    let tl = ts.trim_end_matches('\\').to_lowercase();
                    if seen_dst.insert(tl) {
                        out.push(JunctionHealth {
                            path: String::new(),
                            target: ts,
                            healthy: false,
                            state: "target_orphan_only",
                            link_kind: "none",
                        });
                    }
                }
            }
        }
    }
    out
}

pub fn scan_hot_cold_presets() -> Vec<HotColdPreset> {
    let profile = std::env::var("USERPROFILE").unwrap_or_default();
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let drives = win_native::list_fixed_drives();

    let mut checks: Vec<(&'static str, &'static str, PathBuf, &'static str)> = vec![
        ("Ollama 模型库", "AI 模型", PathBuf::from(&profile).join(".ollama"), "大权重适合放 NVMe/数据盘"),
        ("HuggingFace 缓存", "AI 模型", PathBuf::from(&profile).join(".cache\\huggingface"), "建议配 HF_HOME 到数据盘"),
        ("Docker 虚拟磁盘", "开发", PathBuf::from(&local).join("Docker"), "建议用 Docker Desktop 迁盘"),
        ("微信默认数据", "聊天", PathBuf::from(&profile).join("Documents\\WeChat Files"), "建议在微信设置内迁移"),
        ("新版微信数据", "聊天", PathBuf::from(&profile).join("Documents\\xwechat_files"), "建议在微信设置内迁移"),
        ("剪映用户数据", "媒体", PathBuf::from(&local).join("JianyingPro"), "工程与缓存常占数十 GB"),
    ];
    for d in &drives {
        checks.push(("Steam 游戏库", "游戏", PathBuf::from(format!("{d}\\SteamLibrary")), "冷门大作建议迁 HDD/数据盘"));
        checks.push(("Steam 默认库", "游戏", PathBuf::from(format!("{d}\\Program Files (x86)\\Steam\\steamapps")), "可在 Steam 设置添加新库"));
        checks.push(("Epic Games", "游戏", PathBuf::from(format!("{d}\\Program Files\\Epic Games")), "可挪至数据盘"));
        checks.push(("ComfyUI", "AI 模型", PathBuf::from(format!("{d}\\ComfyUI")), "模型/输出文件夹极易膨胀"));
        checks.push(("WeGame 游戏", "游戏", PathBuf::from(format!("{d}\\WeGameApps")), "可通过 WeGame 设置迁移"));
    }

    let mut out = Vec::new();
    for (name, kind, p, advice) in checks {
        if !p.is_dir() {
            continue;
        }
        let pstr = p.to_string_lossy().into_owned();
        let drv = pstr.get(..2).unwrap_or("C:").to_uppercase();
        let is_j = migrator::is_reparse_point(&p);
        let sz = if is_j { 0 } else { win_native::measure_dir_fast(&p, 3_500).total_bytes };
        if sz >= 20 * 1024 * 1024 || is_j {
            out.push(HotColdPreset { name, kind, path: pstr, drive: drv, is_junction: is_j, size_bytes: sz, advice });
        }
    }
    out.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    out
}

#[allow(dead_code)]
pub fn quick_search_files(root: &Path, query: &str, max_entries: usize) -> (Vec<SearchHit>, f64) {
    quick_search_files_opts(root, query, max_entries, None)
}

/// Single-pass Win32 `FindFirstFileExW` search with Top-K min-heap (ranks largest hits globally instead
/// of halting at the first 100 matches) and optional cooperative cancellation. Supports empty `query`.
pub fn quick_search_files_opts(
    root: &Path,
    query: &str,
    max_entries: usize,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> (Vec<SearchHit>, f64) {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::Ordering;
    use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, MAX_PATH};
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindExInfoBasic, FindExSearchNameMatch, FindFirstFileExW, FindNextFileW,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH,
        WIN32_FIND_DATAW,
    };
    const TOP_K: usize = 100;
    let t0 = Instant::now();
    let q = query.trim().to_lowercase();
    let root_s = root.to_string_lossy().trim().to_lowercase();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    if root_s.is_empty() || root_s == "all" {
        if let Ok(prof) = std::env::var("USERPROFILE") {
            queue.push_back(PathBuf::from(prof));
        }
        for d in win_native::list_fixed_drives() {
            if !d.eq_ignore_ascii_case("C:") {
                queue.push_back(PathBuf::from(format!("{d}\\")));
            }
        }
        queue.push_back(PathBuf::from(r"C:\"));
    } else {
        if !root.is_dir() {
            return (Vec::new(), 0.0);
        }
        if root_s == "c:\\" || root_s == "c:" {
            let u = PathBuf::from(r"C:\Users");
            if u.is_dir() {
                queue.push_back(u);
            }
        }
        queue.push_back(root.to_path_buf());
    }

    let mut visited_dirs: HashSet<String> = HashSet::new();
    let mut heap: BinaryHeap<Reverse<(u64, String, String)>> = BinaryHeap::with_capacity(TOP_K + 1);
    let mut seen = 0usize;
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    while let Some(cur) = queue.pop_front() {
        if seen >= max_entries || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break;
        }
        let cur_s = cur.to_string_lossy();
        if !visited_dirs.insert(cur_s.trim_end_matches('\\').to_lowercase()) {
            continue;
        }
        let pat_raw = if cur_s.ends_with('\\') { format!("{cur_s}*") } else { format!("{cur_s}\\*") };
        let pat_s = if pat_raw.encode_utf16().count() >= 240 && !pat_raw.starts_with(r"\\?\") {
            format!(r"\\?\{}", pat_raw.replace('/', "\\"))
        } else {
            pat_raw
        };
        let wpat: Vec<u16> = OsStr::new(&pat_s).encode_wide().chain(std::iter::once(0)).collect();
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
        let base_s = cur_s.trim_end_matches('\\');
        loop {
            if seen >= max_entries || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                break;
            }
            let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(MAX_PATH as usize);
            let name = String::from_utf16_lossy(&data.cFileName[..len]);
            if name != "." && name != ".." {
                seen += 1;
                let nl = name.to_lowercase();
                let attrs = data.dwFileAttributes;
                let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
                let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
                if !is_reparse && nl != "$recycle.bin" && nl != "system volume information" && nl != "winsxs" {
                    if is_dir {
                        queue.push_back(PathBuf::from(format!("{base_s}\\{name}")));
                    } else if q.is_empty() || nl.contains(&q) {
                        let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                        let push_it = heap.len() < TOP_K || heap.peek().is_some_and(|Reverse((min_s, _, _))| sz > *min_s);
                        if push_it {
                            let full = format!("{base_s}\\{name}");
                            heap.push(Reverse((sz, name, full)));
                            if heap.len() > TOP_K {
                                let _ = heap.pop();
                            }
                        }
                    }
                }
            }
            if unsafe { FindNextFileW(h, &mut data) } == 0 {
                break;
            }
        }
        unsafe { FindClose(h) };
    }
    let mut hits: Vec<SearchHit> = heap
        .into_iter()
        .map(|Reverse((size_bytes, name, path))| SearchHit { name, path, size_bytes })
        .collect();
    hits.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    (hits, t0.elapsed().as_secs_f64() * 1000.0)
}

fn blend_px(img: &mut RgbaImage, x: u32, y: u32, src: [u8; 4]) {
    if x >= img.width() || y >= img.height() { return; }
    let a = src[3] as f32 / 255.0;
    let dst = img.get_pixel(x, y).0;
    let out = [
        (src[0] as f32 * a + dst[0] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8,
        (src[1] as f32 * a + dst[1] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8,
        (src[2] as f32 * a + dst[2] as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u8,
        255,
    ];
    img.put_pixel(x, y, Rgba(out));
}

fn fill_round_rect(img: &mut RgbaImage, x0: f32, y0: f32, w: f32, h: f32, r: f32, color: [u8; 4]) {
    let min_x = x0.floor().max(0.0) as u32;
    let min_y = y0.floor().max(0.0) as u32;
    let max_x = (x0 + w).ceil().min(img.width() as f32) as u32;
    let max_y = (y0 + h).ceil().min(img.height() as f32) as u32;
    let cx = x0 + w * 0.5;
    let cy = y0 + h * 0.5;
    let hx = w * 0.5;
    let hy = h * 0.5;
    for y in min_y..max_y {
        for x in min_x..max_x {
            let px = (x as f32 + 0.5 - cx).abs() - hx + r;
            let py = (y as f32 + 0.5 - cy).abs() - hy + r;
            let dx = px.max(0.0);
            let dy = py.max(0.0);
            let dist = (dx * dx + dy * dy).sqrt() + px.max(py).min(0.0) - r;
            if dist <= 0.5 {
                let aa = (0.5 - dist).clamp(0.0, 1.0);
                let ca = ((color[3] as f32) * aa).round() as u8;
                blend_px(img, x, y, [color[0], color[1], color[2], ca]);
            }
        }
    }
}

struct RasterFontCtx {
    fs: FontSystem,
    sc: SwashCache,
    fam: String,
}

impl RasterFontCtx {
    fn new() -> Self {
        let mut fs = FontSystem::new();
        let mut fam = "sans-serif".to_string();
        for p in [r"C:\Windows\Fonts\msyh.ttc", r"C:\Windows\Fonts\msyhbd.ttc"] {
            if let Ok(b) = fs::read(p) {
                fs.db_mut().load_font_data(b);
                fam = "Microsoft YaHei".to_string();
            }
        }
        Self { fs, sc: SwashCache::new(), fam }
    }
}

fn draw_text_png(ctx: &mut RasterFontCtx, img: &mut RgbaImage, text: &str, x0: f32, y0: f32, max_w: f32, size: f32, bold: bool, color: [u8; 4]) {
    let RasterFontCtx { fs, sc, fam } = ctx;
    let fam_owned = fam.clone();
    let mut buf = Buffer::new(fs, Metrics::new(size, size * 1.25));
    buf.set_size(fs, Some(max_w), None);
    let attrs = Attrs::new()
        .family(Family::Name(&fam_owned))
        .weight(if bold { Weight::BOLD } else { Weight::NORMAL });
    buf.set_text(fs, text, attrs, Shaping::Advanced);
    buf.shape_until_scroll(fs, false);
    for run in buf.layout_runs() {
        for glyph in run.glyphs.iter() {
            let phys = glyph.physical((x0, y0 + run.line_y), 1.0);
            if let Some(image) = sc.get_image(fs, phys.cache_key) {
                let gx = phys.x + image.placement.left;
                let gy = phys.y - image.placement.top;
                let gw = image.placement.width as i32;
                let gh = image.placement.height as i32;
                for row in 0..gh {
                    for col in 0..gw {
                        let px = gx + col;
                        let py = gy + row;
                        if px < 0 || py < 0 { continue; }
                        let cov = image.data[(row * gw + col) as usize];
                        if cov == 0 { continue; }
                        let a = ((cov as u16 * color[3] as u16) / 255) as u8;
                        blend_px(img, px as u32, py as u32, [color[0], color[1], color[2], a]);
                    }
                }
            }
        }
    }
}

pub fn build_bento_share_card_image_opts(bd: Option<&DriveBreakdown>, ratio: &str, hide_top_names: bool) -> RgbaImage {
    let mut font_ctx = RasterFontCtx::new();
    let (w, h): (u32, u32) = match ratio {
        "16:9" => (1600, 900),
        "1:1" => (1080, 1080),
        "9:16" => (1080, 1920),
        _ => (1080, 1350),
    };
    let mut img = RgbaImage::new(w, h);

    // Ambient sky-lavender-mint gradient mesh background
    for y in 0..h {
        let fy = y as f32 / h as f32;
        for x in 0..w {
            let fx = x as f32 / w as f32;
            let d1 = ((fx - 0.14).powi(2) + (fy - 0.14).powi(2)).sqrt();
            let d2 = ((fx - 0.86).powi(2) + (fy - 0.20).powi(2)).sqrt();
            let d3 = ((fx - 0.72).powi(2) + (fy - 0.85).powi(2)).sqrt();
            let b1 = (1.0 - d1 * 1.4).max(0.0).powi(2);
            let b2 = (1.0 - d2 * 1.45).max(0.0).powi(2);
            let b3 = (1.0 - d3 * 1.4).max(0.0).powi(2);
            let r = (234.0 + (62.0 - 234.0) * b1 * 0.45 + (158.0 - 234.0) * b2 * 0.36 + (52.0 - 234.0) * b3 * 0.24).clamp(0.0, 255.0) as u8;
            let g = (241.0 + (158.0 - 241.0) * b1 * 0.45 + (118.0 - 241.0) * b2 * 0.36 + (208.0 - 241.0) * b3 * 0.24).clamp(0.0, 255.0) as u8;
            let b = (250.0 + (255.0 - 250.0) * b1 * 0.45 + (252.0 - 250.0) * b2 * 0.36 + (160.0 - 250.0) * b3 * 0.24).clamp(0.0, 255.0) as u8;
            img.put_pixel(x, y, Rgba([r, g, b, 255]));
        }
    }

    let cw = (w as f32) - 120.0;
    let ch = (h as f32) - 120.0;
    fill_round_rect(&mut img, 66.0, 72.0, cw, ch, 44.0, [20, 30, 60, 28]);
    fill_round_rect(&mut img, 60.0, 60.0, cw, ch, 44.0, [255, 255, 255, 224]);

    // Header badge + real Chinese typography
    fill_round_rect(&mut img, 112.0, 108.0, 72.0, 72.0, 20.0, [0, 122, 255, 255]);
    fill_round_rect(&mut img, 130.0, 126.0, 36.0, 36.0, 8.0, [255, 255, 255, 235]);
    draw_text_png(&mut font_ctx, &mut img, "TidyDrive · 磁盘空间健康战报", 204.0, 110.0, cw - 260.0, 34.0, true, [20, 24, 34, 255]);
    draw_text_png(&mut font_ctx, &mut img, "纯原生 Liquid Glass 引擎生成 · 已自动隐去用户名与敏感目录", 204.0, 152.0, cw - 260.0, 20.0, false, [84, 92, 108, 255]);

    // Redacted Bento drive tiles
    let drives = win_native::list_fixed_drives();
    let is_wide = ratio == "16:9";
    let cols: u32 = if is_wide { drives.len().clamp(1, 4) as u32 } else if ratio == "9:16" { 1 } else { 2 };
    let grid_w = cw - 104.0;
    let gap = 22.0;
    let tile_w = (grid_w - gap * (cols as f32 - 1.0)) / cols as f32;
    let tile_h = if is_wide { 196.0 } else if ratio == "9:16" { 216.0 } else if ratio == "1:1" { 172.0 } else { 210.0 };

    for (i, d) in drives.iter().take(4).enumerate() {
        let Some(s) = win_native::get_volume_stats(d) else { continue; };
        let col = (i as u32) % cols;
        let row = (i as u32) / cols;
        let tx = 112.0 + col as f32 * (tile_w + gap);
        let ty = 216.0 + row as f32 * (tile_h + gap);
        fill_round_rect(&mut img, tx, ty, tile_w, tile_h, 24.0, [242, 246, 252, 242]);
        let low = s.free_bytes <= 20 * 1024 * 1024 * 1024;
        let bar_col = if low { [255, 59, 48, 255] } else { [0, 122, 255, 255] };
        draw_text_png(&mut font_ctx, &mut img, &format!("{} 盘", s.drive.trim_end_matches(':')), tx + 24.0, ty + 22.0, 160.0, 28.0, true, [20, 24, 34, 255]);
        draw_text_png(
            &mut font_ctx,
            &mut img,
            if low { "空间偏紧" } else { "健康" },
            tx + tile_w - 130.0,
            ty + 26.0,
            106.0,
            19.0,
            true,
            if low { [218, 42, 34, 255] } else { [20, 148, 56, 255] },
        );
        draw_text_png(
            &mut font_ctx,
            &mut img,
            &format!("已用 {} / {} ({:.1}%)", engine::fmt_bytes(s.used_bytes), engine::fmt_bytes(s.total_bytes), s.used_pct),
            tx + 24.0,
            ty + 66.0,
            tile_w - 48.0,
            19.0,
            false,
            [68, 76, 92, 255],
        );
        draw_text_png(
            &mut font_ctx,
            &mut img,
            &format!("可用 {}", engine::fmt_bytes(s.free_bytes)),
            tx + 24.0,
            ty + 94.0,
            tile_w - 48.0,
            21.0,
            true,
            if low { [218, 42, 34, 255] } else { [0, 112, 240, 255] },
        );
        fill_round_rect(&mut img, tx + 24.0, ty + tile_h - 46.0, tile_w - 48.0, 18.0, 9.0, [218, 226, 238, 255]);
        let fw = ((tile_w - 48.0) * (s.used_pct as f32 / 100.0)).clamp(12.0, tile_w - 48.0);
        fill_round_rect(&mut img, tx + 24.0, ty + tile_h - 46.0, fw, 18.0, 9.0, bar_col);
    }

    // Bottom storage breakdown bar + legend
    let shown_rows = if ratio == "9:16" { drives.len().clamp(1, 4) as f32 } else { 2.0 };
    let bar_y = if is_wide { 446.0 } else if ratio == "9:16" { 216.0 + shown_rows * (tile_h + gap) + 18.0 } else if ratio == "1:1" { 622.0 } else { 704.0 };
    let bar_card_h = if is_wide { 276.0 } else if ratio == "9:16" { (h as f32 - 196.0 - bar_y).clamp(320.0, 520.0) } else { 328.0 };
    fill_round_rect(&mut img, 112.0, bar_y, grid_w, bar_card_h, 28.0, [242, 246, 252, 242]);
    let drv_lbl = if hide_top_names {
        "本机主系统卷（高度脱敏）".to_string()
    } else {
        bd.map(|b| format!("{}（已脱敏明细）", b.volume.drive)).unwrap_or_else(|| "C:".into())
    };
    draw_text_png(&mut font_ctx, &mut img, &format!("{drv_lbl} 占用分布"), 148.0, bar_y + 24.0, grid_w - 80.0, 26.0, true, [20, 24, 34, 255]);

    let track_w = grid_w - 72.0;
    fill_round_rect(&mut img, 148.0, bar_y + 74.0, track_w, 40.0, 14.0, [218, 226, 238, 255]);
    if let Some(b) = bd {
        let palette = [
            ("system_reserved", [100u8, 116, 139, 255]),
            ("apps_archives", [0, 122, 255, 255]),
            ("dev_ai", [175, 82, 222, 255]),
            ("media_video", [255, 159, 10, 255]),
            ("docs_office", [52, 199, 89, 255]),
            ("cache_temp", [255, 59, 48, 255]),
            ("other_used", [148, 158, 174, 255]),
        ];
        let mut sx = 148.0;
        for seg in &b.segments {
            if seg.id == "free" || seg.pct <= 0.2 { continue; }
            let sw = (track_w * seg.pct / 100.0).max(8.0).min(148.0 + track_w - sx);
            if sw <= 2.0 { continue; }
            let c = palette.iter().find(|(k, _)| *k == seg.id).map(|(_, c)| *c).unwrap_or([148, 158, 174, 255]);
            fill_round_rect(&mut img, sx, bar_y + 74.0, sw - 2.0, 40.0, 10.0, c);
            sx += sw;
        }
        let lcols = if is_wide { 4usize } else { 2usize };
        let lw = track_w / lcols as f32;
        for (i, seg) in b.segments.iter().enumerate() {
            let lx = 148.0 + (i % lcols) as f32 * lw;
            let ly = bar_y + 136.0 + (i / lcols) as f32 * 42.0;
            let dc = if seg.id == "free" {
                [196, 206, 222, 255]
            } else {
                palette.iter().find(|(k, _)| *k == seg.id).map(|(_, c)| *c).unwrap_or([148, 158, 174, 255])
            };
            fill_round_rect(&mut img, lx, ly + 6.0, 16.0, 16.0, 8.0, dc);
            draw_text_png(&mut font_ctx, &mut img, &format!("{} {}", seg.label, engine::fmt_bytes(seg.bytes)), lx + 26.0, ly, lw - 34.0, 20.0, false, [48, 56, 72, 255]);
        }
    }

    // Bottom privacy footer pill
    let fy = h as f32 - 148.0;
    fill_round_rect(&mut img, 112.0, fy, grid_w, 64.0, 20.0, [0, 122, 255, 22]);
    let ts_secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    draw_text_png(
        &mut font_ctx,
        &mut img,
        &format!("TidyDrive Pure-Rust v2.5 · 本地极速扫盘 · 零隐私上传 (ts:{ts_secs})"),
        142.0,
        fy + 19.0,
        grid_w - 60.0,
        20.0,
        true,
        [0, 102, 214, 255],
    );
    img
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn build_bento_share_card_image(bd: Option<&DriveBreakdown>, ratio: &str) -> RgbaImage {
    build_bento_share_card_image_opts(bd, ratio, false)
}

/// Generates a clean redacted Apple-Liquid-Glass Bento poster PNG (`3:4`, `16:9`, or `1:1`)
/// with real Microsoft YaHei Chinese typography & NO usernames/privacy paths!
pub fn export_bento_share_card_png_opts(bd: Option<&DriveBreakdown>, ratio: &str, hide_names: bool) -> Result<PathBuf, String> {
    let img = build_bento_share_card_image_opts(bd, ratio, hide_names);

    let profile = std::env::var("USERPROFILE").map_err(|_| "未找到 USERPROFILE".to_string())?;
    let desktop = PathBuf::from(&profile).join("Desktop");
    let target_dir = if desktop.is_dir() { desktop } else { PathBuf::from(profile) };
    let suffix = match ratio { "16:9" => "16x9", "1:1" => "1x1", "9:16" => "9x16", _ => "3x4" };
    let out = target_dir.join(format!("TidyDrive_Bento战报_脱敏版_{suffix}.png"));
    img.save(&out).map_err(|e| format!("保存战报 PNG 失败: {e}"))?;
    Ok(out)
}

pub fn build_bento_share_caption(bd: Option<&DriveBreakdown>) -> String {
    let drives: Vec<String> = win_native::list_fixed_drives()
        .into_iter()
        .filter_map(|d| win_native::get_volume_stats(&d))
        .map(|s| format!("{} 盘 {:.1}% 已用（剩 {}）", s.drive.trim_end_matches(':'), s.used_pct, engine::fmt_bytes(s.free_bytes)))
        .collect();
    let cats = if let Some(b) = bd {
        let top: Vec<String> = b.segments.iter().filter(|s| s.id != "free" && s.bytes > 0).take(4).map(|s| format!("{} {}", s.label, engine::fmt_bytes(s.bytes))).collect();
        format!("\n主盘主要分布：{}", top.join(" · "))
    } else {
        String::new()
    };
    format!(
        "用纯 Rust 原生版 TidyDrive 做了次全盘体检（单进程零依赖，路径已脱敏）：\n{}{cats}\n#C盘清理 #Windows电脑技巧 #TidyDrive",
        drives.join(" | ")
    )
}

#[derive(Debug, Clone)]
pub struct EngineToolItem {
    pub name: &'static str,
    pub builtin: bool,
    pub available: bool,
    pub status_label: &'static str,
    pub detail: String,
}

fn find_exe_on_path(exe_name: &str) -> Option<PathBuf> {
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let cand = dir.join(exe_name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

pub fn detect_tools_catalog(active_drive: &str, index_count: usize) -> Vec<EngineToolItem> {
    static CATALOG_CACHE: OnceLock<Mutex<Option<(Instant, String, usize, Vec<EngineToolItem>)>>> = OnceLock::new();
    let lock = CATALOG_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(g) = lock.lock() {
        if let Some((ts, ref drv, cnt, ref list)) = *g {
            if ts.elapsed().as_secs() < 60 && drv.eq_ignore_ascii_case(active_drive) && cnt == index_count {
                return list.clone();
            }
        }
    }
    let elevated = is_process_elevated();
    let usn = crate::ntfs_mft::query_usn_status(active_drive);
    let mut out = vec![
        EngineToolItem {
            name: "Win32 FindFirstFileExW 多线程引擎",
            builtin: true,
            available: true,
            status_label: "已内置 · 开箱即用",
            detail: "零外挂并行目录枚举与硬链物理防重校验".into(),
        },
        EngineToolItem {
            name: "NTFS $MFT / USN 卷宗内核直读",
            builtin: true,
            available: elevated || usn.active,
            status_label: if elevated { "已提权 · 全盘直读" } else { "标准模式 (可一键提权)" },
            detail: usn.note,
        },
        EngineToolItem {
            name: "本地持久化全盘文件索引 (TSV)",
            builtin: true,
            available: index_count > 0,
            status_label: if index_count > 0 { "已就绪 (<15ms)" } else { "待首次建索引" },
            detail: if index_count > 0 { format!("已索引 {index_count} 项，切页零等待") } else { "点击「建索引」一次即可全盘瞬搜".into() },
        },
    ];
    for (name, exe, desc) in [
        ("Everything CLI (es.exe)", "es.exe", "可选系统检索外挂（未装也不影响全盘快搜）"),
        ("Czkawka CLI", "czkawka_cli.exe", "可选重复文件校验引擎（未装自动用内置 SHA-256）"),
        ("WizTree", "WizTree64.exe", "可选第三方磁盘分析工具（未装使用内置 $MFT / Win32）"),
    ] {
        let mut found = find_exe_on_path(exe);
        if found.is_none() {
            if let Ok(exe_cur) = std::env::current_exe() {
                if let Some(d) = exe_cur.parent() {
                    let cand = d.join("tools").join(exe);
                    if cand.is_file() { found = Some(cand); }
                }
            }
        }
        if found.is_none() {
            if let Ok(prof) = std::env::var("USERPROFILE") {
                for sub in [r"scoop\shims", r"AppData\Local\Programs"] {
                    let cand = PathBuf::from(&prof).join(sub).join(exe);
                    if cand.is_file() { found = Some(cand); break; }
                }
            }
        }
        if found.is_none() {
            for pf in [r"C:\Program Files\WizTree", r"C:\Program Files\Everything", r"C:\Program Files (x86)\Everything"] {
                let cand = PathBuf::from(pf).join(exe);
                if cand.is_file() { found = Some(cand); break; }
            }
        }
        out.push(EngineToolItem {
            name,
            builtin: false,
            available: found.is_some(),
            status_label: if found.is_some() { "已检测到" } else { "可选未安装" },
            detail: found.map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| desc.into()),
        });
    }
    if let Ok(mut g) = lock.lock() {
        *g = Some((Instant::now(), active_drive.to_string(), index_count, out.clone()));
    }
    out
}

pub fn run_engine_self_benchmark(active_drive: &str) -> String {
    let t0 = Instant::now();
    let drvs = win_native::list_fixed_drives();
    let d_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let rb = win_native::query_recycle_bin(Some(active_drive));
    let r_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let t2 = Instant::now();
    let usn = crate::ntfs_mft::query_usn_status(active_drive);
    let m_ms = t2.elapsed().as_secs_f64() * 1000.0;

    let dpapi_ok = crate::ai_client::dpapi_protect(b"bench")
        .and_then(|c| crate::ai_client::dpapi_unprotect(&c))
        .map(|p| p == b"bench")
        .unwrap_or(false);

    let mft_mode = if is_process_elevated() { "已提权($MFT就绪)" } else if usn.active { "USN活跃(Win32多线程)" } else { "标准Win32多线程" };
    format!(
        "引擎体检完成：{d_ms:.2}ms 枚举 {} 块固定盘 · {r_ms:.2}ms 回收站查询({}) · {m_ms:.2}ms USN/MFT ({mft_mode}) · DPAPI 加密 {}",
        drvs.len(),
        rb.map(|q| format!("{} 项", q.items)).unwrap_or_else(|| "就绪".into()),
        if dpapi_ok { "正常" } else { "异常" }
    )
}

#[allow(dead_code)]
pub fn export_bento_share_card_png_ratio(bd: Option<&DriveBreakdown>, ratio: &str) -> Result<PathBuf, String> {
    export_bento_share_card_png_opts(bd, ratio, false)
}

#[allow(dead_code)]
pub fn export_bento_share_card_png(bd: Option<&DriveBreakdown>) -> Result<PathBuf, String> {
    export_bento_share_card_png_ratio(bd, "3:4")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevation_and_junction_health_run_safely() {
        let _elev = is_process_elevated();
        assert!(is_windows_compat_junction(r"C:\Users\Demo\PrintHood"));
        assert!(is_windows_compat_junction(r"C:\Users\Demo\Application Data"));
        assert!(!is_windows_compat_junction(r"C:\Users\Demo\Documents\WeChat Files"));
        let h = check_junction_health(&[r"C:\Windows".to_string(), r"C:\Users\Demo\PrintHood".to_string()]);
        assert!(h.is_empty());
    }

    #[test]
    fn quick_search_finds_matching_file_fast() {
        let base = std::env::temp_dir().join("tidydrive_qsearch_test");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        fs::write(base.join("demo_report.gguf"), b"1234").unwrap();
        fs::write(base.join("other.txt"), b"5678").unwrap();
        let (hits, ms) = quick_search_files(&base, ".gguf", 100);
        let _ = fs::remove_dir_all(&base);
        assert_eq!(hits.len(), 1);
        assert!(ms < 500.0);
    }

    #[test]
    fn hot_cold_presets_and_bento_png_render() {
        let _presets = scan_hot_cold_presets();
        let bd = engine::scan_drive_breakdown("C:");
        let img = build_bento_share_card_image(Some(&bd), "3:4");
        assert_eq!(img.dimensions(), (1080, 1350));
        let img_v = build_bento_share_card_image_opts(Some(&bd), "9:16", true);
        assert_eq!(img_v.dimensions(), (1080, 1920));
        assert!(run_engine_self_benchmark("C:").contains("引擎体检完成"));
        let out = std::env::temp_dir().join("tidydrive_bento_3x4_test.png");
        img.save(&out).unwrap();
        assert!(out.is_file());
        let _ = fs::remove_file(&out);
    }
}
