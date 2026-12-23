"""Module 4: Cross-drive duplicate large file detection with reference-drive protection."""

from __future__ import annotations

import hashlib
import os
import threading
from collections import defaultdict
from pathlib import Path
from typing import Any, Callable

from ..core.guardrails import RiskLevel, check_path_safety, is_reparse_point, move_to_recycle_bin
from ..core.ledger import Ledger
from ..core.switchboard import Switchboard
from ..engines.czkawka_adapter import CzkawkaAdapter
from ..engines.hash_cache import find_duplicates_native
from ..engines.python_scanner import find_duplicates_python
from ..engines.win32_fast_scanner import is_migration_artifact_path


def _norm_dup_key(raw_path: str | Path) -> str:
    expanded = os.path.expandvars(str(raw_path))
    try:
        resolved = str(Path(expanded).resolve())
    except OSError:
        resolved = os.path.abspath(expanded)
    return resolved.rstrip("\\/").lower()


def _live_file_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while chunk := fh.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def collect_migration_dedup_guards(ledger: Ledger | None) -> tuple[list[str], list[str]]:
    """Return (excluded_backup_paths, protected_active_target_paths) from migration ledger."""
    if ledger is None:
        return [], []
    excluded_backups: list[str] = []
    protected_targets: list[str] = []
    seen_ex: set[str] = set()
    seen_tgt: set[str] = set()
    try:
        rows = ledger.get_migrations(limit=200)
    except Exception:
        return [], []
    for rec in rows:
        status = str(rec.get("status") or "")
        bak = str(rec.get("backup_path") or "").strip()
        tgt = str(rec.get("target_path") or "").strip()
        if bak:
            k = _norm_dup_key(bak)
            if k not in seen_ex:
                seen_ex.add(k)
                excluded_backups.append(bak)
        if tgt and status in {"active_with_backup", "completed_backup_cleaned"}:
            kt = _norm_dup_key(tgt)
            if kt not in seen_tgt:
                seen_tgt.add(kt)
                protected_targets.append(tgt)
    return excluded_backups, protected_targets


def find_duplicates(
    target_dirs: list[str],
    switchboard: Switchboard,
    *,
    reference_dirs: list[str] | None = None,
    min_size_mb: int = 10,
    caller: str = "local",
    ledger: Ledger | None = None,
    extra_excluded_paths: list[str] | None = None,
    protected_ref_dirs: list[str] | None = None,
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
    mig_backups, mig_targets = collect_migration_dedup_guards(ledger)
    exclusions = list(cfg.get("scope", {}).get("custom_exclusions", [])) + mig_backups + list(extra_excluded_paths or [])
    effective_protected_refs = list(mig_targets) + list(protected_ref_dirs or [])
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
            excluded_dirs=[r"C:\Windows", r"C:\Program Files", r"C:\Program Files (x86)", *exclusions, "*.bak_migrate_*", "*.restoring_*"],
            protected_ref_dirs=effective_protected_refs or None,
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
            protected_ref_dirs=effective_protected_refs or None,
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
            excluded_paths=exclusions,
            protected_ref_dirs=effective_protected_refs or None,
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


def execute_duplicate_cleanup(
    selected_paths: list[str],
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    groups: list[dict[str, Any]] | None = None,
    dry_run: bool = False,
) -> dict[str, Any]:
    """Safely recycle duplicate files enforcing keep-1-copy invariant & live SHA-256 verification."""
    switchboard.require_module("duplicate_finder", caller="local")

    deduped_selected: list[str] = []
    seen_sel: set[str] = set()
    for raw in selected_paths:
        s = str(raw or "").strip()
        if not s:
            continue
        k = _norm_dup_key(s)
        if k not in seen_sel:
            seen_sel.add(k)
            deduped_selected.append(s)

    mig_backups, mig_targets = collect_migration_dedup_guards(ledger)
    mig_backup_norms = tuple(_norm_dup_key(p) for p in mig_backups)
    mig_target_norms = tuple(_norm_dup_key(p) for p in mig_targets)

    def _in_prefix_tuple(norm: str, prefixes: tuple[str, ...]) -> bool:
        return any(norm == p or norm.startswith(p + "\\") or norm.startswith(p + "/") for p in prefixes)

    # Index known duplicate groups by file path
    path_to_group: dict[str, list[dict[str, Any]]] = {}
    for g in (groups or []):
        g_files = [f for f in (g.get("files") or []) if isinstance(f, dict) and f.get("path")]
        for f in g_files:
            path_to_group[_norm_dup_key(f["path"])] = g_files

    # Partition selected paths into known groups vs standalone/ungrouped selections
    grouped_buckets: dict[int, list[str]] = defaultdict(list)
    group_defs: dict[int, list[dict[str, Any]]] = {}
    ungrouped: list[str] = []
    seen_gid_by_obj: dict[int, int] = {}

    for raw_p in deduped_selected:
        k = _norm_dup_key(raw_p)
        g_files = path_to_group.get(k)
        if g_files is not None:
            gid = seen_gid_by_obj.setdefault(id(g_files), len(seen_gid_by_obj))
            group_defs[gid] = g_files
            grouped_buckets[gid].append(raw_p)
        else:
            ungrouped.append(raw_p)

    results: list[dict[str, Any]] = []
    approved_targets: list[tuple[str, int]] = []  # (path, size_bytes)

    def _validate_leaf(raw_p: str) -> tuple[bool, Path | None, str]:
        if os.name == "nt" and not switchboard.is_drive_allowed(raw_p):
            return False, None, "目标盘符不在允许范围"
        if switchboard.is_path_excluded(raw_p):
            return False, None, "命中自定义排除保护名单"
        if is_migration_artifact_path(raw_p) or _in_prefix_tuple(_norm_dup_key(raw_p), mig_backup_norms):
            return False, None, "路径属于无损搬家临时备份，禁止在去重中直接删除"
        if _in_prefix_tuple(_norm_dup_key(raw_p), mig_target_norms):
            return False, None, "路径属于已搬家在用数据目录，已自动作为基准保护"
        verdict = check_path_safety(raw_p, operation="recycle", risk=RiskLevel.L2)
        if not verdict.allowed:
            return False, None, verdict.reason
        p = Path(os.path.expandvars(raw_p))
        if not p.exists() or not p.is_file() or is_reparse_point(p):
            return False, None, "文件不存在或属于符号链接/目录，已安全跳过"
        return True, p, ""

    # 1) Verify every known group with live on-disk SHA-256 and per-group keep-at-least-1 invariant
    for gid, sel_list in grouped_buckets.items():
        g_files = group_defs[gid]
        sel_keys = {_norm_dup_key(p) for p in sel_list}
        ref_keys = {_norm_dup_key(f["path"]) for f in g_files if f.get("is_reference")}

        # Live SHA-256 hash EVERY existing file in the group directly from disk (bypass HashCache!)
        live_clusters: dict[tuple[int, str], list[tuple[str, Path, bool]]] = defaultdict(list)
        unmatched_selected: list[tuple[str, str]] = []
        selected_handled: set[str] = set()

        for f in g_files:
            raw_fp = str(f["path"])
            fk = _norm_dup_key(raw_fp)
            is_sel = fk in sel_keys
            is_ref = bool(f.get("is_reference")) or _in_prefix_tuple(fk, mig_target_norms)
            fp_obj = Path(os.path.expandvars(raw_fp))
            if not fp_obj.exists() or not fp_obj.is_file() or is_reparse_point(fp_obj):
                if is_sel:
                    selected_handled.add(fk)
                    unmatched_selected.append((raw_fp, "文件已不存在或属于符号链接"))
                continue
            try:
                live_sz = int(fp_obj.stat(follow_symlinks=False).st_size)
                live_sha = _live_file_sha256(fp_obj)
            except OSError as exc:
                if is_sel:
                    selected_handled.add(fk)
                    unmatched_selected.append((raw_fp, f"实时读取或校验失败: {exc}"))
                continue
            live_clusters[(live_sz, live_sha)].append((raw_fp, fp_obj, is_ref))

        for raw_fp, reason in unmatched_selected:
            results.append({"path": raw_fp, "status": "skipped", "reason": reason, "freed_bytes": 0})

        for (live_sz, _live_sha), entries in live_clusters.items():
            cluster_selected = [(rp, po, ir) for rp, po, ir in entries if _norm_dup_key(rp) in sel_keys]
            if not cluster_selected:
                continue
            if len(entries) < 2:
                for rp, _po, _ir in cluster_selected:
                    results.append(
                        {
                            "path": rp,
                            "status": "blocked",
                            "reason": "实时全文件 SHA-256 复核发现内容已变动或组内已无其它相同原件，已阻止误删",
                            "freed_bytes": 0,
                        }
                    )
                continue

            # Reject deleting any reference file inside the cluster
            allowed_from_cluster: list[tuple[str, int]] = []
            for rp, po, ir in cluster_selected:
                rk = _norm_dup_key(rp)
                if ir or rk in ref_keys:
                    results.append({"path": rp, "status": "blocked", "reason": "基准参照或受保护原件禁止删除", "freed_bytes": 0})
                    continue
                ok, _pobj, why = _validate_leaf(rp)
                if not ok:
                    results.append({"path": rp, "status": "blocked", "reason": why, "freed_bytes": 0})
                    continue
                allowed_from_cluster.append((rp, live_sz))

            if not allowed_from_cluster:
                continue

            # Keep-1-copy invariant: at least one live-identical non-deletable survivor must remain
            surviving = len(entries) - len(allowed_from_cluster)
            if surviving < 1:
                for rp, _sz in allowed_from_cluster:
                    results.append(
                        {
                            "path": rp,
                            "status": "blocked",
                            "reason": "每组相同重复文件必须至少保留 1 份原件，已拒绝全量删除该组全部副本",
                            "freed_bytes": 0,
                        }
                    )
                continue

            approved_targets.extend(allowed_from_cluster)

    # 2) For standalone/ungrouped direct cleanup submissions, still check identical hashes against each other
    if ungrouped:
        standalone_live: dict[tuple[int, str], list[tuple[str, int]]] = defaultdict(list)
        for rp in ungrouped:
            ok, po, why = _validate_leaf(rp)
            if not ok or po is None:
                results.append({"path": rp, "status": "blocked", "reason": why, "freed_bytes": 0})
                continue
            try:
                sz = int(po.stat(follow_symlinks=False).st_size)
                sha = _live_file_sha256(po)
                standalone_live[(sz, sha)].append((rp, sz))
            except OSError as exc:
                results.append({"path": rp, "status": "skipped", "reason": f"实时哈希校验失败: {exc}", "freed_bytes": 0})

        for _k, cluster in standalone_live.items():
            # Wait: without a known duplicate group showing a surviving copy elsewhere, multiple identical copies
            # submitted together in ungrouped mode would delete all known copies -> refuse deleting all copies!
            if len(cluster) >= 2:
                for rp, _sz in cluster:
                    results.append(
                        {
                            "path": rp,
                            "status": "blocked",
                            "reason": "提交了同内容多份副本且未确认保留原件，每组至少须保留 1 份",
                            "freed_bytes": 0,
                        }
                    )
            else:
                approved_targets.extend(cluster)

    total_freed = 0
    if approved_targets:
        raw_paths = [rp for rp, _sz in approved_targets]
        size_by_norm = {_norm_dup_key(rp): sz for rp, sz in approved_targets}
        rb = move_to_recycle_bin(raw_paths, dry_run=dry_run)
        moved_key = "would_move" if dry_run else "moved"
        moved_norms = {_norm_dup_key(p) for p in rb.get(moved_key, [])}
        skip_reasons = {_norm_dup_key(s.get("path", "")): s.get("reason", "被跳过") for s in rb.get("skipped", []) if isinstance(s, dict)}
        for rp, sz in approved_targets:
            nk = _norm_dup_key(rp)
            if nk in moved_norms:
                freed = 0 if dry_run else sz
                total_freed += freed
                results.append(
                    {
                        "path": rp,
                        "status": "dry_run" if dry_run else "ok",
                        "moved_count": 1,
                        "freed_bytes": freed,
                        "would_free_bytes": sz,
                        "skipped": [],
                    }
                )
                if not dry_run:
                    ledger.record_operation(
                        action="duplicate_recycle",
                        target_path=rp,
                        bytes_affected=freed,
                        risk_level="L2",
                        status="ok",
                        detail="verified_sha256_keep_one",
                    )
            else:
                reason = skip_reasons.get(nk, "移入回收站被阻止或跳过")
                status = "blocked" if rb.get("blocked_unrecoverable") else "skipped"
                results.append({"path": rp, "status": status, "reason": reason, "freed_bytes": 0, "skipped": [{"path": rp, "reason": reason}]})
                if not dry_run:
                    ledger.record_operation(
                        action="duplicate_recycle_blocked",
                        target_path=rp,
                        bytes_affected=0,
                        risk_level="L2",
                        status=status,
                        detail=reason,
                    )

    for r in results:
        if r.get("status") == "blocked" and not dry_run and "moved_count" not in r:
            ledger.record_operation(
                action="duplicate_recycle_blocked",
                target_path=str(r.get("path", "")),
                bytes_affected=0,
                risk_level="L2",
                status="blocked",
                detail=str(r.get("reason", "")),
            )

    ok_cnt = sum(1 for r in results if r.get("status") == "ok")
    dry_cnt = sum(1 for r in results if r.get("status") == "dry_run")
    blk_cnt = sum(1 for r in results if r.get("status") in {"blocked", "skipped", "partial"})
    if dry_run:
        overall_status = "blocked" if (dry_cnt == 0 and blk_cnt > 0) else "dry_run"
    else:
        overall_status = "ok" if ok_cnt > 0 and blk_cnt == 0 else ("partial" if ok_cnt > 0 else ("blocked" if blk_cnt > 0 else "skipped"))
    return {
        "dry_run": dry_run,
        "status": overall_status,
        "total_freed_bytes": total_freed,
        "total_recycled_bytes": total_freed,
        "total_freed_mb": round(total_freed / (1024 * 1024), 2),
        "moved_count": ok_cnt,
        "blocked_count": blk_cnt,
        "results": results,
    }


def _sha256_exact(path: Path) -> str:
    import hashlib

    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def merge_duplicates_hardlink(
    groups: list[dict[str, Any]],
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    dry_run: bool = False,
) -> dict[str, Any]:
    """Zero-loss same-volume deduplication via NTFS hardlinks (keeps all paths readable)."""
    import uuid

    switchboard.require_module("duplicate_finder", caller="local")
    results: list[dict[str, Any]] = []
    saved_bytes = 0
    merged_count = 0
    skipped_count = 0

    for g in (groups or []):
        g_files = [f for f in (g.get("files") or []) if isinstance(f, dict) and f.get("path")]
        if len(g_files) < 2:
            continue

        # Partition by same volume (hardlinks only work within one NTFS partition)
        by_drive: dict[str, list[Path]] = defaultdict(list)
        for f in g_files:
            p = Path(os.path.expandvars(str(f["path"])))
            if not p.exists() or not p.is_file() or is_reparse_point(p):
                continue
            if os.name == "nt" and not switchboard.is_drive_allowed(str(p)):
                continue
            if switchboard.is_path_excluded(str(p)):
                continue
            if is_migration_artifact_path(str(p)):
                continue
            drv = os.path.splitdrive(os.path.abspath(str(p)))[0].upper()
            by_drive[drv].append(p)

        for drv, paths in by_drive.items():
            if len(paths) < 2:
                continue
            keeper = paths[0]
            try:
                k_stat = keeper.stat()
                k_hash = _sha256_exact(keeper)
            except OSError as exc:
                skipped_count += len(paths) - 1
                results.append({"path": str(keeper), "status": "skipped", "reason": f"无法读取基准文件: {exc}"})
                continue

            for dup in paths[1:]:
                try:
                    d_stat = dup.stat()
                except OSError as exc:
                    skipped_count += 1
                    results.append({"path": str(dup), "status": "skipped", "reason": f"无法读取副本: {exc}"})
                    continue

                if d_stat.st_dev == k_stat.st_dev and d_stat.st_ino == k_stat.st_ino and d_stat.st_ino != 0:
                    skipped_count += 1
                    results.append({"path": str(dup), "status": "already_hardlinked", "reason": "已共享同一物理文件块"})
                    continue

                if d_stat.st_size != k_stat.st_size:
                    skipped_count += 1
                    results.append({"path": str(dup), "status": "skipped", "reason": "文件体积已变化，跳过"})
                    continue

                try:
                    d_hash = _sha256_exact(dup)
                except OSError as exc:
                    skipped_count += 1
                    results.append({"path": str(dup), "status": "skipped", "reason": f"哈希校验读取失败: {exc}"})
                    continue

                if d_hash != k_hash:
                    skipped_count += 1
                    results.append({"path": str(dup), "status": "blocked", "reason": "实时 SHA-256 不一致，已安全跳过"})
                    continue

                if dry_run:
                    saved_bytes += int(d_stat.st_size)
                    merged_count += 1
                    results.append({
                        "path": str(dup),
                        "keeper": str(keeper),
                        "drive": drv,
                        "bytes_saved": int(d_stat.st_size),
                        "status": "dry_run",
                    })
                    continue

                tmp_link = dup.with_name(f".{dup.name}.td_hl_{uuid.uuid4().hex[:8]}")
                try:
                    os.link(str(keeper), str(tmp_link))
                    t_stat = tmp_link.stat()
                    if t_stat.st_ino != k_stat.st_ino or t_stat.st_dev != k_stat.st_dev:
                        raise RuntimeError("硬链接 inode 校验不一致")
                    os.replace(str(tmp_link), str(dup))
                    saved_bytes += int(d_stat.st_size)
                    merged_count += 1
                    ledger.record_operation(
                        action="hardlink_dedup",
                        target_path=str(dup),
                        bytes_affected=int(d_stat.st_size),
                        risk_level="L2",
                        status="ok",
                        detail=f"keeper={keeper}",
                    )
                    results.append({
                        "path": str(dup),
                        "keeper": str(keeper),
                        "drive": drv,
                        "bytes_saved": int(d_stat.st_size),
                        "status": "merged",
                    })
                except OSError as exc:
                    if tmp_link.exists():
                        try:
                            tmp_link.unlink()
                        except OSError:
                            pass
                    skipped_count += 1
                    results.append({"path": str(dup), "status": "skipped", "reason": f"硬链接合并失败: {exc}"})

    return {
        "dry_run": dry_run,
        "merged_count": merged_count,
        "skipped_count": skipped_count,
        "saved_bytes": saved_bytes,
        "saved_mb": round(saved_bytes / (1024 * 1024), 2),
        "results": results,
    }
