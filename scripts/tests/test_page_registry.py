"""One registry of the pages that carry stamps, and the history marker is
Markdown only (review r12 M1; docs round 19 item 30).

The stamp guard read the history marker on tracked Markdown pages only,
while the sync check and the bumpers honoured it on every page they read:
a stale CDN fallback in examples/wasm-browser-demo/index.html, or a
`cargo add` in scripts/dx-timing/scenario_rust.sh, marked
`<!-- veles:history -->` at 9.9.9, passed the stamp guard, the sync check
and the docs freshness guard, and survived the 8.3.0 release.

The rule now: `bump_version.stamp_pages` is the one list of the pages that
carry stamps (every tracked Markdown page but a CHANGELOG, and every page of
a `*TARGETS` table), each with its kind (`doc_version_claims.page_kind`:
markdown, html or script). The marker is a Markdown concept: on an html or
a script page every stamp and pin is current, the sync check reads it, the
bumpers write it, and a marker there is refused by name.
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from scripts.tests.test_span_owner import release, stamp_guard, sync_read
from scripts.tests.version_stamps_fixture import ROOT, StampRepo, bump, mod

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_version_claims as claims  # noqa: E402  (a sibling module, not a package)

SYNC = bump.load_version_sync()
MARK = "<!-- veles:history -->"
HTML = "examples/wasm-browser-demo/index.html"
SCRIPT = "scripts/dx-timing/scenario_rust.sh"


def real(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8")


def html_probe(version: str) -> str:
    """The reviewer's probe: the CDN fallback set to `version`, marked as history."""
    text = real(HTML)
    line = next(line for line in text.split("\n") if "WASM_CDN_FALLBACK =" in line)
    return text.replace(line, line.replace("8.2.0", version) + f" // {MARK}")


def script_probe(version: str) -> str:
    """The reviewer's probe: the `cargo add` pin set to `version`, marked as history."""
    return real(SCRIPT).replace("cargo add --quiet velesdb-core@8.2.0", f"cargo add --quiet velesdb-core@{version}  # {MARK}")


PROBES = ((HTML, "wasm_cdn_url", html_probe), (SCRIPT, "cargo_pin", script_probe))


class PageKindTests(unittest.TestCase):
    def test_each_page_has_its_kind(self):
        for rel, kind in (
            ("docs/getting-started.md", claims.MARKDOWN),
            (HTML, claims.HTML),
            (SCRIPT, claims.SCRIPT),
            ("Dockerfile", claims.SCRIPT),
            ("integrations/langchain/src/langchain_velesdb/__init__.py", claims.SCRIPT),
            ("", claims.MARKDOWN),
        ):
            with self.subTest(rel=rel):
                self.assertEqual(claims.page_kind(rel), kind)


class RegistryTests(unittest.TestCase):
    """`stamp_pages` lists every page a tool reads a stamp on, once, with its kind."""

    @classmethod
    def setUpClass(cls):
        cls.PAGES = bump.stamp_pages(ROOT)

    def test_every_target_page_is_in_it(self):
        tables = [*bump.TARGETS, *bump.memory_targets(), *SYNC.TARGETS, *SYNC.MINOR_TARGETS, *SYNC.MEMORY_TARGETS]
        for rel, _fmt in tables:
            if (ROOT / rel).is_file():
                with self.subTest(rel=rel):
                    kind = claims.MANIFEST if rel in bump.manifest_pages() else claims.page_kind(rel)
                    self.assertEqual(self.PAGES.get(rel), kind)

    def test_a_manifest_a_toml_reader_owns_is_read_by_no_claim(self):
        self.assertEqual(claims.page_claims(claims.MANIFEST), [])
        self.assertEqual(self.PAGES.get("Cargo.toml"), claims.MANIFEST)

    def test_every_tracked_markdown_page_but_a_changelog_is_in_it(self):
        tracked = subprocess.run(["git", "-C", str(ROOT), "ls-files", "*.md"], capture_output=True, text=True, check=True).stdout.split()
        for rel in tracked:
            if not rel.endswith("CHANGELOG.md") and (ROOT / rel).is_file():
                self.assertIn(rel, self.PAGES)
        self.assertNotIn("CHANGELOG.md", self.PAGES)

    def test_every_page_the_docs_freshness_guard_sweeps_is_in_it(self):
        self.assertLessEqual(bump.swept_pages(ROOT), set(self.PAGES))


class MarkerOnANonMarkdownPageTests(unittest.TestCase):
    """r12 M1: the reviewer's probes, above and below the current version."""

    VERSIONS = ("9.9.9", "7.4.0")

    def test_the_sync_check_reads_the_marked_stamp(self):
        for rel, fmt, probe in PROBES:
            for version in self.VERSIONS:
                with self.subTest(rel=rel, version=version):
                    self.assertIn(version, sync_read(fmt, probe(version), rel))

    def test_the_release_moves_the_marked_stamp(self):
        for rel, _fmt, probe in PROBES:
            for version in self.VERSIONS:
                with self.subTest(rel=rel, version=version):
                    self.assertNotIn(f"@{version}", release(probe(version), rel))

    def test_the_stamp_guard_refuses_the_marker_by_name(self):
        for rel, _fmt, probe in PROBES:
            for version in self.VERSIONS:
                with self.subTest(rel=rel, version=version):
                    code, out = stamp_guard({rel: real(rel)}, {rel: probe(version)})
                    self.assertEqual(code, 1, out)
                    self.assertIn("is a Markdown marker", out)
                    self.assertIn("differs from the tree's version", out)

    def test_the_structural_mode_refuses_the_marker_too(self):
        for rel, _fmt, probe in PROBES:
            with self.subTest(rel=rel), tempfile.TemporaryDirectory() as directory:
                repo = StampRepo(directory, {rel: probe("7.4.0")})
                self.assertEqual(mod.main(["--root", str(repo.root)]), 1)
                self.assertIn(f"{rel}:", "\n".join(mod.history_marker_violations(Path(directory))[1]))

    def test_a_floor_word_on_a_script_page_is_no_floor(self):
        text = real(SCRIPT).replace("velesdb-core@8.2.0", "velesdb-core@8.1.0  # 8.1.0 or later")
        self.assertIn("velesdb-core@8.3.0", release(text, SCRIPT))
        self.assertIn("8.1.0", sync_read("cargo_pin", text, SCRIPT))


class MarkdownKeepsItsMarkerTests(unittest.TestCase):
    """A Markdown page still marks history: the rule is per kind, not dropped."""

    def test_a_marked_footer_on_a_markdown_page_is_history(self):
        rel = "crates/velesdb-cli/README.md"
        line = f"\n`velesdb-cli v7.4.0` was the CLI of the 7.x API. {MARK}\n"
        code, out = stamp_guard({rel: real(rel)}, {rel: real(rel) + line})
        self.assertEqual(code, 0, out)
        self.assertTrue(release(real(rel) + line, rel).endswith(line))


if __name__ == "__main__":
    unittest.main()
