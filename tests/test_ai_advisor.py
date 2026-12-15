import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from disk_cleaner.core import ai_advisor
from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.service import DiskCleanerService


class AiAdvisorTests(unittest.TestCase):
    def test_api_key_masking_and_sanitized_settings(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            svc = DiskCleanerService(
                switchboard=Switchboard(settings_path=root / "settings.json"),
                ledger=Ledger(db_path=root / "ledger.db"),
            )
            saved = svc.save_ai_profile(
                {
                    "name": "My DeepSeek",
                    "provider": "deepseek",
                    "base_url": "https://api.deepseek.com/v1",
                    "model": "deepseek-chat",
                    "api_key": "sk-secret1234567890",
                },
                activate=True,
            )
            profs = saved["ai"]["profiles"]
            ds = next(p for p in profs if p["name"] == "My DeepSeek")
            # Raw API key MUST never be leaked back by get_ai_config() or get_settings()
            self.assertEqual(ds["api_key"], "")
            self.assertTrue(ds["has_api_key"])
            self.assertTrue(ds["api_key_masked"].startswith("sk-s"))
            self.assertTrue(ds["api_key_masked"].endswith("7890"))

            st = svc.get_settings()
            ds_st = next(p for p in st["ai"]["profiles"] if p["name"] == "My DeepSeek")
            self.assertEqual(ds_st["api_key"], "")

            # Updating non-key fields while leaving api_key empty preserves stored secret
            svc.save_ai_profile(
                {
                    "id": ds["id"],
                    "name": "My DeepSeek Renamed",
                    "provider": "deepseek",
                    "base_url": "https://api.deepseek.com/v1",
                    "model": "deepseek-reasoner",
                    "api_key": "",
                }
            )
            raw_ai = svc.switchboard.load()["ai"]
            raw_ds = next(p for p in raw_ai["profiles"] if p["id"] == ds["id"])
            # settings.json MUST never persist plaintext api_key; encrypted SecretStore holds it bound to endpoint
            self.assertEqual(raw_ds["api_key"], "")
            self.assertEqual(raw_ds["model"], "deepseek-reasoner")
            resolved = ai_advisor.resolve_active_profile(
                raw_ai,
                profile_id=ds["id"],
                secret_store=svc.switchboard.secret_store(),
            )
            self.assertEqual(resolved["api_key"], "sk-secret1234567890")

            # Deleting switches active back cleanly to builtin_offline
            after_del = svc.delete_ai_profile(ds["id"])
            self.assertEqual(after_del["ai"]["active_profile_id"], "builtin_offline")

    def test_offline_path_profiling_and_guardrail_override(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cache_dir = root / "SomeApp_Temp_Cache"
            cache_dir.mkdir()
            (cache_dir / "shader_01.tmp").write_bytes(b"A" * 4096)

            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([cache_dir.drive or "C:"])
            svc = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=root / "ledger.db"))

            res = svc.ai_analyze_path(str(cache_dir))
            self.assertEqual(res["mode"], "offline")
            self.assertEqual(res["safety_verdict"], "safe_cache")
            self.assertTrue(res["can_clean_suggestion"])

            # Git repo must always be protected even if path has 'temp' in parent name
            repo_dir = root / "temp_project_repo"
            (repo_dir / ".git").mkdir(parents=True)
            res_git = svc.ai_analyze_path(str(repo_dir))
            self.assertEqual(res_git["safety_verdict"], "keep_protected")
            self.assertFalse(res_git["can_clean_suggestion"])

    def test_openai_compatible_api_call_and_ask_mocked(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            target = root / "MysteryBundle"
            target.mkdir()
            (target / "blob.bin").write_bytes(b"B" * 2048)

            sb = Switchboard(settings_path=root / "settings.json")
            sb.set_allowed_drives([target.drive or "C:"])
            svc = DiskCleanerService(switchboard=sb, ledger=Ledger(db_path=root / "ledger.db"))
            svc.save_ai_profile(
                {
                    "name": "Test Custom OpenAI",
                    "provider": "openai_compat",
                    "base_url": "https://example.invalid/v1",
                    "model": "gpt-test",
                    "api_key": "sk-testkey9999",
                },
                activate=True,
            )

            mock_json = json.dumps(
                {
                    "what_is_it": "某客户端二进制缓存包",
                    "safety_verdict": "safe_cache",
                    "risk_label": "测试识别",
                    "advice": "可安全放入回收站",
                    "can_clean_suggestion": True,
                    "can_migrate_suggestion": False,
                },
                ensure_ascii=False,
            )
            with mock.patch(
                "disk_cleaner.core.ai_advisor._http_post_json",
                return_value={"choices": [{"message": {"content": mock_json}}]},
            ) as m_post:
                res = svc.ai_analyze_path(str(target))
                self.assertEqual(res["mode"], "api")
                self.assertEqual(res["safety_verdict"], "safe_cache")
                self.assertEqual(res["what_is_it"], "某客户端二进制缓存包")
                called_url, _payload, called_headers, _to = m_post.call_args.args
                self.assertEqual(called_url, "https://example.invalid/v1/chat/completions")
                self.assertEqual(called_headers["Authorization"], "Bearer sk-testkey9999")

            # Verify hard safety override blocks deletion if target is protected Windows path
            with mock.patch(
                "disk_cleaner.core.ai_advisor._http_post_json",
                return_value={"choices": [{"message": {"content": mock_json}}]},
            ):
                if (Path("C:\\Windows")).exists():
                    protected = svc.ai_analyze_path("C:\\Windows")
                    self.assertEqual(protected["safety_verdict"], "keep_protected")
                    self.assertFalse(protected["can_clean_suggestion"])

            # Ask advisor endpoint works offline too
            svc.set_active_ai_profile("builtin_offline")
            ans = svc.ai_ask("C 盘快满了怎么办？")
            self.assertEqual(ans["mode"], "offline")
            self.assertIn("智能瘦身", ans["answer"])


if __name__ == "__main__":
    unittest.main()
