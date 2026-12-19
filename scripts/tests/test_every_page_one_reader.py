"""Every page of the registry has one reader, and history one owner (review
r13 M1 and L1; docs round 20 items 36 and 37).

History was still decided by file-name lists: the docs freshness guard
skipped `MIGRATION_v*` pages, `docs/quickstart/timing-results.md`, a dated
benchmark report and `docs/archive`, and the stamp guard skipped every
`MIGRATION_*.md` page, so a future version (9.9.9) shipped there, and on a
new page no list or target named (`examples/newdemo/README.md`), with every
guard green. And the pages outside the sweep that the registry holds (a
script, an html page) were read for one train's target formats only: a
stale `docker pull` in a DX script, a memory pin in the Rust scenario, an
`npm install` or a slash-less CDN URL in the wasm demo passed.

The rule now: the docs freshness guard sweeps the registry, every page of
it, and is the one reader of every swept shape and every pin of both trains
there (prose claims on Markdown pages only). The stamp guard, in both of its
modes, and the sync check refuse what it refuses. History has one owner, the
explicit `<!-- veles:history -->` marker, on a Markdown line; nothing above
the current version of its train is history.
"""

from __future__ import annotations

import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

from scripts.tests.test_span_owner import memory_release, release
from scripts.tests.version_stamps_fixture import ROOT, StampRepo, bump, mod

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_version_claims as claims  # noqa: E402  (a sibling module, not a package)

GUARD = bump.load_guard()
SYNC = bump.load_version_sync()
MARK = "<!-- veles:history -->"
MIGRATION = "docs/guides/MIGRATION_v4.0.0.md"
TIMING = "docs/quickstart/timing-results.md"
NEWDEMO = "examples/newdemo/README.md"
SERVER = "scripts/dx-timing/scenario_server.sh"
RUST = "scripts/dx-timing/scenario_rust.sh"
HTML = "examples/wasm-browser-demo/index.html"


def real(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8")


#: (page, its text with a future version) — the reviewer's M1 probes.
FUTURE = (
    (MIGRATION, real(MIGRATION).replace("Applies to: velesdb-core 4.3.0", "Applies to: velesdb-core 9.9.9")),
    (TIMING, real(TIMING) + "\nRun `pip install velesdb==9.9.9`.\n"),
    (NEWDEMO, "# New demo\n\nRun `pip install velesdb==9.9.9`.\n\nLast updated: 2026-12-18 · Applies to: velesdb-core 9.9.9\n"),
)
#: (page, its text with a stale stamp or pin of a train, the release that moves it, what it writes)
STALE = (
    (SERVER, real(SERVER) + "\ndocker pull velesdb/velesdb:8.1.0\n", release, "velesdb/velesdb:8.3.0"),
    (RUST, real(RUST) + "\ncargo install --quiet velesdb-memory@0.17.0\n", memory_release, "velesdb-memory@0.19.0"),
    (HTML, real(HTML).replace("</body>", "<!-- npm install @wiscale/velesdb-wasm@8.1.0 -->\n</body>"), release, "velesdb-wasm@8.3.0 "),
    (HTML, real(HTML).replace("</body>", "<script src=\"https://unpkg.com/@wiscale/velesdb-wasm@8.1.0\"></script>\n</body>"), release, "velesdb-wasm@8.3.0\""),
)


def tree(directory: str, files: "dict[str, str]") -> Path:
    """A repository holding the two owning manifests and `files`."""
    return StampRepo(directory, files).root


def structural(root: Path) -> "tuple[int, str]":
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        code = mod.main(["--root", str(root)])
    return code, out.getvalue()


def diff_mode(base: "dict[str, str]", head: "dict[str, str]") -> "tuple[int, str]":
    with tempfile.TemporaryDirectory() as directory:
        repo = StampRepo(directory, base)
        repo.write(head)
        return repo.verdict()


class FutureVersionTests(unittest.TestCase):
    """M1: a version above its train's is refused on every page, by every tool."""

    def test_the_docs_freshness_guard_refuses_each(self):
        for rel, text in FUTURE:
            with self.subTest(rel=rel), tempfile.TemporaryDirectory() as directory:
                self.assertTrue([f for f in GUARD.guard_versions(tree(directory, {rel: text}))[0] if "9.9.9" in f])

    def test_the_stamp_guard_refuses_each_in_its_structural_mode(self):
        for rel, text in FUTURE:
            with self.subTest(rel=rel), tempfile.TemporaryDirectory() as directory:
                code, out = structural(tree(directory, {rel: text}))
                self.assertEqual(code, 1, out)
                self.assertIn("9.9.9", out)

    def test_the_stamp_guard_refuses_each_in_its_diff_mode(self):
        for rel, text in FUTURE:
            with self.subTest(rel=rel):
                code, out = diff_mode({}, {rel: text})
                self.assertEqual(code, 1, out)
                self.assertIn("9.9.9", out)

    def test_the_sync_check_refuses_each(self):
        for rel, text in FUTURE:
            with self.subTest(rel=rel), tempfile.TemporaryDirectory() as directory:
                self.assertTrue([f for f in SYNC.registry_violations(tree(directory, {rel: text})) if "9.9.9" in f])

    def test_a_marked_future_line_is_refused_too(self):
        text = f"# Old\n\nLast updated: 2026-01-01 · Applies to: velesdb-core 9.9.9 {MARK}\n"
        with tempfile.TemporaryDirectory() as directory:
            self.assertTrue(GUARD.guard_versions(tree(directory, {MIGRATION: text}))[0])


class HistoryHasOneOwnerTests(unittest.TestCase):
    """M1: no file-name list decides history; the marker does, on the line."""

    def test_the_file_name_lists_are_gone(self):
        for name in ("VERSION_SCAN_EXCLUDED_DIRS", "VERSION_SCAN_EXCLUDED_NAMES", "VERSION_SCAN_EXCLUDED_DIR_NAMES", "VERSION_SCAN_EXCLUDED_FILES"):
            with self.subTest(name=name):
                self.assertFalse(hasattr(GUARD, name))
        self.assertFalse(hasattr(mod, "MIGRATION_DOC_EXCLUDE"))

    def test_an_unmarked_stale_line_on_a_migration_page_is_refused(self):
        text = "# Migrating\n\nLast updated: 2026-08-08 · Applies to: velesdb-core 4.3.0\n"
        with tempfile.TemporaryDirectory() as directory:
            self.assertTrue(GUARD.guard_versions(tree(directory, {MIGRATION: text}))[0])

    def test_the_real_tree_marks_its_history_and_passes(self):
        self.assertEqual(GUARD.guard_versions(ROOT)[0], [])
        for rel in (MIGRATION, TIMING):
            with self.subTest(rel=rel):
                self.assertIn(MARK, real(rel))

    def test_a_marker_on_a_prose_line_is_history_to_every_tool(self):
        text = f"# Migrating to VelesDB 4.0.0 {MARK}\n\nVelesDB 4.0.0 is a hardening release. {MARK}\n"
        with tempfile.TemporaryDirectory() as directory:
            root = tree(directory, {MIGRATION: text})
            self.assertEqual(GUARD.guard_versions(root)[0], [])
            self.assertEqual(structural(root)[0], 0, structural(root)[1])

    def test_marking_an_old_stamp_as_history_is_a_change_the_diff_accepts(self):
        footer = "Last updated: 2026-08-08 · Applies to: velesdb-core 4.3.0"
        for rel, line in ((MIGRATION, footer), (TIMING, "| B | `cargo add velesdb-core@1.13.7 serde_json` |")):
            with self.subTest(rel=rel):
                marked = line[:-2] + f" {MARK} |" if line.endswith("|") else f"{line} {MARK}"
                code, out = diff_mode({rel: f"# Old\n\n{line}\n"}, {rel: f"# Old\n\n{marked}\n"})
                self.assertEqual(code, 0, out)

    def test_marking_a_current_stamp_is_still_refused_in_diff_mode(self):
        line = "Last updated: 2026-08-08 · Applies to: velesdb-core 8.2.0"
        code, out = diff_mode({MIGRATION: f"# Now\n\n{line}\n"}, {MIGRATION: f"# Now\n\n{line} {MARK}\n"})
        self.assertEqual(code, 1, out)

    def test_an_ignored_page_is_not_read(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = StampRepo(directory, {".gitignore": "scratch/\n"})
            repo.write({"scratch/NOTES.md": "Run `pip install velesdb==9.9.9`.\n"})
            self.assertEqual(GUARD.guard_versions(repo.root)[0], [])


class EveryPageEveryTrainTests(unittest.TestCase):
    """L1: every shape and pin of both trains, on every page of the registry."""

    def test_the_docs_freshness_guard_reads_each(self):
        for rel, text, _release, _written in STALE:
            with self.subTest(rel=rel), tempfile.TemporaryDirectory() as directory:
                self.assertTrue(GUARD.guard_versions(tree(directory, {rel: text}))[0])

    def test_the_sync_check_reads_each(self):
        for rel, text, _release, _written in STALE:
            with self.subTest(rel=rel), tempfile.TemporaryDirectory() as directory:
                self.assertTrue(SYNC.registry_violations(tree(directory, {rel: text})))

    def test_the_stamp_guard_refuses_each(self):
        for rel, text, _release, _written in STALE:
            with self.subTest(rel=rel), tempfile.TemporaryDirectory() as directory:
                self.assertEqual(structural(tree(directory, {rel: text}))[0], 1)

    def test_its_release_moves_each(self):
        for rel, text, move, written in STALE:
            with self.subTest(rel=rel):
                self.assertIn(written, move(text, rel))

    def test_a_script_page_reads_no_prose(self):
        text = real(SERVER) + "\n# velesdb-core 7.0.0 changed the default port.\n"
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(GUARD.guard_versions(tree(directory, {SERVER: text}))[0], [])
        self.assertIn("velesdb-core 7.0.0", release(text, SERVER))

    def test_every_shape_of_the_table_is_read_and_moved_on_a_page_no_table_names(self):
        for shape in claims.STAMP_SHAPES.values():
            stale = "8.1.0" if shape.train == claims.WORKSPACE else "0.17.0"
            text = "# Demo\n\n" + shape.example.replace("{V}", stale) + "\n"
            if not claims.current_stamps(shape, text, NEWDEMO):
                continue  # read in code only: the install pins' and the git tag's own tests
            with self.subTest(shape=shape.name), tempfile.TemporaryDirectory() as directory:
                self.assertTrue(GUARD.guard_versions(tree(directory, {NEWDEMO: text}))[0])
                moved = (release if shape.train == claims.WORKSPACE else memory_release)(text, NEWDEMO)
                self.assertNotIn(stale, moved)

    def test_a_shape_that_names_a_page_structure_stays_off_a_manifest(self):
        text = '{\n  "name": "left-pad",\n  "version": "1.3.0"\n}\n'
        rel = "sdks/typescript/package.json"
        with tempfile.TemporaryDirectory() as directory:
            self.assertEqual(GUARD.guard_versions(tree(directory, {rel: text}))[0], [])

    def test_the_sweep_is_the_registry_but_its_manifests(self):
        registry = bump.stamp_pages(ROOT)
        manifests = {rel for rel, kind in registry.items() if kind == claims.MANIFEST}
        self.assertEqual(manifests, {"Cargo.toml", "crates/velesdb-memory/Cargo.toml", "crates/velesdb-node/Cargo.toml"})
        self.assertEqual(bump.swept_pages(ROOT), set(registry) - manifests)


if __name__ == "__main__":
    unittest.main()
