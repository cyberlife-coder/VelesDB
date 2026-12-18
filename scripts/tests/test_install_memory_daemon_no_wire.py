"""The install wizard is the only writer of client configs: it runs the daemon
installer with `--no-wire` (`-NoWire`), and the real installer, so told,
wires no client at all — no harness CLI is run, no client config is written.

These run the real scripts in a recording fake environment: a scratch HOME,
and fake `claude`, `codex`, `node` and `npx` first on PATH that log every
call."""

from __future__ import annotations

import subprocess
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.test_install_memory_daemon import POWERSHELL_INSTALLER, REPO_ROOT, SHELL_INSTALLER, InstallerHarness
from scripts.tests.wizard_test_support import mod

CLIENTS = ("claude-code", "codex", "claude-desktop", "windsurf", "devin")
#: The daemon steps main() runs before wiring, stubbed: no build, no service.
DAEMON_STEPS = ("preflight", "resolve_embedder", "resolve_ttl", "setup_ollama", "install_from_release",
                "build_daemon", "setup_daemon")


class NoWireInstallerTests(InstallerHarness):
    def setUp(self) -> None:
        super().setUp()
        self.calls = self.root / "calls.log"
        for name in ("claude", "codex", "node", "npx"):
            self._write_executable(name, f'#!/bin/sh\nprintf "{name} %s\\n" "$*" >> "{self.calls}"\nexit 0\n')

    def assertNoClientTouched(self, result: subprocess.CompletedProcess) -> None:
        self.assertEqual(result.returncode, 0, result.stdout)
        self.assertFalse(self.calls.exists(), self.calls.read_text() if self.calls.exists() else "")
        written = [str(p.relative_to(self.root)) for p in self.root.rglob("*")
                   if p.is_file() and p.parent != self.fake_bin and p != self.calls]
        self.assertEqual(written, [])
        for client in CLIENTS:
            self.assertIn(f"{client}: skipped (--no-wire)", result.stdout)

    def _run(self, argv: "list[str]") -> subprocess.CompletedProcess:
        return subprocess.run(argv, cwd=REPO_ROOT, env=self.environment(), text=True, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, timeout=60, check=False)

    def test_the_wire_only_path_wires_no_client(self) -> None:
        self.assertNoClientTouched(self._run(["bash", str(SHELL_INSTALLER), "--wire-only", "--skip-ca-trust",
                                              "--no-wire"]))

    def test_the_install_path_wires_no_client(self) -> None:
        """The real main(), its daemon steps stubbed: every wire step it runs
        writes nothing."""
        stubs = "; ".join(f"{step}() {{ :; }}" for step in DAEMON_STEPS)
        # sourced with $0 left to bash, the installer defines its functions without running main
        script = f'source "$1" --from-release --no-wire; {stubs}; main'
        self.assertNoClientTouched(self._run(["bash", "-c", script, "bash", str(SHELL_INSTALLER)]))

    def test_the_powershell_installer_wires_no_client(self) -> None:
        quoted = str(POWERSHELL_INSTALLER).replace("'", "''")
        result = self.run_pwsh(f"& '{quoted}' -WireOnly -SkipCaTrust -NoWire", self.environment())
        self.assertNoClientTouched(result)


class WizardRunsTheInstallerWithoutWiringTests(unittest.TestCase):
    def test_both_installers_are_told_to_wire_nothing(self):
        store = Path("/s")
        cmd = mod.daemon_installer_cmd({"os": "linux", "arch": "x86_64"}, 18090, store, yes=False, from_release=True)
        self.assertIn("--no-wire", cmd)
        with unittest.mock.patch.object(mod.shutil, "which", return_value="/usr/bin/pwsh"):
            cmd = mod.daemon_installer_cmd({"os": "windows", "arch": "x86_64"}, 18090, store, yes=False,
                                           from_release=True)
        self.assertIn("-NoWire", cmd)


if __name__ == "__main__":
    unittest.main()
