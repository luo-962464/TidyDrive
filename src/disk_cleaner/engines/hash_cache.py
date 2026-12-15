"""Persistent SQLite file-fingerprint cache + built-in 3-stage duplicate finder."""

from __future__ import annotations

import hashlib
import os
import sqlite3
import threading
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any, Callable

from ..core.guardrails import is_cloud_placeholder, is_reparse_point
from ..core.switchboard import default_project_root
from .win32_fast_scanner import build_duplicate_group, list_files_for_dedup_win32

_PARTIAL_CHUNK_BYTES = 64 * 1024


class HashCache:
    """Caches partial and full SHA-256 digests keyed by (norm_path, size_bytes, mtime_ns)."""

    def __init__(self, db_path: Path | None = None) -> None:
        self.db_path = db_path or (default_project_root() / "data" / "hash_cache.db")
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._lock = threading.Lock()
        self._conn = sqlite3.connect(str(self.db_path), timeout=15.0, check_same_thread=False)
        self._conn.execute("PRAGMA journal_mode=WAL;")
        self._conn.execute("PRAGMA synchronous=NORMAL;")
        self._conn.execute("PRAGMA busy_timeout=15000;")
        self._conn.execute(
            """
            CREATE TABLE IF NOT EXISTS file_hashes (
                norm_path TEXT PRIMARY KEY,
                size_bytes INTEGER NOT NULL,
                mtime REAL NOT NULL,
                partial_hash TEXT,
                sha256 TEXT
            )
            """
        )
        self._conn.commit()

    def close(self) -> None:
        with self._lock:
            self._conn.close()

    def get(self, norm_path: str, size_bytes: int, mtime: float) -> tuple[str | None, str | None]:
        with self._lock:
            row = self._conn.execute(
                "SELECT size_bytes, mtime, partial_hash, sha256 FROM file_hashes WHERE norm_path = ?",
                (norm_path,),
            ).fetchone()
        if not row:
            return None, None
        if int(row[0]) != int(size_bytes) or abs(float(row[1]) - float(mtime)) > 1e-3:
            return None, None
        return row[2], row[3]

    def put_many(self, rows: list[tuple[str, int, float, str | None, str | None]]) -> None:
        if not rows:
            return
        with self._lock:
            self._conn.executemany(
                """
                INSERT OR REPLACE INTO file_hashes (norm_path, size_bytes, mtime, partial_hash, sha256)
                VALUES (?, ?, ?, ?, ?)
                """,
                rows,
            )
            self._conn.commit()


def _compute_partial_hash(path: Path, size_bytes: int) -> str:
    if is_cloud_placeholder(path):
        raise OSError("Skipping un-hydrated cloud placeholder file")
    h = hashlib.blake2b(digest_size=16)
    with path.open("rb") as fh:
        h.update(fh.read(_PARTIAL_CHUNK_BYTES))
        if size_bytes > _PARTIAL_CHUNK_BYTES:
            fh.seek(max(0, size_bytes - _PARTIAL_CHUNK_BYTES))
            h.update(fh.read(_PARTIAL_CHUNK_BYTES))
    return h.hexdigest()


def _compute_sha256(path: Path) -> str:
    if is_cloud_placeholder(path):
        raise OSError("Skipping un-hydrated cloud placeholder file")
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while chunk := fh.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def find_duplicates_native(
    target_dirs: list[str | Path],
    *,
    reference_dirs: list[str | Path] | None = None,
    min_size_mb: int = 10,
    max_files: int = 80_000,
    excluded_paths: list[str] | None = None,
    protected_ref_dirs: list[str] | None = None,
    cache_db_path: Path | None = None,
    progress_cb: Callable[[str, int, int], None] | None = None,
    cancel_event: threading.Event | None = None,
) -> list[dict[str, Any]]:
    """Find exact duplicates using Win32 enumeration + SQLite hash cache + live candidate SHA-256 verification."""
    min_bytes = 1 if int(min_size_mb) <= 0 else int(min_size_mb) * 1024 * 1024
    ref_list: list[Path] = []
    for raw_r in (reference_dirs or []):
        cand = Path(os.path.expandvars(str(raw_r)))
        if cand.exists() and not is_reparse_point(cand):
            ref_list.append(cand.resolve())
    roots: list[tuple[Path, bool]] = [(r, True) for r in ref_list]
    for raw_d in target_dirs:
        cand = Path(os.path.expandvars(str(raw_d)))
        if cand.exists() and not is_reparse_point(cand):
            roots.append((cand.resolve(), False))

    def _enum_cb(scanned_cnt: int, cur_dir: str) -> None:
        if progress_cb:
            progress_cb(f"正在收集大文件候选 ({scanned_cnt} 项) · {Path(cur_dir).name or cur_dir}", 22, 100)

    by_size = list_files_for_dedup_win32(
        roots,
        min_bytes=min_bytes,
        max_files=max_files,
        excluded_paths=excluded_paths,
        protected_ref_dirs=protected_ref_dirs,
        cancel_event=cancel_event,
        progress_cb=_enum_cb if progress_cb else None,
    )
    if cancel_event is not None and cancel_event.is_set():
        return []

    cache = HashCache(cache_db_path)
    cache_updates_map: dict[str, tuple[str, int, float, str | None, str | None]] = {}
    groups: list[dict[str, Any]] = []

    try:
        partial_jobs: list[tuple[Path, bool, int, float]] = []
        cached_partials: dict[str, tuple[str | None, str | None]] = {}

        for size_bytes, items in by_size.items():
            if len(items) < 2:
                continue
            for p, is_ref, mtime in items:
                norm = str(p).lower()
                ph, full = cache.get(norm, size_bytes, mtime)
                if ph is not None:
                    cached_partials[norm] = (ph, full)
                else:
                    partial_jobs.append((p, is_ref, size_bytes, mtime))

        def _do_partial(job: tuple[Path, bool, int, float]) -> tuple[str, int, float, str | None]:
            p, _is_ref, sz, mt = job
            if cancel_event is not None and cancel_event.is_set():
                return str(p).lower(), sz, mt, None
            try:
                return str(p).lower(), sz, mt, _compute_partial_hash(p, sz)
            except OSError:
                return str(p).lower(), sz, mt, None

        if partial_jobs:
            if progress_cb:
                progress_cb(f"正在快速比对首尾指纹 (0/{len(partial_jobs)})...", 40, 100)
            with ThreadPoolExecutor(max_workers=4) as pool:
                done_p = 0
                for norm, sz, mt, ph in pool.map(_do_partial, partial_jobs):
                    done_p += 1
                    if ph is not None:
                        cached_partials[norm] = (ph, None)
                        cache_updates_map[norm] = (norm, sz, mt, ph, None)
                    if progress_cb and done_p % 25 == 0:
                        pct = 40 + int(28 * done_p / max(1, len(partial_jobs)))
                        progress_cb(f"正在快速比对首尾指纹 ({done_p}/{len(partial_jobs)})...", pct, 100)

        if cancel_event is not None and cancel_event.is_set():
            return []

        # Group by (size, partial_hash)
        by_partial: dict[tuple[int, str], list[tuple[Path, bool, float, str | None]]] = defaultdict(list)
        for size_bytes, items in by_size.items():
            if len(items) < 2:
                continue
            for p, is_ref, mtime in items:
                norm = str(p).lower()
                ph, full = cached_partials.get(norm, (None, None))
                if ph is not None:
                    by_partial[(size_bytes, ph)].append((p, is_ref, mtime, full))

        full_jobs: list[tuple[Path, int, float, str]] = []
        full_results: dict[str, str] = {}
        for (size_bytes, _ph), matches in by_partial.items():
            if len(matches) < 2:
                continue
            for p, _is_ref, mt, full in matches:
                norm = str(p).lower()
                if full is not None:
                    full_results[norm] = full
                else:
                    full_jobs.append((p, size_bytes, mt, _ph))

        def _do_full(job: tuple[Path, int, float, str]) -> tuple[str, int, float, str, str | None]:
            p, sz, mt, ph = job
            if cancel_event is not None and cancel_event.is_set():
                return str(p).lower(), sz, mt, ph, None
            try:
                return str(p).lower(), sz, mt, ph, _compute_sha256(p)
            except OSError:
                return str(p).lower(), sz, mt, ph, None

        if full_jobs:
            if progress_cb:
                progress_cb(f"正在做全文件 SHA-256 逐字节复核 (0/{len(full_jobs)})...", 70, 100)
            with ThreadPoolExecutor(max_workers=4) as pool:
                done_f = 0
                for norm, sz, mt, ph, full in pool.map(_do_full, full_jobs):
                    done_f += 1
                    if full is not None:
                        full_results[norm] = full
                        cache_updates_map[norm] = (norm, sz, mt, ph, full)
                    if progress_cb and done_f % 10 == 0:
                        pct = 70 + int(22 * done_f / max(1, len(full_jobs)))
                        progress_cb(f"正在做全文件 SHA-256 逐字节复核 ({done_f}/{len(full_jobs)})...", pct, 100)

        if cancel_event is not None and cancel_event.is_set():
            return []

        for (size_bytes, _ph), matches in by_partial.items():
            if len(matches) < 2:
                continue
            by_full: dict[str, list[tuple[Path, bool, float, str | None, bool]]] = defaultdict(list)
            for p, is_ref, mt, cached_full in matches:
                norm = str(p).lower()
                digest = full_results.get(norm)
                came_from_cache = cached_full is not None and digest == cached_full
                if digest:
                    by_full[digest].append((p, is_ref, mt, _ph, came_from_cache))

            for _digest, exact_matches in by_full.items():
                if len(exact_matches) < 2:
                    continue
                # Live-verify disk SHA-256 whenever any candidate came from HashCache (guards against same-size/mtime mutations)
                verified_by_live: dict[str, list[tuple[Path, bool]]] = defaultdict(list)
                for p, is_ref, mt, ph_val, came_from_cache in exact_matches:
                    if not came_from_cache:
                        verified_by_live[_digest].append((p, is_ref))
                        continue
                    try:
                        live_st = p.stat(follow_symlinks=False)
                        live_sz = int(live_st.st_size)
                        if live_sz != size_bytes:
                            continue
                        live_sha = _compute_sha256(p)
                        live_ph = _compute_partial_hash(p, live_sz)
                        norm_p = str(p).lower()
                        cache_updates_map[norm_p] = (norm_p, live_sz, float(live_st.st_mtime), live_ph, live_sha)
                        verified_by_live[live_sha].append((p, is_ref))
                    except OSError:
                        continue

                for live_digest, live_matches in verified_by_live.items():
                    grp = build_duplicate_group(
                        digest=live_digest,
                        size_bytes=size_bytes,
                        matches=live_matches,
                        has_references=bool(ref_list or protected_ref_dirs),
                        engine="win32_native",
                    )
                    if grp is not None:
                        groups.append(grp)
    finally:
        if cache_updates_map:
            try:
                cache.put_many(list(cache_updates_map.values()))
            except Exception:
                pass
        cache.close()

    groups.sort(key=lambda g: g["reclaimable_bytes"], reverse=True)
    return groups
