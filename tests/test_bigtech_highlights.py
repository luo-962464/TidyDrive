import json
import os
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.win32_fast_scanner import measure_unique_physical_bytes
from disk_cleaner.mcp_server import McpServer
from disk_cleaner.modules import cache_auditor
from disk_cleaner.service import DiskCleanerService


class BigTechHighlightsTests(unittest.TestCase):
    def test_hardlink_physical_bytes_dedup(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "hl_root"
            root.mkdir()
            a = root / "file_a.bin"
            b = root / "file_b.bin"
            payload = b"X" * 8192
            a.write_bytes(payload)
            try:
                os.link(a, b)
            except OSError as exc:
                self.skipTest(f"Filesystem does not support hardlinks: {exc}")

            res = measure_unique_physical_bytes(root, max_files=100, time_budget_sec=2.0)
            self.assertEqual(res["files_checked"], 2)
            self.assertEqual(res["logical_bytes"], 16384)
            self.assertEqual(res["unique_bytes"], 8192)
            self.assertEqual(res["hardlink_shared_bytes"], 8192)
            self.assertGreaterEqual(res["hardlink_files"], 1)

    def test_min_age_days_ttl_and_old_installers(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = (os.path.splitdrive(str(root))[0] or "C:").upper()
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")

            cache_dir = root / "app_logs"
            cache_dir.mkdir()
            old_log = cache_dir / "old.log"
            fresh_log = cache_dir / "fresh.log"
            old_log.write_bytes(b"O" * 3000)
            fresh_log.write_bytes(b"F" * 5000)
            now = time.time()
            os.utime(old_log, (now - 15 * 86400, now - 15 * 86400))
            os.utime(fresh_log, (now - 60, now - 60))

            dl_dir = root / "downloads"
            dl_dir.mkdir()
            old_exe = dl_dir / "old_installer.exe"
            fresh_exe = dl_dir / "recent_installer.exe"
            old_txt = dl_dir / "important_notes.txt"
            old_exe.write_bytes(b"E" * 4096)
            fresh_exe.write_bytes(b"N" * 4096)
            old_txt.write_bytes(b"T" * 4096)
            os.utime(old_exe, (now - 45 * 86400, now - 45 * 86400))
            os.utime(fresh_exe, (now - 86400, now - 86400))
            os.utime(old_txt, (now - 45 * 86400, now - 45 * 86400))

            rules_path = root / "rules.json"
            rules_path.write_text(
                json.dumps(
                    {
                        "rules": [
                            {
                                "id": "test_ttl_logs",
                                "module": "system_app_cache",
                                "name": "Test App Logs",
                                "path": str(cache_dir),
                                "risk": "L1",
                                "action": "clean_children",
                                "reason": "test ttl",
                            },
                            {
                                "id": "downloads_old_installers",
                                "module": "system_app_cache",
                                "name": "Old Downloads Installers",
                                "path": str(dl_dir),
                                "risk": "L2",
                                "action": "clean_old_installers",
                                "min_age_days": 30,
                                "reason": "test old installers",
                            },
                        ]
                    }
                ),
                encoding="utf-8",
            )

            scan_all = cache_auditor.scan_known_caches(sb, rules_path=rules_path, min_age_days=0.0)
            by_id_all = {it["rule_id"]: it for it in scan_all["items"]}
            self.assertEqual(by_id_all["test_ttl_logs"]["size_bytes"], 8000)
            self.assertEqual(by_id_all["downloads_old_installers"]["size_bytes"], 4096)

            scan_7d = cache_auditor.scan_known_caches(sb, rules_path=rules_path, min_age_days=7.0)
            by_id_7d = {it["rule_id"]: it for it in scan_7d["items"]}
            self.assertEqual(by_id_7d["test_ttl_logs"]["size_bytes"], 3000)
            self.assertEqual(by_id_7d["test_ttl_logs"]["min_age_days"], 7.0)

            children_inst = cache_auditor.inspect_cache_children(
                str(dl_dir),
                sb,
                min_age_days=30.0,
                only_installers=True,
            )
            self.assertEqual([c["name"] for c in children_inst["children"]], ["old_installer.exe"])

            dry_res = cache_auditor.execute_cleanup_items(
                [by_id_7d["test_ttl_logs"], by_id_all["downloads_old_installers"]],
                sb,
                ledger,
                dry_run=True,
            )
            dry_by_path = {r["path"]: r for r in dry_res["results"]}
            self.assertEqual(dry_by_path[str(cache_dir)]["moved_count"], 1)
            self.assertEqual(dry_by_path[str(cache_dir)]["would_free_bytes"], 3000)
            self.assertEqual(dry_by_path[str(dl_dir)]["moved_count"], 1)
            self.assertEqual(dry_by_path[str(dl_dir)]["would_free_bytes"], 4096)

            def _fake_recycle(paths: list[Path], *, dry_run: bool = False) -> dict:
                moved = []
                for p in paths:
                    if not dry_run and p.is_file():
                        p.unlink()
                    moved.append(str(p))
                return {"dry_run": dry_run, ("would_move" if dry_run else "moved"): moved, "skipped": []}

            with mock.patch("disk_cleaner.modules.cache_auditor.move_to_recycle_bin", side_effect=_fake_recycle):
                exec_res = cache_auditor.execute_cleanup_items(
                    [by_id_7d["test_ttl_logs"], by_id_all["downloads_old_installers"]],
                    sb,
                    ledger,
                    dry_run=False,
                )
            exec_by_path = {r["path"]: r for r in exec_res["results"]}
            self.assertEqual(exec_by_path[str(cache_dir)]["freed_bytes"], 3000)
            self.assertEqual(exec_by_path[str(dl_dir)]["freed_bytes"], 4096)
            self.assertFalse(old_log.exists())
            self.assertFalse(old_exe.exists())
            self.assertTrue(fresh_log.exists())
            self.assertTrue(fresh_exe.exists())
            self.assertTrue(old_txt.exists())

    def test_scan_orphan_app_leftovers(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = (os.path.splitdrive(str(root))[0] or "C:").upper()
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])

            rules_path = root / "empty_rules.json"
            rules_path.write_text(json.dumps({"rules": []}), encoding="utf-8")

            local_app = root / "FakeLocalAppData"
            local_app.mkdir()
            (local_app / "OldUninstalledApp").mkdir()
            (local_app / "OldUninstalledApp" / "cache.bin").write_bytes(b"U" * (2 * 1024 * 1024))
            (local_app / "ActiveInstalledApp").mkdir()
            (local_app / "ActiveInstalledApp" / "data.bin").write_bytes(b"A" * (2 * 1024 * 1024))
            (local_app / "Microsoft").mkdir()
            (local_app / "Microsoft" / "sys.bin").write_bytes(b"M" * (2 * 1024 * 1024))

            res = cache_auditor.scan_orphan_app_leftovers(
                sb,
                min_size_mb=1,
                rules_path=rules_path,
                appdata_roots=[local_app],
                installed_tokens_override={"activeinstalledapp"},
            )
            names = [it["name"] for it in res["items"]]
            self.assertIn("OldUninstalledApp", " ".join(names))
            self.assertNotIn("ActiveInstalledApp", " ".join(names))
            self.assertNotIn("Microsoft", " ".join(names))
            self.assertEqual(res["total_found"], 1)
            item = res["items"][0]
            self.assertEqual(item["category"], "orphan")
            self.assertTrue(item["orphan_candidate"])
            self.assertEqual(item["risk"], "L2")
            self.assertEqual(item["action"], "clean_file")

    def test_mcp_scan_orphan_leftovers_and_min_age_gating(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            ledger = Ledger(db_path=root / "ledger.db")
            rules_path = root / "rules.json"
            rules_path.write_text(json.dumps({"rules": []}), encoding="utf-8")
            srv = McpServer(DiskCleanerService(switchboard=sb, ledger=ledger, rules_path=rules_path))

            tools = {
                t["name"]: t
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})["result"][
                    "tools"
                ]
            }
            self.assertIn("scan_orphan_leftovers", tools)
            self.assertIn("min_age_days", tools["scan_known_caches"]["inputSchema"]["properties"])

            fake_orphan_payload = {
                "items": [{"name": "LegacyTool", "path": str(root / "LegacyTool"), "size_bytes": 12345}],
                "total_found": 1,
                "reclaimable_bytes": 12345,
                "reclaimable_gb": 0.0,
                "elapsed_ms": 1.2,
            }
            with mock.patch("disk_cleaner.modules.cache_auditor.scan_orphan_app_leftovers", return_value=fake_orphan_payload):
                resp = srv.handle_request(
                    {
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "tools/call",
                        "params": {"name": "scan_orphan_leftovers", "arguments": {"min_size_mb": 10}},
                    }
                )
            self.assertFalse(resp["result"].get("isError", False))
            parsed = json.loads(resp["result"]["content"][0]["text"])
            self.assertEqual(parsed["total_found"], 1)

            sb.set_module_state("system_app_cache", mcp_read=False)
            tools_gated = {
                t["name"]
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}})["result"][
                    "tools"
                ]
            }
            self.assertNotIn("scan_orphan_leftovers", tools_gated)


if __name__ == "__main__":
    unittest.main()
