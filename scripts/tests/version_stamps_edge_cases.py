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

from scripts.tests.version_stamps_fixture import SCRIPT_PATH, StampRepo, bump, mod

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


class DiagnosticTests(unittest.TestCase):
    """r8 L1: a refusal names the line that changed, with the date a release writes."""

    FOOTER = "Last updated: {} · Applies to: velesdb-core {}\n"
    CADENCE = "`velesdb-memory` ({}) versions and releases on its own 0.x cadence.\n"

    def refused(self, base: "dict[str, str]", change: "dict[str, str]") -> str:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        repo = StampRepo(directory.name, base)
        repo.write(change)
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        return out

    def test_a_deleted_stamp_is_named_as_itself(self):
        core, server = 'velesdb-core = "8.2.0"\n', 'velesdb-server = { version = "8.2.0" }\n'
        out = self.refused({"docs/PIN.md": core + "\nText.\n\n" + server}, {"docs/PIN.md": "\nText.\n\n" + server})
        self.assertIn(f"{core.strip()!r} — a stamp removed", out)
        self.assertNotIn("velesdb-server", out)

    def test_a_swap_names_the_stamp_that_moved(self):
        footer, cadence = self.FOOTER.format("2026-11-11", "8.2.0"), self.CADENCE.format("0.18.0")
        prose = "\nA paragraph.\n\nAnother.\n\n"
        out = self.refused({"ROADMAP.md": "# Roadmap\n\n" + footer + prose + cadence}, {"ROADMAP.md": "# Roadmap\n\n" + prose + cadence + footer})
        self.assertIn(f"{footer.strip()!r} — {mod.REORDERED}", out)
        self.assertNotIn(f"{cadence.strip()!r} — ", out)

    def test_a_line_the_release_dates_is_shown_with_the_release_day(self):
        # The parity header is dated by the release that moves its version.
        rel, header = "docs/reference/ECOSYSTEM_PARITY.md", "Last updated: {} (v{})\n"
        today = bump.release_day().isoformat()
        base = {rel: "# Parity\n\n" + header.format("2026-11-09", "8.2.0")}
        for head in ("# Parity\n\n" + header.format(today, "8.3.0").replace("\n", " edited\n"), "# Parity\n"):
            with self.subTest(head=head):
                out = self.refused(base, {"Cargo.toml": 'version = "8.3.0"\n', rel: head})
                self.assertNotIn("2000-01-01", out)
                self.assertIn(repr(header.format(today, "8.3.0").strip()), out)

    def test_a_train_that_goes_back_says_so(self):
        out = self.refused(
            {"ROADMAP.md": self.CADENCE.format("0.18.0")},
            {"crates/velesdb-memory/Cargo.toml": 'version = "0.17.0"\n', "ROADMAP.md": self.CADENCE.format("0.17.0")},
        )
        self.assertIn("the memory train goes back from 0.18.0 to 0.17.0: no bumper writes a version below the base's", out)
        self.assertNotIn(mod.NOTHING_MOVED, out)


if __name__ == "__main__":
    unittest.main()
