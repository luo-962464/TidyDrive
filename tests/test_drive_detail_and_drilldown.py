import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.win32_fast_scanner import classify_file_category, scan_drive_breakdown_win32
from disk_cleaner.modules.drive_insight import get_storage_breakdown, list_directory_children


class DriveDetailAndDrilldownTests(unittest.TestCase):
    def test_classify_and_scan_drive_breakdown_win32(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "fake_drive"
            root.mkdir()
            (root / "Movies").mkdir()
            (root / "Movies" / "clip.mp4").write_bytes(b"V" * 4096)
            (root / "ollama").mkdir()
            (root / "ollama" / "qwen.gguf").write_bytes(b"M" * 8192)
            (root / "Software_Installs").mkdir()
            (root / "Software_Installs" / "setup.exe").write_bytes(b"A" * 2048)
            (root / "Docs").mkdir()
            (root / "Docs" / "notes.pdf").write_bytes(b"D" * 1024)
            (root / "TempFiles").mkdir()
            (root / "TempFiles" / "junk.tmp").write_bytes(b"T" * 512)

            self.assertEqual(classify_file_category(r"E:\Movies\clip.mp4"), "media_video")
            self.assertEqual(classify_file_category(r"E:\ollama\qwen.gguf"), "dev_ai")
            self.assertEqual(classify_file_category(r"D:\Software_Installs\setup.exe"), "apps_archives")
            self.assertEqual(classify_file_category(r"E:\Docs\notes.pdf"), "docs_office")
            self.assertEqual(classify_file_category(r"C:\TempFiles\junk.tmp"), "cache_temp")

            res = scan_drive_breakdown_win32(root, max_depth=3, min_file_mb=1)
            cats = res["category_bytes"]
            self.assertEqual(cats["media_video"], 4096)
            self.assertEqual(cats["dev_ai"], 8192)
            self.assertEqual(cats["apps_archives"], 2048)
            self.assertEqual(cats["docs_office"], 1024)
            self.assertEqual(cats["cache_temp"], 512)
            self.assertEqual(res["top_folders"][0]["name"], "ollama")
            self.assertIn("dev_ai", res["category_samples"])

    def test_data_drive_storage_breakdown_detailed_segments(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives(["C:", "E:"])

            if os.name != "nt":
                return

            fake_vol = {
                "drive": "E:",
                "label": "DataDisk",
                "fs_type": "NTFS",
                "total_bytes": 100_000_000,
                "used_bytes": 40_000_000,
                "free_bytes": 60_000_000,
                "total_gb": 0.09,
                "free_gb": 0.06,
                "used_pct": 40.0,
            }
            fake_scan = {
                "category_bytes": {
                    "cache_temp": 1_000_000,
                    "media_video": 10_000_000,
                    "dev_ai": 8_000_000,
                    "apps_archives": 6_000_000,
                    "docs_office": 3_000_000,
                },
                "top_folders": [{"path": "E:\\Movies", "name": "Movies", "size_bytes": 10_000_000, "category": "media_video", "is_dir": True}],
                "large_files": [{"path": "E:\\Movies\\video.mp4", "name": "video.mp4", "size_bytes": 5_000_000, "category": "media_video", "is_dir": False}],
                "category_samples": {"media_video": [{"path": "E:\\Movies\\video.mp4", "name": "video.mp4", "size_bytes": 5_000_000, "category": "media_video", "is_dir": False}]},
                "stats": {"truncated": False},
            }
            with (
                mock.patch("disk_cleaner.modules.drive_insight.get_volume_info", return_value=fake_vol),
                mock.patch("disk_cleaner.modules.drive_insight.scan_drive_breakdown_win32", return_value=fake_scan),
                mock.patch("disk_cleaner.modules.cache_auditor.scan_known_caches", return_value={"items": [], "reclaimable_bytes": 0}),
            ):
                res = get_storage_breakdown("E:", sb)

            self.assertEqual(res["detail_mode"], "data_drive_detailed")
            seg_map = {s["id"]: s for s in res["segments"]}
            self.assertEqual(
                set(seg_map.keys()),
                {"cache_temp", "media_video", "dev_ai", "apps_archives", "docs_office", "other_used", "free"},
            )
            self.assertEqual(sum(s["bytes"] for s in res["segments"]), 100_000_000)
            self.assertEqual(seg_map["media_video"]["bytes"], 10_000_000)
            self.assertEqual(res["top_folders"][0]["name"], "Movies")

    def test_list_directory_children_drilldown_and_exclusion(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            cfg_root = Path(tmp)
            scan_root = cfg_root / "browse_target"
            scan_root.mkdir()
            drv = (os.path.splitdrive(str(cfg_root))[0] or "C:").upper()
            sub_a = scan_root / "Alpha"
            sub_ex = scan_root / "SecretExcluded"
            sub_a.mkdir()
            sub_ex.mkdir()
            (sub_a / "pack.zip").write_bytes(b"Z" * 4096)
            (scan_root / "root_doc.pdf").write_bytes(b"P" * 1024)
            (sub_ex / "hidden.bin").write_bytes(b"H" * 16384)

            sb = Switchboard(settings_path=cfg_root / "settings.json")
            sb.set_allowed_drives([drv])
            sb.update({"scope": {"custom_exclusions": [str(sub_ex)]}})

            res = list_directory_children(str(scan_root), sb, top_n=20)
            names = [c["name"] for c in res["children"]]
            self.assertNotIn("SecretExcluded", names)
            self.assertEqual(names[:2], ["Alpha", "root_doc.pdf"])
            self.assertEqual(res["children"][0]["category"], "apps_archives")
            self.assertEqual(res["children"][1]["category"], "docs_office")


if __name__ == "__main__":
    unittest.main()
