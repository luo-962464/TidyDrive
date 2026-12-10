import os
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core import guardrails
from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.hash_cache import HashCache, _compute_partial_hash, _compute_sha256
from disk_cleaner.engines.win32_fast_scanner import list_files_for_dedup_win32
from disk_cleaner.modules import migrator
from disk_cleaner.modules.cache_auditor import open_in_explorer


class BugHardeningTests(unittest.TestCase):
    def test_prepare_recycle_path_strips_extended_prefixes(self) -> None:
        self.assertEqual(guardrails._prepare_recycle_path(Path(r"\\?\C:\Temp\demo.txt")), r"C:\Temp\demo.txt")
        self.assertEqual(guardrails._prepare_recycle_path(Path(r"\\?\UNC\srv\share\f.bin")), r"\\srv\share\f.bin")

    def test_recycle_bin_batch_partial_locked_fallback(self) -> None:
        if os.name != "nt":
            return
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            a = root / "a.tmp"
            b = root / "b_locked.tmp"
            c = root / "c.tmp"
            for f in (a, b, c):
                f.write_text("x", encoding="utf-8")

            calls: list[list[str]] = []

            def _fake_shfileop(paths: list[str]) -> tuple[int, bool]:
                calls.append(list(paths))
                if len(paths) > 1:
                    return 32, True  # simulate batch failure due to one locked file
                if os.path.basename(paths[0]) == "b_locked.tmp":
                    return 32, True  # locked file fails
                Path(paths[0]).unlink(missing_ok=True)
                return 0, False

            with mock.patch("disk_cleaner.core.guardrails._shfileop_recycle", side_effect=_fake_shfileop):
                res = guardrails.move_to_recycle_bin([a, b, c], dry_run=False)

            self.assertEqual(len(res["moved"]), 2)
            self.assertFalse(a.exists())
            self.assertTrue(b.exists())
            self.assertFalse(c.exists())
            self.assertEqual(len(res["skipped"]), 1)
            self.assertIn("b_locked.tmp", res["skipped"][0]["path"])

    def test_cloud_placeholder_detection_and_dedup_skip(self) -> None:
        self.assertTrue(guardrails.is_cloud_placeholder(file_attrs=guardrails.FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS))
        self.assertTrue(guardrails.is_cloud_placeholder(file_attrs=guardrails.FILE_ATTRIBUTE_RECALL_ON_OPEN))
        self.assertTrue(guardrails.is_cloud_placeholder(file_attrs=guardrails.FILE_ATTRIBUTE_OFFLINE))
        self.assertFalse(guardrails.is_cloud_placeholder(file_attrs=0x20))  # FILE_ATTRIBUTE_ARCHIVE

        with tempfile.TemporaryDirectory() as tmp:
            p = Path(tmp) / "cloud_video.mp4"
            p.write_bytes(b"123456")
            with mock.patch("disk_cleaner.engines.hash_cache.is_cloud_placeholder", return_value=True):
                with self.assertRaises(OSError):
                    _compute_partial_hash(p, 6)
                with self.assertRaises(OSError):
                    _compute_sha256(p)

            # Non-NT branch in list_files_for_dedup_win32 honors is_cloud_placeholder too
            with (
                mock.patch("disk_cleaner.engines.win32_fast_scanner._find_first", None),
                mock.patch("disk_cleaner.engines.win32_fast_scanner._iter_win32_entries", return_value=[("cloud_video.mp4", False, False, 20_000_000, 1.0)]),
                mock.patch("disk_cleaner.engines.win32_fast_scanner.is_cloud_placeholder", return_value=True),
            ):
                grouped = list_files_for_dedup_win32([(Path(tmp), False)], min_bytes=1)
                self.assertEqual(grouped, {})

    def test_ledger_and_hash_cache_concurrent_threads(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ledger = Ledger(db_path=root / "ledger.db")
            cache = HashCache(db_path=root / "hash_cache.db")
            errors: list[Exception] = []

            def _worker(idx: int) -> None:
                try:
                    for n in range(10):
                        ledger.save_snapshot("C:", 1000 + n, 2000 + n, {f"C:\\app_{idx}": 1234})
                        ledger.record_operation(
                            action="test",
                            target_path=f"C:\\app_{idx}",
                            bytes_affected=100,
                            risk_level="L1",
                            status="ok",
                            detail="conc",
                        )
                        _ = ledger.list_snapshots("C:", limit=5)
                        cache.put_many([(f"c:\\file_{idx}_{n}", 1024, 1.0, "ph", "sha")])
                        _ = cache.get(f"c:\\file_{idx}_{n}", 1024, 1.0)
                except Exception as exc:
                    errors.append(exc)

            threads = [threading.Thread(target=_worker, args=(i,)) for i in range(6)]
            for t in threads:
                t.start()
            for t in threads:
                t.join()
            cache.close()
            self.assertEqual(errors, [])

    def test_migration_failed_robocopy_cleans_up_fresh_target_dir(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            src = root / "SampleCache"
            dst = root / "MigratedTarget" / "SampleCache"
            src.mkdir()
            (src / "data.bin").write_bytes(b"X" * 1024)

            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")

            fake_check = {
                "ready_for_junction_migration": True,
                "checks": [],
            }
            fake_rc = mock.MagicMock(returncode=16, stdout="ERROR: copy failed")
            with (
                mock.patch("disk_cleaner.modules.migrator.inspect_migration_candidate", return_value=fake_check),
                mock.patch("disk_cleaner.modules.migrator.subprocess.run", return_value=fake_rc),
            ):
                with self.assertRaises(RuntimeError):
                    migrator.execute_migration_transaction(str(src), str(dst), sb, ledger)

            # Fresh dst directory must be cleaned up so user can retry without FileExistsError
            self.assertFalse(dst.exists())

    def test_blocking_process_alias_matching(self) -> None:
        if os.name != "nt":
            return
        csv_out = '"Feishu.exe","1234","Console","1","10,000 K"\n"cloudmusic.exe","2222","Console","1","20,000 K"\n'
        with mock.patch(
            "disk_cleaner.modules.migrator.subprocess.run",
            return_value=subprocess.CompletedProcess(["tasklist"], 0, stdout=csv_out, stderr=""),
        ):
            self.assertIn("Feishu.exe", migrator._find_blocking_processes("LarkShell"))
            self.assertIn("cloudmusic.exe", migrator._find_blocking_processes("NetEase"))

    def test_open_in_explorer_preserves_junction_parent_and_debounces(self) -> None:
        if os.name != "nt":
            return
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            dst = root / "TargetDir"
            dst.mkdir()
            (dst / "f.bin").write_bytes(b"123")
            src = root / "OriginLink"
            subprocess.run(
                ["cmd", "/c", "mklink", "/J", str(src), str(dst)],
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            try:
                sb = Switchboard(settings_path=root / "settings.json")
                sb.set_allowed_drives([drv])
                time.sleep(0.5)
                with mock.patch("disk_cleaner.modules.cache_auditor.subprocess.Popen") as mock_popen:
                    r1 = open_in_explorer(str(src), sb, select_parent=True, cooldown_sec=10.0)
                    self.assertTrue(r1.get("opened"))
                    self.assertEqual(mock_popen.call_count, 1)
                    self.assertEqual(
                        mock_popen.call_args[0][0],
                        ["explorer.exe", f"/select,{os.path.abspath(str(src))}"],
                    )

                    r2 = open_in_explorer(str(src), sb, select_parent=True, cooldown_sec=10.0)
                    self.assertFalse(r2.get("opened"))
                    self.assertTrue(r2.get("debounced"))
                    self.assertEqual(mock_popen.call_count, 1)

                    time.sleep(0.5)
                    r3 = open_in_explorer(str(dst), sb, select_parent=False, cooldown_sec=0)
                    self.assertTrue(r3.get("opened"))
                    self.assertEqual(mock_popen.call_count, 2)
                    self.assertEqual(
                        mock_popen.call_args[0][0],
                        ["explorer.exe", os.path.abspath(str(dst))],
                    )
            finally:
                if src.exists() and migrator.is_reparse_point(src):
                    subprocess.run(
                        ["cmd", "/c", "rmdir", str(src)],
                        check=False,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )

    def test_restore_junction_to_origin_and_rollback_syncs_newer_files(self) -> None:
        if os.name != "nt":
            return
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")

            # Part A: direct restore_junction_to_origin (clean junction back to normal directory)
            src = root / "OriginSide" / "SampleAppCache"
            dst = root / "TargetSide" / "SampleAppCache"
            src.parent.mkdir(parents=True)
            dst.mkdir(parents=True)
            (dst / "latest.dat").write_bytes(b"NEW_DATA")
            (dst / "sub").mkdir()
            (dst / "sub" / "extra.txt").write_text("ok", encoding="utf-8")
            subprocess.run(
                ["cmd", "/c", "mklink", "/J", str(src), str(dst)],
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            ledger.save_migration("mig_restore_1", str(src), str(dst), "", 10, "completed_backup_cleaned")

            # Part B: rollback_migration with .bak_migrate present merges newer target files
            src2 = root / "OriginSide" / "SampleAppCache2"
            dst2 = root / "TargetSide" / "SampleAppCache2"
            bak2 = root / "OriginSide" / "SampleAppCache2.bak_migrate"
            dst2.mkdir(parents=True)
            bak2.mkdir(parents=True)
            (bak2 / "old.txt").write_bytes(b"OLD")
            (dst2 / "old.txt").write_bytes(b"OLD")
            (dst2 / "newer.txt").write_bytes(b"NEWER")
            subprocess.run(
                ["cmd", "/c", "mklink", "/J", str(src2), str(dst2)],
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            ledger.save_migration("mig_rb_sync", str(src2), str(dst2), str(bak2), 8, "completed_backup_kept")

            # Part C: rollback_migration without .bak_migrate falls back to restore_junction_to_origin
            src3 = root / "OriginSide" / "SampleAppCache3"
            dst3 = root / "TargetSide" / "SampleAppCache3"
            bak3 = root / "OriginSide" / "SampleAppCache3.bak_migrate"
            dst3.mkdir(parents=True)
            (dst3 / "live.txt").write_bytes(b"LIVE")
            subprocess.run(
                ["cmd", "/c", "mklink", "/J", str(src3), str(dst3)],
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            ledger.save_migration("mig_rb_nobak", str(src3), str(dst3), str(bak3), 4, "completed_backup_cleaned")

            try:
                fake_vol = {"drive": drv, "free_bytes": 50 * 1024**3}
                with (
                    mock.patch("disk_cleaner.modules.migrator._find_blocking_processes", return_value=[]),
                    mock.patch("disk_cleaner.modules.migrator.get_volume_info", return_value=fake_vol),
                    mock.patch("disk_cleaner.modules.migrator.move_to_recycle_bin", return_value=(1, [])),
                ):
                    migrator.restore_junction_to_origin(str(src), str(dst), sb, ledger, migration_id="mig_restore_1")
                    migrator.rollback_migration("mig_rb_sync", ledger, switchboard=sb)
                    migrator.rollback_migration("mig_rb_nobak", ledger, switchboard=sb)

                self.assertTrue(src.exists())
                self.assertFalse(migrator.is_reparse_point(src))
                self.assertEqual((src / "latest.dat").read_bytes(), b"NEW_DATA")
                self.assertEqual((src / "sub" / "extra.txt").read_text(encoding="utf-8"), "ok")
                self.assertEqual(ledger.get_migration("mig_restore_1")["status"], "rolled_back")

                self.assertTrue(src2.exists())
                self.assertFalse(migrator.is_reparse_point(src2))
                self.assertEqual((src2 / "old.txt").read_bytes(), b"OLD")
                self.assertEqual((src2 / "newer.txt").read_bytes(), b"NEWER")
                self.assertEqual(ledger.get_migration("mig_rb_sync")["status"], "rolled_back")

                self.assertTrue(src3.exists())
                self.assertFalse(migrator.is_reparse_point(src3))
                self.assertEqual((src3 / "live.txt").read_bytes(), b"LIVE")
                self.assertEqual(ledger.get_migration("mig_rb_nobak")["status"], "rolled_back")
            finally:
                for p in (src, src2, src3):
                    if p.exists() and migrator.is_reparse_point(p):
                        subprocess.run(
                            ["cmd", "/c", "rmdir", str(p)],
                            check=False,
                            stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL,
                        )

    def test_native_create_ntfs_junction_without_cmd_spawn(self) -> None:
        if os.name != "nt":
            return
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dst = root / "TargetData"
            dst.mkdir()
            (dst / "hello.txt").write_text("native-junction-ok", encoding="utf-8")
            src = root / "OriginJunction"
            try:
                with mock.patch("disk_cleaner.core.guardrails.subprocess.run") as m_cmd:
                    guardrails.create_ntfs_junction(src, dst)
                m_cmd.assert_not_called()
                self.assertTrue(guardrails.is_reparse_point(src))
                info = guardrails.resolve_reparse_target(src)
                self.assertEqual(info["kind"], "junction")
                self.assertTrue(info["target_exists"])
                self.assertEqual((src / "hello.txt").read_text(encoding="utf-8"), "native-junction-ok")
            finally:
                if src.exists() and guardrails.is_reparse_point(src):
                    subprocess.run(
                        ["cmd", "/c", "rmdir", str(src)],
                        check=False,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )


if __name__ == "__main__":
    unittest.main()
