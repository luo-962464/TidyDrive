"""Read-only JSON adapter for local czkawka_cli.exe."""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
from pathlib import Path
from typing import Any

from .tool_discovery import detect_czkawka_installation
from .win32_fast_scanner import is_migration_artifact_path


class CzkawkaAdapter:
    """Runs czkawka_cli.exe strictly in dry-run JSON output mode."""

    def __init__(
        self,
        exe_path: str | Path = "",
        timeout_sec: int = 60,
    ) -> None:
        raw = str(exe_path or "").strip()
        if not raw:
            raw = detect_czkawka_installation() or ""
        self.exe_path = Path(raw) if raw else Path("")
        self.timeout_sec = timeout_sec

    def health_check(self) -> dict[str, Any]:
        exists = bool(str(self.exe_path).strip()) and self.exe_path.is_file()
        return {
            "available": exists,
            "exe_path": str(self.exe_path) if str(self.exe_path).strip() else "",
        }

    def scan_big_files(
        self,
        directories: list[str],
        *,
        limit: int = 40,
        excluded_dirs: list[str] | None = None,
    ) -> list[dict[str, Any]]:
        args = ["big"]
        for d in directories:
            args.extend(["-d", d])
        args.extend(["-n", str(int(limit))])
        for ex in (excluded_dirs or []):
            args.extend(["-e", ex])
        raw = self._run_json_command(args)
        return _normalize_big_files(raw)

    def scan_duplicates(
        self,
        directories: list[str],
        *,
        reference_dirs: list[str] | None = None,
        min_size_mb: int = 10,
        excluded_dirs: list[str] | None = None,
        protected_ref_dirs: list[str] | None = None,
    ) -> list[dict[str, Any]]:
        min_bytes = max(1, int(min_size_mb)) * 1024 * 1024
        args = ["dup"]
        for d in directories:
            args.extend(["-d", d])
        args.extend(["-m", str(min_bytes), "-s", "HASH", "-t", "BLAKE3"])
        for ref in (reference_dirs or []):
            args.extend(["-r", ref])
        for ex in (excluded_dirs or []):
            args.extend(["-e", ex])
        raw = self._run_json_command(args)
        return _normalize_duplicates(
            raw,
            reference_dirs=reference_dirs or [],
            protected_ref_dirs=protected_ref_dirs or [],
            excluded_dirs=excluded_dirs or [],
        )

    def _run_json_command(self, subargs: list[str]) -> Any:
        if not self.exe_path.is_file():
            raise FileNotFoundError(f"czkawka_cli.exe not found: {self.exe_path}")

        with tempfile.TemporaryDirectory(prefix="dc_czkawka_") as tmpdir:
            out_json = Path(tmpdir) / "result.json"
            cmd = [
                str(self.exe_path),
                *subargs,
                "-C",
                str(out_json),
                "-N",
                "-M",
                "-W",
                "-Q",
            ]
            creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=self.timeout_sec,
                creationflags=creationflags,
            )
            if proc.returncode != 0 and not out_json.exists():
                raise RuntimeError(
                    f"czkawka_cli failed (code={proc.returncode}): {proc.stderr.strip() or proc.stdout.strip()}"
                )
            if not out_json.exists():
                return []
            content = out_json.read_text(encoding="utf-8", errors="replace").strip()
            return json.loads(content) if content else []


def _safe_int(val: Any, default: int = 0) -> int:
    try:
        return int(val) if val not in (None, "") else default
    except (TypeError, ValueError):
        return default


def _normalize_big_files(raw: Any) -> list[dict[str, Any]]:
    items: list[dict[str, Any]] = []
    if isinstance(raw, list):
        for entry in raw:
            if isinstance(entry, dict) and entry.get("path"):
                items.append(
                    {
                        "path": str(entry["path"]),
                        "size_bytes": _safe_int(entry.get("size"), 0),
                        "modified": entry.get("modified_date"),
                        "engine": "czkawka_cli",
                    }
                )
    elif isinstance(raw, dict):
        for _size_key, entries in raw.items():
            if isinstance(entries, list):
                for entry in entries:
                    if isinstance(entry, dict) and entry.get("path"):
                        items.append(
                            {
                                "path": str(entry["path"]),
                                "size_bytes": _safe_int(entry.get("size"), 0),
                                "modified": entry.get("modified_date"),
                                "engine": "czkawka_cli",
                            }
                        )
    items.sort(key=lambda x: x["size_bytes"], reverse=True)
    return items


def _normalize_duplicates(
    raw: Any,
    reference_dirs: list[str],
    *,
    protected_ref_dirs: list[str] | None = None,
    excluded_dirs: list[str] | None = None,
) -> list[dict[str, Any]]:
    ref_prefixes = tuple(
        sorted(
            {os.path.abspath(r).rstrip("\\/").lower() for r in reference_dirs}
            | {os.path.abspath(r).rstrip("\\/").lower() for r in (protected_ref_dirs or []) if str(r).strip()}
        )
    )
    ex_prefixes = tuple(os.path.abspath(r).rstrip("\\/").lower() for r in (excluded_dirs or []) if str(r).strip())
    groups: list[dict[str, Any]] = []

    def _matches_prefix(norm_p: str, prefixes: tuple[str, ...]) -> bool:
        for p in prefixes:
            if norm_p == p or norm_p.startswith(p + os.sep) or norm_p.startswith(p + "\\") or norm_p.startswith(p + "/"):
                return True
        return False

    def _consume_group(entries: list[Any], group_hash: str = "") -> None:
        files: list[dict[str, Any]] = []
        seen_norms: set[str] = set()
        for entry in entries:
            if not isinstance(entry, dict) or not entry.get("path"):
                continue
            path_str = str(entry["path"])
            if is_migration_artifact_path(path_str):
                continue
            norm = os.path.abspath(path_str).lower()
            if _matches_prefix(norm, ex_prefixes):
                continue
            if norm in seen_norms:
                continue
            seen_norms.add(norm)
            is_ref = _matches_prefix(norm, ref_prefixes)
            files.append(
                {
                    "path": path_str,
                    "size_bytes": _safe_int(entry.get("size"), 0),
                    "is_reference": is_ref,
                }
            )
        if len(files) < 2:
            return
        non_ref_count = sum(1 for f in files if not f["is_reference"])
        if non_ref_count <= 0 or (ref_prefixes and all(f["is_reference"] for f in files)):
            return
        files.sort(key=lambda f: (not f["is_reference"], f["path"].lower()))
        size_each = files[0]["size_bytes"]
        reclaimable_copies = min(len(files) - 1, non_ref_count)
        raw_hash = str(entries[0].get("hash", "")) if entries and isinstance(entries[0], dict) else ""
        groups.append(
            {
                "hash": raw_hash or group_hash,
                "size_bytes": size_each,
                "reclaimable_bytes": size_each * reclaimable_copies,
                "files": files,
                "engine": "czkawka_cli",
            }
        )

    if isinstance(raw, dict):
        for key, value in raw.items():
            if isinstance(value, list):
                if value and isinstance(value[0], list):
                    for sub in value:
                        _consume_group(sub, str(key))
                elif value and isinstance(value[0], dict) and isinstance(value[0].get("files"), list):
                    for sub in value:
                        if isinstance(sub, dict) and isinstance(sub.get("files"), list):
                            _consume_group(sub["files"], str(sub.get("hash") or key))
                else:
                    _consume_group(value, str(key))
    elif isinstance(raw, list):
        for item in raw:
            if isinstance(item, list):
                _consume_group(item)
            elif isinstance(item, dict) and isinstance(item.get("files"), list):
                _consume_group(item["files"], str(item.get("hash", "")))

    groups.sort(key=lambda g: g["reclaimable_bytes"], reverse=True)
    return groups
