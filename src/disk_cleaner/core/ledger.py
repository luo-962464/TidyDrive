"""SQLite audit ledger, scan snapshot history, and single-use plan store."""

from __future__ import annotations

import json
import sqlite3
import threading
import time
import uuid
from contextlib import contextmanager
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Iterator

from .switchboard import default_data_dir


def _utc_iso() -> str:
    return datetime.now(timezone.utc).astimezone().isoformat(timespec="seconds")


class Ledger:
    """Thread-safe SQLite store for snapshots, plans, audit logs, and migrations."""

    def __init__(self, db_path: Path | None = None) -> None:
        self.db_path = db_path or (default_data_dir() / "ledger.db")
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
                CREATE TABLE IF NOT EXISTS scan_snapshots (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    created_at TEXT NOT NULL,
                    drive TEXT NOT NULL,
                    free_bytes INTEGER NOT NULL,
                    used_bytes INTEGER NOT NULL,
                    hotspots_json TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS cleanup_plans (
                    plan_id TEXT PRIMARY KEY,
                    created_at TEXT NOT NULL,
                    expires_at REAL NOT NULL,
                    source TEXT NOT NULL,
                    items_json TEXT NOT NULL,
                    status TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS operation_logs (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    created_at TEXT NOT NULL,
                    action TEXT NOT NULL,
                    target_path TEXT NOT NULL,
                    bytes_affected INTEGER NOT NULL,
                    risk_level TEXT NOT NULL,
                    status TEXT NOT NULL,
                    detail TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS migration_records (
                    migration_id TEXT PRIMARY KEY,
                    created_at TEXT NOT NULL,
                    source_path TEXT NOT NULL,
                    target_path TEXT NOT NULL,
                    backup_path TEXT NOT NULL,
                    bytes_copied INTEGER NOT NULL,
                    status TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS ui_snapshots (
                    cache_key TEXT PRIMARY KEY,
                    updated_at REAL NOT NULL,
                    updated_iso TEXT NOT NULL,
                    payload_json TEXT NOT NULL
                );
                """
            )

    def save_snapshot(
        self,
        drive: str,
        free_bytes: int,
        used_bytes: int,
        hotspots: dict[str, int],
    ) -> None:
        with self._connect() as conn:
            conn.execute(
                """
                INSERT INTO scan_snapshots (created_at, drive, free_bytes, used_bytes, hotspots_json)
                VALUES (?, ?, ?, ?, ?)
                """,
                (_utc_iso(), drive.upper(), int(free_bytes), int(used_bytes), json.dumps(hotspots, ensure_ascii=False)),
            )

    def get_previous_snapshot(self, drive: str) -> dict[str, Any] | None:
        with self._connect() as conn:
            row = conn.execute(
                """
                SELECT created_at, drive, free_bytes, used_bytes, hotspots_json
                FROM scan_snapshots
                WHERE drive = ?
                ORDER BY id DESC
                LIMIT 1
                """,
                (drive.upper(),),
            ).fetchone()
        if not row:
            return None
        return {
            "created_at": row["created_at"],
            "drive": row["drive"],
            "free_bytes": row["free_bytes"],
            "used_bytes": row["used_bytes"],
            "hotspots": json.loads(row["hotspots_json"]),
        }

    def list_snapshots(self, drive: str = "C:", limit: int = 30) -> list[dict[str, Any]]:
        with self._connect() as conn:
            rows = conn.execute(
                """
                SELECT id, created_at, drive, free_bytes, used_bytes, hotspots_json
                FROM scan_snapshots
                WHERE drive = ?
                ORDER BY id DESC
                LIMIT ?
                """,
                (drive.upper(), int(limit)),
            ).fetchall()
        out: list[dict[str, Any]] = []
        for row in rows:
            out.append(
                {
                    "id": int(row["id"]),
                    "created_at": row["created_at"],
                    "drive": row["drive"],
                    "free_bytes": int(row["free_bytes"]),
                    "used_bytes": int(row["used_bytes"]),
                    "hotspots": json.loads(row["hotspots_json"]),
                }
            )
        return out

    def compact_snapshots(
        self,
        drive: str = "C:",
        *,
        keep_recent: int = 2,
        max_keep: int = 14,
    ) -> dict[str, Any]:
        """Smartly deduplicate snapshots: keep `keep_recent` latest + 1 per day, capped at `max_keep`."""
        drv = drive.strip().rstrip("\\/").upper()
        with self._connect() as conn:
            rows = conn.execute(
                """
                SELECT id, created_at
                FROM scan_snapshots
                WHERE drive = ?
                ORDER BY id DESC
                """,
                (drv,),
            ).fetchall()
            before = len(rows)
            keep_ids: list[int] = []
            seen_days: set[str] = set()
            for idx, row in enumerate(rows):
                rid = int(row["id"])
                day_key = str(row["created_at"])[:10]
                if idx < keep_recent:
                    keep_ids.append(rid)
                    seen_days.add(day_key)
                    continue
                if day_key not in seen_days and len(keep_ids) < max_keep:
                    keep_ids.append(rid)
                    seen_days.add(day_key)

            drop_ids = [int(r["id"]) for r in rows if int(r["id"]) not in set(keep_ids)]
            if drop_ids:
                placeholders = ",".join("?" for _ in drop_ids)
                conn.execute(f"DELETE FROM scan_snapshots WHERE id IN ({placeholders})", drop_ids)
        return {"drive": drv, "before": before, "after": len(keep_ids), "removed": len(drop_ids)}

    def clear_snapshots(
        self,
        drive: str = "C:",
        *,
        keep_latest: int = 1,
    ) -> dict[str, Any]:
        """Delete old snapshots for `drive`, optionally preserving the latest `keep_latest` frames."""
        drv = drive.strip().rstrip("\\/").upper()
        keep_n = max(0, int(keep_latest))
        with self._connect() as conn:
            rows = conn.execute(
                "SELECT id FROM scan_snapshots WHERE drive = ? ORDER BY id DESC",
                (drv,),
            ).fetchall()
            before = len(rows)
            keep_ids = {int(r["id"]) for r in rows[:keep_n]}
            drop_ids = [int(r["id"]) for r in rows if int(r["id"]) not in keep_ids]
            if drop_ids:
                placeholders = ",".join("?" for _ in drop_ids)
                conn.execute(f"DELETE FROM scan_snapshots WHERE id IN ({placeholders})", drop_ids)
        return {"drive": drv, "before": before, "after": before - len(drop_ids), "removed": len(drop_ids)}

    def create_plan(
        self,
        items: list[dict[str, Any]],
        *,
        source: str = "local",
        ttl_sec: int = 900,
    ) -> dict[str, Any]:
        plan_id = f"plan_{uuid.uuid4().hex[:12]}"
        created_at = _utc_iso()
        expires_at = time.time() + ttl_sec
        with self._connect() as conn:
            conn.execute(
                """
                INSERT INTO cleanup_plans (plan_id, created_at, expires_at, source, items_json, status)
                VALUES (?, ?, ?, ?, ?, 'pending')
                """,
                (plan_id, created_at, expires_at, source, json.dumps(items, ensure_ascii=False)),
            )
        return {
            "plan_id": plan_id,
            "created_at": created_at,
            "expires_at": expires_at,
            "source": source,
            "status": "pending",
            "items": items,
        }

    def get_plan(self, plan_id: str) -> dict[str, Any] | None:
        with self._connect() as conn:
            row = conn.execute(
                "SELECT * FROM cleanup_plans WHERE plan_id = ?",
                (plan_id,),
            ).fetchone()
        if not row:
            return None
        status = row["status"]
        if status == "pending" and time.time() > row["expires_at"]:
            status = "expired"
        return {
            "plan_id": row["plan_id"],
            "created_at": row["created_at"],
            "expires_at": row["expires_at"],
            "source": row["source"],
            "status": status,
            "items": json.loads(row["items_json"]),
        }

    def mark_plan_status(self, plan_id: str, status: str) -> None:
        with self._connect() as conn:
            conn.execute(
                "UPDATE cleanup_plans SET status = ? WHERE plan_id = ?",
                (status, plan_id),
            )

    def record_operation(
        self,
        *,
        action: str,
        target_path: str,
        bytes_affected: int,
        risk_level: str,
        status: str,
        detail: str = "",
    ) -> None:
        with self._connect() as conn:
            conn.execute(
                """
                INSERT INTO operation_logs
                    (created_at, action, target_path, bytes_affected, risk_level, status, detail)
                VALUES (?, ?, ?, ?, ?, ?, ?)
                """,
                (_utc_iso(), action, target_path, int(bytes_affected), risk_level, status, detail),
            )

    def get_history(self, limit: int = 50) -> list[dict[str, Any]]:
        with self._connect() as conn:
            rows = conn.execute(
                """
                SELECT id, created_at, action, target_path, bytes_affected, risk_level, status, detail
                FROM operation_logs
                ORDER BY id DESC
                LIMIT ?
                """,
                (int(limit),),
            ).fetchall()
        return [dict(r) for r in rows]

    def save_migration(
        self,
        migration_id: str,
        source_path: str,
        target_path: str,
        backup_path: str,
        bytes_copied: int,
        status: str,
    ) -> None:
        with self._connect() as conn:
            conn.execute(
                """
                INSERT OR REPLACE INTO migration_records
                    (migration_id, created_at, source_path, target_path, backup_path, bytes_copied, status)
                VALUES (?, ?, ?, ?, ?, ?, ?)
                """,
                (migration_id, _utc_iso(), source_path, target_path, backup_path, int(bytes_copied), status),
            )

    def get_migrations(self, limit: int = 20) -> list[dict[str, Any]]:
        with self._connect() as conn:
            rows = conn.execute(
                "SELECT * FROM migration_records ORDER BY created_at DESC LIMIT ?",
                (int(limit),),
            ).fetchall()
        return [dict(r) for r in rows]

    def get_migration(self, migration_id: str) -> dict[str, Any] | None:
        with self._connect() as conn:
            row = conn.execute(
                "SELECT * FROM migration_records WHERE migration_id = ?",
                (migration_id,),
            ).fetchone()
        return dict(row) if row else None

    def save_ui_snapshot(self, cache_key: str, payload: dict[str, Any]) -> None:
        """Persist a JSON-serializable UI response snapshot for instant cold-start rendering."""
        now_ts = time.time()
        now_iso = _utc_iso()
        raw = json.dumps(payload, ensure_ascii=False)
        with self._connect() as conn:
            conn.execute(
                """
                INSERT OR REPLACE INTO ui_snapshots (cache_key, updated_at, updated_iso, payload_json)
                VALUES (?, ?, ?, ?)
                """,
                (cache_key, now_ts, now_iso, raw),
            )

    def get_ui_snapshot(
        self,
        cache_key: str,
        *,
        max_age_sec: float | None = None,
    ) -> dict[str, Any] | None:
        """Load a previously persisted UI snapshot if present and within optional max_age_sec."""
        with self._connect() as conn:
            row = conn.execute(
                "SELECT updated_at, updated_iso, payload_json FROM ui_snapshots WHERE cache_key = ?",
                (cache_key,),
            ).fetchone()
        if not row:
            return None
        updated_at = float(row["updated_at"])
        if max_age_sec is not None and (time.time() - updated_at) > max_age_sec:
            return None
        try:
            payload = json.loads(row["payload_json"])
        except Exception:
            return None
        if not isinstance(payload, dict):
            return None
        return {
            "updated_at": updated_at,
            "updated_iso": str(row["updated_iso"]),
            "payload": payload,
        }

    def invalidate_ui_snapshots(self, prefix: str | None = None) -> None:
        """Clear persisted UI snapshots (all or matching key prefix) after mutations."""
        with self._connect() as conn:
            if prefix:
                conn.execute("DELETE FROM ui_snapshots WHERE cache_key LIKE ?", (f"{prefix}%",))
            else:
                conn.execute("DELETE FROM ui_snapshots")
