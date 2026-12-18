"""Install wizard tests: Cline — its shared settings file, found in Cline's
own order, the extension files it read before, and its entry."""

from __future__ import annotations

import json
import os
import tempfile
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.wizard_test_support import mod


class ClineSharedSettingsTests(unittest.TestCase):
    """Cline >= v4.0.0 reads its servers only from its shared settings file,
    found in Cline's own order (getSharedMcpSettingsPath):
    CLINE_MCP_SETTINGS_PATH, else CLINE_DATA_DIR/settings, else
    ${CLINE_DIR:-~/.cline}/data/settings, each value trimmed. The VS Code
    extension's globalStorage file is migrated once and never read again:
    it is Cline's legacy file, as config.json is Devin's."""

    URL = "https://127.0.0.1:18090/mcp"
    NAME = "cline_mcp_settings.json"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.shared = self.home / ".cline" / "data" / "settings" / self.NAME
        self.extension = (self.home / ".config" / "Code" / "User" / "globalStorage" / "saoudrizwan.claude-dev" /
                          "settings" / self.NAME)

    def default(self, os_name: str = "linux", **env: str) -> "Path | None":
        cline = next(h for h in mod.HARNESSES if h["name"] == "cline")
        with unittest.mock.patch.dict(os.environ, {"HOME": str(self.home), "USERPROFILE": str(self.home), **env}):
            return mod.default_config(cline, self.home, os_name)

    def cline(self) -> dict:
        return next(h for h in mod.detect_harnesses(self.home, "linux", scan_cli=False) if h["name"] == "cline")

    def test_the_shared_file_is_found_in_cline_s_own_order(self):
        mine, data, root = str(self.home / "mine.json"), str(self.home / "dd"), str(self.home / "cd")
        cases = (({}, self.shared),
                 ({"CLINE_DIR": root}, self.home / "cd" / "data" / "settings" / self.NAME),
                 ({"CLINE_DIR": root, "CLINE_DATA_DIR": data}, self.home / "dd" / "settings" / self.NAME),
                 ({"CLINE_DIR": root, "CLINE_DATA_DIR": data, "CLINE_MCP_SETTINGS_PATH": mine}, Path(mine)),
                 ({"CLINE_MCP_SETTINGS_PATH": f"  {mine}\n", "CLINE_DATA_DIR": f" {data} "}, Path(mine)),
                 ({"CLINE_MCP_SETTINGS_PATH": "   ", "CLINE_DATA_DIR": "\t", "CLINE_DIR": " "}, self.shared))
        for os_name in ("linux", "macos", "windows"):
            for env, expected in cases:
                with self.subTest(os=os_name, env=env):
                    self.assertEqual(self.default(os_name, **env), expected)

    def test_an_explicit_other_home_reads_no_cline_variable(self):
        with unittest.mock.patch.dict(os.environ, {"CLINE_MCP_SETTINGS_PATH": "/elsewhere/x.json",
                                                   "CLINE_DATA_DIR": "/elsewhere/d", "CLINE_DIR": "/elsewhere"}):
            self.assertEqual(mod.default_config(next(h for h in mod.HARNESSES if h["name"] == "cline"),
                                                self.home, "linux"), self.shared)

    def test_the_shared_file_is_the_config_even_beside_the_extension_s(self):
        for path in (self.shared, self.extension):
            path.parent.mkdir(parents=True)
        self.extension.write_text(json.dumps({"mcpServers": {"other": {"command": "o"}}}), encoding="utf-8")
        self.assertEqual(self.cline()["config"], str(self.shared))
        self.shared.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"command": "/x"}}}), encoding="utf-8")
        self.assertEqual((self.cline()["config"], self.cline()["velesdb_memory_entry"]), (str(self.shared), "stdio"))

    def test_an_entry_left_in_the_extension_s_file_is_moved_to_the_shared_file(self):
        self.extension.parent.mkdir(parents=True)
        legacy = {"mcpServers": {"velesdb-memory": {"type": "streamableHttp", "url": self.URL, "disabled": False},
                                 "other": {"command": "o"}}}
        self.extension.write_text(json.dumps(legacy, indent=2), encoding="utf-8")
        cline = self.cline()
        self.assertEqual((cline["installed"], cline["config"], cline["velesdb_memory_entry"]),
                         (True, str(self.shared), "http"))
        status = mod.wire_harness(cline, "daemon", None, 18090, {}, dry=False)
        self.assertEqual(status, f"cline: wired http ({self.shared}); its stale entry removed from {self.extension}")
        self.assertEqual(json.loads(self.shared.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]["url"],
                         self.URL)
        del legacy["mcpServers"]["velesdb-memory"]
        self.assertEqual(json.loads(self.extension.read_text(encoding="utf-8")), legacy)
        self.assertEqual(mod._harness_actions([self.cline()], "daemon", 18090), [])

    def test_an_entry_left_in_both_the_code_and_the_cursor_files_is_removed_from_each(self):
        storage = self.home / "AppData" / "Roaming"
        rest = Path("User") / "globalStorage" / "saoudrizwan.claude-dev" / "settings" / self.NAME
        code, cursor = storage / "Code" / rest, storage / "Cursor" / rest
        left = {code: {"velesdb-memory": {"type": "streamableHttp", "url": self.URL}, "other": {"command": "o"}},
                cursor: {"velesdb-memory": {"command": "/old"}, "kept": {"command": "k"}}}
        for path, servers in left.items():
            path.parent.mkdir(parents=True)
            path.write_text(json.dumps({"mcpServers": servers}, indent=2), encoding="utf-8")
        cline = next(h for h in mod.detect_harnesses(self.home, "windows", scan_cli=False) if h["name"] == "cline")
        self.assertEqual(cline["velesdb_memory_entry"], "http")  # the first file holding ours decides
        self.assertTrue(mod._action_line(mod._harness_actions([cline], "daemon", 18090)[0]).endswith(
            f"; its stale entry in {code} removed; its stale entry in {cursor} removed"))
        status = mod.wire_harness(cline, "daemon", None, 18090, {}, dry=False)
        self.assertEqual(status, f"cline: wired http ({cline['config']}); its stale entry removed from {code}"
                                 f"; its stale entry removed from {cursor}")
        for path, servers in left.items():
            del servers["velesdb-memory"]
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")), {"mcpServers": servers}, path)

    def wired_four_times(self, os_name: str, env: dict, config: Path) -> None:
        """Plan and apply four times over; each run leaves our entry wired in
        CONFIG and names no stale file, the runs after the first plan nothing."""
        with unittest.mock.patch.dict(os.environ, {"HOME": str(self.home), "USERPROFILE": str(self.home), **env}):
            for run in range(4):
                cline = next(h for h in mod.detect_harnesses(self.home, os_name, scan_cli=False)
                             if h["name"] == "cline")
                actions = mod._harness_actions([cline], "daemon", 18090)
                with self.subTest(run=run):
                    self.assertEqual(len(actions), 1 if run == 0 else 0, actions)
                    if actions:
                        self.assertNotIn("stale", mod._action_line(actions[0]))
                        self.assertEqual(mod.wire_harness(cline, "daemon", None, 18090, {}, dry=False),
                                         f"cline: wired http ({config})")
                    entry = json.loads(config.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]
                    self.assertEqual(entry["url"], self.URL)

    def test_a_config_that_is_the_extension_s_file_is_no_legacy_file_of_itself(self):
        # Cline's migration skips the extension's file when it is the shared one:
        # read as both, the entry was written, then removed as stale, every other run
        self.extension.parent.mkdir(parents=True)
        for env in ({"CLINE_MCP_SETTINGS_PATH": str(self.extension)},
                    {"CLINE_DATA_DIR": str(self.extension.parent.parent)}):
            with self.subTest(env=env):
                self.extension.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"command": "/x"}}}),
                                          encoding="utf-8")
                self.wired_four_times("linux", env, self.extension)

    def test_on_windows_the_same_file_is_matched_whatever_its_case(self):
        storage = self.home / "AppData" / "Roaming"
        code = storage / "Code" / "User" / "globalStorage" / "saoudrizwan.claude-dev" / "settings" / self.NAME
        code.parent.mkdir(parents=True)
        code.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"command": "/x"}}}), encoding="utf-8")
        named = Path(str(code).replace("Code", "CODE").replace("globalStorage", "GLOBALSTORAGE"))
        self.wired_four_times("windows", {"APPDATA": str(storage), "CLINE_MCP_SETTINGS_PATH": str(named)}, named)
        self.assertIn("velesdb-memory", json.loads(code.read_text(encoding="utf-8"))["mcpServers"])


if __name__ == "__main__":
    unittest.main()
