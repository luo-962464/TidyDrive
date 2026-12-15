"""Pure-Python bounded directory scanner and 3-stage duplicate finder fallback."""

from __future__ import annotations

import hashlib
import os
import threading
import time
from collections import defaultdict
from pathlib import Path
from typing import Any, Callable

from ..core.guardrails import is_cloud_placeholder, is_reparse_point
from .win32_fast_scanner import build_duplicate_group, is_migration_artifact_path

_PARTIAL_CHUNK_BYTES = 64 * 1024


def measure_tree_bounded(
    root_path: str | Path,
    *,
    max_depth: int = 3,
    top_n: int = 20,
    min_file_mb: int = 50,
    node_budget: int = 120_000,
    time_budget_sec: float = 6.0,
    excluded_paths: list[str] | None = None,
) -> dict[str, Any]:
    """Scan `root_path` safely without traversing Windows junctions/symlinks."""
    root = Path(os.path.expandvars(str(root_path)))
    if not root.exists():
        raise FileNotFoundError(f"Path not found: {root}")
    if is_reparse_point(root):
        return {
            "root": str(root),
            "measured_bytes": 0,
            "top_directories": [],
            "large_files": [],
            "stats": {
                "nodes_visited": 0,
                "truncated": False,
                "skipped_reparse_points": 1,
                "permission_or_io_errors": 0,
                "elapsed_ms": 0.0,
            },
        }

    excluded_norms = tuple(
        os.path.abspath(os.path.expandvars(p)).rstrip("\\/").lower()
        for p in (excluded_paths or [])
        if str(p).strip()
    )

    def _is_excluded(p: str) -> bool:
        if not excluded_norms:
            return False
        norm = os.path.abspath(p).rstrip("\\/").lower()
        return any(
            norm == ex or norm.startswith(ex + os.sep) or norm.startswith(ex + "\\") or norm.startswith(ex + "/")
            for ex in excluded_norms
        )

    started = time.monotonic()
    nodes_visited = 0
    truncated = False
    skipped_reparse = 0
    errors = 0

    dir_sizes: dict[str, int] = defaultdict(int)
    large_files: list[dict[str, Any]] = []
    min_file_bytes = max(1, int(min_file_mb)) * 1024 * 1024
    root_resolved = str(root.resolve())

    def _walk(current: Path, depth: int, top_bucket: str | None) -> None:
        nonlocal nodes_visited, truncated, skipped_reparse, errors
        if truncated:
            return
        if nodes_visited >= node_budget or (time.monotonic() - started) >= time_budget_sec:
            truncated = True
            return

        try:
            with os.scandir(current) as it:
                for entry in it:
                    if nodes_visited >= node_budget or (time.monotonic() - started) >= time_budget_sec:
                        truncated = True
                        return
                    nodes_visited += 1
                    try:
                        if _is_excluded(entry.path):
                            continue
                        if is_reparse_point(entry.path):
                            skipped_reparse += 1
                            continue
                        if entry.is_file(follow_symlinks=False):
                            st = entry.stat(follow_symlinks=False)
                            size = int(st.st_size)
                            bucket = top_bucket or root_resolved
                            dir_sizes[bucket] += size
                            dir_sizes[root_resolved] += size if bucket != root_resolved else 0
                            if size >= min_file_bytes:
                                large_files.append(
                                    {
                                        "path": entry.path,
                                        "size_bytes": size,
                                        "mtime": st.st_mtime,
                                        "engine": "python_fallback",
                                    }
                                )
                        elif entry.is_dir(follow_symlinks=False):
                            next_bucket = entry.path if depth == 0 else top_bucket
                            if depth < max_depth:
                                _walk(Path(entry.path), depth + 1, next_bucket)
                            elif next_bucket:
                                # Touch bucket entry so empty top dirs remain visible
                                dir_sizes.setdefault(next_bucket, 0)
                    except OSError:
                        errors += 1
        except OSError:
            errors += 1

    _walk(root, 0, None)

    top_dirs = [
        {"path": k, "size_bytes": v}
        for k, v in sorted(dir_sizes.items(), key=lambda kv: kv[1], reverse=True)
        if k != root_resolved
    ][:top_n]
    large_files.sort(key=lambda x: x["size_bytes"], reverse=True)

    return {
        "root": root_resolved,
        "measured_bytes": dir_sizes.get(root_resolved, 0),
        "top_directories": top_dirs,
        "large_files": large_files[:top_n],
        "stats": {
            "nodes_visited": nodes_visited,
            "truncated": truncated,
            "skipped_reparse_points": skipped_reparse,
            "permission_or_io_errors": errors,
            "elapsed_ms": round((time.monotonic() - started) * 1000, 1),
        },
    }


def _partial_hash(path: Path, size_bytes: int) -> str:
    h = hashlib.blake2b(digest_size=16)
    with path.open("rb") as fh:
        h.update(fh.read(_PARTIAL_CHUNK_BYTES))
        if size_bytes > _PARTIAL_CHUNK_BYTES:
            fh.seek(max(0, size_bytes - _PARTIAL_CHUNK_BYTES))
            h.update(fh.read(_PARTIAL_CHUNK_BYTES))
    return h.hexdigest()


def _full_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while chunk := fh.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def find_duplicates_python(
    target_dirs: list[str | Path],
    *,
    reference_dirs: list[str | Path] | None = None,
    min_size_mb: int = 10,
    max_files: int = 40_000,
    excluded_paths: list[str] | None = None,
    protected_ref_dirs: list[str] | None = None,
    progress_cb: Callable[[str, int, int], None] | None = None,
    cancel_event: threading.Event | None = None,
) -> list[dict[str, Any]]:
    """3-stage duplicate detection: size -> head/tail 64KB hash -> full SHA-256."""
    # When min_size_mb <= 0, check non-empty files (>= 1 byte) while avoiding 0-byte placeholder noise.
    min_bytes = 1 if int(min_size_mb) <= 0 else int(min_size_mb) * 1024 * 1024
    excluded_norms = tuple(
        os.path.abspath(os.path.expandvars(p)).rstrip("\\/").lower()
        for p in (excluded_paths or [])
        if str(p).strip()
    )

    def _is_excluded(p: str | Path) -> bool:
        if is_migration_artifact_path(p):
            return True
        if not excluded_norms:
            return False
        norm = os.path.abspath(str(p)).rstrip("\\/").lower()
        return any(
            norm == ex or norm.startswith(ex + os.sep) or norm.startswith(ex + "\\") or norm.startswith(ex + "/")
            for ex in excluded_norms
        )

    ref_list: list[Path] = []
    for raw_r in (reference_dirs or []):
        cand = Path(os.path.expandvars(str(raw_r)))
        if cand.exists() and not is_reparse_point(cand) and not _is_excluded(cand):
            ref_list.append(cand.resolve())
    ref_prefixes = tuple(
        sorted(
            {os.path.abspath(str(r)).rstrip("\\/").lower() for r in ref_list}
            | {
                os.path.abspath(os.path.expandvars(p)).rstrip("\\/").lower()
                for p in (protected_ref_dirs or [])
                if str(p).strip()
            }
        )
    )
    # Process reference dirs first so overlapping paths always retain is_ref=True
    all_roots: list[tuple[Path, bool]] = [(r, True) for r in ref_list]
    for raw_d in target_dirs:
        cand = Path(os.path.expandvars(str(raw_d)))
        if cand.exists() and not is_reparse_point(cand) and not _is_excluded(cand):
            all_roots.append((cand.resolve(), False))

    by_size: dict[int, list[tuple[Path, bool]]] = defaultdict(list)
    seen_paths: set[str] = set()
    scanned = 0

    for root, is_ref in all_roots:
        if cancel_event is not None and cancel_event.is_set():
            return []
        if is_reparse_point(root) or _is_excluded(root):
            continue
        stack = [root]
        while stack and scanned < max_files:
            if cancel_event is not None and cancel_event.is_set():
                return []
            current = stack.pop()
            try:
                with os.scandir(current) as it:
                    for entry in it:
                        if scanned >= max_files or (cancel_event is not None and cancel_event.is_set()):
                            break
                        try:
                            if is_reparse_point(entry.path) or _is_excluded(entry.path):
                                continue
                            if entry.is_dir(follow_symlinks=False):
                                if entry.name.lower() in {".git", "$recycle.bin", "system volume information"}:
                                    continue
                                stack.append(Path(entry.path))
                            elif entry.is_file(follow_symlinks=False):
                                st = entry.stat(follow_symlinks=False)
                                if is_cloud_placeholder(file_attrs=getattr(st, "st_file_attributes", 0)):
                                    continue
                                if st.st_size >= min_bytes:
                                    norm = os.path.abspath(entry.path).lower()
                                    if norm not in seen_paths:
                                        seen_paths.add(norm)
                                        eff_ref = bool(
                                            is_ref
                                            or any(
                                                norm == rp
                                                or norm.startswith(rp + os.sep)
                                                or norm.startswith(rp + "\\")
                                                or norm.startswith(rp + "/")
                                                for rp in ref_prefixes
                                            )
                                        )
                                        by_size[int(st.st_size)].append((Path(entry.path), eff_ref))
                                        scanned += 1
                        except OSError:
                            continue
            except OSError:
                continue

    groups: list[dict[str, Any]] = []
    size_buckets = [(sz, cands) for sz, cands in by_size.items() if len(cands) >= 2]
    for idx, (size_bytes, candidates) in enumerate(size_buckets):
        if cancel_event is not None and cancel_event.is_set():
            return []
        if progress_cb and idx % 5 == 0:
            pct = 40 + int(50 * idx / max(1, len(size_buckets)))
            progress_cb(f"正在校验大小 {size_bytes // (1024 * 1024)} MB 的候选组 ({idx + 1}/{len(size_buckets)})...", pct, 100)
        by_partial: dict[str, list[tuple[Path, bool]]] = defaultdict(list)
        for p, is_ref in candidates:
            try:
                by_partial[_partial_hash(p, size_bytes)].append((p, is_ref))
            except OSError:
                continue

        for partial_group in by_partial.values():
            if len(partial_group) < 2:
                continue
            by_full: dict[str, list[tuple[Path, bool]]] = defaultdict(list)
            for p, is_ref in partial_group:
                try:
                    by_full[_full_sha256(p)].append((p, is_ref))
                except OSError:
                    continue

            for digest, matches in by_full.items():
                grp = build_duplicate_group(
                    digest=digest,
                    size_bytes=size_bytes,
                    matches=matches,
                    has_references=bool(ref_list or protected_ref_dirs),
                    engine="python_fallback",
                )
                if grp is not None:
                    groups.append(grp)

    groups.sort(key=lambda g: g["reclaimable_bytes"], reverse=True)
    return groups
