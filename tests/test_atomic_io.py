import json
import os
import tempfile
import unittest
from pathlib import Path

from disk_cleaner.core.atomic_io import file_lock, is_pid_alive, write_json_atomic


class AtomicIoTests(unittest.TestCase):
    def test_write_json_atomic_utf8_and_no_leftover_tmp(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "settings.json"
            payload = {"name": "多盘清理助手", "drives": ["C:", "E:"]}
            write_json_atomic(target, payload)
            loaded = json.loads(target.read_text(encoding="utf-8"))
            self.assertEqual(loaded, payload)
            siblings = [p.name for p in Path(tmp).iterdir()]
            self.assertEqual(siblings, ["settings.json"])

    def test_file_lock_and_stale_pid_takeover(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "state.json"
            lock_path = Path(tmp) / "state.json.lock"
            # Plant a stale lock owned by an invalid/dead PID.
            lock_path.write_text("99999999\n", encoding="utf-8")

            with file_lock(target, timeout_sec=1.0):
                self.assertTrue(lock_path.exists())
                self.assertEqual(lock_path.read_text(encoding="utf-8").strip(), str(os.getpid()))
            self.assertFalse(lock_path.exists())

    def test_is_pid_alive_self(self) -> None:
        self.assertTrue(is_pid_alive(os.getpid()))
        self.assertFalse(is_pid_alive(99999999))


if __name__ == "__main__":
    unittest.main()
