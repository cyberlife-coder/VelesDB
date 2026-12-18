"""A version span has one owner: the stamp shape or the install pin that
covers it (review r11 M1, L1, L2; docs round 18 items 24 and 25).

Round 17 made every line in a stamp's shape current whatever words surround
it, but the edges of that table still gave one span two owners:

* a prose claim matched inside a crate footer (`` `velesdb-cli v8.1.0` ``),
  the node footer, `cargo install velesdb-cli@8.1.0` and the memory train's
  installs, and read history from the sentence: a stale memory install
  after "Before you start" passed every tool, and a marked footer was
  refused, rewritten by the release, then refused as a marker at the
  current version;
* writer-only patterns (`ghcr_image`) and reader/writer pairs kept outside
  the table (`applies_to_stamp` three times, a case-insensitive footer
  pattern, `deb_*`, `wasm_cdn_url`) ignored the marker and the floor.

The rule: a span a stamp shape or an install pin covers is never prose, and
its shape or the install reader is its one reader and writer, in the stamp
guard, the sync check, the docs freshness guard and both bumpers. A marker
or a floor above the current version of its train is refused for every
shape and pin, by the table's owner.
"""

from __future__ import annotations

import re
import sys
import tempfile
import unittest
from pathlib import Path

from scripts.tests.version_stamps_fixture import ROOT, SOME_DAY, StampRepo, bump, mod

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_install_pins as pins  # noqa: E402  (a sibling module, not a package)
import doc_version_claims as claims  # noqa: E402

SYNC = bump.load_version_sync()
GUARD = bump.load_guard()
MARK = "<!-- veles:history -->"
CLI = "crates/velesdb-cli/README.md"
NODE = "crates/velesdb-node/README.md"
SWEPT = "docs/getting-started.md"
INSTALL = "docs/guides/INSTALLATION.md"
MEMORY_PAGE = "docs/guides/AGENT_MEMORY.md"
CHEATSHEET = "docs/reference/VELESQL_CHEATSHEET.md"
PAGE = "# Start\n\nApplies to: velesdb-core 8.2.0\n"
MEMORY_BASE = "# Memory\n\nApplies to: velesdb-memory 0.18.0\n"
VERSIONS = {claims.WORKSPACE: "8.2.0", claims.MEMORY: "0.18.0"}
#: Manifests: one version each, no prose, no marker; their first-match rule
#: is the only one a manifest has.
MANIFEST_FORMATS = {
    "toml", "json", "npm_lock", "npm_lock_pkg", "py_init_version", "dockerfile_label", "cargo_lock_core",
    "cargo_lock_memory", "cargo_lock_node", "pip_common_floor", "fastapi_app_version",
}


def real(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8")


def freshness(files: "dict[str, str]") -> "list[str]":
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        tree = {
            "Cargo.toml": '[workspace.package]\nversion = "8.2.0"\n',
            "crates/velesdb-memory/Cargo.toml": '[package]\nname = "velesdb-memory"\nversion = "0.18.0"\n',
            **files,
        }
        for name, text in tree.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text, encoding="utf-8")
        return GUARD.guard_versions(root)[0]


def stamp_guard(base: "dict[str, str]", head: "dict[str, str]") -> "tuple[int, str]":
    with tempfile.TemporaryDirectory() as directory:
        repo = StampRepo(directory, base)
        repo.write(head)
        return repo.verdict()


def release(text: str, rel: str, version: str = "8.3.0") -> str:
    """The page as the workspace release writes it: its targets and the sweep."""
    return bump.release_rewrite(text, ROOT / rel, bump.page_formats((rel,), {rel}), version, SOME_DAY)


def memory_release(text: str, rel: str, version: str = "0.19.0") -> str:
    return bump.release_rewrite(text, ROOT / rel, bump.memory_page_formats((rel,), {rel}), version, SOME_DAY)


def sync_read(fmt: str, text: str, rel: str) -> str:
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / rel
        path.parent.mkdir(parents=True)
        path.write_text(text, encoding="utf-8")
        return SYNC._READERS[fmt](path)


class MarkedSpanTests(unittest.TestCase):
    """r11 M1(b) and L1: the marker is honoured on every shape and pin, by every tool."""

    CASES = (
        (CLI, f"\n`velesdb-cli v7.4.0` was the CLI of the 7.x API. {MARK}\n", "crate_footer_stamp", "8.2.0"),
        (INSTALL, f"\nThe last image before the 8.x layout is `docker pull ghcr.io/cyberlife-coder/velesdb:7.4.0` {MARK}\n", "ghcr_image", "8.2.0"),
        (SWEPT, f"\nThe 7.x CLI: `cargo install velesdb-cli@7.4.0`, the API this page documents. {MARK}\n", None, None),
    )

    def test_the_docs_freshness_guard_reads_the_marked_line_as_history(self):
        for rel, line, _fmt, _read in self.CASES:
            with self.subTest(rel=rel):
                self.assertEqual(freshness({rel: real(rel) + line}), [])

    def test_the_stamp_guard_accepts_the_marked_line(self):
        for rel, line, _fmt, _read in self.CASES:
            with self.subTest(rel=rel):
                code, out = stamp_guard({rel: real(rel)}, {rel: real(rel) + line})
                self.assertEqual(code, 0, out)
                self.assertIn("marked as history", out)

    def test_the_release_leaves_the_marked_line(self):
        for rel, line, _fmt, _read in self.CASES:
            with self.subTest(rel=rel):
                self.assertTrue(release(real(rel) + line, rel).endswith(line))

    def test_the_sync_reader_skips_the_marked_line(self):
        for rel, line, fmt, read in self.CASES:
            if fmt:
                with self.subTest(rel=rel):
                    self.assertEqual(sync_read(fmt, real(rel) + line, rel), read)

    def test_the_marked_node_footer_is_history_to_every_tool(self):
        line = f"\n`velesdb-node v0.17.0` (npm `@wiscale/velesdb-memory-node@0.17.0`) shipped the 0.17 loader. {MARK}\n"
        self.assertEqual(freshness({NODE: real(NODE) + line}), [])
        code, out = stamp_guard({NODE: real(NODE)}, {NODE: real(NODE) + line})
        self.assertEqual(code, 0, out)
        self.assertTrue(memory_release(real(NODE) + line, NODE).endswith(line))
        self.assertEqual(sync_read("node_readme_stamp", real(NODE) + line, NODE), "0.18.0")

    def test_a_release_then_the_guard_agree_on_the_marked_line(self):
        rel, line = SWEPT, self.CASES[2][1]
        head = release(real(rel) + line, rel)
        code, out = stamp_guard({rel: real(rel) + line}, {rel: head, "Cargo.toml": 'version = "8.3.0"\n'})
        self.assertEqual(code, 0, out)


class UnmarkedSpanTests(unittest.TestCase):
    """The same spans unmarked are stamps: a stale one is caught and moved, whatever the sentence says."""

    def test_a_stale_crate_footer_is_a_stamp_to_every_tool(self):
        line = "\nBefore 8.x the footer read `velesdb-cli v7.4.0`.\n"
        failures = freshness({CLI: real(CLI) + line})
        self.assertEqual(len(failures), 1, failures)
        code, out = stamp_guard({CLI: real(CLI)}, {CLI: real(CLI) + line})
        self.assertEqual(code, 1, out)
        self.assertEqual(release(real(CLI) + line, CLI).count("`velesdb-cli v8.3.0`"), 2)
        self.assertEqual(sync_read("crate_footer_stamp", real(CLI) + line, CLI), "8.2.0/7.4.0")


class MemoryInstallTests(unittest.TestCase):
    """r11 M1(a): the memory train's installs are pins of the memory version."""

    LINES = (
        "Before you start, install the daemon: `cargo install velesdb-memory@0.17.0`.\n",
        "Before you start, install the addon: `npm install @wiscale/velesdb-memory-node@0.17.0`.\n",
    )

    def test_the_install_reader_reads_each_against_the_memory_train(self):
        for line in self.LINES:
            with self.subTest(line=line):
                found = [(pin.train, pin.group("version")) for pin in pins.install_pins(line)]
                self.assertEqual(found, [(claims.MEMORY, "0.17.0")])

    def test_the_docs_freshness_guard_flags_each(self):
        failures = freshness({MEMORY_PAGE: MEMORY_BASE + "".join(self.LINES)})
        self.assertEqual(len([f for f in failures if "[install-command-memory]" in f]), 2, failures)

    def test_the_stamp_guard_refuses_each(self):
        for line in self.LINES:
            with self.subTest(line=line):
                code, out = stamp_guard({MEMORY_PAGE: MEMORY_BASE}, {MEMORY_PAGE: MEMORY_BASE + line})
                self.assertEqual(code, 1, out)

    def test_the_memory_release_moves_each(self):
        written = memory_release(MEMORY_BASE + "".join(self.LINES), MEMORY_PAGE)
        self.assertIn("velesdb-memory@0.19.0", written)
        self.assertIn("velesdb-memory-node@0.19.0", written)

    def test_the_workspace_release_leaves_them(self):
        self.assertIn("".join(self.LINES), release(PAGE + "".join(self.LINES), SWEPT))


class PrecedenceTests(unittest.TestCase):
    """No prose claim matches inside a span a shape or a pin covers."""

    def test_no_prose_match_on_a_covered_span(self):
        cases = (
            (CLI, "`velesdb-cli v7.4.0`"),
            (NODE, "`velesdb-node v0.17.0` (npm `@wiscale/velesdb-memory-node@0.17.0`)"),
            (SWEPT, "`cargo install velesdb-cli@7.4.0`"),
            (SWEPT, "`cargo install velesdb-memory@0.17.0`"),
            (SWEPT, "Applies to: velesdb-core 7.4.0"),
        )
        prose = [claim for claim in claims.VERSION_CLAIMS if not claim.stamp]
        for rel, text in cases:
            for claim in prose:
                with self.subTest(rel=rel, claim=claim.name):
                    self.assertEqual(claims.claim_matches(claim, text, rel), [])

    def test_on_every_real_page_prose_and_owned_spans_are_disjoint(self):
        prose = [claim for claim in claims.VERSION_CLAIMS if not claim.stamp]
        for path in GUARD.scanned_doc_files(ROOT):
            rel, text = path.relative_to(ROOT).as_posix(), path.read_text(encoding="utf-8")
            owned = claims.owned_spans(text, rel)
            for claim in prose:
                for m in claims.claim_matches(claim, text, rel):
                    start, end = m.span("version")
                    self.assertFalse(any(a < end and start < b for a, b in owned), f"{rel}: {claim.name} at {start}")


class OneWriterTests(unittest.TestCase):
    """r11 L1: no reader/writer pair of a page lives outside the table and the install reader."""

    def test_the_bumper_keeps_patterns_for_manifests_only(self):
        self.assertEqual(set(bump.PATTERN_RULES) - MANIFEST_FORMATS, set())

    def test_every_page_target_reads_through_the_table_or_the_install_reader(self):
        pages = [(rel, fmt) for rel, fmt in (*bump.TARGETS, *SYNC.MEMORY_TARGETS) if re.search(r"\.(?:md|html|sh)$", rel)]
        for rel, fmt in pages:
            with self.subTest(rel=rel, fmt=fmt):
                self.assertNotIn(fmt, bump.PATTERN_RULES)

    def test_the_structural_footer_check_reads_the_table(self):
        page = f"Applies to: velesdb-core 7.0.0 {MARK}\n\napplies to: velesdb-core 7.0.0\n"
        with tempfile.TemporaryDirectory() as directory:
            repo = StampRepo(directory, {SWEPT: PAGE})
            repo.write({SWEPT: page})
            self.assertEqual(mod.footer_violations(repo.root, "8.2.0"), [])


class AboveTheCurrentVersionTests(unittest.TestCase):
    """r11 L2: a marker or a floor above the current version is refused, for every shape and pin."""

    def _refusals(self, text: str, rel: str) -> "list[str]":
        return claims.history_marks(text, rel, VERSIONS)[1]

    def test_a_marked_line_above_the_current_version_is_refused_for_every_shape(self):
        for shape in claims.page_shapes(CLI):
            version = "9.0.0" if shape.train == claims.WORKSPACE else "0.99.0"
            # A non-exact shape (`applies to v8.x`) carries the major alone.
            version = version if shape.exact else version.split(".")[0]
            line = shape.example.replace("{V}", version) + f" {MARK}\n"
            with self.subTest(shape=shape.name):
                self.assertTrue(any("above the current" in r for r in self._refusals(line, CLI)), (line, self._refusals(line, CLI)))

    def test_a_floor_above_the_current_version_is_refused_for_every_shape_that_takes_one(self):
        checked = 0
        for shape in claims.page_shapes(CLI):
            version = "9.0.0" if shape.train == claims.WORKSPACE else "0.99.0"
            line = shape.example.replace("{V}", version) + " or later\n"
            matches = claims.shape_matches(shape, line)
            if not matches or not claims.is_floor(line, *matches[0].span("version")):
                continue
            checked += 1
            with self.subTest(shape=shape.name):
                self.assertTrue(any("above the current" in r for r in self._refusals(line, CLI)), line)
        self.assertGreaterEqual(checked, 4)

    def test_a_marked_or_floored_pin_above_the_current_version_is_refused(self):
        for line in (
            f"`pip install velesdb==9.0.0` {MARK}\n",
            f"`cargo install velesdb-memory@0.99.0` {MARK}\n",
            f"`docker pull ghcr.io/cyberlife-coder/velesdb:9.0.0` {MARK}\n",
        ):
            with self.subTest(line=line):
                self.assertTrue(any("above the current" in r for r in self._refusals(line, SWEPT)), line)

    def test_the_stamp_guard_refuses_the_label_above_the_current_version(self):
        for tail in (f"9.0.0 {MARK}", "9.0.0 or later"):
            with self.subTest(tail=tail):
                head = real(CHEATSHEET) + f"\n> **VelesDB version:** {tail}\n"
                code, out = stamp_guard({CHEATSHEET: real(CHEATSHEET)}, {CHEATSHEET: head})
                self.assertEqual(code, 1, out)
                self.assertIn("above the current", out)

    def test_a_history_below_the_current_version_is_accepted(self):
        self.assertEqual(self._refusals(f"`pip install velesdb==7.0.0` {MARK}\n", SWEPT), [])


if __name__ == "__main__":
    unittest.main()
