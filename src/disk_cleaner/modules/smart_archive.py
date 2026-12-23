"""Smart folder archiving (Downloads/Desktop) and privacy-redacted diagnostic report export."""

from __future__ import annotations

import os
import re
import shutil
from collections import defaultdict
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from ..core.guardrails import is_reparse_point
from ..core.ledger import Ledger
from ..core.switchboard import Switchboard

_CATEGORY_RULES: list[tuple[str, set[str]]] = [
    ("安装包", {".exe", ".msi", ".msix", ".msixbundle", ".appx", ".dmg", ".pkg"}),
    ("压缩包", {".zip", ".7z", ".rar", ".tar", ".gz", ".xz", ".bz2", ".iso"}),
    ("文档资料", {".pdf", ".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".txt", ".md", ".csv", ".epub"}),
    ("图片视频", {".jpg", ".jpeg", ".png", ".gif", ".webp", ".bmp", ".svg", ".mp4", ".mkv", ".mov", ".avi", ".webm", ".mp3", ".wav", ".flac"}),
    ("代码与数据", {".py", ".js", ".ts", ".json", ".yaml", ".yml", ".sql", ".db", ".sqlite", ".xml", ".html", ".css", ".ipynb"}),
]

_EXT_TO_CAT: dict[str, str] = {
    ext: cat for cat, exts in _CATEGORY_RULES for ext in exts
}


def _classify_archive_file(name: str) -> str:
    ext = os.path.splitext(name)[1].lower()
    return _EXT_TO_CAT.get(ext, "其它")


def _unique_dest_path(dst: Path) -> Path:
    if not dst.exists():
        return dst
    stem = dst.stem
    suffix = dst.suffix
    parent = dst.parent
    for idx in range(1, 1000):
        candidate = parent / f"{stem} ({idx}){suffix}"
        if not candidate.exists():
            return candidate
    raise RuntimeError(f"无法为归档文件生成不冲突的目标名称: {dst}")


def preview_smart_archive(
    target_dir: str | Path,
    switchboard: Switchboard,
    *,
    min_age_days: float = 0.0,
) -> dict[str, Any]:
    """Preview organizing top-level files in Downloads/Desktop into tidy category subfolders."""
    root = Path(os.path.expandvars(str(target_dir).strip()))
    if not root.exists() or not root.is_dir():
        raise FileNotFoundError(f"目标目录不存在: {root}")
    if os.name == "nt" and not switchboard.is_drive_allowed(str(root)):
        raise PermissionError(f"目标目录不在允许盘符范围: {root}")
    if is_reparse_point(root):
        raise PermissionError("目标目录本身是软连接，跳过智能归档")

    cutoff_ts = (datetime.now(timezone.utc).timestamp() - max(0.0, float(min_age_days)) * 86400.0) if min_age_days > 0 else None
    skip_names = {"desktop.ini", "thumbs.db", ".ds_store"}

    plan_items: list[dict[str, Any]] = []
    by_category: dict[str, dict[str, Any]] = defaultdict(lambda: {"category": "", "count": 0, "bytes": 0})
    total_bytes = 0

    with os.scandir(root) as it:
        for entry in it:
            try:
                if not entry.is_file(follow_symlinks=False):
                    continue
                if entry.name.lower() in skip_names or entry.name.startswith("."):
                    continue
                st = entry.stat(follow_symlinks=False)
                if cutoff_ts is not None and st.st_mtime > cutoff_ts:
                    continue
                ep = Path(entry.path)
                if switchboard.is_path_excluded(ep):
                    continue
                cat = _classify_archive_file(entry.name)
                dst = root / cat / entry.name
                plan_items.append(
                    {
                        "source_path": str(ep),
                        "dest_path": str(dst),
                        "name": entry.name,
                        "category": cat,
                        "size_bytes": int(st.st_size),
                    }
                )
                bucket = by_category[cat]
                bucket["category"] = cat
                bucket["count"] += 1
                bucket["bytes"] += int(st.st_size)
                total_bytes += int(st.st_size)
            except OSError:
                continue

    categories = sorted(by_category.values(), key=lambda x: x["bytes"], reverse=True)
    return {
        "target_dir": str(root),
        "total_files": len(plan_items),
        "total_bytes": total_bytes,
        "categories": categories,
        "items": plan_items[:200],
    }


def execute_smart_archive(
    target_dir: str | Path,
    switchboard: Switchboard,
    ledger: Ledger,
    *,
    categories: list[str] | None = None,
    min_age_days: float = 0.0,
    dry_run: bool = False,
) -> dict[str, Any]:
    """Move top-level files into category subfolders without overwriting existing files."""
    preview = preview_smart_archive(target_dir, switchboard, min_age_days=min_age_days)
    wanted = {str(c).strip() for c in categories} if categories else None
    moved: list[dict[str, str]] = []
    skipped: list[dict[str, str]] = []
    moved_bytes = 0

    for item in preview["items"]:
        cat = item["category"]
        if wanted is not None and cat not in wanted:
            continue
        src = Path(item["source_path"])
        dst_dir = Path(preview["target_dir"]) / cat
        dst = _unique_dest_path(dst_dir / src.name)
        if dry_run:
            moved.append({"source": str(src), "dest": str(dst), "category": cat})
            moved_bytes += int(item["size_bytes"])
            continue
        try:
            dst_dir.mkdir(parents=True, exist_ok=True)
            shutil.move(str(src), str(dst))
            moved.append({"source": str(src), "dest": str(dst), "category": cat})
            moved_bytes += int(item["size_bytes"])
            ledger.record_operation(
                action="smart_archive",
                target_path=str(src),
                bytes_affected=int(item["size_bytes"]),
                risk_level="L1",
                status="ok",
                detail=f"dest={dst}",
            )
        except OSError as exc:
            skipped.append({"source": str(src), "reason": str(exc)})

    return {
        "target_dir": preview["target_dir"],
        "dry_run": dry_run,
        "moved_count": len(moved),
        "skipped_count": len(skipped),
        "moved_bytes": moved_bytes,
        "moved": moved[:100],
        "skipped": skipped[:50],
    }


def _redact_user_path(raw: str) -> str:
    if not raw:
        return ""
    return re.sub(r"([A-Za-z]:\\Users\\)[^\\/\r\n]+", r"\1<USER>", raw)


def build_redacted_diagnostic_report(
    overview: dict[str, Any],
    *,
    breakdown: dict[str, Any] | None = None,
    links_audit: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Generate a privacy-redacted Markdown storage health report safe to share publicly."""
    now_str = datetime.now().strftime("%Y-%m-%d %H:%M")
    lines: list[str] = [
        f"# TidyDrive 磁盘健康体检单（脱敏版 · {now_str}）",
        "",
        "> 本报告已自动隐去 Windows 用户名与隐私文件明细，可安全用于求助或归档。",
        "",
        "## 1. 磁盘空间概览",
        "| 盘符 | 总容量 | 已用 | 可用 | 状态 |",
        "| --- | ---: | ---: | ---: | --- |",
    ]
    for d in overview.get("drives") or []:
        warn = "⚠️ 空间偏低" if d.get("low_space_warning") else "✅ 正常"
        lines.append(
            f"| {d.get('drive')} | {d.get('total_gb')} GB | {d.get('used_pct')}% | {d.get('free_gb')} GB | {warn} |"
        )

    if breakdown and breakdown.get("segments"):
        vol = breakdown.get("volume") or {}
        lines.extend(["", f"## 2. {vol.get('drive', 'C:')} 空间分布摘要"])
        for seg in breakdown.get("segments") or []:
            gb = round(int(seg.get("bytes", 0)) / (1024**3), 2)
            lines.append(f"- **{seg.get('label', seg.get('id'))}**：{gb} GB（{seg.get('pct', 0)}%）")
        rec_gb = round(int(breakdown.get("reclaimable_bytes", 0)) / (1024**3), 2)
        if rec_gb > 0:
            lines.append(f"- **可安全清理缓存预估**：约 {rec_gb} GB")

    if links_audit is not None:
        items = links_audit.get("links") or links_audit.get("items") or []
        broken = sum(1 for x in items if x.get("status") not in ("ok", "healthy"))
        lines.extend([
            "",
            "## 3. 软连接 / Junction 健康状态",
            f"- 共巡检 **{len(items)}** 处联接，异常/需关注 **{broken}** 处。",
        ])

    report_md = _redact_user_path("\n".join(lines)) + "\n"
    return {
        "generated_at": now_str,
        "redacted": True,
        "markdown": report_md,
        "filename": f"TidyDrive_体检单_{datetime.now().strftime('%Y%m%d_%H%M')}.md",
    }
