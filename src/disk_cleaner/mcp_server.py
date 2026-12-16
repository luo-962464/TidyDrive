"""Zero-dependency MCP stdio server with dynamic Switchboard filtering and MCP App UI."""

from __future__ import annotations

import hmac
import io
import json
import secrets
import sys
from pathlib import Path
from typing import Any

from .core.switchboard import ModuleDisabledError
from .service import DiskCleanerService

APP_URI = "ui://tidydrive/app.html"
UI_META_INLINE = {"ui": {"resourceUri": APP_URI}}
UI_META_PANE = {
    "ui": {"resourceUri": APP_URI},
    "com.google.antigravity/ui": {
        "entrypoints": [
            {"type": "aux_pane", "title": "TidyDrive"},
            {"type": "global", "title": "TidyDrive"},
        ]
    },
}
APP_ONLY_META = {"ui": {"visibility": ["app"]}}
_APP_ONLY_TOOLS = frozenset(
    {
        "execute_cleanup_plan",
        "execute_cleanup_direct",
        "execute_migration",
        "rollback_migration",
        "cleanup_migration_backup",
        "apply_env_redirect",
        "empty_recycle_bin",
        "get_settings",
        "update_settings",
        "reset_settings",
        "test_engine",
        "get_history",
    }
)


def _load_ui_html() -> str:
    ui_path = Path(__file__).resolve().parent / "ui" / "index.html"
    return ui_path.read_text(encoding="utf-8")


def _tool_catalog(service: DiskCleanerService) -> list[dict[str, Any]]:
    cfg = service.get_settings()
    if not cfg.get("mcp", {}).get("enabled", False):
        return []

    sw = service.switchboard
    tools: list[dict[str, Any]] = [
        {
            "name": "open_disk_cleaner",
            "title": "打开多盘清理与空间开关面板",
            "description": "Open the interactive TidyDrive & Switchboard panel.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
            "annotations": {
                "title": "Open TidyDrive Panel",
                "readOnlyHint": True,
                "destructiveHint": False,
                "idempotentHint": True,
                "openWorldHint": False,
            },
            "_meta": UI_META_PANE,
        }
    ]

    if sw.is_module_allowed("drive_insight", caller="mcp_read"):
        tools.extend(
            [
                {
                    "name": "get_drives_overview",
                    "description": "Get free/used capacity, health alerts, snapshot deltas, and scan engine status across fixed drives.",
                    "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
                    "annotations": {
                        "title": "Get Drives Overview",
                        "readOnlyHint": True,
                        "destructiveHint": False,
                        "idempotentHint": True,
                        "openWorldHint": False,
                    },
                },
                {
                    "name": "get_storage_breakdown",
                    "description": "Get Apple-style category storage breakdown and NTFS USN Journal status for a drive.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {"drive": {"type": "string", "default": "C:"}},
                        "additionalProperties": False,
                    },
                    "annotations": {
                        "title": "Get Storage Breakdown",
                        "readOnlyHint": True,
                        "destructiveHint": False,
                        "idempotentHint": True,
                        "openWorldHint": False,
                    },
                },
                {
                    "name": "get_space_timeline",
                    "description": "Get historical drive free/used snapshots and top directory size deltas (Space Time Machine / Dashcam).",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "drive": {"type": "string", "default": "C:"},
                            "compare_snapshot_id": {"type": "integer"},
                        },
                        "additionalProperties": False,
                    },
                    "annotations": {
                        "title": "Get Space Timeline",
                        "readOnlyHint": True,
                        "destructiveHint": False,
                        "idempotentHint": True,
                        "openWorldHint": False,
                    },
                },
                {
                    "name": "scan_directory_tree",
                    "description": "Run a bounded directory and large-file hotspot scan on an allowed path (e.g. C:\\ or E:\\).",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "path": {"type": "string", "description": "Directory or drive path to inspect, e.g. C:\\"},
                            "max_depth": {"type": "integer", "default": 3},
                            "top_n": {"type": "integer", "default": 20},
                            "min_file_mb": {"type": "integer", "default": 50},
                        },
                        "required": ["path"],
                        "additionalProperties": False,
                    },
                    "annotations": {
                        "title": "Scan Directory Tree",
                        "readOnlyHint": True,
                        "destructiveHint": False,
                        "idempotentHint": True,
                        "openWorldHint": False,
                    },
                },
            ]
        )

    if sw.is_module_allowed("system_app_cache", caller="mcp_read") or sw.is_module_allowed(
        "dev_ai_cache", caller="mcp_read"
    ):
        tools.extend(
            [
                {
                    "name": "scan_known_caches",
                    "description": "Scan Windows temp, update downloads, Lark/Quark/Jianying/browser caches, npm/uv/pip/AI models, and AI client caches.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "modules_filter": {
                                "type": "array",
                                "items": {"type": "string"},
                                "description": "Optional module IDs: system_app_cache, dev_ai_cache, c_drive_migrator",
                            },
                            "drives": {
                                "type": "array",
                                "items": {"type": "string"},
                                "description": "Optional drives to scan, e.g. [\"C:\", \"E:\"]",
                            },
                            "min_age_days": {
                                "type": "number",
                                "default": 0,
                                "description": "Optional Storage-Sense TTL cutoff in days (e.g. 7 or 30): only measure files older than this many days.",
                            },
                        },
                        "additionalProperties": False,
                    },
                    "annotations": {
                        "title": "Scan Known Caches",
                        "readOnlyHint": True,
                        "destructiveHint": False,
                        "idempotentHint": True,
                        "openWorldHint": False,
                    },
                },
                {
                    "name": "inspect_cache_children",
                    "description": "List largest direct child entries inside a specific cache directory (read-only).",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "path": {"type": "string"},
                            "top_n": {"type": "integer", "default": 25},
                            "min_age_days": {"type": "number", "default": 0},
                            "only_installers": {"type": "boolean", "default": False},
                        },
                        "required": ["path"],
                        "additionalProperties": False,
                    },
                    "annotations": {
                        "title": "Inspect Cache Children",
                        "readOnlyHint": True,
                        "destructiveHint": False,
                        "idempotentHint": True,
                        "openWorldHint": False,
                    },
                },
            ]
        )

    if sw.is_module_allowed("drive_insight", caller="mcp_read"):
        tools.append(
            {
                "name": "search_local_files",
                "description": "Search indexed files and folders across allowed drives using the built-in local index / $MFT engine without external tools.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "default": ""},
                        "drive": {"type": "string"},
                        "min_size_mb": {"type": "number", "default": 0},
                        "ext": {"type": "string"},
                        "limit": {"type": "integer", "default": 50},
                    },
                    "additionalProperties": False,
                },
                "annotations": {
                    "title": "Search Local Files",
                    "readOnlyHint": True,
                    "destructiveHint": False,
                    "idempotentHint": True,
                    "openWorldHint": False,
                },
            }
        )

    if sw.is_module_allowed("system_app_cache", caller="mcp_read"):
        tools.append(
            {
                "name": "scan_orphan_leftovers",
                "description": "Detect large AppData folders whose matching software appears uninstalled (conservative L2 review candidates, read-only).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "min_size_mb": {"type": "integer", "default": 20},
                    },
                    "additionalProperties": False,
                },
                "annotations": {
                    "title": "Scan Orphan App Leftovers",
                    "readOnlyHint": True,
                    "destructiveHint": False,
                    "idempotentHint": True,
                    "openWorldHint": False,
                },
            }
        )

    if sw.is_module_allowed("duplicate_finder", caller="mcp_read"):
        tools.append(
            {
                "name": "find_duplicates",
                "description": "Find exact duplicate large files using czkawka BLAKE3 or 3-stage SHA-256 with optional reference-drive protection.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target_dirs": {"type": "array", "items": {"type": "string"}},
                        "reference_dirs": {"type": "array", "items": {"type": "string"}},
                        "min_size_mb": {"type": "integer", "default": 10},
                    },
                    "required": ["target_dirs"],
                    "additionalProperties": False,
                },
                "annotations": {
                    "title": "Find Duplicate Files",
                    "readOnlyHint": True,
                    "destructiveHint": False,
                    "idempotentHint": True,
                    "openWorldHint": False,
                },
            }
        )

    if sw.is_module_allowed("c_drive_migrator", caller="mcp_read"):
        tools.extend(
            [
                {
                    "name": "discover_migration_candidates",
                    "description": "Discover builtin, user-preset, and large C-drive AppData folders suitable for migration.",
                    "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
                    "annotations": {
                        "title": "Discover Migration Candidates",
                        "readOnlyHint": True,
                        "destructiveHint": False,
                        "idempotentHint": True,
                        "openWorldHint": False,
                    },
                },
                {
                    "name": "scan_software_migration_targets",
                    "description": "Detect installed Windows software and break down their C-drive folders into movable data/cache parts vs non-movable install directories.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "min_part_mb": {"type": "integer", "default": 50},
                        },
                        "additionalProperties": False,
                    },
                    "annotations": {
                        "title": "Scan Software Migration Targets",
                        "readOnlyHint": True,
                        "destructiveHint": False,
                        "idempotentHint": True,
                        "openWorldHint": False,
                    },
                },
                {
                    "name": "inspect_migration_candidate",
                    "description": "Run 5-point safety pre-flight checks for migrating a C-drive folder to E: or F: via env-redirect or NTFS junction.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "source_path": {"type": "string"},
                            "target_drive": {"type": "string", "default": "E:"},
                        },
                        "required": ["source_path"],
                        "additionalProperties": False,
                    },
                    "annotations": {
                        "title": "Inspect Migration Candidate",
                        "readOnlyHint": True,
                        "destructiveHint": False,
                        "idempotentHint": True,
                        "openWorldHint": False,
                    },
                },
                {
                    "name": "audit_junction_links",
                    "description": "Inspect existing Windows NTFS junctions and symlinks for broken targets or updater-overwritten folders.",
                    "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False},
                    "annotations": {
                        "title": "Audit NTFS Junction Links",
                        "readOnlyHint": True,
                        "destructiveHint": False,
                        "idempotentHint": True,
                        "openWorldHint": False,
                    },
                },
            ]
        )

    any_propose = any(
        sw.is_module_allowed(m, caller="mcp_propose")
        for m in ("system_app_cache", "dev_ai_cache", "duplicate_finder", "c_drive_migrator")
    )
    if any_propose:
        tools.append(
            {
                "name": "propose_cleanup_plan",
                "title": "提交交互式清理确认清单",
                "description": "Create a single-use cleanup review plan and render the interactive confirmation UI. Never deletes files by itself.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "items": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "path": {"type": "string"},
                                    "name": {"type": "string"},
                                    "module": {"type": "string"},
                                    "risk": {"type": "string"},
                                    "action": {"type": "string"},
                                    "size_bytes": {"type": "integer"},
                                    "reason": {"type": "string"},
                                },
                                "required": ["path"],
                            },
                        }
                    },
                    "required": ["items"],
                    "additionalProperties": False,
                },
                "annotations": {
                    "title": "Propose Cleanup Plan",
                    "readOnlyHint": False,
                    "destructiveHint": False,
                    "idempotentHint": False,
                    "openWorldHint": False,
                },
                "_meta": UI_META_INLINE,
            }
        )

    # App-only tools (hidden from model via visibility=["app"]; callable only by the MCP App UI)
    tools.extend(
        [
            {
                "name": "execute_cleanup_plan",
                "description": "App-only: execute user-confirmed cleanup plan into Recycle Bin.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "plan_id": {"type": "string"},
                        "selected_paths": {"type": "array", "items": {"type": "string"}},
                        "dry_run": {"type": "boolean", "default": False},
                    },
                    "required": ["plan_id"],
                },
                "annotations": {
                    "title": "Execute Cleanup Plan",
                    "readOnlyHint": False,
                    "destructiveHint": True,
                    "idempotentHint": False,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "execute_cleanup_direct",
                "description": "App-only: move user-selected cache items directly to Recycle Bin.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "items": {"type": "array", "items": {"type": "object"}},
                        "dry_run": {"type": "boolean", "default": False},
                    },
                    "required": ["items"],
                },
                "annotations": {
                    "title": "Execute Direct Cleanup",
                    "readOnlyHint": False,
                    "destructiveHint": True,
                    "idempotentHint": False,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "execute_migration",
                "description": "App-only: run 5-step robocopy + mklink /J migration.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "source_path": {"type": "string"},
                        "target_path": {"type": "string"},
                    },
                    "required": ["source_path", "target_path"],
                },
                "annotations": {
                    "title": "Execute Junction Migration",
                    "readOnlyHint": False,
                    "destructiveHint": True,
                    "idempotentHint": False,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "rollback_migration",
                "description": "App-only: roll back a Junction migration using backup ledger.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"migration_id": {"type": "string"}},
                    "required": ["migration_id"],
                },
                "annotations": {
                    "title": "Rollback Junction Migration",
                    "readOnlyHint": False,
                    "destructiveHint": True,
                    "idempotentHint": False,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "cleanup_migration_backup",
                "description": "App-only: send .bak_migrate_* backup to Recycle Bin after verifying migration.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "migration_id": {"type": "string"},
                        "dry_run": {"type": "boolean", "default": False},
                    },
                    "required": ["migration_id"],
                },
                "annotations": {
                    "title": "Cleanup Migration Backup",
                    "readOnlyHint": False,
                    "destructiveHint": True,
                    "idempotentHint": False,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "apply_env_redirect",
                "description": "App-only: configure user-level cache environment variable redirect.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "env_var": {"type": "string"},
                        "target_dir": {"type": "string"},
                    },
                    "required": ["env_var", "target_dir"],
                },
                "annotations": {
                    "title": "Apply Environment Redirect",
                    "readOnlyHint": False,
                    "destructiveHint": False,
                    "idempotentHint": True,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "empty_recycle_bin",
                "description": "App-only: permanently empty Windows Recycle Bin after explicit user confirmation.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "drive": {"type": "string"},
                        "dry_run": {"type": "boolean", "default": False},
                    },
                },
                "annotations": {
                    "title": "Empty Recycle Bin",
                    "readOnlyHint": False,
                    "destructiveHint": True,
                    "idempotentHint": False,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "get_settings",
                "description": "App-only: read current switchboard settings.",
                "inputSchema": {"type": "object", "properties": {}},
                "annotations": {
                    "title": "Get Settings",
                    "readOnlyHint": True,
                    "destructiveHint": False,
                    "idempotentHint": True,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "update_settings",
                "description": "App-only: update module/engine/MCP/UI toggles.",
                "inputSchema": {"type": "object", "properties": {"patch": {"type": "object"}}},
                "annotations": {
                    "title": "Update Settings",
                    "readOnlyHint": False,
                    "destructiveHint": False,
                    "idempotentHint": True,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "reset_settings",
                "description": "App-only: reset settings back to defaults.",
                "inputSchema": {"type": "object", "properties": {}},
                "annotations": {
                    "title": "Reset Settings",
                    "readOnlyHint": False,
                    "destructiveHint": True,
                    "idempotentHint": True,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "test_engine",
                "description": "App-only: verify connectivity/path for an engine adapter.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "engine_id": {"type": "string"},
                        "overrides": {"type": "object"},
                    },
                    "required": ["engine_id"],
                },
                "annotations": {
                    "title": "Test Engine Health",
                    "readOnlyHint": True,
                    "destructiveHint": False,
                    "idempotentHint": True,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
            {
                "name": "get_history",
                "description": "App-only: list operation & migration audit logs.",
                "inputSchema": {"type": "object", "properties": {"limit": {"type": "integer", "default": 50}}},
                "annotations": {
                    "title": "Get Operation History",
                    "readOnlyHint": True,
                    "destructiveHint": False,
                    "idempotentHint": True,
                    "openWorldHint": False,
                },
                "_meta": APP_ONLY_META,
            },
        ]
    )
    return tools


class McpServer:
    """Minimal spec-compliant MCP JSON-RPC 2.0 handler."""

    def __init__(self, service: DiskCleanerService | None = None) -> None:
        self.service = service or DiskCleanerService()
        # Ephemeral per-server UI session token so raw LLM callers cannot bypass app-only tool gating.
        self._app_session_token = secrets.token_urlsafe(24)

    def _render_app_html(self) -> str:
        html = _load_ui_html()
        meta_tag = f'<meta name="tidydrive-app-token" content="{self._app_session_token}" />'
        if "<head>" in html:
            return html.replace("<head>", f"<head>\n  {meta_tag}", 1)
        return meta_tag + "\n" + html

    def handle_request(self, msg: dict[str, Any]) -> dict[str, Any] | None:
        method = msg.get("method")
        req_id = msg.get("id")
        params = msg.get("params") or {}

        # Notifications have no id and expect no reply.
        if req_id is None:
            return None

        try:
            if method == "initialize":
                result = {
                    "protocolVersion": params.get("protocolVersion", "2024-11-05"),
                    "capabilities": {
                        "tools": {"listChanged": True},
                        "resources": {"subscribe": False, "listChanged": False},
                    },
                    "serverInfo": {"name": "tidydrive", "version": "0.1.0"},
                }
                return {"jsonrpc": "2.0", "id": req_id, "result": result}

            if method == "ping":
                return {"jsonrpc": "2.0", "id": req_id, "result": {}}

            if method == "tools/list":
                tools = _tool_catalog(self.service)
                if str(params.get("caller", "")).strip().lower() == "model":
                    tools = [t for t in tools if t.get("_meta") != APP_ONLY_META]
                return {"jsonrpc": "2.0", "id": req_id, "result": {"tools": tools}}

            if method == "resources/list":
                return {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "resources": [
                            {
                                "uri": APP_URI,
                                "name": "TidyDrive Interactive Panel",
                                "mimeType": "text/html;profile=mcp-app",
                            }
                        ]
                    },
                }

            if method == "resources/read":
                uri = params.get("uri")
                if uri != APP_URI:
                    return self._error(req_id, -32602, f"Unknown resource URI: {uri}")
                return {
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "contents": [
                            {
                                "uri": APP_URI,
                                "mimeType": "text/html;profile=mcp-app",
                                "text": self._render_app_html(),
                                "_meta": {"ui": {"prefersBorder": False}},
                            }
                        ]
                    },
                }

            if method == "tools/call":
                name = str(params.get("name", ""))
                args = params.get("arguments") or {}
                tool_res = self._dispatch_tool(name, args)
                return {"jsonrpc": "2.0", "id": req_id, "result": tool_res}

            return self._error(req_id, -32601, f"Method not found: {method}")
        except ModuleDisabledError as exc:
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "isError": True,
                    "content": [{"type": "text", "text": str(exc)}],
                },
            }
        except Exception as exc:
            return {
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "isError": True,
                    "content": [{"type": "text", "text": f"Execution error: {exc}"}],
                },
            }

    def _dispatch_tool(self, name: str, raw_args: dict[str, Any]) -> dict[str, Any]:
        args = dict(raw_args or {})
        supplied_token = str(args.pop("_app_token", "") or "")
        cfg = self.service.get_settings()
        if not cfg.get("mcp", {}).get("enabled", False):
            raise ModuleDisabledError("MCP 总开关已关闭，请在桌面软件开关面板启用 MCP 桥接。")
        if name in _APP_ONLY_TOOLS and not hmac.compare_digest(supplied_token, self._app_session_token):
            raise ModuleDisabledError("安全拒绝：该高风险或配置变更工具仅限交互式界面人工确认调用，AI 模型不得直接绕过调用。")

        data: dict[str, Any]
        if name == "open_disk_cleaner":
            data = {
                "settings": self.service.switchboard.sanitize_for_mcp(cfg),
                "overview": self.service.get_drives_overview(caller="mcp_read")
                if self.service.switchboard.is_module_allowed("drive_insight", caller="mcp_read")
                else None,
            }
        elif name == "get_drives_overview":
            data = self.service.get_drives_overview(caller="mcp_read")
        elif name == "get_storage_breakdown":
            data = self.service.get_storage_breakdown(str(args.get("drive", "C:")), caller="mcp_read")
        elif name == "get_space_timeline":
            cid = args.get("compare_snapshot_id")
            data = self.service.get_space_timeline(
                str(args.get("drive", "C:")),
                compare_snapshot_id=int(cid) if cid is not None else None,
                caller="mcp_read",
            )
        elif name == "search_local_files":
            data = self.service.search_builtin_files(
                str(args.get("query", "")),
                drive=args.get("drive"),
                min_size_mb=float(args.get("min_size_mb", 0) or 0),
                ext=args.get("ext"),
                limit=int(args.get("limit", 50) or 50),
                caller="mcp_read",
            )
        elif name == "scan_directory_tree":
            data = self.service.scan_directory_tree(
                str(args["path"]),
                caller="mcp_read",
                max_depth=int(args.get("max_depth", 3)),
                top_n=int(args.get("top_n", 20)),
                min_file_mb=int(args.get("min_file_mb", 50)),
            )
        elif name == "scan_known_caches":
            data = self.service.scan_known_caches(
                caller="mcp_read",
                modules_filter=args.get("modules_filter"),
                drive_filters=args.get("drives"),
                min_age_days=float(args.get("min_age_days", 0) or 0),
            )
        elif name == "inspect_cache_children":
            data = self.service.inspect_cache_children(
                str(args["path"]),
                caller="mcp_read",
                top_n=int(args.get("top_n", 25)),
                min_age_days=float(args.get("min_age_days", 0) or 0),
                only_installers=bool(args.get("only_installers", False)),
            )
        elif name == "scan_orphan_leftovers":
            data = self.service.scan_orphan_leftovers(
                caller="mcp_read",
                min_size_mb=int(args.get("min_size_mb", 20) or 20),
            )
        elif name == "find_duplicates":
            data = self.service.find_duplicates(
                list(args["target_dirs"]),
                reference_dirs=args.get("reference_dirs"),
                min_size_mb=int(args.get("min_size_mb", 10)),
                caller="mcp_read",
            )
        elif name == "discover_migration_candidates":
            data = self.service.discover_migration_candidates(caller="mcp_read")
        elif name == "scan_software_migration_targets":
            data = self.service.scan_software_for_migration(
                caller="mcp_read",
                min_part_mb=int(args.get("min_part_mb", 50) or 50),
            )
        elif name == "inspect_migration_candidate":
            data = self.service.inspect_migration_candidate(
                str(args["source_path"]),
                target_drive=args.get("target_drive"),
                caller="mcp_read",
            )
        elif name == "audit_junction_links":
            data = self.service.audit_junction_links(caller="mcp_read")
        elif name == "propose_cleanup_plan":
            data = self.service.propose_cleanup_plan(list(args.get("items", [])), source="mcp")
        elif name == "execute_cleanup_plan":
            data = self.service.execute_cleanup_plan(
                str(args["plan_id"]),
                selected_paths=args.get("selected_paths"),
                dry_run=bool(args.get("dry_run", False)),
            )
        elif name == "execute_cleanup_direct":
            data = self.service.execute_cleanup_direct(
                list(args.get("items", [])),
                dry_run=bool(args.get("dry_run", False)),
            )
        elif name == "execute_migration":
            data = self.service.execute_migration(str(args["source_path"]), str(args["target_path"]))
        elif name == "rollback_migration":
            data = self.service.rollback_migration(str(args["migration_id"]))
        elif name == "cleanup_migration_backup":
            data = self.service.cleanup_migration_backup(
                str(args["migration_id"]),
                dry_run=bool(args.get("dry_run", False)),
            )
        elif name == "apply_env_redirect":
            data = self.service.apply_env_redirect(str(args["env_var"]), str(args["target_dir"]))
        elif name == "empty_recycle_bin":
            data = self.service.empty_recycle_bin(
                drive=args.get("drive"),
                dry_run=bool(args.get("dry_run", False)),
            )
        elif name == "get_settings":
            data = self.service.get_settings()
        elif name == "update_settings":
            data = self.service.update_settings(dict(args.get("patch", {})))
        elif name == "reset_settings":
            data = self.service.reset_settings()
        elif name == "test_engine":
            data = self.service.test_engine(str(args["engine_id"]), args.get("overrides"))
        elif name == "get_history":
            data = self.service.get_history(limit=int(args.get("limit", 50)))
        else:
            raise KeyError(f"Unknown tool: {name}")

        summary_text = json.dumps(data, ensure_ascii=False, indent=2)
        return {
            "content": [{"type": "text", "text": summary_text}],
            "structuredContent": data,
        }

    @staticmethod
    def _error(req_id: Any, code: int, message: str) -> dict[str, Any]:
        return {"jsonrpc": "2.0", "id": req_id, "error": {"code": code, "message": message}}


def run_stdio_server(service: DiskCleanerService | None = None) -> None:
    """Run MCP JSON-RPC server over UTF-8 stdio."""
    stdin = io.TextIOWrapper(sys.stdin.buffer, encoding="utf-8", errors="replace")
    stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", write_through=True)
    server = McpServer(service)

    for raw_line in stdin:
        line = raw_line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError as exc:
            resp = {"jsonrpc": "2.0", "id": None, "error": {"code": -32700, "message": str(exc)}}
            stdout.write(json.dumps(resp, ensure_ascii=False) + "\n")
            stdout.flush()
            continue

        reply = server.handle_request(msg)
        if reply is not None:
            stdout.write(json.dumps(reply, ensure_ascii=False) + "\n")
            stdout.flush()


def main() -> None:
    run_stdio_server()


if __name__ == "__main__":
    main()
