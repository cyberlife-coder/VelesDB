"""One owner compares versions: `doc_version_claims.release_parts` (review
r12 L1; docs round 19 item 31).

The install reader reads a Python pin with a post-release or a local label
(`velesdb==8.1.0.post1`, `8.1.0+cpu`), and two places compared versions by
splitting on `.` and calling `int` on each part: a marked line holding one
crashed the stamp guard and the docs freshness guard with a ValueError.
Versions are now ordered on their release parts (`X.Y.Z`, or the `X.Y` a
container tag names), a suffix aside; a value with no release parts is a
named refusal, never a traceback.
"""

from __future__ import annotations

import sys
import unittest

from scripts.tests.test_span_owner import PAGE, SWEPT, freshness, stamp_guard
from scripts.tests.version_stamps_fixture import ROOT

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_version_claims as claims  # noqa: E402  (a sibling module, not a package)

MARK = "<!-- veles:history -->"


class ReleasePartsTests(unittest.TestCase):
    def test_each_form_the_readers_take_has_release_parts(self):
        for version, parts in (
            ("8.1.0", (8, 1, 0)),
            ("8.1.0.post1", (8, 1, 0)),
            ("8.1.0+cpu", (8, 1, 0)),
            ("8.1.0rc1", (8, 1, 0)),
            ("8.1.0.dev2+local.3", (8, 1, 0)),
            ("8.1.0-rc.1", (8, 1, 0)),
            ("8.2", (8, 2)),
        ):
            with self.subTest(version=version):
                self.assertEqual(claims.release_parts(version), parts)

    def test_a_value_with_no_release_parts_is_none(self):
        for version in ("8.x", "latest", "", "8..1"):
            with self.subTest(version=version):
                self.assertIsNone(claims.release_parts(version))

    def test_order_is_on_the_release_parts(self):
        self.assertFalse(claims.version_above("8.2.0.post1", "8.2.0"))
        self.assertFalse(claims.version_above("8.1.0+cpu", "8.2.0"))
        self.assertTrue(claims.version_above("9.0.0.post1", "8.2.0"))
        self.assertTrue(claims.version_above("8.3", "8.2.0"))
        self.assertFalse(claims.version_above("8.2", "8.2.0"))

    def test_an_unreadable_value_is_a_named_refusal(self):
        with self.assertRaisesRegex(claims.UnreadableVersion, "8.x"):
            claims.version_above("8.x", "8.2.0")


class MarkedSuffixedPinTests(unittest.TestCase):
    """A marked pin with a post-release or local label: history, read by every tool without a traceback."""

    LINES = (
        f"\nThe 8.1 client: `pip install velesdb==8.1.0.post1`. {MARK}\n",
        f"\nThe 8.1 CPU wheel: `pip install velesdb==8.1.0+cpu`. {MARK}\n",
    )

    def test_the_docs_freshness_guard_reads_each_as_history(self):
        for line in self.LINES:
            with self.subTest(line=line):
                self.assertEqual(freshness({SWEPT: PAGE + line}), [])

    def test_the_stamp_guard_accepts_each(self):
        for line in self.LINES:
            with self.subTest(line=line):
                code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
                self.assertEqual(code, 0, out)
                self.assertIn("marked as history", out)

    def test_a_marked_suffixed_pin_above_the_current_version_is_refused(self):
        line = f"\nThe next client: `pip install velesdb==9.0.0.post1`. {MARK}\n"
        code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
        self.assertEqual(code, 1, out)
        self.assertIn("above the current", out)
        self.assertNotIn("Traceback", out)


if __name__ == "__main__":
    unittest.main()
