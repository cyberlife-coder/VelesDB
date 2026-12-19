"""Tests of the scripts under scripts/.

Every test module here runs with the harness CLI guard first on PATH
(harness_cli_guard): it is installed once, when this package is imported,
before any of its modules is, so no module has to opt in. A shim exits 97, so
a test that reaches one fails on its own, and a discover run ends with
GuardCheck, which fails naming every command that reached a shim. A test that
expects a harness CLI puts its own fake earlier on PATH; one that builds a
PATH from scratch adds GUARD.bin_dir to it.

The guard sees PATH lookups only. A harness CLI started by its absolute path
(`/usr/local/bin/claude`) is not intercepted, nor, on Windows, a direct
CreateProcess of a bare name, which looks for NAME.exe and not the NAME.cmd
shim.
"""

from __future__ import annotations

import atexit
import unittest
from pathlib import Path

from scripts.tests.harness_cli_guard import HarnessCliGuard

GUARD = HarnessCliGuard()
GUARD.install()
atexit.register(GUARD.uninstall)


class GuardCheck(unittest.TestCase):
    """Run last by a discover run of this package."""

    def test_no_test_reached_a_harness_cli(self) -> None:
        self.assertEqual(GUARD.calls(), [], "tests reached a harness CLI instead of a fake first on PATH")


def load_tests(loader: unittest.TestLoader, _tests: unittest.TestSuite, pattern: "str | None") -> unittest.TestSuite:
    """discover's hook for this package: every module, then GuardCheck."""
    here = Path(__file__).resolve().parent
    suite = loader.discover(start_dir=str(here), pattern=pattern or "test*.py", top_level_dir=str(here.parents[1]))
    suite.addTest(GuardCheck("test_no_test_reached_a_harness_cli"))
    return suite
