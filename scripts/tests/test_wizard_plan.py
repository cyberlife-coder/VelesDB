"""Install wizard tests: the plan — the mode proposed, the lock, and the action
planned for each harness."""

from __future__ import annotations

import contextlib
import io
import json
import os
import tempfile
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.wizard_test_support import SCRATCH, mod, NEEDS_TOMLLIB

setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave  # the shared scratch HOME


def BRIDGE(url: str) -> dict:  # noqa: N802  (a fixture, named as the entry it is)
    """Claude Desktop's mcp-remote bridge to URL, as install-memory-daemon writes it."""
    return {"command": "/usr/local/bin/npx", "args": ["-y", "mcp-remote@0.1.38", url, "--transport", "http-only"],
            "env": {"NODE_EXTRA_CA_CERTS": "/h/.velesdb-memory-tls/ca-cert.pem", "PATH": "/usr/local/bin:/usr/bin:/bin"}}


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
        """Each client's own http entry, as install-memory-daemon or the wizard writes it."""
        servers = {".cursor/mcp.json": {"url": url}, ".claude.json": {"type": "http", "url": url},
                   ".codeium/windsurf/mcp_config.json": {"serverUrl": url},
                   ".config/devin/mcp_config.json": {"url": url, "transport": "http"},
                   ".cline/data/settings/cline_mcp_settings.json":
                       {"type": "streamableHttp", "url": url},
                   ".config/Claude/claude_desktop_config.json": BRIDGE(url)}
        for rel, server in servers.items():
            self._write(rel, json.dumps({"mcpServers": {"velesdb-memory": server}}))
        self._write(".config/zed/settings.json", json.dumps({"context_servers": {"velesdb-memory": {"url": url}}}))
        self._write(".config/opencode/opencode.json",
                    json.dumps({"mcp": {"velesdb-memory": {"type": "remote", "url": url, "oauth": False}}}))
        self._write(".codex/config.toml", f'[mcp_servers.velesdb-memory]\nurl = "{url}"\n')
        self._write(".vibe/config.toml", f'mcp_servers = [ {{ name = "velesdb-memory", url = "{url}" }} ]\n')

    def _plan(self, port: int) -> dict:
        claude_only = lambda cli: "/usr/bin/claude" if cli == "claude" else None  # noqa: E731
        bridge = mod.wizard_bridge.Bridge("/usr/local/bin/npx", {"NODE_EXTRA_CA_CERTS": "/h/ca-cert.pem"})
        with unittest.mock.patch.object(mod.shutil, "which", side_effect=claude_only), \
             unittest.mock.patch.object(mod, "desktop_bridge", return_value=bridge):
            return mod.build_plan(self.home, self.home / "store", "daemon", port)

    @NEEDS_TOMLLIB
    def test_the_reader_returns_the_entry_url_for_every_layout(self):
        self._every_harness_on(self.OLD)
        plan = self._plan(18090)
        urls = {h["name"]: h["velesdb_memory_url"] for h in plan["harnesses"] if h["installed"]}
        self.assertEqual(set(urls.values()), {self.OLD}, urls)
        self.assertEqual(len(urls), 10)

    @NEEDS_TOMLLIB
    def test_a_port_change_rewires_every_harness_and_the_same_port_touches_none(self):
        self._every_harness_on(self.OLD)
        wires = [a["harness"] for a in self._plan(18091)["actions"] if a["step"] == "wire"]
        self.assertEqual(len(wires), 10, wires)
        self.assertEqual([a for a in self._plan(18090)["actions"] if a["step"] == "wire"], [])

    @NEEDS_TOMLLIB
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

    def test_an_sse_entry_is_rewired_to_streamable_http_whatever_its_url(self):
        cfg = self._write(".cursor/mcp.json", "{}")
        for url in (self.NEW, self.NEW.replace("/mcp", "/sse")):
            with self.subTest(url):
                cfg.write_text(json.dumps({"mcpServers": {"velesdb-memory": {"type": "sse", "url": url}}}),
                               encoding="utf-8")
                plan = self._plan(18091)
                cursor = next(h for h in plan["harnesses"] if h["name"] == "cursor")
                wire = next(a for a in plan["actions"] if a.get("harness") == "cursor")
                self.assertEqual((cursor["velesdb_memory_entry"], wire["from"], wire["to"]), ("sse", "sse", "http"))
                self.assertEqual(mod._action_line(wire), f"wire: cursor sse ({url})->http ({self.NEW})")

    def test_apply_rewires_the_entry_on_another_port_and_leaves_this_one(self):
        old = self._write(".cursor/mcp.json", json.dumps({"mcpServers": {"velesdb-memory": {"url": self.OLD}}}))
        same = self._write(".codeium/windsurf/mcp_config.json",
                           json.dumps({"mcpServers": {"velesdb-memory": {"serverUrl": self.NEW}}}))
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


    DESKTOP = ".config/Claude/claude_desktop_config.json"

    def _desktop_plan(self, server: dict, bridge: object) -> "tuple[dict, list[dict]]":
        self._write(self.DESKTOP, json.dumps({"mcpServers": {"velesdb-memory": server}}))
        with unittest.mock.patch.object(mod, "desktop_bridge", return_value=bridge):
            plan = mod.build_plan(self.home, self.home / "store", "daemon", 18091, scan_cli=False)
        desktop = next(h for h in plan["harnesses"] if h["name"] == "claude-desktop")
        return desktop, [a for a in plan["actions"] if a.get("harness") == "claude-desktop"]

    def test_a_desktop_bridge_to_this_daemon_is_wired_and_never_replaced(self):
        desktop, actions = self._desktop_plan(BRIDGE(self.NEW), mod.wizard_bridge.NO_NODE)
        self.assertEqual((desktop["velesdb_memory_entry"], desktop["velesdb_memory_url"]), ("http", self.NEW))
        self.assertEqual(actions, [])

    def test_a_url_claude_desktop_never_reads_is_rewired_to_the_bridge(self):
        bridge = mod.wizard_bridge.Bridge("/usr/local/bin/npx", {"NODE_EXTRA_CA_CERTS": "/h/ca-cert.pem"})
        _, actions = self._desktop_plan({"type": "http", "url": self.NEW}, bridge)
        self.assertEqual(mod._action_line(actions[0]), f"wire: claude-desktop unread-url ({self.NEW})->http ({self.NEW})")

    def test_claude_desktop_without_node_is_planned_as_a_skip_with_the_reason(self):
        _, actions = self._desktop_plan({"type": "http", "url": self.NEW}, mod.wizard_bridge.NO_NODE)
        self.assertEqual(actions, [{"step": "skip", "harness": "claude-desktop", "detail": mod.wizard_bridge.NO_NODE}])
    @unittest.skipIf(os.name == "nt", "a POSIX fake node")
    def test_node_runs_once_per_plan_and_the_plan_shows_the_check(self):
        """Claude Desktop's bridge needs Node.js: the plan runs `node
        --version` once, shows that check, and apply wires with the bridge
        the plan resolved instead of running node again."""
        fake = self.home / "fake-node"
        fake.mkdir()
        log = fake / "calls.log"
        for name in ("node", "npx"):
            exe = fake / name
            exe.write_text(f'#!/bin/sh\necho "{name} $*" >> "{log}"\necho v20.18.1\n', encoding="utf-8")
            exe.chmod(0o755)
        self._write(self.DESKTOP, json.dumps({"mcpServers": {}}))
        out = io.StringIO()
        with unittest.mock.patch.dict(os.environ, {"PATH": f"{fake}{os.pathsep}{os.environ['PATH']}"}):
            plan = mod.build_plan(self.home, self.home / "store", "daemon", 18091, scan_cli=False)
            with contextlib.redirect_stdout(out):
                mod.print_plan(plan)
            statuses = mod._wire_planned(plan, None, {}, dry=True)
        self.assertEqual(log.read_text(encoding="utf-8").splitlines(), ["node --version"])
        self.assertIn(f"Vérifié: claude-desktop: `{fake / 'node'} --version` gave v20.18.1", out.getvalue())
        self.assertIn(f"claude-desktop: would update {self.home / self.DESKTOP} (http)", statuses)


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


class FakeTools:
    """The programs on PATH and what each prints: `which` finds the names
    given, `run` answers by program and records every command line."""

    def __init__(self, outputs: "dict[str, object]", returncode: int = 0):
        self.outputs, self.returncode, self.ran = outputs, returncode, []

    def which(self, name: str) -> "str | None":
        return f"/bin/{name}" if name in self.outputs else None

    def run(self, argv, **_kwargs):
        self.ran.append(argv)
        out = self.outputs[Path(argv[0]).name]
        if isinstance(out, Exception):
            raise out
        return mod.subprocess.CompletedProcess(argv, self.returncode, stdout=out, stderr="")

    @contextlib.contextmanager
    def on_path(self):
        with unittest.mock.patch.object(mod.shutil, "which", side_effect=self.which), \
             unittest.mock.patch.object(mod.subprocess, "run", side_effect=self.run):
            yield self


class LockHolderTests(unittest.TestCase):
    """Who holds the store lock: lsof, then fuser, then pgrep on POSIX."""

    LOCK = Path("/s/velesdb.lock")

    def holder(self, outputs: "dict[str, object]") -> "tuple[object, list]":
        with FakeTools(outputs).on_path() as tools:
            return mod._lock_holder(self.LOCK), tools.ran

    def test_lsof_names_the_pid_and_ps_its_command(self):
        found, ran = self.holder({"lsof": "4242\n", "fuser": "1", "ps": "velesdb-memory --store /s\n"})
        self.assertEqual(found, (4242, "velesdb-memory --store /s"))
        self.assertEqual(ran, [["lsof", "-t", str(self.LOCK)], ["ps", "-o", "args=", "-p", "4242"]])

    def test_fuser_answers_when_lsof_is_missing(self):
        found, ran = self.holder({"fuser": " 4243 4244", "ps": ""})
        self.assertEqual(found, (4243, None))
        self.assertEqual(ran[0], ["fuser", str(self.LOCK)])

    def test_words_that_are_no_pid_are_skipped(self):
        self.assertEqual(self.holder({"lsof": "p x 12", "ps": "vm"})[0], (12, "vm"))

    def test_a_tool_that_fails_gives_way_to_the_next(self):
        found, ran = self.holder({"lsof": mod.subprocess.TimeoutExpired("lsof", 5), "fuser": "7", "ps": "vm"})
        self.assertEqual(found, (7, "vm"))
        self.assertEqual([argv[0] for argv in ran], ["lsof", "fuser", "ps"])

    def test_pgrep_names_any_live_velesdb_memory_when_no_tool_names_a_pid(self):
        found, ran = self.holder({"lsof": "", "fuser": "", "pgrep": "77 velesdb-memory --port 1\n88 other\n"})
        self.assertEqual(found, (77, "77 velesdb-memory --port 1"))
        self.assertEqual(ran[-1], ["pgrep", "-af", "velesdb-memory"])

    def test_no_holder_found(self):
        self.assertEqual(self.holder({"pgrep": ""})[0], (None, None))
        self.assertEqual(self.holder({"pgrep": "x velesdb-memory"})[0], (None, None))
        self.assertEqual(self.holder({"pgrep": mod.subprocess.SubprocessError()})[0], (None, None))
        self.assertEqual(self.holder({}), ((None, None), []))

    def test_windows_asks_its_own_tools(self):
        with unittest.mock.patch.object(mod.sys, "platform", "win32"), \
             unittest.mock.patch.object(mod, "_lock_holder_windows", return_value=(5, "vm.exe")) as windows:
            self.assertEqual(mod._lock_holder(self.LOCK), (5, "vm.exe"))
        windows.assert_called_once_with()


class WindowsLockHolderTests(unittest.TestCase):
    """Who holds the store lock on Windows: PowerShell's process list, then
    tasklist."""

    CIM = json.dumps({"ProcessId": 900, "CommandLine": "C:\\vm\\velesdb-memory.exe --store C:\\s"})
    TASKLIST = '"velesdb-memory.exe","1234","Console","1","10,000 K"\r\n'

    def holder(self, outputs: "dict[str, object]", returncode: int = 0) -> "tuple[object, list]":
        with FakeTools(outputs, returncode).on_path() as tools:
            return mod._lock_holder_windows(), tools.ran

    def test_powershell_names_the_pid_and_command_line(self):
        found, ran = self.holder({"pwsh": self.CIM, "tasklist": self.TASKLIST})
        self.assertEqual(found, (900, "C:\\vm\\velesdb-memory.exe --store C:\\s"))
        self.assertEqual(len(ran), 1)
        self.assertEqual(ran[0][:3], ["/bin/pwsh", "-NoProfile", "-Command"])
        self.assertIn("Win32_Process", ran[0][3])

    def test_pwsh_is_preferred_to_windows_powershell(self):
        self.assertEqual(self.holder({"powershell": self.CIM, "pwsh": self.CIM})[1][0][0], "/bin/pwsh")
        self.assertEqual(self.holder({"powershell": self.CIM})[1][0][0], "/bin/powershell")

    def test_tasklist_answers_when_powershell_does_not(self):
        nameless = json.dumps({"ProcessId": 900, "CommandLine": None})
        for answer in ("", "not json", nameless, json.dumps({"ProcessId": 0, "CommandLine": "vm"}),
                       json.dumps({"ProcessId": "x", "CommandLine": "vm"}), mod.subprocess.TimeoutExpired("pwsh", 15)):
            with self.subTest(answer=answer):
                found, ran = self.holder({"pwsh": answer, "tasklist": self.TASKLIST})
                self.assertEqual(found, (1234, "velesdb-memory.exe"))
                self.assertEqual(ran[-1], ["tasklist", "/FI", "IMAGENAME eq velesdb-memory*.exe", "/FO", "CSV", "/NH"])

    def test_a_failed_powershell_gives_way_to_tasklist(self):
        self.assertEqual(self.holder({"pwsh": self.CIM, "tasklist": self.TASKLIST}, returncode=1)[0],
                         (1234, "velesdb-memory.exe"))

    def test_tasklist_rows_without_a_pid_are_skipped(self):
        rows = ('INFO: No tasks are running which match the specified criteria.\r\n'
                '"velesdb-memory.exe","N/A"\r\n"VELESDB-MEMORY-2.EXE","77","Console"\r\n')
        self.assertEqual(self.holder({"tasklist": rows})[0], (77, "VELESDB-MEMORY-2.EXE"))

    def test_no_holder_found(self):
        self.assertEqual(self.holder({"tasklist": "INFO: No tasks\r\n"})[0], (None, None))
        self.assertEqual(self.holder({"tasklist": mod.subprocess.SubprocessError()})[0], (None, None))
        self.assertEqual(self.holder({}), ((None, None), []))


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
            "harnesses": [{"name": "cursor", "kind": "cursor-json", "config": str(self.cfg),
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

    def test_windows_runs_the_installer_with_pwsh_only(self):
        """install-memory-daemon.ps1 needs PowerShell 7+ (`#Requires -Version
        7.0`): Windows PowerShell 5.1 is never the fallback."""
        plat, store = {"os": "windows", "arch": "x86_64"}, self.home / "s"
        found = {"powershell": "C:/Windows/powershell.exe"}
        with unittest.mock.patch.object(mod.shutil, "which", side_effect=found.get):
            self.assertIsNone(mod.daemon_installer_cmd(plat, 18090, store, yes=True, from_release=True))
            self.assertEqual(mod.run_daemon_installer(plat, 18090, store, yes=True)[1],
                             "pwsh (PowerShell 7+) not found for install-memory-daemon.ps1 — "
                             "Windows PowerShell 5.1 cannot run it")
        found["pwsh"] = "C:/pwsh/pwsh.exe"
        with unittest.mock.patch.object(mod.shutil, "which", side_effect=found.get):
            self.assertEqual(mod.daemon_installer_cmd(plat, 18090, store, yes=True, from_release=True)[0],
                             "C:/pwsh/pwsh.exe")

    def test_successful_daemon_apply_reports_no_failure(self):
        plan = {**self.plan, "proposed_mode": "daemon"}
        with unittest.mock.patch.object(mod, "run_daemon_installer", return_value=(True, "/health: HTTP 200")):
            statuses = mod.apply_plan(plan, dry=False)
        self.assertFalse(mod._statuses_failed(statuses), statuses)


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
        harness = {"name": "cursor", "kind": "cursor-json", "config": str(cfg), "velesdb_memory_entry": "stdio", "installed": True}
        mod.wire_harness(harness, "daemon", "/bin/velesdb-memory", 18090, mod.server_env(home / "store", mod.wizard_embedder.HASH), dry=False)
        servers = json.loads(cfg.read_text(encoding="utf-8"))["mcpServers"]
        self.assertEqual(list(servers).count("velesdb-memory"), 1)
        self.assertNotIn("command", servers["velesdb-memory"])



class PlanTimeRewriteTests(unittest.TestCase):
    """The writer's verdict is the plan's: detection rewrites each config for
    the planned target, dry and in memory, so a config the writer would not
    rewrite is a planned skip, and apply meets nothing the plan did not show."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.zed = self.home / ".config" / "zed" / "settings.json"
        self.zed.parent.mkdir(parents=True)
        self.zed_text = '{"context_servers": {"velesdb-memory": {"url": "a"}, "velesdb-memory": {"url": "b"}}}'
        self.zed.write_text(self.zed_text, encoding="utf-8")
        (self.home / ".cursor").mkdir()
        (self.home / ".cursor" / "mcp.json").write_text('{"mcpServers": {}}', encoding="utf-8")

    def _plan(self) -> dict:
        return mod.build_plan(self.home, self.home / "store", "daemon", 18090, scan_cli=False)

    def test_a_config_the_writer_cannot_rewrite_is_a_planned_skip(self):
        actions = {a.get("harness"): a for a in self._plan()["actions"] if a.get("harness")}
        self.assertEqual(actions["zed"]["step"], "skip")
        self.assertIn("written 2 times", actions["zed"]["detail"])
        self.assertEqual(actions["cursor"]["step"], "wire")

    def test_apply_skips_what_the_plan_skipped_and_wires_the_others(self):
        plan = self._plan()
        with unittest.mock.patch.object(mod, "run_daemon_installer", return_value=(True, "/health: HTTP 200")), \
             unittest.mock.patch.object(mod, "install_skills", return_value=[]), \
             unittest.mock.patch.object(mod, "install_hooks", return_value=[]):
            statuses = mod.apply_plan(plan, dry=False)
        self.assertIn("zed: skipped — ", "\n".join(statuses))
        self.assertIn("cursor: wired http", "\n".join(statuses))
        self.assertFalse(mod._statuses_failed(statuses), statuses)
        self.assertEqual(self.zed.read_text(encoding="utf-8"), self.zed_text)



class CmdShimRefusalTests(unittest.TestCase):
    """A `claude.cmd` shim runs through cmd.exe, which mangles % & ^ | < > " !:
    the plan refuses Claude Code by name when a value apply would pass it
    holds one (the store path, the binary path, the user's variables and
    arguments), with the same function apply uses, so apply never meets a
    refusal the plan did not show."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        (self.home / ".claude.json").write_text("{}", encoding="utf-8")
        self.binary = self.home / "bin" / "velesdb-memory"

    def _plan(self, store: Path, mode: str = "stdio") -> dict:
        shim = lambda cli: "C:/npm/claude.cmd" if cli == "claude" else None  # noqa: E731
        with unittest.mock.patch.object(mod.shutil, "which", side_effect=shim), \
             unittest.mock.patch.object(mod, "find_binary", return_value=self.binary):
            return mod.build_plan(self.home, store, mode, 18090, scan_cli=False)

    def _claude_action(self, plan: dict) -> "dict | None":
        return next((a for a in plan["actions"] if a.get("harness") == "claude-code"), None)

    def test_the_plan_refuses_claude_code_for_a_store_path_cmd_exe_would_mangle(self):
        plan = self._plan(self.home / "a&b")
        action = self._claude_action(plan)
        self.assertEqual(action["step"], "refuse")
        self.assertIn("variable VELESDB_MEMORY_PATH holds a cmd.exe metacharacter", action["detail"])
        self.assertIn("claude.exe", action["detail"])
        with unittest.mock.patch.object(mod.subprocess, "run") as run, \
             unittest.mock.patch.object(mod.wizard_claude, "_run_cli") as cli:
            statuses = mod.apply_plan(plan, dry=False)
        run.assert_not_called()
        cli.assert_not_called()
        self.assertTrue(statuses[0].startswith("claude-code: REFUSED — variable VELESDB_MEMORY_PATH holds a "),
                        statuses)

    def test_the_binary_path_apply_would_pass_is_checked_too(self):
        self.binary = self.home / "x%y" / "velesdb-memory"
        action = self._claude_action(self._plan(self.home / "store"))
        self.assertEqual(action["step"], "refuse")
        self.assertIn("the binary path holds a cmd.exe metacharacter", action["detail"])

    def test_a_clean_store_or_the_daemon_url_is_planned_as_a_wiring(self):
        self.assertEqual(self._claude_action(self._plan(self.home / "store"))["step"], "wire")
        self.assertEqual(self._claude_action(self._plan(self.home / "a&b", "daemon"))["step"], "wire")


class PlannedCreateTests(unittest.TestCase):
    """A harness found by its CLI, with no config file yet: the plan says
    where its config is created, and apply creates it there, in every
    format. Plan and apply agree end to end: a re-plan finds them wired."""

    CLIS = ("codex", "cursor", "zed", "opencode", "devin", "vibe")
    URL = "https://127.0.0.1:18090/mcp"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)

    def _plan(self) -> dict:
        on_path = lambda cli: f"/usr/bin/{cli}" if cli in self.CLIS else None  # noqa: E731
        with unittest.mock.patch.object(mod.shutil, "which", side_effect=on_path):
            return mod.build_plan(self.home, self.home / "store", "daemon", 18090)

    @NEEDS_TOMLLIB
    def test_detect_plan_apply_creates_each_default_config(self):
        plan = self._plan()
        creates = {a["harness"]: a for a in plan["actions"] if a["step"] == "create"}
        self.assertEqual(set(creates), set(self.CLIS))
        self.assertEqual(Path(creates["zed"]["path"]), self.home / ".config" / "zed" / "settings.json")
        self.assertIn("create: zed absent->http", mod._action_line(creates["zed"]))
        with unittest.mock.patch.object(mod, "run_daemon_installer", return_value=(True, "/health: HTTP 200")), \
             unittest.mock.patch.object(mod, "install_skills", return_value=[]), \
             unittest.mock.patch.object(mod, "install_hooks", return_value=[]):
            statuses = mod.apply_plan(plan, dry=False)
        self.assertFalse(mod._statuses_failed(statuses), statuses)
        for name, action in creates.items():
            with self.subTest(harness=name):
                self.assertIn(f"{name}: wired http ({action['path']})", statuses)
                self.assertTrue(Path(action["path"]).is_file())
        replanned = [a for a in self._plan()["actions"] if a.get("harness")]
        self.assertEqual(replanned, [])

    def test_the_default_config_path_follows_the_os(self):
        zed = next(h for h in mod.HARNESSES if h["name"] == "zed")
        windows = self.home / "AppData" / "Roaming" / "Zed" / "settings.json"
        self.assertEqual(mod.default_config(zed, self.home, "windows"), windows)
        self.assertEqual(mod.default_config(zed, self.home, "linux"), self.home / ".config" / "zed" / "settings.json")


if __name__ == "__main__":
    unittest.main()
