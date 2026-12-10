"""Regression tests covering all Engine (E1-E6), Core (B-1..B-6), and MCP/Module (DEF-1..DEF-6) fixes."""

from __future__ import annotations

import os
import re
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.atomic_io import file_lock, write_text_atomic
from disk_cleaner.core.guardrails import RiskLevel, check_path_safety, create_ntfs_junction, is_reparse_point, move_to_recycle_bin
from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.czkawka_adapter import _normalize_big_files, _normalize_duplicates
from disk_cleaner.engines.everything_adapter import EverythingAdapter
from disk_cleaner.engines.local_index import LocalFileIndex, build_drive_index
from disk_cleaner.engines.python_scanner import find_duplicates_python, measure_tree_bounded
from disk_cleaner.mcp_server import _APP_ONLY_TOOLS, APP_URI, McpServer
from disk_cleaner.modules import migrator
from disk_cleaner.service import DiskCleanerService


class SecurityAndHardeningTests(unittest.TestCase):
    def test_e1_everything_query_non_empty_results_works(self) -> None:
        ad = EverythingAdapter()
        payload = {"results": [{"name": "big.iso", "path": r"D:\ISOs", "size": "1048576", "type": "file"}]}
        with mock.patch.object(ad, "_request_json", return_value=payload):
            rows = ad.query("*.iso")
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["name"], "big.iso")
        self.assertEqual(rows[0]["size_bytes"], 1048576)
        self.assertTrue(rows[0]["path"].endswith("big.iso"))

    def test_e2_e4_e6_czkawka_normalization_resilient(self) -> None:
        big = _normalize_big_files([{"path": r"C:\tmp\a.bin", "size": "not-an-int"}, {"path": r"C:\tmp\b.bin", "size": 500}])
        self.assertEqual(len(big), 2)
        self.assertEqual(big[0]["size_bytes"], 500)
        self.assertEqual(big[1]["size_bytes"], 0)

        nested = {
            "hash1": [
                {
                    "hash": "abc",
                    "files": [
                        {"path": "/ref/master.bin", "size": "2048"},
                        {"path": "/work/copy.bin", "size": "bad-size"},
                    ],
                }
            ]
        }
        groups = _normalize_duplicates(nested, reference_dirs=["/ref"])
        self.assertEqual(len(groups), 1)
        by_path = {f["path"]: f["is_reference"] for f in groups[0]["files"]}
        self.assertTrue(by_path["/ref/master.bin"])
        self.assertFalse(by_path["/work/copy.bin"])

    def test_e3_local_index_missing_root_raises_instead_of_wiping_index(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            idx = LocalFileIndex(db_path=root / "index.db")
            idx.replace_drive_index(
                "Z:",
                [(r"Z:\keep.txt", "keep.txt", "Z:\\", 0, 123, 1.0, "docs_office")],
                source="win32_native",
                elapsed_ms=1.0,
            )
            missing_target = str(root / "definitely_missing_root_dir") if os.name != "nt" else r"Z:\MissingDriveRoot"
            with mock.patch.object(sb, "is_drive_allowed", return_value=True):
                with self.assertRaises(FileNotFoundError):
                    build_drive_index(missing_target, sb, idx)
            # Existing cached index entries remain intact
            st = idx.get_status()
            self.assertEqual(st["drives"][0]["file_count"], 1)

    def test_b1_guardrails_blocks_unc_device_dots_and_short_paths(self) -> None:
        bypasses = [
            r"\\localhost\c$\windows\system32",
            r"\\LOCALHOST\C$\WINDOWS\SYSTEM32",
            r"\\?\UNC\localhost\c$\windows\system32",
            r"\\?\C:\windows\system32",
            r"c:\windows\system32.",
            r"c:\windows\system32..\.",
        ]
        if os.name == "nt":
            bypasses.append(r"C:\PROGRA~1")
        for candidate in bypasses:
            verdict = check_path_safety(candidate, operation="delete", risk=RiskLevel.L1)
            self.assertFalse(verdict.allowed, f"Expected guardrail block for {candidate}")

    def test_b3_guardrails_blocks_directory_containing_nested_reparse_point(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            parent = base / "AppCache"
            real_data = base / "RealExternalData"
            parent.mkdir()
            real_data.mkdir()
            (real_data / "important.dat").write_bytes(b"KEEP")
            link_sub = parent / "NestedLink"
            try:
                create_ntfs_junction(link_sub, real_data)
            except OSError:
                self.skipTest("Symlink/Junction creation not permitted in this environment")
            verdict = check_path_safety(parent, operation="recycle", risk=RiskLevel.L1)
            self.assertFalse(verdict.allowed)
            self.assertTrue(verdict.is_reparse_point)
            rb = move_to_recycle_bin([parent], dry_run=True)
            self.assertEqual(rb["would_move"], [])
            self.assertEqual(len(rb["skipped"]), 1)

    def test_b2_and_b5_empty_garbage_lock_recovery_and_stale_tmp_cleanup(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "settings.json"
            lock = Path(tmp) / "settings.json.lock"
            stale_tmp = Path(tmp) / "settings.json.deadbeef0102.tmp"
            stale_tmp.write_text("leftover", encoding="utf-8")
            old_ts = time.time() - 7200
            os.utime(stale_tmp, (old_ts, old_ts))

            for broken in ("", "   \n\t ", "not-a-pid"):
                lock.write_text(broken, encoding="utf-8")
                with file_lock(target, timeout_sec=0.5):
                    self.assertTrue(lock.exists())
                self.assertFalse(lock.exists())

            write_text_atomic(target, '{"ok": true}\n')
            self.assertFalse(stale_tmp.exists())

    def test_b6_switchboard_recovers_from_corrupt_json(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            settings_p = root / "settings.json"
            default_p = root / "default.json"
            default_p.write_text("{corrupt default", encoding="utf-8")
            sb = Switchboard(settings_path=settings_p, default_settings_path=default_p)
            settings_p.write_text("{broken user settings!", encoding="utf-8")
            cfg = sb.load()
            self.assertIn("modules", cfg)
            self.assertIn("duplicate_finder", cfg["modules"])
            self.assertTrue(any(p.name.startswith("settings.json.corrupt.") for p in root.iterdir()))

    def test_def1_mcp_server_blocks_unauthenticated_app_only_tools_and_allows_ui_token(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            ledger = Ledger(db_path=root / "ledger.db")
            srv = McpServer(DiskCleanerService(switchboard=sb, ledger=ledger))

            # Caller="model" hides app-only tools from tools/list
            model_tools = srv.handle_request(
                {"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"caller": "model"}}
            )["result"]["tools"]
            model_names = {t["name"] for t in model_tools}
            self.assertFalse(model_names & _APP_ONLY_TOOLS)

            # Direct LLM calls to app-only tools MUST fail with isError=True
            for name, args in (
                ("execute_cleanup_direct", {"items": []}),
                ("reset_settings", {}),
                ("update_settings", {"patch": {"mcp": {"enabled": False}}}),
                ("apply_env_redirect", {"env_var": "uv_cache_dir", "target_dir": str(root / "uv")}),
                ("empty_recycle_bin", {"dry_run": True}),
                ("rollback_migration", {"migration_id": "missing"}),
            ):
                resp = srv.handle_request(
                    {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": name, "arguments": args}}
                )["result"]
                self.assertTrue(resp.get("isError"), f"{name} should be blocked without UI token")

            # Valid MCP App iframe reads resource HTML containing session token and passes it
            html = srv.handle_request(
                {"jsonrpc": "2.0", "id": 3, "method": "resources/read", "params": {"uri": APP_URI}}
            )["result"]["contents"][0]["text"]
            m = re.search(r'<meta name="tidydrive-app-token" content="([^"]+)"', html)
            self.assertIsNotNone(m)
            token = m.group(1)

            ok_resp = srv.handle_request(
                {
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {"name": "get_settings", "arguments": {"_app_token": token}},
                }
            )["result"]
            self.assertFalse(ok_resp.get("isError", False))

    def test_def3_def5_def6_scanner_and_migrator_edge_cases(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            real_dir = root / "real_data"
            real_dir.mkdir()
            payload = b"XYZ" * 1024  # 3 KB
            (real_dir / "f1.bin").write_bytes(payload)
            (real_dir / "f2.bin").write_bytes(payload)
            (real_dir / "empty1.txt").write_bytes(b"")
            (real_dir / "empty2.txt").write_bytes(b"")

            # DEF-6: min_size_mb=0 checks non-empty files cleanly while ignoring 0-byte empties
            groups = find_duplicates_python([real_dir], min_size_mb=0)
            self.assertEqual(len(groups), 1)
            self.assertEqual(groups[0]["size_bytes"], len(payload))

            # DEF-3: reparse root is skipped BEFORE .resolve()
            link_dir = root / "link_to_real"
            try:
                create_ntfs_junction(link_dir, real_dir)
            except OSError:
                self.skipTest("Symlink/Junction creation not permitted")
            self.assertTrue(is_reparse_point(link_dir))
            self.assertEqual(find_duplicates_python([link_dir], min_size_mb=0), [])
            tree = measure_tree_bounded(link_dir, min_file_mb=0)
            self.assertEqual(tree["measured_bytes"], 0)
            self.assertEqual(tree["stats"]["skipped_reparse_points"], 1)

            # DEF-5: same path restore raises ValueError cleanly
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([real_dir.drive or "C:"])
            ledger = Ledger(db_path=root / "ledger.db")
            with self.assertRaises(ValueError):
                migrator.restore_junction_to_origin(str(real_dir), str(real_dir), sb, ledger)


if __name__ == "__main__":
    unittest.main()
