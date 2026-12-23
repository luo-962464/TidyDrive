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
from disk_cleaner.engines.win32_fast_scanner import classify_file_category
from disk_cleaner.modules.duplicate_finder import merge_duplicates_hardlink
from disk_cleaner.service import DiskCleanerService


class V13HardlinkAndClassificationTests(unittest.TestCase):
    def test_merge_duplicates_hardlink_merges_and_protects_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")

            f1 = root / "model_a.bin"
            f2 = root / "model_b.bin"
            f3 = root / "different_same_size.bin"
            payload = b"ABCD" * 2048
            f1.write_bytes(payload)
            f2.write_bytes(payload)
            f3.write_bytes(b"WXYZ" * 2048)

            groups = [{"files": [{"path": str(f1)}, {"path": str(f2)}, {"path": str(f3)}]}]
            dry = merge_duplicates_hardlink(groups, sb, ledger, dry_run=True)
            self.assertEqual(dry["merged_count"], 1)
            self.assertEqual(dry["saved_bytes"], len(payload))

            real = merge_duplicates_hardlink(groups, sb, ledger, dry_run=False)
            self.assertEqual(real["merged_count"], 1)
            self.assertEqual(real["saved_bytes"], len(payload))
            self.assertEqual(f1.stat().st_ino, f2.stat().st_ino)
            self.assertEqual(f1.read_bytes(), payload)
            self.assertEqual(f2.read_bytes(), payload)
            self.assertNotEqual(f1.stat().st_ino, f3.stat().st_ino)
            statuses = {Path(r["path"]).name: r["status"] for r in real["results"]}
            self.assertEqual(statuses["model_b.bin"], "merged")
            self.assertEqual(statuses["different_same_size.bin"], "blocked")

            second = merge_duplicates_hardlink(groups, sb, ledger, dry_run=False)
            self.assertEqual(second["merged_count"], 0)
            s2 = {Path(r["path"]).name: r["status"] for r in second["results"]}
            self.assertEqual(s2["model_b.bin"], "already_hardlinked")

    def test_classify_file_category_refined_paths(self) -> None:
        self.assertEqual(classify_file_category(r"D:\ComfyUI\models\foo.dat", "foo.dat"), "dev_ai")
        self.assertEqual(classify_file_category(r"D:\Docker\data\ext4.raw", "ext4.raw"), "dev_ai")
        self.assertEqual(classify_file_category(r"E:\Epic Games\GameA\pak.dat", "pak.dat"), "apps_archives")
        self.assertEqual(classify_file_category(r"D:\WeGameApps\lol\data.bin", "data.bin"), "apps_archives")
        self.assertEqual(classify_file_category(r"E:\JianyingPro\Drafts\clip.dat", "clip.dat"), "media_video")

    def test_hardlink_http_endpoint(self) -> None:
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
                req = urllib.request.Request(
                    f"http://127.0.0.1:{port}/api/duplicates/hardlink",
                    data=json.dumps({"groups": [], "dry_run": True}).encode("utf-8"),
                    headers={"Content-Type": "application/json"},
                    method="POST",
                )
                with urllib.request.urlopen(req, timeout=5) as resp:
                    self.assertEqual(resp.status, 200)
                    data = json.loads(resp.read().decode("utf-8"))
                    self.assertEqual(data["merged_count"], 0)
            finally:
                srv.shutdown()
                srv.server_close()


if __name__ == "__main__":
    unittest.main()
