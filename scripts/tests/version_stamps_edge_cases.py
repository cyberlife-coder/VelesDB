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

from scripts.tests.version_stamps_fixture import ROOT, SCRIPT_PATH, StampRepo, bump, mod, workspace_manifest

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

    def test_a_working_tree_run_reads_a_page_git_does_not_track_yet(self):
        # r8 N2: an untracked new page was not read by a local run.
        repo = self.repo({"docs/GUIDE.md": "# Guide\n"})
        repo.write({"docs/NEW.md": "# New\n\n" + self.FOOTER.format("8.1.0")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("docs/NEW.md: edits a version stamp", out)
        self.assertIn("docs/NEW.md:3: stale version stamp", out)

    def test_an_ignored_page_is_not_read(self):
        repo = self.repo({"docs/GUIDE.md": "# Guide\n", ".gitignore": "docs/scratch/\n"})
        repo.write({"docs/scratch/NOTE.md": "# Note\n\n" + self.FOOTER.format("8.1.0")})
        self.assertEqual(repo.verdict(), (0, self.PASSED))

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
                out = self.refused(base, {"Cargo.toml": workspace_manifest("8.3.0"), rel: head})
                self.assertNotIn("2000-01-01", out)
                self.assertIn(repr(header.format(today, "8.3.0").strip()), out)

    def test_a_train_that_goes_back_says_so(self):
        out = self.refused(
            {"ROADMAP.md": self.CADENCE.format("0.18.0")},
            {"crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.17.0"\n', "ROADMAP.md": self.CADENCE.format("0.17.0")},
        )
        self.assertIn("the memory train goes back from 0.18.0 to 0.17.0: no bumper writes a version below the base's", out)
        self.assertNotIn(mod.NOTHING_MOVED, out)


class TargetTableTests(unittest.TestCase):
    """r8 L3: the stamp rules come from the head, so a diff could drop a page from them and edit its stamp."""

    PAGE = "docs/reference/VELESQL_CHEATSHEET.md"
    ENTRY = '    ("docs/reference/VELESQL_CHEATSHEET.md", "md_version_label"),\n'
    LABEL = "# Cheat sheet\n\n> **VelesDB version:** {}\n"
    TABLES = ("scripts/bump_version.py", "scripts/check-version-sync.py")

    def repo(self) -> StampRepo:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        files = {name: (ROOT / name).read_text(encoding="utf-8") for name in self.TABLES}
        return StampRepo(directory.name, {**files, self.PAGE: self.LABEL.format("8.2.0")})

    def drop_entry(self, repo: StampRepo) -> None:
        for name in self.TABLES:
            text = (repo.root / name).read_text(encoding="utf-8")
            self.assertEqual(text.count(self.ENTRY), 1, name)
            repo.write({name: text.replace(self.ENTRY, "")})

    def test_an_entry_dropped_while_its_page_carries_the_stamp_is_refused_by_name(self):
        # The reviewer's case: the entry out of both tables, the label set to 8.1.0.
        repo = self.repo()
        self.drop_entry(repo)
        repo.write({self.PAGE: self.LABEL.format("8.1.0")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        for name, table in (("scripts/bump_version.py", "TARGETS"), ("scripts/check-version-sync.py", "TARGETS")):
            self.assertIn(f"{name}: {table} drops ('{self.PAGE}', 'md_version_label') while the page still carries that stamp", out)

    def test_the_tables_of_the_tree_are_read_whole(self):
        # A table the guard cannot read as a literal would fail every diff.
        tables = {name: mod.target_tables((ROOT / name).read_text(encoding="utf-8")) for name in self.TABLES}
        self.assertEqual(set(tables["scripts/bump_version.py"]), {"TARGETS"})
        self.assertEqual(set(tables["scripts/check-version-sync.py"]), {"TARGETS", "MINOR_TARGETS", "MEMORY_TARGETS"})
        self.assertEqual(tables["scripts/bump_version.py"]["TARGETS"], set(bump.TARGETS))

    NODE = "crates/velesdb-node/Cargo.toml"
    NODE_ENTRY = '("crates/velesdb-node/Cargo.toml", "{}")'

    def test_an_entry_kept_under_a_format_that_writes_the_same_lines_is_accepted(self):
        # Round 24: the napi binding's manifest left `toml` for
        # `memory_manifest`, which writes the same version line: the page
        # stays in the table, its stamp still written. A format that writes
        # none of the lines the old one wrote is still a drop.
        sync = "scripts/check-version-sync.py"
        head = (ROOT / sync).read_text(encoding="utf-8")
        self.assertEqual(head.count(self.NODE_ENTRY.format("memory_manifest")), 1)
        manifest = '[package]\nname = "velesdb-node"\nversion = "0.18.0"\n'
        for fmt, expected in (("memory_manifest", []), ("json", [f"{sync}: MEMORY_TARGETS drops ('{self.NODE}', 'toml') while the page still carries that stamp"])):
            with self.subTest(format=fmt):
                repo = self.repo()
                repo.write({sync: head.replace(self.NODE_ENTRY.format("memory_manifest"), self.NODE_ENTRY.format("toml")), self.NODE: manifest})
                repo.commit("base with the toml entry")
                repo.write({sync: head.replace(self.NODE_ENTRY.format("memory_manifest"), self.NODE_ENTRY.format(fmt))})
                found = [v.split(";")[0] for v in mod.target_violations(repo.root, "HEAD")]
                self.assertEqual(found, expected)

    def test_an_entry_dropped_with_its_stamp_or_its_page_is_accepted(self):
        for change in ({self.PAGE: "# Cheat sheet\n\nNo version here.\n"}, None):
            with self.subTest(change=change):
                repo = self.repo()
                self.drop_entry(repo)
                if change is None:
                    repo.git("rm", "-q", self.PAGE)
                else:
                    repo.write(change)
                self.assertEqual(mod.target_violations(repo.root, "HEAD"), [])


if __name__ == "__main__":
    unittest.main()
