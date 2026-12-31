//! Pure-Rust zero-dependency NTFS `$MFT` direct kernel reader + USN Journal detector.
//!
//! Matches Python `engines/ntfs_mft_scanner.py` natively in Win32 + Rust:
//! - Queries volume NTFS parameters (`FSCTL_GET_NTFS_VOLUME_DATA`) & USN Journal (`FSCTL_QUERY_USN_JOURNAL`)
//! - Streams raw `$MFT` data runs sequentially with Update Sequence Array (USA) fixup
//! - Aggregates exact volume-wide categories, root child folders, large files, and fast search hits
//! - Gracefully falls back / reports `AdminRequired` when running without elevation (`pro::is_process_elevated`)

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::time::Instant;

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    ReadFile, SetFilePointerEx, FILE_BEGIN, FILE_FLAG_SEQUENTIAL_SCAN, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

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
}

use crate::engine::{self, BreakdownItem, DriveBreakdown, LargeFileItem, SegmentData};
use crate::pro;
use crate::win_native::{self, VolumeStats};

const GENERIC_READ: u32 = 0x8000_0000;
const FSCTL_GET_NTFS_VOLUME_DATA: u32 = 0x0009_0064;
const FSCTL_GET_NTFS_FILE_RECORD: u32 = 0x0009_0068;
const FSCTL_QUERY_USN_JOURNAL: u32 = 0x0009_00F4;
const FSCTL_READ_USN_JOURNAL: u32 = 0x0009_00BB;

const MFT_FLAG_IN_USE: u16 = 0x0001;
const MFT_FLAG_DIRECTORY: u16 = 0x0002;
const ATTR_STD_INFO: u32 = 0x10;
const ATTR_FILE_NAME: u32 = 0x30;
const ATTR_DATA: u32 = 0x80;
const ATTR_END: u32 = 0xFFFF_FFFF;
const ROOT_FRN: u64 = 5;
const FIRST_USER_FRN: u64 = 24;

#[inline]
fn filetime_to_unix_secs(ft: u64) -> u64 {
    const EPOCH_DIFF_100NS: u64 = 116_444_736_000_000_000;
    ft.saturating_sub(EPOCH_DIFF_100NS) / 10_000_000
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

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Launches another copy of the current executable with UAC elevation (`runas`) so `$MFT` works immediately.
pub fn relaunch_as_admin() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径: {e}"))?;
    let op = to_wide("runas");
    let file = to_wide(&exe.to_string_lossy());
    let dir = exe.parent().map(|p| to_wide(&p.to_string_lossy()));
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            dir.as_ref().map(|d| d.as_ptr()).unwrap_or(std::ptr::null()),
            1, // SW_SHOWNORMAL
        )
    };
    if rc <= 32 {
        return Err("已取消管理员授权或提权启动失败".into());
    }
    Ok(())
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct UsnStatus {
    pub active: bool,
    pub journal_id: u64,
    pub first_usn: i64,
    pub next_usn: i64,
    pub max_size_bytes: u64,
    pub note: String,
}

pub fn query_usn_status(drive: &str) -> UsnStatus {
    let d = drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    let vol_path = format!(r"\\.\{d}");
    let wp = to_wide(&vol_path);
    let h = unsafe {
        CreateFileW(
            wp.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return UsnStatus {
            active: false,
            journal_id: 0,
            first_usn: 0,
            next_usn: 0,
            max_size_bytes: 0,
            note: if pro::is_process_elevated() { "无法打开卷句柄（非 NTFS 或权限受限）".into() } else { "标准用户模式（需管理员提权直读卷句柄）".into() },
        };
    }
    let mut buf = [0u8; 64];
    let mut ret = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            h,
            FSCTL_QUERY_USN_JOURNAL,
            std::ptr::null(),
            0,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            buf.len() as u32,
            &mut ret,
            std::ptr::null_mut(),
        )
    };
    unsafe { CloseHandle(h) };
    if ok == 0 || ret < 48 {
        return UsnStatus { active: false, journal_id: 0, first_usn: 0, next_usn: 0, max_size_bytes: 0, note: "USN Journal 未启用".into() };
    }
    let jid = u64::from_le_bytes(buf[0..8].try_into().unwrap_or([0; 8]));
    let first_usn = i64::from_le_bytes(buf[8..16].try_into().unwrap_or([0; 8]));
    let next_usn = i64::from_le_bytes(buf[16..24].try_into().unwrap_or([0; 8]));
    let max_sz = u64::from_le_bytes(buf[40..48].try_into().unwrap_or([0; 8]));
    UsnStatus {
        active: true,
        journal_id: jid,
        first_usn,
        next_usn,
        max_size_bytes: max_sz,
        note: format!("USN 运行中 (ID 0x{jid:x} · NextUSN {next_usn})"),
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct UsnDeltaRecord {
    pub frn: u64,
    pub parent_frn: u64,
    pub usn: i64,
    pub reason: u32,
    pub file_attrs: u32,
    pub name: String,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct UsnDeltaResult {
    pub journal_id: u64,
    pub next_usn: i64,
    pub records: Vec<UsnDeltaRecord>,
    pub needs_full_rescan: bool,
}

/// Reads incremental NTFS change events via `FSCTL_READ_USN_JOURNAL` (V0 records).
/// Signals `needs_full_rescan = true` if the Journal ID changed or `start_usn` wrapped past `first_usn`.
#[allow(dead_code)]
pub fn read_usn_journal_deltas(
    drive: &str,
    expected_journal_id: u64,
    start_usn: i64,
    max_records: usize,
) -> Result<UsnDeltaResult, String> {
    let status = query_usn_status(drive);
    if !status.active {
        return Err(status.note);
    }
    if expected_journal_id != 0 && (status.journal_id != expected_journal_id || start_usn < status.first_usn) {
        return Ok(UsnDeltaResult {
            journal_id: status.journal_id,
            next_usn: status.next_usn,
            records: Vec::new(),
            needs_full_rescan: true,
        });
    }
    let d = drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    let vol_path = format!(r"\\.\{d}");
    let wp = to_wide(&vol_path);
    let h = unsafe {
        CreateFileW(
            wp.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err("无法打开卷句柄（需管理员权限）".into());
    }
    #[repr(C)]
    struct ReadUsnJournalDataV0 {
        start_usn: i64,
        reason_mask: u32,
        return_only_on_close: u32,
        timeout: u64,
        bytes_to_wait_for: u64,
        usn_journal_id: u64,
    }
    let mut cur_usn = start_usn.max(status.first_usn);
    let mut records = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    while records.len() < max_records && cur_usn < status.next_usn {
        let req = ReadUsnJournalDataV0 {
            start_usn: cur_usn,
            reason_mask: 0xFFFF_FFFF,
            return_only_on_close: 0,
            timeout: 0,
            bytes_to_wait_for: 0,
            usn_journal_id: status.journal_id,
        };
        let mut ret = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                h,
                FSCTL_READ_USN_JOURNAL,
                &req as *const _ as *const core::ffi::c_void,
                core::mem::size_of::<ReadUsnJournalDataV0>() as u32,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                buf.len() as u32,
                &mut ret,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || ret < 8 {
            break;
        }
        let next = i64::from_le_bytes(buf[0..8].try_into().unwrap_or([0; 8]));
        if ret == 8 || next <= cur_usn {
            cur_usn = next.max(cur_usn);
            break;
        }
        let mut off = 8usize;
        while off + 60 <= ret as usize && records.len() < max_records {
            let rec_len = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap_or([0; 4])) as usize;
            if rec_len < 60 || off + rec_len > ret as usize {
                break;
            }
            let frn = u64::from_le_bytes(buf[off + 8..off + 16].try_into().unwrap_or([0; 8])) & 0x0000_FFFF_FFFF_FFFF;
            let parent_frn = u64::from_le_bytes(buf[off + 16..off + 24].try_into().unwrap_or([0; 8])) & 0x0000_FFFF_FFFF_FFFF;
            let usn = i64::from_le_bytes(buf[off + 24..off + 32].try_into().unwrap_or([0; 8]));
            let reason = u32::from_le_bytes(buf[off + 40..off + 44].try_into().unwrap_or([0; 4]));
            let file_attrs = u32::from_le_bytes(buf[off + 52..off + 56].try_into().unwrap_or([0; 4]));
            let fname_len = u16::from_le_bytes(buf[off + 56..off + 58].try_into().unwrap_or([0; 2])) as usize;
            let fname_off = u16::from_le_bytes(buf[off + 58..off + 60].try_into().unwrap_or([0; 2])) as usize;
            let name = if off + fname_off + fname_len <= off + rec_len && fname_len % 2 == 0 {
                let u16s: Vec<u16> = buf[off + fname_off..off + fname_off + fname_len]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&u16s)
            } else {
                String::new()
            };
            records.push(UsnDeltaRecord { frn, parent_frn, usn, reason, file_attrs, name });
            off += rec_len;
        }
        cur_usn = next;
    }
    unsafe { CloseHandle(h) };
    Ok(UsnDeltaResult {
        journal_id: status.journal_id,
        next_usn: cur_usn,
        records,
        needs_full_rescan: false,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMftRecord {
    pub frn: u64,
    pub parent_frn: u64,
    pub is_dir: bool,
    pub name: String,
    pub size_bytes: u64,
    pub mtime_secs: u64,
    pub data_runs: Vec<(Option<i64>, u64)>,
}

/// Zero-allocation in-place NTFS Update Sequence Array (USA) fixup.
pub fn apply_usa_fixup_in_place(buf: &mut [u8], sector_size: usize) -> bool {
    if buf.len() < 48 || &buf[..4] != b"FILE" || sector_size < 512 {
        return false;
    }
    let usa_off = u16::from_le_bytes([buf[4], buf[5]]) as usize;
    let usa_cnt = u16::from_le_bytes([buf[6], buf[7]]) as usize;
    if usa_cnt < 2 || usa_off < 42 || usa_off + usa_cnt * 2 > buf.len() {
        return true;
    }
    let usn0 = buf[usa_off];
    let usn1 = buf[usa_off + 1];
    let sectors = (usa_cnt - 1).min(buf.len() / sector_size);
    for idx in 1..=sectors {
        let tail = idx * sector_size - 2;
        if tail + 2 > buf.len() {
            break;
        }
        if buf[tail] != usn0 || buf[tail + 1] != usn1 {
            return false;
        }
        let fix = usa_off + idx * 2;
        buf[tail] = buf[fix];
        buf[tail + 1] = buf[fix + 1];
    }
    true
}

#[allow(dead_code)]
pub fn apply_usa_fixup(raw: &[u8], sector_size: usize) -> Option<Vec<u8>> {
    let mut buf = raw.to_vec();
    if apply_usa_fixup_in_place(&mut buf, sector_size) { Some(buf) } else { None }
}

pub fn parse_ntfs_data_runs(run_bytes: &[u8]) -> Vec<(Option<i64>, u64)> {
    let mut runs = Vec::new();
    let mut i = 0usize;
    let mut cur_lcn: i64 = 0;
    while i < run_bytes.len() {
        let hdr = run_bytes[i];
        i += 1;
        if hdr == 0 {
            break;
        }
        let len_sz = (hdr & 0x0F) as usize;
        let off_sz = ((hdr >> 4) & 0x0F) as usize;
        if len_sz == 0 || len_sz > 8 || off_sz > 8 || i + len_sz + off_sz > run_bytes.len() {
            break;
        }
        let mut count_b = [0u8; 8];
        count_b[..len_sz].copy_from_slice(&run_bytes[i..i + len_sz]);
        let cluster_count = u64::from_le_bytes(count_b);
        i += len_sz;
        if off_sz == 0 {
            runs.push((None, cluster_count));
        } else {
            let sign = (run_bytes[i + off_sz - 1] & 0x80) != 0;
            let mut off_b = [if sign { 0xFF } else { 0x00 }; 8];
            off_b[..off_sz].copy_from_slice(&run_bytes[i..i + off_sz]);
            let delta = i64::from_le_bytes(off_b);
            i += off_sz;
            cur_lcn = cur_lcn.saturating_add(delta);
            if cur_lcn >= 0 && cluster_count > 0 {
                runs.push((Some(cur_lcn), cluster_count));
            }
        }
    }
    runs
}

pub fn parse_mft_record_in_place(buf: &mut [u8], sector_size: usize, fallback_frn: u64, need_runs: bool) -> Option<ParsedMftRecord> {
    if !apply_usa_fixup_in_place(buf, sector_size) || buf.len() < 48 {
        return None;
    }
    let first_attr = u16::from_le_bytes([buf[20], buf[21]]) as usize;
    let flags = u16::from_le_bytes([buf[22], buf[23]]);
    if (flags & MFT_FLAG_IN_USE) == 0 {
        return None;
    }
    let frn = if first_attr >= 48 {
        u32::from_le_bytes(buf[44..48].try_into().ok()?) as u64
    } else {
        fallback_frn
    };
    let is_dir = (flags & MFT_FLAG_DIRECTORY) != 0;

    let mut best_name = String::new();
    let mut best_rank = 99u8;
    let mut parent_frn = 0u64;
    let mut fn_real = 0u64;
    let mut mtime_secs = 0u64;
    let mut data_real: Option<u64> = None;
    let mut data_runs = Vec::new();

    let mut off = first_attr;
    while off > 0 && off + 16 <= buf.len() {
        let atype = u32::from_le_bytes(buf[off..off + 4].try_into().ok()?);
        let alen = u32::from_le_bytes(buf[off + 4..off + 8].try_into().ok()?) as usize;
        if atype == ATTR_END || alen < 16 || off + alen > buf.len() {
            break;
        }
        let non_res = buf[off + 8];
        let name_len = buf[off + 9];

        if atype == ATTR_STD_INFO && non_res == 0 && off + 24 <= buf.len() {
            let vlen = u32::from_le_bytes(buf[off + 16..off + 20].try_into().ok()?) as usize;
            let voff = u16::from_le_bytes(buf[off + 20..off + 22].try_into().ok()?) as usize;
            let vpos = off + voff;
            if vlen >= 16 && vpos + 16 <= off + alen {
                let ft = u64::from_le_bytes(buf[vpos + 8..vpos + 16].try_into().ok()?);
                mtime_secs = filetime_to_unix_secs(ft);
            }
        } else if atype == ATTR_FILE_NAME && non_res == 0 && off + 24 <= buf.len() {
            let vlen = u32::from_le_bytes(buf[off + 16..off + 20].try_into().ok()?) as usize;
            let voff = u16::from_le_bytes(buf[off + 20..off + 22].try_into().ok()?) as usize;
            let vpos = off + voff;
            if vlen >= 66 && vpos + 66 <= off + alen {
                let mut p_bytes = [0u8; 8];
                p_bytes[..6].copy_from_slice(&buf[vpos..vpos + 6]);
                let p_ref = u64::from_le_bytes(p_bytes);
                let real_sz = u64::from_le_bytes(buf[vpos + 48..vpos + 56].try_into().ok()?);
                let chars = buf[vpos + 64] as usize;
                let ns = buf[vpos + 65];
                let name_end = vpos + 66 + chars * 2;
                if chars > 0 && name_end <= off + alen {
                    let rank = match ns { 1 => 0, 3 => 1, 0 => 2, 2 => 3, _ => 4 };
                    if rank < best_rank {
                        let utf16: Vec<u16> = buf[vpos + 66..name_end]
                            .chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .collect();
                        best_name = String::from_utf16_lossy(&utf16);
                        best_rank = rank;
                        parent_frn = p_ref;
                        fn_real = real_sz;
                        if mtime_secs == 0 {
                            let ft = u64::from_le_bytes(buf[vpos + 16..vpos + 24].try_into().unwrap_or([0; 8]));
                            mtime_secs = filetime_to_unix_secs(ft);
                        }
                    }
                }
            }
        } else if atype == ATTR_DATA && name_len == 0 {
            if non_res == 0 && off + 24 <= buf.len() {
                let vlen = u32::from_le_bytes(buf[off + 16..off + 20].try_into().ok()?) as u64;
                data_real = Some(vlen);
            } else if non_res == 1 && off + 56 <= buf.len() {
                let attr_flags = u16::from_le_bytes(buf[off + 12..off + 14].try_into().ok()?);
                let run_off = u16::from_le_bytes(buf[off + 32..off + 34].try_into().ok()?) as usize;
                let alloc_sz = u64::from_le_bytes(buf[off + 40..off + 48].try_into().ok()?);
                let real_sz = u64::from_le_bytes(buf[off + 48..off + 56].try_into().ok()?);
                let effective = if (attr_flags & 0x8000) != 0 {
                    real_sz.min(alloc_sz)
                } else {
                    real_sz
                };
                data_real = Some(effective);
                if need_runs && off + run_off < off + alen {
                    data_runs = parse_ntfs_data_runs(&buf[off + run_off..off + alen]);
                }
            }
        }
        off += alen;
    }

    if best_name.is_empty() {
        return None;
    }
    Some(ParsedMftRecord {
        frn,
        parent_frn,
        is_dir,
        name: best_name,
        size_bytes: if is_dir { 0 } else { data_real.unwrap_or(fn_real) },
        mtime_secs,
        data_runs,
    })
}

pub fn parse_mft_record(raw: &[u8], sector_size: usize, fallback_frn: u64, need_runs: bool) -> Option<ParsedMftRecord> {
    let mut buf = raw.to_vec();
    parse_mft_record_in_place(&mut buf, sector_size, fallback_frn, need_runs)
}

#[allow(dead_code)]
pub struct MftVolumeIndex {
    pub drive: String,
    pub elapsed_ms: f64,
    pub record_count: u64,
    pub breakdown: DriveBreakdown,
    pub large_files: Vec<LargeFileItem>,
    pub index_entries: Vec<crate::store::IndexedEntry>,
    pub arena: Option<crate::arena_index::ArenaTree>,
    pub usn_journal: Option<(u64, i64)>,
}

/// Streams raw `$MFT` on NTFS drive (requires Admin UAC elevation) and computes near-100% breakdown.
pub fn scan_drive_mft(drive: &str) -> Result<MftVolumeIndex, String> {
    if !pro::is_process_elevated() {
        return Err("需要管理员权限才可直接读取 NTFS $MFT".into());
    }
    let t0 = Instant::now();
    let d = drive.trim().trim_end_matches(&['\\', '/'][..]).to_uppercase();
    let drv_norm = if d.ends_with(':') { d } else { format!("{d}:") };
    // Snapshot USN journal cursor BEFORE reading $MFT so any writes mid-scan replay safely on next delta sync!
    let pre_usn = {
        let u = query_usn_status(&drv_norm);
        if u.active && u.journal_id > 0 { Some((u.journal_id, u.next_usn)) } else { None }
    };
    let vol_stats = win_native::get_volume_stats(&drv_norm).ok_or("读取卷容量失败")?;
    let vol_path = format!(r"\\.\{drv_norm}");
    let wp = to_wide(&vol_path);
    let h = unsafe {
        CreateFileW(
            wp.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_SEQUENTIAL_SCAN,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Err("打开卷句柄失败（非 NTFS 或无权访问）".into());
    }

    let mut vdata = [0u8; 96];
    let mut ret = 0u32;
    let ok_vd = unsafe {
        DeviceIoControl(
            h,
            FSCTL_GET_NTFS_VOLUME_DATA,
            std::ptr::null(),
            0,
            vdata.as_mut_ptr() as *mut core::ffi::c_void,
            vdata.len() as u32,
            &mut ret,
            std::ptr::null_mut(),
        )
    };
    if ok_vd == 0 || ret < 72 {
        unsafe { CloseHandle(h) };
        return Err("非 NTFS 卷或无法获取卷结构".into());
    }
    let bytes_per_sector = u32::from_le_bytes([vdata[40], vdata[41], vdata[42], vdata[43]]) as usize;
    let bytes_per_cluster = u32::from_le_bytes([vdata[44], vdata[45], vdata[46], vdata[47]]) as u64;
    let bytes_per_record = u32::from_le_bytes([vdata[48], vdata[49], vdata[50], vdata[51]]) as usize;
    let mft_valid_len = i64::from_le_bytes([vdata[56], vdata[57], vdata[58], vdata[59], vdata[60], vdata[61], vdata[62], vdata[63]]).max(0) as u64;
    let mft_start_lcn = i64::from_le_bytes([vdata[64], vdata[65], vdata[66], vdata[67], vdata[68], vdata[69], vdata[70], vdata[71]]);
    if bytes_per_record < 512 || bytes_per_cluster == 0 {
        unsafe { CloseHandle(h) };
        return Err("无效的 NTFS 记录尺寸".into());
    }

    // Read FRN 0 ($MFT) to get exact data runs
    let in_frn: u64 = 0;
    let mut out_rec = vec![0u8; 16 + bytes_per_record];
    let mut rec_ret = 0u32;
    let ok_rec = unsafe {
        DeviceIoControl(
            h,
            FSCTL_GET_NTFS_FILE_RECORD,
            &in_frn as *const u64 as *const core::ffi::c_void,
            8,
            out_rec.as_mut_ptr() as *mut core::ffi::c_void,
            out_rec.len() as u32,
            &mut rec_ret,
            std::ptr::null_mut(),
        )
    };
    let mut runs = if ok_rec != 0 && rec_ret as usize >= 12 + bytes_per_record {
        parse_mft_record(&out_rec[12..12 + bytes_per_record], bytes_per_sector, 0, true)
            .map(|r| r.data_runs)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    if runs.is_empty() && mft_start_lcn > 0 {
        runs.push((Some(mft_start_lcn), mft_valid_len.div_ceil(bytes_per_cluster)));
    }

    let est_records = (mft_valid_len / bytes_per_record as u64).min(4_000_000) as usize;
    let mut dirs: Vec<Option<(u32, u64, String)>> = vec![None; est_records.max(64)];
    let mut files: Vec<(u64, u32, u64, u64, String)> = Vec::with_capacity(est_records / 2);

    // 32 MB double-buffered sequential reader overlaps disk I/O with parallel in-place USA fixup parsing.
    let chunk_bytes = ((32 * 1024 * 1024) / bytes_per_record).max(1) * bytes_per_record;
    let mut rem_valid = mft_valid_len;
    let mut frn_cursor: u64 = 0;
    let mut record_count: u64 = 0;
    let h_usize = h as usize;
    let (full_tx, full_rx) = std::sync::mpsc::sync_channel::<(Vec<u8>, usize, u64)>(1);
    let (empty_tx, empty_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(2);
    let _ = empty_tx.send(vec![0u8; chunk_bytes]);
    let _ = empty_tx.send(vec![0u8; chunk_bytes]);
    let reader_runs = runs.clone();
    std::thread::scope(|outer| {
        let reader_handle = outer.spawn(move || {
            let h_rd = h_usize as *mut core::ffi::c_void;
            let mut rem_v = rem_valid;
            let mut cur_frn = frn_cursor;
            for (lcn_opt, cl_count) in reader_runs {
                if rem_v == 0 { break; }
                let run_bytes = (cl_count * bytes_per_cluster).min(rem_v);
                let Some(lcn) = lcn_opt else {
                    cur_frn += run_bytes / bytes_per_record as u64;
                    rem_v -= run_bytes;
                    continue;
                };
                let mut disk_off = (lcn as u64 * bytes_per_cluster) as i64;
                let mut run_rem = run_bytes;
                while run_rem > 0 {
                    let to_read = (run_rem as usize).min(chunk_bytes);
                    let aligned = (to_read / bytes_per_sector) * bytes_per_sector;
                    if aligned < bytes_per_record { break; }
                    let Ok(mut buf) = empty_rx.recv() else { return; };
                    let mut new_pos: i64 = 0;
                    if unsafe { SetFilePointerEx(h_rd, disk_off, &mut new_pos, FILE_BEGIN) } == 0 { break; }
                    let mut did_read: u32 = 0;
                    if unsafe { ReadFile(h_rd, buf.as_mut_ptr(), aligned as u32, &mut did_read, std::ptr::null_mut()) } == 0 || did_read == 0 {
                        break;
                    }
                    let recs = (did_read as usize) / bytes_per_record;
                    if full_tx.send((buf, recs, cur_frn)).is_err() { return; }
                    cur_frn += recs as u64;
                    disk_off += did_read as i64;
                    run_rem = run_rem.saturating_sub(did_read as u64);
                    rem_v = rem_v.saturating_sub(did_read as u64);
                }
            }
        });
        while let Ok((mut io_buf, recs_in_chunk, base_chunk_frn)) = full_rx.recv() {
            let n_workers = if recs_in_chunk >= 4096 { 4usize } else { 1usize };
            if n_workers == 1 {
                for r_idx in 0..recs_in_chunk {
                    let slice = &mut io_buf[r_idx * bytes_per_record..(r_idx + 1) * bytes_per_record];
                    if let Some(rec) = parse_mft_record_in_place(slice, bytes_per_sector, base_chunk_frn + r_idx as u64, false) {
                        record_count += 1;
                        let idx = rec.frn as usize;
                        if rec.is_dir {
                            if idx >= dirs.len() { dirs.resize(idx + 4096, None); }
                            dirs[idx] = Some((rec.parent_frn as u32, rec.mtime_secs, rec.name));
                        } else if rec.frn >= FIRST_USER_FRN || rec.name.eq_ignore_ascii_case("pagefile.sys") || rec.name.eq_ignore_ascii_case("swapfile.sys") || rec.name.eq_ignore_ascii_case("hiberfil.sys") {
                            files.push((rec.frn, rec.parent_frn as u32, rec.size_bytes, rec.mtime_secs, rec.name));
                        }
                    }
                }
            } else {
                let per_w = recs_in_chunk.div_ceil(n_workers);
                let chunk_slice = &mut io_buf[..recs_in_chunk * bytes_per_record];
                let parts: Vec<(u64, Vec<(usize, u32, u64, String)>, Vec<(u64, u32, u64, u64, String)>)> = std::thread::scope(|sc| {
                    let mut handles = Vec::with_capacity(n_workers);
                    let mut rest = chunk_slice;
                    let mut cur_start = 0usize;
                    while !rest.is_empty() {
                        let take_r = per_w.min(recs_in_chunk - cur_start);
                        let (sub, tail) = rest.split_at_mut(take_r * bytes_per_record);
                        rest = tail;
                        let base_frn = base_chunk_frn + cur_start as u64;
                        cur_start += take_r;
                        handles.push(sc.spawn(move || {
                            let mut rc_n = 0u64;
                            let mut d_local = Vec::new();
                            let mut f_local = Vec::new();
                            for r_idx in 0..take_r {
                                let slice = &mut sub[r_idx * bytes_per_record..(r_idx + 1) * bytes_per_record];
                                if let Some(rec) = parse_mft_record_in_place(slice, bytes_per_sector, base_frn + r_idx as u64, false) {
                                    rc_n += 1;
                                    if rec.is_dir {
                                        d_local.push((rec.frn as usize, rec.parent_frn as u32, rec.mtime_secs, rec.name));
                                    } else if rec.frn >= FIRST_USER_FRN || rec.name.eq_ignore_ascii_case("pagefile.sys") || rec.name.eq_ignore_ascii_case("swapfile.sys") || rec.name.eq_ignore_ascii_case("hiberfil.sys") {
                                        f_local.push((rec.frn, rec.parent_frn as u32, rec.size_bytes, rec.mtime_secs, rec.name));
                                    }
                                }
                            }
                            (rc_n, d_local, f_local)
                        }));
                    }
                    handles.into_iter().filter_map(|jh| jh.join().ok()).collect()
                });
                for (rc_n, d_local, f_local) in parts {
                    record_count += rc_n;
                    for (idx, pfrn, mt, nm) in d_local {
                        if idx >= dirs.len() { dirs.resize(idx + 4096, None); }
                        dirs[idx] = Some((pfrn, mt, nm));
                    }
                    files.extend(f_local);
                }
            }
            let _ = empty_tx.send(io_buf);
        }
        let _ = reader_handle.join();
    });
    let _ = (&mut rem_valid, &mut frn_cursor);
    unsafe { CloseHandle(h) };

    // Memoize full path for each directory FRN -> instant O(1) lookup for files!
    let mut dir_paths: Vec<Option<String>> = vec![None; dirs.len()];
    if dir_paths.len() > ROOT_FRN as usize {
        dir_paths[ROOT_FRN as usize] = Some(format!("{drv_norm}\\"));
    }
    fn resolve_dir(idx: usize, dirs: &[Option<(u32, u64, String)>], cache: &mut [Option<String>], root: &str, depth: u8) -> Option<String> {
        if idx >= dirs.len() || depth > 40 { return None; }
        if let Some(p) = &cache[idx] { return Some(p.clone()); }
        let (pfrn, _, name) = dirs[idx].as_ref()?;
        if name.starts_with('$') && *pfrn as u64 == ROOT_FRN { return None; }
        let p_path = if *pfrn as u64 == ROOT_FRN {
            root.to_string()
        } else {
            resolve_dir(*pfrn as usize, dirs, cache, root, depth + 1)?
        };
        let full = if p_path.ends_with('\\') { format!("{p_path}{name}") } else { format!("{p_path}\\{name}") };
        cache[idx] = Some(full.clone());
        Some(full)
    }

    let root_prefix = format!("{drv_norm}\\");
    for i in 0..dirs.len() {
        if dirs[i].is_some() && dir_paths[i].is_none() {
            let _ = resolve_dir(i, &dirs, &mut dir_paths, &root_prefix, 0);
        }
    }

    // Build real-FRN ArenaTree directly from $MFT (ALL user files, NO 80k truncation & real mtime!).
    let mut arena = crate::arena_index::ArenaTree::new();
    if let Some((jid, nusn)) = pre_usn {
        arena.journal_id = jid;
        arena.next_usn = nusn;
    }
    let super_root = arena.add_node(0, crate::arena_index::NO_NODE, "", 0, true, 0);
    let drv_node = arena.add_node(ROOT_FRN, super_root, &drv_norm, 0, true, 0);
    let mut frn_to_arena: Vec<u32> = vec![crate::arena_index::NO_NODE; dirs.len()];
    if frn_to_arena.len() > ROOT_FRN as usize {
        frn_to_arena[ROOT_FRN as usize] = drv_node;
    }
    fn ensure_arena_dir(
        idx: usize,
        dirs: &[Option<(u32, u64, String)>],
        map: &mut [u32],
        arena: &mut crate::arena_index::ArenaTree,
        drv_node: u32,
        depth: u8,
    ) -> u32 {
        if idx >= dirs.len() || depth > 40 { return crate::arena_index::NO_NODE; }
        if map[idx] != crate::arena_index::NO_NODE { return map[idx]; }
        let Some((pfrn, mt, name)) = dirs[idx].as_ref() else { return crate::arena_index::NO_NODE; };
        if name.starts_with('$') && *pfrn as u64 == ROOT_FRN { return crate::arena_index::NO_NODE; }
        let nl = name.to_ascii_lowercase();
        if *pfrn as u64 == ROOT_FRN && (nl == "$recycle.bin" || nl == "system volume information") {
            return crate::arena_index::NO_NODE;
        }
        let parent_id = if *pfrn as u64 == ROOT_FRN {
            drv_node
        } else {
            ensure_arena_dir(*pfrn as usize, dirs, map, arena, drv_node, depth + 1)
        };
        if parent_id == crate::arena_index::NO_NODE { return crate::arena_index::NO_NODE; }
        let nid = arena.add_node(idx as u64, parent_id, name, 0, true, *mt);
        map[idx] = nid;
        nid
    }

    let mut sums = [0u64; 6];
    let mut root_buckets: HashMap<String, (bool, u64, u64, [u64; 6])> = HashMap::new();
    let mut large_heap: Vec<LargeFileItem> = Vec::new();
    let mut index_entries: Vec<crate::store::IndexedEntry> = Vec::new();
    let large_min = 100 * 1024 * 1024;

    for (f_frn, pfrn, sz, mt, name) in files {
        let dir_p = match dir_paths.get(pfrn as usize).and_then(|o| o.as_ref()) {
            Some(p) => p,
            None => continue,
        };
        let nl = name.to_lowercase();
        if nl == "$recycle.bin" || (pfrn as u64 == ROOT_FRN && name.starts_with('$')) {
            continue;
        }
        let full = if dir_p.ends_with('\\') { format!("{dir_p}{name}") } else { format!("{dir_p}\\{name}") };
        let full_low = full.to_lowercase();
        if full_low.contains("\\$recycle.bin\\") || full_low.contains("\\system volume information\\") {
            continue;
        }
        let parent_arena = if pfrn as u64 == ROOT_FRN {
            drv_node
        } else {
            ensure_arena_dir(pfrn as usize, &dirs, &mut frn_to_arena, &mut arena, drv_node, 0)
        };
        if parent_arena != crate::arena_index::NO_NODE {
            let _ = arena.add_node(f_frn, parent_arena, &name, sz, false, mt);
        }
        let cat = engine::classify_file_with_size(&full, sz);
        let ci = match cat {
            "system_reserved" => Some(0),
            "apps_archives" => Some(1),
            "dev_ai" => Some(2),
            "media_video" => Some(3),
            "docs_office" => Some(4),
            "cache_temp" => Some(5),
            _ => None,
        };
        if let Some(c) = ci {
            sums[c] = sums[c].saturating_add(sz);
        }
        let rel = full.strip_prefix(&root_prefix).unwrap_or(&full);
        let (top_name, is_dir) = match rel.split_once('\\') {
            Some((first, _)) => (first.to_string(), true),
            None => (rel.to_string(), false),
        };
        let ent = root_buckets.entry(top_name).or_insert((is_dir, 0, 0, [0; 6]));
        ent.1 = ent.1.saturating_add(sz);
        ent.2 += 1;
        if let Some(c) = ci {
            ent.3[c] = ent.3[c].saturating_add(sz);
        }
        if sz >= large_min {
            large_heap.push(LargeFileItem {
                name: name.clone(),
                path: full.clone(),
                size_bytes: sz,
                category_label: engine::category_display(cat),
            });
        }
        if index_entries.len() < 80_000 && sz >= 64 * 1024 {
            index_entries.push(crate::store::IndexedEntry {
                drive: drv_norm.clone(),
                size_bytes: sz,
                category: cat.to_string(),
                name,
                path: full,
                is_dir: false,
                mtime_secs: mt,
            });
        }
    }
    arena.recompute_subtree_sizes();
    if let Some(shard_fp) = crate::arena_index::ArenaTree::per_drive_snapshot_path(&drv_norm) {
        let _ = arena.save_bin(&shard_fp);
    }

    large_heap.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    large_heap.truncate(80);
    index_entries.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    index_entries.truncate(50_000);

    let mut items: Vec<BreakdownItem> = root_buckets
        .into_iter()
        .map(|(name, (is_dir, size_bytes, file_count, cat_sums))| {
            let pstr = format!("{root_prefix}{name}");
            let base_cat = engine::classify_file_with_size(&pstr, if is_dir { 0 } else { size_bytes });
            let base_hint = engine::infer_short_hint(&pstr);
            let mut cat = base_cat;
            let mut hint = base_hint;
            if is_dir && base_cat == "other_used" && size_bytes > 0 {
                if let Some((bi, &bb)) = cat_sums.iter().enumerate().max_by_key(|(_, &b)| b) {
                    if bb > 0 && (bb as f64) >= (size_bytes as f64) * 0.45 {
                        cat = match bi {
                            0 => "system_reserved",
                            1 => "apps_archives",
                            2 => "dev_ai",
                            3 => "media_video",
                            4 => "docs_office",
                            _ => "cache_temp",
                        };
                        hint = match bi {
                            0 => "内含系统相关文件，请谨慎操作",
                            1 => "内含大量安装包 / 压缩包 / 软件或游戏资源",
                            2 => "内含大量代码 / AI 模型 / 开发数据",
                            3 => "内含大量视频 / 图片 / 音频文件（$MFT 全量识别）",
                            4 => "内含大量文档 / 表格 / 演示或电子书",
                            _ => "内含大量临时文件 / 缓存或日志",
                        };
                    }
                }
            }
            BreakdownItem { name, path: pstr, is_dir, is_reparse: false, size_bytes, file_count, category: cat, hint }
        })
        .collect();
    items.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    items.truncate(30);

    let known: u64 = sums.iter().sum();
    let other_used = vol_stats.used_bytes.saturating_sub(known);
    let total_f = vol_stats.total_bytes.max(1) as f64;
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
        seg("other_used", "其它已用空间", other_used),
        seg("free", "可用空间", vol_stats.free_bytes),
    ];

    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let breakdown = DriveBreakdown { volume: VolumeStats { ..vol_stats }, segments, items, elapsed_ms };
    Ok(MftVolumeIndex {
        drive: drv_norm,
        elapsed_ms,
        record_count,
        breakdown,
        large_files: large_heap,
        index_entries,
        arena: if arena.len() > 2 { Some(arena) } else { None },
        usn_journal: pre_usn,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ntfs_data_runs_correctly() {
        // Run1: len=2(0x1000), off=2(+0x0020=32); Run2: len=1(0x05), off=1(-1 => 31)
        let runs = parse_ntfs_data_runs(&[0x22, 0x00, 0x10, 0x20, 0x00, 0x11, 0x05, 0xFF, 0x00]);
        assert_eq!(runs, vec![(Some(32), 0x1000), (Some(31), 5)]);
    }

    #[test]
    fn parses_synthetic_mft_file_record_with_usa_fixup() {
        let mut rec = vec![0u8; 1024];
        rec[0..4].copy_from_slice(b"FILE");
        rec[4..6].copy_from_slice(&48u16.to_le_bytes()); // USA offset
        rec[6..8].copy_from_slice(&3u16.to_le_bytes());  // USA count (USN + 2 sectors)
        rec[20..22].copy_from_slice(&56u16.to_le_bytes()); // first attr
        rec[22..24].copy_from_slice(&MFT_FLAG_IN_USE.to_le_bytes());
        rec[44..48].copy_from_slice(&123u32.to_le_bytes()); // frn = 123
        // USN bytes = 0xAA, 0xBB; real sector tails = 0x11, 0x22 & 0x33, 0x44
        rec[48..50].copy_from_slice(&[0xAA, 0xBB]);
        rec[50..52].copy_from_slice(&[0x11, 0x22]);
        rec[52..54].copy_from_slice(&[0x33, 0x44]);
        rec[510..512].copy_from_slice(&[0xAA, 0xBB]);
        rec[1022..1024].copy_from_slice(&[0xAA, 0xBB]);

        // Attr 1: $FILE_NAME ("demo.mp4", parent=5, Win32 ns=1) at offset 56
        let name: Vec<u16> = "demo.mp4".encode_utf16().collect();
        let vlen = 66 + name.len() * 2;
        let alen = (24 + vlen + 7) & !7;
        rec[56..60].copy_from_slice(&ATTR_FILE_NAME.to_le_bytes());
        rec[60..64].copy_from_slice(&(alen as u32).to_le_bytes());
        rec[56 + 16..56 + 20].copy_from_slice(&(vlen as u32).to_le_bytes());
        rec[56 + 20..56 + 22].copy_from_slice(&24u16.to_le_bytes());
        let vpos = 56 + 24;
        rec[vpos..vpos + 8].copy_from_slice(&5u64.to_le_bytes());
        rec[vpos + 64] = name.len() as u8;
        rec[vpos + 65] = 1; // Win32 namespace
        for (idx, ch) in name.iter().enumerate() {
            rec[vpos + 66 + idx * 2..vpos + 68 + idx * 2].copy_from_slice(&ch.to_le_bytes());
        }

        // Attr 2: Non-resident $DATA size = 98_765_432 at offset 56 + alen
        let d_off = 56 + alen;
        rec[d_off..d_off + 4].copy_from_slice(&ATTR_DATA.to_le_bytes());
        rec[d_off + 4..d_off + 8].copy_from_slice(&64u32.to_le_bytes());
        rec[d_off + 8] = 1; // non-resident
        rec[d_off + 32..d_off + 34].copy_from_slice(&56u16.to_le_bytes());
        rec[d_off + 48..d_off + 56].copy_from_slice(&98_765_432u64.to_le_bytes());
        rec[d_off + 56] = 0; // empty run list terminator
        rec[d_off + 64..d_off + 68].copy_from_slice(&ATTR_END.to_le_bytes());

        let parsed = parse_mft_record(&rec, 512, 123, true).expect("valid MFT record");
        assert_eq!(parsed.frn, 123);
        assert_eq!(parsed.parent_frn, 5);
        assert_eq!(parsed.name, "demo.mp4");
        assert_eq!(parsed.size_bytes, 98_765_432);
    }
}
