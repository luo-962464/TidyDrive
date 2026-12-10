"""Dynamic cross-machine discovery and metadata catalog for optional external accelerator tools."""

from __future__ import annotations

import os
import shutil
from pathlib import Path
from typing import Any

from ..core.switchboard import Switchboard, default_project_root


def _iter_uninstall_matches(keywords: tuple[str, ...]) -> list[Path]:
    """Query Windows Uninstall & App Paths registry keys dynamically for matching tool executables."""
    if os.name != "nt":
        return []
    matches: list[Path] = []
    try:
        import winreg

        uninstall_roots = [
            (winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
            (winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
            (winreg.HKEY_CURRENT_USER, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
        ]
        for hive, subkey in uninstall_roots:
            try:
                with winreg.OpenKey(hive, subkey) as key:
                    count, _, _ = winreg.QueryInfoKey(key)
                    for i in range(count):
                        try:
                            sname = winreg.EnumKey(key, i)
                            with winreg.OpenKey(key, sname) as sk:
                                disp = ""
                                try:
                                    disp = str(winreg.QueryValueEx(sk, "DisplayName")[0] or "")
                                except OSError:
                                    pass
                                hay = f"{sname} {disp}".lower()
                                if not any(k in hay for k in keywords):
                                    continue
                                for field in ("DisplayIcon", "InstallLocation"):
                                    try:
                                        val = str(winreg.QueryValueEx(sk, field)[0] or "").strip().strip('"')
                                        raw = val.split(",")[0].strip() if field == "DisplayIcon" else val
                                        if raw:
                                            matches.append(Path(raw))
                                    except OSError:
                                        pass
                        except OSError:
                            continue
            except OSError:
                continue
    except Exception:
        pass
    return matches


def detect_tool_binary(
    exe_names: tuple[str, ...],
    *,
    configured_path: str = "",
    registry_keywords: tuple[str, ...] = (),
    extra_dirs: tuple[Path, ...] = (),
) -> str | None:
    """Dynamically locate an optional tool binary across config, PATH, App Paths, standard dirs, and Uninstall registry."""
    cfg = str(configured_path or "").strip()
    if cfg:
        cp = Path(os.path.expandvars(cfg))
        if cp.is_file():
            return str(cp)

    for cmd in exe_names:
        found = shutil.which(cmd)
        if found and Path(found).is_file():
            return found

    if os.name != "nt":
        return None

    # App Paths registry entries
    try:
        import winreg

        for exe in exe_names:
            for hive in (winreg.HKEY_LOCAL_MACHINE, winreg.HKEY_CURRENT_USER):
                try:
                    with winreg.OpenKey(hive, rf"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe}") as k:
                        val, _ = winreg.QueryValueEx(k, "")
                        p = Path(str(val).strip().strip('"'))
                        if p.is_file():
                            return str(p)
                except OSError:
                    continue
    except Exception:
        pass

    # Standard installation directories + <project_root>/tools + Scoop current shims
    search_dirs: list[Path] = [default_project_root() / "tools", *extra_dirs]
    for d in search_dirs:
        if not d.is_dir():
            continue
        for exe in exe_names:
            cand = d / exe
            if cand.is_file():
                return str(cand)

    # Windows Uninstall registry fallback
    if registry_keywords:
        for loc in _iter_uninstall_matches(registry_keywords):
            if loc.is_file() and loc.name.lower() in {e.lower() for e in exe_names}:
                return str(loc)
            if loc.is_dir():
                for exe in exe_names:
                    cand = loc / exe
                    if cand.is_file():
                        return str(cand)
    return None


def detect_everything_installation(configured_path: str = "") -> str | None:
    return detect_tool_binary(
        ("Everything.exe", "Everything64.exe"),
        configured_path=configured_path,
        registry_keywords=("everything",),
        extra_dirs=(
            Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Everything",
            Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")) / "Everything",
            Path(os.path.expandvars(r"%LOCALAPPDATA%\Programs\Everything")),
            Path(os.path.expandvars(r"%USERPROFILE%\scoop\apps\everything\current")),
        ),
    )


def detect_czkawka_installation(configured_path: str = "") -> str | None:
    return detect_tool_binary(
        ("czkawka_cli.exe", "czkawka_cli"),
        configured_path=configured_path,
        registry_keywords=("czkawka",),
        extra_dirs=(
            Path(os.path.expandvars(r"%LOCALAPPDATA%\Programs\czkawka")),
            Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "czkawka",
            Path(os.path.expandvars(r"%USERPROFILE%\scoop\apps\czkawka\current")),
        ),
    )


def detect_wiztree_installation(configured_path: str = "") -> str | None:
    return detect_tool_binary(
        ("WizTree64.exe", "WizTree.exe"),
        configured_path=configured_path,
        registry_keywords=("wiztree",),
        extra_dirs=(
            Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "WizTree",
            Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")) / "WizTree",
            Path(os.path.expandvars(r"%LOCALAPPDATA%\Programs\WizTree")),
            Path(os.path.expandvars(r"%USERPROFILE%\scoop\apps\wiztree\current")),
        ),
    )


def get_optional_tools_catalog(
    switchboard: Switchboard,
    *,
    everything_health_fn: Any = None,
) -> list[dict[str, Any]]:
    """Build portable tool metadata + live detection status for the Tools Guide modal."""
    cfg = switchboard.load()
    engines = cfg.get("engines", {})

    ev_cfg = engines.get("everything_http", {})
    ev_exe = detect_everything_installation()
    ev_online = False
    ev_latency = None
    if ev_cfg.get("enabled") and callable(everything_health_fn):
        hc = everything_health_fn(str(ev_cfg.get("url", "http://127.0.0.1:26401")), float(ev_cfg.get("timeout_sec", 1.5)))
        ev_online = bool(hc.get("available"))
        ev_latency = hc.get("latency_ms")

    cz_cfg = engines.get("czkawka_cli", {})
    cz_exe = detect_czkawka_installation(str(cz_cfg.get("exe_path", "")))

    wz_cfg = engines.get("wiztree_csv", {})
    wz_exe = detect_wiztree_installation(str(wz_cfg.get("exe_path", "")))

    return [
        {
            "id": "everything_http",
            "name": "Everything (voidtools)",
            "role": "全盘秒级文件名索引与超大文件极速搜索",
            "description": "本软件已内置全盘文件索引与管理员 $MFT 直读，不装 Everything 也能用。如果你本机原本就跑着 Everything 并开启了 HTTP 服务器（默认 26401 端口），可额外开关联动加速。",
            "license": "闭源免费 (Freeware)",
            "download_url": "https://www.voidtools.com/downloads/",
            "winget_cmd": "winget install voidtools.Everything",
            "supports_exe_picker": False,
            "enabled": bool(ev_cfg.get("enabled", True)),
            "installed": bool(ev_exe or ev_online),
            "online": ev_online,
            "latency_ms": ev_latency,
            "detected_path": ev_exe or "",
            "setup_tip": "安装后在 Everything 选项中启用 HTTP 服务器（默认 26401 端口）即可自动连上。",
        },
        {
            "id": "czkawka_cli",
            "name": "Czkawka CLI (czkawka_cli.exe)",
            "role": "跨盘重复大文件 BLAKE3 极速比对引擎",
            "description": "开源 Rust 打造的超快重复文件清理核心。面对几万个大文件时，比对指纹比纯 Python 快很多；未安装时软件会自动改用内置 Win32 引擎三段式 SHA-256 兜底，不影响正常去重。",
            "license": "MIT 开源软件",
            "download_url": "https://github.com/qarmin/czkawka/releases",
            "winget_cmd": "winget install qarmin.czkawka.gui",
            "supports_exe_picker": True,
            "enabled": bool(cz_cfg.get("enabled", True)),
            "installed": bool(cz_exe),
            "online": bool(cz_exe and cz_cfg.get("enabled", True)),
            "detected_path": cz_exe or "",
            "setup_tip": "可从 GitHub Releases 下载含 CLI 的压缩包放进本软件 tools\\ 目录，或下方手动指定 exe 路径。",
        },
        {
            "id": "wiztree_csv",
            "name": "WizTree (WizTree64.exe)",
            "role": "基于 NTFS $MFT 的全盘空间可视化参考工具",
            "description": "老牌 Windows 空间占用分析工具。本软件已内置自研 NTFS $MFT 内核直读、硬链接去重与全盘本地索引，日常与提权扫描均无需额外下载 WizTree；是否保留纯属个人习惯。",
            "license": "个人免费 (商用需授权)",
            "download_url": "https://diskanalyzer.com/",
            "winget_cmd": "winget install AntibodySoftware.WizTree",
            "supports_exe_picker": True,
            "enabled": bool(wz_cfg.get("enabled", False)),
            "installed": bool(wz_exe),
            "online": bool(wz_exe and wz_cfg.get("enabled", False)),
            "detected_path": wz_exe or "",
            "setup_tip": "若放在自定义绿色软件目录，可点「指定 exe 路径」或在便携版放入环境变量 PATH。",
        },
    ]
