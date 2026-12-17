"""`--install` and `--uninstall` decide everything they can before they write.

Review r6 (ts-hooks) found three gaps in the no-write check every selected
client passes before any client is written:

* M1: an install checked that the host's source tree exists, but not what
  `--stage` checks of the same tree (`host_refusal`: no committed
  `lib/common.sh`, a shared library that is readable UTF-8 and composes).
  A bad later host ended `--client all` after the earlier hosts were
  installed, its dry run said nothing, and a single client created
  `~/.codex/hooks` before the composition failed.
"""

from __future__ import annotations

import contextlib
import io
import os
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks import load_installer
from scripts.tests.test_sync_agent_hooks_client_all import _snapshot

ROOT_VARIABLES = ("CODEX_HOME", "DEVIN_CONFIG_HOME")


class Installer:
    """The installer loaded in process under a scratch HOME, so a failure
    point can be injected; `main` returns its exit code and what it said."""

    def __init__(self, test: unittest.TestCase) -> None:
        self.module = load_installer()
        self.home = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.home)
        environment = {name: value for name, value in os.environ.items() if name not in ROOT_VARIABLES}
        patcher = mock.patch.dict(os.environ, dict(environment, HOME=str(self.home)), clear=True)
        patcher.start()
        test.addCleanup(patcher.stop)

    def patch(self, test: unittest.TestCase, name: str, value) -> None:
        patcher = mock.patch.object(self.module, name, value)
        patcher.start()
        test.addCleanup(patcher.stop)

    def main(self, *argv: str) -> "tuple[int, str, str]":
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = self.module.main(list(argv))
        return code, out.getvalue(), err.getvalue()


class AnInstallChecksWhatStageChecksOfEverySource(unittest.TestCase):
    def setUp(self) -> None:
        if shutil.which("jq") is None:
            self.skipTest("jq is not installed: every install is refused for it")
        self.installer = Installer(self)

    def commit_a_library_under(self, client: str) -> Path:
        """Point CLIENT's source at a copy holding a committed lib/common.sh."""
        module = self.installer.module
        copy = self.installer.home.parent / f"{self.installer.home.name}-source-{client}"
        shutil.copytree(module.source_for(client), copy)
        self.addCleanup(shutil.rmtree, copy)
        (copy / "lib").mkdir(exist_ok=True)
        (copy / "lib" / "common.sh").write_text("x=1\n", encoding="utf-8")
        real = module.source_for
        self.installer.patch(self, "source_for", lambda name: copy if name == client else real(name))
        return copy / "lib" / "common.sh"

    def test_a_later_host_with_a_committed_library_refuses_every_client(self) -> None:
        committed = self.commit_a_library_under("devin")
        before = _snapshot(self.installer.home)
        for dry_run in ((), ("--dry-run",)):
            with self.subTest(dry_run=bool(dry_run)):
                code, out, err = self.installer.main("--install", "--client", "all", *dry_run)
                self.assertEqual(code, 1, out + err)
                self.assertIn(f"{committed} must not exist", err)
                self.assertNotIn("install", out)
                self.assertEqual(_snapshot(self.installer.home), before, "HOME is byte-identical")

    def test_a_malformed_shared_library_creates_nothing_for_one_client(self) -> None:
        library = self.installer.home.parent / f"{self.installer.home.name}-common.sh"
        library.write_text("# >>> only: codex\nx=1\n", encoding="utf-8")
        self.addCleanup(library.unlink)
        self.installer.patch(self, "SHARED_LIB", library)
        for dry_run in ((), ("--dry-run",)):
            with self.subTest(dry_run=bool(dry_run)):
                code, out, err = self.installer.main("--install", "--client", "codex", *dry_run)
                self.assertEqual(code, 1, out + err)
                self.assertIn("is never closed", err)
                self.assertFalse((self.installer.home / ".codex" / "hooks").exists())
                self.assertEqual(_snapshot(self.installer.home), {})


if __name__ == "__main__":
    unittest.main()
