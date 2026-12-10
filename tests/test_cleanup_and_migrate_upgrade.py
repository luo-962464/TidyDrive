import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core import guardrails
from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard, default_project_root
from disk_cleaner.mcp_server import McpServer
from disk_cleaner.modules.cache_auditor import inspect_cache_children, open_in_explorer, scan_known_caches
from disk_cleaner.modules.migrator import get_env_redirect_statuses
from disk_cleaner.service import DiskCleanerService


class CleanupAndMigrateUpgradeTests(unittest.TestCase):
    def test_rules_windows_integrity_and_l3_never_cleanable(self) -> None:
        rules_file = default_project_root() / "config" / "rules_windows.json"
        data = json.loads(rules_file.read_text(encoding="utf-8"))
        rules = data.get("rules", [])
        self.assertGreaterEqual(len(rules), 30)
        ids = [r["id"] for r in rules]
        self.assertEqual(len(ids), len(set(ids)), "Duplicate rule IDs found in rules_windows.json")
        for r in rules:
            if r.get("risk") == "L3":
                self.assertFalse(
                    str(r.get("action", "")).startswith("clean"),
                    f"L3 rule {r['id']} must never have clean* action",
                )

    def test_recycle_bin_stats_and_dry_run_empty(self) -> None:
        stats = guardrails.get_recycle_bin_stats(["C:"])
        self.assertIn("total_bytes", stats)
        self.assertIn("total_items", stats)

        dry = guardrails.empty_recycle_bin(dry_run=True)
        self.assertTrue(dry["dry_run"])
        self.assertIn("would_free_bytes", dry)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = DiskCleanerService(
                switchboard=Switchboard(settings_path=root / "settings.json"),
                ledger=Ledger(db_path=root / "ledger.db"),
            )
            with (
                mock.patch("disk_cleaner.core.guardrails.empty_recycle_bin", return_value={"dry_run": False, "drive": "ALL", "freed_bytes": 4096, "removed_items": 3}),
            ):
                res = svc.empty_recycle_bin(dry_run=False)
            self.assertEqual(res["freed_bytes"], 4096)
            hist = svc.get_history(limit=10)
            self.assertTrue(any(op["action"] == "empty_recycle_bin" for op in hist["operations"]))

    def test_inspect_cache_children_and_exclusions(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            cache_dir = root / "app_cache"
            sub_big = cache_dir / "big_sub"
            sub_skip = cache_dir / "keep_sub"
            sub_big.mkdir(parents=True)
            sub_skip.mkdir(parents=True)
            (sub_big / "chunk.bin").write_bytes(b"X" * 8192)
            (cache_dir / "medium.log").write_bytes(b"Y" * 2048)
            (sub_skip / "secret.dat").write_bytes(b"Z" * 16384)

            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            sb.update({"scope": {"custom_exclusions": [str(sub_skip)]}})

            res = inspect_cache_children(str(cache_dir), sb, top_n=10)
            names = [c["name"] for c in res["children"]]
            self.assertNotIn("keep_sub", names)
            self.assertEqual(names[:2], ["big_sub", "medium.log"])
            self.assertTrue(res["children"][0]["cleanable"])

            # scan_known_caches includes category & summary stats cleanly
            rules_path = root / "rules.json"
            rules_path.write_text(
                json.dumps(
                    {
                        "rules": [
                            {
                                "id": "test_cache",
                                "module": "system_app_cache",
                                "name": "Test App",
                                "path": str(cache_dir),
                                "risk": "L1",
                                "action": "clean_children",
                                "reason": "test",
                            }
                        ]
                    }
                ),
                encoding="utf-8",
            )
            scan = scan_known_caches(sb, rules_path=rules_path)
            self.assertIn("summary", scan)
            self.assertEqual(scan["items"][0]["category"], "app")
            self.assertEqual(scan["summary"]["l1_count"], 1)

    def test_migration_presets_discovery_and_open_explorer_guard(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            custom_folder = root / "MyBigAssets"
            custom_folder.mkdir()
            (custom_folder / "pack.bin").write_bytes(b"M" * 4096)

            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            svc = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=root / "ledger.db"))

            added = svc.add_migration_preset("我的资源包", str(custom_folder), "自定义大目录")
            self.assertEqual(len(added["presets"]), 1)
            pid = added["presets"][0]["id"]

            disc = svc.discover_migration_candidates(force_refresh=True)
            matches = [c for c in disc["candidates"] if c["preset_id"] == pid]
            self.assertEqual(len(matches), 1)
            self.assertTrue(matches[0]["custom"])
            self.assertEqual(matches[0]["size_bytes"], 4096)

            removed = svc.remove_migration_preset(pid)
            self.assertEqual(removed["presets"], [])

            statuses = get_env_redirect_statuses()
            self.assertEqual({s["env_var"] for s in statuses}, {"UV_CACHE_DIR", "PIP_CACHE_DIR", "HF_HOME", "OLLAMA_MODELS"})

            if os.name == "nt":
                with self.assertRaises(PermissionError):
                    open_in_explorer("Z:\\NoSuchBlockedPath", sb)

    def test_mcp_new_tools_exposure_and_app_only(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            srv = McpServer(DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=root / "ledger.db")))

            tools = {
                t["name"]: t
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})["result"][
                    "tools"
                ]
            }
            self.assertIn("inspect_cache_children", tools)
            self.assertIn("discover_migration_candidates", tools)
            self.assertIn("drives", tools["scan_known_caches"]["inputSchema"]["properties"])
            self.assertEqual(tools["empty_recycle_bin"]["_meta"]["ui"]["visibility"], ["app"])

            sb.set_module_state("c_drive_migrator", mcp_read=False)
            tools_gated = {
                t["name"]: t
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}})["result"][
                    "tools"
                ]
            }
            self.assertNotIn("discover_migration_candidates", tools_gated)

    def test_multi_drive_cache_filter_and_selected_recycle_bin(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = (os.path.splitdrive(str(root))[0] or "C:").upper()
            other = "Z:" if drv != "Z:" else "Y:"
            cdir = root / "multi_drv_cache"
            cdir.mkdir()
            (cdir / "x.tmp").write_bytes(b"1" * 1024)

            rules_path = root / "rules.json"
            rules_path.write_text(
                json.dumps(
                    {
                        "rules": [
                            {
                                "id": "r_cur",
                                "module": "system_app_cache",
                                "name": "Cur Drive",
                                "path": str(cdir),
                                "risk": "L1",
                                "action": "clean_children",
                                "reason": "test",
                            },
                            {
                                "id": "r_other",
                                "module": "system_app_cache",
                                "name": "Other Drive",
                                "path": f"{other}\\FakeCache",
                                "risk": "L1",
                                "action": "clean_children",
                                "reason": "test",
                            },
                        ]
                    }
                ),
                encoding="utf-8",
            )
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv, other])
            res = scan_known_caches(sb, rules_path=rules_path, drive_filters=[drv, "D:"])
            self.assertEqual(res["total_found"], 1)
            self.assertEqual(res["items"][0]["drive"], drv)
            self.assertIn("selected_bytes", res["recycle_bin"])

            # Dry-run on an unrelated/empty drive must not leak total ALL Recycle Bin bytes
            if os.name == "nt":
                dry_z = guardrails.empty_recycle_bin(drive=other, dry_run=True)
                self.assertEqual(dry_z["would_free_bytes"], 0)


if __name__ == "__main__":
    unittest.main()
