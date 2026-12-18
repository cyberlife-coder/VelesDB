"""Install wizard tests (#2759): packaging, the interactive UI, the command
line, and audit regressions. The other areas have their own test_wizard_*
modules; wizard_test_support loads the wizard once for all of them."""

from __future__ import annotations

import contextlib
import io
import json
import os
import tempfile
import types
import unittest
import unittest.mock
from pathlib import Path

import scripts.tests as tests_package
from scripts.tests.wizard_test_support import SCRATCH, account_variables, mod, NEEDS_TOMLLIB

setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave  # the shared scratch HOME


class ScratchHomeTests(unittest.TestCase):
    """No wizard test reaches the developer's own harness CLIs or configs:
    every CLI resolves to the package's logging shim, and every wizard test
    module runs in the one shared scratch HOME, the variables that move a
    config unset — what build_plan and main scan when given no home."""

    def test_every_wizard_test_module_runs_in_the_scratch_home(self):
        here = Path(__file__).resolve().parent
        users = sorted(path.stem for path in here.glob("test_*.py")
                       if "wizard_test_support import" in path.read_text(encoding="utf-8"))
        self.assertLessEqual({"test_wizard_cline", "test_package_wizard"}, set(users))  # the last runs the bundle
        for name in users:
            module = __import__(f"scripts.tests.{name}", fromlist=["setUpModule"])
            with self.subTest(module=name):
                self.assertEqual((getattr(module, "setUpModule", None), getattr(module, "tearDownModule", None)),
                                 (SCRATCH.enter, SCRATCH.leave))

    def test_home_is_the_scratch_home_and_no_variable_moves_a_config(self):
        self.assertEqual({Path.home(), Path(os.environ["USERPROFILE"]), Path(os.path.expanduser("~"))},
                         {SCRATCH.home})
        self.assertNotEqual(SCRATCH.outside_home, str(SCRATCH.home))
        self.assertLessEqual({"XDG_CONFIG_HOME", "CODEX_HOME", "APPDATA", "CLINE_MCP_SETTINGS_PATH",
                              "CLAUDE_CONFIG_DIR", "LOCALAPPDATA"}, account_variables())
        self.assertEqual(account_variables() & set(os.environ), set())
        self.assertTrue(mod.DEFAULT_STORE.is_relative_to(SCRATCH.home))

    def test_the_default_scan_finds_each_cli_through_its_logging_shim_and_runs_none(self):
        before = tests_package.GUARD.calls()
        plan = mod.build_plan(Path.home(), mod.DEFAULT_STORE, None, 18090)
        clis = {h["name"]: h["cli"] for h in mod.HARNESSES if h["cli"]}
        self.assertEqual({h["name"] for h in plan["harnesses"] if h["installed"]}, set(clis))
        for cli in clis.values():
            self.assertEqual(Path(mod.shutil.which(cli)).parent, tests_package.GUARD.bin_dir, cli)
        self.assertEqual(tests_package.GUARD.calls(), before)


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
            "harnesses": [{"name": "cursor", "kind": "cursor-json", "skills": None, "installed": True, "config": "/tmp/c/mcp.json", "velesdb_memory_entry": "stdio"}],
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
        self.assertEqual(mod.wizard_mcp_config.read_entry("cursor-json", cfg).mode, "http")

    # -- url vs command for toml/json kinds (xplat S7 / apply S8 / uxdocs S4)
    @NEEDS_TOMLLIB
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
        oc.write_text(json.dumps({"mcp": {"velesdb-memory": {"type": "remote", "url": "https://x/mcp",
                                                         "oauth": False}}}), encoding="utf-8")
        self.assertEqual(mod.wizard_mcp_config.read_entry("opencode-mcp", oc).mode, "http")

    # -- non-dict JSON root never crashes (sec S10 / xplat S16)
    def test_non_dict_json_root_is_unreadable(self):
        home = self._home()
        cfg = home / ".cursor" / "mcp.json"
        cfg.parent.mkdir(parents=True)
        cfg.write_text("[1,2]", encoding="utf-8")
        with self.assertRaisesRegex(mod.wizard_mcp_config.Unreadable, "not an object"):
            mod.wizard_mcp_config.read_entry("cursor-json", cfg)

    # -- vibe config.toml detection + wiring (xplat S4)
    @NEEDS_TOMLLIB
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

    def _wire(self, cfg: Path, mode: str = "daemon", env: "dict | None" = None, kind: str = "codex-toml") -> str:
        harness = {"name": kind, "kind": kind, "config": str(cfg), "installed": True}
        return mod.wire_harness(harness, mode, "/bin/velesdb-memory", 18090, env or {}, dry=False)

    # -- codex TOML rewrite safe when old block contains '[' (xplat S8 / sec S9)
    @NEEDS_TOMLLIB
    def test_codex_toml_block_with_brackets_replaced_cleanly(self):
        home = self._home()
        cfg = home / ".codex" / "config.toml"
        cfg.parent.mkdir(parents=True)
        cfg.write_text('[mcp_servers.velesdb-memory]\ncommand = "/old"\nargs = ["--http"]\n\n[other]\nk = 1\n', encoding="utf-8")
        out = self._wire(cfg)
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
        with unittest.mock.patch.object(mod, "_on_disk", return_value=True):
            self.assertIn("wired", self._wire(cfg, "stdio", env))
        import tomllib
        entry = tomllib.loads(cfg.read_text(encoding="utf-8"))["mcp_servers"]["velesdb-memory"]
        self.assertEqual((entry["args"], entry["env"]), (["--x", 3], env))

    # -- atomic write hardening (apply S5 / supply S5 / sec S4)
    def test_a_rewrite_preserves_mode_and_backs_up(self):
        home = self._home()
        cfg = home / "mcp.json"
        cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        os.chmod(cfg, 0o600)
        self.assertIn("wired", self._wire(cfg, kind="cursor-json"))
        self.assertEqual(os.stat(cfg).st_mode & 0o777, 0o600)
        self.assertTrue(list(home.glob("mcp.json.velesdb-wizard.bak.*")))

    def test_a_rewrite_refuses_symlink_and_non_dict(self):
        home = self._home()
        target = home / "real.json"
        target.write_text("{}", encoding="utf-8")
        link = home / "link.json"
        link.symlink_to(target)
        self.assertIn("REFUSED", self._wire(link, kind="cursor-json"))
        self.assertEqual(target.read_text(encoding="utf-8"), "{}")
        bad = home / "bad.json"
        bad.write_text("[1]", encoding="utf-8")
        self.assertIn("REFUSED", self._wire(bad, kind="cursor-json"))
        self.assertEqual(bad.read_text(encoding="utf-8"), "[1]")

    # -- stdio wiring refused without a real binary (sec S1 / apply S3 / xplat S11)
    def test_stdio_wiring_refused_without_real_binary(self):
        home = self._home()
        cfg = home / ".cursor" / "mcp.json"
        cfg.parent.mkdir(parents=True)
        cfg.write_text('{"mcpServers": {}}', encoding="utf-8")
        h = {"name": "cursor", "kind": "cursor-json", "config": str(cfg), "velesdb_memory_entry": None, "installed": True}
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
            "harnesses": [{"name": "cursor", "kind": "cursor-json", "config": "/tmp/c.json", "velesdb_memory_entry": None, "installed": True}],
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
