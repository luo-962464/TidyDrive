"""Modular feature switchboard and scope configuration."""

from __future__ import annotations

import copy
import ctypes
import json
import os
import string
import struct
import time
from ctypes import wintypes
from pathlib import Path
from typing import Any

from .atomic_io import file_lock, write_json_atomic
from .secret_store import SecretStore


def detect_fixed_drives() -> list[str]:
    """Detect all fixed drive letters dynamically for any Windows host."""
    if os.name != "nt":
        return ["/"]
    try:
        kernel32 = ctypes.windll.kernel32
        get_drives = kernel32.GetLogicalDrives
        get_drives.restype = wintypes.DWORD
        get_type = kernel32.GetDriveTypeW
        get_type.argtypes = [wintypes.LPCWSTR]
        get_type.restype = wintypes.UINT

        bitmask = int(get_drives())
        drives: list[str] = []
        for idx, letter in enumerate(string.ascii_uppercase):
            if bitmask & (1 << idx):
                root = f"{letter}:\\"
                if int(get_type(root)) == 3:
                    drives.append(f"{letter}:")
        return drives or ["C:"]
    except Exception:
        return ["C:"]


def get_volume_disk_number(drive: str) -> int | None:
    """Return physical disk number (0, 1, ...) via IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS."""
    if os.name != "nt":
        return None
    drv = drive.strip().rstrip("\\/").upper()
    if not drv.endswith(":"):
        drv += ":"
    try:
        kernel32 = ctypes.windll.kernel32
        create_file = kernel32.CreateFileW
        create_file.argtypes = [
            wintypes.LPCWSTR,
            wintypes.DWORD,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            wintypes.DWORD,
            wintypes.HANDLE,
        ]
        create_file.restype = wintypes.HANDLE
        dev_io = kernel32.DeviceIoControl
        dev_io.argtypes = [
            wintypes.HANDLE,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            ctypes.c_void_p,
            wintypes.DWORD,
            ctypes.POINTER(wintypes.DWORD),
            ctypes.c_void_p,
        ]
        dev_io.restype = wintypes.BOOL
        close_handle = kernel32.CloseHandle
        close_handle.argtypes = [wintypes.HANDLE]

        handle = create_file(f"\\\\.\\{drv}", 0, 3, None, 3, 0, None)
        invalid = wintypes.HANDLE(-1).value
        if not handle or handle == invalid:
            return None
        try:
            buf = ctypes.create_string_buffer(256)
            br = wintypes.DWORD(0)
            ok = dev_io(handle, 0x00560000, None, 0, buf, 256, ctypes.byref(br), None)
            if ok and br.value >= 16:
                _cnt, disk_num = struct.unpack_from("<IxxxxI", buf.raw, 0)
                return int(disk_num)
        finally:
            close_handle(handle)
    except Exception:
        return None
    return None


def suggest_preferred_migration_drives(drives: list[str] | None = None) -> list[str]:
    """Prefer non-C drives on separate physical disks first, falling back to non-C drives."""
    all_drives = drives if drives is not None else detect_fixed_drives()
    non_c = [d for d in all_drives if d.upper() != "C:"]
    if not non_c:
        return list(all_drives) or ["C:"]
    c_disk = get_volume_disk_number("C:")
    if c_disk is None:
        return non_c
    separate = [d for d in non_c if get_volume_disk_number(d) not in (None, c_disk)]
    same_disk = [d for d in non_c if d not in separate]
    return separate + same_disk


class ModuleDisabledError(PermissionError):
    """Raised when a feature module or MCP bridge is turned off."""


def default_project_root() -> Path:
    return Path(__file__).resolve().parents[3]


def is_running_from_archive_temp(path: str | Path | None = None) -> bool:
    """Detect whether the app was launched directly inside a zip/rar viewer temp folder."""
    raw = str(path or default_project_root()).lower().replace("/", "\\")
    markers = ("\\rar$", "\\7zo", "\\wz", "\\inetcache\\", "\\appdata\\local\\temp\\temp")
    if any(m in raw for m in markers):
        return True
    if ".zip\\" in raw:
        return True
    return False


def default_data_dir(project_root: Path | None = None) -> Path:
    """Return project-local data/ dir if writable, else fall back to %LOCALAPPDATA%\\TidyDrive\\data."""
    base = (project_root or default_project_root()) / "data"
    try:
        base.mkdir(parents=True, exist_ok=True)
        probe = base / ".td_write_probe"
        probe.write_text("ok", encoding="utf-8")
        probe.unlink(missing_ok=True)
        return base
    except OSError:
        local_app = os.environ.get("LOCALAPPDATA", "")
        fallback = (Path(local_app) / "TidyDrive" / "data") if local_app else (Path.home() / ".tidydrive" / "data")
        fallback.mkdir(parents=True, exist_ok=True)
        return fallback


def _deep_merge(base: dict[str, Any], override: dict[str, Any]) -> dict[str, Any]:
    result = copy.deepcopy(base)
    for key, val in override.items():
        if isinstance(val, dict) and isinstance(result.get(key), dict):
            result[key] = _deep_merge(result[key], val)
        else:
            result[key] = copy.deepcopy(val)
    return result


_BUILTIN_FALLBACK_DEFAULTS: dict[str, Any] = {
    "version": 1,
    "ui": {
        "theme": "light",
        "lang": "zh-CN",
        "default_scan_drive": "C:\\",
        "default_big_file_mb": 100,
        "default_dup_min_mb": 20,
        "disclaimer_accepted_v1": False,
    },
    "mcp": {"enabled": True, "server_name": "tidydrive"},
    "scope": {
        "allowed_drives": [],
        "preferred_migration_drives": [],
        "low_space_warning_gb": 20.0,
        "rule_preview_timeout_sec": 1.2,
        "rule_preview_max_entries": 25000,
        "custom_exclusions": [],
        "custom_migration_presets": [],
    },
    "ai": {
        "enabled": True,
        "active_profile_id": "builtin_offline",
        "send_filenames": True,
        "timeout_sec": 25,
        "profiles": [],
    },
    "custom_rules": [],
    "modules": {
        "drive_insight": {"enabled": True, "mcp_read": True, "mcp_propose": False},
        "system_app_cache": {"enabled": True, "mcp_read": True, "mcp_propose": True},
        "dev_ai_cache": {"enabled": True, "mcp_read": True, "mcp_propose": True},
        "duplicate_finder": {"enabled": True, "mcp_read": True, "mcp_propose": True},
        "c_drive_migrator": {"enabled": True, "mcp_read": True, "mcp_propose": True},
    },
    "engines": {
        "win32_native": {"enabled": True},
        "everything_http": {"enabled": False, "url": "http://127.0.0.1:26401", "timeout_sec": 1.5},
        "czkawka_cli": {"enabled": False, "exe_path": "", "timeout_sec": 60},
        "wiztree_csv": {"enabled": False, "exe_path": ""},
        "python_fallback": {"enabled": True},
    },
}


class Switchboard:
    """Manages persistent feature toggles, engine toggles, and drive scope."""

    def __init__(
        self,
        settings_path: Path | None = None,
        default_settings_path: Path | None = None,
    ) -> None:
        root = default_project_root()
        self.default_settings_path = default_settings_path or (root / "config" / "settings.default.json")
        self.settings_path = settings_path or (root / "data" / "settings.json")
        try:
            self._defaults = self._read_json(self.default_settings_path)
        except (OSError, json.JSONDecodeError, ValueError):
            self._defaults = copy.deepcopy(_BUILTIN_FALLBACK_DEFAULTS)
        self._ensure_initialized()

    @staticmethod
    def _read_json(path: Path) -> dict[str, Any]:
        with path.open("r", encoding="utf-8") as fh:
            data = json.load(fh)
        if not isinstance(data, dict):
            raise ValueError(f"Settings JSON must be an object: {path}")
        return data

    def _resolve_dynamic_defaults(self) -> dict[str, Any]:
        resolved = copy.deepcopy(self._defaults)
        scope = resolved.setdefault("scope", {})
        detected = detect_fixed_drives()
        if not scope.get("allowed_drives"):
            scope["allowed_drives"] = list(detected)
        if not scope.get("preferred_migration_drives"):
            scope["preferred_migration_drives"] = suggest_preferred_migration_drives(detected)
        return resolved

    def _ensure_initialized(self) -> None:
        if self.settings_path.exists():
            return
        with file_lock(self.settings_path):
            if not self.settings_path.exists():
                write_json_atomic(self.settings_path, self._resolve_dynamic_defaults())

    def load(self) -> dict[str, Any]:
        base = self._resolve_dynamic_defaults()
        if not self.settings_path.exists():
            return base
        try:
            raw = self._read_json(self.settings_path)
        except (OSError, json.JSONDecodeError, ValueError):
            try:
                corrupt_bak = self.settings_path.with_name(f"{self.settings_path.name}.corrupt.{int(time.time())}")
                self.settings_path.replace(corrupt_bak)
            except OSError:
                pass
            return base
        merged = _deep_merge(base, raw)
        scope = merged.setdefault("scope", {})
        if not scope.get("allowed_drives"):
            scope["allowed_drives"] = base["scope"]["allowed_drives"]
        if not scope.get("preferred_migration_drives"):
            scope["preferred_migration_drives"] = suggest_preferred_migration_drives(scope["allowed_drives"])
        return merged

    def best_migration_drive(self) -> str:
        cfg = self.load()
        pref = list(cfg.get("scope", {}).get("preferred_migration_drives", []))
        if pref:
            return str(pref[0]).upper()
        non_c = [d for d in detect_fixed_drives() if d.upper() != "C:"]
        return non_c[0].upper() if non_c else "C:"

    def update(self, patch: dict[str, Any]) -> dict[str, Any]:
        """Atomically merge `patch` into settings and return updated settings."""
        with file_lock(self.settings_path):
            current = self.load()
            merged = _deep_merge(current, patch)
            write_json_atomic(self.settings_path, merged)
            return merged

    def secret_store(self) -> SecretStore:
        """Return isolated credential vault associated with this settings.json."""
        return SecretStore.for_settings(self.settings_path)

    def reset_to_defaults(self) -> dict[str, Any]:
        """Restore settings.json back to defaults atomically and wipe stored secrets."""
        with file_lock(self.settings_path):
            fresh = self._resolve_dynamic_defaults()
            write_json_atomic(self.settings_path, fresh)
        self.secret_store().clear_all()
        return fresh

    def is_path_excluded(self, path: str | Path) -> bool:
        """Return True if `path` falls under user-defined custom_exclusions."""
        exclusions = self.load().get("scope", {}).get("custom_exclusions", [])
        if not exclusions:
            return False

        def _canon(raw_p: str | Path) -> str:
            exp = os.path.expandvars(str(raw_p))
            try:
                return str(Path(exp).resolve()).rstrip("\\/").lower()
            except OSError:
                return os.path.abspath(exp).rstrip("\\/").lower()

        norm = _canon(path)
        for raw_ex in exclusions:
            ex = _canon(raw_ex)
            if norm == ex or norm.startswith(ex + "\\") or norm.startswith(ex + "/"):
                return True
        return False

    def contains_excluded_descendant(self, path: str | Path) -> list[str]:
        """Return all configured custom_exclusions strictly contained inside directory `path`."""
        exclusions = self.load().get("scope", {}).get("custom_exclusions", [])
        if not exclusions:
            return []
        norm = os.path.abspath(os.path.expandvars(str(path))).rstrip("\\/").lower()
        hits: list[str] = []
        for raw_ex in exclusions:
            ex_expanded = os.path.abspath(os.path.expandvars(str(raw_ex)))
            ex = ex_expanded.rstrip("\\/").lower()
            if ex.startswith(norm + "\\") or ex.startswith(norm + "/"):
                hits.append(ex_expanded)
        return hits

    def sanitize_for_mcp(self, cfg: dict[str, Any] | None = None) -> dict[str, Any]:
        """Return a trimmed settings view for external MCP clients without host-private paths or secrets."""
        raw = copy.deepcopy(cfg if cfg is not None else self.load())
        scope = raw.get("scope", {})
        if isinstance(scope, dict):
            scope["custom_exclusions_count"] = len(scope.get("custom_exclusions") or [])
            scope["custom_exclusions"] = []
            scope["custom_migration_presets_count"] = len(scope.get("custom_migration_presets") or [])
            scope["custom_migration_presets"] = []
        if isinstance(raw.get("custom_rules"), list):
            raw["custom_rules"] = [
                {
                    "id": r.get("id", ""),
                    "name": r.get("name", ""),
                    "risk": r.get("risk", "L2"),
                    "module": r.get("module", "system_app_cache"),
                }
                for r in raw["custom_rules"]
                if isinstance(r, dict)
            ]
        engines = raw.get("engines", {})
        if isinstance(engines, dict):
            for e in engines.values():
                if isinstance(e, dict) and "exe_path" in e:
                    e["exe_path"] = ""
        ai_cfg = raw.get("ai", {})
        if isinstance(ai_cfg, dict):
            for prof in ai_cfg.get("profiles", []):
                if isinstance(prof, dict):
                    prof["api_key"] = ""
                    prof["api_key_masked"] = ""
        raw.pop("_paths", None)
        return raw

    def set_module_state(
        self,
        module_id: str,
        *,
        enabled: bool | None = None,
        mcp_read: bool | None = None,
        mcp_propose: bool | None = None,
    ) -> dict[str, Any]:
        cfg = self.load()
        if module_id not in cfg.get("modules", {}):
            raise KeyError(f"Unknown module: {module_id}")
        patch: dict[str, Any] = {}
        if enabled is not None:
            patch["enabled"] = bool(enabled)
        if mcp_read is not None:
            patch["mcp_read"] = bool(mcp_read)
        if mcp_propose is not None:
            patch["mcp_propose"] = bool(mcp_propose)
        return self.update({"modules": {module_id: patch}})

    def set_engine_enabled(self, engine_id: str, enabled: bool) -> dict[str, Any]:
        cfg = self.load()
        if engine_id not in cfg.get("engines", {}):
            raise KeyError(f"Unknown engine: {engine_id}")
        return self.update({"engines": {engine_id: {"enabled": bool(enabled)}}})

    def set_mcp_enabled(self, enabled: bool) -> dict[str, Any]:
        return self.update({"mcp": {"enabled": bool(enabled)}})

    def set_allowed_drives(self, drives: list[str]) -> dict[str, Any]:
        normalized = sorted({d.strip().rstrip("\\/").upper() for d in drives if d.strip()})
        normalized = [d if d.endswith(":") else f"{d}:" for d in normalized]
        return self.update({"scope": {"allowed_drives": normalized}})

    def is_module_allowed(self, module_id: str, caller: str = "local") -> bool:
        """Check if `module_id` is enabled for `caller` ('local'|'mcp_read'|'mcp_propose')."""
        cfg = self.load()
        mod = cfg.get("modules", {}).get(module_id)
        if not mod or not mod.get("enabled", False):
            return False
        if caller == "local":
            return True
        if not cfg.get("mcp", {}).get("enabled", False):
            return False
        if caller == "mcp_read":
            return bool(mod.get("mcp_read", False))
        if caller == "mcp_propose":
            return bool(mod.get("mcp_read", False)) and bool(mod.get("mcp_propose", False))
        raise ValueError(f"Unsupported caller mode: {caller}")

    def require_module(self, module_id: str, caller: str = "local") -> None:
        if not self.is_module_allowed(module_id, caller=caller):
            raise ModuleDisabledError(
                f"模块 '{module_id}' 当前未启用或未开放给 '{caller}'，请在软件开关面板开启后再试。"
            )

    def is_engine_enabled(self, engine_id: str) -> bool:
        cfg = self.load()
        return bool(cfg.get("engines", {}).get(engine_id, {}).get("enabled", False))

    def is_drive_allowed(self, path: str | Path) -> bool:
        drive, _ = os.path.splitdrive(os.path.abspath(os.path.expandvars(str(path))))
        if not drive:
            return False
        allowed = {d.upper() for d in self.load().get("scope", {}).get("allowed_drives", [])}
        return drive.upper() in allowed
