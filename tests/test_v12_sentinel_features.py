import http.server
import json
import os
import tempfile
import threading
import time
import unittest
import urllib.request
from pathlib import Path
from unittest import mock

from disk_cleaner.app import make_handler
from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.modules.cache_auditor import scan_end_of_day_cleanup
from disk_cleaner.modules.drive_insight import diagnose_space_thief
from disk_cleaner.modules.migrator import apply_antibloat_preset, get_antibloat_preset_plan
from disk_cleaner.service import DiskCleanerService


class V12SentinelFeaturesTests(unittest.TestCase):
    def test_antibloat_preset_plan_and_dry_run_protects_existing_data(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")

            existing_src = root / "existing_wechat"
            existing_src.mkdir()
            (existing_src / "msg.db").write_bytes(b"data")
            missing_src = root / "new_jianying"

            fake_specs = [
                {"id": "premount_existing", "name": "Existing", "source": str(existing_src), "target_rel": r"TidyDrive_Data\Existing", "hint": "test"},
                {"id": "premount_missing", "name": "Missing", "source": str(missing_src), "target_rel": r"TidyDrive_Data\Missing", "hint": "test"},
            ]
            with mock.patch("disk_cleaner.modules.migrator._PREMOUNT_JUNCTION_SPECS", fake_specs):
                plan = get_antibloat_preset_plan(sb, target_drive=drv)
                statuses = {p["id"]: p["status"] for p in plan["premount_junctions"]}
                self.assertEqual(statuses["premount_existing"], "needs_migration")
                self.assertEqual(statuses["premount_missing"], "ready_to_premount")
                self.assertGreaterEqual(len(plan["env_redirects"]), 7)

                res = apply_antibloat_preset(
                    sb,
                    ledger,
                    target_drive=drv,
                    env_vars=["NPM_CONFIG_CACHE"],
                    premount_ids=["premount_existing", "premount_missing"],
                    dry_run=True,
                )
                self.assertEqual(res["env_results"][0]["status"], "dry_run")
                pre_map = {r["id"]: r["status"] for r in res["premount_results"]}
                self.assertEqual(pre_map["premount_existing"], "skipped_existing_data")
                self.assertEqual(pre_map["premount_missing"], "dry_run")

    def test_diagnose_space_thief_detects_sudden_drop_and_culprits(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")

            gib = 1024**3
            ledger.save_snapshot(drv, 50 * gib, 150 * gib, {r"C:\Users\Test\AppData\Local\CrashDumps": 100 * 1024 * 1024})
            ledger.save_snapshot(drv, 43 * gib, 157 * gib, {r"C:\Users\Test\AppData\Local\CrashDumps": 6 * gib})

            fake_vol = {
                "drive": drv,
                "label": "System",
                "total_bytes": 200 * gib,
                "used_bytes": 157 * gib,
                "free_bytes": 43 * gib,
                "total_gb": 200.0,
                "used_gb": 157.0,
                "free_gb": 43.0,
                "used_pct": 78.5,
            }
            with mock.patch("disk_cleaner.modules.drive_insight.get_volume_info", return_value=fake_vol):
                diag = diagnose_space_thief(drv, sb, ledger)
            self.assertEqual(diag["alert_level"], "critical")
            self.assertTrue(diag["culprits"])
            self.assertIn("CrashDumps", diag["culprits"][0]["path"])
            self.assertEqual(diag["culprits"][0]["action_hint"], "cleanup")

    def test_scan_end_of_day_cleanup_finds_old_installers_only(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])

            dl = root / "Downloads"
            dl.mkdir()
            old_exe = dl / "old_setup.exe"
            new_exe = dl / "fresh_setup.exe"
            old_exe.write_bytes(b"x" * 4096)
            new_exe.write_bytes(b"y" * 4096)
            ten_days_ago = time.time() - 10 * 86400
            os.utime(old_exe, (ten_days_ago, ten_days_ago))

            with mock.patch("disk_cleaner.modules.cache_auditor._EOD_TARGETS", []):
                res = scan_end_of_day_cleanup(sb, installer_age_days=7.0, downloads_dir=dl)
            paths = {i["path"] for i in res["items"]}
            self.assertIn(str(old_exe), paths)
            self.assertNotIn(str(new_exe), paths)
            self.assertGreaterEqual(res["reclaimable_bytes"], 4096)

    def test_v12_http_endpoints(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            svc = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=root / "ledger.db"))
            srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), make_handler(svc, threading.Event()))
            port = srv.server_address[1]
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            try:
                for ep in (f"/api/timeline/thief?drive={drv}", "/api/cleanup/eod-scan?age_days=7", f"/api/migrate/antibloat-plan?target_drive={drv}"):
                    with urllib.request.urlopen(f"http://127.0.0.1:{port}{ep}", timeout=5) as resp:
                        self.assertEqual(resp.status, 200)
                        data = json.loads(resp.read().decode("utf-8"))
                        self.assertIsInstance(data, dict)
            finally:
                srv.shutdown()
                srv.server_close()


if __name__ == "__main__":
    unittest.main()
