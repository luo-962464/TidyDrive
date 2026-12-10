"""Module 2 & 3: Data-driven system, app, and developer/AI cache auditing & safe cleanup."""

from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import threading
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path
from typing import Any, Callable

from ..core.guardrails import (
    RiskLevel,
    check_path_safety,
    get_recycle_bin_stats,
    is_reparse_point,
    move_to_recycle_bin,
)
from ..core.ledger import Ledger
from ..core.switchboard import Switchboard, default_project_root
from ..engines.win32_fast_scanner import _iter_win32_entries, measure_unique_physical_bytes

_INSTALLER_EXTS = {".exe", ".msi", ".msix", ".zip", ".7z", ".rar", ".iso", ".cab"}

_SAFE_APPDATA_ALLOW_NAMES = {
    "microsoft",
    "windows",
    "packages",
    "temp",
    "programs",
    "publishers",
    "connecteddevicesplatform",
    "d3dscache",
    "crashdumps",
    "squirreltemp",
    "peerdistrep",
    "comms",
    "elevateddiagnostics",
    "fontconfig",
    "iconcache.db",
    "google",
    "mozilla",
    "edge",
    "nvidia",
    "amd",
    "intel",
    "python",
    "pip",
    "uv",
    "npm",
    "npm-cache",
    "pnpm",
    "yarn",
    "scoop",
    "tencent",
    "wechat",
    "lark",
    "larkshell",
    "quark",
    "jianyingpro",
    "bytedance",
    "claude",
    "anthropicclaude",
    "postman",
    "docker",
    "ollama",
    "code",
    "cursor",
    "antigravity",
    "ugreen",
    "ugreen_nas_pro",
    "steam",
    "valve",
    "oracle",
    "java",
    "adobe",
    "apple",
    "jetbrains",
}


def _measure_path_size_bounded(
    target: Path,
    *,
    max_entries: int = 25_000,
    time_budget_sec: float = 1.2,
    cancel_event: threading.Event | None = None,
    min_age_days: float = 0.0,
    ext_filter: set[str] | None = None,
    top_level_only: bool = False,
) -> tuple[int, int, bool]:
    """Return (bytes, file_count, truncated) honoring optional age TTL & extension filter."""
    if cancel_event is not None and cancel_event.is_set():
        return 0, 0, True
    if not target.exists():
        return 0, 0, False
    if is_reparse_point(target):
        return 0, 0, False

    cutoff_ts = (time.time() - min_age_days * 86400.0) if min_age_days > 0 else 0.0

    if target.is_file():
        try:
            st = target.stat()
            if cutoff_ts > 0 and float(st.st_mtime) > cutoff_ts:
                return 0, 0, False
            if ext_filter is not None and target.suffix.lower() not in ext_filter:
                return 0, 0, False
            return int(st.st_size), 1, False
        except OSError:
            return 0, 0, False

    total = 0
    files = 0
    seen = 0
    truncated = False
    started = time.monotonic()
    stack = [str(target)]
    while stack:
        current = stack.pop()
        if (
            (cancel_event is not None and cancel_event.is_set())
            or seen >= max_entries
            or (time.monotonic() - started) >= time_budget_sec
        ):
            truncated = True
            break
        try:
            entries = _iter_win32_entries(current)
        except OSError:
            continue
        for name, is_dir, is_rep, size_bytes, mtime in entries:
            seen += 1
            if (
                (cancel_event is not None and cancel_event.is_set())
                or seen >= max_entries
                or (time.monotonic() - started) >= time_budget_sec
            ):
                truncated = True
                break
            if is_rep:
                continue
            if is_dir:
                if not top_level_only:
                    stack.append(os.path.join(current, name))
            else:
                if cutoff_ts > 0 and mtime > cutoff_ts:
                    continue
                if ext_filter is not None and Path(name).suffix.lower() not in ext_filter:
                    continue
                total += size_bytes
                files += 1
    return total, files, truncated


def load_cache_rules(rules_path: Path | None = None) -> list[dict[str, Any]]:
    path = rules_path or (default_project_root() / "config" / "rules_windows.json")
    with path.open("r", encoding="utf-8") as fh:
        data = json.load(fh)
    return list(data.get("rules", []))


def _infer_category(rule: dict[str, Any], module_id: str, action: str) -> str:
    if rule.get("category"):
        return str(rule["category"])
    if action == "migrate_candidate":
        return "migrate"
    if module_id == "dev_ai_cache":
        return "dev"
    if str(rule.get("id", "")).startswith("win_"):
        return "system"
    return "app"


def scan_known_caches(
    switchboard: Switchboard,
    *,
    caller: str = "local",
    modules_filter: list[str] | None = None,
    rules_path: Path | None = None,
    drive_filter: str | None = None,
    drive_filters: list[str] | set[str] | tuple[str, ...] | None = None,
    min_age_days: float = 0.0,
    progress_cb: Callable[[int, int, str], None] | None = None,
    cancel_event: threading.Event | None = None,
) -> dict[str, Any]:
    """Evaluate declarative Windows cache rules + user custom rules permitted by Switchboard."""
    started = time.perf_counter()
    cfg = switchboard.load()
    scope_cfg = cfg.get("scope", {})
    preview_timeout = float(scope_cfg.get("rule_preview_timeout_sec", 1.2))
    preview_max_entries = int(scope_cfg.get("rule_preview_max_entries", 25_000))
    best_data_drive = switchboard.best_migration_drive()

    def _expand_env_example(raw_ex: Any) -> str | None:
        if not raw_ex:
            return None
        return str(raw_ex).replace("{DATA_DRIVE}", best_data_drive)

    raw_filters: list[str] = []
    if drive_filters:
        raw_filters.extend(str(d) for d in drive_filters if str(d).strip())
    if drive_filter and str(drive_filter).strip():
        raw_filters.append(str(drive_filter))
    drv_filters: set[str] | None = None
    if raw_filters:
        drv_filters = set()
        for d in raw_filters:
            df = d.strip().rstrip("\\/").upper()
            drv_filters.add(df if df.endswith(":") else f"{df}:")

    rules = load_cache_rules(rules_path) + list(cfg.get("custom_rules", []))
    findings: list[dict[str, Any]] = []
    skipped_modules: set[str] = set()
    pending_targets: list[tuple[dict[str, Any], str, Path]] = []

    for rule in rules:
        module_id = str(rule.get("module", "system_app_cache"))
        if modules_filter and module_id not in modules_filter:
            continue
        if not switchboard.is_module_allowed(module_id, caller=caller):
            skipped_modules.add(module_id)
            continue

        raw_path = os.path.expandvars(str(rule["path"]))
        if os.name == "nt" and not switchboard.is_drive_allowed(raw_path):
            continue
        if drv_filters is not None and os.name == "nt":
            rule_drv = os.path.splitdrive(os.path.abspath(raw_path))[0].upper()
            if rule_drv not in drv_filters:
                continue

        glob_pattern = rule.get("glob")
        candidates: list[Path] = []
        base = Path(raw_path)
        if glob_pattern:
            if base.exists() and base.is_dir():
                candidates = sorted(base.glob(str(glob_pattern)))
        elif base.exists() or is_reparse_point(base):
            candidates = [base]

        for target in candidates:
            if switchboard.is_path_excluded(target):
                continue
            if is_reparse_point(target):
                findings.append(
                    {
                        "rule_id": rule["id"],
                        "module": module_id,
                        "category": "migrate",
                        "name": rule["name"],
                        "path": str(target),
                        "drive": os.path.splitdrive(os.path.abspath(str(target)))[0].upper(),
                        "risk": "L3",
                        "action": "already_redirected",
                        "size_bytes": 0,
                        "size_mb": 0.0,
                        "file_count": 0,
                        "truncated": False,
                        "already_redirected": True,
                        "cleanable": False,
                        "env_var": rule.get("env_var"),
                        "env_example": _expand_env_example(rule.get("env_example")),
                        "reason": "检测到该目录已是 NTFS 联接点/符号链接，已自动保护跳过。",
                    }
                )
            else:
                pending_targets.append((rule, module_id, target))

    total_tasks = len(pending_targets)
    if progress_cb is not None:
        progress_cb(0, total_tasks, "开始测算缓存项" if total_tasks else "当前盘无缓存规则")

    def _evaluate_one(task: tuple[dict[str, Any], str, Path]) -> dict[str, Any] | None:
        rule, module_id, target = task
        if cancel_event is not None and cancel_event.is_set():
            return None
        action = str(rule.get("action", "clean_children"))
        rule_age = float(rule.get("min_age_days", 0.0))
        eff_age = max(float(min_age_days or 0.0), rule_age)
        # Apply global age TTL only on cleanable targets, keeping L3 read-only diagnostics untouched.
        if action in ("inspect_only", "migrate_candidate"):
            eff_age = 0.0

        is_old_inst = action == "clean_old_installers"
        size_bytes, file_count, truncated = _measure_path_size_bounded(
            target,
            max_entries=preview_max_entries,
            time_budget_sec=preview_timeout,
            cancel_event=cancel_event,
            min_age_days=eff_age,
            ext_filter=_INSTALLER_EXTS if is_old_inst else None,
            top_level_only=is_old_inst,
        )
        if size_bytes == 0 and file_count == 0 and action != "inspect_only":
            return None

        hardlink_shared = 0
        tlow = str(target).lower()
        if size_bytes > 0 and target.is_dir() and any(k in tlow for k in ("\\uv\\cache", "\\pnpm\\", "\\winsxs")):
            hl = measure_unique_physical_bytes(target, max_files=2_500, time_budget_sec=0.35)
            hardlink_shared = int(hl.get("hardlink_shared_bytes", 0))

        risk_str = str(rule.get("risk", "L2"))
        verdict = check_path_safety(
            target,
            operation="recycle" if action.startswith("clean") else "inspect",
            risk=RiskLevel(risk_str),
        )
        cleanable = action.startswith("clean") and verdict.allowed and risk_str in ("L1", "L2")
        return {
            "rule_id": rule["id"],
            "module": module_id,
            "category": _infer_category(rule, module_id, action),
            "name": rule["name"],
            "path": str(target),
            "drive": os.path.splitdrive(os.path.abspath(str(target)))[0].upper(),
            "risk": risk_str,
            "action": action,
            "min_age_days": eff_age,
            "size_bytes": size_bytes,
            "size_mb": round(size_bytes / (1024 * 1024), 2),
            "file_count": file_count,
            "truncated": truncated,
            "hardlink_shared_bytes": hardlink_shared,
            "already_redirected": False,
            "cleanable": cleanable,
            "env_var": rule.get("env_var"),
            "env_example": _expand_env_example(rule.get("env_example")),
            "safety_note": verdict.reason,
            "reason": rule.get("reason", ""),
        }

    if pending_targets:
        done_count = 0
        workers = min(6, total_tasks)
        with ThreadPoolExecutor(max_workers=workers) as pool:
            fut_map = {pool.submit(_evaluate_one, t): t for t in pending_targets}
            for fut in as_completed(fut_map):
                done_count += 1
                item = fut.result()
                if item is not None:
                    findings.append(item)
                if progress_cb is not None:
                    progress_cb(done_count, total_tasks, str(fut_map[fut][0].get("name", "")))

    findings.sort(key=lambda item: item["size_bytes"], reverse=True)
    reclaimable = sum(f["size_bytes"] for f in findings if f["cleanable"])
    l1_bytes = sum(f["size_bytes"] for f in findings if f["cleanable"] and f["risk"] == "L1")
    l1_count = sum(1 for f in findings if f["cleanable"] and f["risk"] == "L1")
    l2_bytes = sum(f["size_bytes"] for f in findings if f["cleanable"] and f["risk"] == "L2")
    l2_count = sum(1 for f in findings if f["cleanable"] and f["risk"] == "L2")
    migrate_bytes = sum(f["size_bytes"] for f in findings if f.get("action") == "migrate_candidate")
    migrate_count = sum(1 for f in findings if f.get("action") == "migrate_candidate")
    rb_stats = None
    if drive_filter is None:
        try:
            rb_drives = sorted(drv_filters) if drv_filters else scope_cfg.get("allowed_drives")
            rb_stats = get_recycle_bin_stats(rb_drives)
        except Exception:
            rb_stats = None

    return {
        "items": findings,
        "total_found": len(findings),
        "reclaimable_bytes": reclaimable,
        "reclaimable_gb": round(reclaimable / (1024**3), 2),
        "summary": {
            "l1_bytes": l1_bytes,
            "l1_count": l1_count,
            "l2_bytes": l2_bytes,
            "l2_count": l2_count,
            "migrate_bytes": migrate_bytes,
            "migrate_count": migrate_count,
        },
        "recycle_bin": rb_stats,
        "skipped_disabled_modules": sorted(skipped_modules),
        "drive_filter": drive_filter,
        "drive_filters": sorted(drv_filters) if drv_filters else None,
        "elapsed_ms": round((time.perf_counter() - started) * 1000, 1),
    }


def inspect_cache_children(
    raw_path: str,
    switchboard: Switchboard,
    *,
    caller: str = "local",
    top_n: int = 25,
    min_age_days: float = 0.0,
    only_installers: bool = False,
) -> dict[str, Any]:
    """List top largest direct child files/folders inside an audited cache directory."""
    if not (
        switchboard.is_module_allowed("system_app_cache", caller=caller)
        or switchboard.is_module_allowed("dev_ai_cache", caller=caller)
        or switchboard.is_module_allowed("c_drive_migrator", caller=caller)
    ):
        switchboard.require_module("system_app_cache", caller=caller)

    expanded = os.path.expandvars(raw_path.strip())
    target = Path(expanded)
    if os.name == "nt" and not switchboard.is_drive_allowed(target):
        raise PermissionError(f"路径不在允许盘符范围内: {target}")
    if switchboard.is_path_excluded(target):
        raise PermissionError(f"路径在保护排除名单内: {target}")
    if not target.exists():
        return {"path": str(target), "children": [], "total_children": 0}
    if is_reparse_point(target):
        return {"path": str(target), "children": [], "total_children": 0, "is_reparse_point": True}
    if target.is_file():
        sz = int(target.stat().st_size)
        return {
            "path": str(target),
            "total_children": 1,
            "children": [
                {
                    "name": target.name,
                    "path": str(target),
                    "is_dir": False,
                    "size_bytes": sz,
                    "cleanable": check_path_safety(target, operation="recycle", risk=RiskLevel.L2).allowed,
                }
            ],
        }

    cutoff_ts = (time.time() - float(min_age_days) * 86400.0) if float(min_age_days or 0.0) > 0 else 0.0
    raw_entries = _iter_win32_entries(str(target))
    parent_safety = check_path_safety(target, operation="recycle", risk=RiskLevel.L2)
    dir_tasks: list[tuple[str, str]] = []
    children: list[dict[str, Any]] = []

    for name, is_dir, is_rep, size_bytes, mtime in raw_entries:
        child_path = os.path.join(str(target), name)
        if switchboard.is_path_excluded(child_path):
            continue
        if is_rep:
            if not only_installers:
                children.append(
                    {
                        "name": name,
                        "path": child_path,
                        "is_dir": is_dir,
                        "is_reparse": True,
                        "size_bytes": 0,
                        "mtime": mtime,
                        "cleanable": False,
                    }
                )
        elif is_dir:
            if not only_installers:
                dir_tasks.append((name, child_path))
        else:
            if only_installers and Path(name).suffix.lower() not in _INSTALLER_EXTS:
                continue
            if cutoff_ts > 0 and mtime > cutoff_ts:
                continue
            children.append(
                {
                    "name": name,
                    "path": child_path,
                    "is_dir": False,
                    "is_reparse": False,
                    "size_bytes": size_bytes,
                    "mtime": mtime,
                    "cleanable": parent_safety.allowed and check_path_safety(child_path, operation="recycle", risk=RiskLevel.L2).allowed,
                }
            )

    if dir_tasks:
        def _measure_child(pair: tuple[str, str]) -> dict[str, Any]:
            cname, cpath = pair
            sz, files, trunc = _measure_path_size_bounded(
                Path(cpath),
                max_entries=10_000,
                time_budget_sec=0.35,
                min_age_days=float(min_age_days or 0.0),
            )
            return {
                "name": cname,
                "path": cpath,
                "is_dir": True,
                "is_reparse": False,
                "size_bytes": sz,
                "file_count": files,
                "truncated": trunc,
                "cleanable": parent_safety.allowed and check_path_safety(cpath, operation="recycle", risk=RiskLevel.L2).allowed,
            }

        with ThreadPoolExecutor(max_workers=min(4, len(dir_tasks))) as pool:
            for res_child in pool.map(_measure_child, dir_tasks[:60]):
                if float(min_age_days or 0.0) > 0 and res_child["size_bytes"] == 0:
                    continue
                children.append(res_child)

    children.sort(key=lambda c: int(c.get("size_bytes", 0)), reverse=True)
    return {
        "path": str(target),
        "total_children": len(raw_entries),
        "children": children[:top_n],
    }


def _tokenize_app_name(raw: str) -> set[str]:
    low = re.sub(r"[^a-z0-9\u4e00-\u9fff]+", " ", raw.lower())
    return {tok for tok in low.split() if len(tok) >= 3}


def list_installed_programs() -> list[dict[str, Any]]:
    """Return installed Windows applications from Uninstall registry keys and Program Files."""
    programs: list[dict[str, Any]] = []
    if os.name != "nt":
        return programs

    seen_names: set[str] = set()
    try:
        import winreg

        roots = [
            (winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
            (winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
            (winreg.HKEY_CURRENT_USER, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
        ]
        for hive, subkey in roots:
            try:
                with winreg.OpenKey(hive, subkey) as key:
                    count, _, _ = winreg.QueryInfoKey(key)
                    for i in range(count):
                        try:
                            sname = winreg.EnumKey(key, i)
                            with winreg.OpenKey(key, sname) as sk:
                                fields: dict[str, Any] = {}
                                for field in ("DisplayName", "Publisher", "InstallLocation", "DisplayIcon", "EstimatedSize", "SystemComponent"):
                                    try:
                                        val, _ = winreg.QueryValueEx(sk, field)
                                        fields[field] = val
                                    except OSError:
                                        pass
                                if int(fields.get("SystemComponent") or 0) == 1:
                                    continue
                                display_name = str(fields.get("DisplayName") or "").strip()
                                if not display_name:
                                    continue
                                publisher = str(fields.get("Publisher") or "").strip()
                                install_loc = str(fields.get("InstallLocation") or "").strip().strip('"')
                                if not install_loc and fields.get("DisplayIcon"):
                                    icon_path = str(fields["DisplayIcon"]).strip().strip('"').split(",")[0].strip()
                                    if icon_path and Path(icon_path).suffix.lower() == ".exe":
                                        install_loc = str(Path(icon_path).parent)
                                key_norm = display_name.lower()
                                if key_norm in seen_names:
                                    continue
                                seen_names.add(key_norm)
                                toks = _tokenize_app_name(sname) | _tokenize_app_name(display_name) | _tokenize_app_name(publisher)
                                if install_loc:
                                    toks |= _tokenize_app_name(Path(install_loc).name)
                                try:
                                    est_kb = int(fields.get("EstimatedSize") or 0)
                                except (TypeError, ValueError):
                                    est_kb = 0
                                programs.append(
                                    {
                                        "display_name": display_name,
                                        "publisher": publisher,
                                        "install_location": install_loc,
                                        "estimated_size_kb": est_kb,
                                        "tokens": toks,
                                    }
                                )
                        except OSError:
                            continue
            except OSError:
                continue
    except Exception:
        pass

    return programs


def _collect_installed_app_tokens() -> set[str]:
    """Read installed Windows programs, Program Files dirs, and running processes."""
    tokens: set[str] = set(_SAFE_APPDATA_ALLOW_NAMES)
    if os.name != "nt":
        return tokens

    for prog in list_installed_programs():
        tokens |= set(prog.get("tokens") or ())

    for pf in (
        os.environ.get("ProgramFiles", r"C:\Program Files"),
        os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"),
        os.path.expandvars(r"%LOCALAPPDATA%\Programs"),
    ):
        p = Path(pf)
        if p.is_dir():
            try:
                for entry in _iter_win32_entries(str(p)):
                    if entry[1]:
                        tokens |= _tokenize_app_name(entry[0])
            except OSError:
                pass
    return tokens


def scan_orphan_app_leftovers(
    switchboard: Switchboard,
    *,
    caller: str = "local",
    min_size_mb: int = 20,
    rules_path: Path | None = None,
    appdata_roots: list[Path] | None = None,
    installed_tokens_override: set[str] | None = None,
) -> dict[str, Any]:
    """Find large AppData directories that don't match any currently installed app."""
    switchboard.require_module("system_app_cache", caller=caller)
    started = time.perf_counter()
    installed_tokens = installed_tokens_override if installed_tokens_override is not None else _collect_installed_app_tokens()

    known_rule_norms = set()
    for r in load_cache_rules(rules_path):
        known_rule_norms.add(os.path.abspath(os.path.expandvars(str(r["path"]))).rstrip("\\/").lower())

    roots = appdata_roots or [
        Path(os.path.expandvars(r"%LOCALAPPDATA%")),
        Path(os.path.expandvars(r"%APPDATA%")),
    ]
    min_bytes = max(1, int(min_size_mb)) * 1024 * 1024
    candidates: list[Path] = []

    for rdir in roots:
        if not rdir.is_dir():
            continue
        if os.name == "nt" and not switchboard.is_drive_allowed(rdir):
            continue
        try:
            entries = _iter_win32_entries(str(rdir))
        except OSError:
            continue
        for name, is_dir, is_rep, _sz, _mt in entries:
            if not is_dir or is_rep or name.startswith(".") or ".bak_migrate_" in name.lower():
                continue
            full = rdir / name
            norm = os.path.abspath(str(full)).rstrip("\\/").lower()
            if norm in known_rule_norms or switchboard.is_path_excluded(full):
                continue
            name_tokens = _tokenize_app_name(name)
            if name.lower() in _SAFE_APPDATA_ALLOW_NAMES or (name_tokens & installed_tokens):
                continue
            candidates.append(full)

    items: list[dict[str, Any]] = []

    def _probe(folder: Path) -> dict[str, Any] | None:
        sz, files, trunc = _measure_path_size_bounded(folder, max_entries=15_000, time_budget_sec=0.35)
        if sz < min_bytes:
            return None
        verdict = check_path_safety(folder, operation="recycle", risk=RiskLevel.L2)
        if not verdict.allowed:
            return None
        rid = "orphan_" + hashlib.sha1(str(folder).lower().encode("utf-8")).hexdigest()[:8]
        return {
            "rule_id": rid,
            "module": "system_app_cache",
            "category": "orphan",
            "name": f"疑似卸载残留: {folder.name}",
            "path": str(folder),
            "drive": os.path.splitdrive(os.path.abspath(str(folder)))[0].upper(),
            "risk": "L2",
            "action": "clean_file",
            "size_bytes": sz,
            "size_mb": round(sz / (1024 * 1024), 2),
            "file_count": files,
            "truncated": trunc,
            "already_redirected": False,
            "cleanable": True,
            "orphan_candidate": True,
            "safety_note": verdict.reason,
            "reason": f"未在已安装程序列表匹配到「{folder.name}」，可能是卸载软件留下的旧目录；清理前建议先点「✨ AI 识别」确认。",
        }

    if candidates:
        with ThreadPoolExecutor(max_workers=min(6, len(candidates))) as pool:
            for item in pool.map(_probe, candidates):
                if item is not None:
                    items.append(item)

    items.sort(key=lambda x: x["size_bytes"], reverse=True)
    total_bytes = sum(it["size_bytes"] for it in items)
    return {
        "items": items,
        "total_found": len(items),
        "reclaimable_bytes": total_bytes,
        "reclaimable_gb": round(total_bytes / (1024**3), 2),
        "elapsed_ms": round((time.perf_counter() - started) * 1000, 1),
    }


_EXPLORER_LOCK = threading.Lock()
_EXPLORER_LAST_OPEN: dict[tuple[str, bool], float] = {}
_EXPLORER_LAST_ANY: float = 0.0


def open_in_explorer(
    raw_path: str,
    switchboard: Switchboard,
    *,
    select_parent: bool = False,
    cooldown_sec: float = 1.5,
) -> dict[str, Any]:
    """Open `raw_path` in Windows Explorer safely without resolving junctions away or spamming windows."""
    global _EXPLORER_LAST_ANY
    expanded = os.path.expandvars(raw_path.strip())
    if not expanded:
        raise ValueError("路径不能为空")
    abs_str = os.path.abspath(expanded)
    target = Path(abs_str)
    if os.name == "nt" and not switchboard.is_drive_allowed(target):
        raise PermissionError(f"路径不在允许盘符范围内: {target}")
    target_is_reparse = is_reparse_point(target)
    if not target.exists() and not target_is_reparse:
        raise FileNotFoundError(f"路径不存在: {target}")
    if os.name != "nt":
        return {"opened": False, "path": abs_str, "reason": "仅 Windows 支持资源管理器打开"}

    now = time.monotonic()
    key = (abs_str.rstrip("\\/").lower(), bool(select_parent or target_is_reparse))
    if cooldown_sec > 0:
        with _EXPLORER_LOCK:
            last_same = _EXPLORER_LAST_OPEN.get(key, 0.0)
            if (now - last_same) < cooldown_sec or (now - _EXPLORER_LAST_ANY) < min(0.45, cooldown_sec):
                return {"opened": False, "debounced": True, "path": abs_str}
            _EXPLORER_LAST_OPEN[key] = now
            _EXPLORER_LAST_ANY = now

    # Keep junction/symlink paths un-resolved and highlight them inside their original parent folder!
    if select_parent or target_is_reparse or not target.is_dir():
        args = ["explorer.exe", f"/select,{abs_str}"]
    else:
        args = ["explorer.exe", abs_str]
    subprocess.Popen(args)
    return {
        "opened": True,
        "debounced": False,
        "selected_parent": bool(select_parent or target_is_reparse),
        "path": abs_str,
    }


def _collect_aged_targets(root: Path, cutoff_ts: float, *, max_collect: int = 4_000) -> list[Path]:
    """Collect aged files cleanly without deleting sibling directories containing recent files."""
    out: list[Path] = []
    stack = [root]
    while stack and len(out) < max_collect:
        cur = stack.pop()
        try:
            for child in cur.iterdir():
                if is_reparse_point(child):
                    continue
                if child.is_dir():
                    stack.append(child)
                else:
                    try:
                        if float(child.stat().st_mtime) <= cutoff_ts:
                            out.append(child)
                            if len(out) >= max_collect:
                                break
                    except OSError:
                        continue
        except OSError:
            continue
    return out


def execute_cleanup_items(
    items: list[dict[str, Any]],
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    dry_run: bool = False,
    default_min_age_days: float = 0.0,
) -> dict[str, Any]:
    """Safely send selected cleanup targets to Windows Recycle Bin."""
    results: list[dict[str, Any]] = []
    total_freed = 0

    for entry in items:
        raw_path = str(entry.get("path", "")).strip()
        action = str(entry.get("action", "clean_children"))
        risk = RiskLevel(str(entry.get("risk", "L2")))
        module_id = str(entry.get("module", "system_app_cache"))
        eff_age = max(float(default_min_age_days or 0.0), float(entry.get("min_age_days", 0.0)))

        if not raw_path:
            continue
        if not switchboard.is_module_allowed(module_id, caller="local"):
            results.append({"path": raw_path, "status": "blocked", "reason": f"模块 {module_id} 未开启"})
            continue
        if os.name == "nt" and not switchboard.is_drive_allowed(raw_path):
            results.append({"path": raw_path, "status": "blocked", "reason": "目标盘符不在允许范围"})
            continue
        if switchboard.is_path_excluded(raw_path):
            results.append({"path": raw_path, "status": "blocked", "reason": "命中自定义排除保护名单"})
            continue

        verdict = check_path_safety(raw_path, operation="recycle", risk=risk)
        if not verdict.allowed:
            results.append({"path": raw_path, "status": "blocked", "reason": verdict.reason})
            ledger.record_operation(
                action="recycle_blocked",
                target_path=raw_path,
                bytes_affected=0,
                risk_level=risk.value,
                status="blocked",
                detail=verdict.reason,
            )
            continue

        target = Path(os.path.expandvars(raw_path))
        if not target.exists():
            results.append({"path": raw_path, "status": "skipped", "reason": "路径不存在"})
            continue

        if action == "clean_old_installers" and target.is_dir():
            cutoff_ts = time.time() - (eff_age or 30.0) * 86400.0
            sub_targets = []
            for p in target.iterdir():
                if not p.is_file() or is_reparse_point(p):
                    continue
                if p.suffix.lower() not in _INSTALLER_EXTS:
                    continue
                try:
                    if float(p.stat().st_mtime) <= cutoff_ts:
                        sub_targets.append(p)
                except OSError:
                    continue
            def _safe_sz(fp: Path) -> int:
                try:
                    return int(fp.stat().st_size) if fp.exists() else 0
                except OSError:
                    return 0

            before_bytes = sum(_safe_sz(p) for p in sub_targets)
            recycle_res = move_to_recycle_bin(sub_targets, dry_run=dry_run)
            moved_count = len(recycle_res.get("would_move" if dry_run else "moved", []))
            remaining = sum(_safe_sz(p) for p in sub_targets)
            freed = 0 if dry_run else max(0, before_bytes - remaining)
        elif action == "clean_children" and target.is_dir():
            if eff_age > 0:
                cutoff_ts = time.time() - eff_age * 86400.0
                sub_targets = _collect_aged_targets(target, cutoff_ts)

                def _safe_sz2(fp: Path) -> int:
                    try:
                        return int(fp.stat().st_size) if fp.exists() else 0
                    except OSError:
                        return 0

                before_bytes = sum(_safe_sz2(p) for p in sub_targets)
                recycle_res = move_to_recycle_bin(sub_targets, dry_run=dry_run)
                moved_count = len(recycle_res.get("would_move" if dry_run else "moved", []))
                remaining = sum(_safe_sz2(p) for p in sub_targets)
                freed = 0 if dry_run else max(0, before_bytes - remaining)
            else:
                sub_targets = [p for p in target.iterdir() if not is_reparse_point(p)]
                before_bytes, _, _ = _measure_path_size_bounded(target, max_entries=10_000, time_budget_sec=0.8)
                recycle_res = move_to_recycle_bin(sub_targets, dry_run=dry_run)
                moved_count = len(recycle_res.get("would_move" if dry_run else "moved", []))
                after_bytes = before_bytes if dry_run else _measure_path_size_bounded(target, max_entries=10_000, time_budget_sec=0.8)[0]
                freed = 0 if dry_run else max(0, before_bytes - after_bytes)
        else:
            sub_targets = [target]
            before_bytes, _, _ = _measure_path_size_bounded(target, max_entries=10_000, time_budget_sec=0.8)
            recycle_res = move_to_recycle_bin(sub_targets, dry_run=dry_run)
            moved_count = len(recycle_res.get("would_move" if dry_run else "moved", []))
            after_bytes = before_bytes if dry_run else _measure_path_size_bounded(target, max_entries=10_000, time_budget_sec=0.8)[0]
            freed = 0 if dry_run else max(0, before_bytes - after_bytes)

        total_freed += freed

        status = "dry_run" if dry_run else ("ok" if moved_count > 0 or not recycle_res.get("skipped") else "partial")
        results.append(
            {
                "path": raw_path,
                "status": status,
                "moved_count": moved_count,
                "freed_bytes": freed,
                "would_free_bytes": before_bytes if dry_run else freed,
                "skipped": recycle_res.get("skipped", []),
            }
        )
        if not dry_run:
            ledger.record_operation(
                action="move_to_recycle_bin",
                target_path=raw_path,
                bytes_affected=freed,
                risk_level=risk.value,
                status=status,
                detail=f"moved_items={moved_count}",
            )

    return {
        "dry_run": dry_run,
        "total_freed_bytes": total_freed,
        "total_freed_mb": round(total_freed / (1024 * 1024), 2),
        "results": results,
    }
