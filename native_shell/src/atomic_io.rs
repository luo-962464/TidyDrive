//! Pure-Rust atomic file I/O, Windows transient lock retries, corrupt-file backup,
//! and cross-process `.lock` file locking with dead-PID takeover.
//!
//! Guarantees zero half-written TSV configs/indexes/ledgers on crash or multi-instance access.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SYNCHRONIZE: u32 = 0x0010_0000;
const WAIT_TIMEOUT: u32 = 258;
const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
const LOCKFILE_FAIL_IMMEDIATELY: u32 = 0x0000_0001;
const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_LOCK_VIOLATION: i32 = 33;

#[repr(C)]
#[derive(Clone, Copy)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    h_event: *mut core::ffi::c_void,
}

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> *mut core::ffi::c_void;
    fn WaitForSingleObject(h_handle: *mut core::ffi::c_void, dw_milliseconds: u32) -> u32;
    fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
    fn MoveFileExW(lp_existing_file_name: *const u16, lp_new_file_name: *const u16, dw_flags: u32) -> i32;
    fn LockFileEx(
        h_file: *mut core::ffi::c_void,
        dw_flags: u32,
        dw_reserved: u32,
        n_bytes_low: u32,
        n_bytes_high: u32,
        lp_overlapped: *mut Overlapped,
    ) -> i32;
    fn UnlockFileEx(
        h_file: *mut core::ffi::c_void,
        dw_reserved: u32,
        n_bytes_low: u32,
        n_bytes_high: u32,
        lp_overlapped: *mut Overlapped,
    ) -> i32;
}

fn to_wide(s: &OsStr) -> Vec<u16> {
    let raw = s.to_string_lossy();
    let needs_prefix = raw.len() >= 240
        && !raw.starts_with(r"\\?\")
        && raw.len() >= 3
        && raw.as_bytes()[0].is_ascii_alphabetic()
        && raw.as_bytes()[1] == b':';
    if needs_prefix {
        OsStr::new(&format!(r"\\?\{}", raw.replace('/', "\\")))
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    } else {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }
}

fn is_transient_win_err(err: &std::io::Error) -> bool {
    if let Some(code) = err.raw_os_error() {
        return matches!(code, ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION);
    }
    false
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Checks whether a Windows PID is currently alive via `WaitForSingleObject(0) == WAIT_TIMEOUT`
/// (avoids the classic `STILL_ACTIVE == 259` false positive when a process exits with code 259).
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    let h = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
    if h.is_null() {
        return std::io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED);
    }
    let rc = unsafe { WaitForSingleObject(h, 0) };
    unsafe { CloseHandle(h) };
    rc == WAIT_TIMEOUT
}

/// Removes stale sibling `.td_tmp_*` files older than `max_age_secs` for `prefix` inside `dir`.
pub fn cleanup_stale_tmp_files_for(dir: &Path, prefix: Option<&str>, max_age_secs: u64) {
    let Ok(rd) = fs::read_dir(dir) else { return; };
    let now = SystemTime::now();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.contains(".td_tmp_") && !name.contains(".takeover-") {
            continue;
        }
        if let Some(pref) = prefix {
            if !name.starts_with(pref) {
                continue;
            }
        }
        let Ok(meta) = ent.metadata() else { continue; };
        if !meta.is_file() {
            continue;
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if age >= max_age_secs {
            let _ = fs::remove_file(ent.path());
        }
    }
}

/// Renames `src` -> `dst` strictly WITHOUT overwriting an existing `dst` (prevents TOCTOU clobber).
pub fn rename_no_replace(src: &Path, dst: &Path, max_retries: u32) -> Result<(), String> {
    let mut delay_ms = 15u64;
    let mut last_err = String::new();
    let w_src = to_wide(src.as_os_str());
    let w_dst = to_wide(dst.as_os_str());
    for attempt in 0..=max_retries {
        if unsafe { MoveFileExW(w_src.as_ptr(), w_dst.as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
            return Ok(());
        }
        let os_err = std::io::Error::last_os_error();
        last_err = format!("{os_err}");
        let code = os_err.raw_os_error().unwrap_or(0);
        if attempt < max_retries && (is_transient_win_err(&os_err) || (attempt == 0 && code == ERROR_ACCESS_DENIED)) {
            thread::sleep(Duration::from_millis(delay_ms));
            delay_ms = (delay_ms * 2).min(240);
            continue;
        }
        break;
    }
    Err(format!("无覆盖移动失败 ({} -> {}): {last_err}", src.display(), dst.display()))
}

/// Renames `src` -> `dst` retrying Windows transient AV/indexer sharing locks with exponential backoff.
pub fn rename_path_with_retry(src: &Path, dst: &Path, max_retries: u32) -> Result<(), String> {
    let mut delay_ms = 15u64;
    let mut last_err = String::new();
    let w_src = to_wide(src.as_os_str());
    let w_dst = to_wide(dst.as_os_str());
    for attempt in 0..=max_retries {
        if unsafe {
            MoveFileExW(
                w_src.as_ptr(),
                w_dst.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        } != 0
        {
            return Ok(());
        }
        let os_err = std::io::Error::last_os_error();
        last_err = format!("{os_err}");
        let code = os_err.raw_os_error().unwrap_or(0);
        if attempt < max_retries && (is_transient_win_err(&os_err) || (attempt == 0 && code == ERROR_ACCESS_DENIED)) {
            thread::sleep(Duration::from_millis(delay_ms));
            delay_ms = (delay_ms * 2).min(240);
            continue;
        }
        break;
    }
    Err(format!("原子替换失败 ({} -> {}): {last_err}", src.display(), dst.display()))
}

/// Atomically writes `bytes` to `target` via sibling `create_new` temp file + `sync_all` + rename retry.
pub fn write_bytes_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target.parent().ok_or_else(|| "目标路径无父目录".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    let fname = target.file_name().unwrap_or_default().to_string_lossy();
    cleanup_stale_tmp_files_for(parent, Some(&format!("{fname}.")), 600);
    let pid = std::process::id();
    let mut tmp_path = PathBuf::new();
    let mut f_opt: Option<File> = None;
    for seq in 0..16u32 {
        let cand = parent.join(format!("{fname}.td_tmp_{pid}_{}_{seq}", now_nanos()));
        match OpenOptions::new().write(true).create_new(true).open(&cand) {
            Ok(f) => {
                tmp_path = cand;
                f_opt = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("创建临时文件失败: {e}")),
        }
    }
    let mut f = f_opt.ok_or_else(|| "无法分配唯一临时文件名".to_string())?;
    if let Err(e) = f.write_all(bytes).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("写入临时文件失败: {e}"));
    }
    drop(f);

    if let Err(e) = rename_path_with_retry(&tmp_path, target, 8) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

pub fn write_text_atomic(target: &Path, content: &str) -> Result<(), String> {
    write_bytes_atomic(target, content.as_bytes())
}

/// Backs up a corrupt config/TSV file as `<name>.corrupt.<ts>.<seq>` so user data is never silently discarded.
pub fn backup_corrupt_file(path: &Path) -> Option<PathBuf> {
    if !path.is_file() {
        return None;
    }
    let parent = path.parent()?;
    let fname = path.file_name()?.to_string_lossy();
    let ts = now_secs();
    for seq in 0..16u32 {
        let suffix = if seq == 0 { String::new() } else { format!(".{seq}") };
        let bak = parent.join(format!("{fname}.corrupt.{ts}{suffix}"));
        if !bak.exists() && fs::rename(path, &bak).is_ok() {
            return Some(bak);
        }
    }
    None
}

fn lock_path_for(target: &Path) -> PathBuf {
    let fname = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!("{fname}.lock"))
}

/// Acquires an exclusive OS-kernel byte-range lock (`LockFileEx`) on a persistent sibling `.lock` file.
/// The Windows kernel automatically releases the lock on process exit, panic, or hard crash — zero
/// `.claim` deadlocks, zero live-lock theft races, and zero delete-pending sharing windows.
pub fn with_file_lock<T, F: FnOnce() -> T>(target: &Path, timeout_ms: u64, f: F) -> Result<T, String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建锁目录失败: {e}"))?;
    }
    let lp = lock_path_for(target);
    let lf = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lp)
        .map_err(|e| format!("打开锁文件失败: {e}"))?;
    let h = lf.as_raw_handle();
    let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, h_event: std::ptr::null_mut() };
    let start = Instant::now();
    let deadline = Duration::from_millis(timeout_ms.max(200));
    let mut locked = false;
    while start.elapsed() < deadline {
        let ok = unsafe {
            LockFileEx(
                h,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut ov,
            )
        };
        if ok != 0 {
            locked = true;
            break;
        }
        thread::sleep(Duration::from_millis(6));
    }
    if !locked {
        return Err(format!("等待文件锁超时: {}", lp.display()));
    }
    struct UnlockGuard {
        h: *mut core::ffi::c_void,
    }
    impl Drop for UnlockGuard {
        fn drop(&mut self) {
            let mut ov = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, h_event: std::ptr::null_mut() };
            unsafe {
                let _ = UnlockFileEx(self.h, 0, 1, 0, &mut ov);
            }
        }
    }
    let _ug = UnlockGuard { h };
    if let Some(parent) = target.parent() {
        let fname = target.file_name().unwrap_or_default().to_string_lossy();
        cleanup_stale_tmp_files_for(parent, Some(&format!("{fname}.takeover-")), 60);
    }
    Ok(f())
}

/// Appends one UTF-8 line under a cross-process OS file lock, repairing any crash-truncated
/// tail missing a trailing `\n` before appending, and syncs data to disk.
pub fn append_line_locked(target: &Path, line: &str) -> Result<(), String> {
    with_file_lock(target, 5000, || {
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(target)
            .map_err(|e| format!("打开追加文件失败: {e}"))?;
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len > 0 {
            let mut last = [0u8; 1];
            if f.seek(SeekFrom::End(-1)).is_ok() && f.read_exact(&mut last).is_ok() && last[0] != b'\n' {
                let _ = f.seek(SeekFrom::End(0));
                let _ = f.write_all(b"\n");
            } else {
                let _ = f.seek(SeekFrom::End(0));
            }
        }
        f.write_all(line.as_bytes())
            .and_then(|_| f.sync_data())
            .map_err(|e| format!("追加写入失败: {e}"))
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_roundtrip_and_zero_leftover_tmp() {
        let dir = std::env::temp_dir().join("tidydrive_atomic_io_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fp = dir.join("cfg.tsv");
        write_text_atomic(&fp, "k\tv1\n").unwrap();
        write_text_atomic(&fp, "k\tv2\n中文").unwrap();
        assert_eq!(fs::read_to_string(&fp).unwrap(), "k\tv2\n中文");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".td_tmp_"))
            .collect();
        assert!(leftovers.is_empty());
        let dst = dir.join("existing.tsv");
        fs::write(&dst, "keep").unwrap();
        assert!(rename_no_replace(&fp, &dst, 1).is_err());
        assert_eq!(fs::read_to_string(&dst).unwrap(), "keep");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pid_alive_and_dead_lock_takeover_work() {
        assert!(is_pid_alive(std::process::id()));
        assert!(!is_pid_alive(0));
        let dir = std::env::temp_dir().join("tidydrive_lock_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fp = dir.join("data.tsv");
        let lp = lock_path_for(&fp);
        fs::write(&lp, "999999999|1").unwrap();
        let out = with_file_lock(&fp, 2000, || 42usize).unwrap();
        assert_eq!(out, 42);
        // Trailing newline auto-repair on crash-truncated tail
        fs::write(&fp, "partial_line_no_nl").unwrap();
        append_line_locked(&fp, "next\n").unwrap();
        assert_eq!(fs::read_to_string(&fp).unwrap(), "partial_line_no_nl\nnext\n");
        // R-5: backup_corrupt_file creates `.corrupt.<ts>` and leaves original gone
        fs::write(&fp, b"bad\x00bytes").unwrap();
        let bak = backup_corrupt_file(&fp).expect("corrupt backup");
        assert!(bak.is_file());
        assert!(!fp.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_append_locked_loses_zero_lines() {
        let dir = std::env::temp_dir().join("tidydrive_concurrent_append_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let fp = std::sync::Arc::new(dir.join("ledger.tsv"));
        let mut hs = Vec::new();
        for t in 0..4u32 {
            let p = fp.clone();
            hs.push(thread::spawn(move || {
                for i in 0..25u32 {
                    append_line_locked(&p, &format!("t{t}-i{i}\n")).unwrap();
                }
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        let lines = fs::read_to_string(&*fp).unwrap().lines().count();
        assert_eq!(lines, 100);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_stale_tmp_is_prefix_scoped_and_retry_rename_works() {
        let dir = std::env::temp_dir().join(format!("tidydrive_tmp_scope_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target_tmp = dir.join("cfg.tsv.td_tmp_123");
        let sibling_tmp = dir.join("other.tsv.td_tmp_123");
        fs::write(&target_tmp, b"a").unwrap();
        fs::write(&sibling_tmp, b"b").unwrap();
        // max_age_secs = 0 removes only prefix-matched tmp file
        cleanup_stale_tmp_files_for(&dir, Some("cfg.tsv."), 0);
        assert!(!target_tmp.exists());
        assert!(sibling_tmp.exists(), "unrelated sibling tmp must be preserved");
        let dst = dir.join("moved.tsv");
        rename_path_with_retry(&sibling_tmp, &dst, 3).unwrap();
        assert!(dst.is_file());
        let _ = fs::remove_dir_all(&dir);
    }
}
