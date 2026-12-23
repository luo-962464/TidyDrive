import http.server
import json
import os
import tempfile
import threading
import unittest
import urllib.request
from pathlib import Path

from disk_cleaner.app import make_handler
from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.modules.smart_archive import (
    build_redacted_diagnostic_report,
    execute_smart_archive,
    preview_smart_archive,
)
from disk_cleaner.service import DiskCleanerService


class V14ArchiveAndReportTests(unittest.TestCase):
    def test_smart_archive_preview_execute_and_conflict_rename(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")

            dl = root / "Downloads"
            dl.mkdir()
            (dl / "setup.exe").write_bytes(b"exe")
            (dl / "notes.pdf").write_bytes(b"pdf")
            (dl / "photo.png").write_bytes(b"png")
            (dl / "archive.zip").write_bytes(b"zip")
            (dl / "安装包").mkdir()
            (dl / "安装包" / "setup.exe").write_bytes(b"existing-exe")

            prev = preview_smart_archive(dl, sb)
            self.assertEqual(prev["total_files"], 4)

            dry = execute_smart_archive(dl, sb, ledger, dry_run=True)
            self.assertEqual(dry["moved_count"], 4)
            self.assertTrue((dl / "setup.exe").exists())

            real = execute_smart_archive(dl, sb, ledger, dry_run=False)
            self.assertEqual(real["moved_count"], 4)
            self.assertTrue((dl / "文档资料" / "notes.pdf").exists())
            self.assertTrue((dl / "图片视频" / "photo.png").exists())
            self.assertTrue((dl / "压缩包" / "archive.zip").exists())
            # Existing file must NOT be overwritten; renamed to setup (1).exe
            self.assertEqual((dl / "安装包" / "setup.exe").read_bytes(), b"existing-exe")
            self.assertEqual((dl / "安装包" / "setup (1).exe").read_bytes(), b"exe")

    def test_redacted_diagnostic_report_strips_username(self) -> None:
        ov = {
            "drives": [
                {"drive": "C:", "total_gb": 500, "used_pct": 85, "free_gb": 75, "low_space_warning": False},
            ]
        }
        bd = {
            "volume": {"drive": "C:"},
            "segments": [{"id": "dev_ai", "label": r"C:\Users\SecretName\Models", "bytes": 10 * 1024**3, "pct": 2.0}],
            "reclaimable_bytes": 2 * 1024**3,
        }
        rep = build_redacted_diagnostic_report(ov, breakdown=bd, links_audit={"links": [{"status": "ok"}]})
        self.assertTrue(rep["redacted"])
        self.assertNotIn("SecretName", rep["markdown"])
        self.assertIn("<USER>", rep["markdown"])
        self.assertIn("TidyDrive", rep["markdown"])

    def test_v14_http_endpoints(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            dl = root / "Downloads"
            dl.mkdir()
            (dl / "hello.txt").write_bytes(b"hi")
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            svc = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=root / "ledger.db"))
            srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), make_handler(svc, threading.Event()))
            port = srv.server_address[1]
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            try:
                req = urllib.request.Request(
                    f"http://127.0.0.1:{port}/api/archive/preview",
                    data=json.dumps({"target_dir": str(dl)}).encode("utf-8"),
                    headers={"Content-Type": "application/json"},
                    method="POST",
                )
                with urllib.request.urlopen(req, timeout=5) as resp:
                    self.assertEqual(resp.status, 200)
                    self.assertEqual(json.loads(resp.read().decode("utf-8"))["total_files"], 1)

                with urllib.request.urlopen(f"http://127.0.0.1:{port}/api/report/export?drive={drv}", timeout=10) as resp:
                    self.assertEqual(resp.status, 200)
                    data = json.loads(resp.read().decode("utf-8"))
                    self.assertIn("markdown", data)
            finally:
                srv.shutdown()
                srv.server_close()


if __name__ == "__main__":
    unittest.main()
