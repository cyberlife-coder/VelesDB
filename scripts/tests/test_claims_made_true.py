"""Claims the stamp tooling makes about itself are true (review r11 N4;
docs round 18 item 29).

* The title shape claimed to read "the H1 only", but any `# … — vX.Y.Z`
  line matched, a bash comment in a fence included: the release rewrote it
  and the sync check read `8.2.0/7.4.0`. It now reads an H1 outside code
  only. Every such H1 stays a stamp, so a stale second copy of the title is
  still refused (test_every_stamp_shape, test_stamp_history_line).
* The CHANGELOG and docs/contributing/RELEASE.md said the docs freshness
  guard reads the table; it reads the swept shapes only, as claims. They
  now say which tool reads which entry, and this test holds the lists to
  the code.
"""

from __future__ import annotations

import re
import sys
import tempfile
import unittest
from pathlib import Path

from scripts.tests.version_stamps_fixture import ROOT, SOME_DAY, bump

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_version_claims as claims  # noqa: E402  (a sibling module, not a package)

SYNC = bump.load_version_sync()
DIAGRAMS = "docs/reference/ARCHITECTURE_DIAGRAMS.md"
FENCE = "```"
#: A bash comment in a fence, before and after the H1, in a list item too.
TITLE_PAGE = (
    f"{FENCE}bash\n# step one — v7.4.0\n{FENCE}\n\n"
    "# VelesDB Architecture Diagrams — v8.2.0\n\n"
    f"{FENCE}bash\n# the 7.x layout — v7.4.0\n{FENCE}\n\n"
    f"- {FENCE}bash\n# the 7.x layout — v7.4.0\n  {FENCE}\n"
)


def sync_read(fmt: str, text: str, rel: str) -> str:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / rel
        path.parent.mkdir(parents=True)
        path.write_text(text, encoding="utf-8")
        return SYNC._READERS[fmt](path)


class TitleShapeTests(unittest.TestCase):
    """`md_title_version` reads an H1 outside code, and nothing in a fence."""

    def test_the_shape_reads_the_h1_outside_code_only(self):
        self.assertEqual([m.group("version") for m in claims.shape_matches("md_title_version", TITLE_PAGE)], ["8.2.0"])

    def test_the_release_moves_the_title_only(self):
        written = bump.release_rewrite(TITLE_PAGE, ROOT / DIAGRAMS, ["md_title_version"], "8.3.0", SOME_DAY)
        self.assertEqual(written, TITLE_PAGE.replace("Diagrams — v8.2.0", "Diagrams — v8.3.0"))

    def test_the_sync_reader_reads_the_title_only(self):
        self.assertEqual(sync_read("md_title_version", TITLE_PAGE, DIAGRAMS), "8.2.0")


def _paragraph(text: str, lead: str) -> str:
    """The bullet of `text` that starts with `lead`, up to the next bullet or blank line."""
    m = re.search(r"(?ms)^- " + re.escape(lead) + r".*?(?=^- |^\s*$)", text)
    if m is None:
        raise AssertionError(f"no bullet starting {lead!r}")
    return " ".join(m.group(0).split())


def _named_shapes(text: str) -> "set[str]":
    return {name for name in re.findall(r"`([a-z_]+)`", text) if name in claims.STAMP_SHAPES}


def sync_shapes() -> "set[str]":
    """The shapes `check-version-sync.py` reads, from its source."""
    source = (ROOT / "scripts" / "check-version-sync.py").read_text(encoding="utf-8")
    found = re.findall(r'_read_every\([^,()]*,\s*"([a-z_]+)"', source) + re.findall(r'_current_version\(\s*"([a-z_]+)"', source)
    return set(found) & set(claims.STAMP_SHAPES)


class WhoReadsWhichShapeTests(unittest.TestCase):
    """The docs name exactly the entries of the table each tool reads."""

    RELEASE = (ROOT / "docs" / "contributing" / "RELEASE.md").read_text(encoding="utf-8")
    CHANGELOG = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8").split("\n## [", 2)[1]

    def test_the_sync_check_reads_the_shapes_release_md_names(self):
        self.assertEqual(_named_shapes(_paragraph(self.RELEASE, "`check-version-sync.py` reads")), sync_shapes())

    def test_the_freshness_guard_reads_the_swept_shapes_release_md_names(self):
        swept = {name for name, shape in claims.STAMP_SHAPES.items() if shape.swept}
        self.assertEqual(_named_shapes(_paragraph(self.RELEASE, "The docs freshness guard reads")), swept)

    def test_the_changelog_names_the_same_readers(self):
        swept = {name for name, shape in claims.STAMP_SHAPES.items() if shape.swept}
        unread = set(claims.STAMP_SHAPES) - sync_shapes()
        entry = " ".join(self.CHANGELOG.split())
        self.assertIn("freshness guard reads every shape as a claim on every page of the registry a person reads", entry)
        for name in sorted(swept | unread):
            with self.subTest(name=name):
                self.assertIn(f"`{name}`", entry)
        self.assertNotIn("docs freshness guard and both bumpers read it", entry)


if __name__ == "__main__":
    unittest.main()
