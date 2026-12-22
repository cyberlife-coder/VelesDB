"""The install reader reads the other installers a page writes (review r12 N3;
docs round 19 item 34).

A reader copies these from a page as often as `npm install` or `docker
pull`, and none was read, so each was left stale by the release:

* `pnpm add` and `yarn add` of an `@wiscale/<package>@X`, and `npx
  @wiscale/<package>@X`;
* a compose file's `image: velesdb/velesdb:X`, in code;
* `cargo install --version =X` (the requirement's `=` operator);
* `cargo add <crate>@X.Y`, a release line: a prefix, like a `:X.Y` tag.

And what is not a pin is said: an image by `@sha256:` digest, a major-only
tag (`:8`) or crate requirement (`@8`).
"""

from __future__ import annotations

import sys
import unittest

from scripts.tests.test_span_owner import PAGE, SWEPT, freshness, release, stamp_guard
from scripts.tests.version_stamps_fixture import ROOT

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_install_pins as pins  # noqa: E402  (a sibling module, not a package)
import doc_version_claims as claims  # noqa: E402

FENCE = "```"
#: (the page's added text, the version the reader reads, what the 8.3.0 release writes in its place)
STALE = (
    ("\nRun `pnpm add @wiscale/velesdb-wasm@8.1.0`.\n", "8.1.0", "velesdb-wasm@8.3.0`"),
    ("\nRun `yarn add @wiscale/velesdb-wasm@8.1.0`.\n", "8.1.0", "velesdb-wasm@8.3.0`"),
    ("\nRun `npx -y @wiscale/velesdb-sdk@8.1.0 --help`.\n", "8.1.0", "velesdb-sdk@8.3.0 "),
    (f"\n{FENCE}yaml\nservices:\n  db:\n    image: velesdb/velesdb:8.1.0\n{FENCE}\n", "8.1.0", "image: velesdb/velesdb:8.3.0\n"),
    (f'\n{FENCE}yaml\n  - image: "ghcr.io/cyberlife-coder/velesdb:8.1.0"  # pinned\n{FENCE}\n', "8.1.0", 'velesdb:8.3.0"  # pinned'),
    ("\nRun `cargo install velesdb-cli --version =8.1.0`.\n", "8.1.0", "--version =8.3.0`"),
    ("\nRun `cargo install velesdb-cli --version '=8.1.0'`.\n", "8.1.0", "--version '=8.3.0'`"),
    ("\nRun `cargo add velesdb-core@8.1`.\n", "8.1", "velesdb-core@8.3`"),
)
#: Current, so read and left as they are by every tool.
CURRENT = (
    "\nRun `cargo add velesdb-core@8.2`.\n",
    f"\n{FENCE}yaml\nservices:\n  db:\n    image: velesdb/velesdb:8.2\n{FENCE}\n",
)


class StaleTests(unittest.TestCase):
    """Each stale pin is read, flagged, refused and moved at its precision."""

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

    def test_the_release_moves_each(self):
        for line, _version, written in STALE:
            with self.subTest(line=line):
                self.assertIn(written, release(PAGE + line, SWEPT))


class CurrentTests(unittest.TestCase):
    """A release line (`@8.2`, `:8.2`) agrees with every release it is a prefix of."""

    def test_every_tool_reads_each_as_current(self):
        for line in CURRENT:
            with self.subTest(line=line):
                found = pins.install_pins(line)
                self.assertEqual([(pin.group("version"), pin.exact) for pin in found], [("8.2", False)])
                self.assertEqual(freshness({SWEPT: PAGE + line}), [])
                code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
                self.assertEqual(code, 0, out)

    def test_the_release_moves_each_at_its_precision(self):
        written = release(PAGE + "".join(CURRENT), SWEPT)
        self.assertIn("velesdb-core@8.3`", written)
        self.assertIn("image: velesdb/velesdb:8.3\n", written)


class NotAPinTests(unittest.TestCase):
    """A digest, a major alone, a range and a compose key in prose are no pins."""

    def test_none_is_read(self):
        for line in (
            "`docker pull velesdb/velesdb@sha256:0123456789abcdef0123456789abcdef`",
            "`docker pull velesdb/velesdb:8`",
            "`cargo add velesdb-core@8`",
            "`cargo install velesdb-cli --version ^8.1.0`",
            "`pnpm add @wiscale/velesdb-wasm`",
            f"{FENCE}yaml\nimage: velesdb/velesdb:latest\n{FENCE}\n",
            "The compose file says image: velesdb/velesdb:8.1.0 here, in prose.\n",
        ):
            with self.subTest(line=line):
                self.assertEqual(pins.install_pins(line), [])

    def test_the_docstring_says_so(self):
        doc = " ".join(pins.__doc__.split())
        for named in ("`pnpm add`", "`yarn add`", "`npx`", "`image:`", "`--version =X`", "`@sha256:`", "`:8`", "`<crate>@X.Y`"):
            with self.subTest(named=named):
                self.assertIn(named, doc)


if __name__ == "__main__":
    unittest.main()
