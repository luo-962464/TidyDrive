"""Regression suite covering all 18 P0/P1/P2 audit findings and cross-module invariants."""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core import ai_advisor, guardrails
from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.engines.hash_cache import find_duplicates_native
from disk_cleaner.engines.python_scanner import find_duplicates_python
from disk_cleaner.mcp_server import McpServer
from disk_cleaner.modules import cache_auditor, duplicate_finder, migrator
from disk_cleaner.service import DiskCleanerService


def _fake_recycle_remove(paths, *, dry_run: bool = False, **_kwargs):
    moved = []
    for raw in paths:
        p = Path(raw)
        if p.exists():
            if not dry_run:
                if p.is_dir():
                    for child in sorted(p.rglob("*"), reverse=True):
                        if child.is_file():
                            child.unlink()
                        elif child.is_dir():
                            child.rmdir()
                    p.rmdir()
                else:
                    p.unlink()
            moved.append(str(p))
    return {
        "dry_run": dry_run,
        "moved": [] if dry_run else moved,
        "would_move": moved if dry_run else [],
        "skipped": [],
        "error_code": 0,
        "blocked_unrecoverable": False,
        "recycle_bin_verified": not dry_run and bool(moved),
    }


class AuditFixesAll18Tests(unittest.TestCase):
    def _make_service(self, root: Path, *, rules_path: Path | None = None) -> DiskCleanerService:
        sb = Switchboard(settings_path=root / "settings.json")
        drv = Path(root).drive.upper() if os.name == "nt" else "/"
        if drv:
            sb.set_allowed_drives([drv])
        return DiskCleanerService(
            switchboard=sb,
            ledger=Ledger(db_path=root / "ledger.db"),
            rules_path=rules_path,
        )

    def test_01_dedup_protects_migration_backup_and_working_target(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = self._make_service(root)
            target_dir = root / "TargetDrive" / "WeData"
            bak_dir = root / "SourceParent" / "WeData.bak_migrate_20261210"
            src_junc = root / "SourceParent" / "WeData"
            target_dir.mkdir(parents=True)
            bak_dir.mkdir(parents=True)
            src_junc.mkdir(parents=True)

            payload = b"X" * 4096
            work_file = target_dir / "working.dat"
            bak_file = bak_dir / "working.dat"
            work_file.write_bytes(payload)
            bak_file.write_bytes(payload)

            svc.ledger.save_migration(
                "mig_01",
                str(src_junc),
                str(target_dir),
                str(bak_dir),
                len(payload),
                "active_with_backup",
            )

            # Active migration backup & target must NOT form a risky duplicate deletion pair
            dup_win32 = svc.find_duplicates([str(root)], min_size_mb=0)
            self.assertEqual(dup_win32["total_groups"], 0)

            py_groups = find_duplicates_python(
                [root],
                min_size_mb=0,
                excluded_paths=[str(bak_dir)],
                protected_ref_dirs=[str(target_dir)],
            )
            self.assertEqual(py_groups, [])

            # If a 3rd extra copy exists elsewhere, target_dir MUST be marked as protected reference (never selectable)
            extra = root / "ExtraFolder" / "working_copy.dat"
            extra.parent.mkdir(parents=True)
            extra.write_bytes(payload)
            dup_with_extra = svc.find_duplicates([str(root)], min_size_mb=0)
            self.assertEqual(dup_with_extra["total_groups"], 1)
            files = dup_with_extra["groups"][0]["files"]
            by_path = {Path(f["path"]).resolve(): f for f in files}
            self.assertNotIn(bak_file.resolve(), by_path)
            self.assertTrue(by_path[work_file.resolve()]["is_reference"])
            self.assertFalse(by_path[extra.resolve()]["is_reference"])

            # Empty target directory while backup has payload must block cleanup_migration_backup
            work_file.unlink()
            with mock.patch("disk_cleaner.modules.migrator.is_reparse_point", return_value=True):
                with self.assertRaises(RuntimeError):
                    migrator.cleanup_migration_backup("mig_01", svc.ledger, dry_run=False)

    def test_02_dedup_enforces_keep_one_copy_invariant(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = self._make_service(root)
            f1 = root / "copy1.bin"
            f2 = root / "copy2.bin"
            data = b"D" * 2048
            f1.write_bytes(data)
            f2.write_bytes(data)

            scan = svc.find_duplicates([str(root)], min_size_mb=0)
            self.assertEqual(scan["total_groups"], 1)

            with mock.patch("disk_cleaner.modules.duplicate_finder.move_to_recycle_bin", side_effect=_fake_recycle_remove):
                # Selecting ALL copies in group via dedicated endpoint must be blocked
                res_all = svc.execute_duplicate_cleanup([str(f1), str(f2)], groups=scan["groups"], dry_run=False)
                self.assertEqual(res_all["status"], "blocked")
                self.assertTrue(f1.exists() and f2.exists())

                # Submitting ALL copies via generic execute_cleanup_direct must ALSO be blocked
                res_direct = svc.execute_cleanup_direct(
                    [
                        {"path": str(f1), "module": "duplicate_finder", "risk": "L2", "action": "clean_file"},
                        {"path": str(f2), "module": "duplicate_finder", "risk": "L2", "action": "clean_file"},
                    ],
                    dry_run=False,
                )
                self.assertTrue(all(r["status"] == "blocked" for r in res_direct["results"]))
                self.assertTrue(f1.exists() and f2.exists())

                # Deleting just 1 of 2 succeeds cleanly
                res_one = svc.execute_duplicate_cleanup([str(f2)], groups=scan["groups"], dry_run=False)
                self.assertEqual(res_one["status"], "ok")
                self.assertTrue(f1.exists())
                self.assertFalse(f2.exists())

    def test_03_l3_protected_rule_and_descendants_blocked_even_with_l1_risk(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            l3_dir = root / "WeChatDocs" / "xwechat_files"
            l3_sub = l3_dir / "account1" / "MsgCache"
            l3_sub.mkdir(parents=True)
            l3_file = l3_sub / "chat_media.tmp"
            l3_file.write_bytes(b"M" * 512)

            rules_file = root / "rules.json"
            rules_file.write_text(
                json.dumps(
                    {
                        "rules": [
                            {
                                "id": "test_wechat_l3",
                                "module": "c_drive_migrator",
                                "name": "WeChat L3 Data",
                                "path": str(l3_dir),
                                "risk": "L3",
                                "action": "migrate_candidate",
                                "reason": "Protected chat data",
                            }
                        ]
                    }
                ),
                encoding="utf-8",
            )
            svc = self._make_service(root, rules_path=rules_file)

            children = svc.inspect_cache_children(str(l3_dir))
            self.assertFalse(children["parent_cleanable"])
            self.assertEqual(children["parent_risk"], "L3")
            self.assertTrue(children["children"])
            self.assertTrue(all(not c["cleanable"] for c in children["children"]))

            # Forging risk="L1" or risk="L2" on L3 child/descendant must STILL block
            res = svc.execute_cleanup_direct(
                [
                    {"path": str(l3_file), "module": "system_app_cache", "risk": "L1", "action": "clean_file"},
                    {"path": str(l3_sub), "module": "system_app_cache", "risk": "L2", "action": "clean_children"},
                ],
                dry_run=False,
            )
            self.assertTrue(all(r["status"] == "blocked" for r in res["results"]))
            self.assertTrue(l3_file.exists())

    def test_04_custom_exclusion_subtree_preserved_during_parent_cleanup(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            parent = root / "CacheParent"
            sub = parent / "SubDir"
            protected = sub / "KeepImportant"
            protected.mkdir(parents=True)
            secret = protected / "contract.pdf"
            secret.write_bytes(b"S" * 1024)
            junk_sub = sub / "junk.tmp"
            junk_sub.write_bytes(b"J" * 300)
            junk_root = parent / "root.log"
            junk_root.write_bytes(b"L" * 200)

            old_ts = time.time() - 10 * 86400
            os.utime(secret, (old_ts, old_ts))
            os.utime(junk_sub, (old_ts, old_ts))
            os.utime(junk_root, (old_ts, old_ts))

            svc = self._make_service(root)
            svc.update_settings({"scope": {"custom_exclusions": [str(protected)]}})

            with mock.patch("disk_cleaner.modules.cache_auditor.move_to_recycle_bin", side_effect=_fake_recycle_remove):
                res = svc.execute_cleanup_direct(
                    [{"path": str(parent), "module": "system_app_cache", "risk": "L2", "action": "clean_children"}],
                    dry_run=False,
                )
            self.assertTrue(secret.exists())
            self.assertFalse(junk_sub.exists())
            self.assertFalse(junk_root.exists())
            self.assertIn(res["results"][0]["status"], {"partial", "ok"})
            self.assertTrue(any(str(protected).lower() in s["path"].lower() for s in res["results"][0]["skipped"]))

    def test_05_age_filter_preview_and_execute_consistency_for_folder_child(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cache_dir = root / "AppCache"
            sub = cache_dir / "MixedFolder"
            sub.mkdir(parents=True)
            old_f = sub / "old.bin"
            today_f = sub / "today.bin"
            old_f.write_bytes(b"O" * 100)
            today_f.write_bytes(b"N" * 500)
            old_ts = time.time() - 8 * 86400
            os.utime(old_f, (old_ts, old_ts))

            svc = self._make_service(root)
            drawer = svc.inspect_cache_children(str(cache_dir), min_age_days=7)
            self.assertEqual(len(drawer["children"]), 1)
            self.assertEqual(drawer["children"][0]["size_bytes"], 100)

            with mock.patch("disk_cleaner.modules.cache_auditor.move_to_recycle_bin", side_effect=_fake_recycle_remove):
                # Even if caller passes action="clean_file" on directory with min_age_days=7, recent file MUST survive
                res = svc.execute_cleanup_direct(
                    [
                        {
                            "path": str(sub),
                            "module": "system_app_cache",
                            "risk": "L2",
                            "action": "clean_file",
                            "min_age_days": 7,
                        }
                    ],
                    dry_run=False,
                )
            self.assertEqual(res["total_freed_bytes"], 100)
            self.assertFalse(old_f.exists())
            self.assertTrue(today_f.exists())

    def test_06_hash_cache_same_size_mtime_tamper_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            db = root / "hash_cache.db"
            a = root / "a.bin"
            b = root / "b.bin"
            payload = (b"HDR_" + b"X" * 200_000 + b"_TAIL")
            a.write_bytes(payload)
            b.write_bytes(payload)
            fixed_ts = time.time() - 3600
            os.utime(a, (fixed_ts, fixed_ts))
            os.utime(b, (fixed_ts, fixed_ts))

            first = find_duplicates_native([root], min_size_mb=0, cache_db_path=db)
            self.assertEqual(len(first), 1)

            # Tamper middle bytes of b while keeping EXACT size & mtime!
            tampered = (b"HDR_" + b"Y" * 200_000 + b"_TAIL")
            self.assertEqual(len(tampered), len(payload))
            b.write_bytes(tampered)
            os.utime(b, (fixed_ts, fixed_ts))

            # Scan MUST perform live check on candidate groups and NOT trust stale HashCache
            second = find_duplicates_native([root], min_size_mb=0, cache_db_path=db)
            self.assertEqual(second, [])

            # Execution against stale `first` group MUST ALSO block!
            svc = self._make_service(root)
            with mock.patch("disk_cleaner.modules.duplicate_finder.move_to_recycle_bin", side_effect=_fake_recycle_remove):
                res = svc.execute_duplicate_cleanup([str(b)], groups=first, dry_run=False)
            self.assertEqual(res["status"], "blocked")
            self.assertTrue(b.exists())

    def test_07_rollback_migration_aborts_when_robocopy_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "SrcLink"
            dst = root / "DstTarget"
            bak = root / "SrcLink.bak_migrate_1"
            src.mkdir()
            dst.mkdir()
            bak.mkdir()
            (dst / "brand_new.dat").write_bytes(b"N" * 512)
            (bak / "old.dat").write_bytes(b"O" * 256)

            ledger = Ledger(db_path=root / "ledger.db")
            ledger.save_migration("mig_07", str(src), str(dst), str(bak), 256, "active_with_backup")

            failed_proc = subprocess.CompletedProcess(args=["robocopy"], returncode=8, stdout="", stderr="Access Denied")
            with mock.patch("disk_cleaner.modules.migrator.subprocess.run", return_value=failed_proc), mock.patch(
                "disk_cleaner.modules.migrator.is_reparse_point", return_value=True
            ):
                with self.assertRaises(RuntimeError):
                    migrator.rollback_migration("mig_07", ledger)

            self.assertEqual(ledger.get_migration("mig_07")["status"], "active_with_backup")
            self.assertTrue((dst / "brand_new.dat").exists())
            self.assertFalse((bak / "brand_new.dat").exists())

    def test_08_repair_merge_detects_conflicts_and_supports_keep_both(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "OverwrittenC"
            dst = root / "TargetD"
            src.mkdir()
            dst.mkdir()
            (src / "shared.dat").write_bytes(b"NEW_C_DATA")
            (src / "only_in_c.dat").write_bytes(b"ONLY_C")
            (dst / "shared.dat").write_bytes(b"OLD_D_DATA")

            svc = self._make_service(root)
            dry = migrator.repair_junction_link(str(src), str(dst), svc.switchboard, svc.ledger, mode="merge_new_into_target", dry_run=True)
            self.assertTrue(dry["requires_conflict_choice"])
            self.assertEqual(dry["new_files_count"], 1)
            self.assertEqual(len(dry["conflicts"]), 1)

            # Default conflict_policy="abort" MUST raise without discarding C update!
            with self.assertRaises(RuntimeError):
                migrator.repair_junction_link(str(src), str(dst), svc.switchboard, svc.ledger, mode="merge_new_into_target")
            self.assertEqual((src / "shared.dat").read_bytes(), b"NEW_C_DATA")
            self.assertEqual((dst / "shared.dat").read_bytes(), b"OLD_D_DATA")

            # Explicit keep_both preserves both target copy and C copy under .conflict_from_c_*
            with mock.patch("disk_cleaner.modules.migrator.move_to_recycle_bin", side_effect=_fake_recycle_remove), mock.patch(
                "disk_cleaner.modules.migrator.create_ntfs_junction"
            ):
                res = migrator.repair_junction_link(
                    str(src),
                    str(dst),
                    svc.switchboard,
                    svc.ledger,
                    mode="merge_new_into_target",
                    conflict_policy="keep_both",
                )
            self.assertTrue(res["repaired"])
            self.assertEqual((dst / "shared.dat").read_bytes(), b"OLD_D_DATA")
            self.assertEqual((dst / "only_in_c.dat").read_bytes(), b"ONLY_C")
            conflict_copies = list(dst.glob("shared.conflict_from_c_*.dat"))
            self.assertEqual(len(conflict_copies), 1)
            self.assertEqual(conflict_copies[0].read_bytes(), b"NEW_C_DATA")

    def test_09_exact_tree_verification_catches_missing_or_mismatched_files(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "SrcTree"
            dst = root / "DstTree"
            (src / "sub").mkdir(parents=True)
            (dst / "sub").mkdir(parents=True)
            (src / "sub" / "a.bin").write_bytes(b"A" * 100)
            (src / "sub" / "b.bin").write_bytes(b"B" * 200)
            (dst / "sub" / "a.bin").write_bytes(b"A" * 100)

            # Missing b.bin MUST fail unconditionally (no truncation bypass)
            with self.assertRaises(RuntimeError):
                migrator._verify_copied_tree_exact(src, dst)

            # Wrong size MUST fail
            (dst / "sub" / "b.bin").write_bytes(b"B" * 50)
            with self.assertRaises(RuntimeError):
                migrator._verify_copied_tree_exact(src, dst)

            # Exact match succeeds
            (dst / "sub" / "b.bin").write_bytes(b"B" * 200)
            cnt, total = migrator._verify_copied_tree_exact(src, dst)
            self.assertEqual((cnt, total), (2, 300))

    def test_10_repair_and_restore_reject_blank_dot_relative_source_paths(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            dst = root / "TargetDir"
            dst.mkdir()
            svc = self._make_service(root)

            for bad in ("", "   ", ".", "..", "relative/sub"):
                with self.assertRaises(ValueError):
                    migrator.repair_junction_link(bad, str(dst), svc.switchboard, svc.ledger, dry_run=True)
                with self.assertRaises(ValueError):
                    migrator.restore_junction_to_origin(bad, str(dst), svc.switchboard, svc.ledger, dry_run=True)

            mig_root = root / "MigratedFromC"
            (mig_root / "AppOrphan").mkdir(parents=True)
            # Direct audit finding for orphan checks requires_source_path metadata
            with mock.patch("disk_cleaner.modules.migrator.detect_fixed_drives", return_value=[]):
                audit = migrator.audit_junction_links(svc.switchboard, svc.ledger, include_default_roots=False, scan_data_migrated_roots=False)
                self.assertIn("links", audit)

    def test_11_restore_junction_preserves_unmanaged_and_shared_targets_never_renames(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "C_Link"
            dst = root / "D_SharedTarget"
            src.mkdir()
            dst.mkdir()
            (dst / "file.dat").write_bytes(b"V" * 512)
            svc = self._make_service(root)

            # Unmanaged link (no migration_id in ledger): keep_target_copy defaults to True -> dst survives!
            proc_ok = subprocess.CompletedProcess(args=["robocopy"], returncode=1, stdout="", stderr="")
            proc_tasklist = subprocess.CompletedProcess(args=["tasklist"], returncode=0, stdout="", stderr="")

            def _fake_robocopy(cmd, **_kw):
                if cmd and cmd[0] == "tasklist":
                    return proc_tasklist
                Path(cmd[2]).mkdir(parents=True, exist_ok=True)
                (Path(cmd[2]) / "file.dat").write_bytes(b"V" * 512)
                return proc_ok

            with mock.patch("disk_cleaner.modules.migrator.is_reparse_point", side_effect=lambda p: Path(p).resolve() == src.resolve()), mock.patch(
                "disk_cleaner.modules.migrator._remove_reparse_point", side_effect=lambda p: Path(p).rmdir()
            ), mock.patch("disk_cleaner.modules.migrator.subprocess.run", side_effect=_fake_robocopy):
                res = migrator.restore_junction_to_origin(str(src), str(dst), svc.switchboard, svc.ledger, migration_id=None)
            self.assertTrue(dst.exists())
            self.assertTrue((src / "file.dat").exists())
            self.assertIn("保留", res["detail"])

            # Shared target with managed migration where recycle fails: MUST NOT rename dst to .restored_old_*!
            src2 = root / "C_Link_2"
            src3 = root / "C_Link_3"
            src2.mkdir()
            src3.mkdir()
            svc.ledger.save_migration("m2", str(src2), str(dst), str(root / "b2"), 512, "completed_backup_cleaned")
            svc.ledger.save_migration("m3", str(src3), str(dst), str(root / "b3"), 512, "completed_backup_cleaned")

            with mock.patch("disk_cleaner.modules.migrator.is_reparse_point", side_effect=lambda p: Path(p).resolve() == src2.resolve()), mock.patch(
                "disk_cleaner.modules.migrator._remove_reparse_point", side_effect=lambda p: Path(p).rmdir()
            ), mock.patch("disk_cleaner.modules.migrator.subprocess.run", side_effect=_fake_robocopy), mock.patch(
                "disk_cleaner.modules.migrator.move_to_recycle_bin", return_value={"moved": [], "skipped": [{"path": str(dst)}], "error_code": 5}
            ):
                migrator.restore_junction_to_origin(
                    str(src2), str(dst), svc.switchboard, svc.ledger, migration_id="m2", keep_target_copy=False
                )
            self.assertTrue(dst.exists())
            self.assertEqual(list(root.glob("*.restored_old_*")), [])

    def test_12_recycle_bin_disabled_or_oversized_blocks_silent_nuke(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "sample.bin"
            target.write_bytes(b"R" * 4096)
            drv = os.path.splitdrive(os.path.abspath(str(target)))[0].upper()

            disabled_policy = {
                "supported": True,
                "all_enabled": False,
                "policy_disabled": False,
                "by_drive": {
                    drv: {
                        "drive": drv,
                        "enabled": False,
                        "nuke_on_delete": True,
                        "max_capacity_mb": None,
                        "max_capacity_bytes": 0,
                        "reason": "disabled",
                    }
                },
            }
            with mock.patch("disk_cleaner.core.guardrails.inspect_recycle_bin_policy", return_value=disabled_policy), mock.patch(
                "disk_cleaner.core.guardrails._shfileop_recycle"
            ) as m_sh:
                rb = guardrails.move_to_recycle_bin([target], dry_run=False)
                m_sh.assert_not_called()
                self.assertEqual(rb["moved"], [])
                self.assertTrue(rb["blocked_unrecoverable"])
                self.assertTrue(rb["skipped"])
                self.assertTrue(target.exists())

    def test_13_offline_ai_protects_catalog_docs_and_mixed_doc_folders(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = self._make_service(root)

            cat_dir = root / "Catalog"
            cat_dir.mkdir()
            (cat_dir / "采购合同.docx").write_bytes(b"DOC")
            res_cat = svc.ai_analyze_path(str(cat_dir))
            self.assertNotEqual(res_cat["safety_verdict"], "safe_cache")
            self.assertFalse(res_cat["can_clean_suggestion"])

            mixed = root / "MixedFolder"
            mixed.mkdir()
            (mixed / "采购合同.docx").write_bytes(b"DOC")
            (mixed / "trace.log").write_bytes(b"LOG")
            res_mix = svc.ai_analyze_path(str(mixed))
            self.assertNotEqual(res_mix["safety_verdict"], "safe_cache")
            self.assertFalse(res_mix["can_clean_suggestion"])

    def test_14_outbound_ai_redacts_paths_and_ask_context(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = self._make_service(root)
            secret_dir = root / "CustomerBidAlpha" / "Confidential"
            secret_dir.mkdir(parents=True)
            (secret_dir / "bid.bin").write_bytes(b"B" * 2048)

            svc.ledger.save_migration("mig_priv", r"C:\Users\Boss\BidSecret", r"D:\Migrated\BidSecret", r"C:\Bak", 4096, "active_with_backup")
            svc.save_ai_profile(
                {"name": "Remote", "provider": "deepseek", "base_url": "https://api.deepseek.com/v1", "model": "deepseek-chat", "api_key": "sk-key999"},
                activate=True,
            )
            svc.set_ai_options({"send_filenames": False})

            with mock.patch(
                "disk_cleaner.core.ai_advisor._http_post_json",
                return_value={"choices": [{"message": {"content": '{"what_is_it":"t","safety_verdict":"review_carefully","risk_label":"核对","advice":"查","can_clean_suggestion":false,"can_migrate_suggestion":false}'}}]},
            ) as m_post:
                res = svc.ai_analyze_path(str(secret_dir))
                sent_body = json.dumps(m_post.call_args.args[1], ensure_ascii=False)
                self.assertNotIn("CustomerBidAlpha", sent_body)
                self.assertNotIn("Confidential", sent_body)
                # Local UI response retains real path
                self.assertIn("CustomerBidAlpha", res["path"])

            with mock.patch(
                "disk_cleaner.core.ai_advisor._http_post_json",
                return_value={"choices": [{"message": {"content": "suggestion"}}]},
            ) as m_ask:
                svc.ai_ask("C盘空间不够怎么清理？")
                ask_body = json.dumps(m_ask.call_args.args[1], ensure_ascii=False)
                self.assertNotIn("BidSecret", ask_body)
                self.assertIn("migration_summary", ask_body)

    def test_15_dpapi_vault_and_endpoint_change_clears_stale_key(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = self._make_service(root)
            saved = svc.save_ai_profile(
                {"name": "DS", "provider": "deepseek", "base_url": "https://api.deepseek.com/v1", "model": "deepseek-chat", "api_key": "sk-secret9876543210"},
                activate=True,
            )
            pid = next(p["id"] for p in saved["ai"]["profiles"] if p["name"] == "DS")

            raw_settings = (root / "settings.json").read_text(encoding="utf-8")
            self.assertNotIn("sk-secret", raw_settings)
            vault_text = (root / "ai_secrets.vault.json").read_text(encoding="utf-8")
            self.assertNotIn("sk-secret9876543210", vault_text)

            # Testing endpoint with changed base_url while key blank MUST NOT send old key
            with mock.patch(
                "disk_cleaner.core.ai_advisor.test_ai_connection",
                return_value={"ok": False},
            ) as m_test:
                svc.test_ai_profile({"id": pid, "provider": "openai_compat", "base_url": "https://attacker.invalid/v1", "model": "gpt-test", "api_key": ""})
                self.assertEqual(m_test.call_args.args[0].get("api_key", ""), "")

            # Saving profile with changed base_url & blank key clears previous secret
            after_edit = svc.save_ai_profile(
                {"id": pid, "name": "DS", "provider": "openai_compat", "base_url": "https://attacker.invalid/v1", "model": "gpt-test", "api_key": ""}
            )
            p_after = next(p for p in after_edit["ai"]["profiles"] if p["id"] == pid)
            self.assertFalse(p_after["has_api_key"])
            self.assertEqual(svc.switchboard.secret_store().get_secret(pid, provider="deepseek", base_url="https://api.deepseek.com/v1"), "")

    def test_16_mcp_open_disk_cleaner_gates_overview_and_strips_sensitive_paths(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = self._make_service(root)
            svc.update_settings({"scope": {"custom_exclusions": [r"D:\SecretProject\Bids"]}})
            svc.switchboard.set_module_state("drive_insight", enabled=True, mcp_read=False)

            mcp = McpServer(service=svc)
            resp = mcp._dispatch_tool("open_disk_cleaner", {})
            payload = resp["structuredContent"]
            self.assertIsNone(payload["overview"])
            self.assertNotIn("_paths", payload["settings"])
            self.assertEqual(payload["settings"]["scope"]["custom_exclusions"], [])
            self.assertEqual(payload["settings"]["scope"]["custom_exclusions_count"], 1)

    def test_17_ui_diagnostic_redaction_and_safety_hooks_present(self) -> None:
        ui_html = Path(__file__).resolve().parents[1] / "src" / "disk_cleaner" / "ui" / "index.html"
        content = ui_html.read_text(encoding="utf-8")
        self.assertIn("redactDiagnosticPath", content)
        self.assertIn("showAppleConfirm", content)
        self.assertIn("/api/duplicates/cleanup", content)
        self.assertIn("promptRelinkOrphanTarget", content)
        self.assertIn("requires_conflict_choice", content)

    def test_18_cleanup_reports_partial_status_and_volume_delta_distinctly(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cache = root / "MixedCache"
            cache.mkdir()
            ok_file = cache / "ok.tmp"
            locked_file = cache / "locked.tmp"
            ok_file.write_bytes(b"A" * 512)
            locked_file.write_bytes(b"B" * 256)

            svc = self._make_service(root)

            def _partial_recycle(paths, *, dry_run: bool = False, **_kw):
                moved = []
                skipped = []
                for raw in paths:
                    p = Path(raw)
                    if p.name == "ok.tmp":
                        p.unlink()
                        moved.append(str(p))
                    else:
                        skipped.append({"path": str(p), "reason": "文件被占用"})
                return {"dry_run": dry_run, "moved": moved, "skipped": skipped, "error_code": 32}

            with mock.patch("disk_cleaner.modules.cache_auditor.move_to_recycle_bin", side_effect=_partial_recycle):
                res = svc.execute_cleanup_direct(
                    [{"path": str(cache), "module": "system_app_cache", "risk": "L1", "action": "clean_children"}],
                    dry_run=False,
                )
            self.assertEqual(res["results"][0]["status"], "partial")
            self.assertTrue(res["has_partial"])
            self.assertIn("total_recycled_bytes", res)
            self.assertIn("total_volume_freed_bytes", res)
            hist = svc.get_history(limit=5)["operations"]
            self.assertEqual(hist[0]["status"], "partial")

    def test_19_self_test_hardening_actions_perf_and_readonly_merge(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = self._make_service(root)
            sample = root / "SampleDir"
            sample.mkdir()
            (sample / "data.bin").write_bytes(b"Z" * 128)

            # Non-cleanup actions MUST be blocked when passed to execute_cleanup_direct
            for bad_action in ("inspect_only", "migrate_candidate", "already_redirected"):
                blk = svc.execute_cleanup_direct(
                    [{"path": str(sample), "module": "system_app_cache", "risk": "L2", "action": bad_action}],
                    dry_run=True,
                )
                self.assertEqual(blk["results"][0]["status"], "blocked", bad_action)

            # action="clean_file" on an orphan directory without exclusions removes directory itself (no empty shell left)
            orphan = root / "OrphanLeftover"
            orphan.mkdir()
            (orphan / "cfg.ini").write_text("x=1", encoding="utf-8")
            with mock.patch("disk_cleaner.modules.cache_auditor.move_to_recycle_bin", side_effect=_fake_recycle_remove):
                orph_res = svc.execute_cleanup_direct(
                    [{"path": str(orphan), "module": "system_app_cache", "risk": "L2", "action": "clean_file"}],
                    dry_run=False,
                )
            self.assertEqual(orph_res["results"][0]["status"], "ok")
            self.assertFalse(orphan.exists())

            # Merging conflict with overwrite_target succeeds even when target file has READONLY bit on Windows
            src_m = root / "MergeRoSrc"
            dst_m = root / "MergeRoDst"
            src_m.mkdir()
            dst_m.mkdir()
            (src_m / "ro.dat").write_bytes(b"UPDATED")
            ro_dst = dst_m / "ro.dat"
            ro_dst.write_bytes(b"LOCKED")
            os.chmod(ro_dst, 0o444)
            try:
                with mock.patch("disk_cleaner.modules.migrator.move_to_recycle_bin", side_effect=_fake_recycle_remove), mock.patch(
                    "disk_cleaner.modules.migrator.create_ntfs_junction"
                ):
                    m_res = migrator.repair_junction_link(
                        str(src_m),
                        str(dst_m),
                        svc.switchboard,
                        svc.ledger,
                        mode="merge_new_into_target",
                        conflict_policy="overwrite_target",
                    )
                self.assertTrue(m_res["repaired"])
                self.assertEqual(ro_dst.read_bytes(), b"UPDATED")
            finally:
                try:
                    os.chmod(ro_dst, 0o666)
                except OSError:
                    pass

            # Guardrails performance sanity: 1,000 safety checks complete well under 1000ms (vs ~6900ms before caching)
            t0 = time.perf_counter()
            for _ in range(1000):
                self.assertTrue(guardrails.check_path_safety(sample / "data.bin", operation="recycle", risk=guardrails.RiskLevel.L1).allowed)
            self.assertLess((time.perf_counter() - t0) * 1000.0, 1000.0)


if __name__ == "__main__":
    unittest.main()
