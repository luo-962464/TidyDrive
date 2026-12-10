"""Thread-safe scan job progress registry with single-flight scope cancellation."""

from __future__ import annotations

import threading
import time
from dataclasses import dataclass, field
from typing import Any


@dataclass
class ScanJob:
    job_id: str
    scope: str
    detail: str = ""
    stage: str = "准备扫描..."
    completed: int = 0
    total: int = 0
    nodes_visited: int = 0
    percent: float | None = None
    cached: bool = False
    done: bool = False
    cancelled: bool = False
    error: str | None = None
    started_at: float = field(default_factory=time.monotonic)
    finished_at: float | None = None
    cancel_event: threading.Event = field(default_factory=threading.Event)

    def to_dict(self) -> dict[str, Any]:
        end = self.finished_at if self.finished_at is not None else time.monotonic()
        elapsed_ms = round(max(0.0, (end - self.started_at) * 1000), 1)
        return {
            "job_id": self.job_id,
            "scope": self.scope,
            "stage": self.stage,
            "detail": self.detail,
            "completed": self.completed,
            "total": self.total,
            "nodes_visited": self.nodes_visited,
            "percent": self.percent,
            "cached": self.cached,
            "done": self.done,
            "cancelled": self.cancelled,
            "error": self.error,
            "elapsed_ms": elapsed_ms,
        }


class JobTracker:
    """Tracks live in-flight scan jobs and cancels superseded jobs in the same scope."""

    def __init__(self, max_keep_sec: float = 120.0) -> None:
        self._lock = threading.Lock()
        self._jobs: dict[str, ScanJob] = {}
        self._max_keep_sec = max_keep_sec

    def _prune_locked(self, now: float) -> None:
        stale = [
            jid
            for jid, j in self._jobs.items()
            if j.done and j.finished_at is not None and (now - j.finished_at) > self._max_keep_sec
        ]
        for jid in stale:
            self._jobs.pop(jid, None)

    def start(self, job_id: str | None, scope: str, detail: str = "") -> ScanJob | None:
        if not job_id:
            return None
        now = time.monotonic()
        with self._lock:
            self._prune_locked(now)
            # Cancel any previous active job in the same UI scope so drive switches don't pile up I/O.
            for prev in self._jobs.values():
                if prev.scope == scope and not prev.done and prev.job_id != job_id:
                    prev.cancelled = True
                    prev.stage = "已切换任务，正在中止..."
                    prev.cancel_event.set()
            job = ScanJob(job_id=job_id, scope=scope, detail=detail, started_at=now)
            self._jobs[job_id] = job
            return job

    def update(
        self,
        job: ScanJob | None,
        *,
        stage: str | None = None,
        detail: str | None = None,
        completed: int | None = None,
        total: int | None = None,
        nodes_visited: int | None = None,
        percent: float | None = None,
    ) -> None:
        if job is None:
            return
        with self._lock:
            if stage is not None:
                job.stage = stage
            if detail is not None:
                job.detail = detail
            if completed is not None:
                job.completed = completed
            if total is not None:
                job.total = total
            if nodes_visited is not None:
                job.nodes_visited = nodes_visited
            if percent is not None:
                job.percent = max(0.0, min(100.0, round(percent, 1)))
            elif job.total > 0:
                job.percent = max(0.0, min(100.0, round((job.completed / job.total) * 100.0, 1)))

    def finish(
        self,
        job: ScanJob | None,
        *,
        cached: bool = False,
        error: str | None = None,
        stage: str | None = None,
    ) -> None:
        if job is None:
            return
        with self._lock:
            job.cached = cached
            job.error = error
            if job.cancel_event.is_set():
                job.cancelled = True
                job.stage = stage or "已取消"
            elif error:
                job.stage = stage or "扫描出错"
            else:
                job.percent = 100.0
                if stage is not None:
                    job.stage = stage
                else:
                    job.stage = "已从缓存秒开" if cached else "完成"
            job.done = True
            job.finished_at = time.monotonic()

    def cancel(self, *, job_id: str | None = None, scope: str | None = None) -> list[str]:
        cancelled_ids: list[str] = []
        with self._lock:
            for j in self._jobs.values():
                if j.done:
                    continue
                if (job_id and j.job_id == job_id) or (scope and j.scope == scope):
                    j.cancelled = True
                    j.stage = "正在取消..."
                    j.cancel_event.set()
                    cancelled_ids.append(j.job_id)
        return cancelled_ids

    def get(self, job_id: str) -> dict[str, Any] | None:
        with self._lock:
            job = self._jobs.get(job_id)
            return job.to_dict() if job else None
