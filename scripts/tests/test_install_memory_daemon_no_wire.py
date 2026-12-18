"""The install wizard is the only writer of client configs: it runs the daemon
installer with `--no-wire` (`-NoWire`), and the real installer, so told,
wires no client at all — no harness CLI is run, no client config is written.

These run the real scripts in a recording fake environment: a scratch HOME,
and fake `claude`, `codex`, `node` and `npx` first on PATH that log every
call."""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.test_install_memory_daemon import POWERSHELL_INSTALLER, REPO_ROOT, SHELL_INSTALLER, InstallerHarness
from scripts.tests.wizard_test_support import (
    SCRATCH, wizard_binary, wizard_bridge, wizard_entries, wizard_harnesses, wizard_write,
)

setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave  # the shared scratch HOME

CLIENTS = ("claude-code", "codex", "claude-desktop", "windsurf", "devin")
#: The daemon steps main() runs before wiring, stubbed: no build, no service.
DAEMON_STEPS = ("preflight", "resolve_embedder", "resolve_ttl", "setup_ollama", "install_from_release",
                "build_daemon", "setup_daemon")
#: The same steps in the PowerShell installer's Main.
PS_DAEMON_STEPS = ("Invoke-Preflight", "Resolve-Embedder", "Resolve-Ttl", "Initialize-Ollama", "Install-FromRelease",
                   "Build-Daemon")


class NoWireInstallerTests(InstallerHarness):
    def setUp(self) -> None:
        super().setUp()
        self.calls = self.root / "calls.log"
        for name in ("claude", "codex", "node", "npx"):
            self._write_executable(name, f'#!/bin/sh\nprintf "{name} %s\\n" "$*" >> "{self.calls}"\nexit 0\n')

    def assertNoClientTouched(self, result: subprocess.CompletedProcess, flag: str = "--no-wire") -> None:
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertFalse(self.calls.exists(), self.calls.read_text() if self.calls.exists() else "")
        written = [str(p.relative_to(self.root)) for p in self.root.rglob("*")
                   if p.is_file() and p.parent != self.fake_bin and p != self.calls]
        self.assertEqual(written, [])
        for client in CLIENTS:
            self.assertIn(f"{client}: skipped ({flag})", result.stdout)

    def _run(self, argv: "list[str]") -> subprocess.CompletedProcess:
        return subprocess.run(argv, cwd=REPO_ROOT, env=self.environment(), text=True, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, timeout=60, check=False)

    def test_the_install_path_wires_no_client(self) -> None:
        """The real main(), its daemon steps stubbed: every wire step it runs
        writes nothing."""
        stubs = "; ".join(f"{step}() {{ :; }}" for step in DAEMON_STEPS)
        # sourced with $0 left to bash, the installer defines its functions without running main
        script = f'source "$1" --from-release --no-wire; {stubs}; main'
        self.assertNoClientTouched(self._run(["bash", "-c", script, "bash", str(SHELL_INSTALLER)]))

    def test_the_powershell_install_path_wires_no_client(self) -> None:
        """The real Main, its daemon steps stubbed after their definitions
        (a copy of the script, beside the fakes): every wire step it runs
        under -NoWire writes nothing."""
        text = POWERSHELL_INSTALLER.read_text(encoding="utf-8").rstrip()
        self.assertTrue(text.endswith("\nMain"), text[-80:])
        stubs = "".join(f"function {step} {{ }}\n" for step in PS_DAEMON_STEPS)
        stubbed = self.fake_bin / POWERSHELL_INSTALLER.name
        stubbed.write_text(f"{text[:-len('Main')]}{stubs}function Set-Daemon {{ $script:DaemonAlreadyRunning = $true }}\n"
                           "Main\n", encoding="utf-8")
        quoted = str(stubbed).replace("'", "''")
        result = self.run_pwsh(f"& '{quoted}' -FromRelease -NoWire", self.environment())
        self.assertNoClientTouched(result, "-NoWire")

    def assertRefusedUntouched(self, result: subprocess.CompletedProcess, contradiction: str) -> None:
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(contradiction, result.stdout)
        self.assertFalse(self.calls.exists(), self.calls.read_text() if self.calls.exists() else "")
        written = [p for p in self.root.rglob("*") if p.is_file() and p.parent != self.fake_bin]
        self.assertEqual(written, [])

    def test_no_wire_with_uninstall_or_wire_only_is_refused_as_contradictory(self) -> None:
        """--uninstall removes the client wiring and --wire-only does nothing
        but wire: with --no-wire, either is a contradiction, refused before
        any step."""
        for other in ("--uninstall", "--wire-only"):
            with self.subTest(other=other):
                result = self._run(["bash", str(SHELL_INSTALLER), "--no-wire", other, "--skip-ca-trust"])
                self.assertRefusedUntouched(result, f"--no-wire contradicts {other}")

    def test_the_powershell_installer_refuses_the_same_contradictions(self) -> None:
        quoted = str(POWERSHELL_INSTALLER).replace("'", "''")
        for other in ("-Uninstall", "-WireOnly"):
            with self.subTest(other=other):
                result = self.run_pwsh(f"& '{quoted}' -NoWire {other} -SkipCaTrust", self.environment())
                self.assertRefusedUntouched(result, f"-NoWire contradicts {other}")



class WizardEntryContractTests(InstallerHarness):
    """One rule, two languages: for every client the shell installer wires
    from a config file, the wizard writes the installer's document — Claude
    Desktop's mcp-remote bridge, Windsurf's `serverUrl`, Devin's transport in
    mcp_config.json — for the same port, with the same npx, node and CA."""

    CONFIGS = {"claude-desktop": "Library/Application Support/Claude/claude_desktop_config.json",
               "windsurf": ".codeium/windsurf/mcp_config.json", "devin": ".config/devin/mcp_config.json"}

    @staticmethod
    def skipped_clients() -> "list[str]":
        return ["claude-code", "codex"]

    def test_the_wizard_writes_the_installer_s_entry_client_by_client(self) -> None:
        if shutil.which("jq") is None or os.name == "nt":
            self.skipTest("the shell installer needs bash and jq")
        self._write_executable("npx", "#!/bin/sh\nexit 99\n")
        self._write_fake_node("node")
        for rel in self.CONFIGS.values():
            (self.home / rel).parent.mkdir(parents=True, exist_ok=True)
        result = self.run_shell(self.environment())
        self.assertEqual(result.returncode, 0, result.stdout)
        kinds = {h["name"]: h["kind"] for h in wizard_harnesses.HARNESSES}
        with unittest.mock.patch.dict(os.environ, self.environment()):
            target = wizard_write.wire_target("daemon", 18090, [{"kind": kinds[name]} for name in self.CONFIGS])
            for name, rel in self.CONFIGS.items():
                with self.subTest(client=name):
                    wizard = wizard_entries.rewrite(kinds[name], self.root / "absent" / name, target)
                    installer = (self.home / rel).read_text(encoding="utf-8")
                    self.assertEqual(json.loads(wizard), json.loads(installer))

    def test_both_move_devin_s_entry_out_of_config_json_alike(self) -> None:
        """Devin moves config.json's `mcpServers` to mcp_config.json at
        startup: both writers write mcp_config.json and remove their entry
        left in config.json, every other byte of meaning kept — the same two
        documents."""
        if shutil.which("jq") is None or os.name == "nt":
            self.skipTest("the shell installer needs bash and jq")
        legacy = {"version": 1, "hooks": {"SessionStart": []},
                  "mcpServers": {"velesdb-memory": {"command": "/old"}, "other": {"command": "o"}}}
        wizard_home = self.root / "wizard-home"
        for home in (self.home, wizard_home):
            (home / ".config" / "devin").mkdir(parents=True)
            (home / ".config" / "devin" / "config.json").write_text(json.dumps(legacy), encoding="utf-8")
        result = self.run_shell(self.environment())
        self.assertEqual(result.returncode, 0, result.stdout)
        devin = next(h for h in wizard_harnesses.detect_harnesses(wizard_home, "linux", scan_cli=False) if h["name"] == "devin")
        self.assertIn("devin: wired http", wizard_write.wire_harness(devin, "daemon", None, 18090, {}, dry=False))
        for name in ("mcp_config.json", "config.json"):
            with self.subTest(document=name):
                installer = json.loads((self.home / ".config" / "devin" / name).read_text(encoding="utf-8"))
                wizard = json.loads((wizard_home / ".config" / "devin" / name).read_text(encoding="utf-8"))
                self.assertEqual(wizard, installer)
        self.assertNotIn("velesdb-memory", installer["mcpServers"])

    def test_both_installers_pin_the_bridge_the_wizard_writes(self) -> None:
        pinned = wizard_bridge.MCP_REMOTE
        self.assertIn(f'"{pinned}"', SHELL_INSTALLER.read_text(encoding="utf-8"))
        self.assertIn(f"'{pinned}'", POWERSHELL_INSTALLER.read_text(encoding="utf-8"))

class WizardRunsTheInstallerWithoutWiringTests(unittest.TestCase):
    def test_both_installers_are_told_to_wire_nothing(self):
        store = Path("/s")
        cmd = wizard_binary.daemon_installer_cmd({"os": "linux", "arch": "x86_64"}, 18090, store, yes=False, from_release=True)
        self.assertIn("--no-wire", cmd)
        with unittest.mock.patch.object(shutil, "which", return_value="/usr/bin/pwsh"):
            cmd = wizard_binary.daemon_installer_cmd({"os": "windows", "arch": "x86_64"}, 18090, store, yes=False,
                                           from_release=True)
        self.assertIn("-NoWire", cmd)


if __name__ == "__main__":
    unittest.main()
