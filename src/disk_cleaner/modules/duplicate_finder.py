"""Module 4: Cross-drive duplicate large file detection with reference-drive protection."""

from __future__ import annotations

import os
import threading
from pathlib import Path
from typing import Any, Callable

from ..core.switchboard import Switchboard
from ..engines.czkawka_adapter import CzkawkaAdapter
from ..engines.hash_cache import find_duplicates_native
from ..engines.python_scanner import find_duplicates_python


def find_duplicates(
    target_dirs: list[str],
    switchboard: Switchboard,
    *,
    reference_dirs: list[str] | None = None,
    min_size_mb: int = 10,
    caller: str = "local",
    progress_cb: Callable[[str, int, int], None] | None = None,
    cancel_event: threading.Event | None = None,
    max_groups: int = 1000,
) -> dict[str, Any]:
    """Find exact duplicate files across drives using czkawka BLAKE3, Win32 native, or Python SHA-256."""
    switchboard.require_module("duplicate_finder", caller=caller)
    cfg = switchboard.load()

    if progress_cb:
        progress_cb("正在检查目标目录与基准盘...", 10, 100)

    valid_targets: list[str] = []
    missing_targets: list[str] = []
    for raw in target_dirs:
        cleaned = str(raw).strip().strip('"').strip("'")
        if not cleaned:
            continue
        exp = os.path.expandvars(cleaned)
        if os.name == "nt" and not switchboard.is_drive_allowed(exp):
            raise PermissionError(f"扫描目录不在允许盘符范围内: {exp}")
        if Path(exp).exists():
            valid_targets.append(exp)
        else:
            missing_targets.append(exp)

    valid_refs: list[str] = []
    missing_refs: list[str] = []
    for raw in (reference_dirs or []):
        cleaned = str(raw).strip().strip('"').strip("'")
        if not cleaned:
            continue
        exp = os.path.expandvars(cleaned)
        if os.name == "nt" and not switchboard.is_drive_allowed(exp):
            raise PermissionError(f"参照目录不在允许盘符范围内: {exp}")
        if Path(exp).exists():
            valid_refs.append(exp)
        else:
            missing_refs.append(exp)

    if not valid_targets:
        return {
            "engine": "none",
            "target_dirs": valid_targets,
            "reference_dirs": valid_refs,
            "missing_targets": missing_targets,
            "missing_references": missing_refs,
            "total_groups": 0,
            "reclaimable_bytes": 0,
            "reclaimable_gb": 0.0,
            "groups": [],
        }

    cz_cfg = cfg.get("engines", {}).get("czkawka_cli", {})
    exclusions = cfg.get("scope", {}).get("custom_exclusions", [])
    engine_used = "python_fallback"
    groups: list[dict[str, Any]] = []

    if cz_cfg.get("enabled") and Path(cz_cfg.get("exe_path", "")).is_file():
        if progress_cb:
            progress_cb("正在通过 czkawka BLAKE3 极速比对重复文件...", 40, 100)
        adapter = CzkawkaAdapter(cz_cfg["exe_path"], timeout_sec=int(cz_cfg.get("timeout_sec", 60)))
        groups = adapter.scan_duplicates(
            valid_targets,
            reference_dirs=valid_refs or None,
            min_size_mb=min_size_mb,
            excluded_dirs=[r"C:\Windows", r"C:\Program Files", r"C:\Program Files (x86)", *exclusions],
        )
        engine_used = "czkawka_cli"
    elif switchboard.is_engine_enabled("win32_native") and os.name == "nt":
        if progress_cb:
            progress_cb("正在用内置 Win32 引擎收集大文件并比对哈希...", 20, 100)
        groups = find_duplicates_native(
            valid_targets,
            reference_dirs=valid_refs or None,
            min_size_mb=min_size_mb,
            excluded_paths=exclusions,
            progress_cb=progress_cb,
            cancel_event=cancel_event,
        )
        engine_used = "win32_native"
    elif switchboard.is_engine_enabled("python_fallback"):
        if progress_cb:
            progress_cb("正在用 Python 三段式 SHA-256 校验重复文件...", 25, 100)
        groups = find_duplicates_python(
            valid_targets,
            reference_dirs=valid_refs or None,
            min_size_mb=min_size_mb,
            progress_cb=progress_cb,
            cancel_event=cancel_event,
        )
    else:
        raise RuntimeError("没有可用的去重扫描引擎：请在高级设置里启用内置或外部去重引擎。")

    if progress_cb:
        progress_cb("正在整理去重分组结果...", 95, 100)
    reclaimable = sum(int(g.get("reclaimable_bytes", 0)) for g in groups)
    cap = max(50, int(max_groups))
    return {
        "engine": engine_used,
        "cancelled": bool(cancel_event is not None and cancel_event.is_set()),
        "target_dirs": valid_targets,
        "reference_dirs": valid_refs,
        "missing_targets": missing_targets,
        "missing_references": missing_refs,
        "total_groups": len(groups),
        "returned_groups": min(len(groups), cap),
        "reclaimable_bytes": reclaimable,
        "reclaimable_gb": round(reclaimable / (1024**3), 2),
        "groups": groups[:cap],
    }
