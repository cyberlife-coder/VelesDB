"""Each spelling a version takes on a page is read (review r13 nits; docs
round 20 item 40).

The readers missed spellings a page writes and a person copies:

* a PEP 440 label in capitals (`velesdb==8.1.0.POST1`, `8.1.0RC1`): the
  install reader read the pin, and the order of versions found no release
  parts in it, so a marked or a future one was refused as "no version";
* an image tag followed by its digest (`velesdb:8.1.0@sha256:…`): the tag
  was not read at all;
* a crate requirement with the `=` operator (`velesdb-cli@=8.1.0`) or a
  pre-release (`velesdb-cli@8.1.0-rc.1`);
* a `Workspace X.Y.Z` stamp in capitals, which `workspace_major` beside it
  already read.

A digest names one image: the tag before it is read, so a stale or a
future one is refused, but no release writes it, because the digest of
the image it would name is not known until that image is built.
"""

from __future__ import annotations

import sys
import unittest

from scripts.tests.test_span_owner import MARK, PAGE, SWEPT, freshness, release, stamp_guard
from scripts.tests.version_stamps_fixture import ROOT

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_install_pins as pins  # noqa: E402  (a sibling module, not a package)
import doc_version_claims as claims  # noqa: E402

DIGEST = "@sha256:" + "0f" * 32
#: (the page's added text, the version the reader reads, what the 8.3.0 release writes in its place)
STALE = (
    ("\nRun `pip install velesdb==8.1.0.POST1`.\n", "8.1.0.POST1", "velesdb==8.3.0`"),
    ("\nRun `cargo install velesdb-cli@=8.1.0`.\n", "8.1.0", "velesdb-cli@=8.3.0`"),
    ("\nRun `cargo install velesdb-cli@8.1.0-rc.1`.\n", "8.1.0-rc.1", "velesdb-cli@8.3.0`"),
    ("\nRun `cargo add velesdb-core@=8.1`.\n", "8.1", "velesdb-core@=8.3`"),
)


class CapitalLabelTests(unittest.TestCase):
    def test_a_pep_440_label_in_capitals_has_release_parts(self):
        for version in ("8.1.0.POST1", "8.1.0RC1", "8.1.0.Dev2", "8.1.0A1"):
            with self.subTest(version=version):
                self.assertEqual(claims.release_parts(version), (8, 1, 0))
        self.assertTrue(claims.version_above("9.9.9.POST1", "8.2.0"))

    def test_a_marked_future_pin_in_capitals_is_refused_as_above(self):
        code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + f"\nRun `pip install velesdb==9.9.9.POST1`. {MARK}\n"})
        self.assertEqual(code, 1, out)
        self.assertIn("9.9.9.POST1 is marked as history above the current", out)
        self.assertNotIn("is no version", out)


class StaleSpellingTests(unittest.TestCase):
    def test_the_install_reader_reads_each(self):
        for line, version, _written in STALE:
            with self.subTest(line=line):
                self.assertEqual([pin.group("version") for pin in pins.install_pins(line)], [version])

    def test_every_tool_refuses_each(self):
        for line, _version, _written in STALE:
            with self.subTest(line=line):
                failures = freshness({SWEPT: PAGE + line})
                self.assertEqual(len([f for f in failures if "[install-command-core]" in f]), 1, failures)
                code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
                self.assertEqual(code, 1, out)

    def test_the_release_writes_each_at_its_precision(self):
        for line, _version, written in STALE:
            with self.subTest(line=line):
                self.assertIn(written, release(PAGE + line, SWEPT))


class DigestTests(unittest.TestCase):
    STALE = f"\nRun `docker pull ghcr.io/cyberlife-coder/velesdb:8.1.0{DIGEST}`.\n"
    CURRENT = f"\nRun `docker pull ghcr.io/cyberlife-coder/velesdb:8.2.0{DIGEST}`.\n"

    def test_the_tag_before_a_digest_is_read(self):
        self.assertEqual([pin.group("version") for pin in pins.install_pins(self.STALE)], ["8.1.0"])
        failures = freshness({SWEPT: PAGE + self.STALE})
        self.assertEqual(len([f for f in failures if "[install-command-core]" in f]), 1, failures)
        self.assertEqual(freshness({SWEPT: PAGE + self.CURRENT}), [])

    def test_no_release_writes_a_tag_a_digest_follows(self):
        for line in (self.STALE, self.CURRENT):
            with self.subTest(line=line):
                self.assertIn(line.strip(), release(PAGE + line, SWEPT))


class WorkspaceStampTests(unittest.TestCase):
    LINE = "\n> applies to v8.x (Workspace 8.1.0).\n"

    def test_a_workspace_stamp_in_capitals_is_read_and_moved(self):
        failures = freshness({SWEPT: PAGE + self.LINE})
        self.assertEqual(len([f for f in failures if "[workspace-stamp]" in f]), 1, failures)
        self.assertIn("(Workspace 8.3.0)", release(PAGE + self.LINE, SWEPT))


if __name__ == "__main__":
    unittest.main()
