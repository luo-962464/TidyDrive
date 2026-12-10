import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.guardrails import is_reparse_point, resolve_reparse_target
from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.mcp_server import McpServer
from disk_cleaner.modules.drive_insight import get_space_timeline, record_breakdown_snapshot_if_stale
from disk_cleaner.modules.migrator import audit_junction_links, repair_junction_link
from disk_cleaner.service import DiskCleanerService


def _fake_recycle(paths: list[Path], *, dry_run: bool = False) -> dict[str, int]:
    for p in paths:
        if p.exists() or is_reparse_point(p):
            if p.is_dir() and not is_reparse_point(p):
                shutil.rmtree(p)
            else:
                p.unlink(missing_ok=True)
    return {"error_code": 0, "dry_run": int(dry_run)}


class TimelineAndJunctionRepairTests(unittest.TestCase):
    def test_resolve_reparse_target_and_audit_broken_or_overwritten_junction(self) -> None:
        if os.name != "nt":
            return

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            scan_root = root / "scan_root"
            scan_root.mkdir()
            src = scan_root / "SampleAppCache"
            dst_root = root / "MigratedFromC"
            dst = dst_root / "SampleAppCache"
            dst.mkdir(parents=True)
            (dst / "old.dat").write_bytes(b"A" * 2048)

            subprocess.run(["cmd", "/c", "mklink", "/J", str(src), str(dst)], check=True, capture_output=True)

            resolved = resolve_reparse_target(src)
            self.assertTrue(resolved["is_reparse"])
            self.assertEqual(resolved["kind"], "junction")
            self.assertEqual(
                os.path.normcase(os.path.abspath(str(resolved["target_path"]))),
                os.path.normcase(os.path.abspath(str(dst))),
            )

            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")

            audit_ok = audit_junction_links(
                sb,
                ledger,
                extra_scan_roots=[scan_root],
                include_default_roots=False,
                scan_data_migrated_roots=False,
            )
            by_src = {os.path.normcase(item["source_path"]): item for item in audit_ok["links"]}
            key = os.path.normcase(str(src))
            self.assertIn(key, by_src)
            self.assertEqual(by_src[key]["status"], "healthy")
            self.assertEqual(audit_ok["summary"]["broken"], 0)

            # 1) Target deleted -> dangling_target_missing
            shutil.rmtree(dst)
            audit_dangling = audit_junction_links(
                sb,
                ledger,
                extra_scan_roots=[scan_root],
                include_default_roots=False,
                scan_data_migrated_roots=False,
            )
            by_src_d = {os.path.normcase(item["source_path"]): item for item in audit_dangling["links"]}
            self.assertEqual(by_src_d[key]["status"], "dangling_target_missing")
            self.assertGreaterEqual(audit_dangling["summary"]["broken"], 1)

            # Verify remove_dead_link cleans up a dangling junction
            dead_src = scan_root / "DeadCache"
            dead_dst = root / "DoesNotExistTarget"
            subprocess.run(["cmd", "/c", "mklink", "/J", str(dead_src), str(dead_dst)], check=True, capture_output=True)
            with mock.patch("disk_cleaner.modules.migrator.move_to_recycle_bin", side_effect=_fake_recycle):
                rm_res = repair_junction_link(
                    str(dead_src),
                    str(dead_dst),
                    sb,
                    ledger,
                    mode="remove_dead_link",
                    dry_run=False,
                )
            self.assertEqual(rm_res["mode"], "remove_dead_link")
            self.assertFalse(dead_src.exists())
            self.assertFalse(is_reparse_point(dead_src))

            # 2) App updater overwrites junction with a real directory on C:
            os.rmdir(src)
            dst.mkdir(parents=True)
            (dst / "restored.dat").write_bytes(b"B" * 1024)
            src.mkdir()
            (src / "new_update.dat").write_bytes(b"N" * 1536)
            ledger.save_migration("mig_wechat", str(src), str(dst), str(root / "src.bak"), 1024, "active_with_backup")

            audit_over = audit_junction_links(
                sb,
                ledger,
                extra_scan_roots=[scan_root],
                include_default_roots=False,
                scan_data_migrated_roots=False,
            )
            by_src_o = {os.path.normcase(item["source_path"]): item for item in audit_over["links"]}
            self.assertEqual(by_src_o[key]["status"], "overwritten_by_updater")
            self.assertGreater(by_src_o[key].get("source_bytes", 0), 0)

            # 3) Repair with merge_new_into_target merges C: files into target and restores junction
            with (
                mock.patch("disk_cleaner.modules.migrator.move_to_recycle_bin", side_effect=_fake_recycle),
                mock.patch("disk_cleaner.modules.migrator._find_blocking_processes", return_value=[]),
            ):
                rep_res = repair_junction_link(
                    str(src),
                    str(dst),
                    sb,
                    ledger,
                    mode="merge_new_into_target",
                    dry_run=False,
                )
            self.assertTrue(rep_res["repaired"])
            self.assertTrue((dst / "restored.dat").exists())
            self.assertTrue((dst / "new_update.dat").exists())
            self.assertTrue(is_reparse_point(src))
            relinked = resolve_reparse_target(src)
            self.assertEqual(
                os.path.normcase(os.path.abspath(str(relinked["target_path"]))),
                os.path.normcase(os.path.abspath(str(dst))),
            )

    def test_space_timeline_snapshots_and_deltas(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives(["C:"])
            ledger = Ledger(db_path=root / "ledger.db")

            folder_a = "C:\\Users\\Demo\\AppData\\Local\\BigApp"
            folder_b = "C:\\Users\\Demo\\Downloads"
            bd1 = {
                "drive": "C:",
                "volume": {
                    "drive": "C:",
                    "total_bytes": 100 * 1024**3,
                    "used_bytes": 70 * 1024**3,
                    "free_bytes": 30 * 1024**3,
                },
                "top_folders": [
                    {"path": folder_a, "name": "BigApp", "size_bytes": 2 * 1024**3},
                    {"path": folder_b, "name": "Downloads", "size_bytes": 3 * 1024**3},
                ],
            }
            saved1 = record_breakdown_snapshot_if_stale(bd1, ledger)
            self.assertTrue(saved1)

            # Explicitly add a second snapshot representing BigApp growing by +4 GiB
            ledger.save_snapshot(
                "C:",
                26 * 1024**3,
                74 * 1024**3,
                {
                    folder_a: 6 * 1024**3,
                    folder_b: 3 * 1024**3,
                },
            )

            with mock.patch(
                "disk_cleaner.modules.drive_insight.get_volume_info",
                return_value={
                    "drive": "C:",
                    "total_bytes": 100 * 1024**3,
                    "used_bytes": 74 * 1024**3,
                    "free_bytes": 26 * 1024**3,
                    "total_gb": 100.0,
                    "used_gb": 74.0,
                    "free_gb": 26.0,
                },
            ):
                tl = get_space_timeline("C:", sb, ledger)

            self.assertEqual(tl["drive"], "C:")
            self.assertEqual(len(tl["points"]), 2)
            self.assertIsNotNone(tl["diff"])
            self.assertEqual(tl["diff"]["used_delta_bytes"], 4 * 1024**3)
            deltas = {d["path"]: d["delta_bytes"] for d in tl["diff"]["folder_deltas"]}
            self.assertEqual(deltas[folder_a], 4 * 1024**3)

    def test_mcp_timeline_and_junction_audit_gating(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives(["C:"])
            ledger = Ledger(db_path=root / "ledger.db")
            srv = McpServer(DiskCleanerService(switchboard=sb, ledger=ledger))

            listed = {
                t["name"]: t
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})["result"][
                    "tools"
                ]
            }
            self.assertIn("get_space_timeline", listed)
            self.assertIn("audit_junction_links", listed)

            # Gated off by module policy
            sb.set_module_state("drive_insight", mcp_read=False)
            sb.set_module_state("c_drive_migrator", mcp_read=False)
            gated_list = {
                t["name"]
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 10, "method": "tools/list", "params": {}})["result"][
                    "tools"
                ]
            }
            self.assertNotIn("get_space_timeline", gated_list)
            self.assertNotIn("audit_junction_links", gated_list)
            r_tl_blocked = srv.handle_request(
                {"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "get_space_timeline", "arguments": {"drive": "C:"}}}
            )
            r_au_blocked = srv.handle_request(
                {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "audit_junction_links", "arguments": {}}}
            )
            self.assertTrue("error" in r_tl_blocked or r_tl_blocked.get("result", {}).get("isError"))
            self.assertTrue("error" in r_au_blocked or r_au_blocked.get("result", {}).get("isError"))

            # Re-enable and verify valid JSON payload
            sb.set_module_state("drive_insight", mcp_read=True)
            sb.set_module_state("c_drive_migrator", mcp_read=True)
            with mock.patch(
                "disk_cleaner.modules.drive_insight.get_volume_info",
                return_value={
                    "drive": "C:",
                    "total_bytes": 100 * 1024**3,
                    "used_bytes": 60 * 1024**3,
                    "free_bytes": 40 * 1024**3,
                    "total_gb": 100.0,
                    "used_gb": 60.0,
                    "free_gb": 40.0,
                },
            ):
                r_tl_ok = srv.handle_request(
                    {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "get_space_timeline", "arguments": {"drive": "C:"}}}
                )
            self.assertFalse(r_tl_ok["result"].get("isError", False))
            tl_payload = json.loads(r_tl_ok["result"]["content"][0]["text"])
            self.assertEqual(tl_payload["drive"], "C:")
            self.assertIn("points", tl_payload)

            with mock.patch(
                "disk_cleaner.modules.migrator.audit_junction_links",
                return_value={"links": [], "summary": {"total": 0, "healthy": 0, "broken": 0}},
            ):
                r_au_ok = srv.handle_request(
                    {"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "audit_junction_links", "arguments": {}}}
                )
            self.assertFalse(r_au_ok["result"].get("isError", False))
            au_payload = json.loads(r_au_ok["result"]["content"][0]["text"])
            self.assertIn("links", au_payload)
            self.assertEqual(au_payload["summary"]["total"], 0)


if __name__ == "__main__":
    unittest.main()
