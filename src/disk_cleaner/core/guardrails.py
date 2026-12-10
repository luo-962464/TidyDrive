"""Hard-coded Windows safety guardrails, reparse-point guards, and Recycle Bin execution."""

from __future__ import annotations

import ctypes
import ntpath
import os
import re
import struct
import subprocess
import threading
import time
from ctypes import wintypes
from dataclasses import dataclass
from enum import Enum
from pathlib import Path
from typing import Any, Iterable


class RiskLevel(str, Enum):
    L0 = "L0"  # Read-only insight
    L1 = "L1"  # Low-risk regenerable caches
    L2 = "L2"  # Medium-risk (must inspect project/time/copy origin)
    L3 = "L3"  # High-risk / forbidden from automated deletion


FILE_ATTRIBUTE_REPARSE_POINT = 0x0400
FILE_ATTRIBUTE_OFFLINE = 0x1000
FILE_ATTRIBUTE_RECALL_ON_OPEN = 0x00040000
FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS = 0x00400000
CLOUD_PLACEHOLDER_MASK = (
    FILE_ATTRIBUTE_OFFLINE
    | FILE_ATTRIBUTE_RECALL_ON_OPEN
    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
)
INVALID_FILE_ATTRIBUTES = 0xFFFFFFFF


def is_cloud_placeholder(path: str | Path | None = None, *, file_attrs: int | None = None) -> bool:
    """Return True for un-hydrated cloud On-Demand placeholder files (OneDrive / iCloud / etc.)."""
    if file_attrs is not None:
        return bool(int(file_attrs) & CLOUD_PLACEHOLDER_MASK)
    if path is None or os.name != "nt":
        return False
    try:
        st = os.lstat(os.path.expandvars(str(path)))
        attrs = getattr(st, "st_file_attributes", 0)
        return bool(int(attrs) & CLOUD_PLACEHOLDER_MASK)
    except OSError:
        return False

FO_DELETE = 3
FOF_SILENT = 0x0004
FOF_NOCONFIRMATION = 0x0010
FOF_ALLOWUNDO = 0x0040
FOF_NOERRORUI = 0x0400

# Explicit allowlist inside C:\Windows where child cleanup is permitted.
_WINDOWS_SAFE_SUBTREES = (
    r"c:\windows\temp",
    r"c:\windows\minidump",
    r"c:\windows\softwaredistribution\download",
)

# Immutable top-level and sensitive paths where deletion/migration is hard-blocked.
_IMMUTABLE_EXACT_PATHS = {
    r"c:\windows",
    r"c:\program files",
    r"c:\program files (x86)",
    r"c:\programdata",
    r"c:\programdata\microsoft",
    r"c:\recovery",
    r"c:\$recycle.bin",
    r"c:\system volume information",
    r"c:\users",
    r"c:\hiberfil.sys",
    r"c:\pagefile.sys",
    r"c:\swapfile.sys",
}

_IMMUTABLE_PREFIXES = (
    r"c:\windows\system32",
    r"c:\windows\syswow64",
    r"c:\windows\winsxs",
    r"c:\windows\boot",
    r"c:\program files",
    r"c:\program files (x86)",
    r"c:\programdata\microsoft",
    r"c:\recovery",
    r"c:\$recycle.bin",
    r"c:\system volume information",
)

_PROTECTED_SEGMENT_NAMES = {".git", ".ssh", ".gnupg", ".gemini"}

_PROTECTED_USER_SUBDIRS = {
    "desktop",
    "documents",
    "pictures",
    "videos",
    "music",
    "appdata",
    r"appdata\local",
    r"appdata\roaming",
    r"appdata\locallow",
}


class GuardrailViolation(PermissionError):
    """Raised whenever an operation violates a hard-coded safety rule."""


@dataclass(frozen=True)
class SafetyVerdict:
    allowed: bool
    reason: str
    is_reparse_point: bool


_ADMIN_SHARE_RE = re.compile(r"^\\\\[^\\]+\\([A-Za-z])\$(?:\\(.*))?$")
_DEVICE_UNC_RE = re.compile(r"^\\\\\?\\UNC\\(.*)$", re.I)


def _get_long_win_path(raw: str) -> str:
    """Resolve 8.3 short paths (e.g. PROGRA~1) via Windows GetLongPathNameW, walking up to existing ancestors."""
    if os.name != "nt" or not raw:
        return raw
    try:
        k32 = ctypes.windll.kernel32
        get_long = k32.GetLongPathNameW
        get_long.argtypes = [wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD]
        get_long.restype = wintypes.DWORD

        def _resolve_one(cand: str) -> str | None:
            buf = ctypes.create_unicode_buffer(1024)
            n = int(get_long(cand, buf, len(buf)))
            if 0 < n < len(buf):
                return buf.value
            if n >= len(buf):
                buf2 = ctypes.create_unicode_buffer(n + 1)
                n2 = int(get_long(cand, buf2, len(buf2)))
                if 0 < n2 < len(buf2):
                    return buf2.value
            return None

        direct = _resolve_one(raw)
        if direct:
            return direct
        # If leaf doesn't exist yet (e.g. C:\PROGRA~1\FutureDir), resolve deepest existing ancestor.
        if "~" in raw:
            parts = raw.split("\\")
            for idx in range(len(parts) - 1, 0, -1):
                prefix = "\\".join(parts[:idx])
                if not prefix or prefix.endswith(":"):
                    prefix_probe = prefix + "\\"
                else:
                    prefix_probe = prefix
                resolved_prefix = _resolve_one(prefix_probe)
                if resolved_prefix:
                    tail = "\\".join(parts[idx:])
                    return f"{resolved_prefix.rstrip('\\')}\\{tail}" if tail else resolved_prefix
    except Exception:
        pass
    return raw


def _normalize_win_path(raw: str | Path) -> str:
    expanded = os.path.expandvars(str(raw).strip())
    cleaned = expanded.replace("/", "\\")
    unc_m = _DEVICE_UNC_RE.match(cleaned)
    if unc_m:
        cleaned = "\\\\" + unc_m.group(1)
    elif cleaned.startswith("\\\\?\\") or cleaned.startswith("\\\\.\\"):
        cleaned = cleaned[4:]

    adm_m = _ADMIN_SHARE_RE.match(cleaned)
    if adm_m:
        rest = adm_m.group(2) or ""
        cleaned = f"{adm_m.group(1)}:\\{rest}"

    parts = cleaned.split("\\")
    fixed_parts = []
    for seg in parts:
        if seg not in ("", ".", ".."):
            seg = seg.rstrip(".")
        fixed_parts.append(seg)
    cleaned = "\\".join(fixed_parts)

    if os.name == "nt":
        cleaned = _get_long_win_path(cleaned)
        resolved = ntpath.abspath(cleaned)
    elif re.match(r"^[A-Za-z]:", cleaned) or cleaned.startswith("\\\\"):
        resolved = ntpath.normpath(cleaned)
    else:
        resolved = os.path.abspath(expanded)
    return resolved.rstrip("\\/").lower() or resolved.lower()


def _contains_nested_reparse_point(root_dir: Path, *, max_entries: int = 10_000) -> bool:
    """Return True if any entry inside `root_dir` is a nested symlink/junction."""
    if is_reparse_point(root_dir):
        return True
    try:
        if not root_dir.is_dir():
            return False
    except OSError:
        return False
    visited = 0
    stack = [str(root_dir)]
    while stack and visited < max_entries:
        cur = stack.pop()
        try:
            with os.scandir(cur) as it:
                for entry in it:
                    visited += 1
                    if visited > max_entries:
                        return False
                    if is_reparse_point(entry.path):
                        return True
                    try:
                        if entry.is_dir(follow_symlinks=False):
                            stack.append(entry.path)
                    except OSError:
                        continue
        except OSError:
            continue
    return False


def _get_file_attributes(path: str | Path) -> int:
    fn = ctypes.windll.kernel32.GetFileAttributesW
    fn.argtypes = [wintypes.LPCWSTR]
    fn.restype = wintypes.DWORD
    return int(fn(str(path)))


def is_reparse_point(path: str | Path) -> bool:
    """Return True if `path` is a Windows Junction or symlink without following it."""
    if os.name == "nt":
        attrs = _get_file_attributes(path)
        if attrs == INVALID_FILE_ATTRIBUTES:
            return False
        return bool(attrs & FILE_ATTRIBUTE_REPARSE_POINT)
    return Path(path).is_symlink()


def resolve_reparse_target(path: str | Path) -> dict[str, Any]:
    """Resolve the real destination path and validity of a Windows Junction or Symlink."""
    p = Path(os.path.expandvars(str(path)))
    if not is_reparse_point(p):
        return {"is_reparse": False, "kind": None, "target_path": None, "target_exists": False}

    if os.name != "nt":
        try:
            raw_tgt = os.readlink(p)
            tgt = os.path.abspath(os.path.join(str(p.parent), raw_tgt))
            return {"is_reparse": True, "kind": "symlink", "target_path": tgt, "target_exists": Path(tgt).exists()}
        except OSError:
            return {"is_reparse": True, "kind": "symlink", "target_path": None, "target_exists": False}

    try:
        k32 = ctypes.windll.kernel32
        create_file = k32.CreateFileW
        create_file.argtypes = [
            wintypes.LPCWSTR,
            wintypes.DWORD,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            wintypes.DWORD,
            wintypes.HANDLE,
        ]
        create_file.restype = wintypes.HANDLE
        dev_io = k32.DeviceIoControl
        dev_io.argtypes = [
            wintypes.HANDLE,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            ctypes.POINTER(wintypes.DWORD),
            ctypes.c_void_p,
        ]
        dev_io.restype = wintypes.BOOL
        close_handle = k32.CloseHandle
        close_handle.argtypes = [wintypes.HANDLE]

        # FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
        flags = 0x02000000 | 0x00200000
        h = create_file(str(p), 0, 7, None, 3, flags, None)
        invalid = wintypes.HANDLE(-1).value
        if not h or h == invalid:
            return {"is_reparse": True, "kind": "unknown", "target_path": None, "target_exists": False}
        try:
            buf = ctypes.create_string_buffer(16384)
            br = wintypes.DWORD(0)
            ok = dev_io(h, 0x000900A8, None, 0, buf, 16384, ctypes.byref(br), None)
            if not ok or br.value < 16:
                return {"is_reparse": True, "kind": "unknown", "target_path": None, "target_exists": False}
            raw = buf.raw[: br.value]
            tag, _dlen, _resv = struct.unpack_from("<IHH", raw, 0)
            sub_off, sub_len, prt_off, prt_len = struct.unpack_from("<HHHH", raw, 8)
            kind = "other"
            pb_offset = 16
            rel_flag = 0
            if tag == 0xA0000003:  # IO_REPARSE_TAG_MOUNT_POINT (mklink /J)
                kind = "junction"
                pb_offset = 16
            elif tag == 0xA000000C:  # IO_REPARSE_TAG_SYMLINK (mklink /D)
                kind = "symlink"
                if len(raw) >= 20:
                    rel_flag = struct.unpack_from("<I", raw, 16)[0]
                pb_offset = 20
            pb = raw[pb_offset:]
            tgt_raw = ""
            if prt_len > 0 and prt_off + prt_len <= len(pb):
                tgt_raw = pb[prt_off : prt_off + prt_len].decode("utf-16-le", errors="replace")
            elif sub_len > 0 and sub_off + sub_len <= len(pb):
                tgt_raw = pb[sub_off : sub_off + sub_len].decode("utf-16-le", errors="replace")
            if tgt_raw.startswith("\\??\\"):
                tgt_raw = tgt_raw[4:]
            elif tgt_raw.startswith("\\\\?\\"):
                tgt_raw = tgt_raw[4:]
            if kind == "symlink" and (rel_flag & 1) and tgt_raw:
                tgt_raw = os.path.abspath(os.path.join(str(p.parent), tgt_raw))
            tgt_exists = bool(tgt_raw) and Path(tgt_raw).exists()
            return {"is_reparse": True, "kind": kind, "target_path": tgt_raw or None, "target_exists": tgt_exists}
        finally:
            close_handle(h)
    except Exception:
        return {"is_reparse": True, "kind": "unknown", "target_path": None, "target_exists": False}


def create_ntfs_junction(src_path: str | Path, dst_path: str | Path) -> None:
    """Create an NTFS directory junction natively via FSCTL_SET_REPARSE_POINT (no cmd.exe flash)."""
    src = Path(os.path.expandvars(str(src_path)))
    dst = Path(os.path.expandvars(str(dst_path)))
    if os.name != "nt":
        os.symlink(str(dst), str(src))
        return

    abs_dst = os.path.abspath(str(dst))
    sub_str = "\\??\\" + abs_dst
    sub_bytes = sub_str.encode("utf-16-le")
    prt_bytes = abs_dst.encode("utf-16-le")
    path_buf = sub_bytes + b"\x00\x00" + prt_bytes + b"\x00\x00"
    header = struct.pack(
        "<IHHHHHH",
        0xA0000003,
        8 + len(path_buf),
        0,
        0,
        len(sub_bytes),
        len(sub_bytes) + 2,
        len(prt_bytes),
    )
    payload = header + path_buf

    created_empty = False
    if not src.exists():
        src.mkdir(parents=True, exist_ok=True)
        created_empty = True

    ok = False
    try:
        k32 = ctypes.windll.kernel32
        create_file = k32.CreateFileW
        create_file.argtypes = [
            wintypes.LPCWSTR,
            wintypes.DWORD,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            wintypes.DWORD,
            wintypes.HANDLE,
        ]
        create_file.restype = wintypes.HANDLE
        dev_io = k32.DeviceIoControl
        dev_io.argtypes = [
            wintypes.HANDLE,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            ctypes.POINTER(wintypes.DWORD),
            ctypes.c_void_p,
        ]
        dev_io.restype = wintypes.BOOL
        close_handle = k32.CloseHandle
        close_handle.argtypes = [wintypes.HANDLE]

        # GENERIC_WRITE (0x40000000) | OPEN_EXISTING (3) | FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
        h = create_file(str(src), 0x40000000, 7, None, 3, 0x02200000, None)
        invalid = wintypes.HANDLE(-1).value
        if h and h != invalid:
            try:
                buf = ctypes.create_string_buffer(payload, len(payload))
                br = wintypes.DWORD(0)
                ok = bool(dev_io(h, 0x000900A4, buf, len(payload), None, 0, ctypes.byref(br), None))
            finally:
                close_handle(h)
    except Exception:
        ok = False

    if ok:
        return

    if created_empty and src.exists():
        try:
            src.rmdir()
        except OSError:
            pass

    creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    mk = subprocess.run(
        ["cmd", "/c", "mklink", "/J", str(src), str(dst)],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        creationflags=creationflags,
    )
    if mk.returncode != 0:
        raise RuntimeError(mk.stderr.strip() or mk.stdout.strip() or "创建 NTFS Junction 失败")


def check_path_safety(
    raw_path: str | Path,
    operation: str = "delete",
    risk: RiskLevel = RiskLevel.L1,
) -> SafetyVerdict:
    """Validate whether `raw_path` can participate in `operation` under `risk`."""
    if risk == RiskLevel.L3 and operation in {"delete", "recycle"}:
        return SafetyVerdict(
            allowed=False,
            reason="L3 高风险对象代码层禁止自动删除，仅支持只读诊断或安全迁移。",
            is_reparse_point=False,
        )

    norm = _normalize_win_path(raw_path)

    # Reject drive roots such as C:, C:\, D:\
    if len(norm) <= 3 and norm.endswith(":"):
        return SafetyVerdict(False, f"禁止对磁盘根目录执行操作: {raw_path}", False)

    # Reject user profile root and core personal folders directly.
    user_profile = _normalize_win_path(os.environ.get("USERPROFILE") or str(Path.home()))
    if norm == user_profile:
        return SafetyVerdict(False, "禁止对用户主目录根路径执行操作。", False)
    for sub in _PROTECTED_USER_SUBDIRS:
        if norm == f"{user_profile}\\{sub}":
            return SafetyVerdict(False, f"受保护的用户系统目录禁止整目录操作: {raw_path}", False)

    # Reject protected dot-directories anywhere in path parts.
    parts_lower = {p.lower() for p in Path(norm).parts}
    hit_segment = _PROTECTED_SEGMENT_NAMES & parts_lower
    if hit_segment:
        return SafetyVerdict(False, f"受保护敏感目录 ({', '.join(sorted(hit_segment))}) 禁止操作。", False)

    # Check Windows allowlist first before prefix block.
    in_windows_allowlist = any(
        norm == allowed or norm.startswith(allowed + "\\")
        for allowed in _WINDOWS_SAFE_SUBTREES
    )
    if norm in _IMMUTABLE_EXACT_PATHS and not in_windows_allowlist:
        return SafetyVerdict(False, f"命中系统硬编码保护名单: {raw_path}", False)

    if not in_windows_allowlist:
        for prefix in _IMMUTABLE_PREFIXES:
            if norm == prefix or norm.startswith(prefix + "\\"):
                return SafetyVerdict(False, f"命中系统核心保护目录: {raw_path}", False)

    # Check reparse point on target path (never penetrate junctions on delete/migrate).
    reparse = False
    path_obj = Path(os.path.expandvars(str(raw_path)))
    if path_obj.exists() or is_reparse_point(path_obj):
        reparse = is_reparse_point(path_obj)
        if reparse and operation in {"delete", "recycle", "migrate"}:
            return SafetyVerdict(
                allowed=False,
                reason="目标已是 NTFS Junction/符号链接，禁止穿透删除或二次迁移。",
                is_reparse_point=True,
            )
        if operation in {"delete", "recycle"} and _contains_nested_reparse_point(path_obj):
            return SafetyVerdict(
                allowed=False,
                reason="目录内包含嵌套 NTFS Junction/符号链接，为防误穿透已拦截整目录删除。",
                is_reparse_point=True,
            )

    return SafetyVerdict(True, "通过安全校验", reparse)


def enforce_path_safety(
    raw_path: str | Path,
    operation: str = "delete",
    risk: RiskLevel = RiskLevel.L1,
) -> SafetyVerdict:
    verdict = check_path_safety(raw_path, operation=operation, risk=risk)
    if not verdict.allowed:
        raise GuardrailViolation(verdict.reason)
    return verdict


class _SHFILEOPSTRUCTW(ctypes.Structure):
    _fields_ = [
        ("hwnd", wintypes.HWND),
        ("wFunc", wintypes.UINT),
        ("pFrom", wintypes.LPCWSTR),
        ("pTo", wintypes.LPCWSTR),
        ("fFlags", wintypes.WORD),
        ("fAnyOperationsAborted", wintypes.BOOL),
        ("hNameMappings", wintypes.LPVOID),
        ("lpszProgressTitle", wintypes.LPCWSTR),
    ]


class _SHQUERYRBINFO(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.DWORD),
        ("i64Size", ctypes.c_longlong),
        ("i64NumItems", ctypes.c_longlong),
    ]


SHERB_NOCONFIRMATION = 0x00000001
SHERB_NOPROGRESSUI = 0x00000002
SHERB_NOSOUND = 0x00000004


def get_recycle_bin_stats(drives: Iterable[str] | None = None) -> dict[str, object]:
    """Query current Recycle Bin item count and byte usage (read-only)."""
    if os.name != "nt":
        return {"supported": False, "total_bytes": 0, "total_items": 0, "by_drive": []}

    fn = ctypes.windll.shell32.SHQueryRecycleBinW
    fn.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(_SHQUERYRBINFO)]
    fn.restype = ctypes.c_long

    all_info = _SHQUERYRBINFO(cbSize=ctypes.sizeof(_SHQUERYRBINFO))
    fn(None, ctypes.byref(all_info))

    by_drive: list[dict[str, object]] = []
    sel_bytes = 0
    sel_items = 0
    for raw in (drives or []):
        drv = str(raw).strip().rstrip("\\/").upper()
        if not drv:
            continue
        root = f"{drv}\\" if drv.endswith(":") else f"{drv}:\\"
        d_info = _SHQUERYRBINFO(cbSize=ctypes.sizeof(_SHQUERYRBINFO))
        hr = int(fn(root, ctypes.byref(d_info)))
        d_bytes = max(0, int(d_info.i64Size)) if hr == 0 else 0
        d_items = max(0, int(d_info.i64NumItems)) if hr == 0 else 0
        sel_bytes += d_bytes
        sel_items += d_items
        by_drive.append(
            {
                "drive": root[:2],
                "bytes": d_bytes,
                "items": d_items,
            }
        )

    has_filter = bool(by_drive)
    return {
        "supported": True,
        "total_bytes": max(0, int(all_info.i64Size)),
        "total_items": max(0, int(all_info.i64NumItems)),
        "selected_bytes": sel_bytes if has_filter else max(0, int(all_info.i64Size)),
        "selected_items": sel_items if has_filter else max(0, int(all_info.i64NumItems)),
        "by_drive": by_drive,
    }


def empty_recycle_bin(*, drive: str | None = None, dry_run: bool = False) -> dict[str, object]:
    """Explicitly empty the Windows Recycle Bin using SHEmptyRecycleBinW."""
    stats_before = get_recycle_bin_stats([drive] if drive else None)
    root: str | None = None
    if drive:
        d = drive.strip().rstrip("\\/").upper()
        root = f"{d}\\" if d.endswith(":") else f"{d}:\\"
        before_bytes = int(stats_before.get("selected_bytes", 0))
        before_items = int(stats_before.get("selected_items", 0))
    else:
        before_bytes = int(stats_before.get("total_bytes", 0))
        before_items = int(stats_before.get("total_items", 0))

    if dry_run:
        return {
            "dry_run": True,
            "drive": root[:2] if root else "ALL",
            "would_free_bytes": before_bytes,
            "would_remove_items": before_items,
        }

    if os.name != "nt":
        raise RuntimeError("Recycle Bin operation is only supported on Windows.")
    if before_items == 0 and before_bytes == 0:
        return {"dry_run": False, "drive": root[:2] if root else "ALL", "freed_bytes": 0, "removed_items": 0}

    fn = ctypes.windll.shell32.SHEmptyRecycleBinW
    fn.argtypes = [wintypes.HWND, wintypes.LPCWSTR, wintypes.DWORD]
    fn.restype = ctypes.c_long
    flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND
    hr = int(fn(None, root, flags))
    if hr != 0:
        raise RuntimeError(f"清空回收站失败 (HRESULT={hr})")

    return {
        "dry_run": False,
        "drive": root[:2] if root else "ALL",
        "freed_bytes": before_bytes,
        "removed_items": before_items,
    }


def _prepare_recycle_path(target: Path) -> str:
    """Resolve and sanitize a path for SHFileOperationW (strip \\\\?\\ and shorten >=248-char paths)."""
    try:
        resolved = str(target.resolve())
    except OSError:
        resolved = os.path.abspath(str(target))
    if resolved.startswith("\\\\?\\UNC\\"):
        resolved = "\\\\" + resolved[8:]
    elif resolved.startswith("\\\\?\\"):
        resolved = resolved[4:]
    if os.name == "nt" and len(resolved) >= 248:
        try:
            k32 = ctypes.windll.kernel32
            get_short = k32.GetShortPathNameW
            get_short.argtypes = [wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD]
            get_short.restype = wintypes.DWORD
            buf = ctypes.create_unicode_buffer(1024)
            n = int(get_short(resolved, buf, len(buf)))
            if 0 < n < len(buf):
                return buf.value
        except Exception:
            pass
    return resolved


def _shfileop_recycle(paths: list[str]) -> tuple[int, bool]:
    double_null_paths = "\0".join(paths) + "\0\0"
    op = _SHFILEOPSTRUCTW(
        hwnd=None,
        wFunc=FO_DELETE,
        pFrom=double_null_paths,
        pTo=None,
        fFlags=FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI,
        fAnyOperationsAborted=False,
        hNameMappings=None,
        lpszProgressTitle=None,
    )
    shfileop = ctypes.windll.shell32.SHFileOperationW
    shfileop.argtypes = [ctypes.POINTER(_SHFILEOPSTRUCTW)]
    shfileop.restype = ctypes.c_int
    ret = int(shfileop(ctypes.byref(op)))
    return ret, bool(op.fAnyOperationsAborted)


def move_to_recycle_bin(paths: Iterable[str | Path], dry_run: bool = False) -> dict[str, object]:
    """Send verified paths to Windows Recycle Bin using SHFileOperationW with per-item locked-file fallback."""
    validated: list[str] = []
    skipped: list[dict[str, str]] = []

    for raw in paths:
        target = Path(os.path.expandvars(str(raw)))
        verdict = check_path_safety(target, operation="recycle", risk=RiskLevel.L1)
        if not verdict.allowed:
            skipped.append({"path": str(target), "reason": verdict.reason})
            continue
        if not target.exists():
            skipped.append({"path": str(target), "reason": "路径不存在"})
            continue
        prepared = _prepare_recycle_path(target)
        # Re-verify canonical path after any 8.3 shortening / \\?\ normalization + right before shell op
        if prepared != str(target):
            prep_verdict = check_path_safety(prepared, operation="recycle", risk=RiskLevel.L1)
            if not prep_verdict.allowed:
                skipped.append({"path": str(target), "reason": prep_verdict.reason})
                continue
        validated.append(prepared)

    if dry_run or not validated:
        return {
            "dry_run": dry_run,
            "moved": validated if not dry_run else [],
            "would_move": validated if dry_run else [],
            "skipped": skipped,
        }

    if os.name != "nt":
        raise RuntimeError("Recycle Bin operation is only supported on Windows.")

    # Re-verify no TOCTOU reparse swap occurred between check_path_safety and SHFileOperationW
    final_validated: list[str] = []
    for item in validated:
        recheck = check_path_safety(item, operation="recycle", risk=RiskLevel.L1)
        if not recheck.allowed or is_reparse_point(item):
            skipped.append({"path": item, "reason": recheck.reason if not recheck.allowed else "检测到符号链接替换，已安全跳过"})
            continue
        final_validated.append(item)
    validated = final_validated
    if not validated:
        return {"dry_run": False, "moved": [], "skipped": skipped, "error_code": 0}

    ret, aborted = _shfileop_recycle(validated)
    if ret == 0 and not aborted:
        return {
            "dry_run": False,
            "moved": validated,
            "skipped": skipped,
            "error_code": 0,
        }

    # If batch failed (e.g. one file locked by a running browser/app), isolate failures per item.
    if len(validated) > 1:
        moved_items: list[str] = []
        failed_codes: list[int] = []
        for item in validated:
            if not os.path.exists(item):
                moved_items.append(item)
                continue
            r_one, a_one = _shfileop_recycle([item])
            if r_one == 0 and not a_one:
                moved_items.append(item)
            else:
                failed_codes.append(r_one)
                skipped.append({"path": item, "reason": f"文件被占用或无权限，已跳过 (code={r_one})"})
        return {
            "dry_run": False,
            "moved": moved_items,
            "skipped": skipped,
            "error_code": 0 if not failed_codes else failed_codes[0],
            "aborted": bool(failed_codes),
        }

    return {
        "dry_run": False,
        "moved": [],
        "skipped": skipped + [{"path": p, "reason": f"回收站移入失败/被占用 (code={ret})"} for p in validated],
        "error_code": ret,
        "aborted": aborted,
    }


_RECYCLE_BIN_LOCK = threading.Lock()
_RECYCLE_BIN_LAST_OPEN = -100.0


def open_recycle_bin_folder(*, cooldown_sec: float = 1.5) -> dict[str, Any]:
    """Open the Windows Recycle Bin Explorer view with anti-spam debouncing."""
    global _RECYCLE_BIN_LAST_OPEN
    if os.name != "nt":
        return {"opened": False, "reason": "仅 Windows 支持打开回收站"}
    if cooldown_sec > 0:
        now = time.monotonic()
        with _RECYCLE_BIN_LOCK:
            if (now - _RECYCLE_BIN_LAST_OPEN) < cooldown_sec:
                return {"opened": False, "debounced": True}
            _RECYCLE_BIN_LAST_OPEN = now
    subprocess.Popen(["explorer.exe", "shell:RecycleBinFolder"])
    return {"opened": True, "debounced": False}
