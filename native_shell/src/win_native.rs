//! Pure Rust native Win32 storage engine (zero Python, zero external DLLs).
//!
//! Milestone 1 of P2 migration:
//! - Drive enumeration & exact capacity via GetLogicalDrives / GetDriveTypeW / GetDiskFreeSpaceExW
//! - Recycle Bin stats via SHQueryRecycleBinW
//! - Fast recursive directory sizing via Win32 FindFirstFileExW (skipping reparse points)

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::Instant;

use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, MAX_PATH};
use windows_sys::Win32::Storage::FileSystem::{
    FindClose, FindFirstFileExW, FindNextFileW, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDrives, FindExInfoBasic, FindExSearchNameMatch, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FIND_FIRST_EX_LARGE_FETCH, WIN32_FIND_DATAW,
};
use windows_sys::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};

#[link(name = "kernel32")]
extern "system" {
    fn GetVolumeInformationW(
        lp_root_path_name: *const u16,
        lp_volume_name_buffer: *mut u16,
        n_volume_name_size: u32,
        lp_volume_serial_number: *mut u32,
        lp_maximum_component_length: *mut u32,
        lp_file_system_flags: *mut u32,
        lp_file_system_name_buffer: *mut u16,
        n_file_system_name_size: u32,
    ) -> i32;
}

#[allow(dead_code)]
pub fn get_volume_filesystem(drive: &str) -> Option<String> {
    let d = drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    if d.len() != 2 || !d.ends_with(':') {
        return None;
    }
    let root: Vec<u16> = format!("{d}\\\0").encode_utf16().collect();
    let mut fs_buf = [0u16; 64];
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_buf.as_mut_ptr(),
            fs_buf.len() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    let end = fs_buf.iter().position(|&c| c == 0).unwrap_or(fs_buf.len());
    let name = String::from_utf16_lossy(&fs_buf[..end]).trim().to_string();
    if name.is_empty() { None } else { Some(name) }
}

const DRIVE_FIXED: u32 = 3;

#[derive(Debug, Clone)]
pub struct VolumeStats {
    pub drive: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub used_pct: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct RecycleBinStats {
    pub items: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy)]
pub struct DirMeasure {
    pub total_bytes: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub elapsed_us: u128,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn extended_win_pattern(cur: &str) -> Vec<u16> {
    let raw = if cur.ends_with('\\') {
        format!("{cur}*")
    } else {
        format!("{cur}\\*")
    };
    let wide_len = raw.encode_utf16().count();
    let final_s = if wide_len >= 240 && !raw.starts_with(r"\\?\") && raw.len() >= 3 && raw.as_bytes()[1] == b':' {
        format!(r"\\?\{}", raw.replace('/', "\\"))
    } else {
        raw
    };
    to_wide_null(&final_s)
}

pub fn list_fixed_drives() -> Vec<String> {
    let mut out = Vec::new();
    let mask = unsafe { GetLogicalDrives() };
    for i in 0..26u32 {
        if (mask & (1 << i)) != 0 {
            let letter = (b'A' + i as u8) as char;
            let root = format!("{letter}:\\");
            let wroot = to_wide_null(&root);
            let dtype = unsafe { GetDriveTypeW(wroot.as_ptr()) };
            if dtype == DRIVE_FIXED {
                out.push(format!("{letter}:"));
            }
        }
    }
    out
}

pub fn get_volume_stats(drive: &str) -> Option<VolumeStats> {
    let drv = drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    let root = if drv.ends_with(':') {
        format!("{drv}\\")
    } else {
        format!("{drv}:\\")
    };
    let wroot = to_wide_null(&root);
    let mut avail: u64 = 0;
    let mut total: u64 = 0;
    let mut free: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wroot.as_ptr(),
            &mut avail as *mut u64,
            &mut total as *mut u64,
            &mut free as *mut u64,
        )
    };
    if ok == 0 || total == 0 {
        return None;
    }
    let eff_free = avail.min(free);
    let used = total.saturating_sub(eff_free);
    let used_pct = ((used as f64 / total as f64) * 1000.0).round() / 10.0;
    Some(VolumeStats {
        drive: root.trim_end_matches('\\').to_string(),
        total_bytes: total,
        free_bytes: eff_free,
        used_bytes: used,
        used_pct,
    })
}

pub fn query_recycle_bin(drive: Option<&str>) -> Option<RecycleBinStats> {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    let hr = if let Some(d) = drive {
        let root = format!("{}\\", d.trim().trim_end_matches(&['\\', '/'][..]));
        let wroot = to_wide_null(&root);
        unsafe { SHQueryRecycleBinW(wroot.as_ptr(), &mut info) }
    } else {
        unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut info) }
    };
    if hr != 0 {
        return None;
    }
    Some(RecycleBinStats {
        items: info.i64NumItems.max(0) as u64,
        bytes: info.i64Size.max(0) as u64,
    })
}

/// Fast non-reparse-following Win32 FindFirstFileExW tree sizing.
pub fn measure_dir_fast(root: &Path, max_entries: u64) -> DirMeasure {
    let start = Instant::now();
    let mut stack = vec![root.to_string_lossy().into_owned()];
    let mut total_bytes: u64 = 0;
    let mut file_count: u64 = 0;
    let mut dir_count: u64 = 0;
    let mut visited: u64 = 0;

    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    while let Some(cur) = stack.pop() {
        if visited >= max_entries {
            break;
        }
        let wpat = extended_win_pattern(&cur);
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
                    if is_dir {
                        dir_count += 1;
                        let child = if cur.ends_with('\\') {
                            format!("{cur}{name}")
                        } else {
                            format!("{cur}\\{name}")
                        };
                        stack.push(child);
                    } else {
                        let sz = ((data.nFileSizeHigh as u64) << 32) | (data.nFileSizeLow as u64);
                        total_bytes = total_bytes.saturating_add(sz);
                        file_count += 1;
                    }
                }
            }
            if visited >= max_entries {
                break;
            }
            let next = unsafe { FindNextFileW(h, &mut data) };
            if next == 0 {
                break;
            }
        }
        unsafe { FindClose(h) };
    }

    DirMeasure {
        total_bytes,
        file_count,
        dir_count,
        elapsed_us: start.elapsed().as_micros(),
    }
}

/// Returns physical disk number (`0`, `1`, ...) via `IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS` (`0x00560000`).
pub fn get_volume_disk_number(drive: &str) -> Option<u32> {
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            sa: *const core::ffi::c_void,
            disp: u32,
            flags: u32,
            tmpl: *mut core::ffi::c_void,
        ) -> *mut core::ffi::c_void;
        fn DeviceIoControl(
            h: *mut core::ffi::c_void,
            code: u32,
            in_buf: *const core::ffi::c_void,
            in_sz: u32,
            out_buf: *mut core::ffi::c_void,
            out_sz: u32,
            ret: *mut u32,
            ov: *mut core::ffi::c_void,
        ) -> i32;
        fn CloseHandle(h: *mut core::ffi::c_void) -> i32;
    }
    const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
    const ERROR_MORE_DATA: u32 = 234;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> u32;
    }
    let drv = drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    let d_norm = if drv.ends_with(':') { drv } else { format!("{drv}:") };
    let vol_path = format!(r"\\.\{d_norm}");
    let wpath = to_wide_null(&vol_path);
    let h = unsafe { CreateFileW(wpath.as_ptr(), 0, 3, std::ptr::null(), 3, 0, std::ptr::null_mut()) };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return None;
    }
    let mut buf = vec![0u8; 256];
    let mut ret = 0u32;
    let mut ok = 0i32;
    for _ in 0..4 {
        ok = unsafe {
            DeviceIoControl(
                h,
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                std::ptr::null(),
                0,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                buf.len() as u32,
                &mut ret,
                std::ptr::null_mut(),
            )
        };
        if ok != 0 {
            break;
        }
        if unsafe { GetLastError() } == ERROR_MORE_DATA && buf.len() < 65_536 {
            buf.resize(buf.len() * 4, 0);
        } else {
            break;
        }
    }
    unsafe { CloseHandle(h) };
    if ok != 0 && ret >= 16 {
        let count = u32::from_le_bytes(buf[0..4].try_into().ok()?);
        if count > 0 {
            return Some(u32::from_le_bytes(buf[8..12].try_into().ok()?));
        }
    }
    None
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct RecommendedDrive {
    pub drive: String,
    pub disk_number: Option<u32>,
    pub is_separate_physical: bool,
    pub free_bytes: u64,
}

/// Prefers non-C drives on separate physical disks first, sorted by free space descending.
pub fn suggest_preferred_migration_drives(drives: &[String]) -> Vec<RecommendedDrive> {
    let c_disk = get_volume_disk_number("C:");
    let mut recs: Vec<RecommendedDrive> = drives
        .iter()
        .filter(|d| !d.eq_ignore_ascii_case("C:"))
        .map(|d| {
            let disk_number = get_volume_disk_number(d);
            let is_separate_physical = match (c_disk, disk_number) {
                (Some(cd), Some(dd)) => cd != dd,
                _ => false,
            };
            let free_bytes = get_volume_stats(d).map(|v| v.free_bytes).unwrap_or(0);
            RecommendedDrive {
                drive: d.to_uppercase(),
                disk_number,
                is_separate_physical,
                free_bytes,
            }
        })
        .collect();
    recs.sort_by(|a, b| {
        b.is_separate_physical
            .cmp(&a.is_separate_physical)
            .then_with(|| b.free_bytes.cmp(&a.free_bytes))
    });
    recs
}

/// Detects launching directly inside an un-extracted WinRAR/7z/Explorer ZIP temp directory.
#[allow(dead_code)]
pub fn is_running_from_archive_temp() -> Option<String> {
    let exe = std::env::current_exe().ok()?.to_string_lossy().into_owned();
    let low = exe.to_lowercase().replace('/', "\\");
    let markers = ["\\rar$", "\\7zo", "\\wz", "\\inetcache\\", "\\appdata\\local\\temp\\temp", ".zip\\"];
    if markers.iter().any(|m| low.contains(m)) {
        Some(exe)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_fixed_drives_and_reads_c_stats() {
        let t0 = Instant::now();
        let drives = list_fixed_drives();
        assert!(!drives.is_empty(), "expected at least one fixed drive");
        let stats = get_volume_stats(&drives[0]).expect("volume stats should succeed");
        let elapsed_us = t0.elapsed().as_micros();
        assert!(stats.total_bytes > 0);
        println!(
            "NATIVE_WIN32_OVERVIEW: drives={:?} {}={:.1}/{:.1}GB ({}%) elapsed={}us",
            drives,
            stats.drive,
            stats.used_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            stats.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
            stats.used_pct,
            elapsed_us
        );
    }

    #[test]
    fn queries_recycle_bin_and_measures_src_dir() {
        let rb = query_recycle_bin(Some("C:")).expect("SHQueryRecycleBinW should succeed");
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let m = measure_dir_fast(&src_dir, 10_000);
        assert!(m.file_count >= 3);
        println!(
            "NATIVE_MEASURE: rb_items={} rb_bytes={} src_files={} src_bytes={} elapsed={}us",
            rb.items, rb.bytes, m.file_count, m.total_bytes, m.elapsed_us
        );
    }
}
