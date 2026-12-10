import os
import tempfile
import unittest
from pathlib import Path

from disk_cleaner.core.guardrails import (
    RiskLevel,
    check_path_safety,
    move_to_recycle_bin,
)


class GuardrailsTests(unittest.TestCase):
    def test_immutable_system_paths_blocked(self) -> None:
        for bad in [
            r"C:\Windows",
            r"C:\Windows\System32",
            r"C:\Program Files",
            r"C:\Program Files (x86)",
            r"C:\Users",
            r"C:\\",
            r"E:\repo\.git",
            r"C:\Users\Lenovo\.ssh",
        ]:
            verdict = check_path_safety(bad, operation="recycle", risk=RiskLevel.L1)
            self.assertFalse(verdict.allowed, f"Expected blocked: {bad}")

    def test_windows_allowlisted_cache_subdirs_allowed(self) -> None:
        for ok_path in [
            r"C:\Windows\Temp\sample.tmp",
            r"C:\Windows\Minidump\crash.dmp",
            r"C:\Windows\SoftwareDistribution\Download\abc",
        ]:
            verdict = check_path_safety(ok_path, operation="recycle", risk=RiskLevel.L1)
            self.assertTrue(verdict.allowed, f"Expected allowed: {ok_path} ({verdict.reason})")

    def test_l3_forbidden_from_deletion(self) -> None:
        verdict = check_path_safety(r"E:\some_data\chat", operation="recycle", risk=RiskLevel.L3)
        self.assertFalse(verdict.allowed)

    def test_dry_run_recycle_bin_does_not_delete(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            f = Path(tmp) / "cache.tmp"
            f.write_bytes(b"hello")
            res = move_to_recycle_bin([f, r"C:\Windows\System32"], dry_run=True)
            self.assertTrue(f.exists())
            self.assertEqual(len(res["would_move"]), 1)
            self.assertEqual(len(res["skipped"]), 1)


if __name__ == "__main__":
    unittest.main()
