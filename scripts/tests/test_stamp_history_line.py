"""A stamp is history only by what its own line says before its version
(review r9 M1, M2).

The rules that rewrite every line in a stamp's shape left a match the docs
freshness guard read as history or as a floor, and that guard reads the
whole sentence around a version, across lines, up to a blank line. So a
sentence written beside a stamp (`Syntax removed in 7.0 is not listed.`)
made the stamp vanish for the stamp guard, the sync check and the bumper
(M1). A stale copy beside a qualifier word passed all three (M2), and so
did a stale install command under a `# pin before upgrading` comment in the
same code block.

One owner, `doc_version_claims.is_historical_stamp`, now decides for every
stamp shape. It reads the line that holds the version: a qualifier written
on that line before the version (`(historical — v1.14.0)`, `since
velesdb-memory-v0.8.0`), or a floor around it (`8.1.0 or later`). Prose
claims keep the sentence-scoped reading.
"""

from __future__ import annotations

import re
import sys
import tempfile
import unittest
from pathlib import Path

from scripts.tests.version_stamps_fixture import ROOT, SOME_DAY, StampRepo, bump

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_version_claims as claims  # noqa: E402  (a sibling module, not a package)

SYNC = bump.load_version_sync()
CHEATSHEET = "docs/reference/VELESQL_CHEATSHEET.md"
CONFIGURATION = "docs/guides/CONFIGURATION.md"
TS_README = "sdks/typescript/README.md"
DIAGRAMS = "docs/reference/ARCHITECTURE_DIAGRAMS.md"
SWEPT_PAGE = "docs/guides/TUTORIAL.md"


def real(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8")


def once(text: str, old: str, new: str) -> str:
    assert text.count(old) == 1, old
    return text.replace(old, new)


#: The three prose edits of review r9 M1, each beside a stamp on its real
#: page: (page, format, the edit, the stamp line).
M1_EDITS = (
    (CHEATSHEET, "md_version_label",
     lambda t: once(t, "(../VELESQL_SPEC.md).\n", "(../VELESQL_SPEC.md). Syntax removed in 7.0 is not listed.\n"),
     "> **VelesDB version:** 8.2.0"),
    (CONFIGURATION, "doc_toml_header",
     lambda t: once(t, "# VelesDB Configuration File\n", "# VelesDB Configuration File (legacy keys removed)\n"),
     "# Version: 8.2.0"),
    (TS_README, "ts_sdk_banner",
     lambda t: once(t, "License 1.0\n\n## What's New", "License 1.0\nNode 20 support removed.\n\n## What's New"),
     "**v8.2.0** | Node.js >= 22"),
)

#: The five stale copies of review r9 M2, each beside a qualifier word that
#: is not on its line before its version: (page, format or None for an
#: install command, the edit, the stale line).
M2_COPIES = (
    (CHEATSHEET, "md_version_label",
     lambda t: once(t, "> **VelesDB version:** 8.2.0\n", "> **VelesDB version:** 8.2.0\n> **VelesDB version:** 8.1.0\n> Examples run before every release.\n"),
     "> **VelesDB version:** 8.1.0"),
    (DIAGRAMS, "md_title_version",
     lambda t: t + "\n# Old diagrams — v8.1.0\nDeprecated views are marked.\n",
     "# Old diagrams — v8.1.0"),
    (TS_README, "ts_sdk_banner",
     lambda t: once(t, "License 1.0\n\n## What's New", "License 1.0\n\n**v8.1.0** | Node.js >= 22\nNo APIs removed.\n\n## What's New"),
     "**v8.1.0** | Node.js >= 22"),
    (CONFIGURATION, "doc_guide_version_header",
     lambda t: once(t, "*Version 8.2.0 — Last updated: 2026-10-30*\n", "*Version 8.2.0 — Last updated: 2026-10-30*\n*Version 8.1.0 -- legacy layout*\n"),
     "*Version 8.1.0 -- legacy layout*"),
    (SWEPT_PAGE, None,
     lambda t: t + "\n```bash\n# pin before upgrading\npip install velesdb==8.1.0\n```\n",
     "pip install velesdb==8.1.0"),
)
PAGE_FOR_INSTALL = "# Tutorial\n\n```bash\npip install velesdb==8.2.0\n```\n"


def base_of(rel: str) -> str:
    return PAGE_FOR_INSTALL if rel == SWEPT_PAGE else real(rel)


class OwnerTests(unittest.TestCase):
    PATTERN = r"\*\*VelesDB version:\*\*[ \t]*(\d+\.\d+\.\d+)"

    def historical(self, text: str) -> "list[bool]":
        return [claims.is_historical_stamp(text, m) for m in re.finditer(self.PATTERN, text)]

    def test_the_line_before_the_version_decides(self):
        cases = {
            "Historical, kept for reference: **VelesDB version:** 1.4.0\n": [True],
            "**VelesDB version:** 8.1.0 -- legacy layout\n": [False],
            "Removed in 7.0, see below.\n**VelesDB version:** 8.1.0\nSince then it changed.\n": [False],
            "**VelesDB version:** 8.1.0 or later\n": [True],
        }
        for text, expected in cases.items():
            with self.subTest(text=text):
                self.assertEqual(self.historical(text), expected)

    def test_a_memory_tag_named_as_history_on_its_line_stays_history(self):
        text = "       # every run since velesdb-memory-v0.8.0.\n"
        m = re.search(r"velesdb-memory-v(\d+\.\d+\.\d+)", text)
        self.assertTrue(claims.is_historical_stamp(text, m))


class ProseBesideAStampTests(unittest.TestCase):
    """M1: a sentence written beside a stamp is no stamp edit, for all three tools."""

    def test_the_stamp_guard_accepts_the_edit(self):
        for rel, _fmt, edit, _stamp in M1_EDITS:
            with self.subTest(rel=rel), tempfile.TemporaryDirectory() as directory:
                repo = StampRepo(directory, {rel: real(rel)})
                repo.write({rel: edit(real(rel))})
                code, out = repo.verdict()
                self.assertEqual(code, 0, out)

    def test_the_sync_reader_still_reads_the_stamp(self):
        for rel, fmt, edit, _stamp in M1_EDITS:
            with self.subTest(rel=rel), tempfile.TemporaryDirectory() as directory:
                page = Path(directory) / "page.md"
                page.write_text(edit(real(rel)), encoding="utf-8")
                self.assertEqual(SYNC._READERS[fmt](page), "8.2.0")

    def test_the_bumper_still_moves_the_stamp(self):
        for rel, fmt, edit, stamp in M1_EDITS:
            with self.subTest(rel=rel):
                written = bump.release_rewrite(edit(real(rel)), ROOT / rel, [fmt], "8.3.0", SOME_DAY)
                self.assertIn(stamp.replace("8.2.0", "8.3.0"), written)


class StaleCopyBesideAQualifierTests(unittest.TestCase):
    """M2: a stale copy in a stamp's shape is refused whatever its neighbours say."""

    def test_the_stamp_guard_refuses_it(self):
        for rel, _fmt, edit, stale in M2_COPIES:
            with self.subTest(stale=stale), tempfile.TemporaryDirectory() as directory:
                repo = StampRepo(directory, {rel: base_of(rel)})
                repo.write({rel: edit(base_of(rel))})
                code, out = repo.verdict()
                self.assertEqual(code, 1, out)
                self.assertIn(stale[:20], out)

    def test_the_sync_reader_reads_it(self):
        for rel, fmt, edit, stale in M2_COPIES:
            if fmt is None:
                continue
            with self.subTest(stale=stale), tempfile.TemporaryDirectory() as directory:
                page = Path(directory) / "page.md"
                page.write_text(edit(base_of(rel)), encoding="utf-8")
                self.assertEqual(SYNC._READERS[fmt](page), "8.2.0/8.1.0")

    def test_the_docs_freshness_guard_refuses_the_install_command(self):
        guard = bump.load_guard()
        rel, _fmt, edit, _stale = M2_COPIES[-1]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "crates/velesdb-memory").mkdir(parents=True)
            (root / "Cargo.toml").write_text('[workspace.package]\nversion = "8.2.0"\n', encoding="utf-8")
            (root / "crates/velesdb-memory/Cargo.toml").write_text('version = "0.18.0"\n', encoding="utf-8")
            (root / "docs").mkdir()
            (root / "docs/page.md").write_text(edit(base_of(rel)), encoding="utf-8")
            failures, _info = guard.guard_versions(root)
            self.assertEqual(len([f for f in failures if "[install-command-core]" in f]), 1, failures)

    def test_the_bumper_moves_it(self):
        for rel, fmt, edit, stale in M2_COPIES:
            with self.subTest(stale=stale):
                formats = list(bump.SWEPT_FORMATS) if fmt is None else [fmt]
                written = bump.release_rewrite(edit(base_of(rel)), ROOT / rel, formats, "8.3.0", SOME_DAY)
                self.assertIn(stale.replace("8.1.0", "8.3.0"), written)


if __name__ == "__main__":
    unittest.main()
