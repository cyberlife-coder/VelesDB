"""Install wizard tests: applying the plan — the embedder step, stdio rewires
and the apply sequence."""

from __future__ import annotations

import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.wizard_test_support import (
    SCRATCH, mod, _make_store, NEEDS_TOMLLIB, wizard_apply, wizard_binary, wizard_claude, wizard_embedder,
    wizard_plan, wizard_skills_hooks, wizard_write,
)

setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave  # the shared scratch HOME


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
        plan = wizard_plan.build_plan(self.home, store, "stdio", 18090, scan_cli=False, embedder=embedder)
        plan["harnesses"] = [{"name": "cursor", "kind": "cursor-json", "config": str(self.cfg),
                              "velesdb_memory_entry": "stdio", "installed": True}]
        return plan

    def entry(self) -> dict:
        return json.loads(self.cfg.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]

    def ollama(self, dims: dict):
        ops = wizard_embedder.Ops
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
        with self.ollama({"bge-m3": 1024}), unittest.mock.patch.object(wizard_binary, "find_binary", return_value=self.bin):
            statuses = wizard_apply.apply_plan(plan, dry=False)
        self.assertFalse(wizard_apply.statuses_failed(statuses), statuses)
        self.assertEqual(self.entry()["env"], {"VELESDB_MEMORY_PATH": str(self.home / "s"),
                                               "VELESDB_MEMORY_EMBEDDER": "ollama",
                                               "VELESDB_MEMORY_EMBEDDER_MODEL": "bge-m3"})

    def test_apply_without_yes_never_migrates_and_touches_no_config(self):
        plan = self.plan(_make_store(self.home / "s", 384, "hash"), embedder=("ollama", "bge-m3"))
        with self.ollama({"bge-m3": 1024}), unittest.mock.patch.object(wizard_binary, "find_binary", return_value=self.bin), \
             unittest.mock.patch.object(wizard_embedder.Ops, "run") as run:
            statuses = wizard_apply.apply_plan(plan, dry=False)
        self.assertTrue(wizard_apply.statuses_failed(statuses))
        run.assert_not_called()
        self.assertEqual(json.loads(self.cfg.read_text(encoding="utf-8")), {"mcpServers": {}})

    def test_yes_migrates_with_the_target_embedder_then_wires(self):
        plan = self.plan(_make_store(self.home / "s", 384, "hash"), embedder=("ollama", "bge-m3"))
        with self.ollama({"bge-m3": 1024}), unittest.mock.patch.object(wizard_binary, "find_binary", return_value=self.bin), \
             unittest.mock.patch.object(wizard_embedder.Ops, "run", return_value=0) as run:
            statuses = wizard_apply.apply_plan(plan, dry=False, yes=True)
        self.assertFalse(wizard_apply.statuses_failed(statuses), statuses)
        cmd, env = run.call_args.args
        self.assertEqual(cmd[1], "migrate-embeddings")
        self.assertEqual(env["VELESDB_MEMORY_EMBEDDER_MODEL"], "bge-m3")
        self.assertEqual(self.entry()["env"]["VELESDB_MEMORY_EMBEDDER_MODEL"], "bge-m3")

    def test_the_daemon_installer_is_told_the_embedder(self):
        cmd = wizard_binary.daemon_installer_cmd({"os": "linux", "arch": "x86_64"}, 18090, self.home / "s", yes=False,
                                       from_release=True, embedder=wizard_embedder.Embedder("ollama", "bge-m3", 1024))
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
        self.env = wizard_plan.server_env(self.home / "store", wizard_embedder.Embedder("ollama", "bge-m3", 1024))

    def expected_env(self) -> dict:
        return {"VELESDB_MEMORY_EXTRACTOR": "ollama", "VELESDB_MEMORY_EXTRACTOR_MODEL": "qwen3", **self.env}

    def wire(self, kind: str, config: Path, **extra) -> str:
        harness = {"name": kind, "kind": kind, "config": str(config), "velesdb_memory_entry": "stdio",
                   "installed": True, **extra}
        return wizard_write.wire_harness(harness, "stdio", str(self.bin), 18090, self.env, dry=False)

    def test_json_entry_keeps_the_extractor_and_args_and_drops_the_legacy_model_alias(self):
        cfg = self.home / "mcp.json"
        cfg.write_text(json.dumps({"mcpServers": {"velesdb-memory": {
            "command": "/old/velesdb-memory", "args": ["--quiet"], "env": self.USER_ENV}}}), encoding="utf-8")
        self.wire("cursor-json", cfg)
        entry = json.loads(cfg.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]
        self.assertEqual(entry["env"], self.expected_env())
        self.assertEqual(entry["args"], ["--quiet"])
        self.assertEqual(entry["command"], str(self.bin))

    def test_an_http_entry_switched_to_stdio_carries_nothing_over(self):
        cfg = self.home / "mcp.json"
        cfg.write_text(json.dumps({"mcpServers": {"velesdb-memory": {
            "url": "https://127.0.0.1:18090/mcp", "type": "http"}}}), encoding="utf-8")
        self.wire("cursor-json", cfg)
        entry = json.loads(cfg.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]
        self.assertEqual(entry, {"command": str(self.bin), "args": [], "env": self.env})

    def test_zed_and_opencode_entries_keep_the_users_variables(self):
        zed = self.home / "zed.json"
        zed.write_text(json.dumps({"context_servers": {"velesdb-memory": {"command": {
            "path": "/old", "args": ["--quiet"], "env": self.USER_ENV}}}}), encoding="utf-8")
        self.wire("zed-context-servers", zed)
        # Zed's documented flat form, from an entry in the older nested one
        self.assertEqual(json.loads(zed.read_text())["context_servers"]["velesdb-memory"],
                         {"command": str(self.bin), "args": ["--quiet"], "env": self.expected_env()})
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
        with unittest.mock.patch.object(shutil, "which", return_value="/usr/bin/claude"), \
             unittest.mock.patch.object(wizard_claude, "_run_cli", return_value=ok) as run:
            self.wire("claude-cli", self.home / "unused", claude_json=str(claude_json))
        add = run.call_args_list[-1].args[0]
        pairs = dict(add[i + 1].split("=", 1) for i, a in enumerate(add) if a == "--env")
        self.assertEqual(pairs, self.expected_env())
        self.assertEqual(add[-2:], ["--", str(self.bin)])


class ApplyTests(unittest.TestCase):
    def _home(self) -> Path:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        return Path(tmp.name)

    def _wire(self, cfg: Path, mode: str = "daemon", dry: bool = False, kind: str = "cursor-json") -> str:
        harness = {"name": kind, "kind": kind, "config": str(cfg), "installed": True}
        return wizard_write.wire_harness(harness, mode, "/bin/velesdb-memory", 18090, {}, dry=dry)

    def test_wiring_writes_and_backs_up(self):
        home = self._home()
        cfg = home / "mcp.json"
        cfg.write_text(json.dumps({"mcpServers": {"other": {"command": "/x"}}}), encoding="utf-8")
        self.assertIn("wired http", self._wire(cfg))
        data = json.loads(cfg.read_text(encoding="utf-8"))
        self.assertEqual(data["mcpServers"]["velesdb-memory"]["url"], "https://127.0.0.1:18090/mcp")
        self.assertIn("other", data["mcpServers"])  # foreign entries preserved
        self.assertTrue(list(home.glob("mcp.json.velesdb-wizard.bak.*")))  # backup kept

    @unittest.skipIf(os.name == "nt", "POSIX file modes")
    def test_a_created_config_gets_the_user_s_normal_mode(self):
        cfg = self._home() / "new" / "mcp.json"
        old = os.umask(0o022)
        try:
            self.assertIn("wired http", self._wire(cfg))
        finally:
            os.umask(old)
        self.assertEqual(cfg.stat().st_mode & 0o777, 0o644)

    def test_only_the_wizard_s_newest_backup_is_kept_and_no_other_backup_is_touched(self):
        home = self._home()
        cfg = home / "mcp.json"
        cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        # the installer's backup (`<config>.bak.<epoch>`) and one of the user's own
        foreign = {home / "mcp.json.bak.1734500000": "installer", home / "mcp.json.bak.mine": "user"}
        for path, text in foreign.items():
            path.write_text(text, encoding="utf-8")
        for port in (18091, 18092, 18093):
            harness = {"name": "cursor", "kind": "cursor-json", "config": str(cfg), "installed": True}
            wizard_write.wire_harness(harness, "daemon", None, port, {}, dry=False)
        backups = list(home.glob("mcp.json.velesdb-wizard.bak.*"))
        self.assertEqual(len(backups), 1, backups)
        self.assertIn("18092", backups[0].read_text(encoding="utf-8"))
        self.assertEqual({path: path.read_text(encoding="utf-8") for path in foreign}, foreign)

    def test_every_write_error_fails_its_harness_only(self):
        """mkdir, the backup copy, the temporary file, the replace: an OSError
        in any of them fails that harness, with the error, and nothing raises."""
        home = self._home()
        cfg = home / "mcp.json"
        boom = PermissionError(13, "Permission denied")
        failures = {"backup copy": unittest.mock.patch.object(shutil, "copy2", side_effect=boom),
                    "temporary file": unittest.mock.patch.object(tempfile, "mkstemp", side_effect=boom),
                    "replace": unittest.mock.patch.object(os, "replace", side_effect=boom)}
        for step, failure in failures.items():
            with self.subTest(step=step), failure:
                cfg.write_text("{}", encoding="utf-8")
                self.assertEqual(self._wire(cfg), f"cursor-json: FAILED — writing {cfg}: Permission denied")
                self.assertEqual(cfg.read_text(encoding="utf-8"), "{}")
                left = [p.name for p in home.iterdir() if ".velesdb-wizard.bak." not in p.name]
                self.assertEqual(left, ["mcp.json"])  # no temporary file left behind
        blocked = home / "file" / "mcp.json"
        (home / "file").write_text("", encoding="utf-8")  # its folder is a file: mkdir fails
        self.assertIn(f"cursor-json: FAILED — writing {blocked}: ", self._wire(blocked))

    def test_a_harness_that_fails_to_write_leaves_the_others_wired(self):
        home = self._home()
        for rel in (".cursor/mcp.json", ".codeium/windsurf/mcp_config.json"):
            (home / rel).parent.mkdir(parents=True)
            (home / rel).write_text("{}", encoding="utf-8")
        plan = wizard_plan.build_plan(home, home / "store", "daemon", 18090, scan_cli=False)
        real = tempfile.mkstemp
        def mkstemp(**kwargs):
            if kwargs["dir"] == home / ".cursor":
                raise OSError(28, "No space left on device")
            return real(**kwargs)
        with unittest.mock.patch.object(wizard_binary, "run_daemon_installer", return_value=(True, "/health: HTTP 200")), \
             unittest.mock.patch.object(wizard_skills_hooks, "install_skills", return_value=[]), \
             unittest.mock.patch.object(wizard_skills_hooks, "install_hooks", return_value=[]), \
             unittest.mock.patch.object(tempfile, "mkstemp", side_effect=mkstemp):
            statuses = wizard_apply.apply_plan(plan, dry=False)
        self.assertIn(f"cursor: FAILED — writing {home / '.cursor' / 'mcp.json'}: No space left on device", statuses)
        self.assertIn(f"windsurf: wired http ({home / '.codeium' / 'windsurf' / 'mcp_config.json'})", statuses)
        self.assertTrue(wizard_apply.statuses_failed(statuses))

    @unittest.skipUnless(hasattr(os, "link"), "hard links")
    def test_a_hard_linked_config_is_refused_like_a_symlink(self):
        home = self._home()
        real, cfg = home / "dotfiles.json", home / "mcp.json"
        real.write_text("{}", encoding="utf-8")
        os.link(real, cfg)
        self.assertEqual(wizard_write.config_write_refusal(cfg),
                         f"{cfg} has 2 hard links — the replace would cut them; refusing to touch it")
        self.assertIn("REFUSED", self._wire(cfg))
        self.assertEqual(real.read_text(encoding="utf-8"), "{}")

    def test_wiring_refuses_malformed(self):
        home = self._home()
        cfg = home / "mcp.json"
        cfg.write_text("{broken", encoding="utf-8")
        self.assertIn("REFUSED", self._wire(cfg))
        self.assertEqual(cfg.read_text(encoding="utf-8"), "{broken")  # untouched

    def test_a_dry_wiring_changes_nothing(self):
        home = self._home()
        cfg = home / "mcp.json"
        cfg.write_text("{}", encoding="utf-8")
        self.assertIn("would update", self._wire(cfg, dry=True))
        self.assertEqual(cfg.read_text(encoding="utf-8"), "{}")

    def test_wire_mcp_json_stdio_to_http(self):
        home = self._home()
        cfg = home / ".cursor" / "mcp.json"
        cfg.parent.mkdir(parents=True)
        cfg.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"command": "/old/bin"}}}), encoding="utf-8")
        harness = {"name": "cursor", "kind": "cursor-json", "config": str(cfg), "velesdb_memory_entry": "stdio", "installed": True}
        status = wizard_write.wire_harness(harness, "daemon", "/bin/velesdb-memory", 18090, wizard_plan.server_env(home / "store", wizard_embedder.HASH), dry=False)
        self.assertIn("wired http", status)
        entry = json.loads(cfg.read_text(encoding="utf-8"))["mcpServers"]["velesdb-memory"]
        self.assertEqual(entry["url"], "https://127.0.0.1:18090/mcp")

    @NEEDS_TOMLLIB
    def test_wire_codex_toml_http(self):
        home = self._home()
        cfg = home / ".codex" / "config.toml"
        cfg.parent.mkdir(parents=True)
        cfg.write_text('[mcp_servers.other]\ncommand = "/x"\n', encoding="utf-8")
        status = self._wire(cfg, kind="codex-toml")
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
        plan = wizard_plan.build_plan(home, home / "store", "daemon", 18090, scan_cli=False)
        plan["port"] = 18090
        before = cfg.read_text(encoding="utf-8")
        statuses = wizard_apply.apply_plan(plan, dry=True)
        self.assertEqual(cfg.read_text(encoding="utf-8"), before)
        self.assertTrue(any("cursor" in s for s in statuses))



class ClaudeRewireTests(unittest.TestCase):
    """Claude Code is rewired through its CLI, launched by its resolved path
    (claude.cmd on Windows): `remove` then `add`. A failed `add` puts the
    previous entry back, and a CLI that times out or vanished is that
    harness's failure, never a crash of the apply."""

    PREVIOUS = {"type": "stdio", "command": "/old", "args": ["-q"], "env": {"K": "1"}, "alwaysLoad": True}
    CLI = "/opt/claude/claude.cmd"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        home = Path(tmp.name)
        self.claude_json = home / ".claude.json"
        self.claude_json.write_text(json.dumps({"mcpServers": {"velesdb-memory": self.PREVIOUS}}), encoding="utf-8")
        self.harness = {"name": "claude-code", "kind": "claude-cli", "config": None, "installed": True,
                        "claude_json": str(self.claude_json)}

    def _wire(self, *results) -> "tuple[str, list[list[str]]]":
        def run(cmd, **_kwargs):
            outcome = results[min(len(calls), len(results) - 1)]
            calls.append(cmd)
            if isinstance(outcome, BaseException):
                raise outcome
            return unittest.mock.Mock(returncode=outcome, stdout="", stderr=f"exit {outcome}")
        calls: "list[list[str]]" = []
        with unittest.mock.patch.object(shutil, "which", return_value=self.CLI), \
             unittest.mock.patch.object(subprocess, "run", side_effect=run):
            status = wizard_write.wire_harness(self.harness, "daemon", None, 18090, {}, dry=False)
        return status, calls

    def test_the_cli_is_launched_by_its_resolved_path(self):
        status, calls = self._wire(0)
        self.assertEqual(status, "claude-code: wired http")
        self.assertEqual({cmd[0] for cmd in calls}, {self.CLI})

    def test_a_failed_add_restores_the_previous_entry(self):
        status, calls = self._wire(0, 1, 0)
        self.assertEqual([cmd[2] for cmd in calls], ["remove", "add", "add-json"])
        self.assertEqual(json.loads(calls[-1][4]), self.PREVIOUS)
        self.assertEqual(calls[-1][5:], ["--scope", "user"])
        self.assertIn("claude-code: FAILED", status)
        self.assertIn("previous entry restored", status)

    def test_a_cli_that_times_out_or_vanished_is_a_failure_not_a_crash(self):
        for error in (subprocess.TimeoutExpired(["claude"], 30), FileNotFoundError(2, "No such file")):
            with self.subTest(error=type(error).__name__):
                status, calls = self._wire(0, error, 0)
                self.assertIn("claude-code: FAILED", status)
                self.assertEqual(calls[-1][2], "add-json")

    def _wire_stdio(self, cli: str, env: "dict[str, str]", dry: bool = False) -> "tuple[str, list[list[str]]]":
        binary = self.claude_json.parent / "velesdb-memory"
        binary.write_bytes(b"")
        calls: "list[list[str]]" = []
        run = lambda cmd, **_kw: calls.append(cmd) or unittest.mock.Mock(returncode=0, stdout="", stderr="")  # noqa: E731
        with unittest.mock.patch.object(shutil, "which", return_value=cli), \
             unittest.mock.patch.object(subprocess, "run", side_effect=run):
            return wizard_write.wire_harness(self.harness, "stdio", str(binary), 18090, env, dry=dry), calls

    def test_a_cmd_shim_is_never_passed_a_value_cmd_exe_would_mangle(self):
        """cmd.exe reads % & ^ | < > " ! in a .cmd/.bat command line, quoted
        or not: such a value is refused by name, with the remedy, and
        nothing is run."""
        for char in '%&^|<>"!':
            for cli in ("C:/npm/claude.cmd", "C:/npm/CLAUDE.BAT"):
                with self.subTest(char=char, cli=cli):
                    status, calls = self._wire_stdio(cli, {"VELESDB_MEMORY_PATH": f"C:/a{char}b"})
                    self.assertEqual(calls, [])
                    self.assertTrue(status.startswith("claude-code: REFUSED — variable VELESDB_MEMORY_PATH holds a "
                                                      "cmd.exe metacharacter"), status)
                    self.assertIn("claude.exe", status)

    def test_any_value_reaches_a_claude_that_is_not_a_cmd_shim_unchanged(self):
        status, calls = self._wire_stdio("C:/claude/claude.exe", {"VELESDB_MEMORY_PATH": "C:/a&b%c"})
        self.assertEqual(status, "claude-code: wired stdio")
        self.assertIn("VELESDB_MEMORY_PATH=C:/a&b%c", calls[-1])

    def test_a_previous_entry_cmd_exe_would_mangle_is_shown_not_passed(self):
        previous = {"command": "C:/a&b/vm.exe"}
        self.claude_json.write_text(json.dumps({"mcpServers": {"velesdb-memory": previous}}), encoding="utf-8")
        status, calls = self._wire(0, 1)
        self.assertEqual([cmd[2] for cmd in calls], ["remove", "add"])
        self.assertIn("the previous entry could NOT be restored: its command holds a cmd.exe metacharacter", status)
        self.assertIn(json.dumps(previous), status)

    def test_the_dry_run_shows_the_add_command_apply_runs(self):
        """The preview is the `claude mcp add` command apply runs, the
        user's variables and arguments included, quoted as a shell would."""
        env = {"VELESDB_MEMORY_PATH": "/data/my memory"}
        preview, none_run = self._wire_stdio(self.CLI, env, dry=True)
        _, calls = self._wire_stdio(self.CLI, env)
        self.assertEqual(none_run, [])
        self.assertEqual(preview, f"claude-code: would run `{shlex.join(calls[-1])}`")


if __name__ == "__main__":
    unittest.main()
