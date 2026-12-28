"""Unified service facade shared by the desktop UI server and MCP server."""

from __future__ import annotations

import copy
import os
import subprocess
import sys
import threading
import time
import uuid
from pathlib import Path
from typing import Any

from .core import ai_advisor, guardrails
from .core.ledger import Ledger
from .core.progress import JobTracker
from .core.switchboard import Switchboard, default_project_root
from .engines.czkawka_adapter import CzkawkaAdapter
from .engines.everything_adapter import EverythingAdapter, detect_everything_installation
from .engines.local_index import LocalFileIndex, build_drive_index
from .engines.ntfs_journal import is_user_admin
from .engines.tool_discovery import detect_wiztree_installation, get_optional_tools_catalog
from .modules import cache_auditor, drive_insight, duplicate_finder, migrator, smart_archive

_CACHE_TTL_SEC = 300.0
_SCAN_AFFECTING_SETTINGS_KEYS = frozenset({"scope", "engines", "modules", "custom_rules"})


class DiskCleanerService:
    """Single source of truth for all disk inspection, cleanup, and switchboard operations."""

    def __init__(
        self,
        *,
        switchboard: Switchboard | None = None,
        ledger: Ledger | None = None,
        rules_path: Path | None = None,
    ) -> None:
        self.switchboard = switchboard or Switchboard()
        self.ledger = ledger or Ledger()
        self.rules_path = rules_path
        self.local_index = LocalFileIndex(db_path=self.ledger.db_path.parent / "file_index.db")
        self.jobs = JobTracker()
        self._cache_lock = threading.Lock()
        self._prewarm_lock = threading.Lock()
        self._prewarm_started = False
        self._breakdown_cache: dict[tuple[str, str], tuple[float, dict[str, Any]]] = {}
        self._tree_cache: dict[tuple[str, str, int, int, int], tuple[float, dict[str, Any]]] = {}
        self._mig_discover_cache: dict[str, tuple[float, dict[str, Any]]] = {}
        self._sw_audit_cache: dict[tuple[str, int], tuple[float, dict[str, Any]]] = {}
        self._last_dup_groups: list[dict[str, Any]] = []
        self._last_dup_paths: set[str] = set()
        self._migrate_legacy_ai_secrets()

    def _migrate_legacy_ai_secrets(self) -> None:
        """One-time migration sealing any plaintext keys left in settings.json into DPAPI SecretStore."""
        try:
            cfg = self.switchboard.load()
            ai_cfg = cfg.get("ai", {})
            profiles = ai_cfg.get("profiles", [])
            if not isinstance(profiles, list):
                return
            store = self.switchboard.secret_store()
            changed = False
            new_profiles: list[dict[str, Any]] = []
            for p in profiles:
                if not isinstance(p, dict):
                    continue
                np = dict(p)
                raw_key = str(np.get("api_key", "") or "").strip()
                pid = str(np.get("id", "")).strip()
                if raw_key and pid:
                    store.set_secret(
                        pid,
                        raw_key,
                        provider=str(np.get("provider", "")),
                        base_url=str(np.get("base_url", "")),
                    )
                    np["api_key"] = ""
                    changed = True
                new_profiles.append(np)
            if changed:
                self.switchboard.update({"ai": {"profiles": new_profiles}})
        except Exception:
            pass

    def _invalidate_caches(self) -> None:
        with self._cache_lock:
            self._breakdown_cache.clear()
            self._tree_cache.clear()
            self._mig_discover_cache.clear()
            self._sw_audit_cache.clear()
        try:
            self.ledger.invalidate_ui_snapshots()
        except Exception:
            pass

    def get_settings(self) -> dict[str, Any]:
        cfg = self.switchboard.load()
        cfg["ai"] = ai_advisor.sanitize_ai_settings(cfg.get("ai", {}), secret_store=self.switchboard.secret_store())
        cfg["_paths"] = {
            "settings_file": str(self.switchboard.settings_path),
            "ledger_db": str(self.ledger.db_path),
            "rules_file": str(self.rules_path or (default_project_root() / "config" / "rules_windows.json")),
            "python_exe": sys.executable,
            "src_dir": str(default_project_root() / "src"),
            "launch_cmd": str(default_project_root() / "launch.cmd"),
            "best_data_drive": self.switchboard.best_migration_drive(),
        }
        return cfg

    def update_settings(self, patch: dict[str, Any]) -> dict[str, Any]:
        clean_patch = {k: v for k, v in patch.items() if k not in ("_paths", "ai")}
        if isinstance(patch.get("ai"), dict):
            # Allow toggling scalar flags safely without clobbering saved API keys inside profiles
            ai_patch = {
                k: v
                for k, v in patch["ai"].items()
                if k in ("enabled", "active_profile_id", "send_filenames", "timeout_sec")
            }
            if ai_patch:
                clean_patch["ai"] = ai_patch
        should_invalidate = any(k in _SCAN_AFFECTING_SETTINGS_KEYS for k in clean_patch)
        self.switchboard.update(clean_patch)
        if should_invalidate:
            self._invalidate_caches()
        return self.get_settings()

    def reset_settings(self) -> dict[str, Any]:
        self.switchboard.reset_to_defaults()
        self._invalidate_caches()
        return self.get_settings()

    def test_engine(self, engine_id: str, overrides: dict[str, Any] | None = None) -> dict[str, Any]:
        cfg = self.switchboard.load().get("engines", {}).get(engine_id, {})
        merged = {**cfg, **(overrides or {})}
        if engine_id == "everything_http":
            res = EverythingAdapter(
                str(merged.get("url", "http://127.0.0.1:26401")),
                float(merged.get("timeout_sec", 1.5)),
            ).health_check()
            exe_path = detect_everything_installation()
            res["enabled"] = bool(merged.get("enabled", False))
            res["exe_detected"] = bool(exe_path)
            res["exe_path"] = exe_path or ""
            return res
        if engine_id == "czkawka_cli":
            return CzkawkaAdapter(str(merged.get("exe_path", ""))).health_check()
        if engine_id == "wiztree_csv":
            exe = detect_wiztree_installation(str(merged.get("exe_path", ""))) or ""
            return {"available": bool(exe) and Path(exe).is_file(), "exe_path": exe}
        if engine_id == "win32_native":
            return {"available": True, "mode": "Win32 FindFirstFileExW 多线程 + SQLite 特征缓存"}
        if engine_id == "python_fallback":
            return {"available": True}
        raise KeyError(f"Unknown engine: {engine_id}")

    def get_drives_overview(self, *, caller: str = "local") -> dict[str, Any]:
        return drive_insight.get_drives_overview(self.switchboard, self.ledger, caller=caller)

    @staticmethod
    def _normalize_drive(drive: str) -> str:
        drv_norm = drive.strip().rstrip("\\/").upper()
        if os.name == "nt" and not drv_norm.endswith(":"):
            drv_norm += ":"
        return drv_norm

    def get_bootstrap_payload(self, *, drive: str = "C:", caller: str = "local") -> dict[str, Any]:
        """Single-roundtrip startup payload: overview + settings + instant breakdown snapshot if available."""
        drv_norm = self._normalize_drive(drive)
        overview = self.get_drives_overview(caller=caller)
        settings = self.get_settings()

        breakdown: dict[str, Any] | None = None
        cache_key = (caller, drv_norm)
        with self._cache_lock:
            entry = self._breakdown_cache.get(cache_key)
            if entry and (time.monotonic() - entry[0]) <= _CACHE_TTL_SEC:
                breakdown = copy.deepcopy(entry[1])
                breakdown["cached"] = True
                breakdown["from_snapshot"] = False

        if breakdown is None:
            try:
                snap = self.ledger.get_ui_snapshot(f"breakdown:{caller}:{drv_norm}")
                if snap:
                    breakdown = copy.deepcopy(snap["payload"])
                    breakdown["cached"] = True
                    breakdown["from_snapshot"] = True
                    breakdown["snapshot_at"] = snap["updated_iso"]
            except Exception:
                breakdown = None

        return {
            "drive": drv_norm,
            "overview": overview,
            "settings": settings,
            "breakdown": breakdown,
        }

    def start_background_prewarm(self, *, primary_drive: str = "C:") -> bool:
        """Silently warm secondary drives and migration discovery in a daemon thread."""
        with self._prewarm_lock:
            if self._prewarm_started:
                return False
            self._prewarm_started = True

        primary_norm = self._normalize_drive(primary_drive)

        def _worker() -> None:
            try:
                cfg = self.switchboard.load()
                allowed = [self._normalize_drive(str(d)) for d in cfg.get("scope", {}).get("allowed_drives", []) if str(d).strip()]
                for drv in allowed:
                    if drv == primary_norm:
                        continue
                    try:
                        self.get_storage_breakdown(drv, caller="local", force_refresh=False)
                    except Exception:
                        continue
                if self.switchboard.is_module_enabled("c_drive_migrator"):
                    try:
                        self.discover_migration_candidates(caller="local", force_refresh=False)
                    except Exception:
                        pass
            except Exception:
                pass

        threading.Thread(target=_worker, name="tidydrive-prewarm", daemon=True).start()
        return True

    def get_storage_breakdown(
        self,
        drive: str = "C:",
        *,
        caller: str = "local",
        force_refresh: bool = False,
        allow_snapshot: bool = False,
        job_id: str | None = None,
    ) -> dict[str, Any]:
        drv_norm = self._normalize_drive(drive)
        cache_key = (caller, drv_norm)
        job = self.jobs.start(job_id, "breakdown", f"正在分析 {drv_norm} 空间分布...")

        if not force_refresh:
            with self._cache_lock:
                entry = self._breakdown_cache.get(cache_key)
                if entry and (time.monotonic() - entry[0]) <= _CACHE_TTL_SEC:
                    self.switchboard.require_module("drive_insight", caller=caller)
                    payload = copy.deepcopy(entry[1])
                    payload["cached"] = True
                    payload["from_snapshot"] = False
                    self.jobs.finish(job, cached=True, stage=f"{drv_norm} 已从缓存秒开")
                    return payload
            if allow_snapshot:
                try:
                    snap = self.ledger.get_ui_snapshot(f"breakdown:{caller}:{drv_norm}")
                except Exception:
                    snap = None
                if snap:
                    self.switchboard.require_module("drive_insight", caller=caller)
                    payload = copy.deepcopy(snap["payload"])
                    payload["cached"] = True
                    payload["from_snapshot"] = True
                    payload["snapshot_at"] = snap["updated_iso"]
                    self.jobs.finish(job, cached=True, stage=f"{drv_norm} 已从历史快照秒开")
                    return payload

        def _on_progress(done: int, total: int, label: str) -> None:
            self.jobs.update(
                job,
                stage=f"正在测算 {drv_norm} 缓存分类 ({done}/{max(total, 1)})",
                detail=label,
                completed=done,
                total=max(total, 1),
            )

        try:
            res = drive_insight.get_storage_breakdown(
                drive,
                self.switchboard,
                caller=caller,
                rules_path=self.rules_path,
                local_index=self.local_index if self.rules_path is None else None,
                progress_cb=_on_progress if job else None,
                cancel_event=job.cancel_event if job else None,
            )
        except Exception as exc:
            self.jobs.finish(job, error=str(exc))
            raise

        cancelled = bool(job and job.cancel_event.is_set())
        if not cancelled:
            with self._cache_lock:
                self._breakdown_cache[cache_key] = (time.monotonic(), copy.deepcopy(res))
            try:
                self.ledger.save_ui_snapshot(f"breakdown:{caller}:{drv_norm}", res)
            except Exception:
                pass
            try:
                drive_insight.record_breakdown_snapshot_if_stale(res, self.ledger)
            except Exception:
                pass
        self.jobs.finish(job, cached=False, stage=f"{drv_norm} 分析完成" if not cancelled else "已切换盘符")
        res["cached"] = False
        res["from_snapshot"] = False
        res["cancelled"] = cancelled
        return res

    def scan_directory_tree(
        self,
        path: str,
        *,
        caller: str = "local",
        max_depth: int = 3,
        top_n: int = 20,
        min_file_mb: int = 50,
        force_refresh: bool = False,
        job_id: str | None = None,
    ) -> dict[str, Any]:
        norm_path = os.path.abspath(os.path.expandvars(path)).rstrip("\\/").lower()
        cache_key = (caller, norm_path, int(max_depth), int(top_n), int(min_file_mb))
        job = self.jobs.start(job_id, "tree", f"正在准备扫描 {path} ...")

        if not force_refresh:
            with self._cache_lock:
                entry = self._tree_cache.get(cache_key)
                if entry and (time.monotonic() - entry[0]) <= _CACHE_TTL_SEC:
                    self.switchboard.require_module("drive_insight", caller=caller)
                    payload = copy.deepcopy(entry[1])
                    payload["cached"] = True
                    self.jobs.finish(job, cached=True, stage=f"{path} 已从近期扫描缓存读取")
                    return payload

        def _on_progress(done: int, total: int, visited: int, cur_dir: str) -> None:
            self.jobs.update(
                job,
                stage=f"正在并行扫描 {path} ({done}/{max(total, 1)} 个一级目录 · 已遍历 {visited:,} 项)",
                detail=cur_dir,
                completed=done,
                total=max(total, 1),
                nodes_visited=visited,
            )

        try:
            res = drive_insight.scan_path_hotspots(
                path,
                self.switchboard,
                self.ledger,
                caller=caller,
                max_depth=max_depth,
                top_n=top_n,
                min_file_mb=min_file_mb,
                progress_cb=_on_progress if job else None,
                cancel_event=job.cancel_event if job else None,
            )
        except Exception as exc:
            self.jobs.finish(job, error=str(exc))
            raise

        cancelled = bool(res.get("stats", {}).get("cancelled")) or bool(job and job.cancel_event.is_set())
        if not cancelled:
            with self._cache_lock:
                self._tree_cache[cache_key] = (time.monotonic(), copy.deepcopy(res))
        self.jobs.finish(job, cached=False, stage="目录扫描完成" if not cancelled else "已取消或切换到新盘")
        res["cached"] = False
        return res

    def scan_known_caches(
        self,
        *,
        caller: str = "local",
        modules_filter: list[str] | None = None,
        drive_filters: list[str] | None = None,
        min_age_days: float = 0.0,
        job_id: str | None = None,
    ) -> dict[str, Any]:
        scope_label = f" ({', '.join(drive_filters)})" if drive_filters else " (全部允许盘)"
        job = self.jobs.start(job_id, "caches", f"正在检查系统与软件缓存{scope_label}...")

        def _on_progress(done: int, total: int, label: str) -> None:
            self.jobs.update(
                job,
                stage=f"正在体检 ({done}/{max(total, 1)}): {label}",
                detail=label,
                completed=done,
                total=max(total, 1),
            )

        try:
            res = cache_auditor.scan_known_caches(
                self.switchboard,
                caller=caller,
                modules_filter=modules_filter,
                rules_path=self.rules_path,
                drive_filters=drive_filters,
                min_age_days=min_age_days,
                progress_cb=_on_progress if job else None,
                cancel_event=job.cancel_event if job else None,
            )
        except Exception as exc:
            self.jobs.finish(job, error=str(exc))
            raise

        self.jobs.finish(job, cached=False, stage="缓存体检完成")
        return res

    def find_duplicates(
        self,
        target_dirs: list[str],
        *,
        reference_dirs: list[str] | None = None,
        min_size_mb: int = 10,
        caller: str = "local",
        job_id: str | None = None,
    ) -> dict[str, Any]:
        job = self.jobs.start(job_id, "duplicates", "准备比对重复文件...")

        def _on_progress(stage_text: str, done: int, total: int) -> None:
            self.jobs.update(job, stage=stage_text, completed=done, total=total)

        try:
            res = duplicate_finder.find_duplicates(
                target_dirs,
                self.switchboard,
                reference_dirs=reference_dirs,
                min_size_mb=min_size_mb,
                caller=caller,
                ledger=self.ledger,
                progress_cb=_on_progress if job else None,
                cancel_event=job.cancel_event if job else None,
            )
        except Exception as exc:
            self.jobs.finish(job, error=str(exc))
            raise

        with self._cache_lock:
            self._last_dup_groups = copy.deepcopy(res.get("groups", []))
            self._last_dup_paths = {
                duplicate_finder._norm_dup_key(f["path"])
                for g in self._last_dup_groups
                for f in (g.get("files") or [])
                if isinstance(f, dict) and f.get("path")
            }
        self.jobs.finish(job, cached=False, stage="去重比对完成")
        return res

    def execute_duplicate_cleanup(
        self,
        paths: list[str],
        *,
        groups: list[dict[str, Any]] | None = None,
        dry_run: bool = False,
    ) -> dict[str, Any]:
        with self._cache_lock:
            eff_groups = groups if groups is not None else copy.deepcopy(self._last_dup_groups)
        res = duplicate_finder.execute_duplicate_cleanup(
            paths,
            self.switchboard,
            self.ledger,
            groups=eff_groups,
            dry_run=dry_run,
        )
        if not dry_run:
            self._invalidate_caches()
        return res

    def merge_duplicates_hardlink(
        self,
        *,
        groups: list[dict[str, Any]] | None = None,
        dry_run: bool = False,
    ) -> dict[str, Any]:
        with self._cache_lock:
            eff_groups = groups if groups is not None else copy.deepcopy(self._last_dup_groups)
        res = duplicate_finder.merge_duplicates_hardlink(
            eff_groups,
            self.switchboard,
            self.ledger,
            dry_run=dry_run,
        )
        if not dry_run:
            self._invalidate_caches()
        return res

    def inspect_migration_candidate(
        self,
        source_path: str,
        *,
        target_drive: str | None = None,
        caller: str = "local",
        job_id: str | None = None,
    ) -> dict[str, Any]:
        job = self.jobs.start(job_id, "mig_inspect", f"正在对 {source_path} 进行 5 项安全安检与体积估算...")
        try:
            res = migrator.inspect_migration_candidate(
                source_path,
                self.switchboard,
                target_drive=target_drive,
                caller=caller,
            )
        except Exception as exc:
            self.jobs.finish(job, error=str(exc))
            raise
        self.jobs.finish(job, cached=False, stage="5 项安全安检完成")
        return res

    def propose_cleanup_plan(
        self,
        items: list[dict[str, Any]],
        *,
        source: str = "local",
    ) -> dict[str, Any]:
        caller = "mcp_propose" if source == "mcp" else "local"
        for item in items:
            module_id = str(item.get("module", "system_app_cache"))
            self.switchboard.require_module(module_id, caller=caller)
        return self.ledger.create_plan(items, source=source)

    def execute_cleanup_plan(
        self,
        plan_id: str,
        *,
        selected_paths: list[str] | None = None,
        dry_run: bool = False,
    ) -> dict[str, Any]:
        plan = self.ledger.get_plan(plan_id)
        if not plan:
            raise KeyError(f"未找到清理计划: {plan_id}")
        if plan["status"] != "pending":
            raise RuntimeError(f"清理计划已失效或已执行 (status={plan['status']})")

        items = plan["items"]
        if selected_paths is not None:
            selected_set = {p.lower() for p in selected_paths}
            items = [i for i in items if str(i.get("path", "")).lower() in selected_set]

        res = cache_auditor.execute_cleanup_items(
            items,
            self.switchboard,
            self.ledger,
            dry_run=dry_run,
            rules_path=self.rules_path,
        )
        if not dry_run:
            self.ledger.mark_plan_status(plan_id, "executed")
            self._invalidate_caches()
        res["plan_id"] = plan_id
        return res

    def execute_cleanup_direct(
        self,
        items: list[dict[str, Any]],
        *,
        dry_run: bool = False,
        default_min_age_days: float = 0.0,
    ) -> dict[str, Any]:
        with self._cache_lock:
            cached_dup_paths = set(self._last_dup_paths)
            cached_groups = copy.deepcopy(self._last_dup_groups)

        dup_paths: list[str] = []
        extra_groups: list[dict[str, Any]] = []
        normal_items: list[dict[str, Any]] = []
        for entry in items:
            raw_p = str(entry.get("path", "")).strip()
            mod = str(entry.get("module", ""))
            is_dup = (
                mod == "duplicate_finder"
                or bool(entry.get("group_files"))
                or bool(entry.get("dup_hash"))
                or (bool(raw_p) and duplicate_finder._norm_dup_key(raw_p) in cached_dup_paths)
            )
            if is_dup and raw_p:
                dup_paths.append(raw_p)
                if isinstance(entry.get("group_files"), list):
                    extra_groups.append({"files": entry["group_files"]})
            else:
                normal_items.append(entry)

        if not dup_paths:
            res = cache_auditor.execute_cleanup_items(
                normal_items,
                self.switchboard,
                self.ledger,
                dry_run=dry_run,
                default_min_age_days=default_min_age_days,
                rules_path=self.rules_path,
            )
            if not dry_run:
                self._invalidate_caches()
            return res

        dup_res = duplicate_finder.execute_duplicate_cleanup(
            dup_paths,
            self.switchboard,
            self.ledger,
            groups=(extra_groups + cached_groups) or None,
            dry_run=dry_run,
        )
        norm_res = (
            cache_auditor.execute_cleanup_items(
                normal_items,
                self.switchboard,
                self.ledger,
                dry_run=dry_run,
                default_min_age_days=default_min_age_days,
                rules_path=self.rules_path,
            )
            if normal_items
            else {"dry_run": dry_run, "total_freed_bytes": 0, "total_recycled_bytes": 0, "results": []}
        )
        combined_freed = int(dup_res.get("total_freed_bytes", 0)) + int(norm_res.get("total_freed_bytes", 0))
        combined_results = list(dup_res.get("results", [])) + list(norm_res.get("results", []))
        if not dry_run:
            self._invalidate_caches()
        return {
            "dry_run": dry_run,
            "total_freed_bytes": combined_freed,
            "total_recycled_bytes": combined_freed,
            "total_freed_mb": round(combined_freed / (1024 * 1024), 2),
            "total_recycled_mb": round(combined_freed / (1024 * 1024), 2),
            "has_partial": any(r.get("status") in {"partial", "blocked"} for r in combined_results),
            "results": combined_results,
        }

    def execute_migration(self, source_path: str, target_path: str, *, job_id: str | None = None) -> dict[str, Any]:
        job = self.jobs.start(job_id, "migrate", f"准备迁移 {source_path} ...")

        def _on_progress(stage_text: str, done: int, total: int) -> None:
            self.jobs.update(job, stage=stage_text, completed=done, total=total)

        try:
            res = migrator.execute_migration_transaction(
                source_path,
                target_path,
                self.switchboard,
                self.ledger,
                progress_cb=_on_progress if job else None,
            )
        except Exception as exc:
            self.jobs.finish(job, error=str(exc))
            raise
        self.jobs.finish(job, cached=False, stage="无损搬家完成")
        self._invalidate_caches()
        return res

    def rollback_migration(self, migration_id: str) -> dict[str, Any]:
        res = migrator.rollback_migration(migration_id, self.ledger, switchboard=self.switchboard)
        self._invalidate_caches()
        return res

    def restore_junction_to_origin(
        self,
        source_path: str,
        target_path: str,
        *,
        migration_id: str | None = None,
        keep_target_copy: bool | None = None,
        dry_run: bool = False,
        job_id: str | None = None,
    ) -> dict[str, Any]:
        job = self.jobs.start(job_id, "migrate_restore", f"正在把 {source_path} 搬回原位...")

        def _on_prog(stage_text: str, done: int, total: int) -> None:
            self.jobs.update(job, stage=stage_text, completed=done, total=total)

        try:
            res = migrator.restore_junction_to_origin(
                source_path,
                target_path,
                self.switchboard,
                self.ledger,
                migration_id=migration_id,
                keep_target_copy=keep_target_copy,
                dry_run=dry_run,
                progress_cb=_on_prog if job else None,
            )
        except Exception as exc:
            self.jobs.finish(job, error=str(exc))
            raise
        self.jobs.finish(job, cached=False, stage="已无损搬回原位")
        self._invalidate_caches()
        return res

    def cleanup_migration_backup(self, migration_id: str, *, dry_run: bool = False) -> dict[str, Any]:
        res = migrator.cleanup_migration_backup(migration_id, self.ledger, dry_run=dry_run)
        if not dry_run:
            self._invalidate_caches()
        return res

    def apply_env_redirect(self, env_var: str, target_dir: str) -> dict[str, Any]:
        self.switchboard.require_module("c_drive_migrator", caller="local")
        res = migrator.apply_env_redirect(env_var, target_dir, self.ledger)
        self._invalidate_caches()
        return res

    def get_antibloat_preset_plan(
        self,
        *,
        target_drive: str | None = None,
        caller: str = "local",
    ) -> dict[str, Any]:
        return migrator.get_antibloat_preset_plan(
            self.switchboard,
            target_drive=target_drive,
            caller=caller,
        )

    def apply_antibloat_preset(
        self,
        *,
        target_drive: str | None = None,
        env_vars: list[str] | None = None,
        premount_ids: list[str] | None = None,
        dry_run: bool = False,
    ) -> dict[str, Any]:
        res = migrator.apply_antibloat_preset(
            self.switchboard,
            self.ledger,
            target_drive=target_drive,
            env_vars=env_vars,
            premount_ids=premount_ids,
            dry_run=dry_run,
            caller="local",
        )
        if not dry_run:
            self._invalidate_caches()
        return res

    def get_hot_cold_presets(
        self,
        *,
        target_drive: str | None = None,
        caller: str = "local",
    ) -> dict[str, Any]:
        return migrator.get_hot_cold_presets(
            self.switchboard,
            self.ledger,
            target_drive=target_drive,
            caller=caller,
        )

    def check_index_freshness(self, drive: str = "C:") -> dict[str, Any]:
        return self.local_index.check_index_freshness(drive)

    def recommend_storage_drive(
        self,
        *,
        required_gb: float = 10.0,
        purpose: str = "general",
        caller: str = "local",
    ) -> dict[str, Any]:
        """Recommend the best allowed drive for new large downloads, models, or projects."""
        ov = self.get_drives_overview(caller=caller)
        req = max(0.0, float(required_gb))
        candidates = [
            d for d in (ov.get("drives") or [])
            if d.get("allowed") and float(d.get("free_gb", 0)) >= req
        ]
        # Prefer non-system data drives with the most free space
        candidates.sort(
            key=lambda d: (0 if str(d.get("drive", "")).upper() != "C:" else 1, -float(d.get("free_gb", 0)))
        )
        chosen = candidates[0] if candidates else None
        return {
            "purpose": purpose,
            "required_gb": req,
            "recommended_drive": chosen["drive"] if chosen else None,
            "free_gb": chosen["free_gb"] if chosen else 0.0,
            "enough_space": chosen is not None,
            "reason": (
                f"推荐使用 {chosen['drive']} 盘（剩余 {chosen['free_gb']} GB，满足 {req} GB 需求）"
                if chosen
                else f"未找到剩余空间 ≥ {req} GB 的允许盘符，请先清理或释放空间"
            ),
        }

    def diagnose_space_thief(
        self,
        drive: str = "C:",
        *,
        compare_snapshot_id: int | None = None,
        caller: str = "local",
    ) -> dict[str, Any]:
        return drive_insight.diagnose_space_thief(
            drive,
            self.switchboard,
            self.ledger,
            compare_snapshot_id=compare_snapshot_id,
            caller=caller,
        )

    def scan_end_of_day_cleanup(
        self,
        *,
        installer_age_days: float = 7.0,
        caller: str = "local",
    ) -> dict[str, Any]:
        return cache_auditor.scan_end_of_day_cleanup(
            self.switchboard,
            caller=caller,
            installer_age_days=installer_age_days,
            rules_path=self.rules_path,
        )

    def preview_smart_archive(
        self,
        target_dir: str | None = None,
        *,
        min_age_days: float = 0.0,
    ) -> dict[str, Any]:
        resolved = target_dir or os.path.expandvars(r"%USERPROFILE%\Downloads")
        return smart_archive.preview_smart_archive(
            resolved,
            self.switchboard,
            min_age_days=min_age_days,
        )

    def execute_smart_archive(
        self,
        target_dir: str | None = None,
        *,
        categories: list[str] | None = None,
        min_age_days: float = 0.0,
        dry_run: bool = False,
    ) -> dict[str, Any]:
        resolved = target_dir or os.path.expandvars(r"%USERPROFILE%\Downloads")
        res = smart_archive.execute_smart_archive(
            resolved,
            self.switchboard,
            self.ledger,
            categories=categories,
            min_age_days=min_age_days,
            dry_run=dry_run,
        )
        if not dry_run:
            self._invalidate_caches()
        return res

    def export_diagnostic_report(self, *, drive: str = "C:") -> dict[str, Any]:
        ov = self.get_drives_overview(caller="local")
        bd = None
        try:
            bd = self.get_storage_breakdown(drive, caller="local", allow_snapshot=True)
        except Exception:
            bd = None
        links = None
        try:
            if self.switchboard.is_module_enabled("c_drive_migrator"):
                links = self.audit_junction_links(caller="local")
        except Exception:
            links = None
        return smart_archive.build_redacted_diagnostic_report(ov, breakdown=bd, links_audit=links)

    def get_space_timeline(
        self,
        drive: str = "C:",
        *,
        compare_snapshot_id: int | None = None,
        caller: str = "local",
    ) -> dict[str, Any]:
        return drive_insight.get_space_timeline(
            drive,
            self.switchboard,
            self.ledger,
            compare_snapshot_id=compare_snapshot_id,
            caller=caller,
        )

    def capture_space_snapshot(self, drive: str = "C:") -> dict[str, Any]:
        res = drive_insight.capture_space_snapshot(drive, self.switchboard, self.ledger, caller="local")
        self._invalidate_caches()
        return res

    def optimize_space_snapshots(self, drive: str = "C:", *, mode: str = "compact") -> dict[str, Any]:
        """Compact or clear stored space snapshots in ledger.db without touching user files."""
        drv = self._normalize_drive(drive)
        if mode == "clear_all":
            return self.ledger.clear_snapshots(drv, keep_latest=0)
        if mode == "clear_old":
            return self.ledger.clear_snapshots(drv, keep_latest=1)
        return self.ledger.compact_snapshots(drv, keep_recent=2, max_keep=14)

    def audit_junction_links(self, *, caller: str = "local") -> dict[str, Any]:
        return migrator.audit_junction_links(self.switchboard, self.ledger, caller=caller)

    def repair_junction_link(
        self,
        source_path: str,
        target_path: str,
        *,
        mode: str = "relink_keep_target",
        conflict_policy: str = "abort",
        dry_run: bool = False,
    ) -> dict[str, Any]:
        res = migrator.repair_junction_link(
            source_path,
            target_path,
            self.switchboard,
            self.ledger,
            mode=mode,
            conflict_policy=conflict_policy,
            dry_run=dry_run,
        )
        if not dry_run:
            self._invalidate_caches()
        return res

    def inspect_cache_children(
        self,
        path: str,
        *,
        caller: str = "local",
        top_n: int = 25,
        min_age_days: float = 0.0,
        only_installers: bool = False,
    ) -> dict[str, Any]:
        return cache_auditor.inspect_cache_children(
            path,
            self.switchboard,
            caller=caller,
            top_n=top_n,
            min_age_days=min_age_days,
            only_installers=only_installers,
            rules_path=self.rules_path,
        )

    def scan_orphan_leftovers(
        self,
        *,
        caller: str = "local",
        min_size_mb: int = 20,
    ) -> dict[str, Any]:
        return cache_auditor.scan_orphan_app_leftovers(
            self.switchboard,
            caller=caller,
            min_size_mb=min_size_mb,
            rules_path=self.rules_path,
        )

    def list_directory_children(
        self,
        path: str,
        *,
        caller: str = "local",
        top_n: int = 40,
    ) -> dict[str, Any]:
        return drive_insight.list_directory_children(path, self.switchboard, caller=caller, top_n=top_n)

    def open_in_explorer(self, path: str, *, select_parent: bool = False) -> dict[str, Any]:
        return cache_auditor.open_in_explorer(path, self.switchboard, select_parent=select_parent)

    def open_recycle_bin(self) -> dict[str, Any]:
        return guardrails.open_recycle_bin_folder()

    def get_recycle_bin_stats(self, drives: list[str] | None = None) -> dict[str, Any]:
        allowed = drives if drives else self.switchboard.load().get("scope", {}).get("allowed_drives")
        return guardrails.get_recycle_bin_stats(allowed)

    def empty_recycle_bin(self, *, drive: str | None = None, dry_run: bool = False) -> dict[str, Any]:
        self.switchboard.require_module("system_app_cache", caller="local")
        res = guardrails.empty_recycle_bin(drive=drive, dry_run=dry_run)
        if not dry_run:
            self.ledger.record_operation(
                action="empty_recycle_bin",
                target_path=str(res.get("drive", "ALL")),
                bytes_affected=int(res.get("freed_bytes", 0)),
                risk_level="L2",
                status="ok",
                detail=f"removed_items={res.get('removed_items', 0)}",
            )
            self._invalidate_caches()
        return res

    def discover_migration_candidates(
        self,
        *,
        caller: str = "local",
        force_refresh: bool = False,
    ) -> dict[str, Any]:
        if not force_refresh:
            with self._cache_lock:
                entry = self._mig_discover_cache.get(caller)
                if entry and (time.monotonic() - entry[0]) <= _CACHE_TTL_SEC:
                    self.switchboard.require_module("c_drive_migrator", caller=caller)
                    payload = copy.deepcopy(entry[1])
                    payload["cached"] = True
                    return payload
        res = migrator.discover_migration_candidates(self.switchboard, self.ledger, caller=caller)
        with self._cache_lock:
            self._mig_discover_cache[caller] = (time.monotonic(), copy.deepcopy(res))
        res["cached"] = False
        return res

    def scan_software_for_migration(
        self,
        *,
        caller: str = "local",
        min_part_mb: int = 50,
        force_refresh: bool = False,
        allow_snapshot: bool = False,
        job_id: str | None = None,
    ) -> dict[str, Any]:
        clean_mb = max(1, int(min_part_mb))
        cache_key = (caller, clean_mb)
        snap_key = f"sw_audit:{caller}:{clean_mb}"
        if not force_refresh:
            with self._cache_lock:
                entry = self._sw_audit_cache.get(cache_key)
                if entry and (time.monotonic() - entry[0]) <= _CACHE_TTL_SEC:
                    self.switchboard.require_module("c_drive_migrator", caller=caller)
                    payload = copy.deepcopy(entry[1])
                    payload["cached"] = True
                    payload["from_snapshot"] = False
                    return payload
            if allow_snapshot:
                try:
                    snap = self.ledger.get_ui_snapshot(snap_key)
                except Exception:
                    snap = None
                if snap:
                    self.switchboard.require_module("c_drive_migrator", caller=caller)
                    payload = copy.deepcopy(snap["payload"])
                    payload["cached"] = True
                    payload["from_snapshot"] = True
                    payload["snapshot_at"] = snap["updated_iso"]
                    return payload

        job = self.jobs.start(job_id, "mig_audit", "正在体检本机已安装软件与 C 盘数据大户...")

        def _on_progress(done: int, total: int, label: str) -> None:
            self.jobs.update(
                job,
                stage=f"正在检测软件目录 ({done}/{max(total, 1)}): {label}",
                detail=label,
                completed=done,
                total=max(total, 1),
            )

        try:
            res = migrator.scan_installed_software_for_migration(
                self.switchboard,
                self.ledger,
                caller=caller,
                min_part_mb=clean_mb,
                progress_cb=_on_progress if job else None,
                cancel_event=job.cancel_event if job else None,
            )
        except Exception as exc:
            self.jobs.finish(job, error=str(exc))
            raise
        self.jobs.finish(job, cached=False, stage="软件大户体检完成")
        if not res.get("summary", {}).get("partial"):
            with self._cache_lock:
                self._sw_audit_cache[cache_key] = (time.monotonic(), copy.deepcopy(res))
            try:
                self.ledger.save_ui_snapshot(snap_key, res)
            except Exception:
                pass
        res["cached"] = False
        res["from_snapshot"] = False
        return res

    def add_migration_preset(self, name: str, path: str, hint: str = "") -> dict[str, Any]:
        clean_name = name.strip()
        clean_path = path.strip()
        if not clean_name or not clean_path:
            raise ValueError("名称与路径均不能为空")
        cfg = self.switchboard.load()
        presets = list(cfg.get("scope", {}).get("custom_migration_presets", []))
        norm_new = os.path.abspath(os.path.expandvars(clean_path)).rstrip("\\/").lower()
        presets = [
            p
            for p in presets
            if os.path.abspath(os.path.expandvars(str(p.get("path", "")))).rstrip("\\/").lower() != norm_new
        ]
        presets.append(
            {
                "id": f"custom_mig_{uuid.uuid4().hex[:8]}",
                "name": clean_name,
                "path": clean_path,
                "hint": hint.strip() or "用户自定义大户",
            }
        )
        updated = self.update_settings({"scope": {"custom_migration_presets": presets}})
        return {"presets": updated.get("scope", {}).get("custom_migration_presets", [])}

    def remove_migration_preset(self, preset_id: str) -> dict[str, Any]:
        cfg = self.switchboard.load()
        presets = [
            p
            for p in cfg.get("scope", {}).get("custom_migration_presets", [])
            if str(p.get("id", "")) != preset_id
        ]
        updated = self.update_settings({"scope": {"custom_migration_presets": presets}})
        return {"presets": updated.get("scope", {}).get("custom_migration_presets", [])}

    def get_optional_tools_catalog(self) -> dict[str, Any]:
        return {
            "tools": get_optional_tools_catalog(
                self.switchboard,
                everything_health_fn=lambda u, t: EverythingAdapter(u, t).health_check(),
            )
        }

    def _run_winforms_picker(self, *, mode: str, initial_dir: str | None = None) -> dict[str, Any]:
        if os.name != "nt":
            return {"selected": None}
        init_path = os.path.expandvars(initial_dir or "%USERPROFILE%")
        env = dict(os.environ)
        env["DC_PICKER_INIT"] = init_path
        if mode == "file":
            dialog_block = (
                "$dlg = New-Object System.Windows.Forms.OpenFileDialog\n"
                "$dlg.Title = '选择可执行程序 (.exe)'\n"
                "$dlg.Filter = 'Executable files (*.exe)|*.exe|All files (*.*)|*.*'\n"
                "if ($env:DC_PICKER_INIT -and (Test-Path -LiteralPath $env:DC_PICKER_INIT -PathType Container)) { $dlg.InitialDirectory = $env:DC_PICKER_INIT }\n"
                "if ($dlg.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $dlg.FileName }\n"
            )
        else:
            dialog_block = (
                "$dlg = New-Object System.Windows.Forms.FolderBrowserDialog\n"
                "$dlg.Description = '选择文件夹'\n"
                "$dlg.ShowNewFolderButton = $true\n"
                "if ($env:DC_PICKER_INIT -and (Test-Path -LiteralPath $env:DC_PICKER_INIT -PathType Container)) { $dlg.SelectedPath = $env:DC_PICKER_INIT }\n"
                "if ($dlg.ShowDialog($owner) -eq [System.Windows.Forms.DialogResult]::OK) { Write-Output $dlg.SelectedPath }\n"
            )
        ps_script = (
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n"
            "Add-Type -AssemblyName System.Windows.Forms\n"
            "[System.Windows.Forms.Application]::EnableVisualStyles()\n"
            "$owner = New-Object System.Windows.Forms.Form -Property @{ TopMost = $true; ShowInTaskbar = $false }\n"
            "try {\n"
            f"{dialog_block}"
            "} finally { $owner.Dispose() }\n"
        )
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        proc = subprocess.run(
            ["powershell", "-NoProfile", "-STA", "-Command", ps_script],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            env=env,
            timeout=120,
            creationflags=creationflags,
        )
        chosen = (proc.stdout or "").strip()
        return {"selected": os.path.normpath(chosen) if chosen else None}

    def _run_tkinter_picker(self, script: str, initial_dir: str | None = None, *, fallback_mode: str = "folder") -> dict[str, Any]:
        if os.name != "nt":
            return {"selected": None}
        init_path = os.path.expandvars(initial_dir or "%USERPROFILE%")
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        proc = subprocess.run(
            [sys.executable, "-c", script, init_path],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=120,
            creationflags=creationflags,
        )
        if proc.returncode != 0:
            return self._run_winforms_picker(mode=fallback_mode, initial_dir=init_path)
        chosen = proc.stdout.strip()
        return {"selected": os.path.normpath(chosen) if chosen else None}

    def browse_folder(self, initial_dir: str | None = None) -> dict[str, Any]:
        """Launch native Windows folder picker safely in an isolated child process."""
        script = (
            "import os, sys, tkinter as tk\n"
            "from tkinter import filedialog\n"
            "r = tk.Tk(); r.withdraw(); r.attributes('-topmost', True)\n"
            "init = sys.argv[1] if len(sys.argv) > 1 and os.path.isdir(sys.argv[1]) else None\n"
            "p = filedialog.askdirectory(initialdir=init, title='选择文件夹')\n"
            "r.destroy(); print(p or '')\n"
        )
        return self._run_tkinter_picker(script, initial_dir, fallback_mode="folder")

    def browse_executable(self, initial_dir: str | None = None) -> dict[str, Any]:
        """Launch native Windows .exe file picker safely in an isolated child process."""
        script = (
            "import os, sys, tkinter as tk\n"
            "from tkinter import filedialog\n"
            "r = tk.Tk(); r.withdraw(); r.attributes('-topmost', True)\n"
            "init = sys.argv[1] if len(sys.argv) > 1 and os.path.isdir(sys.argv[1]) else None\n"
            "p = filedialog.askopenfilename(initialdir=init, title='选择可执行程序 (.exe)', filetypes=[('Executable files', '*.exe'), ('All files', '*.*')])\n"
            "r.destroy(); print(p or '')\n"
        )
        return self._run_tkinter_picker(script, initial_dir, fallback_mode="file")

    def get_ai_config(self) -> dict[str, Any]:
        cfg = self.switchboard.load()
        return {
            "ai": ai_advisor.sanitize_ai_settings(cfg.get("ai", {}), secret_store=self.switchboard.secret_store()),
            "presets": ai_advisor.AI_PROVIDER_PRESETS,
        }

    def save_ai_profile(self, profile_data: dict[str, Any], *, activate: bool = True) -> dict[str, Any]:
        cfg = self.switchboard.load()
        ai_cfg = dict(cfg.get("ai", {}))
        profiles = [dict(p) for p in ai_cfg.get("profiles", []) if isinstance(p, dict)]
        store = self.switchboard.secret_store()

        pid = str(profile_data.get("id") or "").strip() or f"ai_{uuid.uuid4().hex[:8]}"
        provider = str(profile_data.get("provider", "openai_compat")).strip().lower()
        name = str(profile_data.get("name", "")).strip() or ai_advisor.AI_PROVIDER_PRESETS.get(provider, {}).get("label", provider)
        base_url = str(profile_data.get("base_url", "")).strip()
        model = str(profile_data.get("model", "")).strip()
        incoming_key = str(profile_data.get("api_key", "") or "").strip()
        clear_key = bool(profile_data.get("clear_api_key", False))

        existing_idx = next((i for i, p in enumerate(profiles) if str(p.get("id")) == pid), None)
        endpoint_changed = False
        if existing_idx is not None:
            prev = profiles[existing_idx]
            prev_prov = str(prev.get("provider", "")).strip().lower()
            prev_url = str(prev.get("base_url", "")).strip().rstrip("/").lower()
            cur_url = base_url.rstrip("/").lower()
            endpoint_changed = (provider != prev_prov) or (cur_url != prev_url)
            legacy_prev_key = str(prev.get("api_key", "") or "").strip()
            existing_secret = store.get_secret(pid, provider=prev_prov, base_url=prev_url) or legacy_prev_key
            if clear_key:
                final_key = ""
                store.delete_secret(pid)
            elif incoming_key:
                final_key = incoming_key
            elif endpoint_changed:
                # Clear stale key whenever provider or base_url changes and caller didn't provide a new one!
                final_key = ""
                store.delete_secret(pid)
            else:
                final_key = existing_secret
            if final_key:
                store.set_secret(pid, final_key, provider=provider, base_url=base_url)
            profiles[existing_idx] = {
                "id": pid,
                "name": name,
                "provider": provider,
                "base_url": base_url,
                "model": model,
                "api_key": "",  # NEVER persist plaintext key in settings.json
            }
        else:
            if not clear_key and incoming_key:
                store.set_secret(pid, incoming_key, provider=provider, base_url=base_url)
            profiles.append(
                {
                    "id": pid,
                    "name": name,
                    "provider": provider,
                    "base_url": base_url,
                    "model": model,
                    "api_key": "",
                }
            )

        patch_ai: dict[str, Any] = {"profiles": profiles}
        if activate:
            patch_ai["active_profile_id"] = pid
        self.switchboard.update({"ai": patch_ai})
        out = self.get_ai_config()
        out["endpoint_changed_cleared_key"] = bool(endpoint_changed and not incoming_key)
        return out

    def delete_ai_profile(self, profile_id: str) -> dict[str, Any]:
        pid = str(profile_id).strip()
        if pid == "builtin_offline":
            raise ValueError("内置离线识别模式不能删除")
        cfg = self.switchboard.load()
        ai_cfg = dict(cfg.get("ai", {}))
        profiles = [dict(p) for p in ai_cfg.get("profiles", []) if isinstance(p, dict) and str(p.get("id")) != pid]
        patch_ai: dict[str, Any] = {"profiles": profiles}
        if str(ai_cfg.get("active_profile_id")) == pid:
            patch_ai["active_profile_id"] = "builtin_offline"
        self.switchboard.update({"ai": patch_ai})
        self.switchboard.secret_store().delete_secret(pid)
        return self.get_ai_config()

    def set_active_ai_profile(self, profile_id: str) -> dict[str, Any]:
        cfg = self.switchboard.load()
        profiles = cfg.get("ai", {}).get("profiles", [])
        if not any(str(p.get("id")) == profile_id for p in profiles if isinstance(p, dict)):
            raise KeyError(f"未找到 AI 配置: {profile_id}")
        self.switchboard.update({"ai": {"active_profile_id": profile_id}})
        return self.get_ai_config()

    def set_ai_options(self, options: dict[str, Any]) -> dict[str, Any]:
        patch: dict[str, Any] = {}
        if "enabled" in options:
            patch["enabled"] = bool(options["enabled"])
        if "send_filenames" in options:
            patch["send_filenames"] = bool(options["send_filenames"])
        if "timeout_sec" in options:
            patch["timeout_sec"] = max(3.0, min(120.0, float(options["timeout_sec"])))
        if patch:
            self.switchboard.update({"ai": patch})
        return self.get_ai_config()

    def test_ai_profile(self, profile_data: dict[str, Any]) -> dict[str, Any]:
        cfg = self.switchboard.load().get("ai", {})
        store = self.switchboard.secret_store()
        pid = str(profile_data.get("id") or "").strip()
        merged = dict(profile_data)
        if pid and not str(merged.get("api_key", "") or "").strip():
            # Only reuse stored key if provider AND base_url strictly match the original bound endpoint
            saved = ai_advisor.resolve_active_profile(cfg, profile_id=pid, secret_store=store)
            same_provider = str(merged.get("provider", "")).strip().lower() == str(saved.get("provider", "")).strip().lower()
            same_url = str(merged.get("base_url", "")).strip().rstrip("/").lower() == str(saved.get("base_url", "")).strip().rstrip("/").lower()
            if same_provider and same_url:
                merged["api_key"] = saved.get("api_key", "")
        return ai_advisor.test_ai_connection(merged, timeout_sec=min(15.0, float(cfg.get("timeout_sec", 25))))

    def ai_analyze_path(
        self,
        path: str,
        *,
        question: str | None = None,
        profile_id: str | None = None,
    ) -> dict[str, Any]:
        ai_cfg = self.switchboard.load().get("ai", {})
        res = ai_advisor.analyze_path_with_ai(
            path,
            self.switchboard,
            ai_cfg,
            question=question,
            profile_id=profile_id,
            secret_store=self.switchboard.secret_store(),
        )
        self.ledger.record_operation(
            action="ai_analyze_path",
            target_path=str(res.get("path", path)),
            bytes_affected=int(res.get("evidence", {}).get("sampled_bytes", 0)),
            risk_level="L0",
            status="ok",
            detail=f"mode={res.get('mode')}; verdict={res.get('safety_verdict')}",
        )
        return res

    def ai_ask(self, question: str, *, profile_id: str | None = None) -> dict[str, Any]:
        cfg = self.switchboard.load()
        ai_cfg = cfg.get("ai", {})
        ov = self.get_drives_overview(caller="local")
        rb = self.get_recycle_bin_stats()
        hist = self.get_history(limit=20)
        migs = hist.get("migrations", [])
        active_migs = [m for m in migs if m.get("status") in ("active_with_backup", "completed_backup_cleaned")]
        cached_breakdown = {}
        with self._cache_lock:
            for (_caller, drv), (_ts, bd) in self._breakdown_cache.items():
                cached_breakdown[drv] = round(float(bd.get("reclaimable_bytes", 0)) / (1024**3), 2)
        # Never leak raw migration source/target paths into outbound LLM question context!
        ctx = {
            "drives": [
                {"drive": d["drive"], "free_gb": d["free_gb"], "total_gb": d["total_gb"], "low_space_warning": d["low_space_warning"]}
                for d in ov.get("drives", [])
            ],
            "cached_reclaimable_gb": sum(cached_breakdown.values()),
            "cached_reclaimable_by_drive_gb": cached_breakdown,
            "recycle_bin_bytes": rb.get("total_bytes", 0),
            "recycle_bin_items": rb.get("total_items", 0),
            "migration_summary": {
                "total_records": len(migs),
                "active_count": len(active_migs),
                "rolled_back_count": sum(1 for m in migs if m.get("status") == "rolled_back"),
                "total_migrated_gb": round(sum(int(m.get("bytes_copied") or 0) for m in active_migs) / (1024**3), 2),
            },
        }
        return ai_advisor.ask_disk_advisor(
            question,
            ctx,
            ai_cfg,
            profile_id=profile_id,
            secret_store=self.switchboard.secret_store(),
        )

    def get_history(self, limit: int = 50) -> dict[str, Any]:
        return {
            "operations": self.ledger.get_history(limit=limit),
            "migrations": self.ledger.get_migrations(limit=20),
        }

    def get_index_status(self, drive: str | None = None) -> dict[str, Any]:
        return self.local_index.get_status(drive=drive)

    def rebuild_drive_index(
        self,
        drive: str = "C:",
        *,
        caller: str = "local",
        job_id: str | None = None,
    ) -> dict[str, Any]:
        self.switchboard.require_module("drive_insight", caller=caller)
        drv = drive.strip().rstrip("\\/").upper()
        if os.name == "nt" and not drv.endswith(":"):
            drv += ":"
        job = self.jobs.start(job_id, "local_index", f"正在建立 {drv} 内置极速全盘文件索引...")

        def _on_prog(done: int, tot: int, label: str) -> None:
            self.jobs.update(job, stage=label, completed=done, total=max(tot, 1))

        try:
            res = build_drive_index(
                drv,
                self.switchboard,
                self.local_index,
                progress_cb=_on_prog if job else None,
                cancel_event=job.cancel_event if job else None,
            )
        except Exception as exc:
            self.jobs.finish(job, error=str(exc))
            raise
        self.jobs.finish(job, cached=False, stage=f"{drv} 内置索引已就绪")
        return res

    def search_builtin_files(
        self,
        query: str = "",
        *,
        drive: str | None = None,
        min_size_mb: float = 0.0,
        ext: str | None = None,
        include_dirs: bool = True,
        limit: int = 100,
        auto_index: bool = True,
        caller: str = "local",
        job_id: str | None = None,
    ) -> dict[str, Any]:
        self.switchboard.require_module("drive_insight", caller=caller)
        target_drives: list[str] = []
        if drive:
            d = drive.strip().rstrip("\\/").upper()
            if os.name == "nt" and not d.endswith(":"):
                d += ":"
            target_drives = [d]
        else:
            cfg = self.switchboard.load()
            target_drives = [str(d).upper() for d in cfg.get("scope", {}).get("allowed_drives", ["C:"])]

        if auto_index:
            status = self.local_index.get_status()
            indexed_set = {str(x["drive"]).upper() for x in status.get("drives", [])}
            for drv in target_drives:
                if drv not in indexed_set:
                    self.rebuild_drive_index(drv, caller=caller, job_id=job_id)

        return self.local_index.search_files(
            query=query,
            drive=target_drives[0] if drive else None,
            min_size_mb=min_size_mb,
            ext=ext,
            include_dirs=include_dirs,
            limit=limit,
        )

    def create_desktop_shortcut(self, *, desktop_dir: Path | None = None) -> dict[str, Any]:
        """Create a zero-console Windows Desktop .lnk shortcut pointing to native GUI launcher or pythonw.exe."""
        if os.name != "nt":
            return {"created": False, "reason": "仅 Windows 支持创建桌面快捷方式"}
        import ctypes

        root_dir = default_project_root()
        if desktop_dir is None:
            buf = ctypes.create_unicode_buffer(260)
            # CSIDL_DESKTOPDIRECTORY = 0x0010
            ctypes.windll.shell32.SHGetFolderPathW(None, 0x0010, None, 0, buf)
            target_desktop = Path(buf.value) if buf.value else (Path.home() / "Desktop")
        else:
            target_desktop = Path(desktop_dir)
        target_desktop.mkdir(parents=True, exist_ok=True)

        launcher_exe = root_dir / "TidyDrive.exe"
        embed_pyw = root_dir / "runtime" / "pythonw.exe"
        sys_pyw = Path(sys.executable).with_name("pythonw.exe")
        launch_pyw = root_dir / "launch.pyw"
        ico_path = root_dir / "src" / "disk_cleaner" / "ui" / "app_icon.ico"

        if launcher_exe.is_file():
            target_exe = str(launcher_exe)
            args = ""
            fallback_icon = str(launcher_exe)
        elif embed_pyw.is_file():
            target_exe = str(embed_pyw)
            args = f'"{launch_pyw}"' if launch_pyw.is_file() else "-m disk_cleaner --app"
            fallback_icon = str(embed_pyw)
        elif sys_pyw.is_file():
            target_exe = str(sys_pyw)
            args = f'"{launch_pyw}"' if launch_pyw.is_file() else "-m disk_cleaner --app"
            fallback_icon = str(sys_pyw)
        else:
            target_exe = sys.executable
            args = f'"{launch_pyw}"' if launch_pyw.is_file() else "-m disk_cleaner --app"
            fallback_icon = sys.executable

        lnk_path = target_desktop / "TidyDrive 磁盘轻收纳.lnk"

        env = dict(os.environ)
        env["DC_LNK_PATH"] = str(lnk_path)
        env["DC_LNK_TARGET"] = target_exe
        env["DC_LNK_ARGS"] = args
        env["DC_LNK_WORKDIR"] = str(root_dir)
        env["DC_LNK_ICON"] = str(ico_path if ico_path.is_file() else fallback_icon)
        env["DC_LNK_DESC"] = "TidyDrive · 磁盘轻收纳 - Light Storage Organizer"
        ps = (
            "$ws = New-Object -ComObject WScript.Shell; "
            "$s = $ws.CreateShortcut($env:DC_LNK_PATH); "
            "$s.TargetPath = $env:DC_LNK_TARGET; "
            "$s.Arguments = $env:DC_LNK_ARGS; "
            "$s.WorkingDirectory = $env:DC_LNK_WORKDIR; "
            "$s.IconLocation = $env:DC_LNK_ICON; "
            "$s.Description = $env:DC_LNK_DESC; "
            "$s.Save()"
        )
        creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
        proc = subprocess.run(
            ["powershell", "-NoProfile", "-Command", ps],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            env=env,
            timeout=20,
            creationflags=creationflags,
        )
        if proc.returncode != 0 or not lnk_path.is_file():
            # Fallback to ASCII filename on non-CJK Windows codepages where WScript.Shell rejects CJK .lnk names
            ascii_lnk = lnk_path.parent / "TidyDrive.lnk"
            env["DC_LNK_PATH"] = str(ascii_lnk)
            env["DC_LNK_DESC"] = "TidyDrive - Light Storage Organizer"
            proc2 = subprocess.run(
                ["powershell", "-NoProfile", "-Command", ps],
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                env=env,
                timeout=20,
                creationflags=creationflags,
            )
            if proc2.returncode != 0 or not ascii_lnk.is_file():
                raise RuntimeError(proc.stderr.strip() or proc.stdout.strip() or proc2.stderr.strip() or "创建桌面快捷方式失败")
            lnk_path = ascii_lnk
        return {"created": True, "path": str(lnk_path), "target": target_exe}

    def relaunch_as_admin(self) -> dict[str, Any]:
        """Trigger Windows UAC elevation so built-in $MFT kernel direct scanner activates."""
        if os.name != "nt":
            return {"launched": False, "reason": "仅 Windows 支持管理员 UAC 提权"}
        if is_user_admin():
            return {"launched": False, "already_admin": True}
        import ctypes

        root_path = default_project_root()
        embed_pyw = root_path / "runtime" / "pythonw.exe"
        sys_pyw = Path(sys.executable).with_name("pythonw.exe")
        py_exe = str(embed_pyw if embed_pyw.is_file() else (sys_pyw if sys_pyw.is_file() else Path(sys.executable)))
        launch_pyw = root_path / "launch.pyw"
        params = f'"{launch_pyw}"' if launch_pyw.is_file() else "-m disk_cleaner --app"
        rc = int(ctypes.windll.shell32.ShellExecuteW(None, "runas", py_exe, params, str(root_path), 1))
        if rc <= 32:
            raise PermissionError("用户取消了管理员授权，或未能提权启动")
        return {"launched": True}
