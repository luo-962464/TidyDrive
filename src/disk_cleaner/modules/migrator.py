"""Module 5: Lossless C-drive directory migration via env-redirect or transactional mklink /J."""

from __future__ import annotations

import csv
import ctypes
import hashlib
import io
import os
import shutil
import stat
import subprocess
import uuid
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime
from pathlib import Path
from typing import Any, Callable

from ..core.atomic_io import rename_path_with_retry
from ..core.guardrails import (
    RiskLevel,
    check_path_safety,
    create_ntfs_junction,
    is_reparse_point,
    move_to_recycle_bin,
    resolve_reparse_target,
)
from ..core.ledger import Ledger
from ..core.switchboard import Switchboard, detect_fixed_drives, get_volume_disk_number, suggest_preferred_migration_drives
from ..engines.win32_fast_scanner import _iter_win32_entries
from .cache_auditor import _measure_path_size_bounded, _tokenize_app_name, list_installed_programs
from .drive_insight import get_volume_info

_ENV_REDIRECT_HINTS: dict[str, dict[str, str]] = {
    "uv": {"env_var": "UV_CACHE_DIR", "example": r"{DATA_DRIVE}\DevCache\uv-cache", "note": "官方环境变量重定向，零系统侵入"},
    "pip": {"env_var": "PIP_CACHE_DIR", "example": r"{DATA_DRIVE}\DevCache\pip-cache", "note": "官方环境变量重定向"},
    "huggingface": {"env_var": "HF_HOME", "example": r"{DATA_DRIVE}\AI_Models\huggingface", "note": "官方环境变量重定向"},
    "ollama": {"env_var": "OLLAMA_MODELS", "example": r"{DATA_DRIVE}\AI_Models\ollama", "note": "官方环境变量重定向"},
}

_BUILTIN_MIGRATION_PRESETS: list[dict[str, str]] = [
    {"id": "preset_tencent", "name": "微信 / QQ Roaming", "path": r"%APPDATA%\Tencent", "hint": "聊天接收文件与缓存"},
    {"id": "preset_wechat_docs", "name": "微信文档 (WeChat Files)", "path": r"%USERPROFILE%\Documents\WeChat Files", "hint": "微信默认文件接收目录"},
    {"id": "preset_xwechat_docs", "name": "新版微信 (xwechat_files)", "path": r"%USERPROFILE%\Documents\xwechat_files", "hint": "微信 4.x 数据目录"},
    {"id": "preset_lark", "name": "飞书缓存 (LarkShell\\aha)", "path": r"%APPDATA%\LarkShell\aha", "hint": "飞书离线缓存，常占数 GB"},
    {"id": "preset_jianying", "name": "剪映目录 (JianyingPro)", "path": r"%LOCALAPPDATA%\JianyingPro", "hint": "含素材工程与解码缓存"},
    {"id": "preset_claude", "name": "Claude 桌面版", "path": r"%LOCALAPPDATA%\AnthropicClaude", "hint": "Claude 客户端程序与数据"},
    {"id": "preset_postman", "name": "Postman", "path": r"%LOCALAPPDATA%\Postman", "hint": "Postman 客户端与工作空间"},
    {"id": "preset_ollama", "name": "Ollama 本地模型", "path": r"%USERPROFILE%\.ollama\models", "hint": "推荐直接设 OLLAMA_MODELS 环境变量"},
    {"id": "preset_hf", "name": "HuggingFace 模型缓存", "path": r"%USERPROFILE%\.cache\huggingface\hub", "hint": "推荐设 HF_HOME 环境变量"},
    {"id": "preset_uv", "name": "uv Python 缓存", "path": r"%LOCALAPPDATA%\uv\cache", "hint": "推荐设 UV_CACHE_DIR 环境变量"},
    {"id": "preset_docker", "name": "Docker WSL 数据", "path": r"%LOCALAPPDATA%\Docker\wsl", "hint": "虚拟机镜像 vhdx 文件，通常极占空间"},
]

_SKIP_AUTO_DISCOVER_NAMES = {
    "microsoft",
    "windows",
    "temp",
    "packages",
    "programs",
    "publishers",
    "connecteddevicesplatform",
    "d3dscache",
    "crashdumps",
    "squirreltemp",
    "peerdistrep",
    "comms",
}


def get_env_redirect_statuses(target_drive: str | None = None) -> list[dict[str, Any]]:
    """Inspect current user-level redirect status for supported dev/AI env vars."""
    pref = suggest_preferred_migration_drives()
    best_drive = (target_drive or (pref[0] if pref else "D:")).rstrip("\\/").upper()
    if os.name == "nt" and not best_drive.endswith(":"):
        best_drive += ":"
    reg_vals: dict[str, str] = {}
    if os.name == "nt":
        try:
            import winreg

            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Environment", 0, winreg.KEY_READ) as key:
                for meta in _ENV_REDIRECT_HINTS.values():
                    var_name = meta["env_var"]
                    try:
                        val, _ = winreg.QueryValueEx(key, var_name)
                        reg_vals[var_name] = str(val)
                    except OSError:
                        pass
        except OSError:
            pass

    out: list[dict[str, Any]] = []
    for key_id, meta in _ENV_REDIRECT_HINTS.items():
        var_name = meta["env_var"]
        cur = reg_vals.get(var_name) or os.environ.get(var_name, "")
        rec_target = meta["example"].replace("{DATA_DRIVE}", best_drive)
        out.append(
            {
                "key": key_id,
                "env_var": var_name,
                "current_value": cur,
                "configured": bool(cur.strip()),
                "recommended_target": rec_target,
                "target_drive": best_drive,
                "note": meta["note"],
            }
        )
    return out


def discover_migration_candidates(
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    caller: str = "local",
) -> dict[str, Any]:
    """Combine builtin presets, user custom presets, and top large AppData folders on C:."""
    switchboard.require_module("c_drive_migrator", caller=caller)
    cfg = switchboard.load()
    custom_presets = list(cfg.get("scope", {}).get("custom_migration_presets", []))

    candidates_map: dict[str, dict[str, Any]] = {}

    def _add_candidate(raw_path: str, name: str, hint: str, *, custom: bool, preset_id: str | None = None, discovered: bool = False) -> None:
        expanded = os.path.expandvars(str(raw_path).strip())
        if not expanded:
            return
        norm = os.path.abspath(expanded).rstrip("\\/").lower()
        if norm in candidates_map:
            if custom:
                candidates_map[norm]["custom"] = True
                candidates_map[norm]["preset_id"] = preset_id
                candidates_map[norm]["name"] = name
            return
        candidates_map[norm] = {
            "name": name,
            "raw_path": raw_path,
            "path": os.path.abspath(expanded),
            "hint": hint,
            "custom": custom,
            "preset_id": preset_id,
            "auto_discovered": discovered,
        }

    for p in _BUILTIN_MIGRATION_PRESETS:
        _add_candidate(p["path"], p["name"], p["hint"], custom=False, preset_id=p["id"])
    for cp in custom_presets:
        if isinstance(cp, dict) and cp.get("path"):
            _add_candidate(
                str(cp["path"]),
                str(cp.get("name") or Path(str(cp["path"])).name or "自定义大户"),
                str(cp.get("hint") or "用户补充的常见大户目录"),
                custom=True,
                preset_id=str(cp.get("id") or ""),
            )

    # Light scan of %LOCALAPPDATA% & %APPDATA% top subdirs to auto-discover other >200MB folders.
    if os.name == "nt":
        for root_env, root_label in ((r"%LOCALAPPDATA%", "LocalAppData"), (r"%APPDATA%", "Roaming")):
            root_dir = Path(os.path.expandvars(root_env))
            if not root_dir.is_dir():
                continue
            try:
                entries = _iter_win32_entries(str(root_dir))
            except OSError:
                continue
            for ename, is_dir, _rep, _sz, _mt in entries:
                if not is_dir or ename.lower() in _SKIP_AUTO_DISCOVER_NAMES or ename.startswith("."):
                    continue
                if ".bak_migrate_" in ename.lower():
                    continue
                full = str(root_dir / ename)
                norm = os.path.abspath(full).rstrip("\\/").lower()
                if norm not in candidates_map:
                    _add_candidate(full, f"{ename} ({root_label})", "自动识别的用户软件目录", custom=False, discovered=True)

    active_migrations = {
        os.path.abspath(m["source_path"]).rstrip("\\/").lower(): m
        for m in ledger.get_migrations(limit=50)
    }

    def _probe(entry: dict[str, Any]) -> dict[str, Any] | None:
        p = Path(entry["path"])
        exists = p.exists() or is_reparse_point(p)
        if entry["auto_discovered"] and not exists:
            return None
        is_junc = is_reparse_point(p) if exists else False
        sz, files, trunc = (0, 0, False)
        if exists and not is_junc and p.is_dir():
            sz, files, trunc = _measure_path_size_bounded(p, max_entries=12_000, time_budget_sec=0.22)
        if entry["auto_discovered"] and not is_junc and sz < 200 * 1024 * 1024:
            return None
        safety = check_path_safety(p, operation="migrate", risk=RiskLevel.L2)
        if entry["auto_discovered"] and not safety.allowed:
            return None
        norm = os.path.abspath(entry["path"]).rstrip("\\/").lower()
        mig_rec = active_migrations.get(norm)
        return {
            **entry,
            "exists": exists,
            "is_junction": is_junc,
            "size_bytes": sz,
            "file_count": files,
            "truncated": trunc,
            "migration_status": mig_rec.get("status") if mig_rec else None,
        }

    results: list[dict[str, Any]] = []
    probe_items = list(candidates_map.values())
    if probe_items:
        with ThreadPoolExecutor(max_workers=min(8, len(probe_items))) as pool:
            futs = [pool.submit(_probe, it) for it in probe_items]
            for fut in as_completed(futs):
                res = fut.result()
                if res is not None:
                    results.append(res)

    results.sort(
        key=lambda x: (
            1 if x["custom"] else 0,
            1 if x["exists"] else 0,
            int(x["size_bytes"]),
        ),
        reverse=True,
    )
    return {
        "candidates": results,
        "env_statuses": get_env_redirect_statuses(switchboard.best_migration_drive()),
    }


def _find_blocking_processes(source_name: str) -> list[str]:
    if os.name != "nt":
        return []
    needle = source_name.lower()
    keywords = [needle]
    if "lark" in needle or "feishu" in needle:
        keywords.extend(["lark", "feishu"])
    if "tencent" in needle or "weixin" in needle or "wechat" in needle or "qq" in needle:
        keywords.extend(["weixin", "wechat", "qq", "tencent"])
    if "netease" in needle or "cloudmusic" in needle:
        keywords.extend(["cloudmusic", "netease"])
    if "baidu" in needle or "netdisk" in needle:
        keywords.extend(["baidunetdisk", "baidu"])
    if "bilibili" in needle:
        keywords.append("bilibili")
    if "xunlei" in needle or "thunder" in needle:
        keywords.extend(["xunlei", "thunder"])
    if "ollama" in needle:
        keywords.append("ollama")
    if "claude" in needle:
        keywords.append("claude")
    if "postman" in needle:
        keywords.append("postman")
    if "jianying" in needle:
        keywords.extend(["jianying", "vedetector"])
    if "quark" in needle:
        keywords.append("quark")
    if "code" in needle:
        keywords.append("code")
    if "cursor" in needle:
        keywords.append("cursor")
    if "docker" in needle:
        keywords.extend(["docker", "vmmem"])
    if "dingtalk" in needle:
        keywords.append("dingtalk")
    if "steam" in needle:
        keywords.append("steam")

    creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    try:
        proc = subprocess.run(
            ["tasklist", "/FO", "CSV", "/NH"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=5,
            creationflags=creationflags,
        )
        running: list[str] = []
        for row in csv.reader(io.StringIO(proc.stdout)):
            if not row:
                continue
            pname = row[0].strip()
            plower = pname.lower()
            if any(k in plower for k in keywords if len(k) >= 3):
                running.append(pname)
        return sorted(set(running))
    except Exception:
        return []


def inspect_migration_candidate(
    source_path: str,
    switchboard: Switchboard,
    *,
    target_drive: str | None = None,
    caller: str = "local",
) -> dict[str, Any]:
    """Run 5-point pre-flight safety check for migrating a C-drive folder to E:/F:."""
    switchboard.require_module("c_drive_migrator", caller=caller)
    cfg = switchboard.load()
    preferred = cfg.get("scope", {}).get("preferred_migration_drives", ["E:", "F:"])
    chosen_drive = (target_drive or (preferred[0] if preferred else "E:")).rstrip("\\/").upper()
    if not chosen_drive.endswith(":"):
        chosen_drive += ":"

    src = Path(os.path.expandvars(source_path))
    checks: list[dict[str, Any]] = []

    exists = src.exists() and src.is_dir()
    checks.append({"name": "源目录存在", "passed": exists, "detail": str(src)})

    reparse = is_reparse_point(src) if exists else False
    checks.append(
        {
            "name": "非重复软链接/Junction",
            "passed": exists and not reparse,
            "detail": "已是重解析点" if reparse else "普通物理目录",
        }
    )

    safety = check_path_safety(src, operation="migrate", risk=RiskLevel.L2)
    checks.append({"name": "安全保护名单校验", "passed": safety.allowed, "detail": safety.reason})

    size_bytes, file_count, truncated = _measure_path_size_bounded(src, max_entries=50_000, time_budget_sec=2.0) if exists else (0, 0, False)
    required_bytes = int(size_bytes * 1.2) + 5 * (1024**3)

    target_ok = False
    target_detail = "目标盘不可用"
    try:
        vol = get_volume_info(chosen_drive)
        is_ntfs = vol["fs_type"].upper() == "NTFS" or os.name != "nt"
        enough_space = vol["free_bytes"] >= required_bytes
        target_ok = is_ntfs and enough_space and switchboard.is_drive_allowed(chosen_drive + "\\")
        target_detail = f"{chosen_drive} ({vol['fs_type']}), 剩余 {vol['free_gb']} GB, 需 >= {round(required_bytes / (1024**3), 2)} GB"
    except OSError as exc:
        target_detail = str(exc)
    checks.append({"name": "目标盘 NTFS 与空间安全余量 (1.2x + 5GB)", "passed": target_ok, "detail": target_detail})

    blocking = _find_blocking_processes(src.name) if exists else []
    checks.append(
        {
            "name": "相关进程未占用",
            "passed": len(blocking) == 0,
            "detail": f"检测到运行中进程: {', '.join(blocking)}" if blocking else "未发现明显同名占用进程",
        }
    )

    best_drive = switchboard.best_migration_drive()
    env_hint = None
    lowered = str(src).lower()
    for key, hint in _ENV_REDIRECT_HINTS.items():
        if key in lowered:
            env_hint = {
                **hint,
                "example": hint["example"].replace("{DATA_DRIVE}", best_drive),
            }
            break

    same_phys_warning: str | None = None
    if os.name == "nt" and chosen_drive != "C:":
        c_disk = get_volume_disk_number("C:")
        t_disk = get_volume_disk_number(chosen_drive)
        if c_disk is not None and t_disk is not None and c_disk == t_disk:
            other_phys = [
                d for d in detect_fixed_drives()
                if d.upper() not in ("C:", chosen_drive) and get_volume_disk_number(d) not in (None, c_disk)
            ]
            if other_phys:
                same_phys_warning = (
                    f"检测到 {chosen_drive} 与 C 盘位于同一块物理硬盘（磁盘 {c_disk}）；"
                    f"若追求读写性能分担，可优先考虑独立物理盘 {' / '.join(other_phys)}（同盘跨区也能腾出 C 盘空间）。"
                )

    suggested_target = f"{chosen_drive}\\MigratedFromC\\{src.name}"
    return {
        "source_path": str(src),
        "suggested_target": suggested_target,
        "source_bytes": size_bytes,
        "source_gb": round(size_bytes / (1024**3), 2),
        "file_count": file_count,
        "size_truncated": truncated,
        "ready_for_junction_migration": all(c["passed"] for c in checks),
        "checks": checks,
        "env_redirect_recommendation": env_hint,
        "d_drive_warning": same_phys_warning,
    }


def _copy2_writable(sf: Path, df: Path) -> None:
    df.parent.mkdir(parents=True, exist_ok=True)
    if df.exists():
        try:
            os.chmod(df, stat.S_IWRITE | stat.S_IREAD)
        except OSError:
            pass
    shutil.copy2(sf, df)


def _rmtree_force(root_dir: Path) -> None:
    def _onexc(_func, path, _exc_info):
        try:
            os.chmod(path, stat.S_IWRITE | stat.S_IREAD)
            _func(path)
        except OSError:
            pass

    if sys_rmtree := getattr(shutil, "rmtree", None):
        sys_rmtree(root_dir, onexc=_onexc)


def _require_explicit_abs_path(raw: str | Path | None, label: str = "路径") -> Path:
    """Reject empty strings, '.', '..', or relative paths BEFORE constructing a Path object."""
    txt = os.path.expandvars(str(raw or "").strip())
    if not txt or txt in {".", ".."} or not os.path.isabs(txt):
        raise ValueError(f"{label}不能为空且必须为明确的绝对路径，拒绝相对路径: {raw!r}")
    return Path(txt)


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while chunk := fh.read(1024 * 1024):
            h.update(chunk)
    return h.hexdigest()


def _verify_copied_tree_exact(src_root: Path, dst_root: Path) -> tuple[int, int]:
    """Verify full untruncated relative-path file inventory & sizes from `src_root` exist in `dst_root`."""
    total_files = 0
    total_bytes = 0
    errors: list[str] = []
    src_base = str(src_root)
    stack = [src_base]
    while stack:
        cur = stack.pop()
        try:
            with os.scandir(cur) as it:
                for entry in it:
                    try:
                        if is_reparse_point(entry.path):
                            continue
                        if entry.is_dir(follow_symlinks=False):
                            stack.append(entry.path)
                        elif entry.is_file(follow_symlinks=False):
                            st_src = entry.stat(follow_symlinks=False)
                            src_sz = int(st_src.st_size)
                            rel = os.path.relpath(entry.path, src_base)
                            dst_candidate = dst_root / rel
                            if not dst_candidate.exists() or not dst_candidate.is_file() or is_reparse_point(dst_candidate):
                                errors.append(f"目标缺失文件: {rel}")
                                continue
                            dst_sz = int(dst_candidate.stat(follow_symlinks=False).st_size)
                            if dst_sz != src_sz:
                                errors.append(f"文件体积不一致: {rel} ({dst_sz}B != {src_sz}B)")
                                continue
                            total_files += 1
                            total_bytes += src_sz
                    except OSError as exc:
                        errors.append(f"无法读取文件 {entry.path}: {exc}")
        except OSError as exc:
            errors.append(f"无法遍历目录 {cur}: {exc}")
    if errors:
        sample = "; ".join(errors[:5])
        raise RuntimeError(f"复制完整性逐项校验未通过（共 {len(errors)} 处异常）: {sample}")
    return total_files, total_bytes


def execute_migration_transaction(
    source_path: str,
    target_path: str,
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    progress_cb: Callable[[str, int, int], None] | None = None,
) -> dict[str, Any]:
    """Execute 5-step robocopy + backup rename + NTFS Junction migration."""
    switchboard.require_module("c_drive_migrator", caller="local")
    src = Path(os.path.expandvars(source_path))
    dst = Path(os.path.expandvars(target_path))
    target_drive, _ = os.path.splitdrive(str(dst))

    if progress_cb:
        progress_cb("1/5 正在运行搬家前 5 项安全安检...", 10, 100)
    check = inspect_migration_candidate(str(src), switchboard, target_drive=target_drive or "E:", caller="local")
    if not check["ready_for_junction_migration"]:
        raise RuntimeError(f"前置安全校验未通过: {check['checks']}")
    if dst.exists() and any(dst.iterdir()):
        raise FileExistsError(f"目标目录非空，拒绝覆盖: {dst}")

    created_fresh_dst = not dst.exists()
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.mkdir(parents=True, exist_ok=True)
    creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)

    if progress_cb:
        progress_cb(f"2/5 正在无损复制数据到 {dst} (大目录需稍候)...", 35, 100)
    # Step 2: robocopy mirror copy without following junctions (/XJ)
    rc = subprocess.run(
        ["robocopy", str(src), str(dst), "/E", "/COPY:DAT", "/XJ", "/R:1", "/W:1", "/NFL", "/NDL", "/NP"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        creationflags=creationflags,
    )
    # Robocopy exit codes 0-7 indicate success/copy completed; >= 8 indicates failure.
    if rc.returncode >= 8:
        if created_fresh_dst:
            _rmtree_force(dst)
        raise RuntimeError(f"robocopy 复制失败 (code={rc.returncode}): {rc.stdout[-500:]}")

    if progress_cb:
        progress_cb("3/5 正在逐文件校验完整度（无截断清点）...", 75, 100)
    try:
        dst_files, dst_bytes = _verify_copied_tree_exact(src, dst)
    except Exception:
        if created_fresh_dst:
            _rmtree_force(dst)
        raise

    if progress_cb:
        progress_cb("4/5 正在保留原目录为 .bak_migrate 备份...", 88, 100)
    # Step 4: rename source to .bak_migrate_<ts>
    ts = datetime.now().strftime("%Y%m%d_%H%M%S")
    backup_path = src.parent / f"{src.name}.bak_migrate_{ts}"
    rename_path_with_retry(src, backup_path)

    if progress_cb:
        progress_cb("5/5 正在建立无缝 NTFS Junction 联接...", 95, 100)
    # Step 5: create NTFS junction natively at original path
    try:
        create_ntfs_junction(src, dst)
    except Exception:
        # Roll back rename immediately if junction creation fails
        if backup_path.exists() and not src.exists():
            rename_path_with_retry(backup_path, src)
        raise

    mig_id = f"mig_{uuid.uuid4().hex[:10]}"
    ledger.save_migration(mig_id, str(src), str(dst), str(backup_path), dst_bytes, "active_with_backup")
    ledger.record_operation(
        action="junction_migrate",
        target_path=str(src),
        bytes_affected=dst_bytes,
        risk_level="L2",
        status="ok",
        detail=f"target={dst}; backup={backup_path}",
    )
    return {
        "migration_id": mig_id,
        "source_path": str(src),
        "target_path": str(dst),
        "backup_path": str(backup_path),
        "bytes_copied": dst_bytes,
        "status": "active_with_backup",
    }


def _remove_reparse_point(path: Path) -> None:
    """Remove a directory junction on Windows or a symlink on POSIX without touching target files."""
    if os.name == "nt":
        try:
            path.rmdir()
        except OSError:
            path.unlink()
    else:
        path.unlink()


def rollback_migration(migration_id: str, ledger: Ledger, switchboard: Switchboard | None = None) -> dict[str, Any]:
    """Remove Junction at source_path and restore original folder (syncing newer files if target exists)."""
    rec = ledger.get_migration(migration_id)
    if not rec:
        raise KeyError(f"未找到迁移记录: {migration_id}")
    src = Path(rec["source_path"])
    dst = Path(rec["target_path"])
    bak = Path(rec["backup_path"])

    # If .bak_migrate was already cleaned, restore cleanly from target_path via robocopy!
    if not bak.exists():
        if switchboard is not None and dst.exists():
            return restore_junction_to_origin(
                str(src),
                str(dst),
                switchboard,
                ledger,
                migration_id=migration_id,
            )
        raise FileNotFoundError(f"原备份目录已不存在，且目标目录不可用: {bak}")

    creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    # Sync newer files created in target_path after migration into backup before restoring!
    if dst.exists() and dst.is_dir():
        rc_back = subprocess.run(
            ["robocopy", str(dst), str(bak), "/E", "/XO", "/COPY:DAT", "/XJ", "/R:1", "/W:1", "/NFL", "/NDL", "/NP"],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            creationflags=creationflags,
        )
        if rc_back.returncode >= 8:
            raise RuntimeError(
                f"从目标盘同步新增文件回备份目录失败 (robocopy={rc_back.returncode})，已中止回滚并完整保留原联接及目标数据: "
                f"{(rc_back.stderr or rc_back.stdout or '')[-400:]}"
            )
        # Verify every missing or newer file from target actually landed in backup
        for dirpath, _dirnames, filenames in os.walk(dst):
            if is_reparse_point(dirpath):
                continue
            rel_dir = os.path.relpath(dirpath, str(dst))
            for fname in filenames:
                df = Path(dirpath) / fname
                if is_reparse_point(df):
                    continue
                bf = bak / rel_dir / fname if rel_dir != "." else (bak / fname)
                if not bf.exists():
                    raise RuntimeError(f"新增文件未能同步回备份目录（{df}），已中止回滚以防数据丢失！")
                try:
                    d_st = df.stat()
                    b_st = bf.stat()
                    if float(d_st.st_mtime) > float(b_st.st_mtime) + 2.0 or int(d_st.st_size) != int(b_st.st_size):
                        if float(d_st.st_mtime) >= float(b_st.st_mtime) - 2.0 and int(d_st.st_size) != int(b_st.st_size):
                            raise RuntimeError(f"新增/更新文件同步校验不一致（{df}），已中止回滚以防数据丢失！")
                except OSError as exc:
                    raise RuntimeError(f"回滚前核对同步文件失败 ({df}): {exc}") from exc

    if src.exists() or is_reparse_point(src):
        if not is_reparse_point(src):
            raise RuntimeError(f"原路径不是 Junction 联接点，拒绝覆盖: {src}")
        _remove_reparse_point(src)

    rename_path_with_retry(bak, src)
    ledger.save_migration(
        migration_id,
        rec["source_path"],
        rec["target_path"],
        rec["backup_path"],
        rec["bytes_copied"],
        "rolled_back",
    )
    ledger.record_operation(
        action="junction_rollback",
        target_path=str(src),
        bytes_affected=0,
        risk_level="L2",
        status="ok",
        detail=f"restored_from={bak}",
    )
    return {"migration_id": migration_id, "restored_source": str(src), "status": "rolled_back", "detail": f"已无损搬回原位：{src}"}


def _target_has_other_references(
    src: Path,
    dst: Path,
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    migration_id: str | None = None,
) -> tuple[bool, bool, str | None]:
    """Return (is_managed_single_owner, shared_with_other_links, resolved_migration_id)."""
    src_norm = _normalize_dir_key(src)
    dst_norm = _normalize_dir_key(dst)
    active_for_dst: list[dict[str, Any]] = []
    matched_mig_id: str | None = migration_id
    for r in ledger.get_migrations(limit=200):
        if str(r.get("status") or "") not in ("active_with_backup", "completed_backup_cleaned"):
            continue
        r_src = _normalize_dir_key(str(r.get("source_path") or ""))
        r_dst = _normalize_dir_key(str(r.get("target_path") or ""))
        if r_dst == dst_norm:
            active_for_dst.append(r)
        if not matched_mig_id and r_src == src_norm and r_dst == dst_norm:
            matched_mig_id = str(r["migration_id"])

    other_mig_refs = [
        r
        for r in active_for_dst
        if _normalize_dir_key(str(r.get("source_path") or "")) != src_norm
        and str(r.get("migration_id") or "") != str(matched_mig_id or "")
    ]
    is_managed = bool(matched_mig_id) or any(
        _normalize_dir_key(str(r.get("source_path") or "")) == src_norm for r in active_for_dst
    )
    shared = bool(other_mig_refs)
    if not shared:
        try:
            audit_res = audit_junction_links(switchboard, ledger, scan_data_migrated_roots=False)
            for lk in audit_res.get("links", []):
                if lk.get("status") != "healthy":
                    continue
                l_src = _normalize_dir_key(str(lk.get("source_path") or ""))
                l_tgt = _normalize_dir_key(str(lk.get("target_path") or ""))
                if l_tgt == dst_norm and l_src and l_src != src_norm:
                    shared = True
                    break
        except Exception:
            pass
    return is_managed, shared, matched_mig_id


def restore_junction_to_origin(
    source_path: str,
    target_path: str,
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    migration_id: str | None = None,
    keep_target_copy: bool | None = None,
    dry_run: bool = False,
    progress_cb: Callable[[str, int, int], None] | None = None,
) -> dict[str, Any]:
    """Copy migrated target_path data safely back to source_path, remove junction, and protect shared/unmanaged targets."""
    switchboard.require_module("c_drive_migrator", caller="local")
    src = _require_explicit_abs_path(source_path, "原 C 盘路径")
    dst = _require_explicit_abs_path(target_path, "目标盘数据路径")

    safety_src = check_path_safety(src, operation="migrate", risk=RiskLevel.L2)
    if not safety_src.allowed and not safety_src.is_reparse_point:
        raise PermissionError(safety_src.reason)
    if _normalize_dir_key(src) == _normalize_dir_key(dst):
        raise ValueError("原路径与目标路径不能相同")
    if not dst.exists() or not dst.is_dir() or is_reparse_point(dst):
        raise FileNotFoundError(f"目标盘真实数据目录不存在或异常: {dst}")
    if src.exists() and not is_reparse_point(src):
        raise RuntimeError(f"原位置 {src} 已存在普通实体文件夹而非软连接；请先在软连接巡检中使用合并修复。")

    blocking = _find_blocking_processes(src.name)
    if blocking:
        raise RuntimeError(f"检测到相关软件仍在运行 ({', '.join(blocking)})，请先关闭后再搬回原位")

    dst_bytes, dst_files, dst_trunc = _measure_path_size_bounded(dst, max_entries=200_000, time_budget_sec=12.0)
    src_drive, _ = os.path.splitdrive(os.path.abspath(str(src)))
    src_drive = (src_drive or "C:").upper()
    if os.name == "nt":
        vol = get_volume_info(src_drive)
        need_bytes = dst_bytes + 512 * 1024 * 1024
        if int(vol["free_bytes"]) < need_bytes:
            raise RuntimeError(
                f"{src_drive} 盘剩余空间不足（剩余 {vol['free_gb']} GB，搬回需留足至少 {round(need_bytes / (1024**3), 2)} GB 安全余量）"
            )

    if dry_run:
        return {
            "status": "dry_run",
            "source_path": str(src),
            "target_path": str(dst),
            "bytes_to_restore": dst_bytes,
            "file_count": dst_files,
        }

    if progress_cb:
        progress_cb(f"1/3 正在把数据从 {dst} 复制回 {src_drive} ...", 35, 100)
    ts = datetime.now().strftime("%Y%m%d_%H%M%S")
    tmp_restore = src.parent / f".restoring_{src.name}_{ts}"
    tmp_restore.mkdir(parents=True, exist_ok=True)
    creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)

    rc = subprocess.run(
        ["robocopy", str(dst), str(tmp_restore), "/E", "/COPY:DAT", "/XJ", "/R:1", "/W:1", "/NFL", "/NDL", "/NP"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        creationflags=creationflags,
    )
    if rc.returncode >= 8:
        shutil.rmtree(tmp_restore, ignore_errors=True)
        raise RuntimeError(f"从目标盘拷回数据失败 (robocopy={rc.returncode}): {rc.stdout[-400:]}")

    is_managed, is_shared_target, resolved_mig_id = _target_has_other_references(
        src,
        dst,
        switchboard,
        ledger,
        migration_id=migration_id,
    )
    # Default to keeping target copy if unmanaged or shared by any other junction/record;
    # never allow deleting/renaming a target still referenced by another junction.
    if keep_target_copy is None:
        effective_keep_target = (not is_managed) or is_shared_target
    else:
        effective_keep_target = bool(keep_target_copy) or is_shared_target

    if progress_cb:
        progress_cb("2/3 正在逐文件校验完整度并切回物理目录...", 80, 100)
    try:
        dst_files, dst_bytes = _verify_copied_tree_exact(dst, tmp_restore)
    except Exception:
        shutil.rmtree(tmp_restore, ignore_errors=True)
        raise

    if is_reparse_point(src):
        _remove_reparse_point(src)
    try:
        rename_path_with_retry(tmp_restore, src)
    except Exception:
        # Attempt to restore junction if rename failed
        if not src.exists():
            try:
                create_ntfs_junction(src, dst)
            except Exception:
                pass
        raise

    if progress_cb:
        progress_cb("3/3 正在安全释放旧目标盘副本...", 95, 100)
    if is_shared_target:
        target_note = "检测到仍有其它联接指向同一目标目录，已自动保留目标盘副本以免连带断链"
    elif not is_managed and effective_keep_target:
        target_note = "该联接无工具托管迁移记录，已默认保留目标盘原目录副本以确保安全"
    else:
        target_note = "已保留目标盘旧目录"

    if not effective_keep_target:
        rb = move_to_recycle_bin([dst], dry_run=False)
        rb_err = rb.get("error_code", 0) if isinstance(rb, dict) else 0
        if dst.exists() or rb_err != 0:
            # Never rename dst to .restored_old_* on failed/skipped Recycle Bin move!
            target_note = f"目标盘原目录未能移入回收站（已被占用或策略拦截），已原样保留在 {dst}，不作改名破坏引用"
        else:
            target_note = "原目标盘副本已安全移入 Windows 回收站"

    # Update ledger migration record if present
    target_mig_id = resolved_mig_id
    if target_mig_id:
        rec_old = ledger.get_migration(target_mig_id)
        if rec_old:
            ledger.save_migration(
                target_mig_id,
                rec_old["source_path"],
                rec_old["target_path"],
                rec_old["backup_path"],
                rec_old["bytes_copied"],
                "rolled_back",
            )

    ledger.record_operation(
        action="restore_junction_to_origin",
        target_path=str(src),
        bytes_affected=dst_bytes,
        risk_level="L2",
        status="ok",
        detail=f"from={dst}; {target_note}",
    )
    return {
        "status": "rolled_back",
        "restored_source": str(src),
        "target_path": str(dst),
        "bytes_restored": dst_bytes,
        "detail": f"已无损搬回原位：{src}（{target_note}）",
    }


def cleanup_migration_backup(migration_id: str, ledger: Ledger, *, dry_run: bool = False) -> dict[str, Any]:
    """Send `.bak_migrate_*` backup folder to Recycle Bin once the Junction is verified."""
    rec = ledger.get_migration(migration_id)
    if not rec:
        raise KeyError(f"未找到迁移记录: {migration_id}")
    if rec["status"] != "active_with_backup":
        raise RuntimeError(f"当前状态 ({rec['status']}) 不支持清理备份")

    src = Path(rec["source_path"])
    dst = Path(rec["target_path"])
    bak = Path(rec["backup_path"])

    if not is_reparse_point(src) or not dst.exists():
        raise RuntimeError("原路径联接点或目标目录异常，为防数据丢失拒绝清理备份！")
    rep_info = resolve_reparse_target(src)
    if rep_info.get("is_reparse"):
        rep_tgt = str(rep_info.get("target_path") or "")
        if not rep_tgt or _normalize_dir_key(rep_tgt) != _normalize_dir_key(dst):
            raise RuntimeError(f"原路径联接点指向 ({rep_tgt}) 与记录的目标目录 ({dst}) 不一致，拒绝清理备份！")

    if not bak.exists():
        ledger.save_migration(
            migration_id,
            rec["source_path"],
            rec["target_path"],
            rec["backup_path"],
            rec["bytes_copied"],
            "completed_backup_cleaned",
        )
        return {"migration_id": migration_id, "freed_bytes": 0, "status": "completed_backup_cleaned"}

    bak_bytes, bak_files, _bak_trunc = _measure_path_size_bounded(bak, max_entries=100_000, time_budget_sec=5.0)
    dst_bytes, dst_files, dst_trunc = _measure_path_size_bounded(dst, max_entries=100_000, time_budget_sec=5.0)
    if bak_files > 0 and (dst_files == 0 or (not dst_trunc and dst_files < max(1, int(bak_files * 0.9)))):
        raise RuntimeError(
            f"目标目录在用文件数异常（目标 {dst_files} vs 备份 {bak_files}），疑似部分工作文件已丢失或被去重误删，已阻止销毁备份！"
        )
    if bak_bytes > 0 and (dst_bytes == 0 or (not dst_trunc and dst_bytes < int(bak_bytes * 0.9))):
        raise RuntimeError(
            f"目标目录在用体积异常低于备份（目标 {dst_bytes}B vs 备份 {bak_bytes}B），已阻止销毁备份，请先核验目标数据！"
        )

    res = move_to_recycle_bin([bak], dry_run=dry_run)
    if dry_run:
        return {"migration_id": migration_id, "dry_run": True, "would_free_bytes": bak_bytes}

    if res.get("error_code", 0) != 0 or bak.exists():
        raise RuntimeError(f"移入回收站失败: {res}")

    ledger.save_migration(
        migration_id,
        rec["source_path"],
        rec["target_path"],
        rec["backup_path"],
        rec["bytes_copied"],
        "completed_backup_cleaned",
    )
    ledger.record_operation(
        action="cleanup_migration_backup",
        target_path=str(bak),
        bytes_affected=bak_bytes,
        risk_level="L2",
        status="ok",
        detail=f"migration_id={migration_id}",
    )
    return {
        "migration_id": migration_id,
        "freed_bytes": bak_bytes,
        "status": "completed_backup_cleaned",
    }


def apply_env_redirect(env_var: str, target_dir: str, ledger: Ledger) -> dict[str, Any]:
    """Set a user-level Windows environment variable safely and create target folder."""
    allowed_vars = {
        "UV_CACHE_DIR",
        "PIP_CACHE_DIR",
        "HF_HOME",
        "OLLAMA_MODELS",
        "NPM_CONFIG_CACHE",
        "CARGO_HOME",
        "GRADLE_USER_HOME",
    }
    var_clean = env_var.strip().upper()
    if var_clean not in allowed_vars:
        raise ValueError(f"仅允许设置受支持的安全重定向环境变量: {', '.join(sorted(allowed_vars))}")

    dst = Path(os.path.expandvars(target_dir.strip()))
    dst.mkdir(parents=True, exist_ok=True)
    os.environ[var_clean] = str(dst)

    if os.name == "nt":
        import winreg

        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Environment", 0, winreg.KEY_SET_VALUE) as key:
            winreg.SetValueEx(key, var_clean, 0, winreg.REG_SZ, str(dst))
        # Notify Explorer / new shells that user environment changed
        HWND_BROADCAST = 0xFFFF
        WM_SETTINGCHANGE = 0x001A
        ctypes.windll.user32.SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, "Environment", 2, 1000, None)

    ledger.record_operation(
        action="set_user_env_redirect",
        target_path=f"{var_clean}={dst}",
        bytes_affected=0,
        risk_level="L1",
        status="ok",
        detail="新打开的终端/软件将自动写入新路径",
    )
    return {"env_var": var_clean, "target_dir": str(dst), "status": "applied"}


_SOFTWARE_MIGRATION_CATALOG: list[dict[str, Any]] = [
    {
        "id": "wechat",
        "name": "微信 WeChat",
        "category": "社交与聊天",
        "keywords": ["wechat", "weixin", "xwechat", "微信"],
        "parts": [
            ("聊天记录与文件 (WeChat Files)", r"%USERPROFILE%\Documents\WeChat Files", "movable", "微信 3.x 聊天图片、文件与视频存储，关闭微信后可整目录无损搬家", None),
            ("新版微信数据 (xwechat_files)", r"%USERPROFILE%\Documents\xwechat_files", "movable", "微信 4.x 聊天与媒体目录，关闭微信后可无损搬到 E 盘", None),
            ("微信 Roaming 数据", r"%APPDATA%\Tencent\WeChat", "movable", "微信客户端配置与部分插件数据", None),
            ("新版微信 Local 数据", r"%LOCALAPPDATA%\Tencent\xwechat", "movable", "微信 4.x 运行日志与缓存", None),
        ],
    },
    {
        "id": "qq",
        "name": "QQ / TIM",
        "category": "社交与聊天",
        "keywords": ["tencent", "ntqq", "tim"],
        "parts": [
            ("QQ 文件数据 (Tencent Files)", r"%USERPROFILE%\Documents\Tencent Files", "movable", "QQ 接收文件与聊天图片大户", None),
            ("新版 QQ NT 数据", r"%APPDATA%\Tencent\NTQQ", "movable", "新版 QQ NT 消息与媒体缓存", None),
            ("QQ Roaming 数据", r"%APPDATA%\Tencent\QQ", "movable", "旧版 QQ 配置与媒体缓存", None),
        ],
    },
    {
        "id": "feishu",
        "name": "飞书 Feishu / Lark",
        "category": "办公与文档",
        "keywords": ["lark", "feishu", "larkshell", "飞书"],
        "parts": [
            ("飞书离线缓存 (aha)", r"%APPDATA%\LarkShell\aha", "movable", "飞书离线缓存，关闭飞书后可安全搬家或清理", None),
            ("飞书本地消息库 (sdk_storage)", r"%APPDATA%\LarkShell\sdk_storage", "movable", "飞书消息与附件索引存储", None),
        ],
    },
    {
        "id": "dingtalk",
        "name": "钉钉 DingTalk",
        "category": "办公与文档",
        "keywords": ["dingtalk", "钉钉"],
        "parts": [
            ("钉钉工作文件", r"%USERPROFILE%\Documents\DingTalk", "movable", "钉钉接收文件与缓存", None),
            ("钉钉运行数据", r"%APPDATA%\DingTalk", "movable", "钉钉客户端数据与缓存", None),
        ],
    },
    {
        "id": "jianying",
        "name": "剪映 JianyingPro",
        "category": "剪辑与创作",
        "keywords": ["jianying", "capcut", "剪映"],
        "parts": [
            ("剪映草稿与素材库 (User Data)", r"%LOCALAPPDATA%\JianyingPro\User Data", "movable", "剪映本地草稿工程与渲染缓存大户，搬去 E 盘后剪映照常识别草稿", None),
        ],
    },
    {
        "id": "chrome",
        "name": "Google Chrome",
        "category": "浏览器",
        "keywords": ["chrome"],
        "parts": [
            ("Chrome 用户数据 (User Data)", r"%LOCALAPPDATA%\Google\Chrome\User Data", "movable", "含扩展、缓存与 IndexedDB，完全关闭 Chrome 后可搬家", None),
        ],
    },
    {
        "id": "edge",
        "name": "Microsoft Edge",
        "category": "浏览器",
        "keywords": ["edge", "msedge"],
        "parts": [
            ("Edge 用户数据 (User Data)", r"%LOCALAPPDATA%\Microsoft\Edge\User Data", "movable", "Edge 浏览器配置与离线网页缓存，关闭 Edge 后可搬", None),
        ],
    },
    {
        "id": "quark",
        "name": "夸克浏览器 / 网盘",
        "category": "浏览器与网盘",
        "keywords": ["quark", "夸克"],
        "parts": [
            ("夸克 Local 数据", r"%LOCALAPPDATA%\Quark", "movable", "夸克缓存、离线内核与媒体存储", None),
            ("夸克 Roaming 数据", r"%APPDATA%\Quark", "movable", "夸克客户端配置与网盘元数据", None),
        ],
    },
    {
        "id": "baidunetdisk",
        "name": "百度网盘",
        "category": "浏览器与网盘",
        "keywords": ["baidunetdisk", "baidu", "百度网盘"],
        "parts": [
            ("百度网盘缓存与数据", r"%APPDATA%\baidu\BaiduNetdisk", "movable", "百度网盘本地索引与临时下载数据", None),
        ],
    },
    {
        "id": "steam",
        "name": "Steam 游戏平台",
        "category": "游戏平台",
        "keywords": ["steam", "valve"],
        "parts": [
            ("Steam 客户端与工坊", r"C:\Program Files (x86)\Steam\steamapps", "movable", "强烈建议直接在 Steam 设置新增 E 盘库文件夹移动游戏，也可搬迁", None),
            ("Steam 本地网页缓存", r"%LOCALAPPDATA%\Steam", "movable", "Steam 商店着色器与界面缓存", None),
        ],
    },
    {
        "id": "docker",
        "name": "Docker Desktop / WSL",
        "category": "开发与 AI",
        "keywords": ["docker"],
        "parts": [
            ("Docker 虚拟磁盘 (WSL vhdx)", r"%LOCALAPPDATA%\Docker\wsl", "movable", "镜像与容器虚拟磁盘，退出 Docker 后无损搬至 E 盘最省 C 盘", None),
        ],
    },
    {
        "id": "ollama",
        "name": "Ollama 本地大模型",
        "category": "开发与 AI",
        "keywords": ["ollama"],
        "parts": [
            ("Ollama 模型仓库", r"%USERPROFILE%\.ollama\models", "env_recommended", "建议设置 OLLAMA_MODELS 环境变量（可无损搬家或直接改未来存储盘）", "ollama"),
        ],
    },
    {
        "id": "huggingface",
        "name": "HuggingFace 模型缓存",
        "category": "开发与 AI",
        "keywords": ["huggingface", "transformers"],
        "parts": [
            ("HuggingFace 模型缓存", r"%USERPROFILE%\.cache\huggingface\hub", "env_recommended", "建议设置 HF_HOME 环境变量（可直接改存 E 盘或整目录搬家）", "huggingface"),
        ],
    },
    {
        "id": "uv_pip",
        "name": "Python 包缓存 (uv / pip)",
        "category": "开发与 AI",
        "keywords": ["python", "uv", "anaconda", "miniconda"],
        "parts": [
            ("uv 包缓存目录", r"%LOCALAPPDATA%\uv\cache", "env_recommended", "建议设置 UV_CACHE_DIR 环境变量改存 E 盘", "uv"),
            ("pip 下载缓存", r"%LOCALAPPDATA%\pip\Cache", "env_recommended", "建议设置 PIP_CACHE_DIR 环境变量改存 E 盘", "pip"),
        ],
    },
    {
        "id": "claude_dev",
        "name": "Claude / VS Code / Cursor / Postman",
        "category": "开发与 AI",
        "keywords": ["claude", "anthropic", "vscode", "cursor", "postman", "jetbrains"],
        "parts": [
            ("Claude 桌面版数据", r"%LOCALAPPDATA%\AnthropicClaude", "movable", "Claude 客户端与本地资源", None),
            ("Postman 工作区与程序", r"%LOCALAPPDATA%\Postman", "movable", "Postman 工作区数据与历史版本包", None),
            ("VS Code 配置与缓存", r"%APPDATA%\Code", "movable", "VS Code 插件缓存与工作区状态", None),
            ("VS Code 插件扩展", r"%USERPROFILE%\.vscode\extensions", "movable", "已安装的 VS Code 扩展包目录", None),
            ("Cursor 扩展与数据", r"%APPDATA%\Cursor", "movable", "Cursor 编辑器配置与缓存", None),
            ("JetBrains IDE 缓存", r"%LOCALAPPDATA%\JetBrains", "movable", "PyCharm / IDEA 索引与离线缓存", None),
        ],
    },
]

_GENERIC_APP_TOKENS = {
    "microsoft",
    "corporation",
    "corp",
    "inc",
    "ltd",
    "llc",
    "gmbh",
    "software",
    "windows",
    "app",
    "application",
    "client",
    "desktop",
    "helper",
    "update",
    "updater",
    "setup",
    "installer",
    "runtime",
    "driver",
    "service",
    "services",
    "tool",
    "tools",
    "launcher",
    "edition",
    "version",
    "x64",
    "x86",
    "win64",
    "win32",
    "user",
    "data",
    "files",
    "common",
    "program",
}


def _normalize_dir_key(path_str: str | Path) -> str:
    return os.path.abspath(os.path.expandvars(str(path_str))).rstrip("\\/").lower()


def _is_protected_install_root(loc: str) -> bool:
    norm = _normalize_dir_key(loc)
    p = Path(norm)
    if len(p.parts) < 3:
        return True
    blocked_exact = {
        r"c:\program files",
        r"c:\program files (x86)",
        r"c:\windows",
        r"c:\users",
        r"c:\programdata",
    }
    if norm in blocked_exact or norm.startswith("c:\\windows\\"):
        return True
    return False


def scan_installed_software_for_migration(
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    caller: str = "local",
    min_part_mb: int = 50,
    installed_programs_override: list[dict[str, Any]] | None = None,
    search_roots_override: dict[str, Path] | None = None,
    progress_cb: Callable[[int, int, str], None] | None = None,
    cancel_event: Any | None = None,
    time_budget_sec: float = 8.0,
) -> dict[str, Any]:
    """Detect installed software & C-drive folders, grouped by app with movable vs non-movable parts."""
    switchboard.require_module("c_drive_migrator", caller=caller)
    started_at = datetime.now()
    if progress_cb is not None:
        progress_cb(0, 1, "正在读取已安装软件列表...")
    cfg = switchboard.load()
    custom_presets = list(cfg.get("scope", {}).get("custom_migration_presets", []))
    min_bytes = max(0, int(min_part_mb)) * 1024 * 1024

    installed_programs = (
        list(installed_programs_override)
        if installed_programs_override is not None
        else list_installed_programs()
    )

    if search_roots_override is not None:
        search_roots = list(search_roots_override.items())
    else:
        search_roots = [
            ("文档目录 (Documents)", Path(os.path.expandvars(r"%USERPROFILE%\Documents"))),
            ("Local 数据 (AppData\\Local)", Path(os.path.expandvars(r"%LOCALAPPDATA%"))),
            ("Roaming 数据 (AppData\\Roaming)", Path(os.path.expandvars(r"%APPDATA%"))),
        ]

    # Collect existing top-level folders in user data roots without measuring yet.
    root_folders: list[dict[str, Any]] = []
    for root_label, root_dir in search_roots:
        if not root_dir.is_dir():
            continue
        try:
            entries = _iter_win32_entries(str(root_dir))
        except OSError:
            continue
        for ename, is_dir, _rep, _sz, _mt in entries:
            if not is_dir or ename.startswith("."):
                continue
            low_name = ename.lower()
            if low_name in _SKIP_AUTO_DISCOVER_NAMES or ".bak_migrate_" in low_name:
                continue
            full = root_dir / ename
            root_folders.append(
                {
                    "name": ename,
                    "root_label": root_label,
                    "path": os.path.abspath(str(full)),
                    "norm": _normalize_dir_key(full),
                    "tokens": _tokenize_app_name(ename) - _GENERIC_APP_TOKENS,
                }
            )

    active_migrations = {
        _normalize_dir_key(m["source_path"]): m
        for m in ledger.get_migrations(limit=60)
    }

    # Build deduplicated probe queue for all candidate folders so each path is measured once.
    probe_specs: dict[str, dict[str, Any]] = {}

    def _register_probe(raw_path: str, *, is_install_dir: bool = False) -> str | None:
        expanded = os.path.expandvars(str(raw_path).strip())
        if not expanded:
            return None
        abs_p = os.path.abspath(expanded)
        norm = _normalize_dir_key(abs_p)
        if norm not in probe_specs:
            probe_specs[norm] = {
                "path": abs_p,
                "norm": norm,
                "is_install_dir": is_install_dir,
            }
        return norm

    # 1) Register catalog paths
    for app in _SOFTWARE_MIGRATION_CATALOG:
        for _lbl, rpath, _mode, _hint, _env_key in app["parts"]:
            _register_probe(rpath, is_install_dir=False)

    # 2) Register custom presets
    for cp in custom_presets:
        if isinstance(cp, dict) and cp.get("path"):
            _register_probe(str(cp["path"]), is_install_dir=False)

    # 3) Register discovered user root folders
    for rf in root_folders:
        _register_probe(rf["path"], is_install_dir=False)

    # 4) Register C-drive install locations of installed programs (for transparency, marked install_dir_warn)
    for prog in installed_programs:
        loc = str(prog.get("install_location") or "").strip()
        if not loc or _is_protected_install_root(loc):
            continue
        drv = os.path.splitdrive(os.path.abspath(loc))[0].upper()
        if drv == "C:":
            _register_probe(loc, is_install_dir=True)

    def _measure_one(spec: dict[str, Any]) -> tuple[str, dict[str, Any] | None]:
        norm = spec["norm"]
        p = Path(spec["path"])
        exists = p.exists() or is_reparse_point(p)
        if not exists:
            return norm, None
        is_junc = is_reparse_point(p)
        if not is_junc and not p.is_dir():
            return norm, None
        if switchboard.is_path_excluded(p):
            return norm, None
        sz, files, trunc = (0, 0, False)
        if not is_junc:
            sz, files, trunc = _measure_path_size_bounded(p, max_entries=10_000, time_budget_sec=0.18)
        safety = check_path_safety(p, operation="migrate", risk=RiskLevel.L2)
        mig_rec = active_migrations.get(norm)
        return norm, {
            "path": spec["path"],
            "norm": norm,
            "exists": True,
            "is_junction": is_junc,
            "size_bytes": sz,
            "file_count": files,
            "truncated": trunc,
            "safe_for_migrate": safety.allowed,
            "safety_reason": safety.reason,
            "migration_status": mig_rec.get("status") if mig_rec else None,
        }

    measured: dict[str, dict[str, Any]] = {}
    specs_list = list(probe_specs.values())
    total_specs = len(specs_list)
    partial_scan = False
    if specs_list:
        done_specs = 0
        if progress_cb is not None:
            progress_cb(0, total_specs, f"开始测算 {total_specs} 个关联目录...")
        with ThreadPoolExecutor(max_workers=min(8, total_specs)) as pool:
            fut_map = {pool.submit(_measure_one, spec): spec for spec in specs_list}
            for fut in as_completed(fut_map):
                if cancel_event is not None and cancel_event.is_set():
                    partial_scan = True
                    break
                if (datetime.now() - started_at).total_seconds() > time_budget_sec:
                    partial_scan = True
                    break
                done_specs += 1
                try:
                    norm, res = fut.result()
                    if res is not None:
                        measured[norm] = res
                except Exception:
                    pass
                if progress_cb is not None:
                    spec_name = Path(fut_map[fut]["path"]).name or fut_map[fut]["path"]
                    progress_cb(done_specs, total_specs, spec_name)

    claimed_norms: set[str] = set()
    matched_prog_indices: set[int] = set()
    app_cards: list[dict[str, Any]] = []

    def _is_path_claimed(norm: str) -> bool:
        if norm in claimed_norms:
            return True
        prefix = norm + "\\"
        for cn in claimed_norms:
            if cn.startswith(prefix) or norm.startswith(cn + "\\"):
                return True
        return False

    def _is_updater_folder(folder_name: str) -> bool:
        low = folder_name.lower()
        return low.endswith("-updater") or low.endswith("_updater") or "squirrel" in low

    def _build_part_entry(
        label: str,
        raw_or_abs_path: str,
        mode: str,
        hint: str,
        env_key: str | None = None,
        *,
        preset_id: str | None = None,
        custom: bool = False,
    ) -> dict[str, Any] | None:
        norm = _normalize_dir_key(raw_or_abs_path)
        info = measured.get(norm)
        if not info:
            return None
        is_junc = info["is_junction"]
        sz = info["size_bytes"]
        if mode == "install_dir_warn":
            status = "already_migrated" if is_junc else "install_dir_warn"
            movable = False
        elif mode == "cache_cleanup_hint":
            status = "cache_cleanup_hint"
            movable = False
        elif is_junc:
            status = "already_migrated"
            movable = False
        elif mode == "env_recommended" and info["safe_for_migrate"]:
            status = "env_recommended"
            movable = True
        elif info["safe_for_migrate"]:
            status = "movable"
            movable = True
        else:
            status = "protected"
            movable = False

        env_meta = _ENV_REDIRECT_HINTS.get(env_key or "")
        best_drv = switchboard.best_migration_drive()
        return {
            "label": label,
            "path": info["path"],
            "norm": norm,
            "size_bytes": sz,
            "file_count": info["file_count"],
            "truncated": info["truncated"],
            "is_junction": is_junc,
            "status": status,
            "movable": movable,
            "hint": hint,
            "env_var": env_meta["env_var"] if env_meta else None,
            "env_example": env_meta["example"].replace("{DATA_DRIVE}", best_drv) if env_meta else None,
            "migration_status": info["migration_status"],
            "preset_id": preset_id,
            "custom": custom,
        }

    # Group 1: Curated catalog apps + linked installed Registry metadata
    for cat_app in _SOFTWARE_MIGRATION_CATALOG:
        keywords = set(cat_app["keywords"])
        matched_progs: list[dict[str, Any]] = []
        for idx, prog in enumerate(installed_programs):
            prog_toks = set(prog.get("tokens") or ())
            disp_low = str(prog.get("display_name") or "").lower()
            if (prog_toks & keywords) or any(k in disp_low for k in keywords):
                matched_progs.append(prog)
                matched_prog_indices.add(idx)

        parts: list[dict[str, Any]] = []
        for lbl, rpath, mode, hint, env_key in cat_app["parts"]:
            pe = _build_part_entry(lbl, rpath, mode, hint, env_key)
            if pe is None:
                continue
            if not pe["is_junction"] and pe["size_bytes"] < min_bytes:
                continue
            parts.append(pe)
            claimed_norms.add(pe["norm"])

        # Add install_location notice if installed on C: and >= 200 MB
        for prog in matched_progs:
            loc = str(prog.get("install_location") or "").strip()
            if not loc:
                continue
            lnorm = _normalize_dir_key(loc)
            if lnorm in claimed_norms:
                continue
            minfo = measured.get(lnorm)
            if minfo and (minfo["is_junction"] or minfo["size_bytes"] >= max(min_bytes, 200 * 1024 * 1024)):
                pe_inst = _build_part_entry(
                    f"程序安装本体 ({Path(loc).name})",
                    loc,
                    "install_dir_warn",
                    "程序本体目录不建议硬搬；请优先搬上方数据/缓存，或卸载重装到 E/D 盘",
                )
                if pe_inst:
                    parts.append(pe_inst)
                    claimed_norms.add(lnorm)

        if not parts:
            continue

        app_cards.append(
            {
                "id": cat_app["id"],
                "name": cat_app["name"],
                "category": cat_app["category"],
                "installed": bool(matched_progs),
                "source_kind": "catalog+registry" if matched_progs else "catalog_profile",
                "parts": parts,
            }
        )

    # Group 2: User custom migration presets
    custom_parts: list[dict[str, Any]] = []
    for cp in custom_presets:
        if not isinstance(cp, dict) or not cp.get("path"):
            continue
        pe = _build_part_entry(
            str(cp.get("name") or Path(str(cp["path"])).name or "自定义目录"),
            str(cp["path"]),
            "movable",
            str(cp.get("hint") or "用户补充的常见大户目录"),
            preset_id=str(cp.get("id") or ""),
            custom=True,
        )
        if pe:
            custom_parts.append(pe)
            claimed_norms.add(pe["norm"])
    if custom_parts:
        app_cards.append(
            {
                "id": "user_custom_presets",
                "name": "我补充的关注目录",
                "category": "自定义补充",
                "installed": True,
                "source_kind": "custom_preset",
                "parts": custom_parts,
            }
        )

    # Group 3: Dynamically match other installed Windows programs to large AppData/Documents folders
    for idx, prog in enumerate(installed_programs):
        if idx in matched_prog_indices:
            continue
        disp = str(prog.get("display_name") or "").strip()
        loc = str(prog.get("install_location") or "").strip()
        spec_toks = (_tokenize_app_name(disp) | _tokenize_app_name(Path(loc).name if loc else "")) - _GENERIC_APP_TOKENS
        if not spec_toks:
            continue

        matched_parts: list[dict[str, Any]] = []
        for rf in root_folders:
            if _is_path_claimed(rf["norm"]) or not rf["tokens"]:
                continue
            if not (spec_toks & rf["tokens"]):
                continue
            info = measured.get(rf["norm"])
            if not info or (not info["is_junction"] and info["size_bytes"] < min_bytes):
                continue
            if not info["safe_for_migrate"]:
                continue
            is_upd = _is_updater_folder(rf["name"])
            pe = _build_part_entry(
                f"{rf['name']} · {rf['root_label']}",
                rf["path"],
                "cache_cleanup_hint" if is_upd else "movable",
                "客户端升级安装包残留，去「智能瘦身」直接清理更省事，无需搬家" if is_upd else f"系统检测到已安装「{disp}」的 C 盘数据/缓存目录",
            )
            if pe:
                matched_parts.append(pe)
                claimed_norms.add(rf["norm"])

        if matched_parts:
            if loc:
                lnorm = _normalize_dir_key(loc)
                if lnorm not in claimed_norms:
                    minfo = measured.get(lnorm)
                    if minfo and (minfo["is_junction"] or minfo["size_bytes"] >= max(min_bytes, 200 * 1024 * 1024)):
                        pe_inst = _build_part_entry(
                            f"程序安装本体 ({Path(loc).name})",
                            loc,
                            "install_dir_warn",
                            "程序本体目录不建议硬搬；优先迁移上方用户数据目录",
                        )
                        if pe_inst:
                            matched_parts.append(pe_inst)
                            claimed_norms.add(lnorm)
            app_cards.append(
                {
                    "id": f"reg_{uuid.uuid5(uuid.NAMESPACE_DNS, disp.lower()).hex[:8]}",
                    "name": disp,
                    "category": "已识别软件",
                    "installed": True,
                    "source_kind": "registry_dynamic",
                    "parts": matched_parts,
                }
            )

    # Group 4: Standalone large AppData/Documents directories not claimed by any installed entry
    unclaimed_floor = max(min_bytes, 250 * 1024 * 1024)
    for rf in root_folders:
        if _is_path_claimed(rf["norm"]):
            continue
        info = measured.get(rf["norm"])
        if not info or not info["safe_for_migrate"]:
            continue
        if not info["is_junction"] and info["size_bytes"] < unclaimed_floor:
            continue
        is_upd = _is_updater_folder(rf["name"])
        pe = _build_part_entry(
            f"{rf['name']} ({rf['root_label']})",
            rf["path"],
            "cache_cleanup_hint" if is_upd else "movable",
            "软件升级安装包残留，建议去「智能瘦身」直接清理，无需搬家" if is_upd else f"自动发现的高占用目录，位于 {rf['root_label']}",
        )
        if pe:
            claimed_norms.add(rf["norm"])
            app_cards.append(
                {
                    "id": f"dir_{uuid.uuid5(uuid.NAMESPACE_DNS, rf['norm']).hex[:8]}",
                    "name": rf["name"],
                    "category": rf["root_label"],
                    "installed": False,
                    "source_kind": "profile_folder",
                    "parts": [pe],
                }
            )

    # Finalize metrics & sort
    recommended_count = 0
    total_movable_bytes = 0
    rec_floor = max(min_bytes, 500 * 1024 * 1024)
    driver_keywords = ("nvidia", "amd ", "radeon", "realtek", "intel ", "graphics driver")
    for card in app_cards:
        parts = card["parts"]
        parts.sort(key=lambda pt: (1 if pt["movable"] else 0, int(pt["size_bytes"])), reverse=True)
        mov_bytes = sum(int(pt["size_bytes"]) for pt in parts if pt["movable"] and not pt["is_junction"])
        tot_bytes = sum(int(pt["size_bytes"]) for pt in parts if not pt["is_junction"])
        migrated_cnt = sum(1 for pt in parts if pt["is_junction"])
        mov_cnt = sum(1 for pt in parts if pt["movable"] and not pt["is_junction"])
        card["movable_bytes"] = mov_bytes
        card["total_c_bytes"] = tot_bytes
        card["movable_part_count"] = mov_cnt
        card["already_migrated_count"] = migrated_cnt
        name_low = str(card["name"]).lower()
        is_driver = any(dk in name_low for dk in driver_keywords)
        card["recommended"] = (mov_bytes >= rec_floor and not is_driver) or card["source_kind"] == "custom_preset"
        if card["recommended"]:
            recommended_count += 1
        total_movable_bytes += mov_bytes

    app_cards.sort(
        key=lambda c: (
            1 if c["recommended"] else 0,
            int(c["movable_bytes"]),
            int(c["total_c_bytes"]),
        ),
        reverse=True,
    )
    elapsed_ms = round((datetime.now() - started_at).total_seconds() * 1000, 1)
    return {
        "apps": app_cards,
        "summary": {
            "total_apps": len(app_cards),
            "recommended_apps": recommended_count,
            "total_movable_bytes": total_movable_bytes,
            "elapsed_ms": elapsed_ms,
            "partial": partial_scan,
        },
        "env_statuses": get_env_redirect_statuses(switchboard.best_migration_drive()),
    }


_WINDOWS_COMPAT_JUNCTIONS = {
    "application data",
    "cookies",
    "local settings",
    "my documents",
    "nethood",
    "printhood",
    "recent",
    "sendto",
    "start menu",
    "templates",
    "all users",
    "default user",
}


def audit_junction_links(
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    caller: str = "local",
    extra_scan_roots: list[Path] | None = None,
    include_default_roots: bool = True,
    scan_data_migrated_roots: bool = True,
) -> dict[str, Any]:
    """Inspect ledger migrations, live junctions, broken/dangling links, and overwritten folders."""
    switchboard.require_module("c_drive_migrator", caller=caller)
    findings_map: dict[str, dict[str, Any]] = {}

    def _add_finding(src: Path, *, target_hint: str = "", origin: str = "live", migration_id: str | None = None, expected_migrated: bool = False) -> None:
        norm = _normalize_dir_key(src)
        if norm in findings_map:
            if migration_id and not findings_map[norm].get("migration_id"):
                findings_map[norm]["migration_id"] = migration_id
            return

        is_rep = is_reparse_point(src) if (src.exists() or is_reparse_point(src)) else False
        if is_rep:
            rep_info = resolve_reparse_target(src)
            tgt = rep_info.get("target_path") or target_hint
            tgt_exists = bool(tgt) and Path(tgt).exists()
            kind = rep_info.get("kind") or "junction"
            if tgt_exists:
                status = "healthy"
                advice = "跨盘联接正常工作；请勿手动删除目标盘目录，否则将导致断链。"
                if kind == "symlink":
                    advice = "当前使用的是软链接 (/D) 且目标有效；若遇到权限兼容性问题，可保持或改用 NTFS Junction (/J)。"
            else:
                status = "dangling_target_missing"
                advice = "⚠️ 失效断链！联接本身还在，但目标位置已丢失/改名或盘符变动。可重新指定目标位置重连，或移除无效空断链。"
            findings_map[norm] = {
                "source_path": str(src),
                "target_path": tgt,
                "kind": kind,
                "status": status,
                "origin": origin,
                "migration_id": migration_id,
                "target_exists": tgt_exists,
                "advice": advice,
            }
            return

        # Not a reparse point currently: check if ledger or data drive expects it to be migrated
        if not expected_migrated:
            return

        tgt_exists = bool(target_hint) and Path(target_hint).exists()
        if src.exists() and src.is_dir():
            src_sz, src_files, _ = _measure_path_size_bounded(src, max_entries=5_000, time_budget_sec=0.18)
            status = "overwritten_by_updater"
            advice = (
                f"⚠️ 原软连接已被覆盖为普通 C 盘文件夹（当前占 {round(src_sz / (1024 * 1024), 1)} MB / {src_files} 个文件），"
                "常见原因是软件更新或系统升级重设目录。可一键把新增文件合并回目标盘并重新恢复联接！"
            )
            findings_map[norm] = {
                "source_path": str(src),
                "target_path": target_hint,
                "kind": "overwritten_dir",
                "status": status,
                "origin": origin,
                "migration_id": migration_id,
                "target_exists": tgt_exists,
                "source_bytes": src_sz,
                "advice": advice,
            }
        elif tgt_exists:
            findings_map[norm] = {
                "source_path": str(src),
                "target_path": target_hint,
                "kind": "missing_link",
                "status": "target_orphan_only",
                "origin": origin,
                "migration_id": migration_id,
                "target_exists": True,
                "advice": "💡 原 C 盘路径已不存在（如重装系统后），但数据盘搬家文件夹仍在。可一键在原位重建联接恢复。",
            }

    # 1. Inspect migration records from ledger
    for rec in ledger.get_migrations(limit=100):
        if rec.get("status") not in ("active_with_backup", "completed_backup_cleaned"):
            continue
        _add_finding(
            Path(rec["source_path"]),
            target_hint=str(rec.get("target_path", "")),
            origin="ledger",
            migration_id=rec.get("migration_id"),
            expected_migrated=True,
        )

    # 2. Discover pre-existing user junctions / symlinks in common C-drive directories (depth <= 2)
    scan_roots: list[Path] = list(extra_scan_roots or [])
    if include_default_roots:
        scan_roots.extend(
            [
                Path(os.path.expandvars(r"%USERPROFILE%")),
                Path(os.path.expandvars(r"%USERPROFILE%\Documents")),
                Path(os.path.expandvars(r"%LOCALAPPDATA%")),
                Path(os.path.expandvars(r"%APPDATA%")),
            ]
        )

    visited_roots: set[str] = set()
    for rdir in scan_roots:
        if not rdir.is_dir():
            continue
        rnorm = _normalize_dir_key(rdir)
        if rnorm in visited_roots:
            continue
        visited_roots.add(rnorm)
        try:
            entries = _iter_win32_entries(str(rdir))
        except OSError:
            continue
        for ename, is_dir, is_rep, _sz, _mt in entries:
            if ename.lower() in _WINDOWS_COMPAT_JUNCTIONS:
                continue
            child = rdir / ename
            if is_rep:
                _add_finding(child, origin="live_scan", expected_migrated=False)
            elif is_dir and include_default_roots and ename.lower() in ("tencent", "google", "microsoft", "larkshell", "docker"):
                try:
                    for sub_name, _sdir, srep, _ssz, _smt in _iter_win32_entries(str(child)):
                        if srep:
                            _add_finding(child / sub_name, origin="live_scan", expected_migrated=False)
                except OSError:
                    pass

    # 3. Inspect <data_drive>\MigratedFromC\* for orphaned data folders whose C: link vanished
    if scan_data_migrated_roots and os.name == "nt":
        known_targets = {_normalize_dir_key(it["target_path"]) for it in findings_map.values() if it.get("target_path")}
        for drv in detect_fixed_drives():
            if drv.upper() == "C:":
                continue
            mig_dir = Path(f"{drv}\\MigratedFromC")
            if not mig_dir.is_dir():
                continue
            try:
                for ename, is_dir, _rep, _sz, _mt in _iter_win32_entries(str(mig_dir)):
                    if not is_dir:
                        continue
                    tpath = mig_dir / ename
                    if _normalize_dir_key(tpath) in known_targets:
                        continue
                    sz, _, _ = _measure_path_size_bounded(tpath, max_entries=3_000, time_budget_sec=0.12)
                    findings_map[_normalize_dir_key(tpath)] = {
                        "source_path": "",
                        "target_path": str(tpath),
                        "kind": "orphan_target",
                        "status": "target_orphan_only",
                        "origin": "data_drive",
                        "migration_id": None,
                        "target_exists": True,
                        "can_relink_directly": False,
                        "requires_source_path": True,
                        "target_bytes": sz,
                        "advice": f"数据盘存在独立搬家数据文件夹 ({ename})，当前未关联本机活跃 C 盘联接。如需重连必须先指定原 C 盘绝对路径。",
                    }
            except OSError:
                continue

    items = list(findings_map.values())
    status_order = {"dangling_target_missing": 0, "overwritten_by_updater": 1, "target_orphan_only": 2, "healthy": 3}
    items.sort(key=lambda x: status_order.get(x["status"], 9))
    broken_count = sum(1 for x in items if x["status"] != "healthy")
    return {
        "links": items,
        "summary": {
            "total": len(items),
            "healthy": sum(1 for x in items if x["status"] == "healthy"),
            "broken": broken_count,
        },
    }


def repair_junction_link(
    source_path: str,
    target_path: str,
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    mode: str = "relink_keep_target",
    conflict_policy: str = "abort",
    dry_run: bool = False,
) -> dict[str, Any]:
    """Repair a dangling, missing, or updater-overwritten NTFS Junction safely."""
    switchboard.require_module("c_drive_migrator", caller="local")
    src = _require_explicit_abs_path(source_path, "原 C 盘路径")
    dst = _require_explicit_abs_path(target_path, "修复目标路径") if str(target_path or "").strip() else None

    safety_src = check_path_safety(src, operation="migrate", risk=RiskLevel.L2)
    if not safety_src.allowed and not safety_src.is_reparse_point:
        raise PermissionError(safety_src.reason)

    if mode == "remove_dead_link":
        if not is_reparse_point(src):
            raise RuntimeError("该路径不是软连接/联接点，拒绝按空断链删除！")
        rep = resolve_reparse_target(src)
        if rep.get("target_exists"):
            raise RuntimeError("该联接指向的目标仍正常存在，为防误断请不要按无效断链移除！")
        if not dry_run:
            _remove_reparse_point(src)
            ledger.record_operation(
                action="remove_dead_junction",
                target_path=str(src),
                bytes_affected=0,
                risk_level="L2",
                status="ok",
                detail=f"missing_target={rep.get('target_path')}",
            )
        return {
            "status": "dry_run" if dry_run else "removed_dead_link",
            "mode": mode,
            "repaired": not dry_run,
            "source_path": str(src),
            "detail": f"已卸载失效死链: {src}",
        }

    if dst is None or not str(dst).strip() or not dst.exists() or not dst.is_dir():
        raise FileNotFoundError(f"修复目标目录不存在: {dst}")
    safety_dst = check_path_safety(dst, operation="migrate", risk=RiskLevel.L2)
    if not safety_dst.allowed:
        raise PermissionError(safety_dst.reason)
    if _normalize_dir_key(src) == _normalize_dir_key(dst):
        raise ValueError("原路径与目标路径不能相同")

    blocking = _find_blocking_processes(src.name)
    if blocking:
        raise RuntimeError(f"检测到相关软件仍在运行 ({', '.join(blocking)})，请先退出软件再修复联接")

    allowed_policies = {"abort", "keep_newer", "keep_both", "overwrite_target", "keep_target"}
    if conflict_policy not in allowed_policies:
        raise ValueError(f"不支持的冲突策略: {conflict_policy}")

    new_files: list[tuple[Path, Path, str]] = []
    identical_count = 0
    conflicts: list[dict[str, Any]] = []
    if src.exists() and src.is_dir() and not is_reparse_point(src) and mode == "merge_new_into_target":
        src_base = str(src)
        for dirpath, _dirnames, filenames in os.walk(src_base):
            if is_reparse_point(dirpath):
                continue
            rel_dir = os.path.relpath(dirpath, src_base)
            for fname in filenames:
                sf = Path(dirpath) / fname
                if is_reparse_point(sf):
                    continue
                rel = fname if rel_dir == "." else os.path.join(rel_dir, fname)
                df = dst / rel
                if not df.exists():
                    new_files.append((sf, df, rel))
                    continue
                try:
                    s_st = sf.stat()
                    d_st = df.stat()
                    if int(s_st.st_size) == int(d_st.st_size) and _sha256_file(sf) == _sha256_file(df):
                        identical_count += 1
                    else:
                        conflicts.append(
                            {
                                "rel_path": rel,
                                "source_file": str(sf),
                                "target_file": str(df),
                                "src_size": int(s_st.st_size),
                                "dst_size": int(d_st.st_size),
                                "src_mtime": float(s_st.st_mtime),
                                "dst_mtime": float(d_st.st_mtime),
                            }
                        )
                except OSError as exc:
                    conflicts.append(
                        {
                            "rel_path": rel,
                            "source_file": str(sf),
                            "target_file": str(df),
                            "error": str(exc),
                        }
                    )

    if dry_run:
        return {
            "status": "dry_run",
            "source_path": str(src),
            "target_path": str(dst),
            "mode": mode,
            "conflict_policy": conflict_policy,
            "new_files_count": len(new_files),
            "identical_count": identical_count,
            "conflicts": conflicts,
            "requires_conflict_choice": bool(conflicts),
        }

    if is_reparse_point(src):
        _remove_reparse_point(src)
    elif src.exists() and src.is_dir():
        if mode == "merge_new_into_target":
            if conflicts and conflict_policy == "abort":
                conflict_names = ", ".join(c["rel_path"] for c in conflicts[:5])
                raise RuntimeError(
                    f"合并检测到 {len(conflicts)} 个同路径但内容不同的冲突文件（如 {conflict_names}）；"
                    "为防静默覆盖丢失较新写入，已中止合并并完整保留双方文件。请选择「保留双份副本」或「保留较新版本」后再执行。"
                )

            copied_verify: list[tuple[Path, Path]] = []
            for sf, df, _rel in new_files:
                _copy2_writable(sf, df)
                copied_verify.append((sf, df))

            ts = datetime.now().strftime("%Y%m%d_%H%M%S")
            for c in conflicts:
                sf = Path(c["source_file"])
                df = Path(c["target_file"])
                if conflict_policy == "keep_both":
                    alt_name = f"{df.stem}.conflict_from_c_{ts}{df.suffix}"
                    alt_dst = df.parent / alt_name
                    counter = 1
                    while alt_dst.exists():
                        alt_dst = df.parent / f"{df.stem}.conflict_from_c_{ts}_{counter}{df.suffix}"
                        counter += 1
                    _copy2_writable(sf, alt_dst)
                    copied_verify.append((sf, alt_dst))
                elif conflict_policy == "overwrite_target":
                    _copy2_writable(sf, df)
                    copied_verify.append((sf, df))
                elif conflict_policy == "keep_newer":
                    if float(c.get("src_mtime", 0.0)) > float(c.get("dst_mtime", 0.0)):
                        _copy2_writable(sf, df)
                        copied_verify.append((sf, df))
                # keep_target explicitly leaves df untouched

            for sf, df in copied_verify:
                if not df.exists() or int(df.stat().st_size) != int(sf.stat().st_size):
                    raise RuntimeError(f"合并复制校验失败，已中止删除原目录以保护数据: {df}")

        recycle_res = move_to_recycle_bin([src], dry_run=False)
        if src.exists():
            raise RuntimeError(f"无法将已覆盖的旧目录安全移入回收站: {recycle_res}")

    src.parent.mkdir(parents=True, exist_ok=True)
    create_ntfs_junction(src, dst)

    ledger.record_operation(
        action="repair_junction",
        target_path=str(src),
        bytes_affected=0,
        risk_level="L2",
        status="ok",
        detail=f"mode={mode};policy={conflict_policy};conflicts={len(conflicts)};target={dst}",
    )
    return {
        "status": "repaired",
        "repaired": True,
        "source_path": str(src),
        "target_path": str(dst),
        "mode": mode,
        "conflict_policy": conflict_policy,
        "conflicts_resolved": len(conflicts),
        "new_files_merged": len(new_files),
        "detail": f"已重建软连接：{src} -> {dst}",
    }


_ANTIBLOAT_ENV_SPECS: list[dict[str, str]] = [
    {"key": "uv", "env_var": "UV_CACHE_DIR", "label": "uv Python 包缓存", "example": r"{DATA_DRIVE}\DevCache\uv-cache", "note": "官方环境变量，拦截几十 GB Python 轮子缓存"},
    {"key": "pip", "env_var": "PIP_CACHE_DIR", "label": "pip 安装缓存", "example": r"{DATA_DRIVE}\DevCache\pip-cache", "note": "官方环境变量，避免 C 盘 AppData 膨胀"},
    {"key": "npm", "env_var": "NPM_CONFIG_CACHE", "label": "npm 前端依赖缓存", "example": r"{DATA_DRIVE}\DevCache\npm-cache", "note": "官方环境变量，前端开发装机必备"},
    {"key": "huggingface", "env_var": "HF_HOME", "label": "HuggingFace 模型仓库", "example": r"{DATA_DRIVE}\AI_Models\huggingface", "note": "官方环境变量，防止大模型权重塞爆 C 盘"},
    {"key": "ollama", "env_var": "OLLAMA_MODELS", "label": "Ollama 本地模型库", "example": r"{DATA_DRIVE}\AI_Models\ollama", "note": "官方环境变量，本地大模型动辄 10~50 GB"},
    {"key": "cargo", "env_var": "CARGO_HOME", "label": "Rust Cargo 工具链与缓存", "example": r"{DATA_DRIVE}\DevCache\cargo", "note": "Rust 开发者装机防爆"},
    {"key": "gradle", "env_var": "GRADLE_USER_HOME", "label": "Gradle 构建缓存", "example": r"{DATA_DRIVE}\DevCache\gradle", "note": "Android / Java 开发者装机防爆"},
]

_PREMOUNT_JUNCTION_SPECS: list[dict[str, str]] = [
    {"id": "premount_wechat", "name": "微信默认文件 (WeChat Files)", "source": r"%USERPROFILE%\Documents\WeChat Files", "target_rel": r"TidyDrive_Data\WeChat Files", "hint": "聊天图片/视频/文档，装机预挂载后零迁移成本"},
    {"id": "premount_xwechat", "name": "新版微信 (xwechat_files)", "source": r"%USERPROFILE%\Documents\xwechat_files", "target_rel": r"TidyDrive_Data\xwechat_files", "hint": "微信 4.x 数据目录"},
    {"id": "premount_tencent", "name": "腾讯系 Roaming (微信/QQ)", "source": r"%APPDATA%\Tencent", "target_rel": r"TidyDrive_Data\Tencent", "hint": "微信/QQ 接收文件与配置"},
    {"id": "premount_jianying", "name": "剪映工程与缓存 (JianyingPro)", "source": r"%LOCALAPPDATA%\JianyingPro", "target_rel": r"TidyDrive_Data\JianyingPro", "hint": "剪映草稿、解码代理与素材缓存"},
    {"id": "premount_lark", "name": "飞书离线缓存 (LarkShell\\aha)", "source": r"%APPDATA%\LarkShell\aha", "target_rel": r"TidyDrive_Data\LarkShell_aha", "hint": "飞书图片与富文本离线缓存"},
]


def _resolve_best_target_drive(switchboard: Switchboard, target_drive: str | None = None) -> str:
    best = (target_drive or switchboard.best_migration_drive() or "D:").strip().rstrip("\\/").upper()
    if os.name == "nt" and not best.endswith(":"):
        best += ":"
    return best


def get_antibloat_preset_plan(
    switchboard: Switchboard,
    *,
    target_drive: str | None = None,
    caller: str = "local",
) -> dict[str, Any]:
    """Build a New-PC / Fresh-OS anti-bloat preset plan (env redirects + safe pre-mount junctions)."""
    switchboard.require_module("c_drive_migrator", caller=caller)
    best_drive = _resolve_best_target_drive(switchboard, target_drive)

    reg_vals: dict[str, str] = {}
    if os.name == "nt":
        try:
            import winreg

            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, r"Environment", 0, winreg.KEY_READ) as key:
                for spec in _ANTIBLOAT_ENV_SPECS:
                    try:
                        val, _ = winreg.QueryValueEx(key, spec["env_var"])
                        reg_vals[spec["env_var"]] = str(val)
                    except OSError:
                        pass
        except OSError:
            pass

    env_items: list[dict[str, Any]] = []
    for spec in _ANTIBLOAT_ENV_SPECS:
        var_name = spec["env_var"]
        cur = reg_vals.get(var_name) or os.environ.get(var_name, "")
        rec = spec["example"].replace("{DATA_DRIVE}", best_drive)
        env_items.append(
            {
                "key": spec["key"],
                "env_var": var_name,
                "label": spec["label"],
                "current_value": cur,
                "configured": bool(cur.strip()),
                "recommended_target": rec,
                "note": spec["note"],
            }
        )

    premount_items: list[dict[str, Any]] = []
    for spec in _PREMOUNT_JUNCTION_SPECS:
        src = Path(os.path.expandvars(spec["source"]))
        dst = Path(f"{best_drive}\\{spec['target_rel']}")
        if is_reparse_point(src):
            status = "already_linked"
            linked_to = resolve_reparse_target(src) or ""
        elif not src.exists():
            status = "ready_to_premount"
            linked_to = ""
        else:
            status = "needs_migration"
            linked_to = ""
        premount_items.append(
            {
                "id": spec["id"],
                "name": spec["name"],
                "source_path": str(src),
                "target_path": str(dst),
                "status": status,
                "linked_to": linked_to,
                "hint": spec["hint"],
            }
        )

    return {
        "target_drive": best_drive,
        "env_redirects": env_items,
        "premount_junctions": premount_items,
        "summary": {
            "unconfigured_env_count": sum(1 for e in env_items if not e["configured"]),
            "ready_premount_count": sum(1 for p in premount_items if p["status"] == "ready_to_premount"),
            "already_linked_count": sum(1 for p in premount_items if p["status"] == "already_linked"),
        },
    }


def apply_antibloat_preset(
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    target_drive: str | None = None,
    env_vars: list[str] | None = None,
    premount_ids: list[str] | None = None,
    dry_run: bool = False,
    caller: str = "local",
) -> dict[str, Any]:
    """One-click apply New-PC env redirects and pre-mount junctions for non-existent C: folders."""
    switchboard.require_module("c_drive_migrator", caller=caller)
    plan = get_antibloat_preset_plan(switchboard, target_drive=target_drive, caller=caller)
    best_drive = plan["target_drive"]

    wanted_envs = (
        {v.strip().upper() for v in env_vars if str(v).strip()}
        if env_vars is not None
        else {e["env_var"] for e in plan["env_redirects"] if not e["configured"]}
    )
    wanted_premounts = (
        {str(pid).strip() for pid in premount_ids if str(pid).strip()}
        if premount_ids is not None
        else set()
    )

    env_results: list[dict[str, Any]] = []
    for e in plan["env_redirects"]:
        if e["env_var"] not in wanted_envs:
            continue
        if dry_run:
            env_results.append({"env_var": e["env_var"], "target_dir": e["recommended_target"], "status": "dry_run"})
        else:
            res = apply_env_redirect(e["env_var"], e["recommended_target"], ledger)
            env_results.append(res)

    premount_results: list[dict[str, Any]] = []
    for p in plan["premount_junctions"]:
        if p["id"] not in wanted_premounts:
            continue
        src = Path(p["source_path"])
        dst = Path(p["target_path"])
        if p["status"] == "already_linked":
            premount_results.append({"id": p["id"], "source_path": str(src), "status": "already_linked"})
            continue
        if src.exists() or p["status"] != "ready_to_premount":
            premount_results.append({
                "id": p["id"],
                "source_path": str(src),
                "status": "skipped_existing_data",
                "detail": "原目录已存在数据，请使用「无损搬家」安全迁移",
            })
            continue
        if dry_run:
            premount_results.append({"id": p["id"], "source_path": str(src), "target_path": str(dst), "status": "dry_run"})
            continue
        src.parent.mkdir(parents=True, exist_ok=True)
        dst.mkdir(parents=True, exist_ok=True)
        create_ntfs_junction(src, dst)
        ledger.record_operation(
            action="premount_junction",
            target_path=str(src),
            bytes_affected=0,
            risk_level="L1",
            status="ok",
            detail=f"target={dst}",
        )
        premount_results.append({"id": p["id"], "source_path": str(src), "target_path": str(dst), "status": "premounted"})

    return {
        "target_drive": best_drive,
        "dry_run": dry_run,
        "env_results": env_results,
        "premount_results": premount_results,
        "applied_env_count": len(env_results),
        "applied_premount_count": sum(1 for r in premount_results if r.get("status") == "premounted"),
    }


_HOT_COLD_SPECS: list[dict[str, str]] = [
    {"id": "hc_steam", "category": "game", "name": "Steam 游戏库", "path": r"C:\Program Files (x86)\Steam\steamapps\common", "hint": "大型游戏可冷存到仓库盘，想玩时一键迁回高速盘"},
    {"id": "hc_epic", "category": "game", "name": "Epic Games 游戏库", "path": r"C:\Program Files\Epic Games", "hint": "几十 GB 游戏资源无损冷热互换"},
    {"id": "hc_ollama", "category": "ai_model", "name": "Ollama 本地模型", "path": r"%USERPROFILE%\.ollama\models", "hint": "本地 LLM 权重，推荐仓库盘冷存或设 OLLAMA_MODELS"},
    {"id": "hc_hf", "category": "ai_model", "name": "HuggingFace 模型缓存", "path": r"%USERPROFILE%\.cache\huggingface\hub", "hint": "大模型下载缓存，支持无损冷热盘互换"},
    {"id": "hc_comfyui", "category": "ai_model", "name": "ComfyUI 模型目录", "path": r"%USERPROFILE%\ComfyUI\models", "hint": "图像/视频生成模型权重"},
]


def get_hot_cold_presets(
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    target_drive: str | None = None,
    caller: str = "local",
) -> dict[str, Any]:
    """Inspect game libraries and AI model folders for lossless hot/cold drive swapping."""
    switchboard.require_module("c_drive_migrator", caller=caller)
    best_drive = _resolve_best_target_drive(switchboard, target_drive)
    items: list[dict[str, Any]] = []
    for spec in _HOT_COLD_SPECS:
        src = Path(os.path.expandvars(spec["path"]))
        exists = src.exists()
        linked = is_reparse_point(src) if exists else False
        linked_to = resolve_reparse_target(src) if linked else ""
        size_bytes = 0
        if exists and not linked:
            size_bytes, _, _ = _measure_path_size_bounded(src, max_entries=1500, time_budget_sec=0.25)
        state = "cold_linked" if linked else ("hot_local" if exists else "not_found")
        recommended_target = str(Path(f"{best_drive}\\TidyDrive_ColdStore\\{src.name}"))
        items.append(
            {
                "id": spec["id"],
                "category": spec["category"],
                "name": spec["name"],
                "source_path": str(src),
                "target_path": linked_to or recommended_target,
                "state": state,
                "linked": linked,
                "exists": exists,
                "size_bytes": size_bytes,
                "size_mb": round(size_bytes / (1024 * 1024), 1),
                "hint": spec["hint"],
            }
        )
    return {
        "best_cold_drive": best_drive,
        "items": items,
        "found_count": sum(1 for i in items if i["exists"]),
        "linked_count": sum(1 for i in items if i["linked"]),
    }
