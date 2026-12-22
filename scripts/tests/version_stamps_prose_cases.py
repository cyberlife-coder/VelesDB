"""One rule for both trains: a version named in prose is prose (round 15, L4).

Only a stamp shape is owned: a line a rule of a bumper writes (a footer, a
label, a header, a pin, a named memory stamp such as the roadmap's cadence
line). A version a sentence names, on the workspace train as on the memory
train, is prose the stamp guard does not read in a diff: an older version
in a migration note is history, bullets that name it may be reordered, a
sentence naming the current version may be deleted (as a whole page may).
A stale current claim stays refused wherever it stands, by the docs
freshness guard and by the bumpers' idempotence over the head tree.

Collected by `test_check_version_stamps.py`, which imports the class.
"""

from __future__ import annotations

import tempfile
import unittest

from scripts.tests.version_stamps_fixture import StampRepo

PASSED = (0, "PASSED: version stamps are single-sourced.\n")
CADENCE = "`velesdb-memory` ({}) versions and releases on its own 0.x cadence.\n"
FOOTER = "Last updated: 2026-11-11 · Applies to: velesdb-core {}\n"


class ProseRuleTests(unittest.TestCase):
    def verdict(self, base: "dict[str, str]", change: "dict[str, str]") -> "tuple[int, str]":
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        repo = StampRepo(directory.name, base)
        repo.write(change)
        repo.git("add", "-A")
        return repo.verdict()

    def test_an_older_version_named_as_history_is_accepted_on_either_train(self):
        page = {"docs/MIGRATION.md": "# Migration\n\nText.\n"}
        for note in (
            "The batch API was introduced in velesdb-memory 0.14.0.\n",
            "Fixed in the `velesdb-memory-v0.14.1` release.\n",
            "The filter was introduced in velesdb-core 7.0.0.\n",
        ):
            with self.subTest(note=note):
                self.assertEqual(self.verdict(page, {"docs/MIGRATION.md": page["docs/MIGRATION.md"] + note}), PASSED)
                self.assertEqual(self.verdict(page, {"docs/adr/0042-batch.md": "# ADR\n\n" + note}), PASSED)

    def test_a_history_line_edited_is_prose_on_either_train(self):
        for before, after in (
            ("It was introduced in velesdb-memory 0.14.0.\n", "It was introduced in velesdb-memory 0.15.0.\n"),
            ("It was introduced in velesdb-core 7.0.0.\n", "It was introduced in velesdb-core 7.1.0.\n"),
        ):
            with self.subTest(before=before):
                self.assertEqual(self.verdict({"docs/X.md": "# X\n\n" + before}, {"docs/X.md": "# X\n\n" + after}), PASSED)

    def test_prose_bullets_that_name_history_may_be_reordered(self):
        bullets = ("- introduced in velesdb-memory 0.14.0: the batch API\n", "- since velesdb-memory 0.16.0: the date stamp\n",
                   "- introduced in velesdb-core 7.0.0: the filter\n")
        base = {"docs/X.md": "# X\n\n" + "".join(bullets)}
        self.assertEqual(self.verdict(base, {"docs/X.md": "# X\n\n" + "".join(reversed(bullets))}), PASSED)

    def test_prose_naming_the_current_version_may_be_deleted_on_either_train(self):
        for sentence in ("velesdb-memory 0.18.0 ships it.\n", "The velesdb-wasm 8.2.0 package loads it.\n"):
            with self.subTest(sentence=sentence):
                base = {"docs/X.md": "# X\n\n" + sentence + "\nMore.\n"}
                self.assertEqual(self.verdict(base, {"docs/X.md": "# X\n\nMore.\n"}), PASSED)

    def test_a_stale_current_claim_in_prose_stays_refused(self):
        for sentence in ("velesdb-memory 0.17.0 ships it.\n", "The velesdb-wasm 8.1.0 package loads it.\n"):
            with self.subTest(sentence=sentence):
                code, out = self.verdict({"docs/X.md": "# X\n"}, {"docs/X.md": "# X\n\n" + sentence})
                self.assertEqual(code, 1, out)
                self.assertIn("differs from the tree's version", out)

    def test_a_named_memory_stamp_and_a_footer_stay_stamps(self):
        roadmap = {"ROADMAP.md": "# Roadmap\n\n" + CADENCE.format("0.18.0")}
        code, out = self.verdict(roadmap, {"ROADMAP.md": "# Roadmap\n\n" + CADENCE.format("0.17.0")})
        self.assertEqual(code, 1, out)
        code, out = self.verdict(roadmap, {"ROADMAP.md": "# Roadmap\n"})
        self.assertEqual(code, 1, out)
        self.assertIn("a stamp removed", out)
        guide = {"docs/GUIDE.md": "# Guide\n\n" + FOOTER.format("8.2.0")}
        code, out = self.verdict(guide, {"docs/GUIDE.md": "# Guide\n\n" + FOOTER.format("8.2.0").replace("Last updated", "Refreshed")})
        self.assertEqual(code, 1, out)
        self.assertIn("no owning version changes", out)


if __name__ == "__main__":
    unittest.main()
