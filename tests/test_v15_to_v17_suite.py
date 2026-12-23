import http.server
import json
import os
import tempfile
import threading
import unittest
import urllib.request
from pathlib import Path
from unittest import mock

from disk_cleaner.app import make_handler
from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.local_index import LocalFileIndex
from disk_cleaner.modules.migrator import get_hot_cold_presets
from disk_cleaner.service import DiskCleanerService


class V15ToV17SuiteTests(unittest.TestCase):
    def test_hot_cold_presets_schema(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")
            res = get_hot_cold_presets(sb, ledger, target_drive=drv)
            self.assertIn("best_cold_drive", res)
            self.assertGreaterEqual(len(res["items"]), 5)
            self.assertTrue(all(i["state"] in ("hot_local", "cold_linked", "not_found") for i in res["items"]))

    def test_index_journal_state_and_freshness(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            idx = LocalFileIndex(db_path=root / "file_index.db")
            self.assertEqual(idx.check_index_freshness("C:")["freshness"], "unindexed")

            idx.replace_drive_index("C:", [(r"C:\a.txt", "a.txt", r"C:\\", 0, 12, 0.0, "docs_office")], source="win32_native", elapsed_ms=1.0)
            idx.save_journal_state("C:", "0x1234", 100)

            with mock.patch("disk_cleaner.engines.ntfs_journal.query_usn_journal_info", return_value={"accessible": True, "usn_journal_id": "0x1234", "next_usn": 100}):
                f1 = idx.check_index_freshness("C:")
                self.assertEqual(f1["freshness"], "fresh")
                self.assertFalse(f1["needs_rebuild"])

            with mock.patch("disk_cleaner.engines.ntfs_journal.query_usn_journal_info", return_value={"accessible": True, "usn_journal_id": "0x1234", "next_usn": 250}):
                f2 = idx.check_index_freshness("C:")
                self.assertEqual(f2["freshness"], "stale")
                self.assertTrue(f2["needs_rebuild"])
                self.assertEqual(f2["delta_usn"], 150)

    def test_recommend_storage_drive_prefers_non_system_drive(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            svc = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=root / "ledger.db"))
            fake_ov = {
                "drives": [
                    {"drive": "C:", "allowed": True, "free_gb": 120.0},
                    {"drive": "D:", "allowed": True, "free_gb": 50.0},
                    {"drive": "E:", "allowed": True, "free_gb": 300.0},
                ]
            }
            with mock.patch.object(svc, "get_drives_overview", return_value=fake_ov):
                rec = svc.recommend_storage_drive(required_gb=20.0, purpose="ai_model")
                self.assertTrue(rec["enough_space"])
                self.assertEqual(rec["recommended_drive"], "E:")
                rec_big = svc.recommend_storage_drive(required_gb=500.0)
                self.assertFalse(rec_big["enough_space"])
                self.assertIsNone(rec_big["recommended_drive"])

    def test_v15_to_v17_http_endpoints(self) -> None:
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
                for ep in (
                    f"/api/migrate/hot-cold-presets?target_drive={drv}",
                    f"/api/index/freshness?drive={drv}",
                    "/api/storage/recommend-drive?required_gb=5&purpose=download",
                ):
                    with urllib.request.urlopen(f"http://127.0.0.1:{port}{ep}", timeout=5) as resp:
                        self.assertEqual(resp.status, 200)
                        self.assertIsInstance(json.loads(resp.read().decode("utf-8")), dict)
            finally:
                srv.shutdown()
                srv.server_close()


if __name__ == "__main__":
    unittest.main()
