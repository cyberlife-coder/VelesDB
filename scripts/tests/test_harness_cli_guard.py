"""Tests for the harness CLI guard (scripts/tests/harness_cli_guard.py) and
its installation for the whole scripts.tests package."""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import scripts.tests as tests_package
from scripts.tests.harness_cli_guard import ALLOWED, SCRIPTS, HarnessCliGuard, harness_clis

if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))
from velesdb_install_wizard import HARNESSES  # noqa: E402


def _flatten(suite: unittest.TestSuite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from _flatten(item)
        else:
            yield item


class HarnessCliGuardTests(unittest.TestCase):
    """The guard sits on PATH, so it records a harness CLI however a test
    starts it: through any subprocess API, a shell, or a script's child."""

    def test_every_way_of_starting_a_harness_cli_reaches_a_shim(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        script = Path(tmp.name) / "wire.sh"
        script.write_text("#!/bin/sh\nclaude --via-script\n", encoding="utf-8")
        attempts = (
            lambda: subprocess.run(["claude", "--via-run"], capture_output=True),
            lambda: subprocess.run("claude --via-shell", shell=True, capture_output=True),
            lambda: subprocess.Popen(["claude", "--via-popen"]).wait(),
            lambda: subprocess.call(["codex", "--via-call"]),
            lambda: os.system("claude --via-os-system"),
            lambda: subprocess.run(["bash", str(script)]),
            lambda: subprocess.check_call(["claude", "--via-check-call"]),
        )
        guard = HarnessCliGuard(["claude", "codex"])
        guard.install()
        try:
            for attempt in attempts[:-1]:
                attempt()
            with self.assertRaises(subprocess.CalledProcessError):
                attempts[-1]()
        finally:
            calls = guard.uninstall()
        self.assertEqual(calls, ["claude --via-run", "claude --via-shell", "claude --via-popen",
                                 "codex --via-call", "claude --via-os-system", "claude --via-script",
                                 "claude --via-check-call"])

    def test_the_package_guard_covers_every_harness_cli_the_wizard_knows(self):
        """This module opts into nothing: importing the package installed it."""
        clis = {h["cli"] for h in HARNESSES if h["cli"]}
        self.assertEqual(clis, set(harness_clis()))
        for cli in clis:
            self.assertEqual(Path(shutil.which(cli)).parent, tests_package.GUARD.bin_dir, cli)

    def test_node_is_allowed_by_name_and_is_no_harness_cli(self):
        """The plan's `node --version` is the one program outside the harness
        CLIs the wizard runs, allowed explicitly: no shim stands for it."""
        self.assertEqual(set(ALLOWED), {"node"})
        self.assertFalse(set(ALLOWED) & harness_clis())
        self.assertFalse((tests_package.GUARD.bin_dir / "node").exists())

    def test_a_discover_run_ends_with_the_guard_check(self):
        suite = tests_package.load_tests(unittest.TestLoader(), unittest.TestSuite(), "test_harness_cli_guard.py")
        flat = list(_flatten(suite))
        self.assertIsInstance(flat[-1], tests_package.GuardCheck)
        self.assertTrue(any(isinstance(t, HarnessCliGuardTests) for t in flat[:-1]))

    def test_a_reached_shim_fails_the_module_naming_the_command(self):
        guard = HarnessCliGuard(["claude"])
        guard.install()
        shims = str(guard.bin_dir)
        subprocess.run(["claude", "mcp", "list"], capture_output=True)
        with self.assertRaisesRegex(AssertionError, "claude mcp list"):
            guard.tear_down()
        self.assertNotIn(shims, os.environ["PATH"])
        self.assertFalse(Path(shims).exists())


if __name__ == "__main__":
    unittest.main()
