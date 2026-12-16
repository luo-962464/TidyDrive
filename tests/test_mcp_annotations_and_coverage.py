"""Verify MCP ToolAnnotations compliance and full test reference coverage for every exposed tool."""

from __future__ import annotations

import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.mcp_server import APP_ONLY_META, McpServer
from disk_cleaner.service import DiskCleanerService

_EXPECTED_ANNOTATIONS: dict[str, tuple[bool, bool, bool, bool]] = {
    "open_disk_cleaner": (True, False, True, False),
    "get_drives_overview": (True, False, True, False),
    "get_storage_breakdown": (True, False, True, False),
    "get_space_timeline": (True, False, True, False),
    "scan_directory_tree": (True, False, True, False),
    "scan_known_caches": (True, False, True, False),
    "inspect_cache_children": (True, False, True, False),
    "search_local_files": (True, False, True, False),
    "scan_orphan_leftovers": (True, False, True, False),
    "find_duplicates": (True, False, True, False),
    "discover_migration_candidates": (True, False, True, False),
    "scan_software_migration_targets": (True, False, True, False),
    "inspect_migration_candidate": (True, False, True, False),
    "audit_junction_links": (True, False, True, False),
    "propose_cleanup_plan": (False, False, False, False),
    "execute_cleanup_plan": (False, True, False, False),
    "execute_cleanup_direct": (False, True, False, False),
    "execute_migration": (False, True, False, False),
    "rollback_migration": (False, True, False, False),
    "cleanup_migration_backup": (False, True, False, False),
    "apply_env_redirect": (False, False, True, False),
    "empty_recycle_bin": (False, True, False, False),
    "get_settings": (True, False, True, False),
    "update_settings": (False, False, True, False),
    "reset_settings": (False, True, True, False),
    "test_engine": (True, False, True, False),
    "get_history": (True, False, True, False),
}


class McpAnnotationsAndCoverageTests(unittest.TestCase):
    def test_all_mcp_tools_declare_complete_boolean_annotations(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            drv = Path(root).drive.upper() if os.name == "nt" else "/"
            if drv:
                sb.set_allowed_drives([drv])
            svc = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=root / "ledger.db"))
            mcp = McpServer(service=svc)

            resp = mcp.handle_request({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})
            tools = resp["result"]["tools"]
            by_name = {t["name"]: t for t in tools}
            self.assertEqual(set(by_name.keys()), set(_EXPECTED_ANNOTATIONS.keys()))

            for tname, expected in _EXPECTED_ANNOTATIONS.items():
                ann = by_name[tname].get("annotations")
                self.assertIsInstance(ann, dict, f"Missing annotations on {tname}")
                ro, dest, idem, open_w = expected
                self.assertIs(ann.get("readOnlyHint"), ro, f"{tname}.readOnlyHint")
                self.assertIs(ann.get("destructiveHint"), dest, f"{tname}.destructiveHint")
                self.assertIs(ann.get("idempotentHint"), idem, f"{tname}.idempotentHint")
                self.assertIs(ann.get("openWorldHint"), open_w, f"{tname}.openWorldHint")
                self.assertTrue(str(ann.get("title", "")).strip(), f"{tname}.title")

            # Verify caller="model" hides app-only destructive tools cleanly
            model_resp = mcp.handle_request(
                {"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {"caller": "model"}}
            )
            model_tools = model_resp["result"]["tools"]
            self.assertTrue(all(t.get("_meta") != APP_ONLY_META for t in model_tools))
            model_names = {t["name"] for t in model_tools}
            for pub in (
                "open_disk_cleaner",
                "get_drives_overview",
                "get_storage_breakdown",
                "get_space_timeline",
                "scan_directory_tree",
                "scan_known_caches",
                "inspect_cache_children",
                "search_local_files",
                "scan_orphan_leftovers",
                "find_duplicates",
                "discover_migration_candidates",
                "scan_software_migration_targets",
                "inspect_migration_candidate",
                "audit_junction_links",
                "propose_cleanup_plan",
            ):
                self.assertIn(pub, model_names)

    def test_dispatch_explicit_coverage_for_all_public_and_app_tools(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cache_dir = root / "CacheSample"
            cache_dir.mkdir()
            sample = cache_dir / "temp.log"
            sample.write_bytes(b"T" * 1024)
            rules_p = root / "rules.json"
            rules_p.write_text('{"rules": []}', encoding="utf-8")

            sb = Switchboard(settings_path=root / "settings.json")
            drv = Path(root).drive.upper() if os.name == "nt" else "/"
            if drv:
                sb.set_allowed_drives([drv])
            svc = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=root / "ledger.db"), rules_path=rules_p)
            mcp = McpServer(service=svc)

            # Exercise core public MCP tools explicitly
            self.assertIn("structuredContent", mcp._dispatch_tool("open_disk_cleaner", {}))
            self.assertIn("structuredContent", mcp._dispatch_tool("get_drives_overview", {}))
            with mock.patch(
                "disk_cleaner.modules.drive_insight.get_storage_breakdown",
                return_value={"volume": {"drive": drv or "C:"}, "segments": []},
            ):
                self.assertIn("structuredContent", mcp._dispatch_tool("get_storage_breakdown", {"drive": drv or "C:"}))
            self.assertIn("structuredContent", mcp._dispatch_tool("get_space_timeline", {"drive": drv or "C:"}))
            self.assertIn("structuredContent", mcp._dispatch_tool("scan_directory_tree", {"path": str(root)}))
            self.assertIn("structuredContent", mcp._dispatch_tool("scan_known_caches", {}))
            self.assertIn("structuredContent", mcp._dispatch_tool("inspect_cache_children", {"path": str(cache_dir)}))
            svc.local_index.replace_drive_index(
                drv or "C:",
                [(str(sample), sample.name, str(cache_dir), 0, 1024, 1.0, "dev_ai")],
                source="test",
                elapsed_ms=1.0,
            )
            self.assertIn("structuredContent", mcp._dispatch_tool("search_local_files", {"query": "temp", "drive": drv or "C:"}))
            with mock.patch("disk_cleaner.modules.cache_auditor._collect_installed_app_tokens", return_value=set()):
                self.assertIn("structuredContent", mcp._dispatch_tool("scan_orphan_leftovers", {"min_size_mb": 1}))
            self.assertIn("structuredContent", mcp._dispatch_tool("find_duplicates", {"target_dirs": [str(root)], "min_size_mb": 1}))
            with mock.patch("disk_cleaner.modules.migrator.discover_migration_candidates", return_value={"candidates": []}), mock.patch(
                "disk_cleaner.modules.migrator.scan_installed_software_for_migration", return_value={"apps": [], "summary": {}}
            ), mock.patch("disk_cleaner.modules.migrator.audit_junction_links", return_value={"links": [], "summary": {}}):
                self.assertIn("structuredContent", mcp._dispatch_tool("discover_migration_candidates", {}))
                self.assertIn("structuredContent", mcp._dispatch_tool("scan_software_migration_targets", {"min_part_mb": 50}))
                self.assertIn("structuredContent", mcp._dispatch_tool("audit_junction_links", {}))
            self.assertIn("structuredContent", mcp._dispatch_tool("inspect_migration_candidate", {"source_path": str(cache_dir)}))

            plan = mcp._dispatch_tool(
                "propose_cleanup_plan",
                {"items": [{"path": str(sample), "module": "system_app_cache", "risk": "L1", "action": "clean_file"}]},
            )
            self.assertIn("structuredContent", plan)
            plan_id = plan["structuredContent"]["plan_id"]

            # Exercise app-only tools explicitly with valid UI token
            tok = mcp._app_session_token
            self.assertIn("structuredContent", mcp._dispatch_tool("get_settings", {"_app_token": tok}))
            self.assertIn("structuredContent", mcp._dispatch_tool("update_settings", {"patch": {"ui": {"theme": "dark"}}, "_app_token": tok}))
            self.assertIn("structuredContent", mcp._dispatch_tool("test_engine", {"engine_id": "win32_native", "_app_token": tok}))
            self.assertIn("structuredContent", mcp._dispatch_tool("get_history", {"limit": 10, "_app_token": tok}))
            self.assertIn(
                "structuredContent",
                mcp._dispatch_tool("execute_cleanup_plan", {"plan_id": plan_id, "dry_run": True, "_app_token": tok}),
            )
            self.assertIn(
                "structuredContent",
                mcp._dispatch_tool(
                    "execute_cleanup_direct",
                    {"items": [{"path": str(sample), "module": "system_app_cache", "risk": "L1", "action": "clean_file"}], "dry_run": True, "_app_token": tok},
                ),
            )
            with mock.patch("disk_cleaner.modules.migrator.apply_env_redirect", return_value={"ok": True}), mock.patch(
                "disk_cleaner.core.guardrails.empty_recycle_bin", return_value={"dry_run": True}
            ):
                self.assertIn(
                    "structuredContent",
                    mcp._dispatch_tool("apply_env_redirect", {"env_var": "UV_CACHE_DIR", "target_dir": str(root / "uv"), "_app_token": tok}),
                )
                self.assertIn(
                    "structuredContent",
                    mcp._dispatch_tool("empty_recycle_bin", {"dry_run": True, "_app_token": tok}),
                )
            self.assertIn("structuredContent", mcp._dispatch_tool("reset_settings", {"_app_token": tok}))


if __name__ == "__main__":
    unittest.main()
