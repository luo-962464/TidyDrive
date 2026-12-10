"""Zero-dependency NTFS $MFT direct reader & record parser (Win32 ctypes + Python)."""

from __future__ import annotations

import ctypes
import os
import struct
import time
from collections import defaultdict
from ctypes import wintypes
from typing import Any

from .ntfs_journal import is_user_admin
from .win32_fast_scanner import classify_file_category

_GENERIC_READ = 0x80000000
_FILE_SHARE_READ = 0x00000001
_FILE_SHARE_WRITE = 0x00000002
_FILE_SHARE_DELETE = 0x00000004
_OPEN_EXISTING = 3
_FILE_FLAG_SEQUENTIAL_SCAN = 0x08000000
_INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value

_FSCTL_GET_NTFS_VOLUME_DATA = 0x00090064
_FSCTL_GET_NTFS_FILE_RECORD = 0x00090068

_MFT_FLAG_IN_USE = 0x0001
_MFT_FLAG_DIRECTORY = 0x0002

_ATTR_FILE_NAME = 0x30
_ATTR_DATA = 0x80
_ATTR_END = 0xFFFFFFFF

_ROOT_DIR_FRN = 5
_FIRST_USER_FRN = 24


def parse_ntfs_data_runs(run_bytes: bytes) -> list[tuple[int | None, int]]:
    """Decode NTFS mapping-pair run list into [(start_lcn_or_None, cluster_count), ...]."""
    runs: list[tuple[int | None, int]] = []
    i = 0
    cur_lcn = 0
    n = len(run_bytes)
    while i < n:
        header = run_bytes[i]
        i += 1
        if header == 0:
            break
        len_sz = header & 0x0F
        off_sz = (header >> 4) & 0x0F
        if len_sz == 0 or i + len_sz + off_sz > n:
            break
        cluster_count = int.from_bytes(run_bytes[i : i + len_sz], "little", signed=False)
        i += len_sz
        if off_sz == 0:
            runs.append((None, cluster_count))
        else:
            delta = int.from_bytes(run_bytes[i : i + off_sz], "little", signed=True)
            i += off_sz
            cur_lcn += delta
            if cur_lcn < 0 or cluster_count <= 0:
                continue
            runs.append((cur_lcn, cluster_count))
    return runs


def apply_usa_fixup(raw_rec: bytes | bytearray, sector_size: int = 512) -> bytearray | None:
    """Validate 'FILE' record magic and restore sector-end bytes using Update Sequence Array."""
    if len(raw_rec) < 48 or raw_rec[:4] != b"FILE":
        return None
    buf = bytearray(raw_rec)
    usa_off, usa_cnt = struct.unpack_from("<HH", buf, 4)
    if usa_cnt < 2 or usa_off < 42 or usa_off + usa_cnt * 2 > len(buf):
        return buf
    usn = buf[usa_off : usa_off + 2]
    sectors = min(usa_cnt - 1, len(buf) // sector_size)
    for idx in range(1, sectors + 1):
        tail_pos = idx * sector_size - 2
        if tail_pos + 2 > len(buf):
            break
        if buf[tail_pos : tail_pos + 2] != usn:
            return None
        fix_pos = usa_off + idx * 2
        buf[tail_pos : tail_pos + 2] = buf[fix_pos : fix_pos + 2]
    return buf


def parse_mft_record(
    raw_rec: bytes | bytearray,
    *,
    fallback_frn: int | None = None,
    need_data_runs: bool = False,
) -> dict[str, Any] | None:
    """Parse one 1024-byte NTFS MFT record into name, parent_frn, size, and flags."""
    buf = apply_usa_fixup(raw_rec)
    if buf is None:
        return None
    first_attr_off, flags = struct.unpack_from("<HH", buf, 20)
    if not (flags & _MFT_FLAG_IN_USE):
        return None

    rec_num = fallback_frn
    if first_attr_off >= 48 and len(buf) >= 48:
        rec_num = int(struct.unpack_from("<I", buf, 44)[0])
    is_dir = bool(flags & _MFT_FLAG_DIRECTORY)

    best_name = ""
    best_ns = 99
    parent_frn: int | None = None
    fn_real_size = 0
    fn_alloc_size = 0
    data_real_size: int | None = None
    data_alloc_size: int | None = None
    data_flags = 0
    data_runs: list[tuple[int | None, int]] = []

    off = first_attr_off
    rec_len = len(buf)
    while 0 < off <= rec_len - 16:
        attr_type, attr_len = struct.unpack_from("<II", buf, off)
        if attr_type == _ATTR_END or attr_len < 16 or off + attr_len > rec_len:
            break
        non_res = buf[off + 8]
        attr_name_len = buf[off + 9]
        attr_flags = struct.unpack_from("<H", buf, off + 12)[0]

        if attr_type == _ATTR_FILE_NAME and non_res == 0 and off + 24 <= rec_len:
            val_len, val_off = struct.unpack_from("<IH", buf, off + 16)
            vpos = off + val_off
            if val_len >= 66 and vpos + 66 <= off + attr_len:
                p_ref = struct.unpack_from("<Q", buf, vpos)[0] & 0x0000FFFFFFFFFFFF
                alloc_sz, real_sz = struct.unpack_from("<QQ", buf, vpos + 40)
                name_chars = buf[vpos + 64]
                ns = buf[vpos + 65]
                name_end = vpos + 66 + name_chars * 2
                if name_chars > 0 and name_end <= off + attr_len:
                    cand_name = bytes(buf[vpos + 66 : name_end]).decode("utf-16-le", errors="replace")
                    # Namespace priority: 1(Win32)=0, 3(Win32+DOS)=1, 0(POSIX)=2, 2(DOS 8.3)=3
                    rank = {1: 0, 3: 1, 0: 2, 2: 3}.get(ns, 4)
                    if rank < best_ns:
                        best_ns = rank
                        best_name = cand_name
                        parent_frn = p_ref
                        fn_alloc_size = int(alloc_sz)
                        fn_real_size = int(real_sz)

        elif attr_type == _ATTR_DATA and attr_name_len == 0:
            data_flags = attr_flags
            if non_res == 0 and off + 24 <= rec_len:
                val_len = struct.unpack_from("<I", buf, off + 16)[0]
                data_real_size = int(val_len)
                data_alloc_size = int(val_len)
            elif non_res == 1 and off + 56 <= rec_len:
                run_off = struct.unpack_from("<H", buf, off + 32)[0]
                alloc_sz, real_sz = struct.unpack_from("<QQ", buf, off + 40)
                data_alloc_size = int(alloc_sz)
                data_real_size = int(real_sz)
                if need_data_runs and off + run_off < off + attr_len:
                    data_runs = parse_ntfs_data_runs(bytes(buf[off + run_off : off + attr_len]))

        off += attr_len

    if not best_name or parent_frn is None:
        return None

    if is_dir:
        size_bytes = 0
    elif data_real_size is not None:
        # Clamp sparse VHDX/sparse files so reported disk footprint isn't over-inflated
        if (data_flags & 0x8000) and data_alloc_size is not None and data_alloc_size < data_real_size:
            size_bytes = data_alloc_size
        else:
            size_bytes = data_real_size
    else:
        size_bytes = fn_real_size or fn_alloc_size

    out: dict[str, Any] = {
        "frn": rec_num,
        "parent_frn": parent_frn,
        "name": best_name,
        "is_dir": is_dir,
        "size_bytes": max(0, int(size_bytes)),
    }
    if need_data_runs:
        out["data_runs"] = data_runs
    return out


def aggregate_mft_records(
    records: dict[int, dict[str, Any]],
    drive_root: str,
    *,
    excluded_paths: list[str] | None = None,
    top_n: int = 25,
    min_file_mb: int = 20,
    max_index_entries: int = 300_000,
) -> dict[str, Any]:
    """Reconstruct paths and aggregate exact full-drive category sizes & top folders from MFT records."""
    drv_clean = drive_root.rstrip("\\/")
    root_prefix = f"{drv_clean}\\" if os.name == "nt" else drv_clean
    excluded_norms = tuple(
        os.path.abspath(os.path.expandvars(p)).rstrip("\\/").lower()
        for p in (excluded_paths or [])
        if str(p).strip()
    )

    def _is_excluded(p: str) -> bool:
        if not excluded_norms:
            return False
        norm = os.path.abspath(p).rstrip("\\/").lower()
        return any(norm == ex or norm.startswith(ex + "\\") for ex in excluded_norms)

    dir_path_cache: dict[int, str | None] = {_ROOT_DIR_FRN: root_prefix}

    def _resolve_dir(frn: int) -> str | None:
        if frn in dir_path_cache:
            return dir_path_cache[frn]
        trail: list[int] = []
        seen: set[int] = set()
        cur = frn
        base_path: str | None = None
        while cur not in dir_path_cache:
            if cur in seen or (cur < _FIRST_USER_FRN and cur != _ROOT_DIR_FRN):
                base_path = None
                break
            rec = records.get(cur)
            if rec is None or not rec["is_dir"]:
                base_path = None
                break
            if rec["name"].startswith("$") and rec["parent_frn"] == _ROOT_DIR_FRN:
                base_path = None
                break
            seen.add(cur)
            trail.append(cur)
            if rec["parent_frn"] == cur:
                base_path = root_prefix
                break
            cur = rec["parent_frn"]
        else:
            base_path = dir_path_cache[cur]

        if base_path is None:
            for node in trail:
                dir_path_cache[node] = None
            return None

        acc = base_path
        for node in reversed(trail):
            nm = records[node]["name"]
            acc = os.path.join(acc, nm)
            dir_path_cache[node] = acc
        return acc

    def _top_bucket(frn: int) -> str | None:
        cur = frn
        seen: set[int] = set()
        while cur != _ROOT_DIR_FRN and cur not in seen:
            seen.add(cur)
            rec = records.get(cur)
            if rec is None:
                return None
            if rec["parent_frn"] == _ROOT_DIR_FRN:
                return _resolve_dir(cur)
            cur = rec["parent_frn"]
        return None

    cat_bytes: dict[str, int] = defaultdict(int)
    cat_samples: dict[str, list[dict[str, Any]]] = defaultdict(list)
    folder_totals: dict[str, int] = defaultdict(int)
    folder_files: dict[str, int] = defaultdict(int)
    folder_cats: dict[str, dict[str, int]] = defaultdict(lambda: defaultdict(int))
    large_files: list[dict[str, Any]] = []
    index_entries: list[tuple[str, str, str, int, int, float, str]] = []
    min_file_bytes = max(1, int(min_file_mb)) * 1024 * 1024
    skip_sys = {"$recycle.bin", "system volume information", "$windows.~bt"}

    for frn, rec in records.items():
        if frn < _FIRST_USER_FRN:
            continue
        name = rec["name"]
        if name.lower() in skip_sys and rec["parent_frn"] == _ROOT_DIR_FRN:
            continue
        pdir = _resolve_dir(rec["parent_frn"])
        if not pdir:
            continue
        full_path = os.path.join(pdir, name)
        if _is_excluded(full_path):
            continue

        if rec["is_dir"]:
            if len(index_entries) < max_index_entries:
                index_entries.append((full_path, name, pdir, 1, 0, 0.0, "other_used"))
            continue

        sz = int(rec["size_bytes"])
        cat = classify_file_category(full_path, name)
        cat_bytes[cat] += sz

        bucket = _top_bucket(rec["parent_frn"]) or root_prefix
        folder_totals[bucket] += sz
        folder_files[bucket] += 1
        folder_cats[bucket][cat] += sz

        if sz >= min_file_bytes:
            item = {
                "path": full_path,
                "name": name,
                "size_bytes": sz,
                "category": cat,
                "is_dir": False,
                "engine": "ntfs_mft",
            }
            large_files.append(item)
            cat_samples[cat].append(item)

        if len(index_entries) < max_index_entries and (sz >= 65_536 or len(index_entries) < 120_000):
            index_entries.append((full_path, name, pdir, 0, sz, 0.0, cat))

    top_folders: list[dict[str, Any]] = []
    for fpath, ftotal in folder_totals.items():
        if fpath == root_prefix or ftotal <= 0:
            continue
        fcats = folder_cats[fpath]
        dom_cat = max(fcats.items(), key=lambda kv: kv[1])[0] if fcats else "other_used"
        rec_dir = {
            "path": fpath,
            "name": os.path.basename(fpath) or fpath,
            "size_bytes": ftotal,
            "file_count": folder_files[fpath],
            "category": dom_cat,
            "is_dir": True,
            "engine": "ntfs_mft",
        }
        top_folders.append(rec_dir)
        cat_samples[dom_cat].append(rec_dir)

    top_folders.sort(key=lambda x: x["size_bytes"], reverse=True)
    large_files.sort(key=lambda x: x["size_bytes"], reverse=True)
    capped_samples: dict[str, list[dict[str, Any]]] = {}
    for k, arr in cat_samples.items():
        arr.sort(key=lambda x: x["size_bytes"], reverse=True)
        capped_samples[k] = arr[:18]

    return {
        "root": root_prefix,
        "category_bytes": dict(cat_bytes),
        "top_folders": top_folders[:top_n],
        "large_files": large_files[:top_n],
        "category_samples": capped_samples,
        "index_entries": index_entries,
        "stats": {
            "records_parsed": len(records),
            "truncated": False,
            "engine": "ntfs_mft",
        },
    }


def scan_drive_mft_direct(
    drive: str,
    *,
    excluded_paths: list[str] | None = None,
    top_n: int = 25,
    min_file_mb: int = 20,
    max_records: int = 1_500_000,
) -> dict[str, Any]:
    """Read raw NTFS $MFT extents directly via Win32 DeviceIoControl (requires Admin)."""
    if os.name != "nt":
        raise RuntimeError("仅 Windows NTFS 支持内置 $MFT 直读")
    if not is_user_admin():
        raise PermissionError("需要管理员权限才能直接读取 $MFT 卷数据")

    drv = drive.strip().rstrip("\\/").upper()
    if not drv.endswith(":"):
        drv += ":"

    started = time.perf_counter()
    kernel32 = ctypes.windll.kernel32
    create_file = kernel32.CreateFileW
    create_file.argtypes = [
        wintypes.LPCWSTR,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.LPVOID,
        wintypes.DWORD,
        wintypes.DWORD,
        wintypes.HANDLE,
    ]
    create_file.restype = wintypes.HANDLE

    dev_io = kernel32.DeviceIoControl
    dev_io.argtypes = [
        wintypes.HANDLE,
        wintypes.DWORD,
        wintypes.LPVOID,
        wintypes.DWORD,
        wintypes.LPVOID,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
        wintypes.LPVOID,
    ]
    dev_io.restype = wintypes.BOOL

    set_ptr = kernel32.SetFilePointerEx
    set_ptr.argtypes = [wintypes.HANDLE, ctypes.c_longlong, ctypes.POINTER(ctypes.c_longlong), wintypes.DWORD]
    set_ptr.restype = wintypes.BOOL

    read_file = kernel32.ReadFile
    read_file.argtypes = [
        wintypes.HANDLE,
        wintypes.LPVOID,
        wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD),
        wintypes.LPVOID,
    ]
    read_file.restype = wintypes.BOOL

    close_handle = kernel32.CloseHandle
    close_handle.argtypes = [wintypes.HANDLE]
    close_handle.restype = wintypes.BOOL

    handle = create_file(
        f"\\\\.\\{drv}",
        _GENERIC_READ,
        _FILE_SHARE_READ | _FILE_SHARE_WRITE | _FILE_SHARE_DELETE,
        None,
        _OPEN_EXISTING,
        _FILE_FLAG_SEQUENTIAL_SCAN,
        None,
    )
    if not handle or handle == _INVALID_HANDLE_VALUE:
        raise PermissionError(f"无法打开卷句柄 {drv} (err={kernel32.GetLastError()})")

    records: dict[int, dict[str, Any]] = {}
    try:
        vol_buf = ctypes.create_string_buffer(96)
        br = wintypes.DWORD(0)
        if not dev_io(handle, _FSCTL_GET_NTFS_VOLUME_DATA, None, 0, vol_buf, 96, ctypes.byref(br), None):
            raise OSError(f"FSCTL_GET_NTFS_VOLUME_DATA 失败 (err={kernel32.GetLastError()})")

        fields = struct.unpack_from("<5Q4I5Q", vol_buf.raw, 0)
        bytes_per_cluster = int(fields[6])
        rec_size = int(fields[7]) or 1024
        mft_valid_len = int(fields[9])

        # Fetch MFT record #0 ($MFT itself) to get physical LCN extents across fragments
        in_rec = struct.pack("<Q", 0)
        out_rec_sz = 12 + rec_size + 64
        out_rec = ctypes.create_string_buffer(out_rec_sz)
        if not dev_io(handle, _FSCTL_GET_NTFS_FILE_RECORD, in_rec, 8, out_rec, out_rec_sz, ctypes.byref(br), None):
            raise OSError(f"读取 $MFT 记录 #0 失败 (err={kernel32.GetLastError()})")
        raw_rec0_len = struct.unpack_from("<I", out_rec.raw, 8)[0]
        rec0 = parse_mft_record(out_rec.raw[12 : 12 + raw_rec0_len], fallback_frn=0, need_data_runs=True)
        if not rec0 or not rec0.get("data_runs"):
            raise RuntimeError("未能解析 $MFT 数据段 RunList")

        total_possible_recs = min(max_records, mft_valid_len // rec_size if mft_valid_len else max_records)
        chunk_bytes = max(rec_size, 4 * 1024 * 1024 - ((4 * 1024 * 1024) % rec_size))
        read_buf = ctypes.create_string_buffer(chunk_bytes)

        cur_frn = 0
        for lcn, cluster_cnt in rec0["data_runs"]:
            if cur_frn >= total_possible_recs:
                break
            extent_bytes = cluster_cnt * bytes_per_cluster
            if lcn is None:
                cur_frn += extent_bytes // rec_size
                continue
            byte_offset = lcn * bytes_per_cluster
            if not set_ptr(handle, byte_offset, None, 0):
                raise OSError(f"SetFilePointerEx 失败 (err={kernel32.GetLastError()})")
            remaining = extent_bytes
            while remaining > 0 and cur_frn < total_possible_recs:
                to_read = min(remaining, chunk_bytes)
                # Clamp read within mft_valid_len
                max_valid_rem = max(0, (total_possible_recs - cur_frn) * rec_size)
                if max_valid_rem == 0:
                    break
                to_read = min(to_read, max_valid_rem)
                # Ensure sector alignment
                to_read = (to_read // rec_size) * rec_size
                if to_read <= 0:
                    break
                got = wintypes.DWORD(0)
                if not read_file(handle, read_buf, to_read, ctypes.byref(got), None) or got.value == 0:
                    break
                raw_chunk = memoryview(read_buf.raw)[: got.value]
                n_recs = got.value // rec_size
                for idx in range(n_recs):
                    parsed = parse_mft_record(
                        raw_chunk[idx * rec_size : (idx + 1) * rec_size],
                        fallback_frn=cur_frn + idx,
                    )
                    if parsed is not None:
                        records[cur_frn + idx] = parsed
                cur_frn += n_recs
                remaining -= got.value
    finally:
        close_handle(handle)

    agg = aggregate_mft_records(
        records,
        drv,
        excluded_paths=excluded_paths,
        top_n=top_n,
        min_file_mb=min_file_mb,
    )
    agg["stats"]["elapsed_ms"] = round((time.perf_counter() - started) * 1000, 1)
    return agg
