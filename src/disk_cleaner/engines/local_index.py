"""Built-in SQLite local file index (Everything-style search + directory mtime cache)."""

from __future__ import annotations

import json
import os
import sqlite3
import threading
import time
from collections import defaultdict, deque
from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Iterator

from ..core.switchboard import Switchboard, default_data_dir
from .ntfs_journal import is_user_admin
from .ntfs_mft_scanner import scan_drive_mft_direct
from .win32_fast_scanner import _iter_win32_entries, classify_file_category


def _iso_now() -> str:
    return datetime.now(timezone.utc).astimezone().isoformat(timespec="seconds")


class LocalFileIndex:
    """Thread-safe local file search index & per-directory mtime cache (zero external deps)."""

    def __init__(self, db_path: Path | None = None) -> None:
        self.db_path = db_path or (default_data_dir() / "file_index.db")
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._lock = threading.RLock()
        self._init_schema()

    @contextmanager
    def _connect(self) -> Iterator[sqlite3.Connection]:
        with self._lock:
            conn = sqlite3.connect(str(self.db_path), timeout=15.0)
            conn.row_factory = sqlite3.Row
            try:
                conn.execute("PRAGMA busy_timeout=15000;")
                yield conn
                conn.commit()
            finally:
                conn.close()

    def _init_schema(self) -> None:
        with self._connect() as conn:
            conn.execute("PRAGMA journal_mode=WAL;")
            conn.execute("PRAGMA synchronous=NORMAL;")
            conn.executescript(
                """
                CREATE TABLE IF NOT EXISTS index_meta (
                    drive TEXT PRIMARY KEY,
                    indexed_at TEXT NOT NULL,
                    source TEXT NOT NULL,
                    file_count INTEGER NOT NULL,
                    dir_count INTEGER NOT NULL,
                    total_bytes INTEGER NOT NULL,
                    elapsed_ms REAL NOT NULL
                );
                CREATE TABLE IF NOT EXISTS file_entries (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    drive TEXT NOT NULL,
                    path TEXT NOT NULL,
                    name TEXT NOT NULL,
                    name_lower TEXT NOT NULL,
                    parent_path TEXT NOT NULL,
                    is_dir INTEGER NOT NULL,
                    size_bytes INTEGER NOT NULL,
                    mtime REAL NOT NULL,
                    category TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_fe_drive_size ON file_entries(drive, size_bytes DESC);
                CREATE INDEX IF NOT EXISTS idx_fe_name ON file_entries(name_lower);
                CREATE TABLE IF NOT EXISTS dir_cache (
                    drive TEXT NOT NULL,
                    dir_path TEXT PRIMARY KEY,
                    dir_mtime REAL NOT NULL,
                    total_bytes INTEGER NOT NULL,
                    file_count INTEGER NOT NULL,
                    cat_bytes_json TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS index_journal_state (
                    drive TEXT PRIMARY KEY,
                    journal_id TEXT NOT NULL,
                    next_usn INTEGER NOT NULL,
                    recorded_at TEXT NOT NULL
                );
                """
            )

    def replace_drive_index(
        self,
        drive: str,
        entries: list[tuple[str, str, str, int, int, float, str]],
        *,
        source: str,
        elapsed_ms: float,
    ) -> dict[str, Any]:
        drv = drive.strip().rstrip("\\/").upper()
        if os.name == "nt" and not drv.endswith(":"):
            drv += ":"
        now = _iso_now()
        file_count = sum(1 for e in entries if e[3] == 0)
        dir_count = sum(1 for e in entries if e[3] == 1)
        total_bytes = sum(int(e[4]) for e in entries if e[3] == 0)
        rows = [
            (drv, p, nm, nm.lower(), pdir, int(is_d), int(sz), float(mt), cat)
            for (p, nm, pdir, is_d, sz, mt, cat) in entries
        ]
        with self._connect() as conn:
            conn.execute("DELETE FROM file_entries WHERE drive = ?", (drv,))
            if rows:
                conn.executemany(
                    """
                    INSERT INTO file_entries (
                        drive, path, name, name_lower, parent_path, is_dir, size_bytes, mtime, category
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                    rows,
                )
            conn.execute(
                """
                INSERT OR REPLACE INTO index_meta (
                    drive, indexed_at, source, file_count, dir_count, total_bytes, elapsed_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?)
                """,
                (drv, now, source, file_count, dir_count, total_bytes, float(elapsed_ms)),
            )
        return {
            "drive": drv,
            "indexed_at": now,
            "source": source,
            "file_count": file_count,
            "dir_count": dir_count,
            "total_bytes": total_bytes,
            "elapsed_ms": round(elapsed_ms, 1),
        }

    def get_status(self, drive: str | None = None) -> dict[str, Any]:
        with self._connect() as conn:
            if drive:
                drv = drive.strip().rstrip("\\/").upper()
                if os.name == "nt" and not drv.endswith(":"):
                    drv += ":"
                rows = conn.execute("SELECT * FROM index_meta WHERE drive = ?", (drv,)).fetchall()
            else:
                rows = conn.execute("SELECT * FROM index_meta ORDER BY drive").fetchall()
        drives = [dict(r) for r in rows]
        return {
            "indexed": len(drives) > 0,
            "drives": drives,
            "is_admin": is_user_admin(),
            "total_entries": sum(int(d["file_count"]) + int(d["dir_count"]) for d in drives),
        }

    def save_journal_state(self, drive: str, journal_id: str, next_usn: int) -> None:
        drv = drive.strip().rstrip("\\/").upper()
        if os.name == "nt" and not drv.endswith(":"):
            drv += ":"
        with self._connect() as conn:
            conn.execute(
                """
                INSERT OR REPLACE INTO index_journal_state (drive, journal_id, next_usn, recorded_at)
                VALUES (?, ?, ?, ?)
                """,
                (drv, str(journal_id), int(next_usn), _iso_now()),
            )

    def get_journal_state(self, drive: str) -> dict[str, Any] | None:
        drv = drive.strip().rstrip("\\/").upper()
        if os.name == "nt" and not drv.endswith(":"):
            drv += ":"
        with self._connect() as conn:
            row = conn.execute(
                "SELECT drive, journal_id, next_usn, recorded_at FROM index_journal_state WHERE drive = ?",
                (drv,),
            ).fetchone()
        return dict(row) if row else None

    def check_index_freshness(self, drive: str) -> dict[str, Any]:
        """Compare saved USN Journal cursor against live NTFS USN state (read-only)."""
        from .ntfs_journal import query_usn_journal_info

        drv = drive.strip().rstrip("\\/").upper()
        if os.name == "nt" and not drv.endswith(":"):
            drv += ":"
        status = self.get_status(drv)
        if not status["indexed"]:
            return {"drive": drv, "freshness": "unindexed", "needs_rebuild": True, "reason": "尚未建立该盘索引"}
        saved = self.get_journal_state(drv)
        live = query_usn_journal_info(drv)
        if not live.get("accessible"):
            return {
                "drive": drv,
                "freshness": "no_admin_probe",
                "needs_rebuild": False,
                "reason": "当前为普通权限，无法直读 USN 游标（索引可用）",
                "saved_journal": saved,
            }
        live_jid = str(live.get("usn_journal_id", ""))
        live_usn = int(live.get("next_usn", 0) or 0)
        if saved is None or saved["journal_id"] != live_jid:
            return {
                "drive": drv,
                "freshness": "stale_journal_reset",
                "needs_rebuild": True,
                "reason": "USN 日志尚未记录或已重置，建议增量重建索引",
                "live_journal_id": live_jid,
                "live_next_usn": live_usn,
            }
        delta_usn = live_usn - int(saved["next_usn"])
        if delta_usn <= 0:
            return {
                "drive": drv,
                "freshness": "fresh",
                "needs_rebuild": False,
                "delta_usn": 0,
                "reason": "索引与 NTFS 卷状态一致，无需重扫",
            }
        return {
            "drive": drv,
            "freshness": "stale",
            "needs_rebuild": delta_usn > 0,
            "delta_usn": delta_usn,
            "reason": f"检测到 USN 推进 ({delta_usn})，建议更新索引",
        }

    def search_files(
        self,
        query: str = "",
        *,
        drive: str | None = None,
        min_size_mb: float = 0.0,
        ext: str | None = None,
        include_dirs: bool = True,
        limit: int = 100,
    ) -> dict[str, Any]:
        started = time.perf_counter()
        clauses = ["1=1"]
        params: list[Any] = []
        if drive:
            drv = drive.strip().rstrip("\\/").upper()
            if os.name == "nt" and not drv.endswith(":"):
                drv += ":"
            clauses.append("drive = ?")
            params.append(drv)
        q = query.strip().lower()
        if q:
            clauses.append("(name_lower LIKE ? OR LOWER(path) LIKE ?)")
            like = f"%{q}%"
            params.extend([like, like])
        if min_size_mb and min_size_mb > 0:
            clauses.append("size_bytes >= ?")
            params.append(int(float(min_size_mb) * 1024 * 1024))
        if ext:
            exts = [e.strip().lower().lstrip("*") for e in str(ext).split(",") if e.strip()]
            norm_exts = [e if e.startswith(".") else f".{e}" for e in exts]
            if norm_exts:
                ext_clauses = " OR ".join("name_lower LIKE ?" for _ in norm_exts)
                clauses.append(f"({ext_clauses})")
                params.extend(f"%{e}" for e in norm_exts)
        if not include_dirs:
            clauses.append("is_dir = 0")

        sql = f"""
            SELECT drive, path, name, parent_path, is_dir, size_bytes, mtime, category
            FROM file_entries
            WHERE {' AND '.join(clauses)}
            ORDER BY size_bytes DESC, is_dir ASC
            LIMIT ?
        """
        params.append(max(1, min(500, int(limit))))
        with self._connect() as conn:
            rows = conn.execute(sql, params).fetchall()
            meta = self.get_status(drive)

        items = [dict(r) for r in rows]
        return {
            "query": query,
            "drive": drive,
            "total_matched": len(items),
            "items": items,
            "index_status": meta,
            "elapsed_ms": round((time.perf_counter() - started) * 1000, 2),
        }

    def get_cached_dirs_map(self, drive: str) -> dict[str, dict[str, Any]]:
        drv = drive.strip().rstrip("\\/").upper()
        if os.name == "nt" and not drv.endswith(":"):
            drv += ":"
        with self._connect() as conn:
            rows = conn.execute("SELECT * FROM dir_cache WHERE drive = ?", (drv,)).fetchall()
        out: dict[str, dict[str, Any]] = {}
        for r in rows:
            try:
                cats = json.loads(r["cat_bytes_json"])
            except Exception:
                cats = {}
            out[str(r["dir_path"]).lower()] = {
                "dir_path": str(r["dir_path"]),
                "dir_mtime": float(r["dir_mtime"]),
                "total_bytes": int(r["total_bytes"]),
                "file_count": int(r["file_count"]),
                "cat_bytes": cats,
                "updated_at": str(r["updated_at"]),
            }
        return out

    def save_dir_cache_batch(
        self,
        drive: str,
        records: list[tuple[str, float, int, int, dict[str, int]]],
    ) -> None:
        if not records:
            return
        drv = drive.strip().rstrip("\\/").upper()
        if os.name == "nt" and not drv.endswith(":"):
            drv += ":"
        now = _iso_now()
        rows = [
            (drv, p, float(mt), int(tot), int(fc), json.dumps(cats, ensure_ascii=False), now)
            for (p, mt, tot, fc, cats) in records
        ]
        with self._connect() as conn:
            conn.executemany(
                """
                INSERT OR REPLACE INTO dir_cache (
                    drive, dir_path, dir_mtime, total_bytes, file_count, cat_bytes_json, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?)
                """,
                rows,
            )


def build_drive_index(
    drive: str,
    switchboard: Switchboard,
    index: LocalFileIndex,
    *,
    max_entries: int = 250_000,
    time_budget_sec: float = 12.0,
    progress_cb: Callable[[int, int, str], None] | None = None,
    cancel_event: threading.Event | None = None,
) -> dict[str, Any]:
    """Build or refresh built-in full-drive file index using $MFT (if Admin) or Win32 scanner."""
    raw_strip = drive.strip()
    if os.name == "nt":
        drv = raw_strip.rstrip("\\/").upper()
        if not drv.endswith(":"):
            drv += ":"
        if not switchboard.is_drive_allowed(f"{drv}\\"):
            raise PermissionError(f"盘符 {drv} 不在允许范围")
        root = f"{drv}\\"
    else:
        drv = raw_strip.rstrip("/") or "/"
        root = raw_strip

    if not os.path.isdir(root):
        raise FileNotFoundError(f"目标索引路径不存在或不可访问: {root}")

    cfg = switchboard.load()
    exclusions = cfg.get("scope", {}).get("custom_exclusions", [])
    started = time.perf_counter()

    # Fast path 1: Direct NTFS $MFT parse when running elevated
    if os.name == "nt" and is_user_admin():
        try:
            if progress_cb:
                progress_cb(15, 100, f"正在通过内置 $MFT 内核直读引擎建立 {drv} 全盘索引...")
            mft_res = scan_drive_mft_direct(drv, excluded_paths=exclusions)
            if progress_cb:
                progress_cb(85, 100, f"正在写入 {drv} 本地秒搜索引...")
            meta = index.replace_drive_index(
                drv,
                mft_res.get("index_entries", []),
                source="ntfs_mft",
                elapsed_ms=float(mft_res["stats"].get("elapsed_ms", 0.0)),
            )
            return meta
        except Exception:
            pass

    # Fallback: Multi-entry Win32 FindFirstFileExW breadth/depth indexing (non-admin safe)
    excluded_norms = tuple(
        os.path.abspath(os.path.expandvars(p)).rstrip("\\/").lower()
        for p in exclusions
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

    entries: list[tuple[str, str, str, int, int, float, str]] = []
    skip_sys = {"$recycle.bin", "system volume information", "$windows.~bt", "winsxs"}
    low_priority_roots = {"windows", "program files", "program files (x86)", "programdata", "recovery", "perflogs"}
    deadline = time.monotonic() + max(0.5, float(time_budget_sec))
    queue: deque[tuple[str, int]] = deque([(root, 0)])
    dir_stats_to_save: list[tuple[str, float, int, int, dict[str, int]]] = []

    if progress_cb:
        progress_cb(10, 100, f"正在使用内置 Win32 引擎为 {drv} 建立本地文件索引（优先用户目录）...")

    while queue and len(entries) < max_entries and time.monotonic() < deadline:
        if cancel_event is not None and cancel_event.is_set():
            break
        cur, depth = queue.popleft()
        try:
            children = _iter_win32_entries(cur)
        except OSError:
            continue

        cur_cat_totals: dict[str, int] = defaultdict(int)
        cur_file_cnt = 0
        cur_bytes = 0
        sub_dirs_high: list[tuple[str, int]] = []
        sub_dirs_low: list[tuple[str, int]] = []
        for name, is_dir, is_rep, size_b, mtime in children:
            if len(entries) >= max_entries:
                break
            if is_rep:
                continue
            full = os.path.join(cur, name)
            if is_dir:
                nl = name.lower()
                if nl in skip_sys or _is_excluded(full):
                    continue
                entries.append((full, name, cur, 1, 0, float(mtime), "other_used"))
                if depth < 8:
                    if depth == 0 and nl in low_priority_roots:
                        sub_dirs_low.append((full, depth + 1))
                    else:
                        sub_dirs_high.append((full, depth + 1))
            else:
                if _is_excluded(full):
                    continue
                cat = classify_file_category(full, name)
                cur_cat_totals[cat] += size_b
                cur_file_cnt += 1
                cur_bytes += size_b
                entries.append((full, name, cur, 0, int(size_b), float(mtime), cat))

        if depth == 0 and (sub_dirs_high or sub_dirs_low):
            # Prioritise Users and user data directories ahead of Windows/Program Files
            sub_dirs_high.sort(key=lambda x: (0 if os.path.basename(x[0]).lower() == "users" else 1, x[0].lower()))
            for sd in sub_dirs_high:
                queue.append(sd)
            for sd in sub_dirs_low:
                queue.append(sd)
        else:
            for sd in sub_dirs_high:
                queue.append(sd)

        if depth <= 2 and cur_bytes > 0:
            try:
                dir_mt = float(os.stat(cur).st_mtime)
            except OSError:
                dir_mt = 0.0
            dir_stats_to_save.append((cur, dir_mt, cur_bytes, cur_file_cnt, dict(cur_cat_totals)))

        if progress_cb and len(entries) % 10_000 < 50:
            pct = min(88, 10 + int(len(entries) / max(1, max_entries) * 78))
            progress_cb(pct, 100, f"已索引 {drv} {len(entries):,} 项...")

    if dir_stats_to_save:
        index.save_dir_cache_batch(drv, dir_stats_to_save)

    elapsed_ms = (time.perf_counter() - started) * 1000.0
    if progress_cb:
        progress_cb(95, 100, f"正在保存 {drv} 索引数据库...")
    return index.replace_drive_index(drv, entries, source="win32_native", elapsed_ms=elapsed_ms)
