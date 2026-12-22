"""The install reader reads every pin a reader of the page copies (review
r11 N2; docs round 18 item 28).

The reader of `doc_install_pins` missed pins a page writes and a person
runs, so each was read by no tool and left stale by the release:

* a Python requirement with a post-release or a local label
  (`velesdb==X.post1`, `velesdb==X+local`);
* a container tag of a published `major.minor` (`:8.2`) or with a suffix
  (`:X-alpine`);
* a `\\` continuation on a page with CRLF line ends;
* a fence opened in a blockquote or a list item;
* `cargo binstall`, `uv tool install pkg@X` (and, read since item 24,
  `cargo add crate@X` and `npm install @wiscale/pkg@X`);
* and the floor grammar crossed the closing backtick of a command:
  `` `pip install velesdb==X` or later `` read as a floor, not a pin.

Each probe goes through the docs freshness guard, the stamp guard, the
release and, where the page has one, the sync reader.
"""

from __future__ import annotations

import sys
import unittest

from scripts.tests.test_span_owner import INSTALL, MEMORY_BASE, MEMORY_PAGE, PAGE, SWEPT, freshness, memory_release, real, release, stamp_guard, sync_read
from scripts.tests.version_stamps_fixture import ROOT

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_install_pins as pins  # noqa: E402  (a sibling module, not a package)
import doc_version_claims as claims  # noqa: E402

FENCE = "```"
#: (the page's added text, the version the reader reads, what the 8.3.0 release writes in its place)
STALE = (
    (f"\n{FENCE}bash\npip install velesdb==8.1.0.post1\n{FENCE}\n", "8.1.0.post1", "velesdb==8.3.0\n"),
    (f"\n{FENCE}bash\npip install velesdb==8.1.0+local\n{FENCE}\n", "8.1.0+local", "velesdb==8.3.0\n"),
    (f"\n{FENCE}bash\npip install velesdb==8.2.0.post1\n{FENCE}\n", "8.2.0.post1", "velesdb==8.3.0\n"),
    (f"\n{FENCE}bash\ndocker pull ghcr.io/cyberlife-coder/velesdb:8.1\n{FENCE}\n", "8.1", "velesdb:8.3\n"),
    (f"\n{FENCE}bash\ndocker pull ghcr.io/cyberlife-coder/velesdb:8.1.0-alpine\n{FENCE}\n", "8.1.0", "velesdb:8.3.0-alpine\n"),
    (f"\n> {FENCE}bash\n> pip install velesdb==8.1.0\n> {FENCE}\n", "8.1.0", "velesdb==8.3.0\n"),
    (f"\n- {FENCE}bash\n  pip install velesdb==8.1.0\n  {FENCE}\n", "8.1.0", "velesdb==8.3.0\n"),
    (f"\n1. {FENCE}bash\n   cargo install velesdb-cli@8.1.0\n   {FENCE}\n", "8.1.0", "velesdb-cli@8.3.0\n"),
    ("\nRun `cargo binstall velesdb-cli@8.1.0`.\n", "8.1.0", "velesdb-cli@8.3.0`"),
    ("\nRun `cargo add velesdb-core@8.1.0`.\n", "8.1.0", "velesdb-core@8.3.0`"),
    ("\nRun `uv tool install velesdb@8.1.0`.\n", "8.1.0", "velesdb@8.3.0`"),
    ("\nRun `npm install @wiscale/velesdb-wasm@8.1.0`.\n", "8.1.0", "velesdb-wasm@8.3.0`"),
    ("\nRun `pip install velesdb==8.1.0` or later.\n", "8.1.0", "velesdb==8.3.0` or later"),
    ("\nRun `docker pull ghcr.io/cyberlife-coder/velesdb:8.1.0`+ for the API.\n", "8.1.0", "velesdb:8.3.0`+"),
)
#: Current, so read and left as they are.
CURRENT = (
    f"\n{FENCE}bash\ndocker pull ghcr.io/cyberlife-coder/velesdb:8.2\n{FENCE}\n",
    f"\n{FENCE}bash\ndocker run ghcr.io/cyberlife-coder/velesdb:8.2.0-alpine\n{FENCE}\n",
)


class StalePinTests(unittest.TestCase):
    """Each stale pin is read, flagged, refused and moved."""

    def test_the_install_reader_reads_each(self):
        for line, version, _written in STALE:
            with self.subTest(line=line):
                found = [(pin.train, pin.group("version")) for pin in pins.install_pins(line)]
                self.assertEqual(found, [(claims.WORKSPACE, version)])

    def test_the_docs_freshness_guard_flags_each(self):
        for line, _version, _written in STALE:
            with self.subTest(line=line):
                failures = freshness({SWEPT: PAGE + line})
                self.assertEqual(len([f for f in failures if "[install-command-core]" in f]), 1, failures)

    def test_the_stamp_guard_refuses_each(self):
        for line, _version, _written in STALE:
            with self.subTest(line=line):
                code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
                self.assertEqual(code, 1, out)

    def test_the_release_writes_a_plain_version_at_its_precision(self):
        for line, _version, written in STALE:
            with self.subTest(line=line):
                self.assertIn(written, release(PAGE + line, SWEPT))


class CurrentPinTests(unittest.TestCase):
    """A `major.minor` tag agrees with the version it is a prefix of; a suffix is kept."""

    def test_every_tool_reads_each_as_current(self):
        for line in CURRENT:
            with self.subTest(line=line):
                self.assertEqual(len(pins.install_pins(line)), 1)
                self.assertEqual(freshness({SWEPT: PAGE + line}), [])
                code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
                self.assertEqual(code, 0, out)

    def test_the_release_moves_each_at_its_precision(self):
        written = release(PAGE + "".join(CURRENT), SWEPT)
        self.assertIn("velesdb:8.3\n", written)
        self.assertIn("velesdb:8.3.0-alpine\n", written)

    def test_the_sync_reader_reads_a_suffixed_tag(self):
        line = f"\n{FENCE}bash\ndocker pull ghcr.io/cyberlife-coder/velesdb:8.1.0-alpine\n{FENCE}\n"
        self.assertEqual(sync_read("ghcr_image", real(INSTALL) + line, INSTALL), "8.2.0/8.1.0")


class CrlfTests(unittest.TestCase):
    """A page with CRLF line ends: a continuation and a fence close as on LF."""

    def test_a_continuation_is_one_command(self):
        text = "```bash\r\npip install \\\r\n  velesdb==8.1.0\r\n```\r\n"
        self.assertEqual([pin.group("version") for pin in pins.install_pins(text)], ["8.1.0"])

    def test_a_fence_closes_on_its_crlf_line(self):
        text = "```bash\r\necho\r\n```\r\nThe `velesdb==8.1.0` note.\r\n```bash\r\npip install velesdb==8.1.0\r\n```\r\n"
        spans = pins.code_spans(text)
        self.assertEqual(len([span for span in spans if text[span[0] : span[1]].startswith("```")]), 2, spans)


class MemoryTrainTests(unittest.TestCase):
    """The memory train's binstall and npm installs read against the memory version."""

    LINE = "\nRun `cargo binstall velesdb-memory@0.17.0` or `npm i @wiscale/velesdb-memory-node@0.17.0`.\n"

    def test_each_is_a_memory_pin(self):
        found = [(pin.train, pin.group("version")) for pin in pins.install_pins(self.LINE)]
        self.assertEqual(found, [(claims.MEMORY, "0.17.0")] * 2)
        failures = freshness({MEMORY_PAGE: MEMORY_BASE + self.LINE})
        self.assertEqual(len([f for f in failures if "[install-command-memory]" in f]), 2, failures)
        self.assertIn("velesdb-memory@0.19.0", memory_release(MEMORY_BASE + self.LINE, MEMORY_PAGE))

    def test_a_tag_in_code_before_or_later_is_a_stamp(self):
        line = "\nFetch it with `git checkout velesdb-memory-v0.17.0` or later.\n"
        failures = freshness({MEMORY_PAGE: MEMORY_BASE + line})
        self.assertEqual(len([f for f in failures if "[memory-git-tag]" in f]), 1, failures)
        self.assertIn("velesdb-memory-v0.19.0` or later", memory_release(MEMORY_BASE + line, MEMORY_PAGE))


class NotAPinTests(unittest.TestCase):
    """Still not read: a split requirement, a floor specifier, a tag that names no version."""

    def test_none_is_read(self):
        for line in (
            "`pip install velesdb == 8.1.0`",
            "`pip install velesdb>=8.1.0`",
            "`docker pull ghcr.io/cyberlife-coder/velesdb:latest`",
            "`docker pull ghcr.io/cyberlife-coder/velesdb:8`",
            "`pip install velesdb@8.1.0`",
            "pip install velesdb==8.1.0",
        ):
            with self.subTest(line=line):
                self.assertEqual(pins.install_pins(line), [])


if __name__ == "__main__":
    unittest.main()
