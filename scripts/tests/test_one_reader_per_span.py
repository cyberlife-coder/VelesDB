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


def unread_spans() -> "list[str]":
    """Each span of a shape, on a page the sweep or the sync check reads, that
    neither reads: a shape names a span on every page a person reads (Markdown,
    HTML), and a swept one on a script or a manifest too; the sweep reads each
    of those on its pages, the sync check the formats of its targets whose rule
    writes the shape."""
    targets = [*SYNC.TARGETS, *SYNC.MINOR_TARGETS, *SYNC.MEMORY_TARGETS]
    swept = bump.swept_pages(ROOT)
    found = []
    for rel in sorted(swept | {rel for rel, _fmt in targets if (ROOT / rel).is_file()}):
        formats = [fmt for page, fmt in targets if page == rel]
        found += _spans(rel, [shape for shape in _named(rel) if not _read(shape, rel in swept, formats)])
    return found


def _named(rel: str) -> "list[claims.StampShape]":
    """The shapes that name a span on a page: every one on a page a person reads, the swept ones elsewhere."""
    person = claims.page_kind(rel) != claims.SCRIPT
    return [shape for shape in claims.STAMP_SHAPES.values() if shape.swept or person]


def _spans(rel: str, shapes: "list[claims.StampShape]") -> "list[str]":
    """`path:line shape` of each current span of `shapes` on a page."""
    text = real(rel)
    return [f"{rel}:{text.count(chr(10), 0, m.start()) + 1} {shape.name}" for shape in shapes for m in claims.current_stamps(shape, text, rel)]


def _read(shape: "claims.StampShape", swept: bool, formats: "list[str]") -> bool:
    """Whether a tool reads `shape` on a page: the sweep, or a sync target format whose rule writes it."""
    if swept:
        return True
    return any(fmt == shape.name or shape.name in bump.SHAPE_RULES.get(fmt, ()) for fmt in formats)


class EverySpanHasAReaderTests(unittest.TestCase):
    """r12 N1 follow-up: a span that leaves the prose claims for a shape keeps a reader.

    Once a shape owns a span, the prose claims skip it; on a page where no
    tool reads that shape, the span would be read by nothing and left stale
    by the release (`api-reference.md`'s `Last updated` header).
    """

    def test_every_span_of_a_shape_on_a_read_page_is_read(self):
        self.assertEqual(unread_spans(), [])

    def test_a_version_later_on_a_dated_line_is_no_header(self):
        for name, line in (
            ("last_updated_core", "> Last updated: 2026-06-12 · Applies to: velesdb-core 8.2.0 (feature introduced: VelesDB v2.0.0)\n"),
            ("last_updated_core", "Last updated: 2026-06-12 · since (v2.0.0)\n"),
            ("last_updated_memory", "Last updated: 2026-11-02 · Applies to: velesdb-memory 0.18.0\n"),
        ):
            with self.subTest(name=name, line=line):
                self.assertEqual(claims.shape_matches(name, line), [])

    def test_each_header_form_is_read(self):
        for line, version in (
            ("Last updated: 2026-11-09 (v8.2.0 + notes; velesdb-memory 0.18.0)\n", "8.2.0"),
            ("> Last updated: 2026-11-16 (VelesDB v8.2.0)\n", "8.2.0"),
            ("> **Last updated**: 2026-10-31 (VelesDB v8.2.0). The source\n", "8.2.0"),
            ("Last updated: 2026-01-01 (v3.9.0 / VelesDB v1.14.2)\n", "1.14.2"),
            ("**Last Updated**: May 1, 2026 — VelesDB v1.2.3 (v0.0.1 notes)\n", "1.2.3"),
        ):
            with self.subTest(line=line):
                self.assertEqual([m.group("version") for m in claims.shape_matches("last_updated_core", line)], [version])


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
