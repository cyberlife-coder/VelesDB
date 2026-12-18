"""Install wizard tests: the one config reader — readable, unreadable or
skipped, for every JSON and TOML layout."""

from __future__ import annotations

import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.wizard_test_support import (
    SCRATCH, SCRIPT_PATH, JSON_SECTIONS, NEEDS_TOMLLIB, wizard_apply, wizard_binary, wizard_claude,
    wizard_embedder, wizard_harnesses, wizard_mcp_config, wizard_plan, wizard_render, wizard_skills_hooks,
    wizard_write,
)

setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave  # the shared scratch HOME

#: Every step apply runs after its refusals, where apply looks each up.
APPLY_STEPS = ((wizard_binary, "ensure_binary"), (wizard_binary, "run_daemon_installer"),
               (wizard_write, "wire_harness"), (wizard_skills_hooks, "install_skills"),
               (wizard_skills_hooks, "install_hooks"))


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
            wizard_mcp_config.read_entry(kind, cfg)
        except wizard_mcp_config.Unreadable as e:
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
                    self.assertIsNone(wizard_mcp_config.read_entry(kind, self.root / f"{kind}.cfg").mode)
        self.assertIsNone(wizard_mcp_config.read_entry("cursor-json", self.root / "missing.json").mode)

    @NEEDS_TOMLLIB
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
        plan = wizard_plan.build_plan(home, home / "store", "stdio", 18090, scan_cli=False)
        zed = next(h for h in plan["harnesses"] if h["name"] == "zed")
        self.assertIn("`context_servers` is not an object", zed["config_error"])
        actions = {a.get("harness"): a for a in plan["actions"] if a.get("harness")}
        self.assertEqual(actions["zed"]["step"], "refuse")
        self.assertIn("`context_servers` is not an object", actions["zed"]["detail"])
        self.assertEqual(actions["cursor"]["step"], "wire")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            wizard_render.print_plan(plan)
        self.assertIn("zed: velesdb-memory = refused", out.getvalue())
        self.assertIn("refuse: zed —", out.getvalue())

    def test_apply_refuses_before_any_step_when_a_planned_config_is_unreadable(self):
        home = self._home_with_a_good_and_an_unreadable_config()
        plan = wizard_plan.build_plan(home, home / "store", "daemon", 18090, scan_cli=False)
        before = {p: p.read_bytes() for p in home.rglob("*.json")}
        with contextlib.ExitStack() as stack:
            mocks = [stack.enter_context(unittest.mock.patch.object(owner, name)) for owner, name in APPLY_STEPS]
            mocks.append(stack.enter_context(unittest.mock.patch.object(wizard_embedder, "prepare_ollama")))
            statuses = wizard_apply.apply_plan(plan, dry=False, yes=True)
        for step in mocks:
            step.assert_not_called()
        self.assertTrue(wizard_apply.statuses_failed(statuses))
        self.assertIn("zed: REFUSED", statuses[0])
        self.assertIn("`context_servers` is not an object", statuses[0])
        self.assertEqual({p: p.read_bytes() for p in home.rglob("*.json")}, before)

    def test_the_writers_refuse_what_the_reader_refuses_and_leave_the_file_untouched(self):
        bin_path = self.root / "velesdb-memory"
        bin_path.write_bytes(b"bin")
        env = wizard_plan.server_env(self.root / "store", wizard_embedder.HASH)
        cases = [(kind, json.dumps({section: ["x"]}).encode()) for kind, section in JSON_SECTIONS
                 if kind != "claude-cli"]
        cases += [("cursor-json", b'{"mcpServers": {"a": {"command": "caf\xe9"}}}'),
                  ("codex-toml", b'[mcp_servers.velesdb-memory]\ncommand = "caf\xe9"\n'),
                  ("vibe-toml", b'mcp_servers = [ { name = "velesdb-memory", command = "caf\xe9" } ]\n')]
        for kind, data in cases:
            for mode in ("stdio", "daemon"):
                with self.subTest(kind=kind, data=data, mode=mode):
                    cfg = self.root / f"{kind}.cfg"
                    cfg.write_bytes(data)
                    harness = {"name": kind, "kind": kind, "config": str(cfg), "installed": True}
                    status = wizard_write.wire_harness(harness, mode, str(bin_path), 18090, env, dry=False)
                    self.assertIn("REFUSED", status)
                    self.assertEqual(cfg.read_bytes(), data)

    def test_claude_code_is_never_rewired_from_an_unreadable_claude_json(self):
        claude_json = self.root / ".claude.json"
        claude_json.write_bytes(b'{"mcpServers": {"velesdb-memory": {"command": "caf\xe9"}}}')
        bin_path = self.root / "velesdb-memory"
        bin_path.write_bytes(b"bin")
        harness = {"name": "claude-code", "kind": "claude-cli", "config": None, "installed": True,
                   "claude_json": str(claude_json)}
        with unittest.mock.patch.object(wizard_claude, "_run_cli") as run:
            status = wizard_write.wire_harness(harness, "stdio", str(bin_path), 18090, {}, dry=False)
        run.assert_not_called()
        self.assertIn("claude-code: REFUSED", status)
        self.assertIn("is not UTF-8", status)


    def test_each_client_s_url_entry_is_http_only_in_the_form_that_client_runs(self):
        url = "https://127.0.0.1:18090/mcp"
        cases = [("cline-json", {"type": "streamableHttp", "url": url}, "http"), ("cline-json", {"url": url}, "sse"),
                 ("cline-json", {"type": "http", "url": url}, "unread-url"),
                 ("cline-json", {"transport": {"type": "streamableHttp", "url": url}}, "http"),
                 ("cline-json", {"transport": {"type": "sse", "url": url}, "disabled": False}, "sse"),
                 ("cline-json", {"transport": {"type": "stdio", "command": "/bin/vm"}}, "stdio"),
                 ("windsurf-json", {"serverUrl": url}, "http"), ("windsurf-json", {"url": url}, "unread-url"),
                 ("devin-json", {"url": url, "transport": "http"}, "http"),
                 ("devin-json", {"type": "http", "url": url}, "unread-url"),
                 ("claude-desktop-json", {"type": "http", "url": url}, "unread-url"),
                 ("claude-desktop-json", {"command": "/bin/vm"}, "stdio")]
        for kind, server, mode in cases:
            with self.subTest(kind=kind, server=server):
                cfg = self.root / "c.json"
                cfg.write_text(json.dumps({"mcpServers": {"velesdb-memory": server}}), encoding="utf-8")
                entry = wizard_mcp_config.read_entry(kind, cfg)
                self.assertEqual(entry, (mode, None if mode == "stdio" else url))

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
        env = wizard_plan.server_env(self.root / "store", wizard_embedder.HASH)
        harness = {"name": "vibe", "kind": "vibe-toml", "config": str(self.cfg), "installed": True}
        return wizard_write.wire_harness(harness, "daemon" if target == "http" else "stdio", str(self.bin), port, env, dry=False)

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
                entry = wizard_mcp_config.read_entry("vibe-toml", self.cfg)
                self.assertEqual(entry, wizard_mcp_config.Entry("http", self.OLD_URL))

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

    def test_two_entries_skip_vibe_untouched_and_the_others_are_wired(self):
        """Like a JSON key written twice: which one Vibe runs is not ours to
        pick, so Vibe is skipped with the reason and nothing is refused."""
        text = ('[[mcp_servers]]\nname = "velesdb-memory"\nurl = "a"\n\n'
                "[[mcp_servers]]\nname = 'velesdb-memory'\ncommand = \"b\"\n")
        self.cfg.write_text(text, encoding="utf-8")
        with self.assertRaisesRegex(wizard_mcp_config.Unrewritable, "2 velesdb-memory entries"):
            wizard_mcp_config.read_entry("vibe-toml", self.cfg)
        (self.root / ".cursor").mkdir()
        (self.root / ".cursor" / "mcp.json").write_text("{}", encoding="utf-8")
        plan = wizard_plan.build_plan(self.root, self.root / "store", "daemon", 18090, scan_cli=False)
        steps = {a["harness"]: a["step"] for a in plan["actions"] if a.get("harness")}
        self.assertEqual(steps, {"vibe": "skip", "cursor": "wire"})
        self.assertIn("vibe: skipped — ", self._wire("http"))
        self.assertEqual(self.cfg.read_text(encoding="utf-8"), text)

    def test_an_entry_the_writer_cannot_locate_is_skipped_and_left_untouched(self):
        text = '"mcp\\u005Fservers" = [ { name = "velesdb-memory", url = "a" } ]\n'
        self.cfg.write_text(text, encoding="utf-8")
        self.assertIn("vibe: skipped — cannot find where Vibe's config spells", self._wire("http"))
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
            return wizard_plan.build_plan(self.home, self.home / "store", "daemon", 18091, scan_cli=False)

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
            wizard_render.print_plan(plan)
        self.assertIn("codex: velesdb-memory = not read", out.getvalue())
        self.assertIn("skip: vibe — ", out.getvalue())

    def test_apply_skips_them_and_wires_the_others(self):
        paths = self._configs()
        before = {name: paths[name].read_bytes() for name in self.TOML}
        plan = self._plan()
        with self.no_parser, \
             unittest.mock.patch.object(wizard_binary, "run_daemon_installer", return_value=(True, "/health: HTTP 200")), \
             unittest.mock.patch.object(wizard_skills_hooks, "install_skills", return_value=[]), \
             unittest.mock.patch.object(wizard_skills_hooks, "install_hooks", return_value=[]):
            statuses = wizard_apply.apply_plan(plan, dry=False)
        self.assertFalse(wizard_apply.statuses_failed(statuses), statuses)
        self.assertEqual({name: paths[name].read_bytes() for name in self.TOML}, before)
        self.assertIn(self.NEW, paths["cursor"].read_text(encoding="utf-8"))
        for name in self.TOML:
            self.assertTrue(any(s.startswith(f"{name}: skipped — ") and "Python 3.11" in s for s in statuses),
                            statuses)

    def test_a_missing_toml_config_is_created_from_the_renderer(self):
        bin_path = self.home / "velesdb-memory"
        bin_path.write_bytes(b"bin")
        env = wizard_plan.server_env(self.home / "store", wizard_embedder.HASH)
        for name in self.TOML:
            for mode in ("daemon", "stdio"):
                with self.subTest(name, mode=mode):
                    cfg = Path(self._harness(name)["config"])
                    cfg.parent.mkdir(parents=True, exist_ok=True)
                    cfg.unlink(missing_ok=True)
                    with self.no_parser:
                        status = wizard_write.wire_harness(self._harness(name), mode, str(bin_path), 18091, env, dry=False)
                    self.assertIn(f"{name}: wired", status)
                    if sys.version_info >= (3, 11):
                        import tomllib
                        servers = tomllib.loads(cfg.read_text(encoding="utf-8"))["mcp_servers"]
                        entry = servers["velesdb-memory"] if name == "codex" else servers[0]
                        self.assertEqual(entry.get("url", entry.get("command")),
                                         self.NEW if mode == "daemon" else str(bin_path))

    def test_an_existing_toml_config_is_never_written_unparsed(self):
        paths = self._configs()
        with self.no_parser, unittest.mock.patch.object(wizard_write, "_atomic_write") as write:
            for name in self.TOML:
                status = wizard_write.wire_harness(self._harness(name), "daemon", None, 18091, {}, dry=False)
                self.assertTrue(status.startswith(f"{name}: skipped — "), status)
        write.assert_not_called()
        self.assertEqual(paths["codex"].read_text(encoding="utf-8"), self.TOML["codex"][2])

    def test_one_function_parses_toml(self):
        sources = [path.read_text(encoding="utf-8")
                   for path in [SCRIPT_PATH, *SCRIPT_PATH.parent.glob("wizard_*.py")]]
        self.assertEqual(sum(source.count("import tomllib") for source in sources), 1)


class UnwritableConfigTests(unittest.TestCase):
    """A config the writer would refuse (a symlink, a file or directory it
    cannot write) is refused by the plan when the plan rewrites it, so apply
    refuses it before any step, as it does an unreadable one. A config the
    plan leaves as it is is never refused."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.cfg = self.home / ".cursor" / "mcp.json"
        self.cfg.parent.mkdir()
        self.real = self.home / "dotfiles" / "mcp.json"
        self.real.parent.mkdir()
        self.real.write_text('{"mcpServers": {}}', encoding="utf-8")

    def cursor(self, mode: str = "stdio") -> dict:
        plan = wizard_plan.build_plan(self.home, self.home / "store", mode, 18090, scan_cli=False)
        return next(h for h in plan["harnesses"] if h["name"] == "cursor")

    def test_a_symlinked_config_is_refused_before_any_step(self):
        self.cfg.symlink_to(self.real)
        self.assertIn("is a symlink", self.cursor()["config_error"])
        plan = wizard_plan.build_plan(self.home, self.home / "store", "stdio", 18090, scan_cli=False)
        self.assertEqual([a["step"] for a in plan["actions"] if a.get("harness") == "cursor"], ["refuse"])
        with contextlib.ExitStack() as stack:
            mocks = [stack.enter_context(unittest.mock.patch.object(owner, name)) for owner, name in APPLY_STEPS]
            mocks.append(stack.enter_context(unittest.mock.patch.object(wizard_embedder, "prepare_ollama")))
            statuses = wizard_apply.apply_plan(plan, dry=False, yes=True)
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
            with self.subTest(denied=denied), unittest.mock.patch.object(os, "access", side_effect=probe):
                self.assertIn(reason, self.cursor()["config_error"])

    @unittest.skipIf(hasattr(os, "geteuid") and os.geteuid() == 0, "root writes through any file mode")
    def test_a_read_only_config_is_refused(self):
        self.cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        self.cfg.chmod(0o444)
        self.addCleanup(self.cfg.chmod, 0o644)
        self.assertIn("is not writable", self.cursor()["config_error"])

    def test_a_config_the_plan_does_not_rewrite_is_never_refused(self):
        self.real.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"url": wizard_write.daemon_url(18090)}}}),
                             encoding="utf-8")
        self.cfg.symlink_to(self.real)
        self.assertIsNone(self.cursor("daemon")["config_error"])
        plan = wizard_plan.build_plan(self.home, self.home / "store", "daemon", 18090, scan_cli=False)
        self.assertEqual([a for a in plan["actions"] if a.get("harness") == "cursor"], [])
        found = {h["name"]: h for h in wizard_harnesses.detect_harnesses(self.home, "linux", scan_cli=False)}
        self.assertIsNone(found["cursor"]["config_error"])

    def test_the_plan_and_the_writer_share_one_precondition(self):
        self.cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        with unittest.mock.patch.object(wizard_write, "config_write_refusal", return_value="the one reason") as rule:
            self.assertEqual(self.cursor()["config_error"], "the one reason")
            self.assertEqual(wizard_write._atomic_write(self.cfg, b"{}", dry=True, kind="cursor-json"), "the one reason")
        self.assertEqual(rule.call_count, 2)

    def test_a_writable_config_is_not_refused(self):
        self.cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        self.assertIsNone(self.cursor()["config_error"])


if __name__ == "__main__":
    unittest.main()
