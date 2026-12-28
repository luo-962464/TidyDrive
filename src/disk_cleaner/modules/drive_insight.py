"""Module 1: Multi-drive space overview, bounded tree insight, and snapshot deltas."""

from __future__ import annotations

import ctypes
import os
import string
import threading
import time
from ctypes import wintypes
from pathlib import Path
from typing import Any, Callable

from ..core.ledger import Ledger
from ..core.switchboard import Switchboard, detect_fixed_drives, get_volume_disk_number
from ..engines.czkawka_adapter import CzkawkaAdapter
from ..engines.everything_adapter import EverythingAdapter, detect_everything_installation
from ..engines.local_index import LocalFileIndex
from ..engines.ntfs_journal import is_user_admin, query_usn_journal_info
from ..engines.ntfs_mft_scanner import scan_drive_mft_direct
from ..engines.python_scanner import measure_tree_bounded
from ..engines.win32_fast_scanner import (
    _iter_win32_entries,
    classify_file_category,
    scan_drive_breakdown_win32,
    scan_tree_win32_fast,
)

_DRIVE_FIXED = 3


def _list_fixed_drives() -> list[str]:
    return detect_fixed_drives()


def get_volume_info(drive: str) -> dict[str, Any]:
    """Return total/free/used bytes and filesystem label for a drive letter."""
    drive_norm = drive.rstrip("\\/").upper()
    if os.name == "nt" and not drive_norm.endswith(":"):
        drive_norm += ":"
    root = f"{drive_norm}\\" if os.name == "nt" else drive_norm

    if os.name == "nt":
        kernel32 = ctypes.windll.kernel32
        get_space = kernel32.GetDiskFreeSpaceExW
        get_space.argtypes = [
            wintypes.LPCWSTR,
            ctypes.POINTER(ctypes.c_ulonglong),
            ctypes.POINTER(ctypes.c_ulonglong),
            ctypes.POINTER(ctypes.c_ulonglong),
        ]
        get_space.restype = wintypes.BOOL

        get_vol = kernel32.GetVolumeInformationW
        get_vol.argtypes = [
            wintypes.LPCWSTR,
            wintypes.LPWSTR,
            wintypes.DWORD,
            ctypes.POINTER(wintypes.DWORD),
            ctypes.POINTER(wintypes.DWORD),
            ctypes.POINTER(wintypes.DWORD),
            wintypes.LPWSTR,
            wintypes.DWORD,
        ]
        get_vol.restype = wintypes.BOOL

        free_avail = ctypes.c_ulonglong(0)
        total = ctypes.c_ulonglong(0)
        total_free = ctypes.c_ulonglong(0)
        ok = get_space(
            root,
            ctypes.byref(free_avail),
            ctypes.byref(total),
            ctypes.byref(total_free),
        )
        if not ok:
            raise OSError(f"Cannot query drive free space: {root}")
        vol_name = ctypes.create_unicode_buffer(261)
        fs_name = ctypes.create_unicode_buffer(64)
        get_vol(
            root,
            vol_name,
            len(vol_name),
            None,
            None,
            None,
            fs_name,
            len(fs_name),
        )
        total_bytes = int(total.value)
        free_bytes = int(free_avail.value)
        label = vol_name.value or ""
        fs_type = fs_name.value or "UNKNOWN"
    else:
        import shutil

        usage = shutil.disk_usage(root)
        total_bytes = int(usage.total)
        free_bytes = int(usage.free)
        label = ""
        fs_type = "POSIX"

    used_bytes = max(0, total_bytes - free_bytes)
    free_gb = round(free_bytes / (1024**3), 2)
    total_gb = round(total_bytes / (1024**3), 2)
    used_pct = round((used_bytes / total_bytes * 100), 1) if total_bytes else 0.0
    return {
        "drive": drive_norm,
        "label": label,
        "fs_type": fs_type,
        "total_bytes": total_bytes,
        "used_bytes": used_bytes,
        "free_bytes": free_bytes,
        "total_gb": total_gb,
        "free_gb": free_gb,
        "used_pct": used_pct,
    }


def get_drives_overview(
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    caller: str = "local",
) -> dict[str, Any]:
    """Summarize fixed drives, warning state, snapshot deltas, and engine health."""
    switchboard.require_module("drive_insight", caller=caller)
    cfg = switchboard.load()
    warn_gb = float(cfg.get("scope", {}).get("low_space_warning_gb", 20.0))
    allowed = {d.upper() for d in cfg.get("scope", {}).get("allowed_drives", [])}
    preferred_mig = {d.upper() for d in cfg.get("scope", {}).get("preferred_migration_drives", [])}

    drives: list[dict[str, Any]] = []
    for drv in _list_fixed_drives():
        try:
            info = get_volume_info(drv)
        except OSError:
            continue
        prev = ledger.get_previous_snapshot(drv)
        delta_free_bytes = (info["free_bytes"] - prev["free_bytes"]) if prev else None
        info["allowed"] = drv.upper() in allowed
        info["preferred_migration_target"] = drv.upper() in preferred_mig
        info["low_space_warning"] = info["free_gb"] <= warn_gb
        info["physical_disk"] = get_volume_disk_number(drv)
        info["previous_snapshot_at"] = prev["created_at"] if prev else None
        info["delta_free_bytes"] = delta_free_bytes
        drives.append(info)

    ev_cfg = cfg.get("engines", {}).get("everything_http", {})
    cz_cfg = cfg.get("engines", {}).get("czkawka_cli", {})
    ev_exe = detect_everything_installation()
    ev_enabled = bool(ev_cfg.get("enabled", False))
    everything_status = (
        EverythingAdapter(ev_cfg.get("url", "http://127.0.0.1:26401"), ev_cfg.get("timeout_sec", 1.5)).health_check()
        if ev_enabled
        else {"available": False, "disabled_by_switch": True, "url": ev_cfg.get("url", "http://127.0.0.1:26401")}
    )
    everything_status["enabled"] = ev_enabled
    everything_status["exe_detected"] = bool(ev_exe)
    everything_status["exe_path"] = ev_exe or ""
    czkawka_status = (
        CzkawkaAdapter(cz_cfg.get("exe_path", "")).health_check()
        if cz_cfg.get("enabled")
        else {"available": False, "disabled_by_switch": True}
    )

    return {
        "drives": drives,
        "best_data_drive": switchboard.best_migration_drive(),
        "low_space_warning_gb": warn_gb,
        "is_admin": is_user_admin(),
        "engines": {
            "win32_native": {"available": True, "enabled": switchboard.is_engine_enabled("win32_native")},
            "ntfs_mft": {"available": is_user_admin(), "requires_admin": True, "is_admin": is_user_admin()},
            "local_index": {"available": True},
            "everything_http": everything_status,
            "czkawka_cli": czkawka_status,
            "python_fallback": {"available": True, "enabled": switchboard.is_engine_enabled("python_fallback")},
        },
    }


def get_storage_breakdown(
    drive: str,
    switchboard: Switchboard,
    *,
    caller: str = "local",
    rules_path: Path | None = None,
    local_index: LocalFileIndex | None = None,
    progress_cb: Callable[[int, int, str], None] | None = None,
    cancel_event: threading.Event | None = None,
) -> dict[str, Any]:
    """Compute Apple-style category breakdown, top folders, and large files for a drive."""
    from .cache_auditor import scan_known_caches

    started = time.perf_counter()
    switchboard.require_module("drive_insight", caller=caller)
    drv = drive.rstrip("\\/").upper()
    if os.name == "nt" and not drv.endswith(":"):
        drv += ":"
    vol = get_volume_info(drv)
    cfg = switchboard.load()
    exclusions = cfg.get("scope", {}).get("custom_exclusions", [])
    caches = scan_known_caches(
        switchboard,
        caller=caller,
        rules_path=rules_path,
        drive_filter=drv,
        progress_cb=progress_cb if drv == "C:" else None,
        cancel_event=cancel_event,
    )

    total = max(1, vol["total_bytes"])
    top_folders: list[dict[str, Any]] = []
    large_files: list[dict[str, Any]] = []
    category_samples: dict[str, list[dict[str, Any]]] = {}
    detail_mode = "system_rules"
    engine_mode = "win32_rules"
    truncated = False

    def _enrich_everything_large(min_mb: int = 20, count: int = 25) -> list[dict[str, Any]]:
        if not switchboard.is_engine_enabled("everything_http"):
            return []
        ev_cfg = cfg.get("engines", {}).get("everything_http", {})
        adapter = EverythingAdapter(ev_cfg.get("url", "http://127.0.0.1:26401"), ev_cfg.get("timeout_sec", 1.5))
        try:
            items = adapter.find_large_files(drv, min_size_mb=min_mb, count=count)
            out: list[dict[str, Any]] = []
            for it in items:
                p = str(it.get("path", ""))
                sz = int(it.get("size_bytes", 0))
                if sz <= 0 or not p:
                    continue
                out.append(
                    {
                        "path": p,
                        "name": os.path.basename(p) or p,
                        "size_bytes": sz,
                        "category": classify_file_category(p, os.path.basename(p)),
                        "is_dir": False,
                        "engine": "everything_http",
                    }
                )
            return out
        except Exception:
            return []

    if rules_path is not None or drv == "C:" or os.name != "nt":
        buckets: dict[str, int] = {
            "system_temp": 0,
            "app_media": 0,
            "dev_ai": 0,
            "system_reserved": 0,
        }
        cat_samples_c: dict[str, list[dict[str, Any]]] = {
            "system_temp": [],
            "app_media": [],
            "dev_ai": [],
            "system_reserved": [],
            "other_used": [],
        }
        for item in caches.get("items", []):
            item_drive, _ = os.path.splitdrive(os.path.abspath(str(item.get("path", ""))))
            if item_drive.upper() != drv:
                continue
            sz = int(item.get("size_bytes", 0))
            rid = str(item.get("rule_id", ""))
            mod = str(item.get("module", ""))
            if rid in ("win_hiberfil", "win_old_backup"):
                seg_key = "system_reserved"
            elif mod == "dev_ai_cache":
                seg_key = "dev_ai"
            elif rid.startswith("win_") or item.get("category") == "system":
                seg_key = "system_temp"
            else:
                seg_key = "app_media"
            buckets[seg_key] += sz
            if sz > 0:
                cat_samples_c[seg_key].append(
                    {
                        "path": str(item.get("path", "")),
                        "name": str(item.get("name", "")),
                        "size_bytes": sz,
                        "category": seg_key,
                        "is_dir": Path(str(item.get("path", ""))).is_dir(),
                        "cleanable": bool(item.get("cleanable", False)),
                    }
                )

        if rules_path is None and os.name == "nt":
            used_mft = False
            if is_user_admin() and vol.get("fs_type", "").upper() == "NTFS" and not (cancel_event and cancel_event.is_set()):
                try:
                    if progress_cb:
                        progress_cb(60, 100, f"正在通过内置 $MFT 内核直读扫描 {drv} 全盘...")
                    mft_res = scan_drive_mft_direct(drv, excluded_paths=exclusions, top_n=25, min_file_mb=100)
                    top_folders = list(mft_res.get("top_folders", []))
                    large_files = list(mft_res.get("large_files", []))
                    mft_cats = mft_res.get("category_bytes", {})
                    if mft_cats.get("dev_ai", 0) > buckets["dev_ai"]:
                        buckets["dev_ai"] = min(int(mft_cats["dev_ai"]), max(0, vol["used_bytes"] - buckets["system_temp"] - buckets["system_reserved"]))
                    user_data_est = int(mft_cats.get("media_video", 0)) + int(mft_cats.get("docs_office", 0))
                    if user_data_est > buckets["app_media"]:
                        cap_app = max(0, vol["used_bytes"] - buckets["system_temp"] - buckets["system_reserved"] - buckets["dev_ai"])
                        buckets["app_media"] = min(max(buckets["app_media"], user_data_est), cap_app)
                    for ck_src, ck_dst in (("dev_ai", "dev_ai"), ("media_video", "app_media"), ("apps_archives", "other_used")):
                        for sm in mft_res.get("category_samples", {}).get(ck_src, [])[:8]:
                            if not any(x.get("path", "").lower() == sm.get("path", "").lower() for x in cat_samples_c[ck_dst]):
                                cat_samples_c[ck_dst].append(sm)
                    truncated = False
                    engine_mode = "ntfs_mft_direct"
                    used_mft = True
                    if local_index is not None:
                        local_index.replace_drive_index(
                            drv,
                            mft_res.get("index_entries", []),
                            source="ntfs_mft",
                            elapsed_ms=float(mft_res["stats"].get("elapsed_ms", 0.0)),
                        )
                except Exception:
                    used_mft = False

            if not used_mft and switchboard.is_engine_enabled("win32_native") and not (cancel_event and cancel_event.is_set()):
                try:
                    t_res = scan_tree_win32_fast(
                        f"{drv}\\",
                        max_depth=2,
                        top_n=20,
                        min_file_mb=100,
                        node_budget=40_000,
                        time_budget_sec=0.9,
                        excluded_paths=exclusions,
                        cancel_event=cancel_event,
                    )
                    top_folders = [
                        {
                            "path": d["path"],
                            "name": os.path.basename(d["path"]) or d["path"],
                            "size_bytes": d["size_bytes"],
                            "category": "other_used",
                            "is_dir": True,
                        }
                        for d in t_res.get("top_directories", [])
                    ]
                    large_files = [
                        {
                            "path": f["path"],
                            "name": os.path.basename(f["path"]) or f["path"],
                            "size_bytes": f["size_bytes"],
                            "category": "other_used",
                            "is_dir": False,
                        }
                        for f in t_res.get("large_files", [])
                    ]
                    truncated = bool(t_res.get("stats", {}).get("truncated"))
                except OSError:
                    pass
                # Also enrich C: user-profile large media/dev/docs samples cleanly without blocking
                user_prof = os.path.expandvars(r"%USERPROFILE%")
                if os.path.isdir(user_prof) and os.path.splitdrive(os.path.abspath(user_prof))[0].upper() == drv:
                    try:
                        u_scan = scan_drive_breakdown_win32(
                            user_prof,
                            max_depth=4,
                            top_n=12,
                            min_file_mb=50,
                            node_budget=30_000,
                            time_budget_sec=0.65,
                            excluded_paths=exclusions,
                            cancel_event=cancel_event,
                        )
                        u_cats = u_scan.get("category_bytes", {})
                        for sm in u_scan.get("large_files", [])[:10]:
                            if not any(x.get("path", "").lower() == sm.get("path", "").lower() for x in large_files):
                                large_files.append(sm)
                        large_files.sort(key=lambda x: x["size_bytes"], reverse=True)
                        large_files = large_files[:20]
                        for ck_src, ck_dst in (("dev_ai", "dev_ai"), ("media_video", "app_media"), ("docs_office", "app_media")):
                            for sm in u_scan.get("category_samples", {}).get(ck_src, [])[:6]:
                                if not any(x.get("path", "").lower() == sm.get("path", "").lower() for x in cat_samples_c[ck_dst]):
                                    cat_samples_c[ck_dst].append(sm)
                        if u_cats.get("dev_ai", 0) > buckets["dev_ai"]:
                            buckets["dev_ai"] = min(int(u_cats["dev_ai"]), max(0, vol["used_bytes"] - buckets["system_temp"] - buckets["system_reserved"]))
                    except OSError:
                        pass
            ev_lf = _enrich_everything_large(min_mb=100, count=25)
            if ev_lf:
                large_files = ev_lf
                if not used_mft:
                    engine_mode = "everything_plus_win32"
            cat_samples_c["other_used"] = (top_folders[:10] + large_files[:10])[:18]

        known_sum = sum(buckets.values())
        other_used = max(0, vol["used_bytes"] - known_sum)
        segments = [
            {"id": "system_temp", "label": "系统临时与更新缓存", "bytes": buckets["system_temp"], "color": "#FF3B30"},
            {"id": "app_media", "label": "常用软件缓存与数据", "bytes": buckets["app_media"], "color": "#FF9F0A"},
            {"id": "dev_ai", "label": "开发与 AI 模型缓存", "bytes": buckets["dev_ai"], "color": "#AF52DE"},
            {"id": "system_reserved", "label": "休眠等系统保留", "bytes": buckets["system_reserved"], "color": "#5856D6"},
            {"id": "other_used", "label": "系统本体、软件与个人文件", "bytes": other_used, "color": "#007AFF"},
            {"id": "free", "label": "可用空间", "bytes": vol["free_bytes"], "color": "#E5E5EA"},
        ]
        category_samples = cat_samples_c
    else:
        detail_mode = "data_drive_detailed"
        drive_root = f"{drv}\\"
        used_mft = False
        scan_res: dict[str, Any] = {}

        if is_user_admin() and vol.get("fs_type", "").upper() == "NTFS" and not (cancel_event and cancel_event.is_set()):
            try:
                if progress_cb:
                    progress_cb(55, 100, f"正在通过内置 $MFT 内核直读扫描 {drv} 全盘...")
                scan_res = scan_drive_mft_direct(drv, excluded_paths=exclusions, top_n=25, min_file_mb=20)
                used_mft = True
                detail_mode = "ntfs_mft_direct"
                engine_mode = "ntfs_mft_direct"
                if local_index is not None:
                    local_index.replace_drive_index(
                        drv,
                        scan_res.get("index_entries", []),
                        source="ntfs_mft",
                        elapsed_ms=float(scan_res["stats"].get("elapsed_ms", 0.0)),
                    )
            except Exception:
                used_mft = False

        if not used_mft:
            def _scan_cb(done: int, tot: int, visited: int, cur_p: str) -> None:
                if progress_cb is not None:
                    leaf = os.path.basename(cur_p) or cur_p
                    progress_cb(done, tot, f"正在统计 {drv} 文件分类: {leaf} (已遍历 {visited:,} 项)")

            scan_res = scan_drive_breakdown_win32(
                drive_root,
                max_depth=5,
                top_n=25,
                min_file_mb=20,
                node_budget=120_000,
                time_budget_sec=1.8,
                excluded_paths=exclusions,
                progress_cb=_scan_cb if progress_cb else None,
                cancel_event=cancel_event,
            )
            engine_mode = "win32_fast"

        truncated = bool(scan_res.get("stats", {}).get("truncated"))
        cat_bytes = dict(scan_res.get("category_bytes", {}))
        top_folders = list(scan_res.get("top_folders", []))
        large_files = list(scan_res.get("large_files", []))
        category_samples = dict(scan_res.get("category_samples", {}))

        ev_lf = _enrich_everything_large(min_mb=20, count=25)
        if ev_lf:
            large_files = ev_lf
            if not used_mft:
                engine_mode = "everything_plus_win32"
            for item in ev_lf:
                c = item["category"]
                category_samples.setdefault(c, [])
                if not any(x.get("path", "").lower() == item["path"].lower() for x in category_samples[c]):
                    category_samples[c].append(item)

        # Ensure cache items discovered on this data drive appear cleanly under cache_temp
        rule_cache_bytes = sum(int(i.get("size_bytes", 0)) for i in caches.get("items", []))
        cache_temp_val = max(int(cat_bytes.get("cache_temp", 0)), rule_cache_bytes)
        media_val = int(cat_bytes.get("media_video", 0))
        dev_val = int(cat_bytes.get("dev_ai", 0))
        apps_val = int(cat_bytes.get("apps_archives", 0))
        docs_val = int(cat_bytes.get("docs_office", 0))

        for item in caches.get("items", []):
            if int(item.get("size_bytes", 0)) > 0:
                category_samples.setdefault("cache_temp", []).insert(
                    0,
                    {
                        "path": str(item.get("path", "")),
                        "name": str(item.get("name", "")),
                        "size_bytes": int(item.get("size_bytes", 0)),
                        "category": "cache_temp",
                        "is_dir": True,
                        "cleanable": bool(item.get("cleanable", False)),
                    },
                )

        known_sum = cache_temp_val + media_val + dev_val + apps_val + docs_val
        if known_sum > vol["used_bytes"] and known_sum > 0:
            ratio = vol["used_bytes"] / known_sum
            cache_temp_val = int(cache_temp_val * ratio)
            media_val = int(media_val * ratio)
            dev_val = int(dev_val * ratio)
            apps_val = int(apps_val * ratio)
            docs_val = max(0, vol["used_bytes"] - (cache_temp_val + media_val + dev_val + apps_val))
            known_sum = cache_temp_val + media_val + dev_val + apps_val + docs_val

        other_used = max(0, vol["used_bytes"] - known_sum)
        category_samples.setdefault("other_used", (top_folders[:10] + large_files[:10])[:18])
        segments = [
            {"id": "cache_temp", "label": "缓存与升级残留", "bytes": cache_temp_val, "color": "#FF3B30"},
            {"id": "media_video", "label": "视频、音频与图片", "bytes": media_val, "color": "#FF9F0A"},
            {"id": "dev_ai", "label": "开发代码与 AI 模型", "bytes": dev_val, "color": "#AF52DE"},
            {"id": "apps_archives", "label": "软件、镜像与压缩包", "bytes": apps_val, "color": "#007AFF"},
            {"id": "docs_office", "label": "文档与办公资料", "bytes": docs_val, "color": "#34C759"},
            {"id": "other_used", "label": "其它与深层目录文件", "bytes": other_used, "color": "#8E8E93"},
            {"id": "free", "label": "可用空间", "bytes": vol["free_bytes"], "color": "#E5E5EA"},
        ]

    for seg in segments:
        seg["pct"] = round(seg["bytes"] / total * 100, 2)

    return {
        "volume": vol,
        "segments": segments,
        "detail_mode": detail_mode,
        "engine_mode": engine_mode,
        "top_folders": top_folders,
        "large_files": large_files,
        "category_samples": category_samples,
        "scan_truncated": truncated,
        "reclaimable_bytes": caches.get("reclaimable_bytes", 0),
        "usn_journal": query_usn_journal_info(drv),
        "elapsed_ms": round((time.perf_counter() - started) * 1000, 1),
    }


def list_directory_children(
    raw_path: str,
    switchboard: Switchboard,
    *,
    caller: str = "local",
    top_n: int = 40,
) -> dict[str, Any]:
    """List direct child folders/files of any allowed path for interactive Overview drilldown."""
    from .cache_auditor import _measure_path_size_bounded
    from ..core.guardrails import is_reparse_point

    switchboard.require_module("drive_insight", caller=caller)
    expanded = os.path.expandvars(raw_path.strip())
    target = Path(expanded)
    if os.name == "nt" and not switchboard.is_drive_allowed(target):
        raise PermissionError(f"路径不在允许盘符范围内: {target}")
    if switchboard.is_path_excluded(target):
        raise PermissionError(f"路径在保护名单内: {target}")
    if not target.exists():
        raise FileNotFoundError(f"路径不存在: {target}")

    resolved = target.resolve()
    entries = _iter_win32_entries(str(resolved)) if resolved.is_dir() else []
    dir_tasks: list[tuple[str, str]] = []
    children: list[dict[str, Any]] = []
    skip_sys = {"$recycle.bin", "system volume information"}

    for name, is_dir, is_rep, size_b, mtime in entries:
        if name.lower() in skip_sys:
            continue
        full = os.path.join(str(resolved), name)
        if switchboard.is_path_excluded(full):
            continue
        if is_rep:
            children.append(
                {
                    "name": name,
                    "path": full,
                    "is_dir": is_dir,
                    "is_reparse": True,
                    "size_bytes": 0,
                    "category": "other_used",
                    "mtime": mtime,
                }
            )
        elif is_dir:
            dir_tasks.append((name, full))
        else:
            children.append(
                {
                    "name": name,
                    "path": full,
                    "is_dir": False,
                    "is_reparse": False,
                    "size_bytes": size_b,
                    "category": classify_file_category(full, name),
                    "mtime": mtime,
                }
            )

    if dir_tasks:
        from collections import defaultdict
        from concurrent.futures import ThreadPoolExecutor

        def _measure(pair: tuple[str, str]) -> dict[str, Any]:
            cname, cpath = pair
            cat_totals: dict[str, int] = defaultdict(int)
            total = 0
            files = 0
            seen = 0
            trunc = False
            started_d = time.monotonic()
            stack = [cpath]
            while stack:
                cur_d = stack.pop()
                if seen >= 12_000 or (time.monotonic() - started_d) >= 0.35:
                    trunc = True
                    break
                try:
                    subs = _iter_win32_entries(cur_d)
                except OSError:
                    continue
                for sname, sis_dir, srep, ssize, _smt in subs:
                    seen += 1
                    if seen >= 12_000 or (time.monotonic() - started_d) >= 0.35:
                        trunc = True
                        break
                    if srep:
                        continue
                    sp = os.path.join(cur_d, sname)
                    if sis_dir:
                        stack.append(sp)
                    else:
                        total += ssize
                        files += 1
                        cat_totals[classify_file_category(sp, sname)] += ssize
            dom_cat = max(cat_totals.items(), key=lambda kv: kv[1])[0] if cat_totals else classify_file_category(cpath + "\\", cname)
            return {
                "name": cname,
                "path": cpath,
                "is_dir": True,
                "is_reparse": False,
                "size_bytes": total,
                "file_count": files,
                "truncated": trunc,
                "category": dom_cat,
            }

        with ThreadPoolExecutor(max_workers=min(6, len(dir_tasks))) as pool:
            for item in pool.map(_measure, dir_tasks[:60]):
                children.append(item)

    children.sort(key=lambda c: int(c.get("size_bytes", 0)), reverse=True)
    parent_str = str(resolved.parent) if resolved.parent != resolved else None
    return {
        "path": str(resolved),
        "parent": parent_str,
        "total_children": len(entries),
        "children": children[:top_n],
    }


def scan_path_hotspots(
    raw_path: str,
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    caller: str = "local",
    max_depth: int = 3,
    top_n: int = 20,
    min_file_mb: int = 50,
    use_everything_for_big_files: bool = True,
    time_budget_sec: float = 6.0,
    progress_cb: Callable[[int, int, int, str], None] | None = None,
    cancel_event: threading.Event | None = None,
) -> dict[str, Any]:
    """Run bounded scan on `raw_path`, enriching drive roots with Everything big files."""
    switchboard.require_module("drive_insight", caller=caller)
    expanded = os.path.expandvars(raw_path)
    if os.name == "nt" and not switchboard.is_drive_allowed(expanded):
        raise PermissionError(f"目标路径不在允许扫描的盘符范围内: {expanded}")

    cfg = switchboard.load()
    if switchboard.is_path_excluded(expanded):
        raise PermissionError(f"目标路径在自定义排除保护名单内: {expanded}")
    exclusions = cfg.get("scope", {}).get("custom_exclusions", [])
    if switchboard.is_engine_enabled("win32_native") and os.name == "nt":
        result = scan_tree_win32_fast(
            expanded,
            max_depth=max_depth,
            top_n=top_n,
            min_file_mb=min_file_mb,
            time_budget_sec=time_budget_sec,
            excluded_paths=exclusions,
            progress_cb=progress_cb,
            cancel_event=cancel_event,
        )
    else:
        result = measure_tree_bounded(
            expanded,
            max_depth=max_depth,
            top_n=top_n,
            min_file_mb=min_file_mb,
            time_budget_sec=time_budget_sec,
            excluded_paths=exclusions,
        )

    if cancel_event is not None and cancel_event.is_set():
        return result

    drive, rest = os.path.splitdrive(os.path.abspath(expanded))
    is_drive_root = bool(drive) and rest in ("", "\\", "/")

    # Use Everything HTTP :26401 for instant top-N large files when targeting a drive root.
    if is_drive_root and use_everything_for_big_files and switchboard.is_engine_enabled("everything_http"):
        ev_cfg = cfg.get("engines", {}).get("everything_http", {})
        adapter = EverythingAdapter(ev_cfg.get("url", "http://127.0.0.1:26401"), ev_cfg.get("timeout_sec", 1.5))
        try:
            ev_files = adapter.find_large_files(drive, min_size_mb=min_file_mb, count=top_n)
            if ev_files:
                result["large_files"] = ev_files
                result["large_files_engine"] = "everything_http"
        except Exception as exc:
            result["everything_fallback_note"] = str(exc)

    # Compare with previous snapshot and record a fresh snapshot when scanning a drive root.
    if is_drive_root:
        try:
            vol = get_volume_info(drive)
            prev = ledger.get_previous_snapshot(drive)
            top_map = {d["path"]: d["size_bytes"] for d in result["top_directories"]}
            if prev:
                deltas: list[dict[str, Any]] = []
                prev_map = prev.get("hotspots", {})
                for path_key, cur_bytes in top_map.items():
                    old_bytes = int(prev_map.get(path_key, 0))
                    diff = cur_bytes - old_bytes
                    if diff != 0:
                        deltas.append({"path": path_key, "delta_bytes": diff, "current_bytes": cur_bytes})
                deltas.sort(key=lambda x: x["delta_bytes"], reverse=True)
                result["delta_since_last_scan"] = {
                    "previous_at": prev["created_at"],
                    "drive_free_delta_bytes": vol["free_bytes"] - prev["free_bytes"],
                    "top_directory_deltas": deltas[:10],
                }
            ledger.save_snapshot(drive, vol["free_bytes"], vol["used_bytes"], top_map)
        except OSError:
            pass

    return result


def _extract_hotspots_from_breakdown(breakdown_res: dict[str, Any]) -> dict[str, int]:
    hotspots: dict[str, int] = {}
    for f in breakdown_res.get("top_folders", [])[:20]:
        p = str(f.get("path", "")).strip()
        if p:
            hotspots[p] = max(hotspots.get(p, 0), int(f.get("size_bytes", 0)))
    for cat_key, items in (breakdown_res.get("category_samples") or {}).items():
        if cat_key == "other_used" and hotspots:
            continue
        for item in (items or [])[:8]:
            p = str(item.get("path", "")).strip()
            if p and p not in hotspots:
                hotspots[p] = int(item.get("size_bytes", 0))
    return hotspots


def record_breakdown_snapshot_if_stale(
    breakdown_res: dict[str, Any],
    ledger: Ledger,
    *,
    min_interval_sec: float = 7200.0,
    min_delta_bytes: int = 500 * 1024 * 1024,
) -> bool:
    """Silently persist a dashcam frame when free space shifted significantly or interval elapsed."""
    vol = breakdown_res.get("volume") or {}
    drv = str(vol.get("drive", "")).strip().upper()
    if not drv:
        return False
    free_b = int(vol.get("free_bytes", 0))
    used_b = int(vol.get("used_bytes", 0))
    prev = ledger.get_previous_snapshot(drv)
    if prev:
        delta_free = abs(free_b - int(prev.get("free_bytes", 0)))
        try:
            from datetime import datetime

            prev_dt = datetime.fromisoformat(str(prev["created_at"]))
            age_sec = (datetime.now(prev_dt.tzinfo) - prev_dt).total_seconds()
        except Exception:
            age_sec = min_interval_sec + 1.0
        if age_sec < min_interval_sec and delta_free < min_delta_bytes:
            return False
    hotspots = _extract_hotspots_from_breakdown(breakdown_res)
    ledger.save_snapshot(drv, free_b, used_b, hotspots)
    # Keep snapshot history bounded automatically so the timeline never bloats
    try:
        ledger.compact_snapshots(drv, keep_recent=4, max_keep=30)
    except Exception:
        pass
    return True


def capture_space_snapshot(
    drive: str,
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    caller: str = "local",
) -> dict[str, Any]:
    """Immediately capture and store a space dashcam frame for `drive`."""
    switchboard.require_module("drive_insight", caller=caller)
    drv = drive.strip().rstrip("\\/").upper()
    if os.name == "nt" and not drv.endswith(":"):
        drv += ":"
    bd = get_storage_breakdown(drv, switchboard, caller=caller)
    vol = bd["volume"]
    hotspots = _extract_hotspots_from_breakdown(bd)
    ledger.save_snapshot(drv, vol["free_bytes"], vol["used_bytes"], hotspots)
    return {
        "drive": drv,
        "free_bytes": vol["free_bytes"],
        "used_bytes": vol["used_bytes"],
        "hotspots_count": len(hotspots),
    }


def get_space_timeline(
    drive: str,
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    compare_snapshot_id: int | None = None,
    limit: int = 30,
    caller: str = "local",
) -> dict[str, Any]:
    """Build C-drive Dashcam / Space Time Machine timeline and folder delta comparison."""
    switchboard.require_module("drive_insight", caller=caller)
    drv = drive.strip().rstrip("\\/").upper()
    if os.name == "nt" and not drv.endswith(":"):
        drv += ":"
    cur_vol = get_volume_info(drv)
    snaps = ledger.list_snapshots(drv, limit=limit)

    chronological = list(reversed(snaps))
    points: list[dict[str, Any]] = []
    prev_free: int | None = None
    for s in chronological:
        fb = int(s["free_bytes"])
        points.append(
            {
                "id": s["id"],
                "created_at": s["created_at"],
                "free_bytes": fb,
                "free_gb": round(fb / (1024**3), 2),
                "used_bytes": int(s["used_bytes"]),
                "used_gb": round(int(s["used_bytes"]) / (1024**3), 2),
                "delta_free_bytes": (fb - prev_free) if prev_free is not None else 0,
                "hotspot_count": len(s.get("hotspots") or {}),
            }
        )
        prev_free = fb

    # Pick comparison frame: explicit ID -> else oldest frame when multiple frames exist -> else newest frame
    baseline = None
    if compare_snapshot_id is not None:
        baseline = next((s for s in snaps if s["id"] == int(compare_snapshot_id)), None)
    if baseline is None and snaps:
        baseline = snaps[-1] if len(snaps) > 1 else snaps[0]

    latest = snaps[0] if snaps else None
    folder_deltas: list[dict[str, Any]] = []
    diff_summary = None
    if baseline is not None:
        base_map = {str(k): int(v) for k, v in (baseline.get("hotspots") or {}).items()}
        cur_map = {str(k): int(v) for k, v in ((latest.get("hotspots") if latest else {}) or {}).items()}
        all_paths = set(base_map.keys()) | set(cur_map.keys())
        for p in all_paths:
            old_b = base_map.get(p, 0)
            new_b = cur_map.get(p, 0)
            delta_b = new_b - old_b
            if delta_b != 0:
                folder_deltas.append(
                    {
                        "path": p,
                        "name": os.path.basename(p.rstrip("\\/")) or p,
                        "old_bytes": old_b,
                        "new_bytes": new_b,
                        "delta_bytes": delta_b,
                    }
                )
        folder_deltas.sort(key=lambda x: abs(x["delta_bytes"]), reverse=True)
        diff_summary = {
            "from_snapshot_id": baseline["id"],
            "from_at": baseline["created_at"],
            "to_at": latest["created_at"] if latest else None,
            "free_delta_bytes": int(cur_vol["free_bytes"]) - int(baseline["free_bytes"]),
            "used_delta_bytes": int(cur_vol["used_bytes"]) - int(baseline["used_bytes"]),
            "folder_deltas": folder_deltas[:20],
        }

    return {
        "drive": drv,
        "current_volume": cur_vol,
        "snapshots": [
            {
                "id": s["id"],
                "created_at": s["created_at"],
                "free_gb": round(int(s["free_bytes"]) / (1024**3), 2),
                "used_gb": round(int(s["used_bytes"]) / (1024**3), 2),
            }
            for s in snaps
        ],
        "selected_compare_id": baseline["id"] if baseline else None,
        "points": points,
        "diff": diff_summary,
    }


def _classify_bloat_culprit(path_str: str) -> tuple[str, str]:
    low = path_str.lower()
    if "crashdump" in low or "minidump" in low or low.endswith(".dmp"):
        return ("疑似软件或系统崩溃转储 (.dmp) 暴涨", "cleanup")
    if "docker" in low or "vhdx" in low:
        return ("Docker / WSL 虚拟磁盘镜像膨胀", "migrate")
    if any(k in low for k in ("temp", "d3dscache", "dxcache", "glcache", "cache")):
        return ("临时文件或渲染/编译缓存堆积", "cleanup")
    if any(k in low for k in (".ollama", "huggingface", "uv", "pip", "npm")):
        return ("AI 模型权重或开发包缓存增长", "migrate")
    if any(k in low for k in ("wechat", "xwechat", "tencent", "jianying", "larkshell")):
        return ("聊天媒体或剪辑工程目录增长", "migrate")
    if "hiberfil.sys" in low or "pagefile.sys" in low:
        return ("Windows 休眠或虚拟内存系统文件", "inspect")
    return ("目录体积显著增长，建议下钻核验", "inspect")


def diagnose_space_thief(
    drive: str,
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    compare_snapshot_id: int | None = None,
    caller: str = "local",
) -> dict[str, Any]:
    """Identify what stole disk space compared to previous snapshots plus fast suspect checks."""
    timeline = get_space_timeline(
        drive,
        switchboard,
        ledger,
        compare_snapshot_id=compare_snapshot_id,
        caller=caller,
    )
    drv = timeline["drive"]
    diff = timeline.get("diff") or {}
    free_delta = int(diff.get("free_delta_bytes", 0) or 0)
    used_delta = int(diff.get("used_delta_bytes", 0) or 0)

    if free_delta <= -5 * 1024**3:
        alert_level = "critical"
        headline = f"{drv} 可用空间骤减 {round(abs(free_delta) / (1024**3), 2)} GB，已定位暴涨大户"
    elif free_delta <= -1 * 1024**3:
        alert_level = "warning"
        headline = f"{drv} 可用空间减少 {round(abs(free_delta) / (1024**3), 2)} GB"
    elif diff:
        alert_level = "normal"
        if free_delta > 0:
            headline = f"{drv} 相比对比快照净释放了 {round(free_delta / (1024**3), 2)} GB"
        else:
            headline = f"{drv} 空间变化平稳（未见 1 GB 以上突减）"
    else:
        alert_level = "no_baseline"
        headline = f"{drv} 暂无历史对比快照，已为您完成突发大户快速巡检"

    culprits: list[dict[str, Any]] = []
    for fd in diff.get("folder_deltas") or []:
        delta_b = int(fd.get("delta_bytes", 0))
        if delta_b <= 0:
            continue
        diag, action_hint = _classify_bloat_culprit(str(fd.get("path", "")))
        culprits.append(
            {
                "path": fd["path"],
                "name": fd["name"],
                "old_bytes": int(fd.get("old_bytes", 0)),
                "new_bytes": int(fd.get("new_bytes", 0)),
                "delta_bytes": delta_b,
                "delta_mb": round(delta_b / (1024 * 1024), 1),
                "diagnosis": diag,
                "action_hint": action_hint,
                "source": "snapshot_diff",
            }
        )

    # Fast suspect check (instant bounded check on common sudden-bloat locations on C:)
    suspect_specs = [
        ("CrashDumps 崩溃转储", os.path.expandvars(r"%LOCALAPPDATA%\CrashDumps")),
        ("Windows Minidump", r"C:\Windows\Minidump"),
        ("用户 Temp 临时目录", os.path.expandvars(r"%LOCALAPPDATA%\Temp")),
        ("Docker WSL 镜像", os.path.expandvars(r"%LOCALAPPDATA%\Docker\wsl")),
        ("Windows 更新下载缓存", r"C:\Windows\SoftwareDistribution\Download"),
    ]
    suspects: list[dict[str, Any]] = []
    if drv == "C:":
        for label, raw_p in suspect_specs:
            p = Path(raw_p)
            if not p.exists():
                continue
            try:
                mt = measure_tree_bounded(p, max_depth=2, top_n=1, node_budget=2500, time_budget_sec=0.35)
                sz = int(mt.get("total_bytes", 0))
            except Exception:
                sz = 0
            if sz >= 50 * 1024 * 1024:
                diag, action_hint = _classify_bloat_culprit(raw_p)
                suspects.append(
                    {
                        "name": label,
                        "path": raw_p,
                        "size_bytes": sz,
                        "size_mb": round(sz / (1024 * 1024), 1),
                        "diagnosis": diag,
                        "action_hint": action_hint,
                    }
                )
        suspects.sort(key=lambda x: x["size_bytes"], reverse=True)

    return {
        "drive": drv,
        "alert_level": alert_level,
        "headline": headline,
        "free_delta_bytes": free_delta,
        "used_delta_bytes": used_delta,
        "from_at": diff.get("from_at"),
        "to_at": diff.get("to_at"),
        "culprits": culprits[:12],
        "suspects": suspects,
        "snapshot_count": len(timeline.get("snapshots") or []),
    }
