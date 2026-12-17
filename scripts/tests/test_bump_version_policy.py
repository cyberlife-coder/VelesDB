"""What either bumper writes on a line, whichever train runs it.

`bump_version.py X.Y.Z` (the workspace) and `bump_version.py --memory X.Y.Z`
(the memory train) share lines and must apply one policy to them:

* a run at the version a line already carries writes nothing on it, so a
  run at the current version is the fix for a line a release left stale,
  and changes that line only;
* a dated line whose version moves takes the day of the run; one whose
  version does not move keeps its day, whichever train runs.
"""

from __future__ import annotations

import datetime
import re
import unittest
from pathlib import Path

from scripts.tests.test_bump_version import SCRIPTS, bump

ROOT = SCRIPTS.parent
DAY = datetime.date(2027, 2, 3)


def _declared(manifest: str) -> str:
    text = (ROOT / manifest).read_text(encoding="utf-8")
    return re.search(r'(?m)^version\s*=\s*"([^"]+)"', text[text.find("[workspace.package]") :] if manifest == "Cargo.toml" else text).group(1)


def _rewritten(rel: str, fmt: str, ver: str, text: "str | None" = None) -> str:
    path = ROOT / rel
    source = path.read_text(encoding="utf-8") if text is None else text
    return bump._rewrite(source, fmt, bump._Bump(path, ver, DAY))[0]


class IdempotenceTests(unittest.TestCase):
    """A run at the current version is a no-op on a tree already current."""

    def assert_no_op(self, targets: "list[tuple[str, str]]", ver: str) -> None:
        for rel, fmt in targets:
            if not (ROOT / rel).exists():
                continue
            with self.subTest(target=rel, fmt=fmt):
                self.assertEqual(_rewritten(rel, fmt, ver), (ROOT / rel).read_text(encoding="utf-8"))

    def test_the_workspace_bumper_at_the_current_version_changes_nothing(self) -> None:
        # r5 M1: it re-dated ECOSYSTEM_PARITY and VELESQL_CONFORMANCE_MATRIX
        # and dropped the ROADMAP header's clause.
        self.assert_no_op(bump.TARGETS + bump.swept_stamp_targets(), _declared("Cargo.toml"))

    def test_the_memory_bumper_at_the_current_version_changes_nothing(self) -> None:
        self.assert_no_op(bump.memory_targets() + bump.memory_swept_targets(), _declared(bump.MEMORY_MANIFEST))

    def test_a_run_at_the_current_version_writes_the_stale_line_and_only_it(self) -> None:
        page = (
            "# Parity\n\n"
            "Last updated: 2026-11-09 (v8.1.0 + notes; velesdb-memory 0.18.0)\n\n"
            "> **Last updated:** 2026-10-30 — covers v8.2.0 (current) — the release; the packages "
            "published before it are 7.1.0. Next.\n"
        )
        rel = "docs/reference/ECOSYSTEM_PARITY.md"
        written = bump.release_rewrite(page, ROOT / rel, ["doc_last_updated_version", "roadmap_current"], "8.2.0", DAY)
        self.assertEqual(written, page.replace("2026-11-09 (v8.1.0", "2027-02-03 (v8.2.0"))


class DatePolicyTests(unittest.TestCase):
    """A dated line takes the day of the run where its version moves, on either train."""

    LINE = "Last updated: 2026-11-09 (v8.2.0 + notes; velesdb-memory 0.18.0)\n"
    REL = "docs/reference/ECOSYSTEM_PARITY.md"

    def test_the_workspace_train_dates_the_line_it_moves(self) -> None:
        written = _rewritten(self.REL, "doc_last_updated_version", "8.3.0", self.LINE)
        self.assertEqual(written, "Last updated: 2027-02-03 (v8.3.0 + notes; velesdb-memory 0.18.0)\n")

    def test_the_memory_train_dates_the_line_it_moves(self) -> None:
        # r5 L2: it moved the version and left the day of another release.
        written = _rewritten(self.REL, "doc_last_updated_memory_version", "0.19.0", self.LINE)
        self.assertEqual(written, "Last updated: 2027-02-03 (v8.2.0 + notes; velesdb-memory 0.19.0)\n")

    def test_neither_train_dates_a_line_whose_version_does_not_move(self) -> None:
        self.assertEqual(_rewritten(self.REL, "doc_last_updated_version", "8.2.0", self.LINE), self.LINE)
        self.assertEqual(_rewritten(self.REL, "doc_last_updated_memory_version", "0.18.0", self.LINE), self.LINE)

    def test_both_trains_in_one_release_date_the_line_once(self) -> None:
        once = bump.release_rewrite(self.LINE, ROOT / self.REL, ["doc_last_updated_version"], "8.3.0", DAY)
        both = bump.release_rewrite(once, ROOT / self.REL, ["doc_last_updated_memory_version"], "0.19.0", DAY)
        self.assertEqual(both, "Last updated: 2027-02-03 (v8.3.0 + notes; velesdb-memory 0.19.0)\n")


if __name__ == "__main__":
    unittest.main()
