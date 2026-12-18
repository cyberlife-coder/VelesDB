"""Edges of the version-stamp guard: how it reads git, and what a diff may not drop.

Collected by `test_check_version_stamps.py`, which imports the class (the
guard's self-test in scripts/guards.json): the file name keeps discovery from
running it twice.
"""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest

from scripts.tests.version_stamps_fixture import SCRIPT_PATH, StampRepo

#: A locale that decodes nothing but ASCII, with Python's UTF-8 overrides off:
#: the guard must not lean on it to read a page holding `·` or `—`.
ASCII_LOCALE = {"LC_ALL": "C", "LANG": "C", "PYTHONUTF8": "0", "PYTHONCOERCECLOCALE": "0", "PYTHONIOENCODING": "utf-8"}


class GuardEdgeTests(unittest.TestCase):
    FOOTER = "Last updated: 2026-11-11 · Applies to: velesdb-core {} — the guide.\n"
    PASSED = "PASSED: version stamps are single-sourced.\n"

    def repo(self, files: "dict[str, str]") -> StampRepo:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return StampRepo(directory.name, files)

    def run_guard(self, repo: StampRepo, env: "dict[str, str]") -> subprocess.CompletedProcess:
        command = [sys.executable, str(SCRIPT_PATH), "--root", str(repo.root), "--base", "HEAD"]
        return subprocess.run(command, capture_output=True, env={**os.environ, **env}, check=False)

    def test_the_base_is_read_as_utf8_whatever_the_locale(self):
        # r8 L2: `git show` was decoded with the locale; under C the guard
        # died on the `·` of the base footer, and cp1252 would garble it.
        repo = self.repo({"docs/GUIDE.md": "# Guide\n\n" + self.FOOTER.format("8.2.0")})
        repo.write({"docs/GUIDE.md": "# Guide — reworded\n\n" + self.FOOTER.format("8.2.0")})
        done = self.run_guard(repo, ASCII_LOCALE)
        self.assertEqual(done.returncode, 0, done.stderr.decode("utf-8", "replace"))
        self.assertEqual(done.stdout.decode("utf-8"), self.PASSED)


if __name__ == "__main__":
    unittest.main()
