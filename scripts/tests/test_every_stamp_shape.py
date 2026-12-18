"""Every line in a stamp's shape is a stamp (review r8 M1, N1).

Five rules of the workspace bumper rewrote the first match of their page
only: the `**VelesDB version:**` label, the `# Version:` TOML header, the
`*Version X.Y.Z` guide banner, the `# Title — vX.Y.Z` heading and the
`**vX.Y.Z**` SDK banner. A stale copy written under the real stamp was found
by no locator, so no guard read it and every release left it behind. Each
rule now rewrites every current match (history and floors left, as the
docs freshness guard reads them), the version-sync reader reads every one,
and the stamp guard refuses a stale copy a diff adds. Each locator is
anchored to its real shape: the title rule reads the page's H1 only, so a
`## …(historical — vX.Y.Z)` heading is never one.
"""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from scripts.tests.version_stamps_fixture import ROOT, SOME_DAY, StampRepo, bump, mod

SYNC = bump.load_version_sync()

#: (page, format, current stamp line, the same shape at an older version):
#: the five one-line diffs of the review, each added under the real stamp.
SHAPES = (
    ("docs/guides/CONFIGURATION.md", "doc_toml_header", "# Version: 8.2.0\n", "# Version: 8.1.0\n"),
    ("docs/reference/VELESQL_CHEATSHEET.md", "md_version_label", "> **VelesDB version:** 8.2.0\n", "> **VelesDB version:** 8.1.0\n"),
    ("sdks/typescript/README.md", "ts_sdk_banner", "**v8.2.0** | Node.js 18+\n", "**v8.1.0** | Node.js 18+\n"),
    ("docs/guides/CONFIGURATION.md", "doc_guide_version_header", "*Version 8.2.0 — Last updated: 2026-10-30*\n", "*Version 8.1.0 — Last updated: 2026-10-30*\n"),
    ("docs/reference/ARCHITECTURE_DIAGRAMS.md", "md_title_version", "# VelesDB Architecture Diagrams — v8.2.0\n", "# VelesDB Architecture Diagrams — v8.1.0\n"),
)
HISTORICAL = "## 7. NLOC Health Map (historical — v1.14.0, 2026-01-01)\n"


class EveryStampShapeTests(unittest.TestCase):
    def repo(self, files: "dict[str, str]") -> StampRepo:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return StampRepo(directory.name, files)

    def rewrite(self, rel: str, fmt: str, text: str, version: str) -> str:
        return bump.release_rewrite(text, ROOT / rel, [fmt], version, SOME_DAY)

    def test_a_stale_copy_under_the_real_stamp_is_refused(self):
        for rel, _fmt, current, stale in SHAPES:
            with self.subTest(rel=rel, stale=stale):
                repo = self.repo({rel: current + "\nText.\n"})
                repo.write({rel: current + stale + "\nText.\n"})
                code, out = repo.verdict()
                self.assertEqual(code, 1, out)
                self.assertIn("a stamp added", out)
                self.assertIn(stale.strip()[:20], out)

    def test_a_release_rewrites_every_current_copy(self):
        for rel, fmt, current, _stale in SHAPES:
            with self.subTest(fmt=fmt):
                text = current + "\nText.\n" + current
                self.assertEqual(self.rewrite(rel, fmt, text, "8.3.0"), text.replace("8.2.0", "8.3.0"))

    def test_the_sync_reader_reads_every_current_copy(self):
        for rel, fmt, current, stale in SHAPES:
            with self.subTest(fmt=fmt), tempfile.TemporaryDirectory() as directory:
                page = Path(directory) / "page.md"
                page.write_text(current + "\nText.\n" + stale, encoding="utf-8")
                self.assertEqual(SYNC._READERS[fmt](page), "8.2.0/8.1.0")

    def test_the_historical_heading_is_never_the_title(self):
        rel = "docs/reference/ARCHITECTURE_DIAGRAMS.md"
        text = "\ufeff# VelesDB Architecture Diagrams — v8.2.0\n\nBody.\n\n" + HISTORICAL
        rewritten = self.rewrite(rel, "md_title_version", text, "8.3.0")
        self.assertIn(HISTORICAL, rewritten)
        self.assertTrue(rewritten.startswith("\ufeff# VelesDB Architecture Diagrams — v8.3.0\n"), rewritten[:60])
        retitled = "# The architecture diagrams\n\nBody.\n\n" + HISTORICAL
        self.assertEqual(self.rewrite(rel, "md_title_version", retitled, "8.3.0"), retitled)

    def test_the_tree_holds_every_copy_at_the_workspace_version(self):
        version = mod.workspace_version(ROOT)
        for rel, fmt, _current, _stale in SHAPES:
            with self.subTest(fmt=fmt):
                self.assertEqual(SYNC._READERS[fmt](ROOT / rel), version)


if __name__ == "__main__":
    unittest.main()
