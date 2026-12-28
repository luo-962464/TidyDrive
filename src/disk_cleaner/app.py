"""Standalone local HTTP server and Edge/Chrome --app desktop window launcher."""

from __future__ import annotations

import ctypes
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import urllib.request
import webbrowser
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any
from urllib.parse import urlparse

from .core.switchboard import ModuleDisabledError, default_project_root, is_running_from_archive_temp
from .service import DiskCleanerService


class _ReusableHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = os.name != "nt"
    daemon_threads = True


def _find_free_port(preferred: int = 18765) -> int:
    if preferred > 0:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            if os.name == "nt" and hasattr(socket, "SO_EXCLUSIVEADDRUSE"):
                s.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
            try:
                s.bind(("127.0.0.1", preferred))
                return preferred
            except OSError:
                pass
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _find_app_browser_exe() -> str | None:
    local_app = os.environ.get("LOCALAPPDATA", "")
    pf86 = os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")
    pf = os.environ.get("ProgramFiles", r"C:\Program Files")
    candidates = [
        os.path.join(pf86, "Microsoft", "Edge", "Application", "msedge.exe"),
        os.path.join(pf, "Microsoft", "Edge", "Application", "msedge.exe"),
        os.path.join(local_app, "Microsoft", "Edge", "Application", "msedge.exe") if local_app else "",
        os.path.join(pf, "Google", "Chrome", "Application", "chrome.exe"),
        os.path.join(pf86, "Google", "Chrome", "Application", "chrome.exe"),
        os.path.join(local_app, "Google", "Chrome", "Application", "chrome.exe") if local_app else "",
    ]
    for c in candidates:
        if c and os.path.isfile(c):
            return c
    if os.name == "nt":
        try:
            import winreg

            for root_hive in (winreg.HKEY_LOCAL_MACHINE, winreg.HKEY_CURRENT_USER):
                for exe_name in ("msedge.exe", "chrome.exe"):
                    try:
                        with winreg.OpenKey(
                            root_hive,
                            rf"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe_name}",
                        ) as k:
                            val, _ = winreg.QueryValueEx(k, None)
                            if val and os.path.isfile(str(val).strip('"')):
                                return str(val).strip('"')
                    except OSError:
                        continue
        except Exception:
            pass
    return shutil.which("msedge") or shutil.which("chrome")


def _app_browser_profile_dir() -> Path:
    """Keep Edge/Chrome runtime profile outside the app folder so folder deletion is never locked."""
    return Path(tempfile.gettempdir()) / "TidyDriveAppProfile"


def _probe_running_server(port: int) -> bool:
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/ping", timeout=0.6) as resp:
            return int(resp.status) == 200
    except Exception:
        return False


def _show_startup_message(title: str, text: str, *, error: bool = True) -> None:
    if os.name == "nt":
        try:
            flags = 0x10 if error else 0x40
            ctypes.windll.user32.MessageBoxW(None, text, title, flags)
            return
        except Exception:
            pass
    if sys.stderr is not None:
        print(f"[{title}] {text}", file=sys.stderr)


def _open_browser_window(url: str, *, app_window: bool) -> subprocess.Popen[Any] | None:
    browser_exe = _find_app_browser_exe() if app_window else None
    if browser_exe:
        profile_dir = _app_browser_profile_dir()
        profile_dir.mkdir(parents=True, exist_ok=True)
        return subprocess.Popen(
            [
                browser_exe,
                f"--app={url}",
                f"--user-data-dir={profile_dir}",
                "--window-size=1220,820",
                "--no-first-run",
                "--no-default-browser-check",
                "--new-window",
            ]
        )
    webbrowser.open(url)
    return None


def make_handler(
    service: DiskCleanerService,
    shutdown_event: threading.Event,
    heartbeat_state: dict[str, float] | None = None,
):
    ui_dir = Path(__file__).resolve().parent / "ui"
    ui_html = (ui_dir / "index.html").read_bytes()
    ico_path = ui_dir / "app_icon.ico"
    png_path = ui_dir / "app_icon.png"
    app_ico = ico_path.read_bytes() if ico_path.is_file() else b""
    app_png = png_path.read_bytes() if png_path.is_file() else b""

    class CleanerHttpHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *args: Any) -> None:
            return

        def _touch_heartbeat(self) -> None:
            if heartbeat_state is not None:
                heartbeat_state["last_seen"] = time.monotonic()
                heartbeat_state["ever_connected"] = 1.0

        def _send_json(self, status: int, payload: Any) -> None:
            body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
            try:
                self.send_response(status)
                self.send_header("Content-Type", "application/json; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)
            except (BrokenPipeError, ConnectionAbortedError, ConnectionResetError, OSError):
                return

        def _read_json(self) -> dict[str, Any]:
            raw_len = self.headers.get("Content-Length", "0")
            try:
                length = int(raw_len)
            except ValueError as exc:
                raise ValueError("Invalid Content-Length") from exc
            if length <= 0:
                return {}
            if length > 16 * 1024 * 1024:
                raise ValueError("Request body too large")
            raw = self.rfile.read(length).decode("utf-8", errors="replace")
            if not raw.strip():
                return {}
            parsed = json.loads(raw)
            return parsed if isinstance(parsed, dict) else {}

        def do_GET(self) -> None:
            path = urlparse(self.path).path
            self._touch_heartbeat()
            try:
                if path in ("/", "/index.html"):
                    try:
                        self.send_response(HTTPStatus.OK)
                        self.send_header("Content-Type", "text/html; charset=utf-8")
                        self.send_header("Content-Length", str(len(ui_html)))
                        self.end_headers()
                        self.wfile.write(ui_html)
                    except (BrokenPipeError, ConnectionAbortedError, ConnectionResetError, OSError):
                        pass
                    return
                if path == "/favicon.ico":
                    if app_ico:
                        self.send_response(HTTPStatus.OK)
                        self.send_header("Content-Type", "image/x-icon")
                        self.send_header("Content-Length", str(len(app_ico)))
                        self.send_header("Cache-Control", "public, max-age=86400")
                        self.end_headers()
                        self.wfile.write(app_ico)
                    else:
                        self.send_response(HTTPStatus.NO_CONTENT)
                        self.send_header("Content-Length", "0")
                        self.end_headers()
                    return
                if path == "/app-icon.png":
                    if app_png:
                        self.send_response(HTTPStatus.OK)
                        self.send_header("Content-Type", "image/png")
                        self.send_header("Content-Length", str(len(app_png)))
                        self.send_header("Cache-Control", "public, max-age=86400")
                        self.end_headers()
                        self.wfile.write(app_png)
                    else:
                        self._send_json(HTTPStatus.NOT_FOUND, {"error": "Icon not found"})
                    return
                if path == "/api/ping":
                    self._send_json(HTTPStatus.OK, {"ok": True})
                    return
                if path == "/api/bootstrap":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    drv = qs.get("drive", ["C:"])[0]
                    prewarm = qs.get("prewarm", ["1"])[0].lower() not in ("0", "false", "no")
                    payload = service.get_bootstrap_payload(drive=drv, caller="local")
                    if prewarm:
                        service.start_background_prewarm(primary_drive=drv)
                    self._send_json(HTTPStatus.OK, payload)
                    return
                if path == "/api/settings":
                    self._send_json(HTTPStatus.OK, service.get_settings())
                    return
                if path == "/api/overview":
                    self._send_json(HTTPStatus.OK, service.get_drives_overview(caller="local"))
                    return
                if path == "/api/storage-breakdown":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    drv = qs.get("drive", ["C:"])[0]
                    refresh = qs.get("refresh", ["0"])[0].lower() in ("1", "true", "yes")
                    allow_snapshot = qs.get("allow_snapshot", ["0"])[0].lower() in ("1", "true", "yes")
                    job_id = qs.get("job_id", [None])[0]
                    self._send_json(
                        HTTPStatus.OK,
                        service.get_storage_breakdown(
                            drv,
                            caller="local",
                            force_refresh=refresh,
                            allow_snapshot=allow_snapshot,
                            job_id=job_id,
                        ),
                    )
                    return
                if path == "/api/progress":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    job_id = qs.get("job_id", [""])[0]
                    status_obj = service.jobs.get(job_id) if job_id else None
                    self._send_json(
                        HTTPStatus.OK,
                        status_obj or {"job_id": job_id, "done": False, "unknown": True},
                    )
                    return
                if path == "/api/recycle-bin":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    raw_drvs = qs.get("drives", [""])[0]
                    drv_list = [d.strip() for d in raw_drvs.split(",") if d.strip()] if raw_drvs else None
                    self._send_json(HTTPStatus.OK, service.get_recycle_bin_stats(drv_list))
                    return
                if path == "/api/migrate/candidates":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    refresh = qs.get("refresh", ["0"])[0].lower() in ("1", "true", "yes")
                    self._send_json(HTTPStatus.OK, service.discover_migration_candidates(caller="local", force_refresh=refresh))
                    return
                if path == "/api/migrate/software-audit":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    refresh = qs.get("refresh", ["0"])[0].lower() in ("1", "true", "yes")
                    allow_snapshot = qs.get("allow_snapshot", ["0"])[0].lower() in ("1", "true", "yes")
                    try:
                        min_mb = max(1, int(qs.get("min_mb", ["50"])[0] or 50))
                    except ValueError:
                        min_mb = 50
                    job_id = qs.get("job_id", [""])[0] or None
                    self._send_json(
                        HTTPStatus.OK,
                        service.scan_software_for_migration(
                            caller="local",
                            min_part_mb=min_mb,
                            force_refresh=refresh,
                            allow_snapshot=allow_snapshot,
                            job_id=job_id,
                        ),
                    )
                    return
                if path == "/api/ai/config":
                    self._send_json(HTTPStatus.OK, service.get_ai_config())
                    return
                if path == "/api/tools/catalog":
                    self._send_json(HTTPStatus.OK, service.get_optional_tools_catalog())
                    return
                if path == "/api/timeline":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    drv = qs.get("drive", ["C:"])[0] or "C:"
                    raw_cid = qs.get("compare_id", [""])[0]
                    cid = int(raw_cid) if raw_cid.isdigit() else None
                    self._send_json(HTTPStatus.OK, service.get_space_timeline(drv, compare_snapshot_id=cid, caller="local"))
                    return
                if path == "/api/timeline/thief":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    drv = qs.get("drive", ["C:"])[0] or "C:"
                    raw_cid = qs.get("compare_id", [""])[0]
                    cid = int(raw_cid) if raw_cid.isdigit() else None
                    self._send_json(HTTPStatus.OK, service.diagnose_space_thief(drv, compare_snapshot_id=cid, caller="local"))
                    return
                if path == "/api/cleanup/eod-scan":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    try:
                        age = max(0.0, float(qs.get("age_days", ["7"])[0] or 7))
                    except ValueError:
                        age = 7.0
                    self._send_json(HTTPStatus.OK, service.scan_end_of_day_cleanup(installer_age_days=age, caller="local"))
                    return
                if path == "/api/report/export":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    drv = qs.get("drive", ["C:"])[0] or "C:"
                    self._send_json(HTTPStatus.OK, service.export_diagnostic_report(drive=drv))
                    return
                if path == "/api/migrate/antibloat-plan":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    drv = qs.get("target_drive", [""])[0] or None
                    self._send_json(HTTPStatus.OK, service.get_antibloat_preset_plan(target_drive=drv, caller="local"))
                    return
                if path == "/api/migrate/hot-cold-presets":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    drv = qs.get("target_drive", [""])[0] or None
                    self._send_json(HTTPStatus.OK, service.get_hot_cold_presets(target_drive=drv, caller="local"))
                    return
                if path == "/api/index/freshness":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    drv = qs.get("drive", ["C:"])[0] or "C:"
                    self._send_json(HTTPStatus.OK, service.check_index_freshness(drv))
                    return
                if path == "/api/storage/recommend-drive":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    try:
                        req_gb = max(0.0, float(qs.get("required_gb", ["10"])[0] or 10))
                    except ValueError:
                        req_gb = 10.0
                    purpose = qs.get("purpose", ["general"])[0] or "general"
                    self._send_json(HTTPStatus.OK, service.recommend_storage_drive(required_gb=req_gb, purpose=purpose))
                    return
                if path == "/api/migrate/links-audit":
                    self._send_json(HTTPStatus.OK, service.audit_junction_links(caller="local"))
                    return
                if path == "/api/history":
                    self._send_json(HTTPStatus.OK, service.get_history())
                    return
                if path == "/api/index/status":
                    from urllib.parse import parse_qs

                    qs = parse_qs(urlparse(self.path).query)
                    drv = qs.get("drive", [""])[0] or None
                    self._send_json(HTTPStatus.OK, service.get_index_status(drv))
                    return
                self._send_json(HTTPStatus.NOT_FOUND, {"error": f"Not found: {path}"})
            except ModuleDisabledError as exc:
                self._send_json(HTTPStatus.FORBIDDEN, {"error": str(exc), "module_disabled": True})
            except Exception as exc:
                self._send_json(HTTPStatus.INTERNAL_SERVER_ERROR, {"error": str(exc)})

        def do_POST(self) -> None:
            path = urlparse(self.path).path
            self._touch_heartbeat()
            try:
                body = self._read_json()
                if path == "/api/settings":
                    updated = service.update_settings(body)
                    self._send_json(HTTPStatus.OK, updated)
                    return
                if path == "/api/settings/reset":
                    reset_cfg = service.reset_settings()
                    self._send_json(HTTPStatus.OK, reset_cfg)
                    return
                if path == "/api/engines/test":
                    res = service.test_engine(str(body.get("engine_id", "")), body.get("overrides"))
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/scan/tree":
                    res = service.scan_directory_tree(
                        str(body.get("path", "C:\\")),
                        caller="local",
                        max_depth=int(body.get("max_depth", 3)),
                        top_n=int(body.get("top_n", 20)),
                        min_file_mb=int(body.get("min_file_mb", 50)),
                        force_refresh=bool(body.get("force_refresh", False)),
                        job_id=body.get("job_id"),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/scan/caches":
                    res = service.scan_known_caches(
                        caller="local",
                        modules_filter=body.get("modules_filter"),
                        drive_filters=body.get("drives"),
                        min_age_days=float(body.get("min_age_days", 0) or 0),
                        job_id=body.get("job_id"),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/scan/orphans":
                    res = service.scan_orphan_leftovers(
                        caller="local",
                        min_size_mb=int(body.get("min_size_mb", 20) or 20),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/scan/duplicates":
                    raw_min = body.get("min_size_mb", 10)
                    try:
                        min_mb = max(1, int(float(raw_min if raw_min not in (None, "") else 10)))
                    except (TypeError, ValueError):
                        min_mb = 10
                    res = service.find_duplicates(
                        list(body.get("target_dirs", ["C:\\"])),
                        reference_dirs=body.get("reference_dirs"),
                        min_size_mb=min_mb,
                        caller="local",
                        job_id=body.get("job_id"),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/jobs/cancel":
                    cancelled = service.jobs.cancel(
                        job_id=body.get("job_id"),
                        scope=body.get("scope"),
                    )
                    self._send_json(HTTPStatus.OK, {"cancelled": cancelled})
                    return
                if path == "/api/caches/children":
                    res = service.inspect_cache_children(
                        str(body.get("path", "")),
                        caller="local",
                        top_n=int(body.get("top_n", 25)),
                        min_age_days=float(body.get("min_age_days", 0) or 0),
                        only_installers=bool(body.get("only_installers", False)),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/drive/children":
                    res = service.list_directory_children(
                        str(body.get("path", "")),
                        caller="local",
                        top_n=int(body.get("top_n", 40)),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/open-explorer":
                    res = service.open_in_explorer(
                        str(body.get("path", "")),
                        select_parent=bool(body.get("select_parent", False)),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/recycle-bin/open":
                    self._send_json(HTTPStatus.OK, service.open_recycle_bin())
                    return
                if path == "/api/recycle-bin/empty":
                    res = service.empty_recycle_bin(
                        drive=body.get("drive"),
                        dry_run=bool(body.get("dry_run", False)),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/cleanup/execute":
                    res = service.execute_cleanup_direct(
                        list(body.get("items", [])),
                        dry_run=bool(body.get("dry_run", False)),
                        default_min_age_days=float(body.get("min_age_days", 0) or 0),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/duplicates/cleanup":
                    res = service.execute_duplicate_cleanup(
                        list(body.get("paths", [])),
                        groups=body.get("groups"),
                        dry_run=bool(body.get("dry_run", False)),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/duplicates/hardlink":
                    res = service.merge_duplicates_hardlink(
                        groups=body.get("groups"),
                        dry_run=bool(body.get("dry_run", False)),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/archive/preview":
                    res = service.preview_smart_archive(
                        body.get("target_dir") or None,
                        min_age_days=float(body.get("min_age_days", 0) or 0),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/archive/execute":
                    res = service.execute_smart_archive(
                        body.get("target_dir") or None,
                        categories=body.get("categories"),
                        min_age_days=float(body.get("min_age_days", 0) or 0),
                        dry_run=bool(body.get("dry_run", False)),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/browse-folder":
                    res = service.browse_folder(body.get("initial_dir"))
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/browse-exe":
                    res = service.browse_executable(body.get("initial_dir"))
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/migrate/presets":
                    op = str(body.get("action", "add"))
                    if op == "remove":
                        res = service.remove_migration_preset(str(body.get("preset_id", "")))
                    else:
                        res = service.add_migration_preset(
                            str(body.get("name", "")),
                            str(body.get("path", "")),
                            str(body.get("hint", "")),
                        )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/migrate/inspect":
                    res = service.inspect_migration_candidate(
                        str(body.get("source_path", "")),
                        target_drive=body.get("target_drive"),
                        caller="local",
                        job_id=body.get("job_id"),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/migrate/execute":
                    res = service.execute_migration(
                        str(body.get("source_path", "")),
                        str(body.get("target_path", "")),
                        job_id=body.get("job_id"),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/migrate/rollback":
                    res = service.rollback_migration(str(body.get("migration_id", "")))
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/migrate/cleanup-backup":
                    res = service.cleanup_migration_backup(
                        str(body.get("migration_id", "")),
                        dry_run=bool(body.get("dry_run", False)),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/migrate/env-redirect":
                    res = service.apply_env_redirect(
                        str(body.get("env_var", "")),
                        str(body.get("target_dir", "")),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/migrate/antibloat-apply":
                    res = service.apply_antibloat_preset(
                        target_drive=body.get("target_drive") or None,
                        env_vars=body.get("env_vars"),
                        premount_ids=body.get("premount_ids"),
                        dry_run=bool(body.get("dry_run", False)),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/timeline/snapshot":
                    res = service.capture_space_snapshot(str(body.get("drive", "C:")))
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/timeline/optimize":
                    res = service.optimize_space_snapshots(
                        str(body.get("drive", "C:")),
                        mode=str(body.get("mode", "compact")),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/migrate/links-repair":
                    res = service.repair_junction_link(
                        str(body.get("source_path", "")),
                        str(body.get("target_path", "")),
                        mode=str(body.get("mode", "relink_keep_target")),
                        conflict_policy=str(body.get("conflict_policy", "abort")),
                        dry_run=bool(body.get("dry_run", False)),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/migrate/links-restore":
                    res = service.restore_junction_to_origin(
                        str(body.get("source_path", "")),
                        str(body.get("target_path", "")),
                        migration_id=body.get("migration_id") or None,
                        keep_target_copy=body.get("keep_target_copy") if "keep_target_copy" in body else None,
                        dry_run=bool(body.get("dry_run", False)),
                        job_id=body.get("job_id"),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/ai/profile":
                    act = str(body.get("action", "save"))
                    if act == "delete":
                        res = service.delete_ai_profile(str(body.get("profile_id", "")))
                    elif act == "activate":
                        res = service.set_active_ai_profile(str(body.get("profile_id", "")))
                    elif act == "options":
                        res = service.set_ai_options(dict(body.get("options", {})))
                    else:
                        res = service.save_ai_profile(
                            dict(body.get("profile", {})),
                            activate=bool(body.get("activate", True)),
                        )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/ai/test":
                    res = service.test_ai_profile(dict(body.get("profile", {})))
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/ai/analyze-path":
                    res = service.ai_analyze_path(
                        str(body.get("path", "")),
                        question=body.get("question"),
                        profile_id=body.get("profile_id"),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/ai/ask":
                    res = service.ai_ask(
                        str(body.get("question", "")),
                        profile_id=body.get("profile_id"),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/index/rebuild":
                    res = service.rebuild_drive_index(
                        str(body.get("drive", "C:")),
                        caller="local",
                        job_id=body.get("job_id"),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/index/search":
                    res = service.search_builtin_files(
                        str(body.get("query", "")),
                        drive=body.get("drive") or None,
                        min_size_mb=float(body.get("min_size_mb", 0) or 0),
                        ext=body.get("ext") or None,
                        include_dirs=bool(body.get("include_dirs", True)),
                        limit=int(body.get("limit", 100) or 100),
                        auto_index=bool(body.get("auto_index", True)),
                        caller="local",
                        job_id=body.get("job_id"),
                    )
                    self._send_json(HTTPStatus.OK, res)
                    return
                if path == "/api/app/relaunch-admin":
                    res = service.relaunch_as_admin()
                    self._send_json(HTTPStatus.OK, res)
                    if res.get("launched"):
                        shutdown_event.set()
                    return
                if path == "/api/app/create-shortcut":
                    self._send_json(HTTPStatus.OK, service.create_desktop_shortcut())
                    return
                if path == "/api/shutdown":
                    self._send_json(HTTPStatus.OK, {"closing": True})
                    shutdown_event.set()
                    return
                self._send_json(HTTPStatus.NOT_FOUND, {"error": f"Not found: {path}"})
            except ModuleDisabledError as exc:
                self._send_json(HTTPStatus.FORBIDDEN, {"error": str(exc), "module_disabled": True})
            except Exception as exc:
                self._send_json(HTTPStatus.BAD_REQUEST, {"error": str(exc)})

    return CleanerHttpHandler


def launch_desktop_app(*, port: int | None = None, app_window: bool = True, open_browser: bool = True) -> None:
    """Start local UI server and launch standalone desktop app window (or browser)."""
    boot_log = Path(tempfile.gettempdir()) / "disk_cleaner_boot.log"
    try:
        if open_browser and is_running_from_archive_temp(default_project_root()):
            _show_startup_message(
                "TidyDrive · 请先解压后再运行",
                "检测到您可能正在压缩包预览窗口中直接运行 TidyDrive。\n\n"
                "请先把整个压缩包完整解压到一个普通文件夹（例如桌面或 D:\\TidyDrive），"
                "然后再双击 TidyDrive.exe 启动。",
                error=False,
            )
            return
        service = DiskCleanerService()
        shutdown_event = threading.Event()
        started_at = time.monotonic()
        heartbeat_state: dict[str, float] = {"last_seen": started_at, "ever_connected": 0.0}
        handler = make_handler(service, shutdown_event, heartbeat_state)

        target_port = 18765 if port is None else int(port)
        try:
            server = _ReusableHTTPServer(("127.0.0.1", target_port), handler)
        except OSError:
            if port is None and _probe_running_server(18765):
                if open_browser:
                    _open_browser_window("http://127.0.0.1:18765/", app_window=app_window)
                return
            server = _ReusableHTTPServer(("127.0.0.1", 0), handler)

        chosen_port = int(server.server_address[1])
        url = f"http://127.0.0.1:{chosen_port}/"

        t = threading.Thread(target=server.serve_forever, daemon=True)
        t.start()
        if sys.stdout is not None:
            print(f"TidyDrive running at {url} (Ctrl+C to stop)")

        browser_proc: subprocess.Popen[Any] | None = None
        fallback_opened = False
        if open_browser:
            browser_proc = _open_browser_window(url, app_window=app_window)

        try:
            while not shutdown_event.wait(timeout=0.5):
                if not open_browser:
                    continue
                now = time.monotonic()
                # If dedicated --app window hasn't connected after 10s, retry via system default browser once
                if heartbeat_state["ever_connected"] == 0.0 and not fallback_opened and (now - started_at) > 10.0:
                    fallback_opened = True
                    try:
                        webbrowser.open(url)
                    except Exception:
                        pass
                # Never remain alive forever as an invisible zombie if no browser ever connected
                if heartbeat_state["ever_connected"] == 0.0 and (now - started_at) > 35.0:
                    _show_startup_message(
                        "TidyDrive 未检测到界面打开",
                        f"本地服务已在 {url} 启动，但 35 秒内未收到浏览器界面连接。\n"
                        "如果桌面没有弹出窗口，请手动用浏览器打开上方地址；本次将自动退出后台以防占用文件夹。",
                        error=False,
                    )
                    break
                if browser_proc is not None and browser_proc.poll() is not None:
                    if heartbeat_state["ever_connected"] == 0.0 and (now - started_at) > 15.0:
                        break
                    if heartbeat_state["ever_connected"] > 0.0 and (now - heartbeat_state["last_seen"]) > 4.0:
                        break
                elif heartbeat_state["ever_connected"] > 0.0 and (now - heartbeat_state["last_seen"]) > 150.0:
                    # Browser tab closed even when using default browser fallback or detached Edge process
                    break
        except KeyboardInterrupt:
            pass
        finally:
            server.shutdown()
            server.server_close()
    except Exception as exc:
        detail = traceback.format_exc()
        try:
            boot_log.write_text(detail, encoding="utf-8")
        except Exception:
            pass
        _show_startup_message(
            "TidyDrive 启动失败",
            f"程序启动时遇到异常：{exc}\n\n详细日志已保存至：{boot_log}",
            error=True,
        )
        raise


def main() -> None:
    launch_desktop_app()
