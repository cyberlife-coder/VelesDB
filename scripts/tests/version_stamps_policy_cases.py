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

    def test_a_moved_dated_line_takes_a_day_the_release_could_run(self):
        # r5 L1: a memory release accepted any date on the line it dates. A
        # day is the bumper's to set, within what the diff can know: not
        # before the day the page had, not after the commit.
        base = "# Parity\n\n" + PARITY_LINE.format("2026-11-09", "8.2.0", "0.18.0")
        today = datetime.date.today().isoformat()
        for train, manifest, moved in (
            ("memory", {"crates/velesdb-memory/Cargo.toml": 'version = "0.19.0"\n'}, ("8.2.0", "0.19.0")),
            ("workspace", {"Cargo.toml": 'version = "8.3.0"\n'}, ("8.3.0", "0.18.0")),
        ):
            for day, accepted in ((today, True), ("2026-11-09", True), ("2026-01-01", False), ("2999-01-01", False), ("2026-13-45", False)):
                with self.subTest(train=train, day=day):
                    repo = self.repo({PARITY: base})
                    repo.write({**manifest, PARITY: "# Parity\n\n" + PARITY_LINE.format(day, *moved)})
                    code, out = repo.verdict()
                    self.assertEqual(code, 0 if accepted else 1, out)
                    if not accepted:
                        self.assertIn("not a day the release ran", out)

    def test_a_dated_line_whose_version_does_not_move_keeps_its_day(self):
        base = "# Parity\n\n" + PARITY_LINE.format("2026-11-09", "8.2.0", "0.18.0")
        repo = self.repo({PARITY: base})
        repo.write({PARITY: base.replace("2026-11-09", datetime.date.today().isoformat())})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)

    def test_a_floor_is_prose_on_either_train(self):
        # r5 M3: the memory floor was refused by name, the workspace one read
        # as prose. A floor stays true at every release; no bumper writes it.
        for before, after in (
            ("Requires velesdb-memory 0.14.0 or later.\n", "Requires velesdb-memory 0.15.0 or later.\n"),
            ("Needs at least velesdb-memory 0.14.0 on the host.\n", "Needs at least velesdb-memory 0.16.0 on the host.\n"),
            ("Needs at least `@wiscale/velesdb-memory-node@0.14.0`.\n", "Needs at least `@wiscale/velesdb-memory-node@0.16.0`.\n"),
            ("Any **velesdb-memory 0.14.0** (or later) works.\n", "Any **velesdb-memory 0.15.0** (or later) works.\n"),
            ("Requires velesdb-wasm 8.1.0 or later.\n", "Requires velesdb-wasm 8.0.0 or later.\n"),
        ):
            with self.subTest(before=before):
                repo = self.repo({"docs/X.md": "# X\n\n" + before})
                repo.write({"docs/X.md": "# X\n\n" + after})
                self.assertEqual(repo.verdict(), self.PASSED)

    def test_a_memory_version_named_as_history_is_still_held(self):
        repo = self.repo({"docs/X.md": "# X\n\nIt was introduced in velesdb-memory 0.14.0.\n"})
        repo.write({"docs/X.md": "# X\n\nIt was introduced in velesdb-memory 0.15.0.\n"})
        self.assertEqual(repo.verdict()[0], 1)


if __name__ == "__main__":
    unittest.main()
