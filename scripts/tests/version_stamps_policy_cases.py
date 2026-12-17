"""Round 11 of the version-stamp guard: one policy for what the bumpers write.

Collected by `test_check_version_stamps.py`, which imports the class (the
guard's self-test in scripts/guards.json): the file name keeps discovery from
running it twice.
"""

from __future__ import annotations

import datetime
import tempfile
import unittest

from scripts.tests.version_stamps_fixture import ROOT, StampRepo, bump

PARITY = "docs/reference/ECOSYSTEM_PARITY.md"
PARITY_LINE = "Last updated: {} (v{} + notes; velesdb-memory {})\n"
ROADMAP_HEADER = (
    "> **Last updated:** 2026-10-30 — covers v8.2.0 (current) — the release; the packages "
    "published before it are 7.1.0. Next.\n"
)


class BumperPolicyTests(unittest.TestCase):
    """A run of either bumper is what the guard accepts, at any version."""

    PASSED = (0, "PASSED: version stamps are single-sourced.\n")

    def repo(self, files: "dict[str, str]") -> StampRepo:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return StampRepo(directory.name, files)

    def run_bumpers(self, repo: StampRepo, rel: str, versions: "dict[str, str]", day: datetime.date) -> None:
        """Write `rel` as both bumpers do, the workspace's then the memory train's."""
        text = (repo.root / rel).read_text(encoding="utf-8")
        for formats, version in ((bump.page_formats((rel,), set()), versions["workspace"]), (bump.memory_page_formats((rel,), set()), versions["memory"])):
            text = bump.release_rewrite(text, ROOT / rel, formats, version, day)
        repo.write({rel: text})

    def test_both_bumpers_at_the_current_versions_fix_a_stale_line_and_pass(self):
        # r5 M1: the documented fix for a stale stamp re-dated current lines
        # and dropped the ROADMAP clause, and the guard refused its own fix.
        today = datetime.date.today()
        repo = self.repo({PARITY: "# Parity\n\n" + PARITY_LINE.format("2026-11-09", "8.1.0", "0.18.0"), "ROADMAP.md": ROADMAP_HEADER})
        self.run_bumpers(repo, PARITY, {"workspace": "8.2.0", "memory": "0.18.0"}, today)
        self.run_bumpers(repo, "ROADMAP.md", {"workspace": "8.2.0", "memory": "0.18.0"}, today)
        self.assertEqual((repo.root / "ROADMAP.md").read_text(encoding="utf-8"), ROADMAP_HEADER)
        self.assertIn(PARITY_LINE.format(today.isoformat(), "8.2.0", "0.18.0"), (repo.root / PARITY).read_text(encoding="utf-8"))
        self.assertEqual(repo.verdict(), self.PASSED)


if __name__ == "__main__":
    unittest.main()
