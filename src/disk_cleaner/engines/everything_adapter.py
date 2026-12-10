"""Adapter for local Everything HTTP JSON API (e.g. http://127.0.0.1:26401)."""

from __future__ import annotations

import json
import os
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import Any

from .tool_discovery import detect_everything_installation


class EverythingAdapter:
    """Queries Everything's local HTTP server when enabled and reachable."""

    def __init__(self, base_url: str = "http://127.0.0.1:26401", timeout_sec: float = 1.5) -> None:
        self.base_url = base_url.rstrip("/")
        self.timeout_sec = timeout_sec

    def health_check(self) -> dict[str, Any]:
        started = time.perf_counter()
        try:
            data = self._request_json({"search": "", "count": 1})
            elapsed_ms = round((time.perf_counter() - started) * 1000, 1)
            return {
                "available": True,
                "url": self.base_url,
                "total_indexed": int(data.get("totalResults", 0)),
                "latency_ms": elapsed_ms,
            }
        except Exception as exc:
            return {
                "available": False,
                "url": self.base_url,
                "error": str(exc),
            }

    def query(
        self,
        search: str,
        *,
        count: int = 50,
        sort: str = "size",
        ascending: bool = False,
    ) -> list[dict[str, Any]]:
        """Execute an Everything query and return normalized file/folder entries."""
        data = self._request_json(
            {
                "search": search,
                "count": count,
                "sort": sort,
                "ascending": 1 if ascending else 0,
                "path_column": 1,
                "size_column": 1,
                "date_modified_column": 1,
            }
        )
        results: list[dict[str, Any]] = []
        for item in data.get("results", []):
            name = str(item.get("name", ""))
            parent = str(item.get("path", ""))
            full_path = os.path.join(parent, name) if parent else name
            raw_size = item.get("size")
            try:
                size_bytes = int(raw_size) if raw_size not in (None, "") else 0
            except (TypeError, ValueError):
                size_bytes = 0
            results.append(
                {
                    "type": item.get("type", "file"),
                    "name": name,
                    "parent": parent,
                    "path": full_path,
                    "size_bytes": size_bytes,
                    "date_modified": item.get("date_modified"),
                    "engine": "everything_http",
                }
            )
        return results

    def find_large_files(self, drive: str = "C:", min_size_mb: int = 100, count: int = 40) -> list[dict[str, Any]]:
        drive_clean = drive.rstrip("\\/").upper()
        if not drive_clean.endswith(":"):
            drive_clean += ":"
        expr = f"{drive_clean}\\ file: size:>={int(min_size_mb)}mb"
        return self.query(expr, count=count, sort="size", ascending=False)

    def _request_json(self, params: dict[str, Any]) -> dict[str, Any]:
        query_params = {**params, "json": 1}
        url = f"{self.base_url}/?{urllib.parse.urlencode(query_params)}"
        req = urllib.request.Request(url, headers={"Accept": "application/json"})
        with urllib.request.urlopen(req, timeout=self.timeout_sec) as resp:
            body = resp.read().decode("utf-8", errors="replace")
            return json.loads(body)
