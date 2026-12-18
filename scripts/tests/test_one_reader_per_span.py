"""The `Last updated:` headers and the workspace stamp are shapes of the one
table (review r12 N1, lesson 2; docs round 19 item 32).

Two spans still had a reader and a writer outside `STAMP_SHAPES`: the
version of a `Last updated:` header, found by `last_updated_core` and
`last_updated_memory` in check-version-sync.py and written by the bumper
through them, and the `applies to vN.x (workspace X.Y.Z)` stamp, read by a
prose claim and written by the bumper with a substitution of its own. They
ignored the history marker, read the first header only, and a prose claim
matched inside them. Each is now a shape: `last_updated_core`,
`last_updated_memory` (a release dates the line when its version moves),
`workspace_stamp` and `workspace_major` (the `vN.x` a release writes at the
major of its version).
"""

from __future__ import annotations

import sys
import unittest

from scripts.tests.test_span_owner import freshness, memory_release, release, stamp_guard, sync_read
from scripts.tests.version_stamps_fixture import ROOT, bump

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_version_claims as claims  # noqa: E402  (a sibling module, not a package)

SYNC = bump.load_version_sync()
MARK = "<!-- veles:history -->"
PARITY = "docs/reference/ECOSYSTEM_PARITY.md"
MATRIX = "docs/reference/VELESQL_CONFORMANCE_MATRIX.md"
BAR = "QUALITY_BAR.md"


def real(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8")


class InTheTableTests(unittest.TestCase):
    def test_each_span_is_a_shape(self):
        for name, train in (
            ("last_updated_core", claims.WORKSPACE),
            ("last_updated_memory", claims.MEMORY),
            ("workspace_stamp", claims.WORKSPACE),
            ("workspace_major", claims.WORKSPACE),
        ):
            with self.subTest(name=name):
                self.assertEqual(claims.STAMP_SHAPES[name].train, train)

    def test_no_locator_or_substitution_is_left_outside_it(self):
        self.assertFalse(hasattr(SYNC, "last_updated_core"))
        self.assertFalse(hasattr(SYNC, "last_updated_memory"))
        self.assertNotIn("applies to v", (ROOT / "scripts" / "bump_version.py").read_text(encoding="utf-8").lower())
        self.assertNotIn("workspace-version-stamp", [claim.name for claim in claims.VERSION_CLAIMS])

    def test_the_real_pages_are_read_by_the_shapes(self):
        self.assertEqual(sync_read("doc_last_updated_version", real(PARITY), PARITY), "8.2.0")
        self.assertEqual(sync_read("doc_last_updated_version", real(MATRIX), MATRIX), "8.2.0")
        self.assertEqual(sync_read("doc_last_updated_memory_version", real(PARITY), PARITY), "0.18.0")
        self.assertEqual([m.group("version") for m in claims.current_stamps("workspace_major", real(BAR))], ["8"])


class LastUpdatedTests(unittest.TestCase):
    def test_a_prose_claim_does_not_read_the_header(self):
        line = "\n> Last updated: 2026-01-01 (VelesDB v8.1.0)\n"
        owned = claims.owned_spans(real(MATRIX) + line, MATRIX)
        start = (real(MATRIX) + line).rindex("8.1.0")
        self.assertTrue(any(a <= start < b for a, b in owned))

    def test_a_stale_second_header_is_read_and_moved(self):
        text = real(MATRIX) + "\n> Last updated: 2026-01-01 (VelesDB v8.1.0)\n"
        self.assertEqual(sync_read("doc_last_updated_version", text, MATRIX), "8.2.0/8.1.0")
        written = release(text, MATRIX)
        self.assertNotIn("v8.1.0", written)
        self.assertNotIn("2026-01-01", written)

    def test_a_marked_header_is_history_to_every_tool(self):
        line = f"\n> Last updated: 2026-01-01 (VelesDB v7.4.0), the 7.x matrix. {MARK}\n"
        self.assertEqual(sync_read("doc_last_updated_version", real(MATRIX) + line, MATRIX), "8.2.0")
        self.assertTrue(release(real(MATRIX) + line, MATRIX).endswith(line))
        code, out = stamp_guard({MATRIX: real(MATRIX)}, {MATRIX: real(MATRIX) + line})
        self.assertEqual(code, 0, out)

    def test_the_memory_header_moves_with_the_memory_release(self):
        written = memory_release(real(PARITY), PARITY)
        self.assertIn("velesdb-memory 0.19.0", written.split("\n", 3)[2])


class WorkspaceStampTests(unittest.TestCase):
    def test_a_major_that_disagrees_is_flagged(self):
        text = real(BAR).replace("applies to v8.x", "applies to v7.x")
        failures = freshness({BAR: text})
        self.assertEqual(len([f for f in failures if "[workspace-major]" in f]), 1, failures)

    def test_the_release_writes_both(self):
        self.assertIn("applies to v9.x (workspace 9.0.0)", release(real(BAR), BAR, "9.0.0"))

    def test_a_marked_workspace_stamp_is_history(self):
        line = f"\n> The 7.x bar applied to v7.x (workspace 7.4.0). {MARK}\n"
        self.assertEqual(freshness({BAR: real(BAR) + line}), [])
        self.assertTrue(release(real(BAR) + line, BAR, "9.0.0").endswith(line))


if __name__ == "__main__":
    unittest.main()
