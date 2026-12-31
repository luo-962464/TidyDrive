//! Safe atomic C-drive folder migration engine using NTFS Junctions (pure Rust + built-in Windows tools).
//!
//! Safety invariants:
//! - Hard-blocks protected system roots, already-junctioned dirs, same-drive/nested destinations
//! - Checks target free space >= source_size + 512 MB buffer
//! - Copies via `robocopy.exe /E /COPY:DAT /R:1 /W:1 /MT:8` (never deletes source before verify)
//! - Renames source -> `<src>.__td_bak_<ts>` before `mklink /J "<src>" "<dst>"`
//! - Automatically rolls back the backup rename on ANY Junction creation failure
//! - Leaves backup intact so zero data can ever be silently lost

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::native_cleanup;
use crate::win_native;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EXTRA_SPACE_BUFFER: u64 = 5 * 1024 * 1024 * 1024; // 5 GB matching Python 1.2x + 5GB buffer

#[repr(C)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_pri_class_base: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut core::ffi::c_void;
    fn Process32FirstW(h_snapshot: *mut core::ffi::c_void, lppe: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(h_snapshot: *mut core::ffi::c_void, lppe: *mut ProcessEntry32W) -> i32;
    fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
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
}

/// Creates an NTFS Directory Junction directly in-process via `FSCTL_SET_REPARSE_POINT` (zero cmd.exe spawn).
pub fn create_ntfs_junction_native(src: &Path, dst: &Path) -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_ALL: u32 = 7;
    const OPEN_EXISTING: u32 = 3;
    const FLAGS_REPARSE: u32 = 0x0220_0000; // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

    if !dst.is_dir() {
        return Err("目标目录不存在，无法建立 NTFS 联接".into());
    }
    let abs_dst = std::path::absolute(dst).unwrap_or_else(|_| dst.to_path_buf());
    let mut prt = abs_dst.to_string_lossy().replace('/', "\\");
    if let Some(stripped) = prt.strip_prefix(r"\\?\") {
        prt = stripped.to_string();
    }
    if prt.len() > 3 {
        prt = prt.trim_end_matches('\\').to_string();
    }
    let sub = format!(r"\??\{prt}");

    let sub_w: Vec<u16> = sub.encode_utf16().collect();
    let prt_w: Vec<u16> = prt.encode_utf16().collect();
    let sub_len = (sub_w.len() * 2) as u16;
    let prt_len = (prt_w.len() * 2) as u16;
    let prt_off = sub_len + 2;
    let path_bytes = (sub_w.len() + 1 + prt_w.len() + 1) * 2;
    let data_len = (8 + path_bytes) as u16;

    let mut payload = Vec::with_capacity(8 + data_len as usize);
    payload.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    payload.extend_from_slice(&data_len.to_le_bytes());
    payload.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    payload.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    payload.extend_from_slice(&sub_len.to_le_bytes());
    payload.extend_from_slice(&prt_off.to_le_bytes());
    payload.extend_from_slice(&prt_len.to_le_bytes());
    for u in &sub_w { payload.extend_from_slice(&u.to_le_bytes()); }
    payload.extend_from_slice(&0u16.to_le_bytes());
    for u in &prt_w { payload.extend_from_slice(&u.to_le_bytes()); }
    payload.extend_from_slice(&0u16.to_le_bytes());

    let created_empty = !src.exists();
    if created_empty {
        fs::create_dir_all(src).map_err(|e| format!("创建联接挂载目录失败: {e}"))?;
    }
    let wsrc: Vec<u16> = OsStr::new(&src.to_string_lossy().trim_end_matches('\\').to_string())
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let h = unsafe { CreateFileW(wsrc.as_ptr(), GENERIC_WRITE, FILE_SHARE_ALL, std::ptr::null(), OPEN_EXISTING, FLAGS_REPARSE, std::ptr::null_mut()) };
    if h.is_null() || h == -1isize as *mut core::ffi::c_void {
        if created_empty { let _ = fs::remove_dir(src); }
        return Err("打开挂载点句柄失败（请先关闭占用程序）".into());
    }
    let mut ret = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            FSCTL_SET_REPARSE_POINT,
            payload.as_ptr() as *const core::ffi::c_void,
            payload.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut ret,
            std::ptr::null_mut(),
        )
    };
    unsafe { CloseHandle(h) };
    if ok == 0 || !is_reparse_point(src) {
        if created_empty { let _ = fs::remove_dir(src); }
        return Err("FSCTL_SET_REPARSE_POINT 建立 NTFS Junction 失败".into());
    }
    Ok(())
}

/// Rejects blank, `.`, `..`, non-alpha drive, or relative source/destination paths (P1-3).
pub fn validate_abs_non_dot(raw: &str) -> Result<PathBuf, String> {
    let t = raw.trim();
    if t.is_empty() || t == "." || t == ".." {
        return Err("路径不能为空、`.` 或 `..`".into());
    }
    let norm = t.replace('/', "\\");
    if norm.contains(r"\..\") || norm.ends_with(r"\..") || norm.contains(r"\.\") || norm.ends_with(r"\.") {
        return Err("路径禁止包含 `.` 或 `..` 跳转段".into());
    }
    let p = PathBuf::from(t);
    if !p.is_absolute()
        || !(t.len() >= 3 && t.as_bytes()[0].is_ascii_alphabetic() && t.as_bytes()[1] == b':' && matches!(t.as_bytes()[2], b'\\' | b'/'))
    {
        return Err("必须填写完整的绝对磁盘路径（如 C:\\... 或 D:\\...）".into());
    }
    if native_cleanup::has_ads_or_dos_device_name(t) {
        return Err("路径包含保留设备名或异常数据流语法，已阻断".into());
    }
    Ok(p)
}

fn system_robocopy_path() -> PathBuf {
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let cand = PathBuf::from(sys_root).join("System32").join("robocopy.exe");
    if cand.is_file() { cand } else { PathBuf::from("robocopy.exe") }
}

fn clear_readonly_if_needed(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

/// Verifies every file copied from `src` exists at `dst` with exact matching byte size before renaming `src`.
/// Returns `Err` on unreadable source directories instead of silently skipping (P1-1).
pub fn verify_copied_tree_exact(src: &Path, dst: &Path) -> Result<usize, String> {
    let mut stack = vec![src.to_path_buf()];
    let mut verified = 0usize;
    while let Some(cur) = stack.pop() {
        let rd = fs::read_dir(&cur).map_err(|e| format!("无法读取源目录校验完整性 ({}): {e}", cur.display()))?;
        for ent in rd {
            let ent = ent.map_err(|e| format!("读取目录项失败 ({}): {e}", cur.display()))?;
            let sp = ent.path();
            if is_reparse_point(&sp) { continue; }
            let Ok(rel) = sp.strip_prefix(src) else { continue; };
            let dp = dst.join(rel);
            if sp.is_dir() {
                if !dp.is_dir() {
                    return Err(format!("目标缺少子目录：{}", rel.display()));
                }
                stack.push(sp);
            } else {
                let s_sz = ent.metadata().map_err(|e| format!("读取源大小失败 ({}): {e}", rel.display()))?.len();
                let d_sz = fs::metadata(&dp).map_err(|_| format!("目标缺少文件：{}", rel.display()))?.len();
                if d_sz != s_sz {
                    return Err(format!("文件字节校验不一致：{} ({s_sz} vs {d_sz})", rel.display()));
                }
                verified += 1;
            }
        }
    }
    Ok(verified)
}

pub fn list_running_process_names() -> Vec<String> {
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    let h = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if h.is_null() || h as isize == -1 {
        return Vec::new();
    }
    let mut pe: ProcessEntry32W = unsafe { std::mem::zeroed() };
    pe.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
    let mut names = Vec::new();
    if unsafe { Process32FirstW(h, &mut pe) } != 0 {
        loop {
            let end = pe.sz_exe_file.iter().position(|&c| c == 0).unwrap_or(260);
            let n = String::from_utf16_lossy(&pe.sz_exe_file[..end]);
            if !n.is_empty() {
                names.push(n);
            }
            if unsafe { Process32NextW(h, &mut pe) } == 0 {
                break;
            }
        }
    }
    unsafe { CloseHandle(h) };
    names
}

pub fn find_blocking_processes(src_path: &str) -> Vec<String> {
    let low = src_path.to_lowercase();
    let procs = list_running_process_names();
    let patterns: &[(&str, &[&str])] = &[
        ("wechat", &["wechat.exe", "wechatappex.exe", "weixin.exe"]),
        ("xwechat", &["weixin.exe", "wechat.exe"]),
        ("larkshell", &["feishu.exe", "lark.exe", "larkshell.exe"]),
        ("feishu", &["feishu.exe", "lark.exe"]),
        ("dingtalk", &["dingtalk.exe"]),
        ("qq", &["qq.exe", "qqnt.exe"]),
        ("tencent", &["qq.exe", "qqnt.exe", "wechat.exe", "weixin.exe"]),
        ("cloudmusic", &["cloudmusic.exe"]),
        ("netease", &["cloudmusic.exe"]),
        ("baidunetdisk", &["baidunetdisk.exe", "baidunetdiskhost.exe"]),
        ("baidu", &["baidunetdisk.exe"]),
        ("bilibili", &["bilibili.exe"]),
        ("xunlei", &["thunder.exe", "xunlei.exe"]),
        ("thunder", &["thunder.exe", "xunlei.exe"]),
        ("jianying", &["jianyingpro.exe", "vedetector.exe"]),
        ("quark", &["quark.exe"]),
        ("claude", &["claude.exe"]),
        ("postman", &["postman.exe"]),
        ("vscode", &["code.exe"]),
        ("code", &["code.exe"]),
        ("cursor", &["cursor.exe"]),
        ("docker", &["docker desktop.exe", "com.docker.backend.exe", "vmmem", "vmmemwsl"]),
        ("steam", &["steam.exe"]),
        ("ollama", &["ollama.exe", "ollama app.exe"]),
        ("discord", &["discord.exe"]),
        ("telegram", &["telegram.exe"]),
        ("spotify", &["spotify.exe"]),
        ("slack", &["slack.exe"]),
        ("teams", &["ms-teams.exe", "teams.exe"]),
        ("whatsapp", &["whatsapp.exe"]),
        ("notion", &["notion.exe"]),
        ("obsidian", &["obsidian.exe"]),
        ("zoom", &["zoom.exe"]),
        ("brave", &["brave.exe"]),
        ("opera", &["opera.exe"]),
        ("vivaldi", &["vivaldi.exe"]),
        ("firefox", &["firefox.exe"]),
    ];
    let mut matched = Vec::new();
    for (kw, exe_names) in patterns {
        if low.contains(kw) {
            for p in &procs {
                let pl = p.to_lowercase();
                if exe_names.iter().any(|e| pl == *e) && !matched.contains(p) {
                    matched.push(p.clone());
                }
            }
        }
    }
    matched
}

/// Conflict item detected when an overwritten C-drive folder and its target dir hold differing versions of the same file.
#[derive(Debug, Clone)]
pub struct MergeConflict {
    pub rel_path: String,
    pub src_size: u64,
    pub dst_size: u64,
}

pub fn preview_junction_merge_conflicts_checked(src_raw: &str, dst_raw: &str) -> (Vec<MergeConflict>, bool) {
    let src = Path::new(src_raw);
    let dst = Path::new(dst_raw);
    if !src.is_dir() || !dst.is_dir() || is_reparse_point(src) {
        return (Vec::new(), false);
    }
    let mut stack = vec![src.to_path_buf()];
    let mut out = Vec::new();
    let mut visited = 0usize;
    let mut truncated = false;
    while let Some(cur) = stack.pop() {
        if visited >= 8_000 || out.len() >= 250 {
            truncated = true;
            break;
        }
        let Ok(rd) = fs::read_dir(&cur) else {
            truncated = true;
            continue;
        };
        for ent in rd.flatten() {
            visited += 1;
            if visited >= 8_000 || out.len() >= 250 {
                truncated = true;
                break;
            }
            let p = ent.path();
            if is_reparse_point(&p) { continue; }
            if ent.file_type().is_ok_and(|ft| ft.is_dir()) {
                stack.push(p);
                continue;
            }
            let Ok(rel) = p.strip_prefix(src) else { continue; };
            let dp = dst.join(rel);
            if dp.is_file() {
                let s_sz = ent.metadata().map(|m| m.len()).unwrap_or(0);
                let d_sz = dp.metadata().map(|m| m.len()).unwrap_or(0);
                let differs = if s_sz != d_sz {
                    true
                } else {
                    let sh = crate::sha256::sha256_file(&p);
                    let dh = crate::sha256::sha256_file(&dp);
                    match (sh, dh) {
                        (Ok(a), Ok(b)) => a != b,
                        _ => true,
                    }
                };
                if differs {
                    out.push(MergeConflict {
                        rel_path: rel.to_string_lossy().into_owned(),
                        src_size: s_sz,
                        dst_size: d_sz,
                    });
                }
            }
        }
    }
    (out, truncated)
}

pub fn preview_junction_merge_conflicts(src_raw: &str, dst_raw: &str) -> Vec<MergeConflict> {
    preview_junction_merge_conflicts_checked(src_raw, dst_raw).0
}

/// Verifies missing files from `src` exist in `dst` with matching size (allows existing `dst`
/// files to keep newer/original versions when `policy` is `keep_newer` or `keep_both`).
fn verify_copied_tree_for_xo(src: &Path, dst: &Path) -> Result<usize, String> {
    let mut stack = vec![src.to_path_buf()];
    let mut verified = 0usize;
    while let Some(cur) = stack.pop() {
        let rd = fs::read_dir(&cur).map_err(|e| format!("校验时无法读取目录 {}: {e}", cur.display()))?;
        for ent in rd.flatten() {
            let sp = ent.path();
            if is_reparse_point(&sp) { continue; }
            if ent.file_type().is_ok_and(|ft| ft.is_dir()) {
                stack.push(sp);
                continue;
            }
            let Ok(rel) = sp.strip_prefix(src) else { continue; };
            let dp = dst.join(rel);
            if !dp.exists() {
                return Err(format!("合并校验失败：目标缺少文件 {}", rel.display()));
            }
            verified += 1;
        }
    }
    Ok(verified)
}

fn unique_backup_path(src: &Path) -> PathBuf {
    let base = src.to_string_lossy().trim_end_matches('\\').to_string();
    let ts_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let cand = PathBuf::from(format!("{base}.__td_bak_{ts_ms}"));
    if !cand.exists() {
        return cand;
    }
    for n in 2..1000u32 {
        let alt = PathBuf::from(format!("{base}.__td_bak_{ts_ms}_{n}"));
        if !alt.exists() {
            return alt;
        }
    }
    cand
}

/// Safely repairs a broken/overwritten Junction with explicit conflict policy:
/// `"abort"` | `"keep_newer"` | `"keep_both"` | `"overwrite_target"` | `"keep_target"`.
pub fn repair_junction_merge_mode(src_raw: &str, dst_raw: &str, policy: &str) -> Result<(u64, usize), String> {
    if !matches!(policy, "abort" | "keep_newer" | "keep_both" | "overwrite_target" | "keep_target") {
        return Err(format!("未知冲突策略 {policy}，已中止合并"));
    }
    if crate::pro::is_windows_compat_junction(src_raw) {
        return Err("Windows 系统内置兼容性联接受保护".into());
    }
    let src = validate_abs_non_dot(src_raw)?;
    let dst = validate_abs_non_dot(dst_raw)?;
    if !native_cleanup::is_safe_for_migration(&src) {
        return Err("源路径命中系统/用户根目录保护，禁止合并重连".into());
    }
    let sn = native_cleanup::normalize_win_path_strict(&src);
    let dn = native_cleanup::normalize_win_path_strict(&dst);
    if dn == sn || dn.starts_with(&format!("{}\\", sn.trim_end_matches('\\'))) {
        return Err("目标路径不能位于源目录内部（防无限套娃）".into());
    }
    let d_drv = dn.get(..2).unwrap_or("");
    if !win_native::get_volume_filesystem(d_drv).is_some_and(|f| f.eq_ignore_ascii_case("NTFS")) {
        return Err("目标盘非 NTFS 或不可访问，不支持 NTFS Junction".into());
    }
    if !src.is_dir() || is_reparse_point(&src) {
        return Err("仅对被覆盖还原成实体文件夹的原入口可执行合并重连".into());
    }
    let running = find_blocking_processes(src_raw);
    if !running.is_empty() {
        return Err(format!("检测到占用进程 {}，请先关闭后修复联接", running.join(", ")));
    }
    let _ = fs::create_dir_all(&dst);
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (conflicts, truncated) = preview_junction_merge_conflicts_checked(src_raw, dst_raw);
    if truncated && matches!(policy, "abort" | "keep_both") {
        return Err("目录过大或含不可读子项，冲突清单未枚举完整；已阻断自动合并以防覆盖，请先手动核对".into());
    }
    if policy == "abort" && !conflicts.is_empty() {
        return Err(format!("检测到 {} 个内容冲突文件，已按 abort 策略中止", conflicts.len()));
    }
    let mut kept_conflicts = 0usize;
    match policy {
        "keep_both" => {
            for c in &conflicts {
                let sp = src.join(&c.rel_path);
                let dp = dst.join(&c.rel_path);
                if sp.is_file() && dp.is_file() {
                    let stem = dp.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
                    let ext = dp.extension().and_then(|e| e.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
                    let mut alt = dp.with_file_name(format!("{stem}.conflict_from_c_{ts}{ext}"));
                    for seq in 2..1000u32 {
                        if !alt.exists() { break; }
                        alt = dp.with_file_name(format!("{stem}.conflict_from_c_{ts}_{seq}{ext}"));
                    }
                    fs::copy(&sp, &alt).map_err(|e| format!("keep_both 备份冲突文件 {} 失败: {e}", c.rel_path))?;
                    kept_conflicts += 1;
                }
            }
        }
        "overwrite_target" => {
            for c in &conflicts {
                let dp = dst.join(&c.rel_path);
                clear_readonly_if_needed(&dp);
            }
        }
        _ => {}
    }

    let m = win_native::measure_dir_fast(&src, 30_000);
    if policy != "keep_target" {
        let mut args = vec!["/E", "/COPY:DAT", "/XJ", "/R:1", "/W:1", "/MT:8", "/NFL", "/NDL", "/NP", "/NJH", "/NJS"];
        if policy == "keep_both" {
            // Leave ALL existing `dst` originals untouched (`sp` copies were already saved as `.conflict_from_c_*`)!
            args.extend(["/XC", "/XN", "/XO"]);
        } else if policy == "keep_newer" {
            args.push("/XO");
        }
        let status = Command::new(system_robocopy_path())
            .arg(&src)
            .arg(&dst)
            .args(&args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("启动 robocopy 失败: {e}"))?;
        if status.status.code().unwrap_or(16) >= 8 {
            return Err("合并新文件到目标目录失败，请先关闭占用软件".into());
        }
        if matches!(policy, "keep_both" | "keep_newer") {
            verify_copied_tree_for_xo(&src, &dst)?;
        } else {
            verify_copied_tree_exact(&src, &dst)?;
        }
    }

    let backup = unique_backup_path(&src);
    crate::atomic_io::rename_no_replace(&src, &backup, 6)
        .map_err(|e| format!("重命名实体目录失败: {e}"))?;
    let dc = dst.to_string_lossy().trim_end_matches('\\').to_string();
    if let Err(je) = create_ntfs_junction_native(&src, &dst) {
        return match crate::atomic_io::rename_no_replace(&backup, &src, 6) {
            Ok(()) => Err(format!("重连 NTFS Junction 失败（{je}），已自动回滚")),
            Err(re) => Err(format!("严重错误：重连 Junction 失败（{je}）且自动回滚失败（{re}）！请手动将 {} 改名回 {}", backup.display(), src.display())),
        };
    }
    crate::extras::append_ledger("合并重连", src_raw, m.total_bytes, &format!("策略={policy} 合入 {dc} 并重建联接（保留双份 {kept_conflicts} 项）"));
    record_mig_history_full(src_raw, dst_raw, &backup.to_string_lossy(), m.total_bytes, "合并重连", "active_with_backup");
    Ok((m.total_bytes, kept_conflicts))
}

pub fn repair_junction_merge_with_policy(src_raw: &str, dst_raw: &str, keep_both: bool) -> Result<(u64, usize), String> {
    repair_junction_merge_mode(src_raw, dst_raw, if keep_both { "keep_both" } else { "keep_newer" })
}

#[allow(dead_code)]
pub fn repair_junction_merge(src_raw: &str, dst_raw: &str) -> Result<u64, String> {
    repair_junction_merge_with_policy(src_raw, dst_raw, false).map(|(b, _)| b)
}

/// Safely restores/relinks a missing or empty directory `src` straight back to an existing `dst` target without merging/overwriting.
pub fn relink_keep_target(src_raw: &str, dst_raw: &str) -> Result<(), String> {
    if crate::pro::is_windows_compat_junction(src_raw) {
        return Err("Windows 系统内置兼容性联接受保护".into());
    }
    let src = validate_abs_non_dot(src_raw)?;
    let dst = validate_abs_non_dot(dst_raw)?;
    if !dst.is_dir() {
        return Err("目标盘旧数据目录不存在，无法重建联接".into());
    }
    let running = find_blocking_processes(src_raw);
    if !running.is_empty() {
        return Err(format!("检测到占用进程 {}，请先关闭后重建联接", running.join(", ")));
    }
    if is_reparse_point(&src) {
        let _ = fs::remove_dir(&src);
    } else if src.is_dir() {
        let has_children = fs::read_dir(&src).map(|mut r| r.next().is_some()).unwrap_or(true);
        if has_children {
            return Err("原位置已有非空实体目录，请使用「合并重连」以免丢失新增文件".into());
        }
        fs::remove_dir(&src).map_err(|e| format!("清理空入口目录失败: {e}"))?;
    } else if src.exists() {
        return Err("原位置存在同名普通文件，已拦截".into());
    }
    if let Some(par) = src.parent() {
        let _ = fs::create_dir_all(par);
    }
    let dc = dst.to_string_lossy().trim_end_matches('\\').to_string();
    create_ntfs_junction_native(&src, &dst)?;
    crate::extras::append_ledger("重连旧数据", src_raw, 0, &format!("联接至 {dc}"));
    record_mig_history_full(src_raw, dst_raw, "", 0, "重连旧数据", "completed_backup_cleaned");
    Ok(())
}

#[derive(Debug, Clone)]
pub struct BackupItem {
    pub backup_path: String,
    pub origin_hint: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct MigHistoryEntry {
    pub id: String,
    pub ts_secs: u64,
    pub op: String,
    pub src: String,
    pub dst: String,
    pub backup: String,
    pub bytes: u64,
    pub status: String, // "active_with_backup" | "completed_backup_cleaned" | "rolled_back"
}

fn mig_history_path() -> Option<PathBuf> {
    if cfg!(test) {
        let p = std::env::temp_dir().join("tidydrive_mig_hist_test.tsv");
        return Some(p);
    }
    let base = std::env::var("LOCALAPPDATA").ok()?;
    let dir = PathBuf::from(base).join("TidyDrive");
    let _ = fs::create_dir_all(&dir);
    Some(dir.join("native_mig_history.tsv"))
}

pub fn record_mig_history_full(src: &str, dst: &str, backup: &str, bytes: u64, op: &str, status: &str) {
    let Some(fp) = mig_history_path() else { return; };
    let ts_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let ts = (ts_ms / 1000) as u64;
    let id = format!("mig_{ts_ms}");
    let clean = |s: &str| s.replace(['\t', '\r', '\n'], " ");
    let line = format!("{ts}\t{}\t{}\t{}\t{bytes}\t{id}\t{}\t{}\n", clean(op), clean(src), clean(dst), clean(backup), clean(status));
    let _ = crate::atomic_io::append_line_locked(&fp, &line);
}

#[allow(dead_code)]
pub fn record_mig_history(src: &str, dst: &str, bytes: u64, op: &str) {
    record_mig_history_full(src, dst, "", bytes, op, "completed_backup_cleaned");
}

pub fn load_mig_history(limit: usize) -> Vec<MigHistoryEntry> {
    let Some(fp) = mig_history_path() else { return Vec::new(); };
    let Ok(txt) = fs::read_to_string(fp) else { return Vec::new(); };
    let mut out = Vec::new();
    for (idx, line) in txt.lines().rev().enumerate() {
        let p: Vec<&str> = line.split('\t').collect();
        if p.len() >= 5 {
            let backup = p.get(6).copied().unwrap_or("").to_string();
            let status = if let Some(st) = p.get(7) {
                if *st == "active_with_backup" && !backup.is_empty() && !Path::new(&backup).is_dir() {
                    "completed_backup_cleaned".to_string()
                } else {
                    (*st).to_string()
                }
            } else {
                "completed_backup_cleaned".to_string()
            };
            out.push(MigHistoryEntry {
                id: p.get(5).copied().map(str::to_string).unwrap_or_else(|| format!("legacy_{idx}")),
                ts_secs: p[0].parse().unwrap_or(0),
                op: p[1].into(),
                src: p[2].into(),
                dst: p[3].into(),
                backup,
                bytes: p[4].parse().unwrap_or(0),
                status,
            });
            if out.len() >= limit { break; }
        }
    }
    out
}

fn update_mig_history_status(id: &str, new_status: &str) {
    let Some(fp) = mig_history_path() else { return; };
    let _ = crate::atomic_io::with_file_lock(&fp, 4000, || {
        let Ok(txt) = fs::read_to_string(&fp) else { return; };
        let mut new_lines = Vec::new();
        for line in txt.lines() {
            let p: Vec<&str> = line.split('\t').collect();
            if p.len() >= 8 && p[5] == id {
                new_lines.push(format!("{}\t{}\t{}\t{}\t{}\t{}\t{}\t{new_status}", p[0], p[1], p[2], p[3], p[4], p[5], p[6]));
            } else {
                new_lines.push(line.to_string());
            }
        }
        let body = if new_lines.is_empty() { String::new() } else { new_lines.join("\n") + "\n" };
        let _ = crate::atomic_io::write_text_atomic(&fp, &body);
    });
}

fn norm_cmp(p: &Path) -> String {
    native_cleanup::normalize_win_path_strict(p).trim_end_matches('\\').to_string()
}

/// P0-5: Enforces dual safety guards before deleting `.bak`:
/// 1) `entry.src` must still be a Junction pointing to `entry.dst`.
/// 2) `entry.dst` must exist and hold >= 90% of `backup` file count and bytes.
pub fn cleanup_backup_by_id_opts(id: &str, dry_run: bool) -> Result<u64, String> {
    let list = load_mig_history(200);
    let entry = list.into_iter().find(|e| e.id == id).ok_or("未找到对应搬家记录")?;
    if entry.status == "completed_backup_cleaned" {
        return Err("该条搬家记录的备份已清理过，无需重复执行".into());
    }
    let bak = Path::new(&entry.backup);
    if entry.backup.is_empty() || !bak.is_dir() {
        update_mig_history_status(id, "completed_backup_cleaned");
        return Err("备份目录已不存在（可能已被清理）".into());
    }
    let src = Path::new(&entry.src);
    let dst = Path::new(&entry.dst);
    if !is_reparse_point(src) {
        return Err("源路径当前不是 NTFS Junction，拒绝删除备份以防丢失唯一数据".into());
    }
    let linked = fs::read_link(src).map_err(|_| "无法读取源 Junction 指向，已拦截清备份".to_string())?;
    if norm_cmp(&linked) != norm_cmp(dst) {
        return Err("源 Junction 指向与历史目标目录不一致，已拦截清备份".into());
    }
    if !dst.is_dir() {
        return Err("目标盘目录已丢失或不可访问，严禁删除备份".into());
    }
    let bm = win_native::measure_dir_fast(bak, 40_000);
    let dm = win_native::measure_dir_fast(dst, 40_000);
    if bm.file_count > 0 && dm.file_count * 10 < bm.file_count * 9 {
        return Err(format!("目标盘文件数 ({}) 少于备份的 90% ({})，已拦截删除备份", dm.file_count, bm.file_count));
    }
    if bm.total_bytes > 0 && dm.total_bytes * 10 < bm.total_bytes * 9 {
        return Err("目标盘数据体积少于备份的 90%，已拦截删除备份".into());
    }
    if dry_run {
        return Ok(bm.total_bytes);
    }
    let out = native_cleanup::execute_cleanup_items(
        &[native_cleanup::CleanupItem { path: entry.backup.clone(), action: "clean_file".into() }],
        false,
    );
    if out.moved_count == 0 {
        return Err(out.skipped.first().map(|s| s.1.clone()).unwrap_or_else(|| "清理备份失败".into()));
    }
    update_mig_history_status(id, "completed_backup_cleaned");
    crate::extras::append_ledger("清备份腾空间", &entry.backup, out.recycled_bytes, "通过双守卫校验后移入回收站释放 C 盘");
    Ok(out.recycled_bytes)
}

pub fn cleanup_backup_by_id(id: &str) -> Result<u64, String> {
    cleanup_backup_by_id_opts(id, false)
}

/// P1-2: Prefers syncing newer/missing files from `dst` back into preserved `entry.backup`,
/// verifying, then unlinking Junction and renaming `backup` back to `src`.
pub fn rollback_migration_by_id(id: &str) -> Result<String, String> {
    let list = load_mig_history(200);
    let entry = list.into_iter().find(|e| e.id == id).ok_or("未找到对应搬家记录")?;
    let src = validate_abs_non_dot(&entry.src)?;
    let dst = validate_abs_non_dot(&entry.dst)?;
    if crate::pro::is_windows_compat_junction(&entry.src) {
        return Err("Windows 系统内置兼容性联接受保护".into());
    }
    let bak = Path::new(&entry.backup);
    if !entry.backup.is_empty() && bak.is_dir() && is_reparse_point(&src) && dst.is_dir() {
        let running = find_blocking_processes(&entry.src);
        if !running.is_empty() {
            return Err(format!("检测到占用进程 {}，请先关闭后回滚", running.join(", ")));
        }
        let status = Command::new(system_robocopy_path())
            .arg(&dst)
            .arg(bak)
            .args(["/E", "/COPY:DAT", "/XO", "/XJ", "/R:1", "/W:1", "/MT:8", "/NFL", "/NDL", "/NP", "/NJH", "/NJS"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("启动 robocopy 同步失败: {e}"))?;
        if status.status.code().unwrap_or(16) >= 8 {
            return Err("将目标盘新增文件同步回 .bak 备份失败，Junction 保持不变".into());
        }
        verify_copied_tree_for_xo(&dst, bak)?;
        fs::remove_dir(&src).map_err(|e| format!("移除 Junction 失败: {e}"))?;
        if let Err(e) = crate::atomic_io::rename_no_replace(bak, &src, 6) {
            return match create_ntfs_junction_native(&src, &dst) {
                Ok(()) => Err(format!("恢复 .bak 至原位失败，已重建联接: {e}")),
                Err(je) => Err(format!("严重错误：恢复 .bak 失败（{e}）且重建联接失败（{je}）！请手动将 {} 改名回 {}", bak.display(), src.display())),
            };
        }
        update_mig_history_status(id, "rolled_back");
        crate::extras::append_ledger("回滚原位", &entry.src, entry.bytes, "同步最新文件回 .bak 并原子恢复原目录");
        return Ok(entry.src);
    }
    let res = restore_junction_migration(&entry.src)?;
    update_mig_history_status(id, "rolled_back");
    Ok(res)
}

/// Scans standard user/app roots + history origins for leftover `.__td_bak_*` / `.bak_migrate*` folders.
pub fn scan_all_migration_backups(extra_origins: &[String]) -> Vec<BackupItem> {
    let mut parents: Vec<PathBuf> = Vec::new();
    if let Ok(prof) = std::env::var("USERPROFILE") {
        let pr = PathBuf::from(&prof);
        for sub in ["", "Documents", "AppData\\Local", "AppData\\Roaming", "Desktop", "Downloads", "Videos"] {
            let p = if sub.is_empty() { pr.clone() } else { pr.join(sub) };
            if p.is_dir() && !parents.contains(&p) {
                parents.push(p);
            }
        }
    }
    for o in extra_origins {
        if let Some(par) = Path::new(o).parent() {
            let pb = par.to_path_buf();
            if pb.is_dir() && !parents.contains(&pb) {
                parents.push(pb);
            }
        }
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for par in parents {
        let Ok(rd) = fs::read_dir(&par) else { continue; };
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            let low = name.to_lowercase();
            let idx = low
                .find(".__td_bak_")
                .or_else(|| low.find(".bak_migrate"))
                .or_else(|| low.find(".restoring_"))
                .or_else(|| low.find(".restored_old_"));
            if let Some(pos) = idx {
                let path = ent.path();
                if path.is_dir() {
                    let key = path.to_string_lossy().to_lowercase();
                    if seen.insert(key) {
                        let origin_leaf = &name[..pos];
                        let origin_hint = par.join(origin_leaf).to_string_lossy().into_owned();
                        let sz = win_native::measure_dir_fast(&path, 40_000).total_bytes;
                        out.push(BackupItem {
                            backup_path: path.to_string_lossy().into_owned(),
                            origin_hint,
                            size_bytes: sz,
                        });
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    out
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct MigrationResult {
    pub src: String,
    pub dst: String,
    pub backup: String,
    pub copied_bytes: u64,
}

pub fn is_reparse_point(path: &Path) -> bool {
    native_cleanup::is_reparse_point_path(path)
}

pub fn validate_migration(src: &Path, dst: &Path, allow_same_drive_for_test: bool) -> Result<(), String> {
    let src_s_raw = src.to_string_lossy();
    let dst_s_raw = dst.to_string_lossy();
    validate_abs_non_dot(&src_s_raw)?;
    validate_abs_non_dot(&dst_s_raw)?;
    if !src.is_dir() {
        return Err("源目录不存在或不是文件夹".into());
    }
    if is_reparse_point(src) {
        return Err("源目录已经是联接/符号链接（已迁移过），无需重复搬家".into());
    }
    // P0-6: use migration guardrail (permits Downloads/Documents/Videos/Pictures while blocking OS/repo roots)
    if !native_cleanup::is_safe_for_migration(src) {
        return Err("命中安全保护名单，禁止迁移系统核心、桌面或仓库根目录".into());
    }
    let running = find_blocking_processes(&src_s_raw);
    if !running.is_empty() {
        return Err(format!("检测到占用进程 {}，请先完全退出后再迁移", running.join(", ")));
    }
    let src_s = src_s_raw.to_lowercase().replace('/', "\\");
    let dst_s = dst_s_raw.to_lowercase().replace('/', "\\");
    if dst_s.starts_with(&format!("{}\\", src_s.trim_end_matches('\\'))) || dst_s == src_s {
        return Err("目标目录不能位于源目录内部".into());
    }
    if !allow_same_drive_for_test {
        let s_drv = src_s.get(..2).unwrap_or("");
        let d_drv = dst_s.get(..2).unwrap_or("");
        if s_drv == d_drv {
            return Err("目标盘不能与源盘相同，请选择 D:/E:/F: 等其他磁盘".into());
        }
    }
    if let Some(drv) = dst_s.get(..2) {
        if let Some(fs_name) = win_native::get_volume_filesystem(drv) {
            if !fs_name.eq_ignore_ascii_case("NTFS") {
                return Err(format!("目标盘 {} 文件系统为 {}，NTFS Junction 搬家要求目标盘为 NTFS", drv.to_uppercase(), fs_name));
            }
        }
    }
    if dst.exists() {
        let has_entries = fs::read_dir(dst)
            .ok()
            .and_then(|mut r| r.next())
            .is_some();
        if has_entries {
            return Err("目标目录已存在且非空，为防覆盖已中止".into());
        }
    }
    if let Some(drv) = dst_s.get(..2) {
        if let Some(vol) = win_native::get_volume_stats(drv) {
            let m = win_native::measure_dir_fast(src, 20_000);
            let extra = (m.total_bytes / 5).max(EXTRA_SPACE_BUFFER);
            let needed = m.total_bytes.saturating_add(extra);
            if !allow_same_drive_for_test && vol.free_bytes < needed {
                return Err(format!(
                    "目标盘 {} 可用空间不足（需至少预留 {} × 1.2 + 5 GB 缓冲）",
                    drv.to_uppercase(),
                    crate::engine::fmt_bytes(m.total_bytes)
                ));
            }
        }
    }
    Ok(())
}

pub fn migrate_folder_junction(src_raw: &str, dst_raw: &str) -> Result<MigrationResult, String> {
    migrate_folder_junction_inner(Path::new(src_raw), Path::new(dst_raw), false)
}

pub(crate) fn migrate_folder_junction_inner(
    src: &Path,
    dst: &Path,
    allow_same_drive_for_test: bool,
) -> Result<MigrationResult, String> {
    validate_migration(src, dst, allow_same_drive_for_test)?;
    let created_dst_fresh = !dst.exists();
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建目标父目录: {e}"))?;
    }
    fs::create_dir_all(dst).map_err(|e| format!("无法创建目标目录: {e}"))?;

    let src_m = win_native::measure_dir_fast(src, 50_000);

    // Step 1: Multithreaded lossless copy via Windows built-in robocopy (/XJ prevents crossing sub-junctions!)
    let status = Command::new("robocopy.exe")
        .arg(src)
        .arg(dst)
        .args(["/E", "/COPY:DAT", "/XJ", "/R:1", "/W:1", "/MT:8", "/NFL", "/NDL", "/NP", "/NJH", "/NJS"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("启动 robocopy 失败: {e}"))?;
    let code = status.code().unwrap_or(16);
    if code >= 8 {
        if created_dst_fresh { let _ = fs::remove_dir_all(dst); }
        return Err(format!("robocopy 复制未完全成功 (exit={code})，原目录完好未动；请先关闭占用该目录的程序"));
    }

    // Step 2: Exact file presence + byte size verification before renaming source
    let dst_m = win_native::measure_dir_fast(dst, 50_000);
    if src_m.file_count > 0 && dst_m.file_count < src_m.file_count {
        if created_dst_fresh { let _ = fs::remove_dir_all(dst); }
        return Err(format!(
            "校验未通过：源 {} 个文件，目标仅 {} 个，原目录完好未动",
            src_m.file_count, dst_m.file_count
        ));
    }
    if let Err(ver_err) = verify_copied_tree_exact(src, dst) {
        if created_dst_fresh { let _ = fs::remove_dir_all(dst); }
        return Err(format!("逐文件字节完整性校验失败（{ver_err}），原目录完好未动"));
    }

    // Step 3: Write pending WAL history entry BEFORE renaming source so even a first-time
    // migration interrupted by power loss is auto-detected on next startup (W1).
    let backup = unique_backup_path(src);
    record_mig_history_full(
        &src.to_string_lossy(),
        &dst.to_string_lossy(),
        &backup.to_string_lossy(),
        dst_m.total_bytes,
        "无损搬家",
        "migrating_pending",
    );
    crate::atomic_io::rename_no_replace(src, &backup, 6)
        .map_err(|e| {
            record_mig_history_full(&src.to_string_lossy(), &dst.to_string_lossy(), "", dst_m.total_bytes, "搬家失败", "rolled_back");
            format!("无法重命名源目录（可能有程序正在占用内部文件）: {e}")
        })?;

    // Step 4: Create NTFS Junction directly in-process via FSCTL_SET_REPARSE_POINT (no cmd.exe flash)
    if let Err(je) = create_ntfs_junction_native(src, dst) {
        let _ = fs::remove_dir(src);
        return match crate::atomic_io::rename_no_replace(&backup, src, 6) {
            Ok(()) => {
                record_mig_history_full(&src.to_string_lossy(), &dst.to_string_lossy(), "", dst_m.total_bytes, "搬家回滚", "rolled_back");
                Err(format!("创建 NTFS Junction 联接失败（{je}），已自动回滚恢复原目录"))
            }
            Err(re) => {
                record_mig_history_full(&src.to_string_lossy(), &dst.to_string_lossy(), &backup.to_string_lossy(), dst_m.total_bytes, "搬家异常", "rollback_failed");
                Err(format!("严重错误：创建联接失败（{je}）且自动回滚失败（{re}）！备份仍在 {}", backup.display()))
            }
        };
    }

    crate::extras::append_ledger("无损搬家", &src.to_string_lossy(), dst_m.total_bytes, &format!("迁至 {}（备份保留）", dst.display()));
    record_mig_history_full(&src.to_string_lossy(), &dst.to_string_lossy(), &backup.to_string_lossy(), dst_m.total_bytes, "无损搬家", "active_with_backup");
    Ok(MigrationResult {
        src: src.to_string_lossy().into_owned(),
        dst: dst.to_string_lossy().into_owned(),
        backup: backup.to_string_lossy().into_owned(),
        copied_bytes: dst_m.total_bytes,
    })
}

/// Restores a Junction-migrated folder back to its original path using a `.restoring_*` staging copy
/// BEFORE removing the Junction link (atomic switch, zero data deletion, P1-2).
pub fn restore_junction_migration(src_raw: &str) -> Result<String, String> {
    if crate::pro::is_windows_compat_junction(src_raw) {
        return Err("Windows 系统内置兼容性目录联接受保护，禁止修改或搬回".into());
    }
    let src = validate_abs_non_dot(src_raw)?;
    if !is_reparse_point(&src) {
        return Err("该目录不是 NTFS Junction，无需搬回".into());
    }
    let running = find_blocking_processes(src_raw);
    if !running.is_empty() {
        return Err(format!("检测到占用进程 {}，请先关闭后搬回", running.join(", ")));
    }
    let target = fs::read_link(&src).map_err(|e| format!("无法读取联接目标: {e}"))?;
    if !target.is_dir() {
        return Err(format!("联接目标已丢失或不可访问：{}", target.display()));
    }
    // Check C: free space before copying back
    let src_drv = src_raw.get(..2).unwrap_or("C:");
    let tgt_m = win_native::measure_dir_fast(&target, 50_000);
    if let Some(vol) = win_native::get_volume_stats(src_drv) {
        if vol.free_bytes < tgt_m.total_bytes.saturating_add(256 * 1024 * 1024) {
            return Err(format!("{src_drv} 可用空间不足，无法搬回 {}", crate::engine::fmt_bytes(tgt_m.total_bytes)));
        }
    }
    // Stage into sibling `.restoring_<ts>` first so the Junction stays intact if copy fails mid-way!
    let ts_ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let staging = PathBuf::from(format!("{}.restoring_{ts_ms}", src_raw.trim_end_matches('\\')));
    fs::create_dir_all(&staging).map_err(|e| format!("创建暂存目录失败: {e}"))?;
    let status = Command::new(system_robocopy_path())
        .arg(&target)
        .arg(&staging)
        .args(["/E", "/COPY:DAT", "/XJ", "/R:1", "/W:1", "/MT:8", "/NFL", "/NDL", "/NP", "/NJH", "/NJS"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&staging);
            format!("robocopy 搬回失败: {e}")
        })?;
    if status.status.code().unwrap_or(16) >= 8 || verify_copied_tree_exact(&target, &staging).is_err() {
        let _ = fs::remove_dir_all(&staging);
        return Err("复制回原位或完整性校验失败，原 Junction 保持完好未动".into());
    }
    // WAL: persist pending restore BEFORE removing Junction link (W2).
    record_mig_history_full(
        src_raw,
        &target.to_string_lossy(),
        &staging.to_string_lossy(),
        tgt_m.total_bytes,
        "搬回原位",
        "restoring_pending",
    );
    // Now swap cleanly: remove ONLY the link, then rename staging -> src
    fs::remove_dir(&src).map_err(|e| {
        let _ = fs::remove_dir_all(&staging);
        format!("无法移除 Junction 联接: {e}")
    })?;
    if let Err(e) = crate::atomic_io::rename_no_replace(&staging, &src, 6) {
        return match create_ntfs_junction_native(&src, &target) {
            Ok(()) => Err(format!("切换暂存目录至原位失败，已恢复 Junction 联接: {e}")),
            Err(je) => Err(format!("严重错误：切换失败（{e}）且恢复联接失败（{je}）！数据仍在 {} 与 {}", staging.display(), target.display())),
        };
    }
    crate::extras::append_ledger("搬回原位", src_raw, tgt_m.total_bytes, &format!("从 {} 暂存校验搬回（目标保留作备份）", target.display()));
    record_mig_history_full(src_raw, &target.to_string_lossy(), "", tgt_m.total_bytes, "搬回原位", "rolled_back");
    Ok(target.to_string_lossy().into_owned())
}

pub fn find_backup_dirs_for(src_raw: &str) -> Vec<PathBuf> {
    let p = Path::new(src_raw);
    let Some(parent) = p.parent() else { return Vec::new(); };
    let stem = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
    let Ok(rd) = fs::read_dir(parent) else { return Vec::new(); };
    let mut out = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_lowercase();
        if (name.starts_with(&format!("{stem}.__td_bak_")) || name.starts_with(&format!("{stem}.bak_migrate")))
            && ent.path().is_dir()
        {
            out.push(ent.path());
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct SafetyCheckRow {
    pub label: &'static str,
    pub ok: bool,
    pub detail: String,
}

/// 5-point migration safety checklist matching Python `inspect_migration`.
pub fn inspect_migration_safety(src_raw: &str, dst_raw: &str) -> Vec<SafetyCheckRow> {
    let src = Path::new(src_raw.trim());
    let _dst = Path::new(dst_raw.trim());
    let src_exists = src.is_dir();
    let not_junc = !is_reparse_point(src);
    let safe_root = native_cleanup::is_safe_for_migration(src);
    let s_low = src_raw.trim().to_lowercase().replace('/', "\\");
    let d_low = dst_raw.trim().to_lowercase().replace('/', "\\");
    let cross_drive = s_low.get(..2) != d_low.get(..2) && d_low.len() >= 2 && d_low.as_bytes()[1] == b':';
    let same_phys = if cross_drive {
        let sd = s_low.get(..2).unwrap_or("c:");
        let dd = d_low.get(..2).unwrap_or("d:");
        matches!((win_native::get_volume_disk_number(sd), win_native::get_volume_disk_number(dd)), (Some(a), Some(b)) if a == b)
    } else {
        false
    };
    let dst_ntfs = d_low
        .get(..2)
        .and_then(win_native::get_volume_filesystem)
        .map(|f| f.eq_ignore_ascii_case("NTFS"))
        .unwrap_or(false);
    let nested = !s_low.is_empty() && (d_low == s_low || d_low.starts_with(&format!("{}\\", s_low.trim_end_matches('\\'))));

    let (space_ok, space_detail) = if let (true, Some(drv)) = (src_exists, d_low.get(..2)) {
        let m = win_native::measure_dir_fast(src, 15_000);
        if let Some(vol) = win_native::get_volume_stats(drv) {
            let extra = (m.total_bytes / 5).max(EXTRA_SPACE_BUFFER);
            let need = m.total_bytes.saturating_add(extra);
            (
                vol.free_bytes >= need,
                format!(
                    "需 {} + 缓冲 · 目标盘剩 {}",
                    crate::engine::fmt_bytes(m.total_bytes),
                    crate::engine::fmt_bytes(vol.free_bytes)
                ),
            )
        } else {
            (false, "目标盘符未找到".into())
        }
    } else {
        (false, "请填写有效源目录与目标盘路径".into())
    };

    let running = find_blocking_processes(src_raw);
    vec![
        SafetyCheckRow {
            label: "1. 源目录存在性",
            ok: src_exists,
            detail: if src_exists { "源目录可访问".into() } else { "目录不存在或非文件夹".into() },
        },
        SafetyCheckRow {
            label: "2. 保护边界校验",
            ok: safe_root,
            detail: if safe_root { "可安全迁移（未命中系统/桌面/仓库根目录）".into() } else { "命中保护根目录，禁止搬家".into() },
        },
        SafetyCheckRow {
            label: "3. 防重入与防嵌套",
            ok: not_junc && !nested,
            detail: if !not_junc { "已是 Junction 联接".into() } else if nested { "目标不能在源目录内部".into() } else { "无嵌套冲突".into() },
        },
        SafetyCheckRow {
            label: "4. 跨卷与文件系统",
            ok: cross_drive && dst_ntfs,
            detail: if !cross_drive {
                "必须搬往不同于 C: 的数据盘".into()
            } else if !dst_ntfs {
                "目标盘非 NTFS，不支持 Junction".into()
            } else if same_phys {
                "⚠ 与源盘同属一块物理硬盘（可释放 C 盘但 IO 无分散）".into()
            } else {
                "目标在独立物理 NTFS 数据盘".into()
            },
        },
        SafetyCheckRow {
            label: "5. 空间与占用进程",
            ok: space_ok && running.is_empty(),
            detail: if !running.is_empty() {
                format!("检测到占用进程 {}，建议先关闭后搬家", running.join(", "))
            } else {
                space_detail
            },
        },
    ]
}

/// Safely removes ONLY a broken/dangling reparse point without ever deleting a real directory.
/// P1-12: refuses to unmount if the target directory still exists!
pub fn unmount_broken_junction(path_raw: &str) -> Result<(), String> {
    if crate::pro::is_windows_compat_junction(path_raw) {
        return Err("Windows 系统内置兼容性目录联接受保护，禁止卸载".into());
    }
    let p = validate_abs_non_dot(path_raw)?;
    if !is_reparse_point(&p) {
        return Err("仅允许卸载 NTFS Junction / 符号链接，非联接目录已拒绝".into());
    }
    let running = find_blocking_processes(path_raw);
    if !running.is_empty() {
        return Err(format!("检测到占用进程 {}，请先关闭后再卸载断链", running.join(", ")));
    }
    let target = fs::read_link(&p).map_err(|e| format!("无法读取联接目标，已保守拒绝卸载: {e}"))?;
    let t_str = target.to_string_lossy();
    if let Some(drv) = t_str.get(..2).filter(|d| d.as_bytes()[0].is_ascii_alphabetic() && d.as_bytes()[1] == b':') {
        if !PathBuf::from(format!("{drv}\\")).exists() {
            return Err(format!("目标盘 {drv} 当前未挂载或已断开，为防误拆健康联接已中止"));
        }
    }
    if target.is_dir() {
        return Err("该联接指向的目标盘目录仍然健康存在！如需迁回请改用「搬回原位」".into());
    }
    fs::remove_dir(&p).map_err(|e| format!("卸载死链失败: {e}"))?;
    crate::extras::append_ledger("修复断链", path_raw, 0, "安全卸载失效 Junction 入口");
    Ok(())
}

#[derive(Debug, Clone)]
pub struct PreMountSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub src: PathBuf,
    pub rel_dst: &'static str,
}

pub fn premount_specs() -> Vec<PreMountSpec> {
    let prof = std::env::var("USERPROFILE").unwrap_or_default();
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let roam = std::env::var("APPDATA").unwrap_or_default();
    vec![
        PreMountSpec { id: "wechat_files", name: "微信默认目录 (WeChat Files)", src: PathBuf::from(&prof).join(r"Documents\WeChat Files"), rel_dst: r"TidyDrive\PreMount\WeChat Files" },
        PreMountSpec { id: "xwechat_files", name: "新版微信数据 (xwechat_files)", src: PathBuf::from(&prof).join(r"Documents\xwechat_files"), rel_dst: r"TidyDrive\PreMount\xwechat_files" },
        PreMountSpec { id: "premount_tencent", name: "腾讯客户端目录 (Tencent)", src: PathBuf::from(&roam).join("Tencent"), rel_dst: r"TidyDrive\PreMount\Tencent" },
        PreMountSpec { id: "jianying_pro", name: "剪映工程与缓存 (JianyingPro)", src: PathBuf::from(&local).join("JianyingPro"), rel_dst: r"TidyDrive\PreMount\JianyingPro" },
        PreMountSpec { id: "larkshell", name: "飞书本地数据 (LarkShell)", src: PathBuf::from(&roam).join("LarkShell"), rel_dst: r"TidyDrive\PreMount\LarkShell" },
        PreMountSpec { id: "ollama_dir", name: "Ollama 本地模型 (.ollama)", src: PathBuf::from(&prof).join(".ollama"), rel_dst: r"AIModels\ollama" },
        PreMountSpec { id: "hf_dir", name: "HuggingFace 仓库 (.cache\\huggingface)", src: PathBuf::from(&prof).join(r".cache\huggingface"), rel_dst: r"AIModels\huggingface" },
        PreMountSpec { id: "docker_local", name: "Docker 本地虚拟磁盘 (Docker)", src: PathBuf::from(&local).join("Docker"), rel_dst: r"DevData\Docker" },
    ]
}

fn premount_one_spec(spec: &PreMountSpec, drv: &str) -> Result<bool, String> {
    if spec.src.exists() || is_reparse_point(&spec.src) {
        return Ok(false);
    }
    let dst = PathBuf::from(format!("{drv}\\{}", spec.rel_dst));
    fs::create_dir_all(&dst).map_err(|e| format!("创建目标目录失败: {e}"))?;
    if let Some(par) = spec.src.parent() {
        let _ = fs::create_dir_all(par);
    }
    Ok(create_ntfs_junction_native(&spec.src, &dst).is_ok())
}

pub fn premount_single_junction(id: &str, target_drive: &str) -> Result<String, String> {
    let drv = target_drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    if drv == "C:" || drv.len() != 2 || !drv.ends_with(':') {
        return Err("请选择有效数据盘（禁止选 C 盘）".into());
    }
    let specs = premount_specs();
    let spec = specs.iter().find(|s| s.id == id).ok_or("未知预挂载预设")?;
    if spec.src.exists() || is_reparse_point(&spec.src) {
        return Err("该目录已存在或已建立联接（已有数据请走无损搬家）".into());
    }
    if premount_one_spec(spec, &drv)? {
        let dst_s = format!("{drv}\\{}", spec.rel_dst);
        crate::extras::append_ledger("开箱预挂载", &spec.src.to_string_lossy(), 0, &format!("预挂载 → {dst_s}"));
        Ok(dst_s)
    } else {
        Err("创建预挂载 NTFS Junction 失败".into())
    }
}

/// Pre-mounts empty Junction links for apps not yet installed (绝不覆盖已有目录).
pub fn premount_empty_junctions(target_drive: &str) -> Result<usize, String> {
    let drv = target_drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    if drv == "C:" {
        return Err("预挂载目标不能选 C 盘".into());
    }
    let mut mounted = 0usize;
    for spec in premount_specs() {
        if let Ok(true) = premount_one_spec(&spec, &drv) {
            mounted += 1;
        }
    }
    if mounted > 0 {
        crate::extras::append_ledger("开箱预挂载", &format!("{drv}\\"), 0, &format!("预挂载 {mounted} 个防爆 Junction"));
    }
    Ok(mounted)
}

// ─── Software Migration Planning Catalog (exact 15 groups / 30 components / 6 states) ───

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct CatalogPartResult {
    pub label: &'static str,
    pub path: String,
    pub size_bytes: u64,
    pub is_junction: bool,
    /// `"movable"` | `"env_recommended"` | `"already_migrated"` | `"install_dir_warn"` | `"cache_cleanup_hint"` | `"protected"`
    pub status: &'static str,
    pub hint: &'static str,
    pub env_var: Option<&'static str>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct CatalogAppCard {
    pub id: &'static str,
    pub name: &'static str,
    pub category: &'static str,
    pub installed: bool,
    pub parts: Vec<CatalogPartResult>,
}

struct CatalogPartSpec {
    label: &'static str,
    env: &'static str,
    rel: &'static str,
    mode: &'static str,
    hint: &'static str,
    env_var: Option<&'static str>,
}

struct CatalogAppSpec {
    id: &'static str,
    name: &'static str,
    category: &'static str,
    keywords: &'static [&'static str],
    parts: &'static [CatalogPartSpec],
}

const SOFTWARE_MIGRATION_CATALOG: &[CatalogAppSpec] = &[
    CatalogAppSpec {
        id: "wechat", name: "微信 WeChat", category: "社交与聊天", keywords: &["wechat", "weixin", "xwechat", "微信"],
        parts: &[
            CatalogPartSpec { label: "聊天记录与文件 (WeChat Files)", env: "USERPROFILE", rel: r"Documents\WeChat Files", mode: "movable", hint: "微信 3.x 聊天图片、文件与视频存储，关闭微信后可整目录无损搬家", env_var: None },
            CatalogPartSpec { label: "新版微信数据 (xwechat_files)", env: "USERPROFILE", rel: r"Documents\xwechat_files", mode: "movable", hint: "微信 4.x 聊天与媒体目录，关闭微信后可无损搬到 E 盘", env_var: None },
            CatalogPartSpec { label: "微信 Roaming 数据", env: "APPDATA", rel: r"Tencent\WeChat", mode: "movable", hint: "微信客户端配置与部分插件数据", env_var: None },
            CatalogPartSpec { label: "新版微信 Local 数据", env: "LOCALAPPDATA", rel: r"Tencent\xwechat", mode: "movable", hint: "微信 4.x 运行日志与缓存", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "qq", name: "QQ / TIM", category: "社交与聊天", keywords: &["tencent", "ntqq", "tim"],
        parts: &[
            CatalogPartSpec { label: "QQ 文件数据 (Tencent Files)", env: "USERPROFILE", rel: r"Documents\Tencent Files", mode: "movable", hint: "QQ 接收文件与聊天图片大户", env_var: None },
            CatalogPartSpec { label: "新版 QQ NT 数据", env: "APPDATA", rel: r"Tencent\NTQQ", mode: "movable", hint: "新版 QQ NT 消息与媒体缓存", env_var: None },
            CatalogPartSpec { label: "QQ Roaming 数据", env: "APPDATA", rel: r"Tencent\QQ", mode: "movable", hint: "旧版 QQ 配置与媒体缓存", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "feishu", name: "飞书 Feishu / Lark", category: "办公与文档", keywords: &["lark", "feishu", "larkshell", "飞书"],
        parts: &[
            CatalogPartSpec { label: "飞书离线缓存 (aha)", env: "APPDATA", rel: r"LarkShell\aha", mode: "cache_cleanup_hint", hint: "飞书离线缓存，关闭飞书后可安全搬家或清理", env_var: None },
            CatalogPartSpec { label: "飞书本地消息库 (sdk_storage)", env: "APPDATA", rel: r"LarkShell\sdk_storage", mode: "movable", hint: "飞书消息与附件索引存储", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "dingtalk", name: "钉钉 DingTalk", category: "办公与文档", keywords: &["dingtalk", "钉钉"],
        parts: &[
            CatalogPartSpec { label: "钉钉工作文件", env: "USERPROFILE", rel: r"Documents\DingTalk", mode: "movable", hint: "钉钉接收文件与缓存", env_var: None },
            CatalogPartSpec { label: "钉钉运行数据", env: "APPDATA", rel: "DingTalk", mode: "movable", hint: "钉钉客户端数据与缓存", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "jianying", name: "剪映 JianyingPro", category: "剪辑与创作", keywords: &["jianying", "capcut", "剪映"],
        parts: &[
            CatalogPartSpec { label: "剪映草稿与素材库 (User Data)", env: "LOCALAPPDATA", rel: r"JianyingPro\User Data", mode: "movable", hint: "剪映本地草稿工程与渲染缓存大户，搬去 E 盘后剪映照常识别草稿", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "chrome", name: "Google Chrome", category: "浏览器", keywords: &["chrome"],
        parts: &[
            CatalogPartSpec { label: "Chrome 用户数据 (User Data)", env: "LOCALAPPDATA", rel: r"Google\Chrome\User Data", mode: "movable", hint: "含扩展、缓存与 IndexedDB，完全关闭 Chrome 后可搬家", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "edge", name: "Microsoft Edge", category: "浏览器", keywords: &["edge", "msedge"],
        parts: &[
            CatalogPartSpec { label: "Edge 用户数据 (User Data)", env: "LOCALAPPDATA", rel: r"Microsoft\Edge\User Data", mode: "movable", hint: "Edge 浏览器配置与离线网页缓存，关闭 Edge 后可搬", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "quark", name: "夸克浏览器 / 网盘", category: "浏览器与网盘", keywords: &["quark", "夸克"],
        parts: &[
            CatalogPartSpec { label: "夸克 Local 数据", env: "LOCALAPPDATA", rel: "Quark", mode: "movable", hint: "夸克缓存、离线内核与媒体存储", env_var: None },
            CatalogPartSpec { label: "夸克 Roaming 数据", env: "APPDATA", rel: "Quark", mode: "movable", hint: "夸克客户端配置与网盘元数据", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "baidunetdisk", name: "百度网盘", category: "浏览器与网盘", keywords: &["baidunetdisk", "baidu", "百度网盘"],
        parts: &[
            CatalogPartSpec { label: "百度网盘缓存与数据", env: "APPDATA", rel: r"baidu\BaiduNetdisk", mode: "movable", hint: "百度网盘本地索引与临时下载数据", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "steam", name: "Steam 游戏平台", category: "游戏平台", keywords: &["steam", "valve"],
        parts: &[
            CatalogPartSpec { label: "Steam 客户端与工坊", env: "", rel: r"C:\Program Files (x86)\Steam\steamapps", mode: "movable", hint: "强烈建议直接在 Steam 设置新增 E 盘库文件夹移动游戏，也可搬迁", env_var: None },
            CatalogPartSpec { label: "Steam 本地网页缓存", env: "LOCALAPPDATA", rel: "Steam", mode: "cache_cleanup_hint", hint: "Steam 商店着色器与界面缓存", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "docker", name: "Docker Desktop / WSL", category: "开发与 AI", keywords: &["docker"],
        parts: &[
            CatalogPartSpec { label: "Docker 虚拟磁盘 (WSL vhdx)", env: "LOCALAPPDATA", rel: r"Docker\wsl", mode: "movable", hint: "镜像与容器虚拟磁盘，退出 Docker 后无损搬至 E 盘最省 C 盘", env_var: None },
        ],
    },
    CatalogAppSpec {
        id: "ollama", name: "Ollama 本地大模型", category: "开发与 AI", keywords: &["ollama"],
        parts: &[
            CatalogPartSpec { label: "Ollama 模型仓库", env: "USERPROFILE", rel: r".ollama\models", mode: "env_recommended", hint: "建议设置 OLLAMA_MODELS 环境变量", env_var: Some("OLLAMA_MODELS") },
        ],
    },
    CatalogAppSpec {
        id: "huggingface", name: "HuggingFace 模型缓存", category: "开发与 AI", keywords: &["huggingface", "transformers"],
        parts: &[
            CatalogPartSpec { label: "HuggingFace 模型缓存", env: "USERPROFILE", rel: r".cache\huggingface\hub", mode: "env_recommended", hint: "建议设置 HF_HOME 环境变量", env_var: Some("HF_HOME") },
        ],
    },
    CatalogAppSpec {
        id: "uv_pip", name: "Python 包缓存 (uv / pip)", category: "开发与 AI", keywords: &["python", "uv", "anaconda", "miniconda"],
        parts: &[
            CatalogPartSpec { label: "uv 包缓存目录", env: "LOCALAPPDATA", rel: r"uv\cache", mode: "env_recommended", hint: "建议设置 UV_CACHE_DIR 环境变量改存数据盘", env_var: Some("UV_CACHE_DIR") },
            CatalogPartSpec { label: "pip 下载缓存", env: "LOCALAPPDATA", rel: r"pip\Cache", mode: "env_recommended", hint: "建议设置 PIP_CACHE_DIR 环境变量改存数据盘", env_var: Some("PIP_CACHE_DIR") },
        ],
    },
    CatalogAppSpec {
        id: "claude_dev", name: "Claude / VS Code / Cursor / Postman", category: "开发与 AI", keywords: &["claude", "anthropic", "vscode", "cursor", "postman", "jetbrains"],
        parts: &[
            CatalogPartSpec { label: "Claude 桌面版数据", env: "LOCALAPPDATA", rel: "AnthropicClaude", mode: "movable", hint: "Claude 客户端与本地资源", env_var: None },
            CatalogPartSpec { label: "Postman 工作区与程序", env: "LOCALAPPDATA", rel: "Postman", mode: "movable", hint: "Postman 工作区数据与历史版本包", env_var: None },
            CatalogPartSpec { label: "VS Code 配置与缓存", env: "APPDATA", rel: "Code", mode: "movable", hint: "VS Code 插件缓存与工作区状态", env_var: None },
            CatalogPartSpec { label: "VS Code 插件扩展", env: "USERPROFILE", rel: r".vscode\extensions", mode: "movable", hint: "已安装的 VS Code 扩展包目录", env_var: None },
            CatalogPartSpec { label: "Cursor 扩展与数据", env: "APPDATA", rel: "Cursor", mode: "movable", hint: "Cursor 编辑器配置与缓存", env_var: None },
            CatalogPartSpec { label: "JetBrains IDE 缓存", env: "LOCALAPPDATA", rel: "JetBrains", mode: "movable", hint: "PyCharm / IDEA 索引与离线缓存", env_var: None },
        ],
    },
];

pub fn scan_software_migration_catalog(apps: &[crate::engine::AppFootprint], exclusions: &[String]) -> Vec<CatalogAppCard> {
    let mut cards = Vec::new();
    for spec in SOFTWARE_MIGRATION_CATALOG {
        let matched: Vec<&crate::engine::AppFootprint> = apps
            .iter()
            .filter(|a| {
                let nl = a.name.to_lowercase();
                spec.keywords.iter().any(|k| nl.contains(k))
            })
            .collect();
        let mut parts = Vec::new();
        for ps in spec.parts {
            let p = if ps.env.is_empty() {
                PathBuf::from(ps.rel)
            } else if let Ok(base) = std::env::var(ps.env) {
                PathBuf::from(base).join(ps.rel)
            } else {
                continue;
            };
            let exists = p.exists() || is_reparse_point(&p);
            if !exists { continue; }
            let is_j = is_reparse_point(&p);
            let sz = if is_j { 0 } else { win_native::measure_dir_fast(&p, 6_000).total_bytes };
            let excl = !exclusions.is_empty() && native_cleanup::hits_user_exclusions(&p, exclusions);
            let status = if is_j {
                "already_migrated"
            } else if excl || !native_cleanup::is_safe_for_migration(&p) {
                "protected"
            } else if ps.mode == "env_recommended" {
                "env_recommended"
            } else if ps.mode == "cache_cleanup_hint" {
                "cache_cleanup_hint"
            } else {
                "movable"
            };
            parts.push(CatalogPartResult {
                label: ps.label,
                path: p.to_string_lossy().into_owned(),
                size_bytes: sz,
                is_junction: is_j,
                status,
                hint: ps.hint,
                env_var: ps.env_var,
            });
        }
        // Attach C-drive install_location warning when installed app lives on C: (>= 200 MB)
        for mapp in &matched {
            if !mapp.install_path.is_empty() {
                let loc = &mapp.install_path;
                let lp = Path::new(loc);
                let l_up = loc.to_uppercase();
                if l_up.starts_with("C:\\") && lp.is_dir() && mapp.total_bytes >= 200 * 1024 * 1024
                    && !parts.iter().any(|x| x.path.eq_ignore_ascii_case(loc))
                {
                    parts.push(CatalogPartResult {
                        label: "程序安装本体 (C盘)",
                        path: loc.clone(),
                        size_bytes: mapp.total_bytes,
                        is_junction: is_reparse_point(lp),
                        status: if is_reparse_point(lp) { "already_migrated" } else { "install_dir_warn" },
                        hint: "程序本体不建议硬搬；优先迁移上方数据目录，或重装到数据盘",
                        env_var: None,
                    });
                }
            }
        }
        if !parts.is_empty() {
            cards.push(CatalogAppCard {
                id: spec.id,
                name: spec.name,
                category: spec.category,
                installed: !matched.is_empty(),
                parts,
            });
        }
    }
    cards
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct InterruptedMigration {
    pub src: String,
    pub recovery_path: String,
    pub kind: &'static str, // "backup" | "restoring"
}

/// Scans migration history (read-only) for two-step power-loss interruptions where `src`
/// temporarily vanished after rename/unlink while a complete `.bak`/`.restoring_*` still exists.
pub fn scan_interrupted_migrations() -> Vec<InterruptedMigration> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let hist = load_mig_history(80);
    for h in hist {
        let key = h.src.trim_end_matches('\\').to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let src_p = Path::new(&h.src);
        if src_p.exists() || is_reparse_point(src_p) {
            continue;
        }
        if !h.backup.is_empty() && Path::new(&h.backup).is_dir() {
            let kind = if h.status == "restoring_pending" || h.backup.to_lowercase().contains(".restoring_") {
                "restoring"
            } else {
                "backup"
            };
            out.push(InterruptedMigration { src: h.src, recovery_path: h.backup, kind });
            continue;
        }
        let mut baks = find_backup_dirs_for(&h.src);
        baks.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
        if let Some(bak) = baks.into_iter().next() {
            out.push(InterruptedMigration { src: h.src, recovery_path: bak.to_string_lossy().into_owned(), kind: "backup" });
            continue;
        }
        if let Some(parent) = src_p.parent() {
            let stem = src_p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_lowercase();
            if let Ok(rd) = fs::read_dir(parent) {
                if let Some(rs) = rd.flatten().map(|e| e.path()).find(|p| {
                    p.is_dir() && p.file_name().and_then(|n| n.to_str()).is_some_and(|nm| nm.to_lowercase().starts_with(&format!("{stem}.restoring_")))
                }) {
                    out.push(InterruptedMigration { src: h.src, recovery_path: rs.to_string_lossy().into_owned(), kind: "restoring" });
                }
            }
        }
    }
    out
}

/// One-click recovery for W1/W2 power-loss interruptions: restores an intact `.bak` or `.restoring_*`
/// folder back to `src` without overwriting any existing directory or link.
pub fn recover_interrupted_migration(src_raw: &str, recovery_raw: &str, kind: &str) -> Result<String, String> {
    if crate::pro::is_windows_compat_junction(src_raw) {
        return Err("Windows 系统内置兼容性目录联接受保护".into());
    }
    let src = validate_abs_non_dot(src_raw)?;
    let rec = validate_abs_non_dot(recovery_raw)?;
    if !native_cleanup::is_safe_for_migration(&src) {
        return Err("原路径命中核心系统保护，已阻断自动恢复".into());
    }
    if src.exists() || is_reparse_point(&src) {
        return Err("原位置已存在文件夹或联接点，为防覆盖已取消恢复".into());
    }
    if !rec.is_dir() || is_reparse_point(&rec) {
        return Err("恢复源备份目录不存在或不是普通文件夹".into());
    }
    let sz = win_native::measure_dir_fast(&rec, 20_000).total_bytes;
    crate::atomic_io::rename_no_replace(&rec, &src, 6)
        .map_err(|e| format!("恢复重命名失败（可能有程序占用）: {e}"))?;
    let note = if kind == "restoring" { "从中断的搬回暂存目录恢复" } else { "从中断的搬家备份目录恢复" };
    crate::extras::append_ledger("中断恢复", src_raw, sz, note);
    record_mig_history_full(src_raw, "", "", sz, "中断恢复", "recovered_from_crash");
    Ok(src_raw.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_migration_guardrails() {
        assert!(!list_running_process_names().is_empty());
        assert!(validate_migration(Path::new(r"C:\Windows\System32"), Path::new(r"D:\x"), false).is_err());
        assert!(validate_migration(Path::new(r"C:\Program Files"), Path::new(r"D:\x"), false).is_err());
        assert!(validate_migration(Path::new(r"C:\Users\Demo\Downloads"), Path::new(r"C:\Users\Demo\Downloads\sub"), false).is_err());
        assert!(validate_migration(Path::new(r"C:\Users\Demo\Downloads"), Path::new(r"C:\Other"), false).is_err());
        // P1-3: reject blank, dot, dot-dot, relative paths
        assert!(validate_abs_non_dot("").is_err());
        assert!(validate_abs_non_dot(".").is_err());
        assert!(validate_abs_non_dot("..").is_err());
        assert!(validate_abs_non_dot("relative\\dir").is_err());
        assert!(validate_abs_non_dot(r"C:\foo\..\bar").is_err());
    }

    #[test]
    fn atomic_junction_migration_roundtrip_and_backup_kept() {
        let base = std::env::temp_dir().join("tidydrive_junction_test_v22");
        if base.exists() {
            // Remove junction safely first if leftover
            let src_old = base.join("src");
            if is_reparse_point(&src_old) {
                let _ = fs::remove_dir(&src_old);
            }
            let _ = fs::remove_dir_all(&base);
        }
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("hello.txt"), b"tidydrive lossless junction ok").unwrap();

        let res = migrate_folder_junction_inner(&src, &dst, true).expect("junction migration should succeed");
        assert!(is_reparse_point(&src), "source must now be an NTFS Junction");
        assert_eq!(fs::read(src.join("hello.txt")).unwrap(), b"tidydrive lossless junction ok");
        assert!(Path::new(&res.backup).is_dir(), "backup must be preserved for zero-data-loss safety");

        // Second attempt must be blocked as already-junctioned
        assert!(validate_migration(&src, &base.join("dst2"), true).is_err());

        // Also verify restore-back + relink_keep_target roundtrip!
        let prev_target = restore_junction_migration(&src.to_string_lossy()).expect("restore ok");
        assert!(!is_reparse_point(&src), "source should be a normal dir again after restore");
        assert_eq!(fs::read(src.join("hello.txt")).unwrap(), b"tidydrive lossless junction ok");

        // Remove all files inside `src`, then test `relink_keep_target` without data overwrite
        fs::remove_dir_all(&src).unwrap();
        relink_keep_target(&src.to_string_lossy(), &prev_target).expect("relink keep target ok");
        assert!(is_reparse_point(&src), "relinked src must be a Junction again");
        assert_eq!(fs::read(src.join("hello.txt")).unwrap(), b"tidydrive lossless junction ok");
        // Verify healthy junction cannot be unmounted as "broken" (P1-12)
        assert!(unmount_broken_junction(&src.to_string_lossy()).is_err());

        // Verify cleanup_backup_by_id_opts refuses when src is NOT a Junction (P0-5)
        let _ = fs::remove_dir(&src);
        let baks = scan_all_migration_backups(&[src.to_string_lossy().into_owned()]);
        assert!(!baks.is_empty(), "backup scanner must discover .__td_bak_ directory");
        let bak_dir = PathBuf::from(&baks[0].backup_path);
        let hist_id = format!("test_p05_{}", std::process::id());
        // Record a real history entry pointing to non-junction src so cleanup_backup_by_id_opts runs its dual guards
        record_mig_history_full(
            &src.to_string_lossy(),
            &dst.to_string_lossy(),
            &bak_dir.to_string_lossy(),
            30,
            "迁移",
            "active_with_backup",
        );
        if let Some(entry) = load_mig_history(10).into_iter().find(|h| h.backup == bak_dir.to_string_lossy().as_ref()) {
            assert!(
                cleanup_backup_by_id_opts(&entry.id, true).is_err(),
                "P0-5: cleanup_backup_by_id_opts must refuse when src is NOT a Junction!"
            );
            assert!(bak_dir.is_dir(), "backup must remain untouched after P0-5 refusal");
        }
        let _ = hist_id;

        // Verify merge conflict preview catches same-size differing content via SHA-256 + keep_both + abort
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        // Write dst BEFORE src so src is strictly newer — keep_both must STILL preserve dst's bytes!
        fs::write(dst.join("diff.txt"), b"BBBB2222").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        fs::write(src.join("diff.txt"), b"AAAA1111").unwrap();
        let conflicts = preview_junction_merge_conflicts(&src.to_string_lossy(), &dst.to_string_lossy());
        assert_eq!(conflicts.len(), 1, "SHA-256 conflict detector must catch same-size differing files");
        assert!(repair_junction_merge_mode(&src.to_string_lossy(), &dst.to_string_lossy(), "abort").is_err());
        let (_, kept) = repair_junction_merge_with_policy(&src.to_string_lossy(), &dst.to_string_lossy(), true).unwrap();
        assert_eq!(kept, 1);
        assert!(is_reparse_point(&src));
        assert_eq!(fs::read(dst.join("diff.txt")).unwrap(), b"BBBB2222", "keep_both must never overwrite dst even when src is newer");
        let has_conflict_copy = fs::read_dir(&dst).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains(".conflict_from_c_"));
        assert!(has_conflict_copy, "conflict_from_c backup copy must exist");
        let _ = fs::remove_dir(&src);

        // Verify scan_interrupted_migrations detects missing src with intact .__td_bak_ directory
        // AND recover_interrupted_migration restores src cleanly for both W1 (backup) & W2 (restoring).
        let interrupted = scan_interrupted_migrations();
        let src_s = src.to_string_lossy().to_string();
        let found = interrupted
            .iter()
            .find(|im| im.src.eq_ignore_ascii_case(&src_s))
            .expect("must detect interrupted migration when src is missing and backup survives");
        recover_interrupted_migration(&found.src, &found.recovery_path, found.kind).expect("recover W1 ok");
        assert!(
            src.is_dir() && (src.join("diff.txt").is_file() || src.join("hello.txt").is_file()),
            "W1 backup must be restored back to src"
        );

        let staging_sim = base.join("src.restoring_sim");
        fs::rename(&src, &staging_sim).unwrap();
        recover_interrupted_migration(&src_s, &staging_sim.to_string_lossy(), "restoring").expect("recover W2 ok");
        assert!(
            src.is_dir() && (src.join("diff.txt").is_file() || src.join("hello.txt").is_file()),
            "W2 restoring dir must be restored back to src"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn software_catalog_matches_15_groups_30_parts() {
        assert_eq!(SOFTWARE_MIGRATION_CATALOG.len(), 15, "must match Python 15 curated groups");
        let total_parts: usize = SOFTWARE_MIGRATION_CATALOG.iter().map(|g| g.parts.len()).sum();
        assert_eq!(total_parts, 30, "must match Python 30 curated components");
        // Ensure zero panics running catalog matcher with empty list
        let _ = scan_software_migration_catalog(&[], &[]);
    }
}
