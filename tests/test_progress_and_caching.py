import json
import os
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.progress import JobTracker
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.win32_fast_scanner import scan_tree_win32_fast
from disk_cleaner.modules.cache_auditor import scan_known_caches
from disk_cleaner.service import DiskCleanerService


class ProgressAndCachingTests(unittest.TestCase):
    def test_job_tracker_progress_and_scope_superseding(self) -> None:
        tracker = JobTracker()
        j1 = tracker.start("job_1", "tree", "scanning C")
        j2 = tracker.start("job_2", "tree", "scanning D")
        self.assertIsNotNone(j1)
        self.assertIsNotNone(j2)
        assert j1 is not None and j2 is not None
        self.assertTrue(j1.cancel_event.is_set())
        self.assertFalse(j2.cancel_event.is_set())

        tracker.update(j2, stage="scanning D", completed=3, total=6, nodes_visited=1200)
        snap = tracker.get("job_2")
        self.assertIsNotNone(snap)
        assert snap is not None
        self.assertEqual(snap["percent"], 50.0)
        self.assertEqual(snap["nodes_visited"], 1200)
        self.assertFalse(snap["done"])

        tracker.finish(j2, cached=False, stage="done")
        done_snap = tracker.get("job_2")
        assert done_snap is not None
        self.assertTrue(done_snap["done"])
        self.assertEqual(done_snap["percent"], 100.0)

    def test_scan_known_caches_drive_filter_and_progress_cb(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = (os.path.splitdrive(str(root))[0] or "C:").upper()
            other_drv = "Z:" if drv != "Z:" else "Y:"
            d1 = root / "cache1"
            d2 = root / "cache2"
            d1.mkdir()
            d2.mkdir()
            (d1 / "a.tmp").write_bytes(b"1" * 1024)
            (d2 / "b.tmp").write_bytes(b"2" * 2048)

            rules_path = root / "rules.json"
            rules_path.write_text(
                json.dumps(
                    {
                        "rules": [
                            {
                                "id": "r1",
                                "module": "system_app_cache",
                                "name": "Rule One",
                                "path": str(d1),
                                "risk": "L1",
                                "action": "clean_children",
                                "reason": "test",
                            },
                            {
                                "id": "r2",
                                "module": "system_app_cache",
                                "name": "Rule Two",
                                "path": str(d2),
                                "risk": "L1",
                                "action": "clean_children",
                                "reason": "test",
                            },
                        ]
                    }
                ),
                encoding="utf-8",
            )
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv, other_drv])

            events: list[tuple[int, int, str]] = []
            res_match = scan_known_caches(
                sb,
                rules_path=rules_path,
                drive_filter=drv,
                progress_cb=lambda done, total, label: events.append((done, total, label)),
            )
            self.assertEqual(res_match["total_found"], 2)
            self.assertEqual(events[-1][0], 2)
            self.assertEqual(events[-1][1], 2)

            if os.name == "nt":
                res_other = scan_known_caches(sb, rules_path=rules_path, drive_filter=other_drv)
                self.assertEqual(res_other["total_found"], 0)

    def test_win32_scanner_progress_and_cancellation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for idx in range(3):
                sub = root / f"dir_{idx}"
                sub.mkdir()
                (sub / "f.bin").write_bytes(b"x" * 1024)

            cb_calls: list[tuple[int, int]] = []
            res_ok = scan_tree_win32_fast(
                root,
                max_depth=2,
                min_file_mb=1,
                progress_cb=lambda done, total, _nodes, _p: cb_calls.append((done, total)),
            )
            self.assertTrue(cb_calls)
            self.assertEqual(cb_calls[-1][0], 3)
            self.assertEqual(cb_calls[-1][1], 3)
            self.assertFalse(res_ok["stats"]["cancelled"])

            ev = threading.Event()
            ev.set()
            res_cancel = scan_tree_win32_fast(root, max_depth=2, cancel_event=ev)
            self.assertTrue(res_cancel["stats"]["cancelled"])

    def test_service_breakdown_and_tree_ttl_caching_and_invalidation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sub = root / "sub"
            sub.mkdir()
            (sub / "big.bin").write_bytes(b"A" * (1024 * 1024))

            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")
            svc = DiskCleanerService(switchboard=sb, ledger=ledger)

            fake_bd = {
                "volume": {"drive": drv, "total_bytes": 100, "used_bytes": 40, "free_bytes": 60},
                "segments": [],
                "reclaimable_bytes": 0,
                "usn_journal": {},
            }
            with mock.patch("disk_cleaner.modules.drive_insight.get_storage_breakdown", return_value=fake_bd) as m_bd:
                first = svc.get_storage_breakdown(drv, job_id="j_bd_1")
                second = svc.get_storage_breakdown(drv, job_id="j_bd_2")
                self.assertFalse(first["cached"])
                self.assertTrue(second["cached"])
                self.assertEqual(m_bd.call_count, 1)
                self.assertTrue(svc.jobs.get("j_bd_2")["cached"])

                svc.update_settings({"ui": {"theme": "dark", "low_space_hint": True}})
                third = svc.get_storage_breakdown(drv, job_id="j_bd_3")
                self.assertTrue(third["cached"])
                self.assertEqual(m_bd.call_count, 1)

                svc.update_settings({"scope": {"low_space_warning_gb": 25.0}})
                fourth = svc.get_storage_breakdown(drv, job_id="j_bd_4")
                self.assertFalse(fourth["cached"])
                self.assertEqual(m_bd.call_count, 2)

            tree_1 = svc.scan_directory_tree(str(root), min_file_mb=1, job_id="j_tree_1")
            tree_2 = svc.scan_directory_tree(str(root), min_file_mb=1, job_id="j_tree_2")
            tree_3 = svc.scan_directory_tree(str(root), min_file_mb=1, force_refresh=True, job_id="j_tree_3")
            self.assertFalse(tree_1["cached"])
            self.assertTrue(tree_2["cached"])
            self.assertFalse(tree_3["cached"])


if __name__ == "__main__":
    unittest.main()
