import json
import os
import struct
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.local_index import LocalFileIndex
from disk_cleaner.engines.ntfs_mft_scanner import (
    aggregate_mft_records,
    apply_usa_fixup,
    parse_mft_record,
    parse_ntfs_data_runs,
)
from disk_cleaner.mcp_server import McpServer
from disk_cleaner.service import DiskCleanerService


def _build_synthetic_mft_record(
    *,
    frn: int,
    parent_frn: int,
    win32_name: str,
    dos_name: str | None = None,
    is_dir: bool = False,
    data_size: int = 0,
    non_resident_runs: bytes | None = None,
) -> bytes:
    """Construct a valid 1024-byte NTFS FILE record with USA fixups across two 512-byte sectors."""
    rec = bytearray(1024)
    rec[0:4] = b"FILE"
    usa_off = 48
    usa_cnt = 3  # USN + 2 sectors (512 * 2 = 1024)
    first_attr = 56
    flags = 0x0001 | (0x0002 if is_dir else 0)
    struct.pack_into("<HH", rec, 4, usa_off, usa_cnt)
    struct.pack_into("<HH", rec, 20, first_attr, flags)
    struct.pack_into("<I", rec, 44, frn)

    def _make_fn_attr(name_str: str, ns: int) -> bytes:
        nm_bytes = name_str.encode("utf-16-le")
        val_len = 66 + len(nm_bytes)
        val_off = 24
        total_len = (val_off + val_len + 7) & ~7
        attr = bytearray(total_len)
        struct.pack_into("<IIBBHH", attr, 0, 0x30, total_len, 0, 0, 0, 0)
        struct.pack_into("<IH", attr, 16, val_len, val_off)
        struct.pack_into("<Q", attr, val_off, parent_frn)
        struct.pack_into("<QQ", attr, val_off + 40, data_size, data_size)
        struct.pack_into("<BB", attr, val_off + 64, len(name_str), ns)
        attr[val_off + 66 : val_off + 66 + len(nm_bytes)] = nm_bytes
        return bytes(attr)

    pos = first_attr
    if dos_name:
        a_dos = _make_fn_attr(dos_name, 2)  # DOS 8.3 namespace (should lose to Win32)
        rec[pos : pos + len(a_dos)] = a_dos
        pos += len(a_dos)

    a_win = _make_fn_attr(win32_name, 1)  # Win32 namespace
    rec[pos : pos + len(a_win)] = a_win
    pos += len(a_win)

    if not is_dir:
        if non_resident_runs is not None:
            run_off = 64
            total_len = (run_off + len(non_resident_runs) + 7) & ~7
            a_data = bytearray(total_len)
            struct.pack_into("<IIBBHH", a_data, 0, 0x80, total_len, 1, 0, 0, 0)
            struct.pack_into("<H", a_data, 32, run_off)
            struct.pack_into("<QQ", a_data, 40, data_size, data_size)
            a_data[run_off : run_off + len(non_resident_runs)] = non_resident_runs
        else:
            val_len = min(data_size, 32)
            val_off = 24
            total_len = (val_off + val_len + 7) & ~7
            a_data = bytearray(total_len)
            struct.pack_into("<IIBBHH", a_data, 0, 0x80, total_len, 0, 0, 0, 0)
            struct.pack_into("<IH", a_data, 16, data_size, val_off)
        rec[pos : pos + len(a_data)] = a_data
        pos += len(a_data)

    struct.pack_into("<I", rec, pos, 0xFFFFFFFF)

    # Write Update Sequence Number + sector-end bytes cleanly
    usn = b"\xAB\xCD"
    rec[usa_off : usa_off + 2] = usn
    rec[usa_off + 2 : usa_off + 4] = rec[510:512]
    rec[usa_off + 4 : usa_off + 6] = rec[1022:1024]
    rec[510:512] = usn
    rec[1022:1024] = usn
    return bytes(rec)


class BuiltinMftAndIndexTests(unittest.TestCase):
    def test_parse_ntfs_data_runs_and_mft_record_with_usa_fixup(self) -> None:
        # Run 1: header 0x21 (len=1B, off=2B) -> count=4, delta=+0x0100 (256)
        # Run 2: header 0x11 (len=1B, off=1B) -> count=8, delta=-16 => lcn=240
        # Run 3: sparse 0x01 (len=1B, off=0B) -> count=2, lcn=None
        raw_runs = bytes([0x21, 0x04, 0x00, 0x01, 0x11, 0x08, 0xF0, 0x01, 0x02, 0x00])
        self.assertEqual(parse_ntfs_data_runs(raw_runs), [(256, 4), (240, 8), (None, 2)])

        rec_bytes = _build_synthetic_mft_record(
            frn=42,
            parent_frn=30,
            win32_name="LongVideoName.mp4",
            dos_name="LONGVI~1.MP4",
            is_dir=False,
            data_size=500_000_000,
            non_resident_runs=raw_runs,
        )
        fixed = apply_usa_fixup(rec_bytes)
        self.assertIsNotNone(fixed)

        parsed = parse_mft_record(rec_bytes, need_data_runs=True)
        self.assertIsNotNone(parsed)
        self.assertEqual(parsed["frn"], 42)
        self.assertEqual(parsed["parent_frn"], 30)
        self.assertEqual(parsed["name"], "LongVideoName.mp4")  # Win32 preferred over DOS 8.3
        self.assertFalse(parsed["is_dir"])
        self.assertEqual(parsed["size_bytes"], 500_000_000)
        self.assertEqual(parsed["data_runs"], [(256, 4), (240, 8), (None, 2)])

    def test_aggregate_mft_records_full_tree_rollup(self) -> None:
        records = {
            5: {"frn": 5, "parent_frn": 5, "name": ".", "is_dir": True, "size_bytes": 0},
            11: {"frn": 11, "parent_frn": 5, "name": "$Extend", "is_dir": True, "size_bytes": 0},
            30: {"frn": 30, "parent_frn": 5, "name": "Movies", "is_dir": True, "size_bytes": 0},
            31: {"frn": 31, "parent_frn": 30, "name": "holiday.mp4", "is_dir": False, "size_bytes": 250_000_000},
            40: {"frn": 40, "parent_frn": 5, "name": "AIModels", "is_dir": True, "size_bytes": 0},
            41: {"frn": 41, "parent_frn": 40, "name": "weights", "is_dir": True, "size_bytes": 0},
            42: {"frn": 42, "parent_frn": 41, "name": "qwen.gguf", "is_dir": False, "size_bytes": 500_000_000},
        }
        agg = aggregate_mft_records(records, "E:", top_n=10, min_file_mb=50)
        self.assertFalse(agg["stats"]["truncated"])
        self.assertEqual(agg["category_bytes"]["media_video"], 250_000_000)
        self.assertEqual(agg["category_bytes"]["dev_ai"], 500_000_000)
        self.assertEqual(agg["top_folders"][0]["name"], "AIModels")
        self.assertEqual(agg["top_folders"][0]["size_bytes"], 500_000_000)
        self.assertEqual(agg["large_files"][0]["name"], "qwen.gguf")
        self.assertTrue(len(agg["index_entries"]) >= 4)

    def test_local_index_search_and_mcp_exposure(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            drv = os.path.splitdrive(str(root))[0] or "C:"
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([drv])
            ledger = Ledger(db_path=root / "ledger.db")
            svc = DiskCleanerService(switchboard=sb, ledger=ledger)

            svc.local_index.replace_drive_index(
                drv,
                [
                    (f"{drv}\\Movies\\holiday_trip.mp4", "holiday_trip.mp4", f"{drv}\\Movies", 0, 300 * 1024 * 1024, 1.0, "media_video"),
                    (f"{drv}\\AI\\qwen3.gguf", "qwen3.gguf", f"{drv}\\AI", 0, 900 * 1024 * 1024, 1.0, "dev_ai"),
                    (f"{drv}\\Docs\\report.docx", "report.docx", f"{drv}\\Docs", 0, 1024 * 1024, 1.0, "docs_office"),
                ],
                source="win32_native",
                elapsed_ms=12.5,
            )

            res_q = svc.search_builtin_files("qwen", drive=drv, auto_index=False)
            self.assertEqual(res_q["total_matched"], 1)
            self.assertEqual(res_q["items"][0]["name"], "qwen3.gguf")

            res_ext = svc.search_builtin_files("", drive=drv, ext="mp4,mkv", min_size_mb=100, auto_index=False)
            self.assertEqual(res_ext["total_matched"], 1)
            self.assertEqual(res_ext["items"][0]["name"], "holiday_trip.mp4")

            srv = McpServer(svc)
            listed = {
                t["name"]: t
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}})["result"]["tools"]
            }
            self.assertIn("search_local_files", listed)

            r_call = srv.handle_request(
                {
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {"name": "search_local_files", "arguments": {"query": "holiday", "drive": drv}},
                }
            )
            self.assertFalse(r_call["result"].get("isError", False))
            payload = json.loads(r_call["result"]["content"][0]["text"])
            self.assertEqual(payload["items"][0]["name"], "holiday_trip.mp4")

            sb.set_module_state("drive_insight", mcp_read=False)
            r_blocked = srv.handle_request(
                {"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "search_local_files", "arguments": {"query": "qwen"}}}
            )
            self.assertTrue("error" in r_blocked or r_blocked.get("result", {}).get("isError"))

    def test_breakdown_uses_mft_direct_and_populates_index_when_admin(self) -> None:
        if os.name != "nt":
            return
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives(["C:", "E:"])
            ledger = Ledger(db_path=root / "ledger.db")
            svc = DiskCleanerService(switchboard=sb, ledger=ledger)

            fake_vol = {
                "drive": "E:",
                "label": "Data",
                "fs_type": "NTFS",
                "total_bytes": 1000 * 1024**3,
                "used_bytes": 200 * 1024**3,
                "free_bytes": 800 * 1024**3,
                "total_gb": 1000.0,
                "free_gb": 800.0,
                "used_pct": 20.0,
            }
            fake_mft = {
                "root": "E:\\",
                "category_bytes": {"media_video": 50 * 1024**3, "dev_ai": 80 * 1024**3},
                "top_folders": [{"path": "E:\\AI", "name": "AI", "size_bytes": 80 * 1024**3, "is_dir": True}],
                "large_files": [{"path": "E:\\AI\\model.gguf", "name": "model.gguf", "size_bytes": 40 * 1024**3, "is_dir": False}],
                "category_samples": {},
                "index_entries": [("E:\\AI\\model.gguf", "model.gguf", "E:\\AI", 0, 40 * 1024**3, 0.0, "dev_ai")],
                "stats": {"records_parsed": 100, "truncated": False, "elapsed_ms": 42.0, "engine": "ntfs_mft"},
            }
            with (
                mock.patch("disk_cleaner.modules.drive_insight.get_volume_info", return_value=fake_vol),
                mock.patch("disk_cleaner.modules.drive_insight.is_user_admin", return_value=True),
                mock.patch("disk_cleaner.modules.drive_insight.scan_drive_mft_direct", return_value=fake_mft),
                mock.patch("disk_cleaner.modules.drive_insight.query_usn_journal_info", return_value={"drive": "E:", "accessible": True, "usn_journal_id": "0x1"}),
                mock.patch("disk_cleaner.modules.cache_auditor.scan_known_caches", return_value={"items": [], "reclaimable_bytes": 0}),
            ):
                bd = svc.get_storage_breakdown("E:", force_refresh=True)

            self.assertEqual(bd["detail_mode"], "ntfs_mft_direct")
            self.assertEqual(bd["engine_mode"], "ntfs_mft_direct")
            self.assertFalse(bd["scan_truncated"])
            # MFT scan must also immediately populate built-in search index!
            search_res = svc.search_builtin_files("model.gguf", drive="E:", auto_index=False)
            self.assertEqual(search_res["total_matched"], 1)


if __name__ == "__main__":
    unittest.main()
