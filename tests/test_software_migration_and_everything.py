import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.mcp_server import McpServer
from disk_cleaner.modules.migrator import scan_installed_software_for_migration
from disk_cleaner.service import DiskCleanerService


class SoftwareMigrationAndEverythingTests(unittest.TestCase):
    def test_everything_opt_in_switch_and_overview_status(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            svc = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=root / "ledger.db"))

            with (
                mock.patch("disk_cleaner.engines.everything_adapter.EverythingAdapter.health_check", return_value={"available": False, "url": "http://127.0.0.1:26401", "error": "refused"}),
                mock.patch("disk_cleaner.modules.drive_insight.detect_everything_installation", return_value=r"C:\Program Files\Everything\Everything.exe"),
                mock.patch("disk_cleaner.service.detect_everything_installation", return_value=r"C:\Program Files\Everything\Everything.exe"),
            ):
                # Default out-of-the-box: external probes stay disabled for clean zero-dependency UX
                ov_default = svc.get_drives_overview()
                ev_default = ov_default["engines"]["everything_http"]
                self.assertFalse(ev_default["enabled"])
                self.assertTrue(ev_default["disabled_by_switch"])
                self.assertFalse(ev_default["available"])

                # Opt-in programmatically still allows health/status inspection when explicitly enabled
                sb.set_engine_enabled("everything_http", True)
                ov_on = svc.get_drives_overview()
                ev_on = ov_on["engines"]["everything_http"]
                self.assertTrue(ev_on["enabled"])
                self.assertTrue(ev_on["exe_detected"])
                self.assertFalse(ev_on["available"])

                test_on = svc.test_engine("everything_http")
                self.assertTrue(test_on["enabled"])
                self.assertTrue(test_on["exe_detected"])

                sb.set_engine_enabled("everything_http", False)
                ov_off = svc.get_drives_overview()
                ev_off = ov_off["engines"]["everything_http"]
                self.assertFalse(ev_off["enabled"])
                self.assertTrue(ev_off["disabled_by_switch"])
                self.assertFalse(ev_off["available"])

    def test_installed_software_migration_audit_grouping(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = (os.path.splitdrive(str(root))[0] or "C:").upper()
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")

            docs = root / "Documents"
            local_app = root / "LocalAppData"
            roaming_app = root / "RoamingAppData"
            for d in (docs, local_app, roaming_app):
                d.mkdir()

            # Dynamic installed software not in builtin catalog
            cad_dir = local_app / "AcmeStudio"
            cad_dir.mkdir()
            (cad_dir / "scene_cache.bin").write_bytes(b"C" * (2 * 1024 * 1024))

            # User custom migration preset
            custom_dir = root / "MyAssetPack"
            custom_dir.mkdir()
            (custom_dir / "textures.pak").write_bytes(b"P" * (2 * 1024 * 1024))
            sb.update(
                {
                    "scope": {
                        "custom_migration_presets": [
                            {"id": "custom_1", "name": "我的贴图包", "path": str(custom_dir), "hint": "手动关注"}
                        ]
                    }
                }
            )

            # Noise system folder must be skipped
            (local_app / "Microsoft").mkdir()
            (local_app / "Microsoft" / "sys.bin").write_bytes(b"M" * (2 * 1024 * 1024))

            fake_installed = [
                {
                    "display_name": "AcmeStudio CAD 2026",
                    "publisher": "Acme Corp",
                    "install_location": "",
                    "estimated_size_kb": 500000,
                    "tokens": {"acmestudio", "cad", "acme"},
                }
            ]

            with mock.patch("disk_cleaner.modules.migrator._SOFTWARE_MIGRATION_CATALOG", []):
                res = scan_installed_software_for_migration(
                    sb,
                    ledger,
                    min_part_mb=1,
                    installed_programs_override=fake_installed,
                    search_roots_override={
                        "文档目录": docs,
                        "Local 数据": local_app,
                        "Roaming 数据": roaming_app,
                    },
                )

            by_name = {app["name"]: app for app in res["apps"]}
            self.assertIn("AcmeStudio CAD 2026", by_name)
            cad_card = by_name["AcmeStudio CAD 2026"]
            self.assertTrue(cad_card["installed"])
            self.assertEqual(cad_card["source_kind"], "registry_dynamic")
            self.assertTrue(cad_card["parts"][0]["movable"])
            self.assertEqual(cad_card["parts"][0]["size_bytes"], 2 * 1024 * 1024)

            self.assertIn("我补充的关注目录", by_name)
            self.assertEqual(by_name["我补充的关注目录"]["parts"][0]["preset_id"], "custom_1")

            self.assertNotIn("Microsoft", by_name)
            self.assertGreaterEqual(res["summary"]["total_apps"], 2)
            self.assertFalse(res["summary"]["partial"])

            # Verify progress_cb and cancel_event work cleanly for migration UI progress bar
            progress_events = []
            cancel_ev = mock.MagicMock()
            cancel_ev.is_set.return_value = False
            with mock.patch("disk_cleaner.modules.migrator._SOFTWARE_MIGRATION_CATALOG", []):
                res_prog = scan_installed_software_for_migration(
                    sb,
                    ledger,
                    min_part_mb=1,
                    installed_programs_override=fake_installed,
                    search_roots_override={"文档目录": docs, "Local 数据": local_app, "Roaming 数据": roaming_app},
                    progress_cb=lambda d, t, lbl: progress_events.append((d, t, lbl)),
                    cancel_event=cancel_ev,
                )
            self.assertTrue(len(progress_events) >= 2)
            self.assertEqual(res_prog["summary"]["total_apps"], res["summary"]["total_apps"])

    def test_mcp_scan_software_migration_targets_and_gating(self) -> None:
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
            self.assertIn("scan_software_migration_targets", tools)

            fake_payload = {
                "apps": [{"id": "wechat", "name": "微信 WeChat", "parts": []}],
                "summary": {"total_apps": 1, "recommended_apps": 1, "total_movable_bytes": 1024, "elapsed_ms": 2.0},
                "env_statuses": [],
            }
            with mock.patch("disk_cleaner.modules.migrator.scan_installed_software_for_migration", return_value=fake_payload):
                resp = srv.handle_request(
                    {
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "tools/call",
                        "params": {"name": "scan_software_migration_targets", "arguments": {"min_part_mb": 50}},
                    }
                )
            self.assertFalse(resp["result"].get("isError", False))
            parsed = json.loads(resp["result"]["content"][0]["text"])
            self.assertEqual(parsed["summary"]["total_apps"], 1)

            sb.set_module_state("c_drive_migrator", mcp_read=False)
            tools_gated = {
                t["name"]
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}})["result"][
                    "tools"
                ]
            }
            self.assertNotIn("scan_software_migration_targets", tools_gated)


if __name__ == "__main__":
    unittest.main()
