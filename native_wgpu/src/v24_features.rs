//! v2.4–v2.6 Pure-Rust Power Features:
//! 1. Store-only `.zip` Diagnostic Bundle (PowerToys-style, zero external zip crate)
//! 2. Interactive Squarified / Balanced Treemap layout solver
//! 3. Physical Drive Health & Hidden Windows Space Advisor (read-only + official commands)
//! 4. Safe Empty Folders & Broken `.lnk` Shortcuts hygiene scanner
//! 5. Scan-tree / Snapshot-diff CSV & JSON exporters

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{ai_client, engine, extras, native_cleanup, store, win_native};

fn ts_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn export_dir_or_desktop(prefer_desktop: bool) -> PathBuf {
    if prefer_desktop {
        if let Ok(prof) = std::env::var("USERPROFILE") {
            let desk = PathBuf::from(prof).join("Desktop");
            if desk.is_dir() {
                return desk;
            }
        }
    }
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join("TidyDrive").join("exports");
    let _ = fs::create_dir_all(&dir);
    dir
}

// ─── 1. Pure-Rust Store-Only PKZIP Writer (PowerToys-style Diag Bundle) ───

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            if (c & 1) != 0 {
                c = 0xEDB8_8320 ^ (c >> 1);
            } else {
                c >>= 1;
            }
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc = CRC32_TABLE[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

/// Builds a standards-compliant store-only (method 0) ZIP archive with zero extra crates.
pub fn build_store_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for (name, data) in entries {
        let nb = name.as_bytes();
        let crc = crc32(data);
        let len = data.len() as u32;
        let offset = out.len() as u32;

        // Local file header (30 bytes + name)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        out.extend_from_slice(&0u16.to_le_bytes()); // method = STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(nb);
        out.extend_from_slice(data);

        // Central directory header (46 bytes + name)
        cd.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes()); // version made by
        cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
        cd.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        cd.extend_from_slice(&0u16.to_le_bytes()); // method = STORE
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&crc.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&len.to_le_bytes());
        cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes()); // extra
        cd.extend_from_slice(&0u16.to_le_bytes()); // comment
        cd.extend_from_slice(&0u16.to_le_bytes()); // disk
        cd.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        cd.extend_from_slice(&0u32.to_le_bytes()); // external attr
        cd.extend_from_slice(&offset.to_le_bytes());
        cd.extend_from_slice(nb);
    }
    let cd_offset = out.len() as u32;
    let cd_size = cd.len() as u32;
    out.extend_from_slice(&cd);

    // End of central directory record (22 bytes)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[allow(clippy::too_many_arguments)]
pub fn export_diag_zip_bundle(
    version: &str,
    adapter_name: &str,
    startup_ms: f64,
    self_mem_mb: f64,
    is_elevated: bool,
    drives: &[(String, u64, u64)],
    arena_nodes: usize,
    cfg: &store::AppSettings,
) -> Result<PathBuf, String> {
    let ts = ts_now();
    let mut diag = Vec::new();
    diag.push(format!("TidyDrive Diagnostic Bundle v{version}"));
    diag.push(format!("timestamp_unix={ts}"));
    diag.push(format!("elevated={is_elevated}"));
    diag.push(format!("gpu_adapter={adapter_name}"));
    diag.push(format!("startup_ms={startup_ms:.1}"));
    diag.push(format!("self_mem_mb={self_mem_mb:.1}"));
    diag.push(format!("arena_nodes={arena_nodes}"));
    diag.push(format!("arch={}", std::env::consts::ARCH));
    diag.push("drives:".into());
    for (d, u, t) in drives {
        diag.push(format!("  {d} used={} total={}", engine::fmt_bytes(*u), engine::fmt_bytes(*t)));
    }
    let diag_bytes = diag.join("\r\n").into_bytes();

    let json_esc = |s: &str| {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out
    };
    let cfg_json = format!(
        "{{\n  \"theme\": \"{}\",\n  \"lang\": \"{}\",\n  \"default_drive\": \"{}\",\n  \"low_space_gb\": {},\n  \"large_min_mb\": {},\n  \"dup_min_mb\": {},\n  \"dry_run\": {},\n  \"low_space_alert\": {}\n}}\n",
        json_esc(&cfg.theme),
        json_esc(&cfg.lang),
        json_esc(&cfg.default_drive),
        cfg.low_space_gb,
        cfg.large_min_mb,
        cfg.dup_min_mb,
        cfg.dry_run,
        cfg.low_space_alert
    );

    let ledger = extras::load_ledger(40);
    let mut csv = String::from("\u{FEFF}timestamp_unix,operation,status,bytes,target,note\r\n");
    for le in ledger {
        let tgt = ai_client::redact_prompt_for_ai(&le.target, false);
        let note = ai_client::redact_prompt_for_ai(&le.note, false);
        csv.push_str(&format!(
            "{},{},{},{},{},{}\r\n",
            le.ts_secs,
            crate::tools::csv_cell_safe(&le.op),
            crate::tools::csv_cell_safe(&le.status),
            le.bytes,
            crate::tools::csv_cell_safe(&tgt),
            crate::tools::csv_cell_safe(&note)
        ));
    }

    let panic_txt = fs::read_to_string(std::env::temp_dir().join("tidydrive_glass_panic.log"))
        .or_else(|_| fs::read_to_string(std::env::temp_dir().join("tidydrive_glass_panic.log.old")))
        .map(|s| ai_client::redact_prompt_for_ai(&s, false))
        .unwrap_or_else(|_| "NONE".into());

    let files: Vec<(&str, &[u8])> = vec![
        ("diag.txt", &diag_bytes),
        ("settings_redacted.json", cfg_json.as_bytes()),
        ("ledger_redacted.csv", csv.as_bytes()),
        ("panic_redacted.log", panic_txt.as_bytes()),
    ];
    let zip_bytes = build_store_zip(&files);
    let out = export_dir_or_desktop(true).join(format!("TidyDrive_Diag_{ts}.zip"));
    fs::write(&out, &zip_bytes).map_err(|e| format!("写出诊断 ZIP 失败: {e}"))?;
    Ok(out)
}

// ─── 2. Balanced Binary Treemap Layout Solver (interactive drill/highlight) ───

#[derive(Debug, Clone)]
pub struct TreemapRect {
    pub idx: usize,
    pub rect: [f32; 4],
}

fn split_treemap(items: &[(usize, f64)], bounds: [f32; 4], out: &mut Vec<TreemapRect>) {
    if items.is_empty() || bounds[2] < 2.0 || bounds[3] < 2.0 {
        return;
    }
    if items.len() == 1 {
        out.push(TreemapRect { idx: items[0].0, rect: bounds });
        return;
    }
    let total: f64 = items.iter().map(|x| x.1.max(0.0)).sum();
    if total <= 0.0 {
        return;
    }
    let half = total * 0.5;
    let mut acc = 0.0;
    let mut mid = 1usize;
    for (i, &(_, v)) in items.iter().enumerate() {
        acc += v.max(0.0);
        if acc >= half && i + 1 < items.len() {
            mid = i + 1;
            break;
        }
    }
    let left_sum: f64 = items[..mid].iter().map(|x| x.1.max(0.0)).sum();
    let ratio = (left_sum / total).clamp(0.04, 0.96) as f32;
    let gap = 2.0_f32;
    if bounds[2] >= bounds[3] {
        let lw = (bounds[2] * ratio - gap * 0.5).max(1.0);
        let rx = bounds[0] + lw + gap;
        let rw = (bounds[0] + bounds[2] - rx).max(1.0);
        split_treemap(&items[..mid], [bounds[0], bounds[1], lw, bounds[3]], out);
        split_treemap(&items[mid..], [rx, bounds[1], rw, bounds[3]], out);
    } else {
        let lh = (bounds[3] * ratio - gap * 0.5).max(1.0);
        let ry = bounds[1] + lh + gap;
        let rh = (bounds[1] + bounds[3] - ry).max(1.0);
        split_treemap(&items[..mid], [bounds[0], bounds[1], bounds[2], lh], out);
        split_treemap(&items[mid..], [bounds[0], ry, bounds[2], rh], out);
    }
}

pub fn compute_treemap_rects(sizes: &[(usize, u64)], bounds: [f32; 4]) -> Vec<TreemapRect> {
    let mut work: Vec<(usize, f64)> = sizes
        .iter()
        .filter(|(_, s)| *s > 0)
        .map(|&(i, s)| (i, s as f64))
        .collect();
    work.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    work.truncate(28);
    let mut out = Vec::with_capacity(work.len());
    split_treemap(&work, bounds, &mut out);
    out
}

// ─── 3. Drive Health (Bus / SSD-HDD) & Hidden Windows Space Advisor ───

#[derive(Debug, Clone)]
pub struct DriveHealthMeta {
    pub drive: String,
    pub model: String,
    pub is_ssd: Option<bool>,
    pub bus_type: &'static str,
}

#[derive(Debug, Clone)]
pub struct HiddenSpaceRow {
    pub label_zh: &'static str,
    pub label_en: &'static str,
    pub path: String,
    pub bytes: u64,
    pub cmd: &'static str,
    pub note_zh: &'static str,
    pub note_en: &'static str,
}

#[repr(C)]
struct StoragePropertyQuery {
    property_id: u32,
    query_type: u32,
    additional_parameters: [u8; 1],
}

#[repr(C)]
struct DeviceSeekPenaltyDescriptor {
    version: u32,
    size: u32,
    incurs_seek_penalty: u8,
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
    fn DeviceIoControl(
        h_device: *mut core::ffi::c_void,
        dw_io_control_code: u32,
        lp_in_buffer: *const core::ffi::c_void,
        n_in_buffer_size: u32,
        lp_out_buffer: *mut core::ffi::c_void,
        n_out_buffer_size: u32,
        lp_bytes_returned: *mut u32,
        lp_overlapped: *mut core::ffi::c_void,
    ) -> i32;
    fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
}

fn probe_drive_ssd(drive: &str) -> DriveHealthMeta {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    let d = drive.trim().trim_end_matches('\\').to_uppercase();
    let dev_path = format!(r"\\.\{d}");
    let wide: Vec<u16> = OsStr::new(&dev_path).encode_wide().chain(std::iter::once(0)).collect();
    let invalid = -1isize as *mut core::ffi::c_void;
    let h = unsafe { CreateFileW(wide.as_ptr(), 0, 1 | 2, std::ptr::null(), 3, 0, std::ptr::null_mut()) };
    if h.is_null() || h == invalid {
        return DriveHealthMeta { drive: d, model: "本地磁盘".into(), is_ssd: None, bus_type: "Unknown" };
    }
    const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
    let mut is_ssd: Option<bool> = None;
    let mut returned = 0u32;
    // StorageDeviceSeekPenaltyProperty = 7
    let q_seek = StoragePropertyQuery { property_id: 7, query_type: 0, additional_parameters: [0] };
    let mut desc = DeviceSeekPenaltyDescriptor { version: 0, size: 0, incurs_seek_penalty: 0 };
    if unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&q_seek as *const _) as *const _,
            std::mem::size_of::<StoragePropertyQuery>() as u32,
            (&mut desc as *mut _) as *mut _,
            std::mem::size_of::<DeviceSeekPenaltyDescriptor>() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    } != 0
    {
        is_ssd = Some(desc.incurs_seek_penalty == 0);
    }

    // StorageDeviceProperty = 0 -> read bus type & product ID if returned
    let q_dev = StoragePropertyQuery { property_id: 0, query_type: 0, additional_parameters: [0] };
    let mut buf = [0u8; 512];
    let mut bus_type = "Local";
    let mut model = String::new();
    if unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&q_dev as *const _) as *const _,
            std::mem::size_of::<StoragePropertyQuery>() as u32,
            buf.as_mut_ptr() as *mut _,
            buf.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    } != 0 && returned >= 32
    {
        let prod_off = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]) as usize;
        if prod_off > 0 && prod_off < returned as usize {
            let slice = &buf[prod_off..returned as usize];
            let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
            model = String::from_utf8_lossy(&slice[..end]).trim().to_string();
        }
        let bus_raw = if returned >= 32 {
            u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]])
        } else {
            0
        };
        bus_type = match bus_raw {
            17 => "NVMe",
            11 => "SATA",
            7 => "USB",
            8 => "RAID",
            3 => "ATA",
            14 => "Virtual",
            15 => "FileVirtual",
            _ => "Local",
        };
    }
    unsafe { CloseHandle(h) };
    if model.is_empty() {
        model = if is_ssd == Some(true) { "SSD".into() } else if is_ssd == Some(false) { "HDD".into() } else { "本地磁盘".into() };
    }
    DriveHealthMeta { drive: d, model, is_ssd, bus_type }
}

pub fn query_drive_health_infos() -> Vec<DriveHealthMeta> {
    win_native::list_fixed_drives()
        .into_iter()
        .map(|d| probe_drive_ssd(&d))
        .collect()
}

pub fn scan_hidden_system_space() -> Vec<HiddenSpaceRow> {
    let mut rows = Vec::new();
    for drv in win_native::list_fixed_drives() {
        for (lbl_z, lbl_e, fname, cmd, nz, ne) in [
            ("休眠文件 (hiberfil.sys)", "Hibernation (hiberfil.sys)", "hiberfil.sys", "powercfg -h off", "不用休眠功能时，管理员运行命令可立刻释放整块内存大小空间", "If unused, running as Admin reclaims full RAM-sized space"),
            ("虚拟内存 (pagefile.sys)", "Paging File (pagefile.sys)", "pagefile.sys", "sysdm.cpl", "建议只在系统属性→高级→性能里改到 D 盘，勿手删", "Move via System Properties → Performance; never delete manually"),
            ("交换文件 (swapfile.sys)", "Swap File (swapfile.sys)", "swapfile.sys", "sysdm.cpl", "UWP/现代应用交换文件，由 Windows 自动管理", "Managed automatically by Windows for modern apps"),
        ] {
            let p = format!("{drv}\\{fname}");
            let pp = Path::new(&p);
            if let Ok(m) = fs::symlink_metadata(pp) {
                if m.len() > 0 {
                    rows.push(HiddenSpaceRow { label_zh: lbl_z, label_en: lbl_e, path: p, bytes: m.len(), cmd, note_zh: nz, note_en: ne });
                }
            }
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let wsl_p = PathBuf::from(&local).join(r"Docker\wsl");
        if wsl_p.is_dir() {
            let m = win_native::measure_dir_fast(&wsl_p, 8_000);
            if m.total_bytes > 0 {
                rows.push(HiddenSpaceRow {
                    label_zh: "Docker / WSL 虚拟盘",
                    label_en: "Docker / WSL VHDX",
                    path: wsl_p.to_string_lossy().into_owned(),
                    bytes: m.total_bytes,
                    cmd: "wsl --shutdown",
                    note_zh: "WSL 磁盘镜像只增不缩，退出后可压缩或迁往数据盘",
                    note_en: "VHDX grows monotonically; compact or migrate after shutdown",
                });
            }
        }
    }
    let winsxs = Path::new(r"C:\Windows\WinSxS");
    if winsxs.is_dir() {
        let m = win_native::measure_dir_fast(winsxs, 4_000);
        if m.total_bytes > 0 {
            rows.push(HiddenSpaceRow {
                label_zh: "系统组件库 (WinSxS 抽样)",
                label_en: "Windows Component Store",
                path: r"C:\Windows\WinSxS".into(),
                bytes: m.total_bytes,
                cmd: "Dism.exe /Online /Cleanup-Image /StartComponentCleanup",
                note_zh: "严禁手删；请复制官方 DISM 命令在管理员终端清理旧更新",
                note_en: "Never delete manually; copy official DISM command for Admin cleanup",
            });
        }
    }
    rows
}

// ─── 4. Safe Empty Folders & Broken `.lnk` Shortcuts Sweeper ───

#[derive(Debug, Clone)]
pub struct HygieneItem {
    pub kind: &'static str, // "empty_dir" | "broken_lnk"
    pub name: String,
    pub path: String,
    pub detail: String,
}

fn should_skip_hygiene_dir(p: &Path, skip_appdata: bool) -> bool {
    let low = engine::fold_path_ascii(&p.to_string_lossy());
    native_cleanup::is_reparse_point_attr(p)
        || native_cleanup::is_game_or_program_asset_blocked(p)
        || !native_cleanup::is_safe_to_recycle(p)
        || low.contains("\\.git\\")
        || low.contains("\\node_modules\\")
        || low.contains("\\.venv\\")
        || low.contains("\\target\\")
        || low.contains("\\templates\\")
        || low.contains("\\visual studio")
        || low.contains("\\windowspowershell")
        || low.contains("\\wpsdrive")
        || low.contains("\\自定义 office 模板")
        || low.contains("\\my music")
        || low.contains("\\my pictures")
        || low.contains("\\my videos")
        || low.contains("\\ebwebview\\")
        || low.contains("\\webview2\\")
        || low.ends_with("\\my games")
        || low.contains("\\my games\\")
        || low.ends_with("\\mods")
        || low.contains("\\mods\\")
        || low.ends_with("\\moduserdata")
        || low.contains("\\moduserdata\\")
        || low.ends_with("\\tencentmeeting")
        || low.contains("\\tencentmeeting\\")
        || low.ends_with("\\sunlogin files")
        || low.contains("\\sunlogin files\\")
        || (skip_appdata && low.contains("\\appdata\\"))
}

pub fn scan_empty_folders_safe(root: &Path, limit: usize) -> Vec<HygieneItem> {
    scan_empty_folders_impl(root, limit, true)
}

fn scan_empty_folders_impl(root: &Path, limit: usize, skip_appdata: bool) -> Vec<HygieneItem> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= limit || visited >= 12_000 || depth > 7 {
            break;
        }
        visited += 1;
        let Ok(rd) = fs::read_dir(&dir) else { continue; };
        let mut count = 0usize;
        for ent in rd.flatten() {
            count += 1;
            let cp = ent.path();
            if cp.is_dir() && !should_skip_hygiene_dir(&cp, skip_appdata) {
                stack.push((cp, depth + 1));
            }
        }
        if depth > 0 && count == 0 && !should_skip_hygiene_dir(&dir, skip_appdata) {
            out.push(HygieneItem {
                kind: "empty_dir",
                name: dir.file_name().and_then(|s| s.to_str()).unwrap_or("empty").to_string(),
                path: dir.to_string_lossy().into_owned(),
                detail: "空文件夹（无任何子文件）".into(),
            });
        }
    }
    out
}

/// Resolves a Windows `.lnk` target path via COM `IShellLinkW::GetPath` (supports Unicode/Chinese paths).
fn resolve_lnk_target_com(lnk_path: &Path) -> Option<String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct Guid { d1: u32, d2: u16, d3: u16, d4: [u8; 8] }
    #[repr(C)]
    struct ComObj { vtbl: *const *const core::ffi::c_void }
    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv: *mut core::ffi::c_void, coinit: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(clsid: *const Guid, unk: *mut core::ffi::c_void, ctx: u32, iid: *const Guid, ppv: *mut *mut core::ffi::c_void) -> i32;
    }
    const CLSID_SHELL_LINK: Guid = Guid { d1: 0x00021401, d2: 0x0000, d3: 0x0000, d4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46] };
    const IID_ISHELL_LINK_W: Guid = Guid { d1: 0x000214F9, d2: 0x0000, d3: 0x0000, d4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46] };
    const IID_IPERSIST_FILE: Guid = Guid { d1: 0x0000010B, d2: 0x0000, d3: 0x0000, d4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46] };
    const SLGP_RAWPATH: u32 = 4;

    let wide: Vec<u16> = OsStr::new(lnk_path).encode_wide().chain(std::iter::once(0)).collect();
    unsafe {
        let init_hr = CoInitializeEx(std::ptr::null_mut(), 0x2);
        let mut p_sl: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(&CLSID_SHELL_LINK, std::ptr::null_mut(), 1, &IID_ISHELL_LINK_W, &mut p_sl);
        let mut out = None;
        if hr >= 0 && !p_sl.is_null() {
            let vt = (*(p_sl as *mut ComObj)).vtbl;
            let qi: unsafe extern "system" fn(*mut core::ffi::c_void, *const Guid, *mut *mut core::ffi::c_void) -> i32 = std::mem::transmute(*vt.add(0));
            let release_sl: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 = std::mem::transmute(*vt.add(2));
            let get_path: unsafe extern "system" fn(*mut core::ffi::c_void, *mut u16, i32, *mut core::ffi::c_void, u32) -> i32 = std::mem::transmute(*vt.add(3));
            let mut p_pf: *mut core::ffi::c_void = std::ptr::null_mut();
            if qi(p_sl, &IID_IPERSIST_FILE, &mut p_pf) >= 0 && !p_pf.is_null() {
                let pf_vt = (*(p_pf as *mut ComObj)).vtbl;
                let pf_rel: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 = std::mem::transmute(*pf_vt.add(2));
                let pf_load: unsafe extern "system" fn(*mut core::ffi::c_void, *const u16, u32) -> i32 = std::mem::transmute(*pf_vt.add(5));
                if pf_load(p_pf, wide.as_ptr(), 0) >= 0 {
                    let mut buf = [0u16; 1024];
                    if get_path(p_sl, buf.as_mut_ptr(), buf.len() as i32, std::ptr::null_mut(), SLGP_RAWPATH) >= 0 {
                        let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
                        let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
                        if !s.is_empty() && !s.contains('%') {
                            out = Some(s);
                        }
                    }
                }
                pf_rel(p_pf);
            }
            release_sl(p_sl);
        }
        if init_hr == 0 || init_hr == 1 { CoUninitialize(); }
        out
    }
}

/// Extracts an ASCII drive target like `C:\...\foo.exe` from a Windows `.lnk` binary if present.
fn extract_lnk_drive_target(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 80 || u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) != 0x4C {
        return None;
    }
    let mut i = 76usize;
    while i + 5 < bytes.len() {
        let b0 = bytes[i];
        if b0.is_ascii_alphabetic() && bytes[i + 1] == b':' && bytes[i + 2] == b'\\' {
            let mut end = i + 3;
            while end < bytes.len() && bytes[end] >= 0x20 && bytes[end] < 0x7F {
                end += 1;
            }
            let cand = String::from_utf8_lossy(&bytes[i..end]).to_string();
            if cand.len() >= 6 && (cand.contains('.') || cand.ends_with('\\')) {
                return Some(cand);
            }
        }
        i += 1;
    }
    None
}

pub fn is_shortcut_target_genuinely_broken(target: &str) -> bool {
    if target.len() < 6 || !target.as_bytes()[0].is_ascii_alphabetic() || target.as_bytes()[1] != b':' {
        return false;
    }
    let drv_root = format!("{}\\", &target[..2]);
    // Unmounted USB / external / mapped network drive: never false-positive as broken!
    if !Path::new(&drv_root).exists() {
        return false;
    }
    !Path::new(target).exists()
}

pub fn scan_broken_shortcuts_safe(root: &Path, limit: usize) -> Vec<HygieneItem> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(root) else { return out; };
    for ent in rd.flatten() {
        if out.len() >= limit { break; }
        let p = ent.path();
        if !p.is_file() || native_cleanup::is_reparse_point_attr(&p) { continue; }
        if !p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
            continue;
        }
        let target = resolve_lnk_target_com(&p)
            .or_else(|| fs::read(&p).ok().and_then(|bytes| extract_lnk_drive_target(&bytes)));
        if let Some(target) = target {
            if is_shortcut_target_genuinely_broken(&target) && native_cleanup::is_safe_to_recycle(&p) {
                out.push(HygieneItem {
                    kind: "broken_lnk",
                    name: p.file_name().and_then(|s| s.to_str()).unwrap_or("shortcut.lnk").to_string(),
                    path: p.to_string_lossy().into_owned(),
                    detail: format!("目标不存在：{target}"),
                });
            }
        }
    }
    out
}

// ─── 5. Scan-Tree CSV / JSON Export ───

pub fn export_breakdown_csv(path: &str, items: &[engine::BreakdownItem]) -> Result<PathBuf, String> {
    let out = export_dir_or_desktop(false).join(format!("tidydrive_scan_{}.csv", ts_now()));
    let mut buf = String::from("\u{FEFF}root,name,path,is_dir,size_bytes,file_count,category\r\n");
    for it in items {
        buf.push_str(&format!(
            "{},{},{},{},{},{},{}\r\n",
            crate::tools::csv_cell_safe(path),
            crate::tools::csv_cell_safe(&it.name),
            crate::tools::csv_cell_safe(&it.path),
            it.is_dir,
            it.size_bytes,
            it.file_count,
            crate::tools::csv_cell_safe(engine::category_display(it.category))
        ));
    }
    crate::atomic_io::write_text_atomic(&out, &buf).map_err(|e| format!("导出扫描 CSV 失败: {e}"))?;
    Ok(out)
}

pub fn export_breakdown_json(path: &str, items: &[engine::BreakdownItem]) -> Result<PathBuf, String> {
    let out = export_dir_or_desktop(false).join(format!("tidydrive_scan_{}.json", ts_now()));
    let esc = |s: &str| {
        let mut o = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '\\' => o.push_str("\\\\"),
                '"' => o.push_str("\\\""),
                '\n' => o.push_str("\\n"),
                '\r' => o.push_str("\\r"),
                '\t' => o.push_str("\\t"),
                c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
                c => o.push(c),
            }
        }
        o
    };
    let mut rows = Vec::with_capacity(items.len());
    for it in items {
        rows.push(format!(
            "  {{\"name\":\"{}\",\"path\":\"{}\",\"is_dir\":{},\"size_bytes\":{},\"file_count\":{},\"category\":\"{}\"}}",
            esc(&it.name), esc(&it.path), it.is_dir, it.size_bytes, it.file_count, esc(engine::category_display(it.category))
        ));
    }
    let json = format!("{{\n\"root\":\"{}\",\n\"items\":[\n{}\n]\n}}\n", esc(path), rows.join(",\n"));
    crate::atomic_io::write_text_atomic(&out, &json).map_err(|e| format!("导出扫描 JSON 失败: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_zip_has_valid_pk_headers_and_crc() {
        let z = build_store_zip(&[("a.txt", b"hello"), ("b.log", b"world123")]);
        assert_eq!(&z[0..4], &[0x50, 0x4B, 0x03, 0x04]);
        let eocd = z.len() - 22;
        assert_eq!(&z[eocd..eocd + 4], &[0x50, 0x4B, 0x05, 0x06]);
        assert_eq!(u16::from_le_bytes([z[eocd + 10], z[eocd + 11]]), 2);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn treemap_rects_stay_in_bounds_and_non_empty() {
        let rects = compute_treemap_rects(&[(0, 500), (1, 300), (2, 150), (3, 50), (4, 0)], [10.0, 20.0, 400.0, 200.0]);
        assert_eq!(rects.len(), 4);
        for tr in rects {
            assert!(tr.rect[0] >= 9.5 && tr.rect[1] >= 19.5);
            assert!(tr.rect[0] + tr.rect[2] <= 410.5 && tr.rect[1] + tr.rect[3] <= 220.5);
            assert!(tr.rect[2] > 0.0 && tr.rect[3] > 0.0);
        }
    }

    #[test]
    fn empty_folder_and_scan_exports_work() {
        let base = std::env::temp_dir().join(format!("tidydrive_hygiene_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("empty_one")).unwrap();
        fs::create_dir_all(base.join("non_empty")).unwrap();
        fs::write(base.join("non_empty").join("f.txt"), b"x").unwrap();
        let blocked_in_appdata = scan_empty_folders_safe(&base, 20);
        assert!(blocked_in_appdata.is_empty(), "production must always protect AppData");
        let found = scan_empty_folders_impl(&base, 20, false);
        assert!(found.iter().any(|h| h.name == "empty_one"));
        assert!(!found.iter().any(|h| h.name == "non_empty"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn broken_lnk_skips_unmounted_drive_letter() {
        assert!(!is_shortcut_target_genuinely_broken(r"Q:\MissingUSB\Tool.exe"));
        assert!(!is_shortcut_target_genuinely_broken(r"C:\"));
    }

    #[test]
    fn hygiene_skips_game_mods_and_meeting_default_dirs() {
        assert!(should_skip_hygiene_dir(Path::new(r"C:\Users\Demo\Documents\My Games\Sid Meier's Civilization VI\Mods"), false));
        assert!(should_skip_hygiene_dir(Path::new(r"C:\Users\Demo\Documents\My Games\Civ\ModUserData"), false));
        assert!(should_skip_hygiene_dir(Path::new(r"C:\Users\Demo\Documents\TencentMeeting"), false));
        assert!(should_skip_hygiene_dir(Path::new(r"C:\Users\Demo\Documents\Sunlogin Files"), false));
        assert!(!should_skip_hygiene_dir(Path::new(r"C:\Users\Demo\Documents\RandomEmptyDir"), false));
    }
}
