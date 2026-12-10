import json
import tempfile
import unittest
from pathlib import Path

from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.python_scanner import find_duplicates_python, measure_tree_bounded
from disk_cleaner.modules.cache_auditor import execute_cleanup_items, scan_known_caches


class ScannerAndAuditorTests(unittest.TestCase):
    def test_measure_tree_bounded(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sub_a = root / "alpha"
            sub_b = root / "beta"
            sub_a.mkdir()
            sub_b.mkdir()
            (sub_a / "big.bin").write_bytes(b"x" * (2 * 1024 * 1024))
            (sub_b / "small.txt").write_bytes(b"y" * 100)

            res = measure_tree_bounded(root, max_depth=2, top_n=5, min_file_mb=1)
            self.assertGreaterEqual(res["measured_bytes"], 2 * 1024 * 1024)
            self.assertEqual(res["top_directories"][0]["path"], str(sub_a))
            self.assertEqual(Path(res["large_files"][0]["path"]).name, "big.bin")

    def test_find_duplicates_python_with_reference_dir(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "target_c"
            ref = Path(tmp) / "ref_e"
            target.mkdir()
            ref.mkdir()
            payload = b"ABCD1234" * (200 * 1024)  # ~1.6 MB
            (target / "copy_on_c.bin").write_bytes(payload)
            (ref / "master_on_e.bin").write_bytes(payload)
            (target / "unique.bin").write_bytes(b"ZZZZ" * (200 * 1024))

            groups = find_duplicates_python([target], reference_dirs=[ref], min_size_mb=1)
            self.assertEqual(len(groups), 1)
            files = {Path(f["path"]).name: f["is_reference"] for f in groups[0]["files"]}
            self.assertEqual(files, {"copy_on_c.bin": False, "master_on_e.bin": True})

    def test_custom_cache_rules_and_dry_run_cleanup(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            cache_dir = Path(tmp) / "fake_cache"
            cache_dir.mkdir()
            item_file = cache_dir / "junk.tmp"
            item_file.write_bytes(b"0" * 4096)

            rules_path = Path(tmp) / "rules.json"
            rules_path.write_text(
                json.dumps(
                    {
                        "rules": [
                            {
                                "id": "test_rule",
                                "module": "system_app_cache",
                                "name": "Test Cache",
                                "path": str(cache_dir),
                                "risk": "L1",
                                "action": "clean_children",
                                "reason": "test",
                            }
                        ]
                    }
                ),
                encoding="utf-8",
            )
            sb = Switchboard(settings_path=Path(tmp) / "settings.json")
            sb.set_allowed_drives([cache_dir.drive])
            ledger = Ledger(db_path=Path(tmp) / "ledger.db")

            scan = scan_known_caches(sb, rules_path=rules_path)
            self.assertEqual(scan["total_found"], 1)
            self.assertTrue(scan["items"][0]["cleanable"])

            res = execute_cleanup_items(scan["items"], sb, ledger, dry_run=True)
            self.assertTrue(res["dry_run"])
            self.assertEqual(res["results"][0]["moved_count"], 1)
            self.assertTrue(item_file.exists())

    def test_custom_exclusions_and_custom_rules_in_auditor(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            excluded_dir = Path(tmp) / "keep_me"
            custom_dir = Path(tmp) / "my_logs"
            excluded_dir.mkdir()
            custom_dir.mkdir()
            (excluded_dir / "a.tmp").write_bytes(b"1" * 2048)
            (custom_dir / "b.log").write_bytes(b"2" * 4096)

            rules_path = Path(tmp) / "empty_rules.json"
            rules_path.write_text('{"rules": []}', encoding="utf-8")

            sb = Switchboard(settings_path=Path(tmp) / "settings.json")
            sb.set_allowed_drives([custom_dir.drive])
            sb.update(
                {
                    "scope": {"custom_exclusions": [str(excluded_dir)]},
                    "custom_rules": [
                        {
                            "id": "custom_1",
                            "module": "system_app_cache",
                            "name": "My Logs",
                            "path": str(custom_dir),
                            "risk": "L1",
                            "action": "clean_children",
                            "reason": "user custom rule",
                        },
                        {
                            "id": "custom_excluded",
                            "module": "system_app_cache",
                            "name": "Should Skip",
                            "path": str(excluded_dir),
                            "risk": "L1",
                            "action": "clean_children",
                            "reason": "should be skipped by exclusion",
                        },
                    ],
                }
            )
            scan = scan_known_caches(sb, rules_path=rules_path)
            self.assertEqual(scan["total_found"], 1)
            self.assertEqual(scan["items"][0]["rule_id"], "custom_1")

    def test_czkawka_adapter_repeats_multi_dir_flags(self) -> None:
        from unittest.mock import patch
        from disk_cleaner.engines.czkawka_adapter import CzkawkaAdapter

        captured: list[list[str]] = []

        def fake_run(subargs: list[str]):
            captured.append(subargs)
            return []

        adapter = CzkawkaAdapter()
        with patch.object(adapter, "_run_json_command", side_effect=fake_run):
            adapter.scan_duplicates(
                ["C:\\", "D:\\"],
                reference_dirs=["E:\\", "F:\\"],
                min_size_mb=10,
                excluded_dirs=["C:\\Windows", "C:\\Program Files"],
            )
        self.assertEqual(
            captured[0],
            [
                "dup",
                "-d", "C:\\", "-d", "D:\\",
                "-m", str(10 * 1024 * 1024),
                "-s", "HASH", "-t", "BLAKE3",
                "-r", "E:\\", "-r", "F:\\",
                "-e", "C:\\Windows", "-e", "C:\\Program Files",
            ],
        )


if __name__ == "__main__":
    unittest.main()
