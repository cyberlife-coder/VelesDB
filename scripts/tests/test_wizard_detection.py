"""Install wizard tests: harness detection — which harnesses are installed,
where their configs are, and Claude Code's own files."""

from __future__ import annotations

import contextlib
import io
import json
import os
import tempfile
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.wizard_test_support import mod


class PlatformTests(unittest.TestCase):
    def test_detect_platform_shape(self):
        p = mod.detect_platform()
        self.assertIn(p["os"], ("macos", "linux", "windows"))
        self.assertIn("arch", p)


class HarnessDetectionTests(unittest.TestCase):
    def _home(self) -> Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return Path(tmp.name)

    def test_detects_cursor_by_config(self):
        home = self._home()
        cfg = home / ".cursor"
        cfg.mkdir()
        (cfg / "mcp.json").write_text(
            json.dumps({"mcpServers": {"velesdb-memory": {"command": "/x/velesdb-memory"}}}), encoding="utf-8"
        )
        found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        self.assertTrue(found["cursor"]["installed"])
        self.assertEqual(found["cursor"]["velesdb_memory_entry"], "stdio")

    def test_detects_http_entry(self):
        home = self._home()
        cfg = home / ".codeium" / "windsurf"
        cfg.mkdir(parents=True)
        (cfg / "mcp_config.json").write_text(
            json.dumps({"mcpServers": {"velesdb-memory": {"serverUrl": "https://127.0.0.1:18090/mcp"}}}), encoding="utf-8"
        )
        found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        self.assertEqual(found["windsurf"]["velesdb_memory_entry"], "http")

    def test_devin_mcp_config(self):
        home = self._home()
        cfg = home / ".config" / "devin"
        cfg.mkdir(parents=True)
        (cfg / "mcp_config.json").write_text(
            json.dumps({"mcpServers": {"velesdb-memory": {"command": "/x"}}}), encoding="utf-8"
        )
        found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        self.assertEqual(found["devin"]["velesdb_memory_entry"], "stdio")

    def test_absent_entry_is_none(self):
        home = self._home()
        cfg = home / ".cursor"
        cfg.mkdir()
        (cfg / "mcp.json").write_text(json.dumps({"mcpServers": {"other": {}}}), encoding="utf-8")
        found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        self.assertIsNone(found["cursor"]["velesdb_memory_entry"])

    def test_a_malformed_config_is_unreadable_not_absent(self):
        home = self._home()
        cfg = home / ".cursor"
        cfg.mkdir()
        (cfg / "mcp.json").write_text("{not json", encoding="utf-8")
        found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        self.assertIsNone(found["cursor"]["velesdb_memory_entry"])
        self.assertIn("not valid JSON", found["cursor"]["config_error"])

    def _claude_json(self, home: Path, data: object) -> None:
        (home / ".claude.json").write_text(json.dumps(data), encoding="utf-8")

    def _claude_entry(self, home: Path) -> "str | None":
        found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        return found["claude-code"]["velesdb_memory_entry"]

    def test_claude_code_entry_is_the_user_scope_of_home_claude_json(self):
        home = self._home()
        self._claude_json(home, {"mcpServers": {"velesdb-memory": {"type": "stdio", "command": "/bin/vm"}}})
        self.assertEqual(self._claude_entry(home), "stdio")
        self._claude_json(home, {"mcpServers": {"velesdb-memory": {
            "type": "http", "url": "https://127.0.0.1:18090/mcp"}}})
        self.assertEqual(self._claude_entry(home), "http")

    def test_claude_code_entry_ignores_a_project_scope_and_refuses_an_unreadable_file(self):
        home = self._home()
        self.assertIsNone(self._claude_entry(home))
        self._claude_json(home, {"projects": {"/p": {"mcpServers": {"velesdb-memory": {"command": "/bin/vm"}}}}})
        self.assertIsNone(self._claude_entry(home))
        (home / ".claude.json").write_text("{not json", encoding="utf-8")
        found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        self.assertIsNone(found["claude-code"]["velesdb_memory_entry"])
        self.assertIn(".claude.json is not valid JSON", found["claude-code"]["config_error"])

    def test_detection_reads_the_given_home_and_runs_no_harness_cli(self):
        """A `claude` on PATH answers for the account running it, not for HOME:
        detection reads HOME's files and never asks the CLI."""
        home = self._home()
        self._claude_json(home, {"mcpServers": {"velesdb-memory": {"command": "/bin/vm"}}})
        with unittest.mock.patch.object(mod.shutil, "which", return_value="/usr/bin/claude"), \
             unittest.mock.patch.object(mod.subprocess, "run") as run:
            found = {h["name"]: h for h in mod.detect_harnesses(home, "linux")}
        run.assert_not_called()
        self.assertTrue(found["claude-code"]["installed"])
        self.assertEqual(found["claude-code"]["velesdb_memory_entry"], "stdio")


class CrossPlatformDetectionTests(unittest.TestCase):
    """The HARNESSES table is OS-agnostic: the same detection must find a
    harness whether its config lives under ~ (mac/linux) or under %APPDATA%
    / %USERPROFILE% (Windows). #2759 follow-up: detection on every platform."""

    def _home(self) -> Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return Path(tmp.name)

    def test_expand_tilde_and_env_vars(self):
        home = self._home()
        account = {"HOME": str(home), "USERPROFILE": str(home), "APPDATA": str(home / "AppData" / "Roaming")}
        with unittest.mock.patch.dict(os.environ, account):
            p = mod._expand("%APPDATA%/Zed/settings.json", home)
            self.assertEqual(p, home / "AppData" / "Roaming" / "Zed" / "settings.json")
        self.assertEqual(mod._expand("~/.cursor/mcp.json", home), home / ".cursor" / "mcp.json")

    def test_expand_unresolved_windows_var_never_exists(self):
        home = self._home()
        env = {k: v for k, v in os.environ.items() if k not in ("APPDATA", "USERPROFILE", "LOCALAPPDATA")}
        with unittest.mock.patch.dict(os.environ, env, clear=True):
            p = mod._expand("%APPDATA%/Claude/claude_desktop_config.json", home)
            self.assertFalse(p.exists())
            self.assertNotIn("%", str(p))

    def test_expand_substitutes_only_the_template_s_own_variables(self):
        """`%` and `$` belong to the template, never to HOME or to a value:
        a home called `a%b` or `x$HOME` is a path, not a template."""
        root = self._home()
        environment = {"APPDATA": str(root / "app%data$HOME"), "X": "/injected"}
        for name in ("a%b", "x$HOME", "y$X", "z${X}", "w%X%"):
            home = root / name
            account = {**environment, "HOME": str(home), "USERPROFILE": str(home)}  # the account's own home
            with self.subTest(home=name), unittest.mock.patch.dict(os.environ, account):
                self.assertEqual(mod._expand("~/.cursor/mcp.json", home), home / ".cursor" / "mcp.json")
                self.assertEqual(mod._expand("%APPDATA%/Zed/settings.json", home),
                                 root / "app%data$HOME" / "Zed" / "settings.json")
                self.assertEqual(mod._expand("$X/a", home), Path("/injected/a"))
                self.assertEqual(mod._expand("${X}/a", home), Path("/injected/a"))

    def test_a_home_with_percent_and_dollar_is_still_scanned(self):
        root = self._home()
        home = root / "a%b$X"
        (home / ".cursor").mkdir(parents=True)
        (home / ".cursor" / "mcp.json").write_text('{"mcpServers": {}}', encoding="utf-8")
        with unittest.mock.patch.dict(os.environ, {"X": "/injected"}):
            found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        self.assertEqual(found["cursor"]["config"], str(home / ".cursor" / "mcp.json"))

    def test_expand_unset_unix_variable_never_exists(self):
        home = self._home()
        env = {k: v for k, v in os.environ.items() if k != "VELES_UNSET"}
        with unittest.mock.patch.dict(os.environ, env, clear=True):
            self.assertFalse(mod._expand("$VELES_UNSET/x", home).exists())
            self.assertFalse(mod._expand("${VELES_UNSET}/x", home).exists())

    def test_linux_home_layout(self):
        home = self._home()
        for rel in (
            ".config/zed/settings.json",
            ".config/opencode/opencode.json",
            ".config/devin/mcp_config.json",
            ".cursor/mcp.json",
            ".codex/config.toml",
            ".codeium/windsurf/mcp_config.json",
            ".vibe/config.toml",
        ):
            path = home / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("{}", encoding="utf-8")
        found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        for name in ("zed", "opencode", "devin", "cursor", "codex", "windsurf", "vibe"):
            self.assertTrue(found[name]["installed"], name)
            self.assertIsNotNone(found[name]["config"], name)

    def test_macos_home_layout(self):
        home = self._home()
        mac = [
            "Library/Application Support/Claude/claude_desktop_config.json",
            "Library/Application Support/Code/User/globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json",
        ]
        for rel in mac:
            path = home / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("{}", encoding="utf-8")
        found = {h["name"]: h for h in mod.detect_harnesses(home, "macos", scan_cli=False)}
        self.assertTrue(found["claude-desktop"]["installed"])
        self.assertTrue(found["cline"]["installed"])
        self.assertIn("Library/Application Support", found["claude-desktop"]["config"])

    def test_windows_home_layout(self):
        home = self._home()
        appdata = home / "AppData" / "Roaming"
        userprofile = home  # on Windows %USERPROFILE% is the home itself
        win = [
            appdata / "Claude" / "claude_desktop_config.json",
            appdata / "Zed" / "settings.json",
            appdata / "Code" / "User" / "globalStorage" / "saoudrizwan.claude-dev" / "settings" / "cline_mcp_settings.json",
            appdata / "devin" / "config.json",
            userprofile / ".cursor" / "mcp.json",
            userprofile / ".codex" / "config.toml",
        ]
        for path in win:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("{}", encoding="utf-8")
        env = {"APPDATA": str(appdata), "USERPROFILE": str(userprofile)}
        with unittest.mock.patch.dict(os.environ, env):
            found = {h["name"]: h for h in mod.detect_harnesses(home, "windows", scan_cli=False)}
        for name in ("claude-desktop", "zed", "cline", "devin", "cursor", "codex"):
            self.assertTrue(found[name]["installed"], name)
            self.assertIsNotNone(found[name]["config"], name)
            self.assertNotIn("%", found[name]["config"], name)

    def test_windows_vars_do_not_leak_into_linux_scan(self):
        # APPDATA set in the environment must not make a linux scan match a
        # Windows-style relative candidate by accident.
        home = self._home()
        (home / ".config" / "zed").mkdir(parents=True)
        (home / ".config" / "zed" / "settings.json").write_text("{}", encoding="utf-8")
        with unittest.mock.patch.dict(os.environ, {"APPDATA": str(home / "AppData" / "Roaming")}):
            found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        self.assertEqual(found["zed"]["config"], str(home / ".config" / "zed" / "settings.json"))

    def test_every_harness_has_at_least_one_candidate_or_cli(self):
        for h in mod.HARNESSES:
            self.assertTrue(h["configs"] or h["cli"], h["name"])



class DefaultConfigTests(unittest.TestCase):
    """Each client's config, per OS, where the client reads it: the
    variables that move it (XDG_CONFIG_HOME, CODEX_HOME, OPENCODE_CONFIG_DIR,
    %APPDATA%) describe the account running the wizard, so an explicit other
    --home derives every path from that home."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)

    def default(self, name: str, os_name: str = "linux") -> "Path | None":
        return mod.default_config(next(h for h in mod.HARNESSES if h["name"] == name), self.home, os_name)

    def account(self, **env: str) -> "unittest.mock._patch":
        """This home as the account's own, with ENV set."""
        return unittest.mock.patch.dict(os.environ, {"HOME": str(self.home), "USERPROFILE": str(self.home), **env})

    def test_an_explicit_home_derives_the_windows_paths_from_itself(self):
        elsewhere = {"APPDATA": "/elsewhere/Roaming", "USERPROFILE": "/elsewhere", "CODEX_HOME": "/elsewhere/c",
                     "XDG_CONFIG_HOME": "/elsewhere/x", "OPENCODE_CONFIG_DIR": "/elsewhere/o"}
        with unittest.mock.patch.dict(os.environ, elsewhere):
            self.assertEqual(self.default("zed", "windows"), self.home / "AppData" / "Roaming" / "Zed" / "settings.json")
            self.assertEqual(self.default("codex", "windows"), self.home / ".codex" / "config.toml")
            self.assertEqual(self.default("opencode", "windows"), self.home / ".config" / "opencode" / "opencode.json")
            self.assertEqual(self.default("zed"), self.home / ".config" / "zed" / "settings.json")

    def test_the_account_s_variables_move_its_configs(self):
        with self.account(XDG_CONFIG_HOME=str(self.home / "x"), CODEX_HOME=str(self.home / "c")):
            self.assertEqual(self.default("zed"), self.home / "x" / "zed" / "settings.json")
            self.assertEqual(self.default("zed", "macos"), self.home / ".config" / "zed" / "settings.json")
            self.assertEqual(self.default("codex", "windows"), self.home / "c" / "config.toml")
            self.assertEqual(self.default("opencode", "macos"), self.home / "x" / "opencode" / "opencode.json")
        with self.account(XDG_CONFIG_HOME=str(self.home / "x"), OPENCODE_CONFIG_DIR=str(self.home / "o")):
            self.assertEqual(self.default("opencode", "windows"), self.home / "o" / "opencode.json")
        with self.account(XDG_CONFIG_HOME="", CODEX_HOME=""):  # empty is unset, as the clients read it
            self.assertEqual(self.default("zed"), self.home / ".config" / "zed" / "settings.json")
            self.assertEqual(self.default("codex"), self.home / ".codex" / "config.toml")

    def test_an_existing_jsonc_config_is_the_one_detected_and_written(self):
        jsonc = self.home / ".config" / "opencode" / "opencode.jsonc"
        jsonc.parent.mkdir(parents=True)
        jsonc.write_text('{\n  // mine\n  "mcp": {},\n}\n', encoding="utf-8")
        found = {h["name"]: h for h in mod.detect_harnesses(self.home, "windows", scan_cli=False)}
        self.assertEqual(found["opencode"]["config"], str(jsonc))
        status = mod.wire_harness(found["opencode"], "daemon", None, 18090, {}, dry=False)
        self.assertEqual(status, f"opencode: wired http ({jsonc})")
        self.assertEqual(sorted(p.name for p in jsonc.parent.iterdir() if ".bak" not in p.name), ["opencode.jsonc"])

    def test_a_config_under_codex_home_is_the_one_detected(self):
        config = self.home / "c" / "config.toml"
        config.parent.mkdir()
        config.write_text("", encoding="utf-8")
        with self.account(CODEX_HOME=str(self.home / "c")):
            found = {h["name"]: h for h in mod.detect_harnesses(self.home, "linux", scan_cli=False)}
        self.assertEqual(found["codex"]["config"], str(config))

class ClaudeConfigDirTests(unittest.TestCase):
    """Claude Code reads `.claude.json` from inside CLAUDE_CONFIG_DIR when it
    is set: that holds for the account running the wizard, never for an
    explicit other --home."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name) / "home"
        self.config_dir = Path(tmp.name) / "claude-work"
        for d in (self.home, self.config_dir):
            d.mkdir()
        entry = {"mcpServers": {"velesdb-memory": {"command": "/from/config-dir", "env": {"KEEP": "1"}}}}
        (self.config_dir / ".claude.json").write_text(json.dumps(entry), encoding="utf-8")
        environment = {"HOME": str(self.home), "USERPROFILE": str(self.home), "CLAUDE_CONFIG_DIR": str(self.config_dir)}
        patcher = unittest.mock.patch.dict(os.environ, environment)
        patcher.start()
        self.addCleanup(patcher.stop)

    def _claude(self, home: Path) -> dict:
        found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        return found["claude-code"]

    def test_the_real_home_reads_claude_json_inside_claude_config_dir(self):
        claude = self._claude(self.home)
        self.assertEqual(claude["claude_json"], str(self.config_dir / ".claude.json"))
        self.assertEqual(claude["velesdb_memory_entry"], "stdio")

    def test_an_explicit_other_home_ignores_the_environment(self):
        other = self.home.parent / "other"
        other.mkdir()
        claude = self._claude(other)
        self.assertEqual(claude["claude_json"], str(other / ".claude.json"))
        self.assertIsNone(claude["velesdb_memory_entry"])

    def test_a_whitespace_only_claude_config_dir_is_unset(self):
        with unittest.mock.patch.dict(os.environ, {"CLAUDE_CONFIG_DIR": " \t"}):
            self.assertEqual(self._claude(self.home)["claude_json"], str(self.home / ".claude.json"))
        self.assertEqual(mod.wizard_release.install_path({"os": "windows"}, self.home, {"LOCALAPPDATA": "  "}),
                         self.home / "AppData" / "Local" / "Programs" / "velesdb-memory" / "velesdb-memory.exe")

    def test_the_stdio_merge_reads_the_same_file_as_detection(self):
        self.assertEqual(mod.wizard_claude.stdio_entry({})["env"], {"KEEP": "1"})
        self.assertEqual(mod.wizard_claude.stdio_entry(self._claude(self.home))["command"], "/from/config-dir")


class ClaudeLocalScopeTests(unittest.TestCase):
    """`claude mcp add` without --scope writes a local-scope entry under
    `projects.<path>` of .claude.json; it takes precedence in that project and
    the wizard does not edit it, so the plan says so, naming the projects."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        mine = {"mcpServers": {"velesdb-memory": {"command": "/bin/vm"}}}
        (self.home / ".claude.json").write_text(json.dumps({"mcpServers": {}, "projects": {
            "/work/a": mine, "/work/b": {"mcpServers": {"other": {}}}, "/work/c": {"mcpServers": ["x"]},
            "/work/d": "not an object", "/work/e": mine}}), encoding="utf-8")

    def _plan(self) -> dict:
        claude_only = lambda cli: "/usr/bin/claude" if cli == "claude" else None  # noqa: E731
        with unittest.mock.patch.object(mod.shutil, "which", side_effect=claude_only):
            return mod.build_plan(self.home, self.home / "store", "stdio", 18090)

    def test_detection_names_the_projects_with_a_local_scope_entry(self):
        claude = next(h for h in self._plan()["harnesses"] if h["name"] == "claude-code")
        self.assertEqual(claude["local_scope_projects"], ["/work/a", "/work/e"])
        self.assertIsNone(claude["velesdb_memory_entry"])

    def test_the_plan_warns_that_the_wizard_leaves_them(self):
        plan = self._plan()
        self.assertEqual(len(plan["warnings"]), 1)
        self.assertIn("/work/a, /work/e", plan["warnings"][0])
        self.assertIn("local-scope", plan["warnings"][0])
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            mod.print_plan(plan)
            mod.print_plan_pretty(plan)
        for project in ("/work/a", "/work/e"):  # the boxed rendering may wrap between them
            self.assertEqual(out.getvalue().count(project), 2, out.getvalue())

    def test_no_local_scope_entry_no_warning(self):
        (self.home / ".claude.json").write_text('{"mcpServers": {}}', encoding="utf-8")
        self.assertEqual(self._plan()["warnings"], [])


class ClaudeInstalledTests(unittest.TestCase):
    """Claude Code is installed when HOME's .claude.json exists, with or
    without a CLI scan: its entry is read from there, an unreadable one is
    refused, and the plan says when the CLI that wires it is missing."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)

    def _claude(self, cli: "str | None", scan_cli: bool) -> "tuple[dict, dict]":
        found = lambda name: cli if name == "claude" else None  # noqa: E731
        with unittest.mock.patch.object(mod.shutil, "which", side_effect=found):
            plan = mod.build_plan(self.home, self.home / "store", "stdio", 18090, scan_cli=scan_cli)
        actions = [a for a in plan["actions"] if a.get("harness") == "claude-code"]
        return next(h for h in plan["harnesses"] if h["name"] == "claude-code"), (actions or [{}])[0]

    def test_a_claude_json_makes_claude_code_installed_without_a_cli_scan(self):
        (self.home / ".claude.json").write_text('{"mcpServers": {}}', encoding="utf-8")
        for cli, scan_cli in ((None, True), (None, False), ("/usr/bin/claude", False)):
            with self.subTest(cli=cli, scan_cli=scan_cli):
                self.assertTrue(self._claude(cli, scan_cli)[0]["installed"])

    def test_without_a_claude_json_only_the_cli_scan_finds_claude_code(self):
        self.assertFalse(self._claude("/usr/bin/claude", scan_cli=False)[0]["installed"])
        self.assertFalse(self._claude(None, scan_cli=True)[0]["installed"])
        self.assertTrue(self._claude("/usr/bin/claude", scan_cli=True)[0]["installed"])

    def test_an_unreadable_claude_json_is_refused_without_a_cli_scan(self):
        (self.home / ".claude.json").write_bytes(b"{not json")
        claude, action = self._claude(None, scan_cli=False)
        self.assertIn("is not valid JSON", claude["config_error"])
        self.assertEqual(action["step"], "refuse")

    def test_the_plan_says_when_the_cli_that_wires_claude_code_is_missing(self):
        (self.home / ".claude.json").write_text('{"mcpServers": {}}', encoding="utf-8")
        claude, action = self._claude(None, scan_cli=True)
        self.assertEqual((action["step"], claude["cli_missing"]), ("skip", True))
        self.assertIn("claude CLI is not on PATH", action["detail"])
        self.assertIn("claude CLI is not on PATH", mod._action_line(action))
        claude, action = self._claude("/usr/bin/claude", scan_cli=False)
        self.assertEqual((action["step"], claude["cli_missing"]), ("wire", False))

    def test_apply_reports_the_missing_cli_in_the_plan_own_words(self):
        harness = {"name": "claude-code", "kind": "claude-cli", "config": None, "installed": True,
                   "claude_json": str(self.home / ".claude.json")}
        with unittest.mock.patch.object(mod.shutil, "which", return_value=None):
            status = mod.wire_harness(harness, "daemon", None, 18090, {}, dry=False)
        self.assertEqual(status, f"claude-code: skipped — {mod.NO_CLAUDE_CLI}")


class DevinMcpConfigTests(unittest.TestCase):
    """Since v3000.3 Devin reads its servers from mcp_config.json, and moves
    the `mcpServers` of config.json there at startup: the wizard reads both,
    writes mcp_config.json, and removes its own entry left in config.json in
    the same apply, the rest of config.json kept."""

    URL = "https://127.0.0.1:18090/mcp"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        folder = self.home / ".config" / "devin"
        folder.mkdir(parents=True)
        self.current, self.legacy = folder / "mcp_config.json", folder / "config.json"

    def devin(self) -> dict:
        return next(h for h in mod.detect_harnesses(self.home, "linux", scan_cli=False) if h["name"] == "devin")

    def test_mcp_config_json_is_devin_s_config_on_every_os(self):
        self.assertEqual(self.devin_default("linux"), self.current)
        self.assertEqual(self.devin_default("windows"), self.home / "AppData" / "Roaming" / "devin" / "mcp_config.json")

    def devin_default(self, os_name: str) -> "Path | None":
        return mod.default_config(next(h for h in mod.HARNESSES if h["name"] == "devin"), self.home, os_name)

    def test_an_entry_left_in_config_json_is_moved_to_mcp_config_json(self):
        legacy = {"version": 1, "theme": "dark", "hooks": {"SessionStart": []},
                  "mcpServers": {"velesdb-memory": {"url": self.URL, "transport": "http", "disabledTools": ["t"]},
                                 "other": {"command": "o"}}}
        self.legacy.write_text(json.dumps(legacy, indent=2), encoding="utf-8")
        devin = self.devin()
        self.assertEqual((devin["installed"], devin["config"], devin["velesdb_memory_entry"]),
                         (True, str(self.current), "http"))
        actions = mod._harness_actions([devin], "daemon", 18090)
        self.assertEqual([a["step"] for a in actions], ["create"])
        self.assertTrue(mod._action_line(actions[0]).endswith(f" — {self.current}; its stale entry in "
                                                              f"{self.legacy} removed"), mod._action_line(actions[0]))
        status = mod.wire_harness(devin, "daemon", None, 18090, {}, dry=False)
        self.assertEqual(status, f"devin: wired http ({self.current}); its stale entry removed from {self.legacy}")
        self.assertEqual(json.loads(self.current.read_text(encoding="utf-8")),
                         {"mcpServers": {"velesdb-memory": {"url": self.URL, "transport": "http",
                                                            "disabledTools": ["t"]}}})
        del legacy["mcpServers"]["velesdb-memory"]
        self.assertEqual(json.loads(self.legacy.read_text(encoding="utf-8")), legacy)
        self.assertEqual(mod._harness_actions([self.devin()], "daemon", 18090), [])

    def test_a_wired_mcp_config_json_with_a_stale_copy_left_is_not_already_wired(self):
        self.current.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"url": self.URL, "transport": "http"}}}),
                                encoding="utf-8")
        self.legacy.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"command": "/old"}}}), encoding="utf-8")
        devin = self.devin()
        self.assertFalse(mod.is_wired_to(devin, self.URL))
        self.assertEqual(mod.wire_harness(devin, "daemon", None, 18090, {}, dry=True),
                         f"devin: would update {self.current} (http); would remove its stale entry from {self.legacy}")
        mod.wire_harness(devin, "daemon", None, 18090, {}, dry=False)
        self.assertEqual(json.loads(self.legacy.read_text(encoding="utf-8")), {"mcpServers": {}})
        self.assertTrue(mod.is_wired_to(self.devin(), self.URL))

    def test_an_unreadable_config_json_refuses_devin(self):
        self.current.write_text("{}", encoding="utf-8")
        self.legacy.write_text("{not json", encoding="utf-8")
        self.assertIn(str(self.legacy), self.devin()["config_error"])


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
