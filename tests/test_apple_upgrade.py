import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.ntfs_journal import is_user_admin, query_usn_journal_info
from disk_cleaner.mcp_server import McpServer
from disk_cleaner.modules.drive_insight import get_storage_breakdown
from disk_cleaner.modules.migrator import apply_env_redirect, cleanup_migration_backup
from disk_cleaner.service import DiskCleanerService


class AppleUpgradeTests(unittest.TestCase):
    def test_usn_journal_probe_schema(self) -> None:
        self.assertIsInstance(is_user_admin(), bool)
        info = query_usn_journal_info("C:")
        self.assertEqual(info["drive"], "C:")
        self.assertIn("supported", info)
        self.assertIn("is_admin", info)
        self.assertIn("accessible", info)

    def test_get_storage_breakdown_segments_and_sum(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            d_win = root / "win_tmp"
            d_app = root / "app_tmp"
            d_dev = root / "dev_tmp"
            f_hiber = root / "hiberfil.sys"
            for d in (d_win, d_app, d_dev):
                d.mkdir()
            (d_win / "a.tmp").write_bytes(b"1" * 1024)
            (d_app / "b.dat").write_bytes(b"2" * 2048)
            (d_dev / "c.whl").write_bytes(b"3" * 4096)
            f_hiber.write_bytes(b"4" * 8192)

            rules_path = root / "rules.json"
            rules_path.write_text(
                json.dumps(
                    {
                        "rules": [
                            {
                                "id": "win_test_tmp",
                                "module": "system_app_cache",
                                "name": "Temp Test",
                                "path": str(d_win),
                                "risk": "L1",
                                "action": "clean_children",
                                "reason": "test",
                            },
                            {
                                "id": "lark_test_app",
                                "module": "system_app_cache",
                                "name": "App Test",
                                "path": str(d_app),
                                "risk": "L2",
                                "action": "clean_children",
                                "reason": "test",
                            },
                            {
                                "id": "uv_test_dev",
                                "module": "dev_ai_cache",
                                "name": "Dev Test",
                                "path": str(d_dev),
                                "risk": "L1",
                                "action": "clean_children",
                                "reason": "test",
                            },
                            {
                                "id": "win_hiberfil",
                                "module": "system_app_cache",
                                "name": "Hiberfil Test",
                                "path": str(f_hiber),
                                "risk": "L3",
                                "action": "inspect_only",
                                "reason": "test",
                            },
                        ]
                    }
                ),
                encoding="utf-8",
            )

            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            res = get_storage_breakdown(drv, sb, rules_path=rules_path)
            seg_map = {s["id"]: s for s in res["segments"]}

            self.assertEqual(
                set(seg_map.keys()),
                {"system_temp", "app_media", "dev_ai", "system_reserved", "other_used", "free"},
            )
            self.assertEqual(seg_map["system_temp"]["bytes"], 1024)
            self.assertEqual(seg_map["app_media"]["bytes"], 2048)
            self.assertEqual(seg_map["dev_ai"]["bytes"], 4096)
            self.assertEqual(seg_map["system_reserved"]["bytes"], 8192)
            self.assertEqual(sum(s["bytes"] for s in res["segments"]), res["volume"]["total_bytes"])
            self.assertIn("usn_journal", res)

    def test_cleanup_migration_backup_guard_and_flow(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "src"
            dst = root / "dst"
            bak = root / "src.bak_migrate_test"
            src.mkdir()
            dst.mkdir()
            bak.mkdir()
            (dst / "payload.bin").write_bytes(b"Z" * 4096)
            (bak / "payload.bin").write_bytes(b"Z" * 4096)

            ledger = Ledger(db_path=root / "ledger.db")
            ledger.save_migration("mig_1", str(src), str(dst), str(bak), 4096, "active_with_backup")

            # Must refuse if source path is NOT a reparse point / Junction
            with mock.patch("disk_cleaner.modules.migrator.is_reparse_point", return_value=False):
                with self.assertRaises(RuntimeError):
                    cleanup_migration_backup("mig_1", ledger, dry_run=False)

            # Dry-run succeeds without touching backup when junction is valid
            with mock.patch("disk_cleaner.modules.migrator.is_reparse_point", return_value=True):
                dry = cleanup_migration_backup("mig_1", ledger, dry_run=True)
                self.assertTrue(dry["dry_run"])
                self.assertEqual(dry["would_free_bytes"], 4096)
                self.assertTrue(bak.exists())

                def _fake_recycle(paths: list[Path], *, dry_run: bool = False) -> dict[str, int]:
                    for p in paths:
                        if p.exists():
                            for child in sorted(p.rglob("*"), reverse=True):
                                if child.is_file():
                                    child.unlink()
                                elif child.is_dir():
                                    child.rmdir()
                            p.rmdir()
                    return {"error_code": 0, "dry_run": int(dry_run)}

                with mock.patch("disk_cleaner.modules.migrator.move_to_recycle_bin", side_effect=_fake_recycle):
                    done = cleanup_migration_backup("mig_1", ledger, dry_run=False)

                self.assertEqual(done["status"], "completed_backup_cleaned")
                self.assertEqual(done["freed_bytes"], 4096)
                self.assertFalse(bak.exists())
                self.assertEqual(ledger.get_migration("mig_1")["status"], "completed_backup_cleaned")

            # Repeating cleanup on already cleaned record must fail
            with self.assertRaises(RuntimeError):
                cleanup_migration_backup("mig_1", ledger, dry_run=False)

    def test_apply_env_redirect_whitelist_and_persistence(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ledger = Ledger(db_path=root / "ledger.db")
            with self.assertRaises(ValueError):
                apply_env_redirect("PATH", str(root / "bad"), ledger)

            target_dir = root / "uv_cache_new"
            with mock.patch.dict(os.environ, {}, clear=False):
                if os.name == "nt":
                    fake_key = mock.MagicMock()
                    fake_key.__enter__.return_value = fake_key
                    fake_key.__exit__.return_value = False
                    with (
                        mock.patch("winreg.OpenKey", return_value=fake_key) as m_open,
                        mock.patch("winreg.SetValueEx") as m_set,
                        mock.patch("ctypes.windll.user32.SendMessageTimeoutW", return_value=1),
                    ):
                        res = apply_env_redirect("uv_cache_dir", str(target_dir), ledger)
                    m_open.assert_called_once()
                    m_set.assert_called_once()
                else:
                    res = apply_env_redirect("uv_cache_dir", str(target_dir), ledger)

                self.assertEqual(res["env_var"], "UV_CACHE_DIR")
                self.assertEqual(res["status"], "applied")
                self.assertTrue(target_dir.exists())
                self.assertEqual(os.environ.get("UV_CACHE_DIR"), str(target_dir))

    def test_mcp_apple_tools_visibility_and_gating(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            ledger = Ledger(db_path=root / "ledger.db")
            srv = McpServer(DiskCleanerService(switchboard=sb, ledger=ledger))

            tools = {
                t["name"]: t
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})["result"][
                    "tools"
                ]
            }
            self.assertIn("get_storage_breakdown", tools)
            self.assertEqual(tools["cleanup_migration_backup"]["_meta"]["ui"]["visibility"], ["app"])
            self.assertEqual(tools["apply_env_redirect"]["_meta"]["ui"]["visibility"], ["app"])

            call_resp = srv.handle_request(
                {
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {"name": "get_storage_breakdown", "arguments": {"drive": "C:"}},
                }
            )
            self.assertFalse(call_resp["result"].get("isError", False))

            sb.set_module_state("drive_insight", mcp_read=False)
            tools_gated = {
                t["name"]
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {}})["result"][
                    "tools"
                ]
            }
            self.assertNotIn("get_storage_breakdown", tools_gated)


if __name__ == "__main__":
    unittest.main()
