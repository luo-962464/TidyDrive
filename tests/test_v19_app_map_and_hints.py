import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.service import DiskCleanerService


class V19AppMapAndFolderHintsTests(unittest.TestCase):
    def test_software_audit_sqlite_snapshot_roundtrip_and_invalidation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            db_path = root / "ledger.db"

            fake_res = {
                "apps": [{"id": "wechat", "name": "微信 WeChat", "category": "社交与聊天", "total_c_bytes": 1024, "movable_bytes": 512, "parts": []}],
                "summary": {"total_apps": 1, "recommended_apps": 1, "total_movable_bytes": 512, "elapsed_ms": 1.0, "partial": False},
                "env_statuses": [],
            }
            svc1 = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=db_path))
            with mock.patch("disk_cleaner.modules.migrator.scan_installed_software_for_migration", return_value=fake_res):
                first = svc1.scan_software_for_migration(min_part_mb=50)
                self.assertFalse(first["from_snapshot"])

            # Fresh service simulates restart
            svc2 = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=db_path))
            snap = svc2.scan_software_for_migration(min_part_mb=50, allow_snapshot=True)
            self.assertTrue(snap["cached"])
            self.assertTrue(snap["from_snapshot"])
            self.assertEqual(snap["apps"][0]["name"], "微信 WeChat")

    def test_overview_app_map_and_friendly_hints_present_in_ui(self) -> None:
        html_path = Path(__file__).resolve().parents[1] / "src" / "disk_cleaner" / "ui" / "index.html"
        html = html_path.read_text(encoding="utf-8")
        self.assertIn("ovSubPanel-apps", html)
        self.assertIn("loadOverviewApps", html)
        self.assertIn("inferFriendlyFolderHint", html)
        self.assertIn("🎮 游戏资源", html)

    def test_snapshot_compact_and_clear_and_endpoint(self) -> None:
        import http.server
        import json
        import threading
        import urllib.request
        from disk_cleaner.app import make_handler

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")

            # Insert 5 snapshots on same day + 1 earlier day
            with ledger._connect() as conn:
                for day, hh in [("2026-12-20", "10"), ("2026-12-24", "09"), ("2026-12-24", "10"), ("2026-12-24", "11"), ("2026-12-24", "12")]:
                    conn.execute(
                        "INSERT INTO scan_snapshots (created_at, drive, free_bytes, used_bytes, hotspots_json) VALUES (?, ?, ?, ?, ?)",
                        (f"{day}T{hh}:00:00+08:00", drv, 100, 50, "{}"),
                    )

            comp = ledger.compact_snapshots(drv, keep_recent=2, max_keep=14)
            self.assertEqual(comp["before"], 5)
            # 2 most recent from 12-24 + 1 from 12-20 = 3 kept
            self.assertEqual(comp["after"], 3)
            self.assertEqual(comp["removed"], 2)

            svc = DiskCleanerService(switchboard=sb, ledger=ledger)
            srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), make_handler(svc, threading.Event()))
            port = srv.server_address[1]
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            try:
                req = urllib.request.Request(
                    f"http://127.0.0.1:{port}/api/timeline/optimize",
                    data=json.dumps({"drive": drv, "mode": "clear_old"}).encode("utf-8"),
                    headers={"Content-Type": "application/json"},
                    method="POST",
                )
                with urllib.request.urlopen(req, timeout=5) as resp:
                    self.assertEqual(resp.status, 200)
                    data = json.loads(resp.read().decode("utf-8"))
                    self.assertEqual(data["after"], 1)
                    self.assertEqual(data["removed"], 2)
            finally:
                srv.shutdown()
                srv.server_close()


if __name__ == "__main__":
    unittest.main()
