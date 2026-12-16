"""Hard-coded Windows safety guardrails, reparse-point guards, and Recycle Bin execution."""

from __future__ import annotations

import ctypes
import json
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
    if os.name != "nt" or not raw or "~" not in raw:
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


def _default_l3_rules_path() -> Path:
    return Path(__file__).resolve().parents[3] / "config" / "rules_windows.json"


_L3_RULES_CACHE: dict[str, tuple[float, list[tuple[str, str]]]] = {}
_L3_RESOLVED_CACHE: dict[tuple[Any, ...], tuple[float, list[tuple[str, str]]]] = {}
_L3_RESOLVED_TTL_SEC = 1.0
_DEFAULT_L3_FAST: tuple[float, str, tuple[str, ...], list[tuple[str, str]]] | None = None


def _load_l3_raw_patterns(rules_path: Path | None) -> list[tuple[str, str]]:
    if rules_path is None or not rules_path.is_file():
        return []
    key = str(rules_path)
    try:
        mtime = float(rules_path.stat().st_mtime)
    except OSError:
        mtime = -1.0
    cached = _L3_RULES_CACHE.get(key)
    if cached and cached[0] == mtime:
        return cached[1]
    out: list[tuple[str, str]] = []
    try:
        data = json.loads(rules_path.read_text(encoding="utf-8"))
        for rule in data.get("rules", []):
            if str(rule.get("risk", "")).upper() == "L3" and str(rule.get("path", "")).strip():
                out.append((str(rule["path"]).strip(), str(rule.get("name") or rule.get("id") or "L3 规则")))
    except Exception:
        pass
    _L3_RULES_CACHE[key] = (mtime, out)
    return out


def collect_protected_l3_roots(
    *,
    rules_path: Path | None = None,
    extra_protected_roots: Iterable[str | Path] | None = None,
    resolve_junctions: bool = True,
) -> list[tuple[str, str]]:
    """Return normalized (path, label) pairs for all L3 migration-only / never-auto-delete roots."""
    global _DEFAULT_L3_FAST
    now = time.monotonic()
    env_sig = (
        os.environ.get("APPDATA", ""),
        os.environ.get("USERPROFILE", ""),
        os.environ.get("LOCALAPPDATA", ""),
    )
    if rules_path is None and extra_protected_roots is None and resolve_junctions:
        fast = _DEFAULT_L3_FAST
        if fast and (now - fast[0]) <= _L3_RESOLVED_TTL_SEC and fast[2] == env_sig:
            return fast[3]

    default_rp = _default_l3_rules_path()
    try:
        def_mtime = float(default_rp.stat().st_mtime) if default_rp.is_file() else -1.0
    except OSError:
        def_mtime = -1.0
    try:
        cust_mtime = float(Path(rules_path).stat().st_mtime) if (rules_path and Path(rules_path).is_file()) else -1.0
    except OSError:
        cust_mtime = -1.0
    extra_sig = tuple(str(x or "").strip() for x in (extra_protected_roots or []))
    cache_key = (
        str(default_rp),
        def_mtime,
        str(rules_path) if rules_path else "",
        cust_mtime,
        extra_sig,
        bool(resolve_junctions),
        *env_sig,
    )
    hit = _L3_RESOLVED_CACHE.get(cache_key)
    if hit and (now - hit[0]) <= _L3_RESOLVED_TTL_SEC:
        return hit[1]

    raw_pairs: list[tuple[str, str]] = []
    raw_pairs.extend(_load_l3_raw_patterns(default_rp))
    if rules_path is not None and Path(rules_path) != default_rp:
        raw_pairs.extend(_load_l3_raw_patterns(Path(rules_path)))
    for extra in extra_sig:
        if extra:
            raw_pairs.append((extra, "L3 受保护目录"))

    seen: set[str] = set()
    resolved: list[tuple[str, str]] = []
    for raw_p, label in raw_pairs:
        exp = os.path.expandvars(raw_p)
        if not exp.strip() or "%" in exp:
            continue
        norm = _normalize_win_path(exp)
        if norm and norm not in seen:
            seen.add(norm)
            resolved.append((norm, label))
        if resolve_junctions:
            try:
                p_obj = Path(exp)
                if is_reparse_point(p_obj):
                    info = resolve_reparse_target(p_obj)
                    tgt = info.get("target_path")
                    if tgt:
                        norm_tgt = _normalize_win_path(tgt)
                        if norm_tgt and norm_tgt not in seen:
                            seen.add(norm_tgt)
                            resolved.append((norm_tgt, label))
            except Exception:
                pass
    if len(_L3_RESOLVED_CACHE) > 64:
        _L3_RESOLVED_CACHE.clear()
    _L3_RESOLVED_CACHE[cache_key] = (now, resolved)
    if rules_path is None and extra_protected_roots is None and resolve_junctions:
        _DEFAULT_L3_FAST = (now, str(default_rp), env_sig, resolved)
    return resolved


def check_path_safety(
    raw_path: str | Path,
    operation: str = "delete",
    risk: RiskLevel = RiskLevel.L1,
    *,
    extra_protected_roots: Iterable[str | Path] | None = None,
    rules_path: Path | None = None,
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
    parts_lower = {seg for seg in norm.split("\\") if seg}
    hit_segment = _PROTECTED_SEGMENT_NAMES & parts_lower
    if hit_segment:
        return SafetyVerdict(False, f"受保护敏感目录 ({', '.join(sorted(hit_segment))}) 禁止操作。", False)

    # Enforce L3 protected roots (both exact root, descendants, and ancestors containing L3 data)
    if operation in {"delete", "recycle"}:
        l3_roots = collect_protected_l3_roots(rules_path=rules_path, extra_protected_roots=extra_protected_roots)
        for l3_norm, l3_label in l3_roots:
            if norm == l3_norm or norm.startswith(l3_norm + "\\"):
                return SafetyVerdict(
                    allowed=False,
                    reason=f"命中 L3 高风险保护规则（{l3_label}）：该目录及其所有子项禁止清理或降级删除，仅支持只读诊断或安全迁移。",
                    is_reparse_point=is_reparse_point(Path(os.path.expandvars(str(raw_path)))),
                )
            if l3_norm.startswith(norm + "\\"):
                return SafetyVerdict(
                    allowed=False,
                    reason=f"目标目录内包含 L3 高风险受保护目录（{l3_label}），为防连带删除已阻止整目录清理。",
                    is_reparse_point=is_reparse_point(Path(os.path.expandvars(str(raw_path)))),
                )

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
    *,
    extra_protected_roots: Iterable[str | Path] | None = None,
    rules_path: Path | None = None,
) -> SafetyVerdict:
    verdict = check_path_safety(
        raw_path,
        operation=operation,
        risk=risk,
        extra_protected_roots=extra_protected_roots,
        rules_path=rules_path,
    )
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


def inspect_recycle_bin_policy(drives: Iterable[str] | None = None) -> dict[str, Any]:
    """Query per-drive Windows Recycle Bin configuration (NukeOnDelete & MaxCapacity)."""
    req_drives = sorted(
        {
            (d.strip().rstrip("\\/").upper() if d.strip().rstrip("\\/").endswith(":") else f"{d.strip().rstrip('\\\\/')}:")
            for d in (drives or [])
            if str(d).strip()
        }
    )
    if os.name != "nt":
        return {"supported": False, "all_enabled": True, "policy_disabled": False, "by_drive": {}}

    policy_disabled = False
    global_nuke = False
    by_drive: dict[str, dict[str, Any]] = {}
    try:
        import winreg

        for hive in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
            try:
                with winreg.OpenKey(hive, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer") as k:
                    val, _ = winreg.QueryValueEx(k, "NoRecycleFiles")
                    if int(val or 0) != 0:
                        policy_disabled = True
            except OSError:
                pass
        try:
            with winreg.OpenKey(
                winreg.HKEY_CURRENT_USER,
                r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\BitBucket",
            ) as bk:
                val, _ = winreg.QueryValueEx(bk, "NukeOnDelete")
                if int(val or 0) != 0:
                    global_nuke = True
        except OSError:
            pass

        k32 = ctypes.windll.kernel32
        get_vol_guid = k32.GetVolumeNameForVolumeMountPointW
        get_vol_guid.argtypes = [wintypes.LPCWSTR, wintypes.LPWSTR, wintypes.DWORD]
        get_vol_guid.restype = wintypes.BOOL

        for drv in req_drives:
            nuke_on_delete = policy_disabled
            max_cap_mb: int | None = None
            guid = ""
            buf = ctypes.create_unicode_buffer(128)
            if get_vol_guid(f"{drv}\\", buf, len(buf)):
                m = re.search(r"(\{[0-9a-fA-F\-]+\})", buf.value)
                if m:
                    guid = m.group(1)
            found_vol_nuke = False
            if guid:
                for sub_guid in {guid, guid.lower(), guid.upper()}:
                    try:
                        with winreg.OpenKey(
                            winreg.HKEY_CURRENT_USER,
                            rf"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\{sub_guid}",
                        ) as vk:
                            try:
                                nv, _ = winreg.QueryValueEx(vk, "NukeOnDelete")
                                nuke_on_delete = bool(int(nv or 0)) or policy_disabled
                                found_vol_nuke = True
                            except OSError:
                                pass
                            try:
                                mv, _ = winreg.QueryValueEx(vk, "MaxCapacity")
                                if int(mv or 0) > 0:
                                    max_cap_mb = int(mv)
                            except OSError:
                                pass
                            break
                    except OSError:
                        continue
            if not found_vol_nuke:
                nuke_on_delete = bool(policy_disabled or global_nuke)
            by_drive[drv] = {
                "drive": drv,
                "enabled": not nuke_on_delete,
                "nuke_on_delete": bool(nuke_on_delete),
                "max_capacity_mb": max_cap_mb,
                "max_capacity_bytes": (max_cap_mb * 1024 * 1024) if max_cap_mb else 0,
                "reason": "该盘系统回收站已禁用或组策略禁用了回收站" if nuke_on_delete else "",
            }
    except Exception:
        for drv in req_drives:
            by_drive.setdefault(
                drv,
                {"drive": drv, "enabled": True, "nuke_on_delete": False, "max_capacity_mb": None, "max_capacity_bytes": 0, "reason": ""},
            )

    return {
        "supported": True,
        "all_enabled": all(v.get("enabled", True) for v in by_drive.values()) and not policy_disabled,
        "policy_disabled": policy_disabled,
        "by_drive": by_drive,
    }


def _quick_target_size_bytes(target: Path, *, max_entries: int = 10_000, time_budget_sec: float = 0.25) -> int:
    try:
        if not target.exists():
            return 0
        if target.is_file() or is_reparse_point(target):
            return int(target.stat(follow_symlinks=False).st_size)
    except OSError:
        return 0
    total = 0
    visited = 0
    started = time.monotonic()
    stack = [str(target)]
    while stack and visited < max_entries and (time.monotonic() - started) < time_budget_sec:
        cur = stack.pop()
        try:
            with os.scandir(cur) as it:
                for entry in it:
                    visited += 1
                    if is_reparse_point(entry.path):
                        continue
                    try:
                        if entry.is_file(follow_symlinks=False):
                            total += int(entry.stat(follow_symlinks=False).st_size)
                        elif entry.is_dir(follow_symlinks=False):
                            stack.append(entry.path)
                    except OSError:
                        continue
                    if visited >= max_entries:
                        break
        except OSError:
            continue
    return total


def move_to_recycle_bin(
    paths: Iterable[str | Path],
    dry_run: bool = False,
    *,
    extra_protected_roots: Iterable[str | Path] | None = None,
    rules_path: Path | None = None,
    allow_unrecoverable: bool = False,
) -> dict[str, object]:
    """Send verified paths to Windows Recycle Bin with pre-flight policy check and post-verification."""
    validated: list[str] = []
    skipped: list[dict[str, str]] = []
    policy_warnings: list[str] = []
    blocked_unrecoverable = False

    candidates: list[str] = []
    for raw in paths:
        target = Path(os.path.expandvars(str(raw)))
        verdict = check_path_safety(
            target,
            operation="recycle",
            risk=RiskLevel.L1,
            extra_protected_roots=extra_protected_roots,
            rules_path=rules_path,
        )
        if not verdict.allowed:
            skipped.append({"path": str(target), "reason": verdict.reason})
            continue
        if not target.exists():
            skipped.append({"path": str(target), "reason": "路径不存在"})
            continue
        prepared = _prepare_recycle_path(target)
        # Re-verify canonical path after any 8.3 shortening / \\?\ normalization + right before shell op
        if prepared != str(target):
            prep_verdict = check_path_safety(
                prepared,
                operation="recycle",
                risk=RiskLevel.L1,
                extra_protected_roots=extra_protected_roots,
                rules_path=rules_path,
            )
            if not prep_verdict.allowed:
                skipped.append({"path": str(target), "reason": prep_verdict.reason})
                continue
        candidates.append(prepared)

    drives_involved = sorted(
        {
            os.path.splitdrive(os.path.abspath(p))[0].upper()
            for p in candidates
            if os.path.splitdrive(os.path.abspath(p))[0]
        }
    )
    policy = inspect_recycle_bin_policy(drives_involved) if os.name == "nt" else {"supported": False, "all_enabled": True, "by_drive": {}}

    for prepared in candidates:
        drv = os.path.splitdrive(os.path.abspath(prepared))[0].upper()
        drv_pol = policy.get("by_drive", {}).get(drv, {})
        item_bytes = _quick_target_size_bytes(Path(prepared))
        max_cap = int(drv_pol.get("max_capacity_bytes") or 0)
        too_big = max_cap > 0 and item_bytes > max_cap
        nuked_drive = drv_pol and not drv_pol.get("enabled", True)
        if (nuked_drive or too_big) and not allow_unrecoverable:
            why = (
                f"{drv} 盘回收站已禁用，直接删除将无法还原，已阻止静默直删"
                if nuked_drive
                else f"目标体积超出 {drv} 盘回收站容量上限（{round(max_cap / (1024 * 1024), 1)} MB），直接删除无法进回收站，已安全阻止"
            )
            blocked_unrecoverable = True
            if why not in policy_warnings:
                policy_warnings.append(why)
            skipped.append({"path": prepared, "reason": why})
            continue
        validated.append(prepared)

    if dry_run or not validated:
        return {
            "dry_run": dry_run,
            "moved": validated if not dry_run else [],
            "would_move": validated if dry_run else [],
            "skipped": skipped,
            "blocked_unrecoverable": blocked_unrecoverable,
            "policy_warnings": policy_warnings,
            "recycle_bin_verified": False,
            "recycle_bin_item_delta": 0,
            "recycle_bin_byte_delta": 0,
        }

    if os.name != "nt":
        raise RuntimeError("Recycle Bin operation is only supported on Windows.")

    # Re-verify no TOCTOU reparse swap occurred between check_path_safety and SHFileOperationW
    final_validated: list[str] = []
    for item in validated:
        recheck = check_path_safety(
            item,
            operation="recycle",
            risk=RiskLevel.L1,
            extra_protected_roots=extra_protected_roots,
            rules_path=rules_path,
        )
        if not recheck.allowed or is_reparse_point(item):
            skipped.append({"path": item, "reason": recheck.reason if not recheck.allowed else "检测到符号链接替换，已安全跳过"})
            continue
        final_validated.append(item)
    validated = final_validated
    if not validated:
        return {
            "dry_run": False,
            "moved": [],
            "skipped": skipped,
            "error_code": 0,
            "blocked_unrecoverable": blocked_unrecoverable,
            "policy_warnings": policy_warnings,
            "recycle_bin_verified": False,
            "recycle_bin_item_delta": 0,
            "recycle_bin_byte_delta": 0,
        }

    before_rb = get_recycle_bin_stats(drives_involved)
    ret, aborted = _shfileop_recycle(validated)
    if ret == 0 and not aborted:
        after_rb = get_recycle_bin_stats(drives_involved)
        item_delta = max(0, int(after_rb.get("selected_items", 0)) - int(before_rb.get("selected_items", 0)))
        byte_delta = max(0, int(after_rb.get("selected_bytes", 0)) - int(before_rb.get("selected_bytes", 0)))
        return {
            "dry_run": False,
            "moved": validated,
            "skipped": skipped,
            "error_code": 0,
            "blocked_unrecoverable": blocked_unrecoverable,
            "policy_warnings": policy_warnings,
            "recycle_bin_verified": item_delta > 0,
            "recycle_bin_item_delta": item_delta,
            "recycle_bin_byte_delta": byte_delta,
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
        after_rb = get_recycle_bin_stats(drives_involved)
        item_delta = max(0, int(after_rb.get("selected_items", 0)) - int(before_rb.get("selected_items", 0)))
        byte_delta = max(0, int(after_rb.get("selected_bytes", 0)) - int(before_rb.get("selected_bytes", 0)))
        return {
            "dry_run": False,
            "moved": moved_items,
            "skipped": skipped,
            "error_code": 0 if not failed_codes else failed_codes[0],
            "aborted": bool(failed_codes),
            "blocked_unrecoverable": blocked_unrecoverable,
            "policy_warnings": policy_warnings,
            "recycle_bin_verified": item_delta > 0,
            "recycle_bin_item_delta": item_delta,
            "recycle_bin_byte_delta": byte_delta,
        }

    return {
        "dry_run": False,
        "moved": [],
        "skipped": skipped + [{"path": p, "reason": f"回收站移入失败/被占用 (code={ret})"} for p in validated],
        "error_code": ret,
        "aborted": aborted,
        "blocked_unrecoverable": blocked_unrecoverable,
        "policy_warnings": policy_warnings,
        "recycle_bin_verified": False,
        "recycle_bin_item_delta": 0,
        "recycle_bin_byte_delta": 0,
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
