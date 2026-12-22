"""Round 11 of the version-stamp guard: one policy for what the bumpers write.

Collected by `test_check_version_stamps.py`, which imports the class (the
guard's self-test in scripts/guards.json): the file name keeps discovery from
running it twice.
"""

from __future__ import annotations

import datetime
import os
import subprocess
import tempfile
import unittest
from unittest import mock

from scripts.tests.version_stamps_fixture import ROOT, StampRepo, bump, mod, workspace_manifest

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
        today = bump.release_day()
        repo = self.repo({PARITY: "# Parity\n\n" + PARITY_LINE.format("2026-11-09", "8.1.0", "0.18.0"), "ROADMAP.md": ROADMAP_HEADER})
        self.run_bumpers(repo, PARITY, {"workspace": "8.2.0", "memory": "0.18.0"}, today)
        self.run_bumpers(repo, "ROADMAP.md", {"workspace": "8.2.0", "memory": "0.18.0"}, today)
        self.assertEqual((repo.root / "ROADMAP.md").read_text(encoding="utf-8"), ROADMAP_HEADER)
        self.assertIn(PARITY_LINE.format(today.isoformat(), "8.2.0", "0.18.0"), (repo.root / PARITY).read_text(encoding="utf-8"))
        self.assertEqual(repo.verdict(), self.PASSED)

    def test_a_stale_stamp_anywhere_in_the_head_tree_is_refused(self):
        # Round 13, rule 3: both bumpers run at the head's versions over the
        # head tree change nothing, on a page the diff does not touch too.
        cadence = "`velesdb-memory` ({}) versions and releases on its own 0.x cadence.\n"
        repo = self.repo({"ROADMAP.md": "# Roadmap\n\n" + cadence.format("0.17.1"), "docs/NOTE.md": "# Note\n\nA paragraph.\n"})
        repo.write({"docs/NOTE.md": "# Note\n\nA longer paragraph.\n"})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("ROADMAP.md:3: version stamp", out)
        self.run_bumpers(repo, "ROADMAP.md", {"workspace": "8.2.0", "memory": "0.18.0"}, bump.release_day())
        self.assertEqual(repo.verdict(), self.PASSED)

    def test_a_tree_cut_before_a_release_is_current_at_its_own_versions(self):
        # A branch read against a released base: its pages carry the versions
        # its manifests declare, which the bumpers at those versions leave.
        footer = "Last updated: 2026-11-11 · Applies to: velesdb-core {}\n"
        repo = self.repo({"docs/GUIDE.md": footer.format("8.2.0"), "docs/NOTE.md": "# Note\n"})
        repo.write({"Cargo.toml": workspace_manifest("8.1.0"), "docs/GUIDE.md": footer.format("8.1.0"), "docs/NOTE.md": "# Note\n\nMore.\n"})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertNotIn("differs from the tree's version", out)

    def test_a_stamp_the_release_itself_drops_is_not_a_stamp_removed(self):
        # Found by the round-13 release simulation: the workspace release
        # drops the roadmap header's clause on the packages published before,
        # and with it the memory version it names. The head holds the stamps
        # of the page the bumpers write, not those of the base.
        header = ROADMAP_HEADER.replace("are 7.1.0.", "are 7.1.0 and `velesdb-memory` 0.16.0.")
        repo = self.repo({"ROADMAP.md": header})
        self.run_bumpers(repo, "ROADMAP.md", {"workspace": "8.3.0", "memory": "0.18.0"}, bump.release_day())
        self.assertNotIn("velesdb-memory", (repo.root / "ROADMAP.md").read_text(encoding="utf-8"))
        repo.write({"Cargo.toml": workspace_manifest("8.3.0")})
        self.assertEqual(repo.verdict(), self.PASSED)

    def test_a_moved_dated_line_takes_a_day_the_release_could_run(self):
        # r5 L1: a memory release accepted any date on the line it dates. A
        # day is the bumper's to set, within what the diff can know: not
        # before the day the page had, not after the UTC day the guard runs.
        base = "# Parity\n\n" + PARITY_LINE.format("2026-11-09", "8.2.0", "0.18.0")
        today = bump.release_day().isoformat()
        for train, manifest, moved in (
            ("memory", {"crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.19.0"\n'}, ("8.2.0", "0.19.0")),
            ("workspace", {"Cargo.toml": workspace_manifest("8.3.0")}, ("8.3.0", "0.18.0")),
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
        # Each form a rule dates, of either train: its day is the release's,
        # never a review date moved by hand.
        for line in (
            PARITY_LINE.format("2026-11-09", "8.2.0", "0.18.0"),
            "Last updated: 2026-11-09 (VelesDB v8.2.0)\n",
            "**Last updated:** 2026-11-09 — VelesDB v8.2.0\n",
            "Last updated: 2026-11-09 (the addon; velesdb-memory 0.18.0)\n",
        ):
            with self.subTest(line=line):
                base = "# Parity\n\n" + line
                repo = self.repo({PARITY: base})
                repo.write({PARITY: base.replace("2026-11-09", bump.release_day().isoformat())})
                code, out = repo.verdict()
                self.assertEqual(code, 1, out)
                self.assertIn("no owning version changes in this diff", out)

    #: Lines that hold a stamp and a review date, `{day}`, at workspace `{v}`: no rule dates them.
    REVIEWED = {
        "docs/GUIDE.md": "Last updated: {day} · Applies to: velesdb-core {v}\n",
        "docs/guides/SEARCH_MODES.md": "*Version {v} -- Last updated: {day}*\n",
        "ROADMAP.md": ROADMAP_HEADER.replace("2026-10-30", "{day}").replace("8.2.0", "{v}"),
        "docs/LONG.md": "Released 2026-01-01. **Last updated**: {day} · Applies to: velesdb-core {v}\n",
    }

    def reviewed(self, rel: str, head: str, *, base: str = "2026-11-09", released: "str | None" = None) -> "tuple[int, str]":
        """The verdict on a diff that takes `rel` from its line dated `base` to the line `head`."""
        repo = self.repo({rel: "# Page\n\n" + self.REVIEWED[rel].format(day=base, v="8.2.0")})
        repo.write({rel: "# Page\n\n" + head, **({"Cargo.toml": workspace_manifest(released)} if released else {})})
        return repo.verdict()

    def test_a_review_date_no_rule_dates_moves_forward_by_hand(self):
        # r20 L1: the date a page was last reviewed could be moved by nobody,
        # neither in a pull request nor beside a release's bump.
        today = bump.release_day().isoformat()
        for rel, line in self.REVIEWED.items():
            for day in ("2026-11-10", today):
                with self.subTest(page=rel, day=day):
                    self.assertEqual(self.reviewed(rel, line.format(day=day, v="8.2.0")), self.PASSED)
        # In a release, on the lines its rules write without a date.
        for rel in ("docs/GUIDE.md", "docs/guides/SEARCH_MODES.md"):
            with self.subTest(released=rel):
                self.assertEqual(self.reviewed(rel, self.REVIEWED[rel].format(day=today, v="8.3.0"), released="8.3.0"), self.PASSED)
        guide = self.REVIEWED["docs/GUIDE.md"]
        self.assertEqual(self.reviewed("docs/GUIDE.md", guide.format(day="May 2, 2026", v="8.2.0"), base="May 1, 2026"), self.PASSED)

    def test_a_review_date_that_goes_back_or_has_not_come_is_refused(self):
        for rel, line in self.REVIEWED.items():
            for day in ("2026-11-08", "2999-01-01", "2026-13-45"):
                with self.subTest(page=rel, day=day):
                    code, out = self.reviewed(rel, line.format(day=day, v="8.2.0"))
                    self.assertEqual(code, 1, out)
                    self.assertIn("its date is not a day the page was reviewed (not before 2026-11-09, the page's, not after", out)

    def test_anything_else_on_a_reviewed_line_stays_the_bumpers(self):
        today = bump.release_day().isoformat()
        for rel, line in self.REVIEWED.items():
            for head in (line.format(day=today, v="8.1.0"), line.format(day=today, v="8.2.0").replace("ast updated", "ast  updated")):
                with self.subTest(page=rel, head=head):
                    self.assertEqual(self.reviewed(rel, head)[0], 1)
        # Another date of the line is no review date.
        long = self.REVIEWED["docs/LONG.md"].format(day="2026-11-09", v="8.2.0")
        self.assertEqual(self.reviewed("docs/LONG.md", long.replace("2026-01-01", "2026-01-02"))[0], 1)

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

    def test_a_release_run_on_a_day_after_the_last_commit_passes(self):
        # r6 M2: the bound was HEAD's committer date, so a release bumped and
        # checked before it is committed, on a later day, was refused.
        base = "# Parity\n\n" + PARITY_LINE.format("2026-01-01", "8.2.0", "0.18.0")
        repo = self.repo({PARITY: base})
        env = {**os.environ, "GIT_COMMITTER_DATE": "2026-01-02T12:00:00+00:00"}
        subprocess.run(["git", "-C", str(repo.root), "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--amend", "--no-edit"], check=True, env=env)
        day = bump.release_day().isoformat()
        repo.write({"crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.19.0"\n', PARITY: "# Parity\n\n" + PARITY_LINE.format(day, "8.2.0", "0.19.0")})
        self.assertEqual(repo.verdict(), self.PASSED)

    def test_the_default_clock_is_utc_on_a_host_east_of_it(self):
        # r7 M-1: on a host at UTC+14 the local day is already the next one;
        # the bumpers and the guard still read the UTC day.
        east = datetime.timezone(datetime.timedelta(hours=14))
        instant = datetime.datetime(2026, 12, 18, 1, 0, tzinfo=east)

        class EastClock(datetime.datetime):
            @classmethod
            def now(cls, tz=None):
                return instant.astimezone(tz) if tz else instant.replace(tzinfo=None)

        with mock.patch.object(bump.datetime, "datetime", EastClock):
            self.assertEqual(bump.release_day(), datetime.date(2026, 12, 17))
            self.assertEqual(bump._arguments(["bump_version.py", "8.3.0"])[1], datetime.date(2026, 12, 17))

    def test_one_clock_the_utc_day(self):
        # The bumper dates with the UTC day, and the guard bounds by it.
        evening = datetime.datetime(2026, 12, 17, 23, 30, tzinfo=datetime.timezone(datetime.timedelta(hours=-5)))
        self.assertEqual(bump.release_day(evening), datetime.date(2026, 12, 18))
        self.assertEqual(bump.release_day(datetime.datetime(2026, 12, 18, 0, 30, tzinfo=datetime.timezone(datetime.timedelta(hours=2)))), datetime.date(2026, 12, 17))
        base = "# Parity\n\n" + PARITY_LINE.format("2026-11-09", "8.2.0", "0.18.0")
        for day, code in (("2026-12-18", 0), ("2026-12-19", 1)):
            with self.subTest(day=day), mock.patch.object(mod.BUMPER, "release_day", return_value=datetime.date(2026, 12, 18)):
                repo = self.repo({PARITY: base})
                repo.write({"crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.19.0"\n', PARITY: "# Parity\n\n" + PARITY_LINE.format(day, "8.2.0", "0.19.0")})
                self.assertEqual(repo.verdict()[0], code)


if __name__ == "__main__":
    unittest.main()
