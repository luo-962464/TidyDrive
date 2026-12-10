"""NTFS volume & USN Journal status probe (read-only metadata helper)."""

from __future__ import annotations

import ctypes
import os
import struct
from ctypes import wintypes
from typing import Any

_GENERIC_READ = 0x80000000
_FILE_SHARE_READ = 0x00000001
_FILE_SHARE_WRITE = 0x00000002
_OPEN_EXISTING = 3
_INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value
_FSCTL_QUERY_USN_JOURNAL = 0x000900F4


def is_user_admin() -> bool:
    """Return True if current Windows process has Administrator privileges."""
    if os.name != "nt":
        return os.geteuid() == 0 if hasattr(os, "geteuid") else False
    try:
        fn = ctypes.windll.shell32.IsUserAnAdmin
        fn.restype = wintypes.BOOL
        return bool(fn())
    except Exception:
        return False


def query_usn_journal_info(drive: str = "C:") -> dict[str, Any]:
    """Query NTFS USN Journal metadata if running with volume-read privileges."""
    drv = drive.rstrip("\\/").upper()
    if not drv.endswith(":"):
        drv += ":"
    admin = is_user_admin()
    if os.name != "nt":
        return {"drive": drv, "supported": False, "is_admin": admin, "reason": "仅 Windows NTFS 支持"}

    vol_path = f"\\\\.\\{drv}"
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

    close_handle = kernel32.CloseHandle
    close_handle.argtypes = [wintypes.HANDLE]
    close_handle.restype = wintypes.BOOL

    handle = create_file(
        vol_path,
        _GENERIC_READ,
        _FILE_SHARE_READ | _FILE_SHARE_WRITE,
        None,
        _OPEN_EXISTING,
        0,
        None,
    )
    if handle == _INVALID_HANDLE_VALUE or not handle:
        err = int(kernel32.GetLastError())
        return {
            "drive": drv,
            "supported": True,
            "is_admin": admin,
            "accessible": False,
            "winerror": err,
            "reason": "需要管理员权限才能直接读取 $MFT / USN 卷底层日志（日常扫描无需提权，使用内置 Win32 多线程引擎即可）。",
        }

    try:
        out_buf = ctypes.create_string_buffer(56)
        bytes_ret = wintypes.DWORD(0)
        ok = dev_io(handle, _FSCTL_QUERY_USN_JOURNAL, None, 0, out_buf, len(out_buf), ctypes.byref(bytes_ret), None)
        if not ok:
            err = int(kernel32.GetLastError())
            return {
                "drive": drv,
                "supported": True,
                "is_admin": admin,
                "accessible": False,
                "winerror": err,
                "reason": "该卷暂未开启 USN 日志或权限受限。",
            }
        journal_id, first_usn, next_usn, lowest_valid_usn, max_usn, max_size, alloc_delta = struct.unpack(
            "<QQQQQQQ", out_buf.raw[:56]
        )
        return {
            "drive": drv,
            "supported": True,
            "is_admin": admin,
            "accessible": True,
            "usn_journal_id": hex(journal_id),
            "first_usn": first_usn,
            "next_usn": next_usn,
            "max_size_mb": round(max_size / (1024 * 1024), 1),
        }
    finally:
        close_handle(handle)
