"""Install wizard tests: Cline — its shared settings file, found in Cline's
own order, the extension files it read before, and its entry."""

from __future__ import annotations

import json
import os
import tempfile
import time
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.wizard_test_support import (
    SCRATCH, wizard_harnesses, wizard_paths, wizard_plan, wizard_render, wizard_write,
)

setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave  # the shared scratch HOME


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
        cline = next(h for h in wizard_harnesses.HARNESSES if h["name"] == "cline")
        with unittest.mock.patch.dict(os.environ, {"HOME": str(self.home), "USERPROFILE": str(self.home), **env}):
            return wizard_harnesses.default_config(cline, self.home, os_name)

    def cline(self) -> dict:
        return next(h for h in wizard_harnesses.detect_harnesses(self.home, "linux", scan_cli=False) if h["name"] == "cline")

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
            self.assertEqual(wizard_harnesses.default_config(next(h for h in wizard_harnesses.HARNESSES if h["name"] == "cline"),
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
        status = wizard_write.wire_harness(cline, "daemon", None, 18090, {}, dry=False)
        self.assertEqual(status, f"cline: wired http ({self.shared}); its stale entry removed from {self.extension}")
        self.assertEqual(json.loads(self.shared.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]["url"],
                         self.URL)
        del legacy["mcpServers"]["velesdb-memory"]
        self.assertEqual(json.loads(self.extension.read_text(encoding="utf-8")), legacy)
        self.assertEqual(wizard_plan._harness_actions([self.cline()], "daemon", 18090), [])

    def test_an_entry_left_in_both_the_code_and_the_cursor_files_is_removed_from_each(self):
        storage = self.home / "AppData" / "Roaming"
        rest = Path("User") / "globalStorage" / "saoudrizwan.claude-dev" / "settings" / self.NAME
        code, cursor = storage / "Code" / rest, storage / "Cursor" / rest
        left = {code: {"velesdb-memory": {"type": "streamableHttp", "url": self.URL}, "other": {"command": "o"}},
                cursor: {"velesdb-memory": {"command": "/old"}, "kept": {"command": "k"}}}
        for path, servers in left.items():
            path.parent.mkdir(parents=True)
            path.write_text(json.dumps({"mcpServers": servers}, indent=2), encoding="utf-8")
        cline = next(h for h in wizard_harnesses.detect_harnesses(self.home, "windows", scan_cli=False) if h["name"] == "cline")
        self.assertEqual(cline["velesdb_memory_entry"], "http")  # the first file holding ours decides
        self.assertTrue(wizard_render._action_line(wizard_plan._harness_actions([cline], "daemon", 18090)[0]).endswith(
            f"; its stale entry in {code} removed; its stale entry in {cursor} removed"))
        status = wizard_write.wire_harness(cline, "daemon", None, 18090, {}, dry=False)
        self.assertEqual(status, f"cline: wired http ({cline['config']}); its stale entry removed from {code}"
                                 f"; its stale entry removed from {cursor}")
        for path, servers in left.items():
            del servers["velesdb-memory"]
            self.assertEqual(json.loads(path.read_text(encoding="utf-8")), {"mcpServers": servers}, path)

    def test_the_legacy_files_are_cline_s_own_sources_on_every_os(self):
        """getLegacyMcpSettingsSources: the extension's globalStorage file of
        the editor it runs in (VS Code or Cursor), and Documents/Cline/MCP."""
        rest = Path("User") / "globalStorage" / "saoudrizwan.claude-dev" / "settings" / self.NAME
        documents = self.home / "Documents" / "Cline" / "MCP" / self.NAME
        roots = {"macos": self.home / "Library" / "Application Support", "linux": self.home / ".config",
                 "windows": self.home / "AppData" / "Roaming"}
        legacy = next(h for h in wizard_harnesses.HARNESSES if h["name"] == "cline")["legacy"]
        for os_name, root in roots.items():
            with self.subTest(os=os_name):
                found = [wizard_paths.expand(template, self.home)
                         for template in wizard_paths.candidates(legacy, os_name)]
                self.assertEqual(found, [root / "Code" / rest, root / "Cursor" / rest, documents])

    def test_an_entry_left_in_the_documents_file_is_removed_on_every_os(self):
        documents = self.home / "Documents" / "Cline" / "MCP" / self.NAME
        documents.parent.mkdir(parents=True)
        for os_name in ("macos", "linux", "windows"):
            with self.subTest(os=os_name):
                documents.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"url": self.URL}}}),
                                     encoding="utf-8")
                cline = next(h for h in wizard_harnesses.detect_harnesses(self.home, os_name, scan_cli=False)
                             if h["name"] == "cline")
                status = wizard_write.wire_harness(cline, "daemon", None, 18090, {}, dry=False)
                self.assertTrue(status.endswith(f"; its stale entry removed from {documents}"), status)
                self.assertEqual(json.loads(documents.read_text(encoding="utf-8")), {"mcpServers": {}})

    def test_while_cline_holds_its_settings_lock_the_plan_refuses_cline_by_name(self):
        """Cline writes its settings under a `<file>.lock` directory: a write
        of ours then would race its own."""
        self.shared.parent.mkdir(parents=True)
        self.shared.write_text('{"mcpServers": {}}', encoding="utf-8")
        lock = self.shared.with_name(self.NAME + ".lock")
        lock.mkdir()
        [action] = wizard_plan._harness_actions([self.cline()], "daemon", 18090)
        self.assertEqual(action["step"], "refuse")
        self.assertTrue(action["detail"].startswith(f"Cline is writing its settings ({lock} exists)"), action)
        self.assertIn("Cline is writing its settings", wizard_write.wire_harness(self.cline(), "daemon", None, 18090, {},
                                                                        dry=False))
        self.assertEqual(self.shared.read_text(encoding="utf-8"), '{"mcpServers": {}}')
        lock.rmdir()
        self.assertEqual(wizard_plan._harness_actions([self.cline()], "daemon", 18090)[0]["step"], "wire")

    def test_a_lock_older_than_cline_s_stale_window_is_a_named_warning_and_cline_is_wired(self):
        """Cline takes over a lock directory older than 10 s, left by a crash
        (SETTINGS_LOCK_STALE_MS): it holds no write of Cline's back."""
        self.shared.parent.mkdir(parents=True)
        self.shared.write_text('{"mcpServers": {}}', encoding="utf-8")
        lock = self.shared.with_name(self.NAME + ".lock")
        lock.mkdir()
        os.utime(lock, (time.time() - 11, time.time() - 11))
        cline = self.cline()
        self.assertEqual([a["step"] for a in wizard_plan._harness_actions([cline], "daemon", 18090)], ["wire"])
        self.assertEqual(wizard_plan._plan_warnings([cline]), [
            f"cline: {lock} is older than 10 s, left by a Cline that stopped mid-write — Cline takes it over "
            f"on its next write"])
        self.assertEqual(wizard_write.wire_harness(cline, "daemon", None, 18090, {}, dry=False),
                         f"cline: wired http ({self.shared})")

    def test_a_stale_lock_beside_a_legacy_file_is_named_and_the_file_cleaned(self):
        """Cline no longer writes a legacy file: it never takes that lock over."""
        self.extension.parent.mkdir(parents=True)
        self.extension.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"url": self.URL}}}),
                                  encoding="utf-8")
        lock = self.extension.with_name(self.NAME + ".lock")
        lock.mkdir()
        os.utime(lock, (time.time() - 11, time.time() - 11))
        cline = self.cline()
        [action] = wizard_plan._harness_actions([cline], "daemon", 18090)
        self.assertEqual(action["stale"], [str(self.extension)])
        self.assertEqual(wizard_plan._plan_warnings([cline]), [
            f"cline: {lock} is older than 10 s, left by a Cline that stopped mid-write beside a file it no longer "
            f"writes — Cline never takes it over; remove it by hand"])

    def test_a_lock_beside_a_legacy_file_leaves_only_that_file_s_cleanup(self):
        self.extension.parent.mkdir(parents=True)
        legacy = json.dumps({"mcpServers": {"velesdb-memory": {"type": "streamableHttp", "url": self.URL}}})
        self.extension.write_text(legacy, encoding="utf-8")
        lock = self.extension.with_name(self.NAME + ".lock")
        lock.mkdir()
        cline = self.cline()
        [action] = wizard_plan._harness_actions([cline], "daemon", 18090)
        self.assertEqual((action["step"], action["stale"]), ("create", []))
        self.assertEqual(wizard_plan._plan_warnings([cline]), [
            f"cline: its stale velesdb-memory entry is left in {self.extension} — Cline is writing its settings "
            f"({lock} exists) — let it finish, then re-run"])
        self.assertEqual(wizard_write.wire_harness(cline, "daemon", None, 18090, {}, dry=False),
                         f"cline: wired http ({self.shared})")
        self.assertEqual(self.extension.read_text(encoding="utf-8"), legacy)

    def test_an_unreadable_extension_file_is_a_named_warning_and_cline_is_wired(self):
        self.extension.parent.mkdir(parents=True)
        self.extension.write_text("{not json", encoding="utf-8")
        cline = self.cline()
        self.assertEqual([a["step"] for a in wizard_plan._harness_actions([cline], "daemon", 18090)], ["create"])
        self.assertEqual([w.split(" — ")[0] for w in wizard_plan._plan_warnings([cline])],
                         [f"cline: a stale velesdb-memory entry may remain in {self.extension}"])

    def wired_four_times(self, os_name: str, env: dict, config: Path) -> None:
        """Plan and apply four times over; each run leaves our entry wired in
        CONFIG and names no stale file, the runs after the first plan nothing."""
        with unittest.mock.patch.dict(os.environ, {"HOME": str(self.home), "USERPROFILE": str(self.home), **env}):
            for run in range(4):
                cline = next(h for h in wizard_harnesses.detect_harnesses(self.home, os_name, scan_cli=False)
                             if h["name"] == "cline")
                actions = wizard_plan._harness_actions([cline], "daemon", 18090)
                with self.subTest(run=run):
                    self.assertEqual(len(actions), 1 if run == 0 else 0, actions)
                    if actions:
                        self.assertNotIn("stale", wizard_render._action_line(actions[0]))
                        self.assertEqual(wizard_write.wire_harness(cline, "daemon", None, 18090, {}, dry=False),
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


class ClineEntryTests(unittest.TestCase):
    """The entry Cline's loader accepts (config-loader.ts in
    github.com/cline/cline, sdk/packages/core/src/extensions/mcp): a stdio
    one, `type: "stdio"` with its command, arguments, environment and working
    directory, or a `type: "streamableHttp"` one with its URL. Read from the
    flat form or the nested `transport`, the user's arguments, environment
    and working directory survive a stdio rewire; `transportType`, the form
    before `type`, is the wizard's in both transports."""

    URL = "https://127.0.0.1:18090/mcp"
    BASE = {"autoApprove", "disabled", "timeout"}

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.bin = self.root / "velesdb-memory"
        self.bin.write_bytes(b"")

    def entry(self, old: "dict | None", mode: str) -> dict:
        cfg = self.root / "cline_mcp_settings.json"
        cfg.write_text(json.dumps({"mcpServers": {} if old is None else {"velesdb-memory": old}}), encoding="utf-8")
        harness = {"name": "cline", "kind": "cline-json", "config": str(cfg), "installed": True}
        status = wizard_write.wire_harness(harness, mode, str(self.bin), 18090, {"VELESDB_MEMORY_PATH": "/s"}, dry=False)
        self.assertTrue(status.startswith("cline: wired"), status)
        entry = json.loads(cfg.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]
        self.assertClineLoads(entry)
        return entry

    def assertClineLoads(self, entry: dict) -> None:
        """ENTRY matches one of the loader's stdio and streamableHttp shapes."""
        strings = lambda value: isinstance(value, dict) and all(isinstance(v, str) for v in value.values())
        if entry.get("type") == "streamableHttp":
            self.assertLessEqual(set(entry) - self.BASE, {"type", "url", "headers"}, entry)
            self.assertTrue(isinstance(entry["url"], str) and strings(entry.get("headers", {})), entry)
            return
        self.assertEqual(entry.get("type"), "stdio", entry)
        self.assertLessEqual(set(entry) - self.BASE, {"type", "command", "args", "cwd", "env"}, entry)
        self.assertTrue(isinstance(entry["command"], str) and entry["command"], entry)
        self.assertTrue(all(isinstance(arg, str) for arg in entry.get("args", [])), entry)
        self.assertTrue(strings(entry.get("env", {})) and entry.get("cwd", "x"), entry)

    def test_a_new_stdio_entry_says_stdio(self):
        self.assertEqual(self.entry(None, "stdio"), {"type": "stdio", "command": str(self.bin), "args": [],
                                                     "env": {"VELESDB_MEMORY_PATH": "/s"}})

    def test_a_nested_stdio_entry_keeps_the_user_s_arguments_environment_and_directory(self):
        nested = {"transport": {"type": "stdio", "command": "/old", "args": ["-q"], "cwd": "/w", "env": {"K": "1"}},
                  "transportType": "stdio", "autoApprove": ["recall"]}
        flat = {"command": "/old", "args": ["-q"], "cwd": "/w", "env": {"K": "1"}, "transportType": "stdio",
                "autoApprove": ["recall"]}
        for old in (nested, flat):
            with self.subTest(old=old):
                self.assertEqual(self.entry(old, "stdio"), {
                    "autoApprove": ["recall"], "type": "stdio", "command": str(self.bin), "args": ["-q"],
                    "env": {"K": "1", "VELESDB_MEMORY_PATH": "/s"}, "cwd": "/w"})

    def test_transport_type_is_dropped_by_a_rewire_to_either_transport(self):
        for old in ({"type": "streamableHttp", "url": self.URL, "transportType": "http"},
                    {"command": "/old", "transportType": "stdio"}, {"url": "x", "transportType": "sse"}):
            for mode in ("daemon", "stdio"):
                with self.subTest(old=old, mode=mode):
                    self.assertNotIn("transportType", self.entry(dict(old), mode))


if __name__ == "__main__":
    unittest.main()
