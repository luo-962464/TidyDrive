import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.switchboard import default_data_dir, is_running_from_archive_temp


class V18PortabilityAndSignPathTests(unittest.TestCase):
    def test_is_running_from_archive_temp(self) -> None:
        self.assertTrue(is_running_from_archive_temp(r"C:\Users\Test\AppData\Local\Temp\Rar$EXa1234\TidyDrive"))
        self.assertTrue(is_running_from_archive_temp(r"C:\Users\Test\AppData\Local\Temp\7zO12345\TidyDrive"))
        self.assertTrue(is_running_from_archive_temp(r"C:\Users\Test\Downloads\TidyDrive.zip\TidyDrive"))
        self.assertFalse(is_running_from_archive_temp(r"D:\Tools\TidyDrive"))

    def test_default_data_dir_falls_back_when_readonly(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fake_local = root / "localapp"
            with mock.patch.dict(os.environ, {"LOCALAPPDATA": str(fake_local)}):
                with mock.patch.object(Path, "write_text", side_effect=PermissionError("read-only")):
                    chosen = default_data_dir(root / "ProgramFilesApp")
            self.assertEqual(chosen, fake_local / "TidyDrive" / "data")
            self.assertTrue(chosen.exists())

    def test_signpath_workflow_and_policy_present(self) -> None:
        repo = Path(__file__).resolve().parents[1]
        wf = repo / ".github" / "workflows" / "release.yml"
        if not (repo / ".github").exists():
            self.skipTest("Portable bundle does not ship .github workflows")
        readme = repo / "README.md"
        self.assertTrue(wf.is_file())
        self.assertIn("signpath/github-action-submit-signing-request", wf.read_text(encoding="utf-8"))
        self.assertIn("Code Signing Policy", readme.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
