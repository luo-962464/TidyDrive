import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.czkawka_adapter import _normalize_duplicates
from disk_cleaner.engines.hash_cache import HashCache, find_duplicates_native
from disk_cleaner.engines.win32_fast_scanner import scan_tree_win32_fast
from disk_cleaner.modules.duplicate_finder import find_duplicates


class Win32FastEngineTests(unittest.TestCase):
    def test_scan_tree_win32_fast_matches_expected_sizes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            a = root / "folder_a"
            b = root / "folder_b"
            a.mkdir()
            b.mkdir()
            (a / "big.dat").write_bytes(b"X" * (2 * 1024 * 1024))
            (b / "small.txt").write_bytes(b"hi")

            res = scan_tree_win32_fast(root, max_depth=3, top_n=10, min_file_mb=1)
            self.assertEqual(res["engine"], "win32_native")
            self.assertEqual(res["measured_bytes"], 2 * 1024 * 1024 + 2)
            self.assertEqual(res["top_directories"][0]["path"], str(a.resolve()))
            self.assertEqual(Path(res["large_files"][0]["path"]).name, "big.dat")

    def test_find_duplicates_native_and_hash_cache_reuse(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "c_side"
            ref = root / "e_side"
            target.mkdir()
            ref.mkdir()
            payload = b"NATIVE_DUP_" * (150 * 1024)
            f_c = target / "dup_c.bin"
            f_e = ref / "keep_e.bin"
            f_c.write_bytes(payload)
            f_e.write_bytes(payload)
            db_path = root / "hash_cache.db"

            # First run computes and persists hashes
            groups1 = find_duplicates_native(
                [target],
                reference_dirs=[ref],
                min_size_mb=1,
                cache_db_path=db_path,
            )
            self.assertEqual(len(groups1), 1)
            self.assertEqual(groups1[0]["engine"], "win32_native")

            # Verify cache populated
            hc = HashCache(db_path)
            try:
                st = f_c.stat()
                ph, full = hc.get(str(f_c.resolve()).lower(), st.st_size, st.st_mtime)
                self.assertIsNotNone(ph)
                self.assertEqual(full, groups1[0]["hash"])
            finally:
                hc.close()

            # Second run hits cache cleanly
            groups2 = find_duplicates_native(
                [target],
                reference_dirs=[ref],
                min_size_mb=1,
                cache_db_path=db_path,
            )
            self.assertEqual(groups1[0]["hash"], groups2[0]["hash"])

    def test_duplicate_finder_uses_native_when_czkawka_disabled(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "scan"
            target.mkdir()
            data = b"Z" * (1200 * 1024)
            (target / "one.bin").write_bytes(data)
            (target / "two.bin").write_bytes(data)

            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([target.drive])
            sb.set_engine_enabled("czkawka_cli", False)

            res = find_duplicates([str(target)], sb, min_size_mb=1)
            self.assertEqual(res["engine"], "win32_native")
            self.assertEqual(res["total_groups"], 1)

    def test_duplicate_hardlink_exclusion_overlap_ref_and_over_50_groups(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            sb.set_engine_enabled("czkawka_cli", False)

            # 1) Hardlinks on same volume must NOT be reported as duplicate reclaimable files
            hl_dir = root / "hardlinks"
            hl_dir.mkdir()
            orig = hl_dir / "orig.bin"
            orig.write_bytes(b"H" * (1100 * 1024))
            link_copy = hl_dir / "link.bin"
            try:
                os.link(orig, link_copy)
                has_hl = True
            except OSError:
                has_hl = False
            if has_hl:
                res_hl = find_duplicates([str(hl_dir)], sb, min_size_mb=1)
                self.assertEqual(res_hl["total_groups"], 0)

            # 2) Target dir containing reference_dirs subfolder must preserve is_reference=True
            # and count reclaimable_bytes only for non-reference files
            scan_root = root / "scan_root"
            ref_sub = scan_root / "keep_ref"
            ref_sub.mkdir(parents=True)
            payload = b"OVERLAP_" * (140 * 1024)
            (ref_sub / "r1.bin").write_bytes(payload)
            (ref_sub / "r2.bin").write_bytes(payload)
            (scan_root / "del1.bin").write_bytes(payload)
            res_ov = find_duplicates(
                [str(scan_root)],
                sb,
                reference_dirs=[str(ref_sub)],
                min_size_mb=1,
            )
            self.assertEqual(res_ov["total_groups"], 1)
            grp = res_ov["groups"][0]
            self.assertEqual(grp["reclaimable_bytes"], len(payload))
            ref_flags = {Path(f["path"]).name: f["is_reference"] for f in grp["files"]}
            self.assertTrue(ref_flags["r1.bin"])
            self.assertTrue(ref_flags["r2.bin"])
            self.assertFalse(ref_flags["del1.bin"])

            # 3) Missing targets report engine='none' with missing_targets populated
            missing_dir = root / "does_not_exist"
            res_miss = find_duplicates([str(missing_dir)], sb, min_size_mb=1)
            self.assertEqual(res_miss["engine"], "none")
            self.assertEqual(res_miss["missing_targets"], [str(missing_dir)])

            # 4) More than 50 duplicate groups are no longer hard-truncated to 50
            fake_55 = [
                {
                    "hash": f"h_{i}",
                    "size_bytes": 1024 * 1024,
                    "reclaimable_bytes": 1024 * 1024,
                    "files": [
                        {"path": f"a_{i}.bin", "size_bytes": 1024 * 1024, "is_reference": False},
                        {"path": f"b_{i}.bin", "size_bytes": 1024 * 1024, "is_reference": False},
                    ],
                    "engine": "win32_native",
                }
                for i in range(55)
            ]
            with mock.patch("disk_cleaner.modules.duplicate_finder.find_duplicates_native", return_value=fake_55):
                res_55 = find_duplicates([str(scan_root)], sb, min_size_mb=1)
            self.assertEqual(res_55["total_groups"], 55)
            self.assertEqual(len(res_55["groups"]), 55)

    def test_czkawka_normalize_drops_single_or_all_ref_groups(self) -> None:
        raw = {
            "1048576": [
                [{"path": r"E:\Keep\only_one.iso", "size": 1048576}],
                [
                    {"path": r"E:\Keep\ref1.iso", "size": 1048576},
                    {"path": r"E:\Keep\ref2.iso", "size": 1048576},
                ],
                [
                    {"path": r"E:\Keep\master.iso", "size": 2097152},
                    {"path": r"E:\Keep\master_copy.iso", "size": 2097152},
                    {"path": r"C:\Users\me\dup.iso", "size": 2097152},
                ],
            ]
        }
        groups = _normalize_duplicates(raw, reference_dirs=[r"E:\Keep"])
        self.assertEqual(len(groups), 1)
        self.assertEqual(groups[0]["reclaimable_bytes"], 2097152)
        self.assertEqual(len(groups[0]["files"]), 3)


if __name__ == "__main__":
    unittest.main()
