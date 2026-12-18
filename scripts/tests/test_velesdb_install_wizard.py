"""Tests for scripts/velesdb_install_wizard.py (#2759, PR-A detection + plan)."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import os
import sys
import tempfile
import types
import unittest
import unittest.mock
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent.parent / "velesdb_install_wizard.py"
# the wizard imports its sibling `wizard_release`, as it does when run as a script;
# the repository root makes the shared test helpers importable when run directly
for _root in (SCRIPT_PATH.parent, SCRIPT_PATH.parents[1]):
    if str(_root) not in sys.path:
        sys.path.insert(0, str(_root))

from scripts.tests.harness_cli_guard import HarnessCliGuard, harness_clis  # noqa: E402


def _load_script() -> types.ModuleType:
    spec = importlib.util.spec_from_file_location("velesdb_install_wizard", SCRIPT_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {SCRIPT_PATH}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


mod = _load_script()

#: Every harness CLI the wizard knows, first on PATH as a shim for the whole
#: module: a test that reaches one fails the module instead of reading and
#: writing the developer's own configuration. A test that expects a call
#: puts its own fake earlier on PATH, or patches the call.
GUARD = HarnessCliGuard()
setUpModule = GUARD.install
tearDownModule = GUARD.tear_down


class HarnessCliGuardTests(unittest.TestCase):
    """The guard sits on PATH, so it records a harness CLI however a test
    starts it: through any subprocess API, a shell, or a script's child."""

    def test_every_way_of_starting_a_harness_cli_reaches_a_shim(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        script = Path(tmp.name) / "wire.sh"
        script.write_text("#!/bin/sh\nclaude --via-script\n", encoding="utf-8")
        attempts = (
            lambda: mod.subprocess.run(["claude", "--via-run"], capture_output=True),
            lambda: mod.subprocess.run("claude --via-shell", shell=True, capture_output=True),
            lambda: mod.subprocess.Popen(["claude", "--via-popen"]).wait(),
            lambda: mod.subprocess.call(["codex", "--via-call"]),
            lambda: os.system("claude --via-os-system"),
            lambda: mod.subprocess.run(["bash", str(script)]),
            lambda: mod.subprocess.check_call(["claude", "--via-check-call"]),
        )
        guard = HarnessCliGuard(["claude", "codex"])
        guard.install()
        try:
            for attempt in attempts[:-1]:
                attempt()
            with self.assertRaises(mod.subprocess.CalledProcessError):
                attempts[-1]()
        finally:
            calls = guard.uninstall()
        self.assertEqual(calls, ["claude --via-run", "claude --via-shell", "claude --via-popen",
                                 "codex --via-call", "claude --via-os-system", "claude --via-script",
                                 "claude --via-check-call"])

    def test_the_module_guard_covers_every_harness_cli_the_wizard_knows(self):
        clis = {h["cli"] for h in mod.HARNESSES if h["cli"]}
        self.assertEqual(clis, set(harness_clis()))
        for cli in clis:
            self.assertEqual(Path(mod.shutil.which(cli)).parent, GUARD.bin_dir, cli)

    def test_a_reached_shim_fails_the_module_naming_the_command(self):
        guard = HarnessCliGuard(["claude"])
        guard.install()
        shims = str(guard.bin_dir)
        mod.subprocess.run(["claude", "mcp", "list"], capture_output=True)
        with self.assertRaisesRegex(AssertionError, "claude mcp list"):
            guard.tear_down()
        self.assertNotIn(shims, os.environ["PATH"])
        self.assertFalse(Path(shims).exists())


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
            json.dumps({"mcpServers": {"velesdb-memory": {"url": "https://127.0.0.1:18090/mcp"}}}), encoding="utf-8"
        )
        found = {h["name"]: h for h in mod.detect_harnesses(home, "linux", scan_cli=False)}
        self.assertEqual(found["windsurf"]["velesdb_memory_entry"], "http")

    def test_devin_envelope(self):
        home = self._home()
        cfg = home / ".config" / "devin"
        cfg.mkdir(parents=True)
        (cfg / "config.json").write_text(
            json.dumps({"version": 1, "mcpServers": {"velesdb-memory": {"command": "/x"}}}), encoding="utf-8"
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


#: Each JSON layout and the top-level object that holds its servers.
JSON_SECTIONS = (("mcp-json", "mcpServers"), ("devin-envelope", "mcpServers"), ("claude-cli", "mcpServers"),
                 ("zed-context-servers", "context_servers"), ("opencode-mcp", "mcp"))
NEEDS_TOMLLIB = unittest.skipIf(sys.version_info < (3, 11), "only the stdlib TOML parser sees it")


class ConfigReaderTests(unittest.TestCase):
    """A config is ABSENT of an entry, or UNREADABLE with a reason: never a
    malformed file read as `absent` and then crashed on by the writer."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)

    def reason(self, kind: str, data: bytes) -> "str | None":
        cfg = self.root / f"{kind}.cfg"
        cfg.write_bytes(data)
        try:
            mod.wizard_mcp_config.read_entry(kind, cfg)
        except mod.wizard_mcp_config.Unreadable as e:
            return str(e)
        return None

    def test_a_json_config_of_the_wrong_shape_is_unreadable_for_every_layout(self):
        for kind, section in JSON_SECTIONS:
            shapes = {b"{bad": "is not valid JSON", b"[1, 2]": "is valid JSON but not an object",
                      ('{"%s": {"velesdb-memory": {"command": "caf\xe9"}}}' % section).encode("latin-1"):
                          "is not UTF-8"}
            shapes.update({json.dumps({section: v}).encode(): f"`{section}` is not an object"
                           for v in ([], ["velesdb-memory"], "x", None, 3)})
            for data, expected in shapes.items():
                with self.subTest(kind=kind, data=data):
                    reason = self.reason(kind, data) or "absent"
                    self.assertIn(expected, reason)
                    self.assertEqual(reason.count(" is "), 1, reason)  # one reason, never one wrapped in another

    def test_a_missing_section_or_entry_is_absent_not_unreadable(self):
        for kind, section in JSON_SECTIONS:
            for data in ({}, {section: {}}, {section: {"other": {"url": "u"}}},
                         {section: {"velesdb-memory": ["not", "an", "object"]}}, {"other": {"velesdb-memory": {}}}):
                with self.subTest(kind=kind, data=data):
                    self.assertIsNone(self.reason(kind, b"\xef\xbb\xbf" + json.dumps(data).encode()))
                    self.assertIsNone(mod.wizard_mcp_config.read_entry(kind, self.root / f"{kind}.cfg").mode)
        self.assertIsNone(mod.wizard_mcp_config.read_entry("mcp-json", self.root / "missing.json").mode)

    def test_a_toml_config_that_is_not_utf8_is_unreadable(self):
        self.assertIn("is not UTF-8", self.reason("codex-toml", b'[mcp_servers.velesdb-memory]\ncommand = "caf\xe9"\n'))
        self.assertIn("is not UTF-8", self.reason("vibe-toml", b'mcp_servers = [ { name = "velesdb-memory", '
                                                               b'command = "caf\xe9" } ]\n'))
        self.assertIsNone(self.reason("codex-toml", b'[mcp_servers.other]\ncommand = "x"\n'))
        self.assertIsNone(self.reason("vibe-toml", b"mcp_servers = []\n"))

    @NEEDS_TOMLLIB
    def test_a_toml_config_of_the_wrong_shape_is_unreadable(self):
        cases = {("codex-toml", b"[mcp_servers\n"): "is not valid TOML",
                 ("codex-toml", b'mcp_servers = "x"\n'): "`mcp_servers` is not a table",
                 ("codex-toml", b'mcp_servers = { velesdb-memory = { command = "x" } }\n'):
                     "not a [mcp_servers.velesdb-memory] table",
                 ("vibe-toml", b"mcp_servers = [\n"): "is not valid TOML",
                 ("vibe-toml", b"[mcp_servers]\na = 1\n"): "`mcp_servers` is not an array"}
        for (kind, data), expected in cases.items():
            with self.subTest(kind=kind, data=data):
                self.assertIn(expected, self.reason(kind, data) or "absent")

    def _home_with_a_good_and_an_unreadable_config(self) -> Path:
        home = self.root / "home"
        (home / ".cursor").mkdir(parents=True)
        (home / ".cursor" / "mcp.json").write_text('{"mcpServers": {}}', encoding="utf-8")
        (home / ".config" / "zed").mkdir(parents=True)
        (home / ".config" / "zed" / "settings.json").write_text('{"context_servers": ["x"]}', encoding="utf-8")
        return home

    def test_detection_and_the_plan_refuse_the_harness_with_its_reason(self):
        home = self._home_with_a_good_and_an_unreadable_config()
        plan = mod.build_plan(home, home / "store", "stdio", 18090, scan_cli=False)
        zed = next(h for h in plan["harnesses"] if h["name"] == "zed")
        self.assertIn("`context_servers` is not an object", zed["config_error"])
        actions = {a.get("harness"): a for a in plan["actions"] if a.get("harness")}
        self.assertEqual(actions["zed"]["step"], "refuse")
        self.assertIn("`context_servers` is not an object", actions["zed"]["detail"])
        self.assertEqual(actions["cursor"]["step"], "wire")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            mod.print_plan(plan)
        self.assertIn("zed: velesdb-memory = refused", out.getvalue())
        self.assertIn("refuse: zed —", out.getvalue())

    def test_apply_refuses_before_any_step_when_a_planned_config_is_unreadable(self):
        home = self._home_with_a_good_and_an_unreadable_config()
        plan = mod.build_plan(home, home / "store", "daemon", 18090, scan_cli=False)
        before = {p: p.read_bytes() for p in home.rglob("*.json")}
        steps = ("ensure_binary", "run_daemon_installer", "wire_harness", "install_skills", "install_hooks")
        with contextlib.ExitStack() as stack:
            mocks = [stack.enter_context(unittest.mock.patch.object(mod, name)) for name in steps]
            mocks.append(stack.enter_context(unittest.mock.patch.object(mod.wizard_embedder, "prepare_ollama")))
            statuses = mod.apply_plan(plan, dry=False, yes=True)
        for step in mocks:
            step.assert_not_called()
        self.assertTrue(mod._statuses_failed(statuses))
        self.assertIn("zed: REFUSED", statuses[0])
        self.assertIn("`context_servers` is not an object", statuses[0])
        self.assertEqual({p: p.read_bytes() for p in home.rglob("*.json")}, before)

    def test_the_writers_refuse_what_the_reader_refuses_and_leave_the_file_untouched(self):
        bin_path = self.root / "velesdb-memory"
        bin_path.write_bytes(b"bin")
        env = mod.server_env(self.root / "store", mod.wizard_embedder.HASH)
        cases = [(kind, json.dumps({section: ["x"]}).encode()) for kind, section in JSON_SECTIONS
                 if kind != "claude-cli"]
        cases += [("mcp-json", b'{"mcpServers": {"a": {"command": "caf\xe9"}}}'),
                  ("codex-toml", b'[mcp_servers.velesdb-memory]\ncommand = "caf\xe9"\n'),
                  ("vibe-toml", b'mcp_servers = [ { name = "velesdb-memory", command = "caf\xe9" } ]\n')]
        for kind, data in cases:
            for mode in ("stdio", "daemon"):
                with self.subTest(kind=kind, data=data, mode=mode):
                    cfg = self.root / f"{kind}.cfg"
                    cfg.write_bytes(data)
                    harness = {"name": kind, "kind": kind, "config": str(cfg), "installed": True}
                    status = mod.wire_harness(harness, mode, str(bin_path), 18090, env, dry=False)
                    self.assertIn("REFUSED", status)
                    self.assertEqual(cfg.read_bytes(), data)

    def test_claude_code_is_never_rewired_from_an_unreadable_claude_json(self):
        claude_json = self.root / ".claude.json"
        claude_json.write_bytes(b'{"mcpServers": {"velesdb-memory": {"command": "caf\xe9"}}}')
        bin_path = self.root / "velesdb-memory"
        bin_path.write_bytes(b"bin")
        harness = {"name": "claude-code", "kind": "claude-cli", "config": None, "installed": True,
                   "claude_json": str(claude_json)}
        with unittest.mock.patch.object(mod, "_run_cli") as run:
            status = mod.wire_harness(harness, "stdio", str(bin_path), 18090, {}, dry=False)
        run.assert_not_called()
        self.assertIn("claude-code: REFUSED", status)
        self.assertIn("is not UTF-8", status)


#: Vibe configs naming velesdb-memory in every spelling TOML allows, each with
#: another server around it: the inline array Vibe also reads, and the
#: `[[mcp_servers]]` tables its documentation writes, with sub-tables.
VIBE_SPELLINGS = {
    "inline, no spaces": 'mcp_servers=[{name="fetch",command="uvx",args=["x"]},{name="velesdb-memory",url="{u}"}]\n',
    "inline, literal quotes": "mcp_servers = [ { name = 'velesdb-memory', url = '{u}' }, { name = 'fetch' } ]\n",
    "inline, escaped, multi-line": ('mcp_servers = [\n  # ours\n  { name = "velesdb\\u002Dmemory", url = "{u}" },\n'
                                    '  { name = "fetch", args = ["a]", "{b}"] }, # theirs\n]\n'),
    "array of tables": ('[[mcp_servers]]\nname = "fetch"\ntransport = "stdio"\ncommand = "uvx"\nargs = ["x"]\n\n'
                        '[[mcp_servers]]\nname = "velesdb-memory"\ntransport = "streamable-http"\nurl = "{u}"\n'),
    "array of tables, sub-tables": ('model = "m"\n\n[[ mcp_servers ]] # ours\nname="velesdb-memory"\nurl="{u}"\n'
                                    '[mcp_servers.auth]\ntype = "static"\n\n[[mcp_servers]]\nname = "fetch"\n'
                                    'url = "https://x"\n[mcp_servers.auth]\ntype = "oauth"\n\n[tools]\nk = 1\n'),
}


@NEEDS_TOMLLIB
class VibeTomlTests(unittest.TestCase):
    """Vibe's entry is found by its parsed name, however the file spells it,
    and rewritten in place: never a duplicate appended, never another server
    or table changed."""

    OLD_URL = "https://127.0.0.1:18090/mcp"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.cfg = self.root / ".vibe" / "config.toml"
        self.cfg.parent.mkdir(parents=True)
        self.bin = self.root / "velesdb-memory"
        self.bin.write_bytes(b"bin")

    def _wire(self, target: str, port: int = 18091) -> str:
        env = mod.server_env(self.root / "store", mod.wizard_embedder.HASH)
        harness = {"name": "vibe", "kind": "vibe-toml", "config": str(self.cfg), "installed": True}
        return mod.wire_harness(harness, "daemon" if target == "http" else "stdio", str(self.bin), port, env, dry=False)

    def _parsed(self) -> dict:
        import tomllib
        return tomllib.loads(self.cfg.read_text(encoding="utf-8"))

    @staticmethod
    def _split(table: dict) -> "tuple[list, list, dict]":
        servers = table.get("mcp_servers", [])
        ours = [s for s in servers if s.get("name") == "velesdb-memory"]
        rest = {k: v for k, v in table.items() if k != "mcp_servers"}
        return ours, [s for s in servers if s.get("name") != "velesdb-memory"], rest

    def test_the_entry_is_read_however_the_file_spells_it(self):
        for label, text in VIBE_SPELLINGS.items():
            with self.subTest(label):
                self.cfg.write_text(text.replace("{u}", self.OLD_URL), encoding="utf-8")
                entry = mod.wizard_mcp_config.read_entry("vibe-toml", self.cfg)
                self.assertEqual(entry, mod.wizard_mcp_config.Entry("http", self.OLD_URL))

    def test_a_rewire_replaces_the_entry_in_place_and_keeps_everything_else(self):
        for label, text in VIBE_SPELLINGS.items():
            for target in ("http", "stdio"):
                with self.subTest(label, target=target):
                    self.cfg.write_text(text.replace("{u}", self.OLD_URL), encoding="utf-8")
                    _, others, rest = self._split(self._parsed())
                    self.assertIn("vibe: wired", self._wire(target))
                    ours, others_after, rest_after = self._split(self._parsed())
                    self.assertEqual((others_after, rest_after), (others, rest))
                    self.assertEqual(len(ours), 1, self.cfg.read_text(encoding="utf-8"))
                    self.assertEqual(ours[0].get("url"), "https://127.0.0.1:18091/mcp" if target == "http" else None)

    def test_rewiring_twice_never_appends_a_duplicate(self):
        for label, text in VIBE_SPELLINGS.items():
            with self.subTest(label):
                self.cfg.write_text(text.replace("{u}", self.OLD_URL), encoding="utf-8")
                for target in ("stdio", "http", "http"):
                    self._wire(target)
                self.assertEqual(len(self._split(self._parsed())[0]), 1)

    def test_a_stdio_entry_names_its_transport_as_vibe_documents(self):
        self.cfg.write_text(VIBE_SPELLINGS["array of tables"].replace("{u}", self.OLD_URL), encoding="utf-8")
        self._wire("stdio")
        entry = self._split(self._parsed())[0][0]
        self.assertEqual((entry["transport"], entry["command"]), ("stdio", str(self.bin)))

    def test_a_missing_config_is_created_in_the_documented_form(self):
        self.cfg.unlink(missing_ok=True)
        self.assertIn("vibe: wired", self._wire("http"))
        self.assertTrue(self.cfg.read_text(encoding="utf-8").startswith("[[mcp_servers]]\n"))
        self.assertEqual(len(self._split(self._parsed())[0]), 1)

    def test_an_absent_entry_is_added_once_in_the_file_own_form(self):
        cases = {'model = "m"\nmcp_servers = [ { name = "fetch" } ]\n\n[tools]\nk = 1\n': "mcp_servers = [",
                 '[[mcp_servers]]\nname = "fetch"\n\n[tools]\nk = 1\n': "\n[[mcp_servers]]\nname = \"velesdb-memory\"",
                 '[tools]\nk = 1\n': "\n[[mcp_servers]]\nname = \"velesdb-memory\""}
        for text, form in cases.items():
            with self.subTest(text):
                self.cfg.write_text(text, encoding="utf-8")
                _, others, rest = self._split(self._parsed())
                self.assertIn("vibe: wired", self._wire("http"))
                ours, others_after, rest_after = self._split(self._parsed())
                self.assertEqual((len(ours), others_after, rest_after), (1, others, rest))
                self.assertIn(form, self.cfg.read_text(encoding="utf-8"))

    def test_two_entries_are_refused_not_merged(self):
        self.cfg.write_text('[[mcp_servers]]\nname = "velesdb-memory"\nurl = "a"\n\n'
                            "[[mcp_servers]]\nname = 'velesdb-memory'\ncommand = \"b\"\n", encoding="utf-8")
        with self.assertRaisesRegex(mod.wizard_mcp_config.Unreadable, "2 velesdb-memory entries"):
            mod.wizard_mcp_config.read_entry("vibe-toml", self.cfg)

    def test_an_entry_the_writer_cannot_locate_is_refused_and_left_untouched(self):
        text = '"mcp\\u005Fservers" = [ { name = "velesdb-memory", url = "a" } ]\n'
        self.cfg.write_text(text, encoding="utf-8")
        self.assertIn("vibe: REFUSED", self._wire("http"))
        self.assertEqual(self.cfg.read_text(encoding="utf-8"), text)


class NoTomlParserTests(unittest.TestCase):
    """Without the stdlib TOML parser (Python < 3.11), one rule for every TOML
    harness: an existing config makes that harness a planned skip, with the
    reason and the remedy, and the others proceed; a missing one is created
    from the renderer; nothing that was not parsed back is written over a
    config."""

    OLD, NEW = "https://127.0.0.1:18090/mcp", "https://127.0.0.1:18091/mcp"
    TOML = {"codex": ("codex-toml", ".codex/config.toml", f'[mcp_servers.velesdb-memory]\nurl = "{OLD}"\n'),
            "vibe": ("vibe-toml", ".vibe/config.toml", f'[[mcp_servers]]\nname = "velesdb-memory"\nurl = "{OLD}"\n')}

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.no_parser = unittest.mock.patch.dict(sys.modules, {"tomllib": None})

    def _configs(self) -> "dict[str, Path]":
        paths = {}
        for name, (_, rel, text) in self.TOML.items():
            paths[name] = self.home / rel
            paths[name].parent.mkdir(parents=True, exist_ok=True)
            paths[name].write_text(text, encoding="utf-8")
        paths["cursor"] = self.home / ".cursor" / "mcp.json"
        paths["cursor"].parent.mkdir(parents=True)
        paths["cursor"].write_text(json.dumps({"mcpServers": {"velesdb-memory": {"url": self.OLD}}}), encoding="utf-8")
        return paths

    def _plan(self) -> dict:
        with self.no_parser:
            return mod.build_plan(self.home, self.home / "store", "daemon", 18091, scan_cli=False)

    def _harness(self, name: str) -> dict:
        kind, rel, _ = self.TOML[name]
        return {"name": name, "kind": kind, "config": str(self.home / rel), "installed": True}

    def test_an_existing_toml_config_is_a_planned_skip_not_a_refusal(self):
        self._configs()
        plan = self._plan()
        steps = {a["harness"]: a for a in plan["actions"] if "harness" in a}
        self.assertEqual({name: a["step"] for name, a in steps.items()},
                         {"codex": "skip", "vibe": "skip", "cursor": "wire"})
        for name in ("codex", "vibe"):
            self.assertIn("needs Python 3.11+", steps[name]["detail"])
            self.assertIn("run the packaged wizard, or this one with python3 >= 3.11", steps[name]["detail"])
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            mod.print_plan(plan)
        self.assertIn("codex: velesdb-memory = not read", out.getvalue())
        self.assertIn("skip: vibe — ", out.getvalue())

    def test_apply_skips_them_and_wires_the_others(self):
        paths = self._configs()
        before = {name: paths[name].read_bytes() for name in self.TOML}
        plan = self._plan()
        with self.no_parser, \
             unittest.mock.patch.object(mod, "run_daemon_installer", return_value=(True, "/health: HTTP 200")), \
             unittest.mock.patch.object(mod, "install_skills", return_value=[]), \
             unittest.mock.patch.object(mod, "install_hooks", return_value=[]):
            statuses = mod.apply_plan(plan, dry=False)
        self.assertFalse(mod._statuses_failed(statuses), statuses)
        self.assertEqual({name: paths[name].read_bytes() for name in self.TOML}, before)
        self.assertIn(self.NEW, paths["cursor"].read_text(encoding="utf-8"))
        for name in self.TOML:
            self.assertTrue(any(s.startswith(f"{name}: skipped — ") and "Python 3.11" in s for s in statuses),
                            statuses)

    def test_a_missing_toml_config_is_created_from_the_renderer(self):
        bin_path = self.home / "velesdb-memory"
        bin_path.write_bytes(b"bin")
        env = mod.server_env(self.home / "store", mod.wizard_embedder.HASH)
        for name in self.TOML:
            for mode in ("daemon", "stdio"):
                with self.subTest(name, mode=mode):
                    cfg = Path(self._harness(name)["config"])
                    cfg.parent.mkdir(parents=True, exist_ok=True)
                    cfg.unlink(missing_ok=True)
                    with self.no_parser:
                        status = mod.wire_harness(self._harness(name), mode, str(bin_path), 18091, env, dry=False)
                    self.assertIn(f"{name}: wired", status)
                    if sys.version_info >= (3, 11):
                        import tomllib
                        servers = tomllib.loads(cfg.read_text(encoding="utf-8"))["mcp_servers"]
                        entry = servers["velesdb-memory"] if name == "codex" else servers[0]
                        self.assertEqual(entry.get("url", entry.get("command")),
                                         self.NEW if mode == "daemon" else str(bin_path))

    def test_an_existing_toml_config_is_never_written_unparsed(self):
        paths = self._configs()
        with self.no_parser, unittest.mock.patch.object(mod, "_atomic_write_text") as write:
            for name in self.TOML:
                status = mod.wire_harness(self._harness(name), "daemon", None, 18091, {}, dry=False)
                self.assertTrue(status.startswith(f"{name}: skipped — "), status)
        write.assert_not_called()
        self.assertEqual(paths["codex"].read_text(encoding="utf-8"), self.TOML["codex"][2])

    def test_one_function_parses_toml(self):
        sources = [(SCRIPT_PATH.parent / f).read_text(encoding="utf-8")
                   for f in ("velesdb_install_wizard.py", "wizard_mcp_config.py", "wizard_toml.py")]
        self.assertEqual(sum(source.count("import tomllib") for source in sources), 1)


class UnwritableConfigTests(unittest.TestCase):
    """A config the writer would refuse (a symlink, a file or directory it
    cannot write) is refused by detection and the plan, so apply refuses it
    before any step, as it does an unreadable one."""

    STEPS = ("ensure_binary", "run_daemon_installer", "wire_harness", "install_skills", "install_hooks")

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.cfg = self.home / ".cursor" / "mcp.json"
        self.cfg.parent.mkdir()
        self.real = self.home / "dotfiles" / "mcp.json"
        self.real.parent.mkdir()
        self.real.write_text('{"mcpServers": {}}', encoding="utf-8")

    def cursor(self) -> dict:
        found = {h["name"]: h for h in mod.detect_harnesses(self.home, "linux", scan_cli=False)}
        return found["cursor"]

    def test_a_symlinked_config_is_refused_before_any_step(self):
        self.cfg.symlink_to(self.real)
        self.assertIn("is a symlink", self.cursor()["config_error"])
        plan = mod.build_plan(self.home, self.home / "store", "stdio", 18090, scan_cli=False)
        self.assertEqual([a["step"] for a in plan["actions"] if a.get("harness") == "cursor"], ["refuse"])
        with contextlib.ExitStack() as stack:
            mocks = [stack.enter_context(unittest.mock.patch.object(mod, name)) for name in self.STEPS]
            mocks.append(stack.enter_context(unittest.mock.patch.object(mod.wizard_embedder, "prepare_ollama")))
            statuses = mod.apply_plan(plan, dry=False, yes=True)
        for step in mocks:
            step.assert_not_called()
        self.assertIn("cursor: REFUSED", statuses[0])
        self.assertEqual(self.real.read_text(encoding="utf-8"), '{"mcpServers": {}}')

    def test_a_config_or_directory_the_writer_cannot_write_is_refused(self):
        self.cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        for denied, reason in ((self.cfg, f"{self.cfg} is not writable"),
                               (self.cfg.parent, f"{self.cfg.parent} is not writable")):
            real_access = os.access
            probe = lambda path, mode, denied=denied: (  # noqa: E731
                False if Path(path) == denied and mode == os.W_OK else real_access(path, mode))
            with self.subTest(denied=denied), unittest.mock.patch.object(mod.os, "access", side_effect=probe):
                self.assertIn(reason, self.cursor()["config_error"])

    @unittest.skipIf(hasattr(os, "geteuid") and os.geteuid() == 0, "root writes through any file mode")
    def test_a_read_only_config_is_refused(self):
        self.cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        self.cfg.chmod(0o444)
        self.addCleanup(self.cfg.chmod, 0o644)
        self.assertIn("is not writable", self.cursor()["config_error"])

    def test_detection_and_the_writer_share_one_precondition(self):
        self.cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        with unittest.mock.patch.object(mod, "config_write_refusal", return_value="the one reason") as rule:
            self.assertEqual(self.cursor()["config_error"], "the one reason")
            self.assertEqual(mod._atomic_write_text(self.cfg, "{}", dry=True), "the one reason")
        self.assertEqual(rule.call_count, 2)

    def test_a_writable_config_is_not_refused(self):
        self.cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        self.assertIsNone(self.cursor()["config_error"])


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

    def test_the_stdio_merge_reads_the_same_file_as_detection(self):
        self.assertEqual(mod._claude_stdio_entry({})["env"], {"KEEP": "1"})
        self.assertEqual(mod._claude_stdio_entry(self._claude(self.home))["command"], "/from/config-dir")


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


class WiredToThisDaemonTests(unittest.TestCase):
    """An http entry counts as wired only when it points at this daemon's
    `https://127.0.0.1:<port>/mcp`: a port change rewires every harness."""

    OLD, NEW = "https://127.0.0.1:18090/mcp", "https://127.0.0.1:18091/mcp"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)

    def _write(self, rel: str, text: str) -> Path:
        path = self.home / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def _every_harness_on(self, url: str) -> None:
        http = {"mcpServers": {"velesdb-memory": {"type": "http", "url": url}}}
        for rel in (".cursor/mcp.json", ".codeium/windsurf/mcp_config.json", ".config/devin/config.json",
                    ".claude.json"):
            self._write(rel, json.dumps(http))
        self._write(".config/zed/settings.json", json.dumps({"context_servers": {"velesdb-memory": {"url": url}}}))
        self._write(".config/opencode/opencode.json",
                    json.dumps({"mcp": {"velesdb-memory": {"type": "remote", "url": url}}}))
        self._write(".codex/config.toml", f'[mcp_servers.velesdb-memory]\nurl = "{url}"\n')
        self._write(".vibe/config.toml", f'mcp_servers = [ {{ name = "velesdb-memory", url = "{url}" }} ]\n')

    def _plan(self, port: int) -> dict:
        claude_only = lambda cli: "/usr/bin/claude" if cli == "claude" else None  # noqa: E731
        with unittest.mock.patch.object(mod.shutil, "which", side_effect=claude_only):
            return mod.build_plan(self.home, self.home / "store", "daemon", port)

    def test_the_reader_returns_the_entry_url_for_every_layout(self):
        self._every_harness_on(self.OLD)
        plan = self._plan(18090)
        urls = {h["name"]: h["velesdb_memory_url"] for h in plan["harnesses"] if h["installed"]}
        self.assertEqual(set(urls.values()), {self.OLD}, urls)
        self.assertEqual(len(urls), 8)

    def test_a_port_change_rewires_every_harness_and_the_same_port_touches_none(self):
        self._every_harness_on(self.OLD)
        wires = [a["harness"] for a in self._plan(18091)["actions"] if a["step"] == "wire"]
        self.assertEqual(len(wires), 8, wires)
        self.assertEqual([a for a in self._plan(18090)["actions"] if a["step"] == "wire"], [])

    def test_a_rewire_shows_the_url_it_leaves_and_the_one_it_wires(self):
        self._every_harness_on(self.OLD)
        self._write(".cursor/mcp.json", json.dumps({"mcpServers": {"velesdb-memory": {"command": "/bin/vm"}}}))
        plan = self._plan(18091)
        wires = {a["harness"]: a for a in plan["actions"] if a["step"] == "wire"}
        self.assertEqual((wires["zed"]["from_url"], wires["zed"]["to_url"]), (self.OLD, self.NEW))
        self.assertEqual(mod._action_line(wires["zed"]), f"wire: zed http ({self.OLD})->http ({self.NEW})")
        self.assertEqual(mod._action_line(wires["cursor"]), f"wire: cursor stdio->http ({self.NEW})")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            mod.print_plan(plan)
        self.assertIn(f"codex http ({self.OLD})->http ({self.NEW})", out.getvalue())

    def test_an_sse_entry_is_judged_by_its_url(self):
        cfg = self._write(".cursor/mcp.json", "{}")
        for url, rewired in ((self.NEW.replace("/mcp", "/sse"), True), (self.NEW, False)):
            cfg.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"type": "sse", "url": url}}}), encoding="utf-8")
            wires = [a for a in self._plan(18091)["actions"] if a.get("harness") == "cursor"]
            self.assertEqual(bool(wires), rewired, url)

    def test_apply_rewires_the_entry_on_another_port_and_leaves_this_one(self):
        old = self._write(".cursor/mcp.json", json.dumps({"mcpServers": {"velesdb-memory": {"url": self.OLD}}}))
        same = self._write(".codeium/windsurf/mcp_config.json",
                           json.dumps({"mcpServers": {"velesdb-memory": {"url": self.NEW}}}))
        before = same.read_bytes()
        plan = mod.build_plan(self.home, self.home / "store", "daemon", 18091, scan_cli=False)
        with unittest.mock.patch.object(mod, "run_daemon_installer", return_value=(True, "/health: HTTP 200")), \
             unittest.mock.patch.object(mod, "install_skills", return_value=[]), \
             unittest.mock.patch.object(mod, "install_hooks", return_value=[]):
            statuses = mod.apply_plan(plan, dry=False)
        self.assertFalse(mod._statuses_failed(statuses), statuses)
        self.assertEqual(json.loads(old.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]["url"], self.NEW)
        self.assertEqual(same.read_bytes(), before)
        self.assertIn(f"windsurf: already wired to {self.NEW} — untouched", statuses)


class LockTests(unittest.TestCase):
    def test_free_lock(self):
        with tempfile.TemporaryDirectory() as d:
            store = Path(d)
            store.mkdir(exist_ok=True)
            lock = mod.detect_lock(store)
            self.assertFalse(lock["locked"])

    def test_held_lock_detected(self):
        import fcntl
        with tempfile.TemporaryDirectory() as d:
            store = Path(d)
            lock_path = store / mod.LOCK_FILENAME
            fd = os.open(lock_path, os.O_RDWR | os.O_CREAT)
            fcntl.flock(fd, fcntl.LOCK_EX)  # hold it in this process
            try:
                lock = mod.detect_lock(store)
                self.assertTrue(lock["locked"])
            finally:
                fcntl.flock(fd, fcntl.LOCK_UN)
                os.close(fd)
            self.assertFalse(mod.detect_lock(store)["locked"])


class PlanTests(unittest.TestCase):
    def _home(self) -> Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return Path(tmp.name)

    def test_single_harness_stdio(self):
        home = self._home()
        (home / ".cursor").mkdir()
        (home / ".cursor" / "mcp.json").write_text(json.dumps({"mcpServers": {}}), encoding="utf-8")
        plan = mod.build_plan(home, home / "store", None, 18090, scan_cli=False)
        self.assertEqual(plan["proposed_mode"], "stdio")

    def test_many_harnesses_daemon(self):
        home = self._home()
        (home / ".cursor").mkdir()
        (home / ".cursor" / "mcp.json").write_text(json.dumps({"mcpServers": {}}), encoding="utf-8")
        w = home / ".codeium" / "windsurf"
        w.mkdir(parents=True)
        (w / "mcp_config.json").write_text(json.dumps({"mcpServers": {}}), encoding="utf-8")
        plan = mod.build_plan(home, home / "store", None, 18090, scan_cli=False)
        self.assertEqual(plan["proposed_mode"], "daemon")
        wires = [a for a in plan["actions"] if a["step"] == "wire"]
        self.assertEqual(len(wires), 2)
        self.assertTrue(all(a["to"] == "http" for a in wires))

    def test_locked_store_with_stdio_harness_proposes_daemon(self):
        import fcntl
        home = self._home()
        (home / ".cursor").mkdir()
        (home / ".cursor" / "mcp.json").write_text(
            json.dumps({"mcpServers": {"velesdb-memory": {"command": "/x/velesdb-memory"}}}), encoding="utf-8"
        )
        store = home / "store"
        store.mkdir()
        fd = os.open(store / mod.LOCK_FILENAME, os.O_RDWR | os.O_CREAT)
        fcntl.flock(fd, fcntl.LOCK_EX)
        try:
            plan = mod.build_plan(home, store, None, 18090, scan_cli=False)
            self.assertEqual(plan["proposed_mode"], "daemon")
            self.assertTrue(plan["lock"]["locked"])
        finally:
            fcntl.flock(fd, fcntl.LOCK_UN)
            os.close(fd)

    def test_forced_mode(self):
        home = self._home()
        plan = mod.build_plan(home, home / "store", "daemon", 18090, scan_cli=False)
        self.assertEqual(plan["proposed_mode"], "daemon")

    def test_main_json_dry_run(self):
        with tempfile.TemporaryDirectory() as d:
            home = Path(d)
            rc = mod.main(["--home", d, "--store", str(home / "s"), "--dry-run", "--json", "--no-cli-scan"])
            self.assertEqual(rc, 0)



class FreshMachineTests(unittest.TestCase):
    """A machine with no checkout, no velesdb-memory and no Rust toolchain —
    what a packaged wizard or a one-line install meets."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.cfg = self.home / ".cursor" / "mcp.json"
        self.cfg.parent.mkdir(parents=True)
        self.cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        self.plan = {
            "platform": {"os": "linux", "arch": "x86_64"}, "store": str(self.home / "s"), "port": 18090,
            "proposed_mode": "stdio", "actions": [],
            "harnesses": [{"name": "cursor", "kind": "mcp-json", "config": str(self.cfg),
                           "velesdb_memory_entry": None, "installed": True}],
        }
        self.fake_bin = self.home / ".local" / "bin" / "velesdb-memory"

    def _release_installs(self, *args, **kwargs):
        self.fake_bin.parent.mkdir(parents=True, exist_ok=True)
        self.fake_bin.write_bytes(b"bin")
        return mod.wizard_release.Installed(path=self.fake_bin, tag="velesdb-memory-v0.18.0")

    def test_stdio_apply_installs_the_release_binary_then_wires(self):
        with unittest.mock.patch.object(mod, "find_binary", return_value=None), \
             unittest.mock.patch.object(mod.wizard_release, "download_binary", side_effect=self._release_installs):
            statuses = mod.apply_plan(self.plan, dry=False)
        self.assertFalse(mod._statuses_failed(statuses), statuses)
        self.assertIn("velesdb-memory-v0.18.0", statuses[0])
        entry = json.loads(self.cfg.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]
        self.assertEqual(entry["command"], str(self.fake_bin))

    def test_release_failure_without_cargo_fails_and_touches_nothing(self):
        boom = mod.wizard_release.ReleaseError("offline")
        with unittest.mock.patch.object(mod, "find_binary", return_value=None), \
             unittest.mock.patch.object(mod.wizard_release, "download_binary", side_effect=boom), \
             unittest.mock.patch.object(mod.shutil, "which", return_value=None):
            statuses = mod.apply_plan(self.plan, dry=False)
        self.assertTrue(mod._statuses_failed(statuses))
        self.assertIn("offline", statuses[0])
        self.assertEqual(json.loads(self.cfg.read_text(encoding="utf-8")), {"mcpServers": {}})

    def test_release_failure_falls_back_to_cargo_install_of_the_published_crate(self):
        boom = mod.wizard_release.ReleaseError("no asset for this platform")
        done = unittest.mock.Mock(returncode=0, stderr="")
        with unittest.mock.patch.object(mod, "find_binary", side_effect=[None, self.fake_bin]), \
             unittest.mock.patch.object(mod.wizard_release, "download_binary", side_effect=boom), \
             unittest.mock.patch.object(mod.shutil, "which", return_value="/usr/bin/cargo"), \
             unittest.mock.patch.object(mod.subprocess, "run", return_value=done) as run:
            path, status = mod.ensure_binary(self.plan["platform"], dry=False)
        self.assertEqual(path, str(self.fake_bin))
        self.assertEqual(run.call_args.args[0], ["cargo", "install", "velesdb-memory", "--locked"])

    def test_daemon_mode_outside_a_checkout_installs_from_the_release(self):
        with unittest.mock.patch.object(mod, "is_source_checkout", return_value=False), \
             unittest.mock.patch.object(mod.subprocess, "run", return_value=unittest.mock.Mock(returncode=0)) as run, \
             unittest.mock.patch.object(mod, "probe_health", return_value=(True, "HTTP 200")):
            ok, _ = mod.run_daemon_installer({"os": "linux", "arch": "x86_64"}, 18090, self.home / "s", yes=True)
        self.assertTrue(ok)
        self.assertIn("--from-release", run.call_args.args[0])
        self.assertIsNone(run.call_args.kwargs["cwd"])

    def test_daemon_mode_in_a_checkout_builds_from_it(self):
        with unittest.mock.patch.object(mod, "is_source_checkout", return_value=True), \
             unittest.mock.patch.object(mod.subprocess, "run", return_value=unittest.mock.Mock(returncode=0)) as run, \
             unittest.mock.patch.object(mod, "probe_health", return_value=(True, "HTTP 200")):
            mod.run_daemon_installer({"os": "linux", "arch": "x86_64"}, 18090, self.home / "s", yes=False)
        self.assertNotIn("--from-release", run.call_args.args[0])
        self.assertEqual(run.call_args.kwargs["cwd"], str(mod.REPO_ROOT))

    def test_windows_daemon_outside_a_checkout_passes_from_release(self):
        cmd = mod.daemon_installer_cmd({"os": "windows", "arch": "x86_64"}, 18090, self.home / "s",
                                       yes=True, from_release=True)
        if cmd is not None:  # None only where no PowerShell is installed
            self.assertEqual(cmd[-2:], ["-Yes", "-FromRelease"])

    def test_successful_daemon_apply_reports_no_failure(self):
        plan = {**self.plan, "proposed_mode": "daemon"}
        with unittest.mock.patch.object(mod, "run_daemon_installer", return_value=(True, "/health: HTTP 200")):
            statuses = mod.apply_plan(plan, dry=False)
        self.assertFalse(mod._statuses_failed(statuses), statuses)


def _make_store(root: Path, dim: int, model: "str | None", points: int = 3) -> Path:
    """A store laid out as velesdb-memory writes it."""
    for name in ("_semantic_memory", "_episodic_memory", "_procedural_memory"):
        (root / name).mkdir(parents=True)
        (root / name / "config.json").write_text(json.dumps({"name": name, "dimension": dim, "point_count": points}))
    if model is not None:
        (root / "embedding-provenance.json").write_text(json.dumps({"model": model, "dimension": dim}))
    return root


class EmbedderStepTests(unittest.TestCase):
    """Given a store, the wizard keeps (or migrates to) the model that can read it."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.cfg = self.home / ".cursor" / "mcp.json"
        self.cfg.parent.mkdir(parents=True)
        self.cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        self.bin = self.home / "bin" / "velesdb-memory"
        self.bin.parent.mkdir()
        self.bin.write_bytes(b"bin")

    def plan(self, store: Path, embedder=(None, None)) -> dict:
        plan = mod.build_plan(self.home, store, "stdio", 18090, scan_cli=False, embedder=embedder)
        plan["harnesses"] = [{"name": "cursor", "kind": "mcp-json", "config": str(self.cfg),
                              "velesdb_memory_entry": "stdio", "installed": True}]
        return plan

    def entry(self) -> dict:
        return json.loads(self.cfg.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]

    def ollama(self, dims: dict):
        ops = mod.wizard_embedder.Ops
        return unittest.mock.patch.multiple(
            ops, tags=lambda _self: [f"{m}:latest" for m in dims],
            embed_dimension=lambda _self, model: dims.get(model))

    def test_the_plan_keeps_the_model_the_store_records(self):
        plan = self.plan(_make_store(self.home / "s", 1024, "bge-m3"))
        self.assertEqual((plan["embedder"]["backend"], plan["embedder"]["model"]), ("ollama", "bge-m3"))
        self.assertEqual(plan["embedder"]["verdict"], "match")

    def test_forcing_another_model_plans_a_migration(self):
        plan = self.plan(_make_store(self.home / "s", 384, "hash"), embedder=("ollama", "bge-m3"))
        self.assertEqual(plan["embedder"]["verdict"], "migrate")
        self.assertIn("migrate", [a["step"] for a in plan["actions"]])

    def test_a_stdio_entry_already_wired_is_rewritten_with_the_store_s_model(self):
        plan = self.plan(_make_store(self.home / "s", 1024, "bge-m3"))
        with self.ollama({"bge-m3": 1024}), unittest.mock.patch.object(mod, "find_binary", return_value=self.bin):
            statuses = mod.apply_plan(plan, dry=False)
        self.assertFalse(mod._statuses_failed(statuses), statuses)
        self.assertEqual(self.entry()["env"], {"VELESDB_MEMORY_PATH": str(self.home / "s"),
                                               "VELESDB_MEMORY_EMBEDDER": "ollama",
                                               "VELESDB_MEMORY_EMBEDDER_MODEL": "bge-m3"})

    def test_apply_without_yes_never_migrates_and_touches_no_config(self):
        plan = self.plan(_make_store(self.home / "s", 384, "hash"), embedder=("ollama", "bge-m3"))
        with self.ollama({"bge-m3": 1024}), unittest.mock.patch.object(mod, "find_binary", return_value=self.bin), \
             unittest.mock.patch.object(mod.wizard_embedder.Ops, "run") as run:
            statuses = mod.apply_plan(plan, dry=False)
        self.assertTrue(mod._statuses_failed(statuses))
        run.assert_not_called()
        self.assertEqual(json.loads(self.cfg.read_text(encoding="utf-8")), {"mcpServers": {}})

    def test_yes_migrates_with_the_target_embedder_then_wires(self):
        plan = self.plan(_make_store(self.home / "s", 384, "hash"), embedder=("ollama", "bge-m3"))
        with self.ollama({"bge-m3": 1024}), unittest.mock.patch.object(mod, "find_binary", return_value=self.bin), \
             unittest.mock.patch.object(mod.wizard_embedder.Ops, "run", return_value=0) as run:
            statuses = mod.apply_plan(plan, dry=False, yes=True)
        self.assertFalse(mod._statuses_failed(statuses), statuses)
        cmd, env = run.call_args.args
        self.assertEqual(cmd[1], "migrate-embeddings")
        self.assertEqual(env["VELESDB_MEMORY_EMBEDDER_MODEL"], "bge-m3")
        self.assertEqual(self.entry()["env"]["VELESDB_MEMORY_EMBEDDER_MODEL"], "bge-m3")

    def test_the_daemon_installer_is_told_the_embedder(self):
        cmd = mod.daemon_installer_cmd({"os": "linux", "arch": "x86_64"}, 18090, self.home / "s", yes=False,
                                       from_release=True, embedder=mod.wizard_embedder.Embedder("ollama", "bge-m3", 1024))
        self.assertIn("--embedder=ollama", cmd)
        self.assertIn("--ollama-model=bge-m3", cmd)

    def test_embedder_model_with_hash_is_a_usage_error(self):
        with self.assertRaises(SystemExit):
            mod.main(["--embedder", "hash", "--embedder-model", "bge-m3", "--dry-run", "--home", str(self.home),
                      "--store", str(self.home / "s"), "--no-cli-scan"])

    def test_an_ollama_url_that_is_not_http_is_a_usage_error(self):
        with self.assertRaises(SystemExit) as cm:
            mod.main(["--ollama-url", "file:///etc/passwd", "--dry-run", "--home", str(self.home),
                      "--store", str(self.home / "s"), "--no-cli-scan"])
        self.assertEqual(cm.exception.code, 2)


class StdioRewireKeepsUserSettingsTests(unittest.TestCase):
    """Rewiring a stdio entry for a new embedder keeps what the user set."""

    USER_ENV = {"VELESDB_MEMORY_EXTRACTOR": "ollama", "VELESDB_MEMORY_EXTRACTOR_MODEL": "qwen3",
                "VELESDB_MEMORY_OLLAMA_MODEL": "all-minilm", "VELESDB_MEMORY_PATH": "/old/store"}

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.bin = self.home / "bin" / "velesdb-memory"
        self.bin.parent.mkdir()
        self.bin.write_bytes(b"bin")
        self.env = mod.server_env(self.home / "store", mod.wizard_embedder.Embedder("ollama", "bge-m3", 1024))

    def expected_env(self) -> dict:
        return {"VELESDB_MEMORY_EXTRACTOR": "ollama", "VELESDB_MEMORY_EXTRACTOR_MODEL": "qwen3", **self.env}

    def wire(self, kind: str, config: Path, **extra) -> str:
        harness = {"name": kind, "kind": kind, "config": str(config), "velesdb_memory_entry": "stdio",
                   "installed": True, **extra}
        return mod.wire_harness(harness, "stdio", str(self.bin), 18090, self.env, dry=False)

    def test_json_entry_keeps_the_extractor_and_args_and_drops_the_legacy_model_alias(self):
        cfg = self.home / "mcp.json"
        cfg.write_text(json.dumps({"mcpServers": {"velesdb-memory": {
            "command": "/old/velesdb-memory", "args": ["--quiet"], "env": self.USER_ENV}}}), encoding="utf-8")
        self.wire("mcp-json", cfg)
        entry = json.loads(cfg.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]
        self.assertEqual(entry["env"], self.expected_env())
        self.assertEqual(entry["args"], ["--quiet"])
        self.assertEqual(entry["command"], str(self.bin))

    def test_an_http_entry_switched_to_stdio_carries_nothing_over(self):
        cfg = self.home / "mcp.json"
        cfg.write_text(json.dumps({"mcpServers": {"velesdb-memory": {
            "url": "https://127.0.0.1:18090/mcp", "type": "http"}}}), encoding="utf-8")
        self.wire("mcp-json", cfg)
        entry = json.loads(cfg.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]
        self.assertEqual(entry, {"command": str(self.bin), "env": self.env})

    def test_zed_and_opencode_entries_keep_the_users_variables(self):
        zed = self.home / "zed.json"
        zed.write_text(json.dumps({"context_servers": {"velesdb-memory": {"command": {
            "path": "/old", "args": [], "env": self.USER_ENV}}}}), encoding="utf-8")
        self.wire("zed-context-servers", zed)
        self.assertEqual(json.loads(zed.read_text())["context_servers"]["velesdb-memory"]["command"]["env"],
                         self.expected_env())
        oc = self.home / "opencode.json"
        oc.write_text(json.dumps({"mcp": {"velesdb-memory": {"type": "local", "command": ["/old", "--quiet"],
                                                               "environment": self.USER_ENV}}}), encoding="utf-8")
        self.wire("opencode-mcp", oc)
        entry = json.loads(oc.read_text())["mcp"]["velesdb-memory"]
        self.assertEqual(entry["environment"], self.expected_env())
        self.assertEqual(entry["command"], [str(self.bin), "--quiet"])

    @unittest.skipIf(sys.version_info < (3, 11), "tomllib reads the existing entry")
    def test_codex_toml_keeps_the_users_variables(self):
        import tomllib
        cfg = self.home / "config.toml"
        cfg.write_text('[mcp_servers.velesdb-memory]\ncommand = "/old"\nargs = ["--quiet"]\n'
                       'env = { VELESDB_MEMORY_EXTRACTOR = "ollama", VELESDB_MEMORY_EXTRACTOR_MODEL = "qwen3", '
                       'VELESDB_MEMORY_OLLAMA_MODEL = "all-minilm" }\n', encoding="utf-8")
        self.wire("codex-toml", cfg)
        entry = tomllib.loads(cfg.read_text(encoding="utf-8"))["mcp_servers"]["velesdb-memory"]
        self.assertEqual(entry["env"], self.expected_env())
        self.assertEqual(entry["args"], ["--quiet"])

    def test_claude_code_is_re_added_with_the_variables_of_its_user_scope_entry(self):
        claude_json = self.home / ".claude.json"
        claude_json.write_text(json.dumps({"mcpServers": {"velesdb-memory": {
            "type": "stdio", "command": "/old", "args": [], "env": self.USER_ENV}}}), encoding="utf-8")
        ok = unittest.mock.Mock(returncode=0, stderr="")
        with unittest.mock.patch.object(mod.shutil, "which", return_value="/usr/bin/claude"), \
             unittest.mock.patch.object(mod, "_run_cli", return_value=ok) as run:
            self.wire("claude-cli", self.home / "unused", claude_json=str(claude_json))
        add = run.call_args_list[-1].args[0]
        pairs = dict(add[i + 1].split("=", 1) for i, a in enumerate(add) if a == "--env")
        self.assertEqual(pairs, self.expected_env())
        self.assertEqual(add[-2:], ["--", str(self.bin)])


class PackagedBuildTests(unittest.TestCase):
    """What a PyInstaller build reads must exist at its repo-relative path."""

    def test_bundled_resources_exist_in_the_checkout(self):
        for rel in mod.BUNDLED_RESOURCES:
            self.assertTrue((mod.REPO_ROOT / rel).is_file(), rel)

    def test_runtime_resources_resolve_under_resource_root(self):
        self.assertEqual(mod.daemon_installer_script("linux"), mod.RESOURCE_ROOT / "scripts" / "install-memory-daemon.sh")
        for os_name in ("linux", "windows"):
            rel = mod.daemon_installer_script(os_name).relative_to(mod.RESOURCE_ROOT).as_posix()
            self.assertIn(rel, mod.BUNDLED_RESOURCES)

    def test_skills_install_in_process_never_via_sys_executable(self):
        with tempfile.TemporaryDirectory() as d:
            plan = {"harnesses": [{"name": "claude-code", "installed": True}]}
            with unittest.mock.patch.dict(os.environ, {"CLAUDE_SKILLS_DIR": d}), \
                 unittest.mock.patch.object(mod.subprocess, "run") as run:
                statuses = mod.install_skills(plan)
            run.assert_not_called()
            self.assertEqual(statuses, ["skills claude: ok"])
            self.assertTrue((Path(d) / "velesdb-memory" / "SKILL.md").is_file())

    def test_bundled_trees_exist_in_the_checkout(self):
        for rel in mod.BUNDLED_TREES:
            self.assertTrue((mod.REPO_ROOT / rel).is_dir(), rel)

    def test_hooks_are_skipped_with_a_hint_when_jq_is_missing(self):
        plan = {"platform": {"os": "macos"}, "harnesses": [{"name": "claude-code", "installed": True}]}
        real_which = mod.shutil.which
        with unittest.mock.patch.object(mod.shutil, "which", side_effect=lambda t: None if t == "jq" else real_which(t)):
            statuses = mod.install_hooks(plan)
        self.assertEqual(len(statuses), 1)
        self.assertIn("SKIPPED", statuses[0])
        self.assertIn("brew install jq", statuses[0])

    def test_hooks_install_in_process_with_their_settings_entries(self):
        if mod.shutil.which("bash") is None or mod.shutil.which("jq") is None:
            self.skipTest("bash or jq is not installed")
        with tempfile.TemporaryDirectory() as home:
            plan = {"platform": {"os": "linux"}, "harnesses": [{"name": "claude-code", "installed": True}]}
            with unittest.mock.patch.dict(os.environ, {"HOME": home, "USERPROFILE": home}), \
                 unittest.mock.patch.object(mod.subprocess, "run") as run:
                statuses = mod.install_hooks(plan)
            run.assert_not_called()
            self.assertEqual(statuses, ["hooks claude: ok"])
            hooks = Path(home) / ".claude" / "hooks" / "velesdb-memory"
            self.assertTrue((hooks / "post-tool-use.sh").is_file())
            settings = json.loads((Path(home) / ".claude" / "settings.json").read_text(encoding="utf-8"))
            self.assertIn("PostToolUse", settings["hooks"])
            self.assertIn("PreCompact", settings["hooks"])

    def test_a_malformed_hook_registry_is_a_status_not_a_crash(self):
        if mod.shutil.which("bash") is None or mod.shutil.which("jq") is None:
            self.skipTest("bash or jq is not installed")
        with tempfile.TemporaryDirectory() as home:
            (Path(home) / ".claude").mkdir()
            (Path(home) / ".claude" / "settings.json").write_text("{not json", encoding="utf-8")
            plan = {"platform": {"os": "linux"}, "harnesses": [{"name": "claude-code", "installed": True}]}
            with unittest.mock.patch.dict(os.environ, {"HOME": home, "USERPROFILE": home}):
                statuses = mod.install_hooks(plan)
        self.assertEqual(len(statuses), 1)
        self.assertTrue(statuses[0].startswith("hooks claude: FAILED"), statuses)

    def test_devin_hooks_go_to_the_registry_the_plan_wired(self):
        if mod.shutil.which("bash") is None or mod.shutil.which("jq") is None:
            self.skipTest("bash or jq is not installed")
        with tempfile.TemporaryDirectory() as home:
            appdata_devin = Path(home) / "AppData" / "Roaming" / "devin"
            appdata_devin.mkdir(parents=True)
            config = appdata_devin / "config.json"
            config.write_text("{}", encoding="utf-8")
            plan = {"platform": {"os": "windows"},
                    "harnesses": [{"name": "devin", "installed": True, "config": str(config)}]}
            env = {"HOME": home, "USERPROFILE": home}
            with unittest.mock.patch.dict(os.environ, env):
                os.environ.pop("DEVIN_CONFIG_HOME", None)
                statuses = mod.install_hooks(plan)
                self.assertNotIn("DEVIN_CONFIG_HOME", os.environ)
            self.assertEqual(statuses, ["hooks devin: ok"])
            self.assertIn("hooks", json.loads(config.read_text(encoding="utf-8")))
            self.assertFalse((Path(home) / ".config" / "devin").exists())

    def test_version_comes_from_the_build_not_a_constant(self):
        self.assertEqual(mod.__version__, mod.BUILD_VERSION or "source")


class ApplyTests(unittest.TestCase):
    def _home(self) -> Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return Path(tmp.name)

    def test_write_json_atomic_writes_and_backs_up(self):
        home = self._home()
        cfg = home / "mcp.json"
        cfg.write_text(json.dumps({"mcpServers": {"other": {"command": "/x"}}}), encoding="utf-8")
        ok = mod.write_json_atomic(cfg, lambda d: {**d, "mcpServers": {**d["mcpServers"], "velesdb-memory": {"url": "https://127.0.0.1:18090/mcp"}}}, dry=False)
        self.assertTrue(ok)
        data = json.loads(cfg.read_text(encoding="utf-8"))
        self.assertEqual(data["mcpServers"]["velesdb-memory"]["url"], "https://127.0.0.1:18090/mcp")
        self.assertIn("other", data["mcpServers"])  # foreign entries preserved
        self.assertTrue(list(home.glob("mcp.json.bak.*")))  # backup kept

    def test_write_json_atomic_refuses_malformed(self):
        home = self._home()
        cfg = home / "mcp.json"
        cfg.write_text("{broken", encoding="utf-8")
        ok = mod.write_json_atomic(cfg, lambda d: d, dry=False)
        self.assertFalse(ok)
        self.assertEqual(cfg.read_text(encoding="utf-8"), "{broken")  # untouched

    def test_write_json_atomic_dry_run_changes_nothing(self):
        home = self._home()
        cfg = home / "mcp.json"
        cfg.write_text("{}", encoding="utf-8")
        ok = mod.write_json_atomic(cfg, lambda d: {"x": 1}, dry=True)
        self.assertTrue(ok)
        self.assertEqual(cfg.read_text(encoding="utf-8"), "{}")

    def test_wire_mcp_json_stdio_to_http(self):
        home = self._home()
        cfg = home / ".cursor" / "mcp.json"
        cfg.parent.mkdir(parents=True)
        cfg.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"command": "/old/bin"}}}), encoding="utf-8")
        harness = {"name": "cursor", "kind": "mcp-json", "config": str(cfg), "velesdb_memory_entry": "stdio", "installed": True}
        status = mod.wire_harness(harness, "daemon", "/bin/velesdb-memory", 18090, mod.server_env(home / "store", mod.wizard_embedder.HASH), dry=False)
        self.assertIn("wired http", status)
        entry = json.loads(cfg.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]
        self.assertEqual(entry["url"], "https://127.0.0.1:18090/mcp")

    def test_wire_codex_toml_http(self):
        home = self._home()
        cfg = home / ".codex" / "config.toml"
        cfg.parent.mkdir(parents=True)
        cfg.write_text('[mcp_servers.other]\ncommand = "/x"\n', encoding="utf-8")
        status = mod.wire_codex_toml(cfg, "http", "/bin/velesdb-memory", 18090, mod.server_env(home / "store", mod.wizard_embedder.HASH), dry=False)
        self.assertIn("wired http", status)
        text = cfg.read_text(encoding="utf-8")
        self.assertIn('[mcp_servers.velesdb-memory]', text)
        self.assertIn('url = "https://127.0.0.1:18090/mcp"', text)
        self.assertIn("[mcp_servers.other]", text)  # foreign table preserved

    def test_apply_plan_dry_run_touches_nothing(self):
        home = self._home()
        (home / ".cursor").mkdir()
        cfg = home / ".cursor" / "mcp.json"
        cfg.write_text(json.dumps({"mcpServers": {}}), encoding="utf-8")
        plan = mod.build_plan(home, home / "store", "daemon", 18090, scan_cli=False)
        plan["port"] = 18090
        before = cfg.read_text(encoding="utf-8")
        statuses = mod.apply_plan(plan, dry=True)
        self.assertEqual(cfg.read_text(encoding="utf-8"), before)
        self.assertTrue(any("cursor" in s for s in statuses))


class LockSwitchTests(unittest.TestCase):
    def _home(self) -> Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return Path(tmp.name)

    def test_holder_is_memory_detection(self):
        self.assertTrue(mod.lock_holder_is_memory({"holder_cmd": "/Users/x/.cargo/bin/velesdb-memory"}))
        self.assertFalse(mod.lock_holder_is_memory({"holder_cmd": "velesdb-memory-daemon"}))
        self.assertFalse(mod.lock_holder_is_memory({"holder_cmd": "/usr/bin/velesdb-server"}))
        self.assertFalse(mod.lock_holder_is_memory({"holder_cmd": None}))

    def test_lock_switch_action_in_plan(self):
        home = self._home()
        (home / ".cursor").mkdir()
        (home / ".cursor" / "mcp.json").write_text(
            json.dumps({"mcpServers": {"velesdb-memory": {"command": "/x/velesdb-memory"}}}), encoding="utf-8"
        )
        store = home / "store"
        store.mkdir()
        import fcntl
        fd = os.open(store / mod.LOCK_FILENAME, os.O_RDWR | os.O_CREAT)
        fcntl.flock(fd, fcntl.LOCK_EX)
        try:
            plan = mod.build_plan(home, store, None, 18090, scan_cli=False)
            plan["lock"]["holder_cmd"] = "/x/.cargo/bin/velesdb-memory"  # simulate ps result
            # rebuild with the simulated holder
            lock = plan["lock"]
            lock["holder_cmd"] = "/x/.cargo/bin/velesdb-memory"
            self.assertTrue(mod.lock_holder_is_memory(lock))
            self.assertEqual(plan["proposed_mode"], "daemon")
        finally:
            fcntl.flock(fd, fcntl.LOCK_UN)
            os.close(fd)

    def test_stdio_entry_replaced_not_duplicated(self):
        home = self._home()
        cfg = home / ".cursor" / "mcp.json"
        cfg.parent.mkdir(parents=True)
        cfg.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"command": "/old"}}}), encoding="utf-8")
        harness = {"name": "cursor", "kind": "mcp-json", "config": str(cfg), "velesdb_memory_entry": "stdio", "installed": True}
        mod.wire_harness(harness, "daemon", "/bin/velesdb-memory", 18090, mod.server_env(home / "store", mod.wizard_embedder.HASH), dry=False)
        servers = json.loads(cfg.read_text(encoding="utf-8"))["mcpServers"]
        self.assertEqual(list(servers).count("velesdb-memory"), 1)
        self.assertNotIn("command", servers["velesdb-memory"])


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
        with unittest.mock.patch.dict(os.environ, {"APPDATA": str(home / "AppData" / "Roaming")}):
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
        environment = {"APPDATA": str(root / "app%data$HOME"), "HOME": "/elsewhere", "X": "/injected"}
        for name in ("a%b", "x$HOME", "y$X", "z${X}", "w%X%"):
            home = root / name
            with self.subTest(home=name), unittest.mock.patch.dict(os.environ, environment):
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
            ".config/devin/config.json",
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


class InteractiveUiTests(unittest.TestCase):
    """Stdlib-only interactive menu: same behavior on Windows/macOS/Linux,
    ASCII fallback on legacy consoles, EOF/Ctrl-C = safe dry-run exit."""

    def _plan(self) -> dict:
        return {
            "platform": {"os": "linux", "arch": "x86_64", "system": "linux"},
            "store": "/tmp/store",
            "port": 18090,
            "proposed_mode": "daemon",
            "lock": {"lock_path": "/tmp/store/velesdb.lock", "locked": False, "holder_pid": None, "holder_cmd": None},
            "harnesses": [{"name": "cursor", "kind": "mcp-json", "skills": None, "installed": True, "config": "/tmp/c/mcp.json", "velesdb_memory_entry": "stdio"}],
            "actions": [{"step": "wire", "harness": "cursor", "from": "stdio", "to": "http"}],
        }

    def _menu(self, answers):
        it = iter(answers)
        with unittest.mock.patch("builtins.input", side_effect=lambda *a: next(it)):
            return mod.interactive_menu(self._plan(), types.SimpleNamespace(port=18090, yes=True))

    def test_quit_on_choice_3_and_empty(self):
        self.assertEqual(self._menu(["3"]), 0)
        self.assertEqual(self._menu([""]), 0)

    def test_eof_and_ctrl_c_quit_safely(self):
        with unittest.mock.patch("builtins.input", side_effect=EOFError):
            self.assertEqual(mod.interactive_menu(self._plan(), types.SimpleNamespace(port=18090, yes=True)), 0)
        with unittest.mock.patch("builtins.input", side_effect=KeyboardInterrupt):
            self.assertEqual(mod.interactive_menu(self._plan(), types.SimpleNamespace(port=18090, yes=True)), 0)

    def test_apply_choice_calls_apply_plan(self):
        with unittest.mock.patch.object(mod, "apply_plan", return_value=["ok"]) as ap:
            self.assertEqual(self._menu(["1"]), 0)
            ap.assert_called_once()
            self.assertFalse(ap.call_args.kwargs.get("dry", True))

    def test_embeddings_choice_rebuilds_the_plan_then_applies_it_with_consent_prompts(self):
        args = types.SimpleNamespace(port=18090, yes=False, home="/tmp/h", mode=None, no_cli_scan=True)
        rebuilt = {**self._plan(), "embedder": {"backend": "ollama", "model": "bge-m3", "dimension": 1024,
                                                "verdict": "fresh", "store_model": None, "store_dimension": None,
                                                "store_has_facts": False}}
        answers = iter(["4", "4", "1"])  # menu [4], catalog entry 4, then apply
        with unittest.mock.patch("builtins.input", side_effect=lambda *a: next(answers)), \
             unittest.mock.patch.object(mod.wizard_embedder.Ops, "tags", return_value=[]), \
             unittest.mock.patch.object(mod, "build_plan", return_value=rebuilt) as bp, \
             unittest.mock.patch.object(mod, "print_plan_pretty"), \
             unittest.mock.patch.object(mod, "apply_plan", return_value=["ok"]) as ap:
            self.assertEqual(mod.interactive_menu(self._plan(), args), 0)
        picked = mod.wizard_embedder.rank_models(mod.wizard_embedder.StoreProfile(False), [])[3].name
        self.assertEqual(bp.call_args.kwargs["embedder"], ("ollama", picked))
        self.assertIs(ap.call_args.args[0], rebuilt)
        self.assertIs(ap.call_args.kwargs["confirm"], mod._ask_yes_no)

    def test_json_choice_then_quit(self):
        import io, contextlib
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = self._menu(["2", "q"])
        self.assertEqual(rc, 0)
        self.assertIn('"proposed_mode": "daemon"', buf.getvalue())

    def test_invalid_choice_reprompts(self):
        self.assertEqual(self._menu(["x", "9", "3"]), 0)

    def test_box_utf8_vs_ascii(self):
        utf = mod._box("Titre", ["ligne un", "deux"], color=False, enc="utf-8")
        asc = mod._box("Titre", ["ligne un", "deux"], color=False, enc="cp1252")
        self.assertIn("┌", utf)
        self.assertIn("└", utf)
        self.assertNotIn("┌", asc)
        self.assertIn("+", asc)
        # same geometry in both charsets
        self.assertEqual(len(utf.splitlines()), len(asc.splitlines()))

    def test_charset_detection(self):
        self.assertEqual(mod._ui_charset("UTF-8")[0], "┌")
        self.assertEqual(mod._ui_charset("cp850")[0], "+")

    def test_pretty_plan_renders_all_sections(self):
        import io, contextlib
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            mod.print_plan_pretty(self._plan())
        out = buf.getvalue()
        self.assertIn("assistant d'installation", out)
        self.assertIn("linux/x86_64", out)
        self.assertIn("cursor", out)
        self.assertIn("stdio->http", out)


class AuditFixRegressionTests(unittest.TestCase):
    """Regression tests for the 5 adversarial audits (2026-11-13):
    locked=>daemon, vibe config.toml, BOM, url-vs-command, TOML block safety,
    atomic write hardening, real-binary requirement, daemon health gate,
    exit codes, cp1252/cp65001."""

    def _home(self) -> Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return Path(tmp.name)

    # -- propose_mode: any held lock forces daemon (xplat S1 / uxdocs S5)
    def test_locked_lock_forces_daemon_even_single_http_harness(self):
        h = [{"name": "cursor", "installed": True, "velesdb_memory_entry": "http"}]
        lock = {"locked": True}
        self.assertEqual(mod.propose_mode(h, lock), "daemon")
        self.assertEqual(mod.propose_mode(h, {"locked": False}), "stdio")
        self.assertEqual(mod.propose_mode(h + h, {"locked": False}), "daemon")

    # -- plan exposes port (uxdocs S6)
    def test_build_plan_includes_port(self):
        home = self._home()
        plan = mod.build_plan(home, home / "s", None, 19099, scan_cli=False)
        self.assertEqual(plan["port"], 19099)

    # -- BOM-safe reads (xplat S6)
    def test_bom_json_is_read(self):
        home = self._home()
        cfg = home / ".cursor" / "mcp.json"
        cfg.parent.mkdir(parents=True)
        cfg.write_bytes(b'\xef\xbb\xbf{"mcpServers": {"velesdb-memory": {"url": "https://x/mcp"}}}')
        self.assertEqual(mod.wizard_mcp_config.read_entry("mcp-json", cfg).mode, "http")

    # -- url vs command for toml/json kinds (xplat S7 / apply S8 / uxdocs S4)
    def test_codex_toml_url_detected_as_http(self):
        home = self._home()
        cfg = home / ".codex" / "config.toml"
        cfg.parent.mkdir(parents=True)
        cfg.write_text('[mcp_servers.velesdb-memory]\nurl = "https://127.0.0.1:18090/mcp"\n', encoding="utf-8")
        self.assertEqual(mod.wizard_mcp_config.read_entry("codex-toml", cfg).mode, "http")
        cfg.write_text('[mcp_servers.velesdb-memory]\ncommand = "/x/velesdb-memory"\n', encoding="utf-8")
        self.assertEqual(mod.wizard_mcp_config.read_entry("codex-toml", cfg).mode, "stdio")

    def test_zed_opencode_url_detected_as_http(self):
        home = self._home()
        zed = home / ".config" / "zed" / "settings.json"
        zed.parent.mkdir(parents=True)
        zed.write_text(json.dumps({"context_servers": {"velesdb-memory": {"url": "https://x/mcp"}}}), encoding="utf-8")
        self.assertEqual(mod.wizard_mcp_config.read_entry("zed-context-servers", zed).mode, "http")
        oc = home / ".config" / "opencode" / "opencode.json"
        oc.parent.mkdir(parents=True)
        oc.write_text(json.dumps({"mcp": {"velesdb-memory": {"type": "remote", "url": "https://x/mcp"}}}), encoding="utf-8")
        self.assertEqual(mod.wizard_mcp_config.read_entry("opencode-mcp", oc).mode, "http")

    # -- non-dict JSON root never crashes (sec S10 / xplat S16)
    def test_non_dict_json_root_is_unreadable(self):
        home = self._home()
        cfg = home / ".cursor" / "mcp.json"
        cfg.parent.mkdir(parents=True)
        cfg.write_text("[1,2]", encoding="utf-8")
        with self.assertRaisesRegex(mod.wizard_mcp_config.Unreadable, "not an object"):
            mod.wizard_mcp_config.read_entry("mcp-json", cfg)

    # -- vibe config.toml detection + wiring (xplat S4)
    def test_vibe_toml_detection_and_wiring(self):
        home = self._home()
        cfg = home / ".vibe" / "config.toml"
        cfg.parent.mkdir(parents=True)
        cfg.write_text('mcp_servers = [ { url = "https://127.0.0.1:18090/mcp", name = "velesdb-memory", transport = "streamable-http" } ]\n', encoding="utf-8")
        self.assertEqual(mod.wizard_mcp_config.read_entry("vibe-toml", cfg).mode, "http")
        fake_bin = home / "bin" / "velesdb-memory"
        fake_bin.parent.mkdir(parents=True)
        fake_bin.write_text("#!/bin/sh\n", encoding="utf-8")
        harness = {"name": "vibe", "kind": "vibe-toml", "config": str(cfg), "velesdb_memory_entry": "http", "installed": True}
        mod.wire_harness(harness, "daemon", str(fake_bin), 18090, mod.server_env(home / "store", mod.wizard_embedder.HASH), dry=False)
        import tomllib
        data = tomllib.loads(cfg.read_text(encoding="utf-8"))
        entries = [e for e in data["mcp_servers"] if e.get("name") == "velesdb-memory"]
        self.assertEqual(len(entries), 1)
        self.assertEqual(entries[0]["url"], "https://127.0.0.1:18090/mcp")
        # stdio switch replaces the same object, no duplicate
        mod.wire_harness(harness, "stdio", str(fake_bin), 18090, mod.server_env(home / "store", mod.wizard_embedder.HASH), dry=False)
        data = tomllib.loads(cfg.read_text(encoding="utf-8"))
        entries = [e for e in data["mcp_servers"] if e.get("name") == "velesdb-memory"]
        self.assertEqual(len(entries), 1)
        self.assertEqual(entries[0]["command"], str(fake_bin))

    # -- codex TOML rewrite safe when old block contains '[' (xplat S8 / sec S9)
    def test_codex_toml_block_with_brackets_replaced_cleanly(self):
        home = self._home()
        cfg = home / ".codex" / "config.toml"
        cfg.parent.mkdir(parents=True)
        cfg.write_text('[mcp_servers.velesdb-memory]\ncommand = "/old"\nargs = ["--http"]\n\n[other]\nk = 1\n', encoding="utf-8")
        out = mod.wire_codex_toml(cfg, "http", "/bin/velesdb-memory", 18090, mod.server_env(home / "s", mod.wizard_embedder.HASH), dry=False)
        self.assertIn("wired", out)
        import tomllib
        data = tomllib.loads(cfg.read_text(encoding="utf-8"))
        self.assertEqual(data["mcp_servers"]["velesdb-memory"]["url"], "https://127.0.0.1:18090/mcp")
        self.assertEqual(data["other"]["k"], 1)

    @NEEDS_TOMLLIB
    def test_codex_stdio_entry_keeps_any_variable_and_argument(self):
        home = self._home()
        cfg = home / ".codex" / "config.toml"
        cfg.parent.mkdir(parents=True)
        cfg.write_text('[mcp_servers.velesdb-memory]\ncommand = "/old"\nargs = ["--x", 3]\n', encoding="utf-8")
        env = {"VELESDB_LOG.FILTER": "a\nb", "PLAIN": 'q"\\'}
        self.assertIn("wired", mod.wire_codex_toml(cfg, "stdio", "/bin/velesdb-memory", 18090, env, dry=False))
        import tomllib
        entry = tomllib.loads(cfg.read_text(encoding="utf-8"))["mcp_servers"]["velesdb-memory"]
        self.assertEqual((entry["args"], entry["env"]), (["--x", 3], env))

    # -- atomic write hardening (apply S5 / supply S5 / sec S4)
    def test_write_json_atomic_preserves_mode_and_backups(self):
        home = self._home()
        cfg = home / "mcp.json"
        cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        os.chmod(cfg, 0o600)
        self.assertTrue(mod.write_json_atomic(cfg, lambda d: {**d, "mcpServers": {**d.get("mcpServers", {}), "x": 1}}, dry=False))
        self.assertEqual(os.stat(cfg).st_mode & 0o777, 0o600)
        self.assertTrue(list(home.glob("mcp.json.bak.*")))

    def test_write_json_atomic_refuses_symlink_and_non_dict(self):
        home = self._home()
        target = home / "real.json"
        target.write_text("{}", encoding="utf-8")
        link = home / "link.json"
        link.symlink_to(target)
        self.assertFalse(mod.write_json_atomic(link, lambda d: d, dry=False))
        self.assertEqual(target.read_text(encoding="utf-8"), "{}")
        bad = home / "bad.json"
        bad.write_text("[1]", encoding="utf-8")
        self.assertFalse(mod.write_json_atomic(bad, lambda d: d, dry=False))
        self.assertEqual(bad.read_text(encoding="utf-8"), "[1]")

    # -- stdio wiring refused without a real binary (sec S1 / apply S3 / xplat S11)
    def test_stdio_wiring_refused_without_real_binary(self):
        home = self._home()
        cfg = home / ".cursor" / "mcp.json"
        cfg.parent.mkdir(parents=True)
        cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        h = {"name": "cursor", "kind": "mcp-json", "config": str(cfg), "velesdb_memory_entry": None, "installed": True}
        out = mod.wire_harness(h, "stdio", None, 18090, mod.server_env(home / "s", mod.wizard_embedder.HASH), dry=False)
        self.assertIn("REFUSED", out)
        self.assertEqual(json.loads(cfg.read_text(encoding="utf-8")), {"mcpServers": {}})

    def test_ensure_binary_dry_run_returns_none_not_sentence(self):
        with unittest.mock.patch.object(mod, "find_binary", return_value=None):
            path, status = mod.ensure_binary({"os": "linux", "arch": "x86_64"}, dry=True)
        self.assertIsNone(path)
        self.assertIn("would install", status)

    # -- daemon health gate: no rewiring when the daemon is not up (apply S1 / xplat S2)
    def test_apply_plan_daemon_failure_skips_rewiring(self):
        plan = {
            "platform": {"os": "linux", "arch": "x86_64"}, "store": "/tmp/s", "port": 18090,
            "proposed_mode": "daemon",
            "harnesses": [{"name": "cursor", "kind": "mcp-json", "config": "/tmp/c.json", "velesdb_memory_entry": None, "installed": True}],
            "actions": [],
        }
        with unittest.mock.patch.object(mod, "run_daemon_installer", return_value=(False, "boom")), \
             unittest.mock.patch.object(mod, "wire_harness") as wh:
            statuses = mod.apply_plan(plan, dry=False, yes=True)
            wh.assert_not_called()
            self.assertTrue(any("FAILED" in s for s in statuses))

    # -- main: flags, exit codes, version (uxdocs S14, apply S2, packaging)
    def test_main_json_and_apply_conflict(self):
        with self.assertRaises(SystemExit) as cm:
            mod.main(["--json", "--apply", "--home", str(self._home()), "--store", str(self._home() / "s"), "--no-cli-scan"])
        self.assertEqual(cm.exception.code, 2)

    def test_main_port_range_validated(self):
        with self.assertRaises(SystemExit):
            mod.main(["--port", "0", "--dry-run", "--home", str(self._home()), "--store", str(self._home() / "s"), "--no-cli-scan"])

    def test_main_version_prints_publisher(self):
        import io, contextlib
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = mod.main(["--version"])
        self.assertEqual(rc, 0)
        self.assertIn("WiScale", buf.getvalue())

    def test_main_apply_exit_code_nonzero_on_failure(self):
        home = self._home()
        with unittest.mock.patch.object(mod, "apply_plan", return_value=["x: FAILED: boom"]):
            rc = mod.main(["--apply", "--home", str(home), "--store", str(home / "s"), "--no-cli-scan"])
        self.assertEqual(rc, 1)

    # -- charset: cp65001 counts as UTF-8 (xplat S17)
    def test_charset_cp65001_is_utf8(self):
        self.assertEqual(mod._ui_charset("cp65001")[0], "┌")
        self.assertEqual(mod._ui_charset("cp1252")[0], "+")


if __name__ == "__main__":
    unittest.main()
