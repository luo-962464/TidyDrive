//! Pure-Rust atomic file I/O, Windows transient lock retries, corrupt-file backup,
//! and cross-process `.lock` file locking with dead-PID takeover.
//!
//! Guarantees zero half-written TSV configs/indexes/ledgers on crash or multi-instance access.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const STILL_ACTIVE: u32 = 259;
const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_LOCK_VIOLATION: i32 = 33;

#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> *mut core::ffi::c_void;
    fn GetExitCodeProcess(h_process: *mut core::ffi::c_void, lp_exit_code: *mut u32) -> i32;
    fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
    fn MoveFileExW(lp_existing_file_name: *const u16, lp_new_file_name: *const u16, dw_flags: u32) -> i32;
}

fn to_wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn is_transient_win_err(err: &std::io::Error) -> bool {
    if let Some(code) = err.raw_os_error() {
        return matches!(code, ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION);
    }
    matches!(err.kind(), std::io::ErrorKind::PermissionDenied)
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

/// Checks whether a Windows PID is currently alive (best-effort; false on invalid/exited PID).
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        // Access denied implies process exists under another session; otherwise dead.
        return std::io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED);
    }
    let mut exit_code: u32 = 0;
    let ok = unsafe { GetExitCodeProcess(h, &mut exit_code) } != 0;
    unsafe { CloseHandle(h) };
    ok && exit_code == STILL_ACTIVE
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

/// Renames `src` -> `dst` retrying Windows transient AV/indexer sharing locks with exponential backoff.
pub fn rename_path_with_retry(src: &Path, dst: &Path, max_retries: u32) -> Result<(), String> {
    let mut delay_ms = 15u64;
    let mut last_err = String::new();
    for attempt in 0..=max_retries {
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) => {
                // On Windows, `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH` handles
                // read-replace cleanly if standard rename hit existing target semantics.
                let w_src = to_wide(src.as_os_str());
                let w_dst = to_wide(dst.as_os_str());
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
                last_err = format!("{e} / {os_err}");
                if attempt < max_retries && (is_transient_win_err(&e) || is_transient_win_err(&os_err)) {
                    thread::sleep(Duration::from_millis(delay_ms));
                    delay_ms = (delay_ms * 2).min(240);
                    continue;
                }
                break;
            }
        }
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

/// Backs up a corrupt config/TSV file as `<name>.corrupt.<ts>` so user data is never silently discarded.
pub fn backup_corrupt_file(path: &Path) -> Option<PathBuf> {
    if !path.is_file() {
        return None;
    }
    let parent = path.parent()?;
    let fname = path.file_name()?.to_string_lossy();
    let bak = parent.join(format!("{fname}.corrupt.{}", now_secs()));
    if fs::rename(path, &bak).is_ok() {
        Some(bak)
    } else {
        None
    }
}

fn lock_path_for(target: &Path) -> PathBuf {
    let fname = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!("{fname}.lock"))
}

fn try_take_over_dead_lock(lock_path: &Path) -> bool {
    let meta = match fs::metadata(lock_path) {
        Ok(m) => m,
        Err(_) => return false,
    };
    let age_secs = SystemTime::now()
        .duration_since(meta.modified().unwrap_or(SystemTime::now()))
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let txt = fs::read_to_string(lock_path).unwrap_or_default();
    let pid = txt
        .split('|')
        .next()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);

    // R-5: NEVER force-steal a lock held by an alive PID! Only take over dead PIDs or corrupt/empty
    // lock files after a 15-second grace period (protecting a freshly created lock mid-write).
    let is_dead = if pid > 0 { !is_pid_alive(pid) } else { age_secs >= 15 };
    if !is_dead {
        return false;
    }
    // Atomic claim file (`create_new`) prevents two racers from both renaming a newly acquired live lock.
    let claim = lock_path.with_file_name(format!(
        "{}.claim",
        lock_path.file_name().unwrap_or_default().to_string_lossy(),
    ));
    let Ok(mut cf) = OpenOptions::new().write(true).create_new(true).open(&claim) else {
        return false;
    };
    let _ = write!(cf, "{}", std::process::id());
    drop(cf);
    struct ClaimGuard(PathBuf);
    impl Drop for ClaimGuard {
        fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
    }
    let _cg = ClaimGuard(claim);

    // Re-read lock content strictly under claim before removing/renaming
    let txt2 = fs::read_to_string(lock_path).unwrap_or_default();
    let pid2 = txt2.split('|').next().and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(0);
    if pid2 > 0 && is_pid_alive(pid2) {
        return false;
    }
    if pid2 == 0 && !txt2.trim().is_empty() && age_secs < 15 {
        return false;
    }
    let tag = crate::sha256::sha256_hex(&now_nanos().to_le_bytes());
    let takeover = lock_path.with_file_name(format!(
        "{}.takeover-{}",
        lock_path.file_name().unwrap_or_default().to_string_lossy(),
        &tag[..12]
    ));
    if fs::rename(lock_path, &takeover).is_ok() {
        let _ = fs::remove_file(&takeover);
        true
    } else {
        false
    }
}

/// Acquires an exclusive advisory `.lock` file next to `target` (with dead-PID takeover) and runs `f`.
pub fn with_file_lock<T, F: FnOnce() -> T>(target: &Path, timeout_ms: u64, f: F) -> Result<T, String> {
    if let Some(parent) = target.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let lp = lock_path_for(target);
    let my_pid = std::process::id();
    let start = Instant::now();
    let deadline = Duration::from_millis(timeout_ms.max(200));
    let mut held: Option<File> = None;

    while start.elapsed() < deadline {
        match OpenOptions::new().write(true).create_new(true).open(&lp) {
            Ok(mut lf) => {
                let _ = write!(lf, "{my_pid}|{}", now_secs());
                let _ = lf.flush();
                held = Some(lf);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if try_take_over_dead_lock(&lp) {
                    continue;
                }
                thread::sleep(Duration::from_millis(12));
            }
            Err(e) if is_transient_win_err(&e) => {
                thread::sleep(Duration::from_millis(12));
            }
            Err(e) => return Err(format!("获取文件锁失败: {e}")),
        }
    }
    let _guard = held.ok_or_else(|| format!("等待文件锁超时: {}", lp.display()))?;
    struct LockGuard(PathBuf, u32);
    impl Drop for LockGuard {
        fn drop(&mut self) {
            // R-5: verify PID ownership before removing lock file so we never delete another owner's lock
            if let Ok(txt) = fs::read_to_string(&self.0) {
                let owner = txt.split('|').next().and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(0);
                if owner == self.1 {
                    let _ = fs::remove_file(&self.0);
                }
            }
        }
    }
    let _rm = LockGuard(lp, my_pid);
    Ok(f())
}

/// Appends one UTF-8 line under a cross-process file lock and syncs data to disk.
pub fn append_line_locked(target: &Path, line: &str) -> Result<(), String> {
    with_file_lock(target, 5000, || {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(target)
            .map_err(|e| format!("打开追加文件失败: {e}"))?;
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
        assert!(!lp.exists());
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
