import tempfile
import unittest
from pathlib import Path

from disk_cleaner.core.switchboard import ModuleDisabledError, Switchboard


class SwitchboardTests(unittest.TestCase):
    def _make_sb(self, tmpdir: str) -> Switchboard:
        return Switchboard(settings_path=Path(tmpdir) / "settings.json")

    def test_module_and_mcp_switches(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            sb = self._make_sb(tmp)
            # All 5 core modules default to enabled, and turning one off blocks it
            self.assertTrue(sb.is_module_allowed("duplicate_finder", caller="local"))
            sb.set_module_state("duplicate_finder", enabled=False)
            self.assertFalse(sb.is_module_allowed("duplicate_finder", caller="local"))
            with self.assertRaises(ModuleDisabledError):
                sb.require_module("duplicate_finder", caller="local")

            # Enable locally, keep mcp_read disabled
            sb.set_module_state("duplicate_finder", enabled=True, mcp_read=False, mcp_propose=False)
            self.assertTrue(sb.is_module_allowed("duplicate_finder", caller="local"))
            self.assertFalse(sb.is_module_allowed("duplicate_finder", caller="mcp_read"))

            # Enable mcp_read and mcp_propose, then turn off global MCP master switch
            sb.set_module_state("duplicate_finder", mcp_read=True, mcp_propose=True)
            self.assertTrue(sb.is_module_allowed("duplicate_finder", caller="mcp_propose"))
            sb.set_mcp_enabled(False)
            self.assertFalse(sb.is_module_allowed("duplicate_finder", caller="mcp_read"))
            self.assertTrue(sb.is_module_allowed("duplicate_finder", caller="local"))

    def test_drive_scope_allowlist(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            sb = self._make_sb(tmp)
            sb.set_allowed_drives(["C:", "E:"])
            self.assertTrue(sb.is_drive_allowed(r"C:\Temp"))
            self.assertTrue(sb.is_drive_allowed(r"E:\09_DEV"))
            self.assertFalse(sb.is_drive_allowed(r"D:\Data"))

    def test_custom_exclusions_and_reset_defaults(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            sb = self._make_sb(tmp)
            protected = str(Path(tmp) / "ProtectedVault")
            sb.update({"scope": {"custom_exclusions": [protected], "low_space_warning_gb": 35.0}})
            self.assertTrue(sb.is_path_excluded(protected))
            self.assertTrue(sb.is_path_excluded(str(Path(protected) / "nested" / "file.txt")))
            self.assertFalse(sb.is_path_excluded(str(Path(tmp) / "Other")))

            restored = sb.reset_to_defaults()
            self.assertEqual(restored["scope"]["custom_exclusions"], [])
            self.assertEqual(restored["scope"]["low_space_warning_gb"], 20.0)


if __name__ == "__main__":
    unittest.main()
