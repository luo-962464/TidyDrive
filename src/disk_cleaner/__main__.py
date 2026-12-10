"""CLI entry point for TidyDrive desktop app, MCP server, and diagnostics."""

from __future__ import annotations

import argparse
import json
import sys

from .app import launch_desktop_app
from .mcp_server import run_stdio_server
from .service import DiskCleanerService


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="tidydrive", description="TidyDrive · 磁盘轻收纳 — 多盘空间治理与 C 盘无损清理助手")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--app", action="store_true", help="启动独立桌面窗口模式 (默认)")
    group.add_argument("--web", action="store_true", help="启动本地网页版模式")
    group.add_argument("--mcp", action="store_true", help="启动内置 MCP stdio 服务端")
    group.add_argument("--diagnose", action="store_true", help="只读输出当前盘符与缓存体检 JSON")
    parser.add_argument("--port", type=int, default=None, help="指定本地 HTTP 端口")
    parser.add_argument("--no-open", action="store_true", help="仅启动服务，不自动弹窗")
    args = parser.parse_args(argv)

    if args.mcp:
        run_stdio_server()
        return 0

    if args.diagnose:
        svc = DiskCleanerService()
        report = {
            "overview": svc.get_drives_overview(caller="local"),
            "caches": svc.scan_known_caches(caller="local"),
        }
        sys.stdout.buffer.write((json.dumps(report, ensure_ascii=False, indent=2) + "\n").encode("utf-8"))
        return 0

    launch_desktop_app(
        port=args.port,
        app_window=not args.web,
        open_browser=not args.no_open,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
