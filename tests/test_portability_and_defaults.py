import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard, default_project_root, suggest_preferred_migration_drives
from disk_cleaner.modules.migrator import get_env_redirect_statuses, inspect_migration_candidate
from disk_cleaner.service import DiskCleanerService


class PortabilityAndDefaultsTests(unittest.TestCase):
    def test_no_personal_hardcoded_paths_in_defaults_rules_or_ui(self) -> None:
        root = default_project_root()
        settings_default = json.loads((root / "config" / "settings.default.json").read_text(encoding="utf-8"))
        self.assertEqual(settings_default["scope"]["allowed_drives"], [])
        self.assertEqual(settings_default["scope"]["preferred_migration_drives"], [])
        self.assertEqual(settings_default["engines"]["czkawka_cli"]["exe_path"], "")
        self.assertEqual(settings_default["engines"]["wiztree_csv"]["exe_path"], "")

        banned_markers = ("Lenovo", "Software_Installs", "效率软件", "09_DEV", "06_ds工作区", "477GB")
        for rel in (
            root / "config" / "settings.default.json",
            root / "config" / "rules_windows.json",
            root / "src" / "disk_cleaner" / "ui" / "index.html",
            root / "src" / "disk_cleaner" / "modules" / "migrator.py",
            root / "src" / "disk_cleaner" / "engines" / "czkawka_adapter.py",
            root / "src" / "disk_cleaner" / "core" / "guardrails.py",
        ):
            txt = rel.read_text(encoding="utf-8")
            for marker in banned_markers:
                self.assertNotIn(marker, txt, f"Found PC-specific marker {marker!r} in {rel}")

        ui_text = (root / "src" / "disk_cleaner" / "ui" / "index.html").read_text(encoding="utf-8")
        self.assertNotRegex(ui_text, r"(?<![A-Za-z0-9_])confirm\(")

    def test_open_recycle_bin_helper(self) -> None:
        from disk_cleaner.core import guardrails

        if os.name == "nt":
            guardrails._RECYCLE_BIN_LAST_OPEN = -100.0
            with mock.patch("disk_cleaner.core.guardrails.subprocess.Popen") as m_popen:
                res = guardrails.open_recycle_bin_folder(cooldown_sec=5.0)
                res_debounced = guardrails.open_recycle_bin_folder(cooldown_sec=5.0)
            self.assertTrue(res["opened"])
            self.assertFalse(res_debounced["opened"])
            self.assertTrue(res_debounced["debounced"])
            m_popen.assert_called_once_with(["explorer.exe", "shell:RecycleBinFolder"])

    def test_dynamic_drive_adaptation_for_cd_only_pc(self) -> None:
        with (
            mock.patch("disk_cleaner.core.switchboard.detect_fixed_drives", return_value=["C:", "D:"]),
            mock.patch("disk_cleaner.core.switchboard.get_volume_disk_number", side_effect=lambda d: 0 if d.startswith("C") else 1),
        ):
            pref = suggest_preferred_migration_drives(["C:", "D:"])
            self.assertEqual(pref, ["D:"])

            with tempfile.TemporaryDirectory() as tmp:
                sb = Switchboard(settings_path=Path(tmp) / "settings.json")
                cfg = sb.load()
                self.assertEqual(cfg["scope"]["allowed_drives"], ["C:", "D:"])
                self.assertEqual(cfg["scope"]["preferred_migration_drives"], ["D:"])
                self.assertEqual(sb.best_migration_drive(), "D:")

                env_list = get_env_redirect_statuses(sb.best_migration_drive())
                self.assertTrue(all(it["recommended_target"].startswith("D:\\") for it in env_list))

    def test_inspect_migration_same_physical_disk_warning_is_dynamic(self) -> None:
        if os.name != "nt":
            return
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "SampleBigApp"
            src.mkdir()
            (src / "blob.bin").write_bytes(b"A" * 4096)

            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives(["C:", "D:", "E:"])

            fake_vol = {"fs_type": "NTFS", "free_bytes": 100 * (1024**3), "free_gb": 100.0}
            # Scenario A: 1 physical SSD split into C: and D: -> no warning recommending non-existent E:
            with (
                mock.patch("disk_cleaner.modules.migrator.detect_fixed_drives", return_value=["C:", "D:"]),
                mock.patch("disk_cleaner.modules.migrator.get_volume_disk_number", return_value=0),
                mock.patch("disk_cleaner.modules.migrator.get_volume_info", return_value=fake_vol),
                mock.patch("disk_cleaner.modules.migrator._find_blocking_processes", return_value=[]),
            ):
                res_single_ssd = inspect_migration_candidate(str(src), sb, target_drive="D:")
                self.assertIsNone(res_single_ssd["d_drive_warning"])

            # Scenario B: D: shares Disk 0 with C:, while E: is on Disk 1 -> dynamic warning names E:
            with (
                mock.patch("disk_cleaner.modules.migrator.detect_fixed_drives", return_value=["C:", "D:", "E:"]),
                mock.patch("disk_cleaner.modules.migrator.get_volume_disk_number", side_effect=lambda d: 1 if d.startswith("E") else 0),
                mock.patch("disk_cleaner.modules.migrator.get_volume_info", return_value=fake_vol),
                mock.patch("disk_cleaner.modules.migrator._find_blocking_processes", return_value=[]),
            ):
                res_multi_ssd = inspect_migration_candidate(str(src), sb, target_drive="D:")
                self.assertIsNotNone(res_multi_ssd["d_drive_warning"])
                self.assertIn("E:", res_multi_ssd["d_drive_warning"])

    def test_service_get_settings_exposes_runtime_paths(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = DiskCleanerService(
                switchboard=Switchboard(settings_path=root / "settings.json"),
                ledger=Ledger(db_path=root / "ledger.db"),
            )
            paths = svc.get_settings()["_paths"]
            self.assertIn("python_exe", paths)
            self.assertIn("src_dir", paths)
            self.assertIn("best_data_drive", paths)
            self.assertTrue(Path(paths["src_dir"]).is_dir())

    def test_optional_tools_catalog_and_dynamic_binary_detection(self) -> None:
        from disk_cleaner.engines.tool_discovery import detect_tool_binary

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fake_exe_dir = root / "FakeCzkawka"
            fake_exe_dir.mkdir()
            fake_bin = fake_exe_dir / "czkawka_cli.exe"
            fake_bin.write_bytes(b"MZ")

            found = detect_tool_binary(("czkawka_cli.exe",), extra_dirs=(fake_exe_dir,))
            self.assertEqual(found, str(fake_bin))

            svc = DiskCleanerService(
                switchboard=Switchboard(settings_path=root / "settings.json"),
                ledger=Ledger(db_path=root / "ledger.db"),
            )
            svc.update_settings({"engines": {"czkawka_cli": {"exe_path": str(fake_bin), "enabled": True}}})
            with (
                mock.patch("disk_cleaner.engines.tool_discovery.detect_everything_installation", return_value=None),
                mock.patch("disk_cleaner.engines.tool_discovery.detect_wiztree_installation", return_value=None),
                mock.patch("disk_cleaner.engines.everything_adapter.EverythingAdapter.health_check", return_value={"available": False}),
            ):
                cat = svc.get_optional_tools_catalog()
            by_id = {t["id"]: t for t in cat["tools"]}
            self.assertEqual(set(by_id.keys()), {"everything_http", "czkawka_cli", "wiztree_csv"})
            self.assertTrue(by_id["czkawka_cli"]["installed"])
            self.assertTrue(by_id["czkawka_cli"]["online"])
            self.assertFalse(by_id["wiztree_csv"]["installed"])
            self.assertTrue(by_id["everything_http"]["download_url"].startswith("https://"))

    def test_browse_picker_falls_back_to_winforms_when_tkinter_missing(self) -> None:
        if os.name != "nt":
            return
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = DiskCleanerService(
                switchboard=Switchboard(settings_path=root / "settings.json"),
                ledger=Ledger(db_path=root / "ledger.db"),
            )
            fake_tk_fail = mock.MagicMock(returncode=1, stdout="", stderr="ModuleNotFoundError: No module named 'tkinter'")
            fake_ps_ok = mock.MagicMock(returncode=0, stdout=str(root / "PickedDir") + "\n", stderr="")
            with mock.patch("disk_cleaner.service.subprocess.run", side_effect=[fake_tk_fail, fake_ps_ok]) as m_run:
                res = svc.browse_folder(str(root))
            self.assertEqual(res["selected"], os.path.normpath(str(root / "PickedDir")))
            self.assertEqual(m_run.call_count, 2)
            self.assertEqual(m_run.call_args_list[1].args[0][0], "powershell")

    def test_app_profile_outside_root_single_instance_probe_and_crlf_cmd_scripts(self) -> None:
        from disk_cleaner.app import _app_browser_profile_dir, _find_app_browser_exe, _probe_running_server

        root = default_project_root()
        profile_dir = _app_browser_profile_dir()
        # Browser runtime profile must live in OS temp, never inside app folder (avoids Edge locking deletion)
        self.assertNotIn(str(root).lower(), str(profile_dir).lower())

        # _find_app_browser_exe returns None or an existing executable path
        exe = _find_app_browser_exe()
        if exe is not None:
            self.assertTrue(os.path.isfile(exe))

        # _probe_running_server returns False on unused ephemeral port
        self.assertFalse(_probe_running_server(59997))

        # Batch scripts on Windows MUST use CRLF line endings so cmd.exe never mis-seeks lines
        for cmd_name in ("launch.cmd", "uninstall.cmd"):
            raw = (root / cmd_name).read_bytes()
            self.assertGreater(len(raw), 0)
            self.assertEqual(raw.count(b"\r\n"), raw.count(b"\n"), f"{cmd_name} must use CRLF line endings")

    def test_app_serves_favicon_ico_and_app_icon_png(self) -> None:
        import http.server
        import threading
        import urllib.request
        from disk_cleaner.app import make_handler

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = DiskCleanerService(
                switchboard=Switchboard(settings_path=root / "settings.json"),
                ledger=Ledger(db_path=root / "ledger.db"),
            )
            srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), make_handler(svc, threading.Event()))
            port = srv.server_address[1]
            t = threading.Thread(target=srv.serve_forever, daemon=True)
            t.start()
            try:
                html_bytes = urllib.request.urlopen(f"http://127.0.0.1:{port}/").read()
                ico_bytes = urllib.request.urlopen(f"http://127.0.0.1:{port}/favicon.ico").read()
                png_bytes = urllib.request.urlopen(f"http://127.0.0.1:{port}/app-icon.png").read()
                self.assertIn(b"/app-icon.png", html_bytes)
                self.assertTrue(ico_bytes.startswith(b"\x00\x00\x01\x00"))
                self.assertTrue(png_bytes.startswith(b"\x89PNG\r\n\x1a\n"))
            finally:
                srv.shutdown()
                srv.server_close()

    def test_create_desktop_shortcut_and_silent_launcher(self) -> None:
        root = default_project_root()
        self.assertTrue((root / "launch.pyw").is_file())
        exe_path = root / "TidyDrive.exe"
        if exe_path.is_file():
            raw = exe_path.read_bytes()
            self.assertEqual(raw[:2], b"MZ")
            pe_off = int.from_bytes(raw[0x3C:0x40], "little")
            self.assertEqual(raw[pe_off:pe_off + 4], b"PE\x00\x00")
            subsystem = int.from_bytes(raw[pe_off + 24 + 68:pe_off + 24 + 70], "little")
            # IMAGE_SUBSYSTEM_WINDOWS_GUI = 2 (no conhost.exe black box)
            self.assertEqual(subsystem, 2)
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            svc = DiskCleanerService(
                switchboard=Switchboard(settings_path=tmp_path / "settings.json"),
                ledger=Ledger(db_path=tmp_path / "ledger.db"),
            )
            self.assertEqual(svc.get_settings()["ui"]["lang"], "zh-CN")
            if os.name == "nt":
                desk = tmp_path / "Desktop"
                res = svc.create_desktop_shortcut(desktop_dir=desk)
                self.assertTrue(res["created"])
                self.assertTrue(Path(res["path"]).is_file())
                self.assertIn(Path(res["path"]).name, ("TidyDrive 磁盘轻收纳.lnk", "TidyDrive.lnk"))
                if exe_path.is_file():
                    self.assertTrue(res["target"].endswith("TidyDrive.exe"))


if __name__ == "__main__":
    unittest.main()
