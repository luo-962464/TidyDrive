import tempfile
import unittest
from pathlib import Path

from disk_cleaner.core.ledger import Ledger
from disk_cleaner.core.switchboard import Switchboard
from disk_cleaner.mcp_server import APP_URI, McpServer
from disk_cleaner.service import DiskCleanerService


class McpServerTests(unittest.TestCase):
    def _make_server(self, tmpdir: str) -> tuple[McpServer, Switchboard]:
        sb = Switchboard(settings_path=Path(tmpdir) / "settings.json")
        ledger = Ledger(db_path=Path(tmpdir) / "ledger.db")
        svc = DiskCleanerService(switchboard=sb, ledger=ledger)
        return McpServer(svc), sb

    def test_initialize_and_resources(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            srv, _ = self._make_server(tmp)
            init_resp = srv.handle_request({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}})
            self.assertEqual(init_resp["result"]["serverInfo"]["name"], "tidydrive")

            res_list = srv.handle_request({"jsonrpc": "2.0", "id": 2, "method": "resources/list", "params": {}})
            self.assertEqual(res_list["result"]["resources"][0]["uri"], APP_URI)

            res_read = srv.handle_request(
                {"jsonrpc": "2.0", "id": 3, "method": "resources/read", "params": {"uri": APP_URI}}
            )
            self.assertEqual(res_read["result"]["contents"][0]["mimeType"], "text/html;profile=mcp-app")
            self.assertIn("TidyDrive", res_read["result"]["contents"][0]["text"])

    def test_dynamic_tool_filtering_and_app_only_isolation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            srv, sb = self._make_server(tmp)
            tools_resp = srv.handle_request({"jsonrpc": "2.0", "id": 10, "method": "tools/list", "params": {}})
            tools = {t["name"]: t for t in tools_resp["result"]["tools"]}

            self.assertIn("get_drives_overview", tools)
            self.assertIn("find_duplicates", tools)

            # Write tools must carry visibility=["app"] so the model cannot see them
            self.assertEqual(tools["execute_cleanup_plan"]["_meta"]["ui"]["visibility"], ["app"])
            self.assertEqual(tools["execute_migration"]["_meta"]["ui"]["visibility"], ["app"])

            # Disabling duplicate_finder removes find_duplicates from tools/list and blocks tools/call
            sb.set_module_state("duplicate_finder", enabled=False)
            tools_after = {
                t["name"]: t
                for t in srv.handle_request({"jsonrpc": "2.0", "id": 101, "method": "tools/list", "params": {}})["result"]["tools"]
            }
            self.assertNotIn("find_duplicates", tools_after)

            # Calling a disabled module returns tool error
            disabled_call = srv.handle_request(
                {
                    "jsonrpc": "2.0",
                    "id": 11,
                    "method": "tools/call",
                    "params": {"name": "find_duplicates", "arguments": {"target_dirs": [tmp]}},
                }
            )
            self.assertTrue(disabled_call["result"]["isError"])

            # Turning off master MCP switch empties tools/list completely
            sb.set_mcp_enabled(False)
            tools_off = srv.handle_request({"jsonrpc": "2.0", "id": 12, "method": "tools/list", "params": {}})
            self.assertEqual(tools_off["result"]["tools"], [])


if __name__ == "__main__":
    unittest.main()
