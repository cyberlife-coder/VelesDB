"""Tests for scripts/check-version-sync.py's velesdb-node README reader.

The README of `crates/velesdb-node/` is listed in that package's `files`, so
npm publishes it: it is the page npmjs.com renders for whichever version is
being released. Its footer was nonetheless outside every gate — the doc
freshness checker sweeps `docs/**` plus the root README, and this path had no
entry in the version-sync targets — and it drifted to announcing
`velesdb-node v0.11.2` / `@wiscale/velesdb-memory-node@0.11.1` in a tree
already bumped to 0.12.0. A published page telling readers to install a
version older than the one they are reading about.

Both halves are pinned RED-first below: the reader must reject the exact
stale footer that shipped, and must reject the two names disagreeing with
each other even when neither is compared to the manifest yet.
"""

from __future__ import annotations

import contextlib
import datetime
import importlib.util
import io
import sys
import tempfile
import types
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent.parent / "check-version-sync.py"
if str(SCRIPT_PATH.parent) not in sys.path:
    sys.path.insert(0, str(SCRIPT_PATH.parent))


def _load_script() -> types.ModuleType:
    spec = importlib.util.spec_from_file_location("check_version_sync", SCRIPT_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {SCRIPT_PATH}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


cvs = _load_script()

FOOTER = (
    "`velesdb-node v{crate}` (npm `@wiscale/velesdb-memory-node@{npm}`) "
    "· Last updated: 2026-07-30 · Applies to: velesdb-core 4.2.0 "
    "· [Report a docs error](https://github.com/cyberlife-coder/VelesDB/issues)\n"
)


def _readme(body: str) -> Path:
    handle = tempfile.NamedTemporaryFile(
        "w", suffix=".md", delete=False, encoding="utf-8"
    )
    handle.write(body)
    handle.close()
    return Path(handle.name)


class NodeReadmeStampTests(unittest.TestCase):
    """`node_readme_stamp` reads BOTH names the footer announces."""

    def test_agreeing_footer_yields_the_single_version(self):
        path = _readme("# velesdb-node\n\n---\n\n" + FOOTER.format(crate="0.12.0", npm="0.12.0"))
        self.addCleanup(path.unlink)

        self.assertEqual(cvs._read_node_readme_stamp(path), "0.12.0")

    def test_the_exact_footer_that_shipped_stale_is_rejected(self):
        # Verbatim the state found on the branch: the crate name one patch
        # ahead of the npm name, both far behind the 0.12.0 manifest. Reading
        # either one alone would have returned a version and let the other rot.
        path = _readme("# velesdb-node\n\n---\n\n" + FOOTER.format(crate="0.11.2", npm="0.11.1"))
        self.addCleanup(path.unlink)

        with self.assertRaises(RuntimeError) as caught:
            cvs._read_node_readme_stamp(path)
        self.assertIn("one artifact, two versions", str(caught.exception))

    def test_a_missing_footer_is_an_error_not_a_silent_skip(self):
        path = _readme("# velesdb-node\n\nNo footer at all.\n")
        self.addCleanup(path.unlink)

        with self.assertRaises(RuntimeError):
            cvs._read_node_readme_stamp(path)


class CurrentOccurrenceTests(unittest.TestCase):
    """r6 L2: the bumpers leave a history line and write the footer; the
    readers took the first occurrence on the page, the history line, and
    refused a README the release had written. One locator,
    `doc_version_claims.current_stamps`, decides which occurrence is the
    current stamp for writers and readers. A history line in a stamp's
    shape is one marked `<!-- veles:history -->`: no word around it is read
    (docs round 17)."""

    HISTORY = (
        "Prebuilt binaries were introduced in `velesdb-node v0.14.0` (npm `@wiscale/velesdb-memory-node@0.14.0`). "
        "<!-- veles:history -->\n\n---\n\n"
    )

    def test_a_node_readme_with_a_history_line_before_its_footer_reads_the_footer(self):
        path = _readme("# velesdb-node\n\n" + self.HISTORY + FOOTER.format(crate="0.19.0", npm="0.19.0"))
        self.addCleanup(path.unlink)
        self.assertEqual(cvs._read_node_readme_stamp(path), "0.19.0")

    def test_a_crate_readme_with_a_history_line_before_its_footer_reads_the_footer(self):
        directory = Path(tempfile.mkdtemp()) / "velesdb-cli"
        directory.mkdir()
        path = directory / "README.md"
        path.write_text("# CLI\n\n`--json` was introduced in `velesdb-cli v4.1.0`. <!-- veles:history -->\n\n`velesdb-cli v4.3.0` · Last updated: 2026-08-08\n", encoding="utf-8")
        self.assertEqual(cvs._read_crate_footer_stamp(path), "4.3.0")

    def test_two_current_footers_that_disagree_are_both_visible(self):
        path = _readme("# velesdb-node\n\n" + FOOTER.format(crate="0.18.0", npm="0.18.0") + FOOTER.format(crate="0.19.0", npm="0.19.0"))
        self.addCleanup(path.unlink)
        self.assertEqual(cvs._read_node_readme_stamp(path), "0.18.0/0.19.0")

    def test_the_bumper_writes_the_occurrences_the_readers_read(self):
        text = "# velesdb-node\n\n" + self.HISTORY + FOOTER.format(crate="0.18.0", npm="0.18.0")
        spec = importlib.util.spec_from_file_location("bump_version_for_sync_tests", SCRIPT_PATH.parent / "bump_version.py")
        bump = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(bump)
        written = bump.release_rewrite(text, Path("crates/velesdb-node/README.md"), ["node_readme_stamp"], "0.19.0", bump.release_day())
        path = _readme(written)
        self.addCleanup(path.unlink)
        self.assertEqual(cvs._read_node_readme_stamp(path), "0.19.0")
        self.assertIn(self.HISTORY, written)


class LastUpdatedMemoryVersionTests(unittest.TestCase):
    """The parity matrix's header names two versions; both must be read.

    `doc_last_updated_version` captures the workspace half and stops, so the
    memory half went unread and sat at 0.11.0 while the body of the very same
    file documented a 0.12.0 change.
    """

    HEADER = "# Matrix\n\nLast updated: 2026-07-30 (v4.2.0; velesdb-memory {mem})\n"

    def test_reads_the_memory_half_not_the_workspace_half(self):
        path = _readme(self.HEADER.format(mem="0.12.0"))
        self.addCleanup(path.unlink)

        self.assertEqual(cvs._read_doc_last_updated_memory_version(path), "0.12.0")

    def test_the_stale_half_is_visible_to_the_reader(self):
        path = _readme(self.HEADER.format(mem="0.11.0"))
        self.addCleanup(path.unlink)

        # The value is returned, not raised: main() is what compares it to the
        # manifest. What matters here is that it is 0.11.0 and not 4.2.0 —
        # reading the workspace half by accident is how this drifted unseen.
        self.assertEqual(cvs._read_doc_last_updated_memory_version(path), "0.11.0")

    def test_a_header_without_the_memory_half_is_an_error(self):
        path = _readme("# Matrix\n\nLast updated: 2026-07-30 (v4.2.0)\n")
        self.addCleanup(path.unlink)

        with self.assertRaises(RuntimeError):
            cvs._read_doc_last_updated_memory_version(path)

    def test_the_writer_moves_the_occurrence_the_reader_reads(self):
        # r6 L4: the bumper moved the first `velesdb-memory X.Y.Z` of the line
        # and the reader read the last, so a line naming two was written at
        # one place and read at the other.
        line = "# Matrix\n\nLast updated: 2026-07-30 (v4.2.0; velesdb-memory 0.18.0, the API of velesdb-memory 0.17.1)\n"
        spec = importlib.util.spec_from_file_location("bump_version_for_sync_l4", SCRIPT_PATH.parent / "bump_version.py")
        bump = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(bump)
        written = bump.release_rewrite(line, Path("docs/reference/ECOSYSTEM_PARITY.md"), ["doc_last_updated_memory_version"], "0.19.0", bump.release_day())
        path = _readme(written)
        self.addCleanup(path.unlink)
        self.assertEqual(cvs._read_doc_last_updated_memory_version(path), "0.19.0")
        self.assertIn("velesdb-memory 0.17.1", written)

    def test_the_locator_stays_on_the_last_updated_line(self):
        # r7 L-2: `\s+` crossed the line break, so a version opening the next
        # line was read as the stamp, and the bumper dated that line.
        text = "# Matrix\n\nLast updated: 2026-07-30 (v4.2.0) · see velesdb-memory\n0.18.0 is the crate, 2026-01-01.\n"
        # The span is a shape of the one table (round 19, N1): read there.
        self.assertEqual(cvs.doc_version_claims.shape_matches("last_updated_memory", text), [])
        spec = importlib.util.spec_from_file_location("bump_version_for_sync_l2", SCRIPT_PATH.parent / "bump_version.py")
        bump = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(bump)
        written = bump.release_rewrite(text, Path("docs/reference/ECOSYSTEM_PARITY.md"), ["doc_last_updated_memory_version"], "0.19.0", bump.release_day())
        self.assertEqual(written, text)
        on_line = "Last updated: 2026-07-30 (v4.2.0; velesdb-memory\t0.18.0)\nNext line 2026-01-01.\n"
        moved = bump.release_rewrite(on_line, Path("docs/reference/ECOSYSTEM_PARITY.md"), ["doc_last_updated_memory_version"], "0.19.0", datetime.date(2026, 12, 17))
        self.assertEqual(moved, "Last updated: 2026-12-17 (v4.2.0; velesdb-memory\t0.19.0)\nNext line 2026-01-01.\n")

    def test_the_parity_matrix_is_actually_policed(self):
        self.assertIn(
            ("docs/reference/ECOSYSTEM_PARITY.md", "doc_last_updated_memory_version"),
            cvs.MEMORY_TARGETS,
        )


class MemoryCadenceTests(unittest.TestCase):
    """R3-L6: the component table of ARCHITECTURE.md says which version of
    `velesdb-memory` is current, and nothing read it: it said 0.17.1 in a
    tree whose memory crate declares 0.18.0."""

    ROW = (
        "| **`velesdb-memory`** | Local-first MCP agent-memory server. | MCP server | "
        "Independent `0.x` cadence (currently {version}). Depends on `velesdb-core` via the workspace version. |\n"
    )

    def test_reads_the_current_version_of_the_row(self):
        path = _readme("# Architecture\n\n" + self.ROW.format(version="0.18.0"))
        self.addCleanup(path.unlink)
        self.assertEqual(cvs._read_memory_cadence(path), "0.18.0")

    def test_a_page_without_the_row_is_an_error_not_a_silent_skip(self):
        path = _readme("# Architecture\n\nNo memory row.\n")
        self.addCleanup(path.unlink)
        with self.assertRaises(RuntimeError):
            cvs._read_memory_cadence(path)

    def test_the_row_is_a_memory_target(self):
        self.assertIn(("ARCHITECTURE.md", "memory_cadence"), cvs.MEMORY_TARGETS)
        self.assertIn("memory_cadence", cvs._READERS)

    def test_the_row_of_this_tree_is_the_version_the_memory_crate_declares(self):
        root = SCRIPT_PATH.parent.parent
        self.assertEqual(cvs._read_memory_cadence(root / "ARCHITECTURE.md"), cvs._read_memory_crate_version(root))


class RoadmapMemoryLineTests(unittest.TestCase):
    """The memory section of ROADMAP.md opens on the version of
    `velesdb-memory` it plans from, and nothing read it: it said 0.17.1 in a
    tree whose memory crate declares 0.18.0, left behind by the release."""

    LINE = "`velesdb-memory` ({version}) versions and releases on its own 0.x cadence, decoupled from the workspace majors.\n"

    def test_reads_the_version_of_the_line(self):
        path = _readme("## velesdb-memory line\n\n" + self.LINE.format(version="0.18.0"))
        self.addCleanup(path.unlink)
        self.assertEqual(cvs._read_roadmap_memory_line(path), "0.18.0")

    def test_a_page_without_the_line_is_an_error_not_a_silent_skip(self):
        path = _readme("## velesdb-memory line\n\nversions on its own cadence.\n")
        self.addCleanup(path.unlink)
        with self.assertRaises(RuntimeError):
            cvs._read_roadmap_memory_line(path)

    def test_the_line_is_a_memory_target(self):
        self.assertIn(("ROADMAP.md", "roadmap_memory_line"), cvs.MEMORY_TARGETS)
        self.assertIs(cvs._READERS["roadmap_memory_line"], cvs._read_roadmap_memory_line)

    def test_the_line_of_this_tree_is_the_version_the_memory_crate_declares(self):
        root = SCRIPT_PATH.parent.parent
        self.assertEqual(cvs._read_roadmap_memory_line(root / "ROADMAP.md"), cvs._read_memory_crate_version(root))


class ReleaseChannelMemoryCadenceTests(unittest.TestCase):
    """The channel table of the release guide names the `velesdb-memory`
    version its crates.io row publishes. It was written at 0.1.0 and still
    said 0.1.0 in a tree whose memory crate declares 0.18.0."""

    ROW = "| **crates.io (independent `velesdb-memory-v*` tag)** | velesdb-memory ({version} cadence, via `release-memory.yml`) |\n"

    def test_reads_the_version_of_the_row(self):
        path = _readme("| Channel | Artifacts |\n|---|---|\n" + self.ROW.format(version="0.18.0"))
        self.addCleanup(path.unlink)
        self.assertEqual(cvs._read_release_memory_cadence(path), "0.18.0")

    def test_the_version_is_read_in_the_row_and_not_on_the_line_after_it(self):
        path = _readme(self.ROW.format(version="0.18.0").replace(" |\n", " |\nvelesdb-memory (0.1.0 cadence, via x)\n"))
        self.addCleanup(path.unlink)
        self.assertEqual(cvs._read_release_memory_cadence(path), "0.18.0")
        path.write_text("| a | b |\nvelesdb-memory (0.1.0 cadence, via x)\n", encoding="utf-8")
        with self.assertRaises(RuntimeError):
            cvs._read_release_memory_cadence(path)

    def test_a_page_without_the_row_is_an_error_not_a_silent_skip(self):
        path = _readme("| Channel | Artifacts |\n|---|---|\n| **crates.io** | velesdb-core |\n")
        self.addCleanup(path.unlink)
        with self.assertRaises(RuntimeError):
            cvs._read_release_memory_cadence(path)

    def test_the_row_is_a_memory_target(self):
        self.assertIn(("docs/contributing/RELEASE.md", "release_memory_cadence"), cvs.MEMORY_TARGETS)
        self.assertIs(cvs._READERS["release_memory_cadence"], cvs._read_release_memory_cadence)

    def test_the_row_of_this_tree_is_the_version_the_memory_crate_declares(self):
        root = SCRIPT_PATH.parent.parent
        self.assertEqual(
            cvs._read_release_memory_cadence(root / "docs/contributing/RELEASE.md"), cvs._read_memory_crate_version(root)
        )


class NodeReadmeIsActuallyPolicedTests(unittest.TestCase):
    """A reader nothing invokes protects nothing.

    These assert the WIRING, not the parsing: the README must appear in both
    target lists, so deleting an entry — the cheapest way to make a red gate
    green — turns this suite red instead.
    """

    README = "crates/velesdb-node/README.md"

    def test_the_node_readme_is_a_memory_version_target(self):
        self.assertIn(
            (self.README, "node_readme_stamp"),
            cvs.MEMORY_TARGETS,
            "the npm-published README must track the velesdb-memory version",
        )

    def test_the_node_readme_core_stamp_is_a_workspace_target(self):
        self.assertIn(
            (self.README, "applies_to_stamp"),
            cvs.TARGETS,
            "its `Applies to: velesdb-core X.Y.Z` stamp must track the workspace",
        )

    def test_the_reader_is_registered(self):
        self.assertIs(cvs._READERS["node_readme_stamp"], cvs._read_node_readme_stamp)


class CrateFooterStampTests(unittest.TestCase):
    """The `` `<crate> vX.Y.Z` `` footer every crate README ships.

    The 2026-08 audit found eight of these announcing 4.0/4.1/0.11-era
    versions in a 4.3.0/0.12.0 tree — hand-maintained, published by the
    registries, policed by nothing. The reader keys the crate name on the
    README's parent directory, so both failure modes below are pinned:
    a stale version AND a footer copy-pasted from another crate.
    """

    def _crate_readme(self, crate: str, body: str) -> Path:
        directory = Path(tempfile.mkdtemp()) / crate
        directory.mkdir()
        path = directory / "README.md"
        path.write_text(body, encoding="utf-8")
        return path

    def test_reads_the_version_of_the_named_crate(self):
        path = self._crate_readme(
            "velesdb-cli",
            "# CLI\n\n---\n\n`velesdb-cli v4.3.0` · Last updated: 2026-08-08\n",
        )
        self.assertEqual(cvs._read_crate_footer_stamp(path), "4.3.0")

    def test_a_footer_naming_another_crate_is_an_error(self):
        # Copy-pasted footer: the file lives in velesdb-server/ but announces
        # the CLI. Matching on the directory name makes this loud instead of
        # silently reading whichever version the wrong crate carries.
        path = self._crate_readme(
            "velesdb-server",
            "# Server\n\n---\n\n`velesdb-cli v4.3.0` · Last updated: 2026-08-08\n",
        )
        with self.assertRaises(RuntimeError):
            cvs._read_crate_footer_stamp(path)

    def test_a_missing_footer_is_an_error_not_a_silent_skip(self):
        path = self._crate_readme("velesdb-cli", "# CLI\n\nNo footer.\n")
        with self.assertRaises(RuntimeError):
            cvs._read_crate_footer_stamp(path)


class CrateFootersAreActuallyPolicedTests(unittest.TestCase):
    """Wiring assertions, same rationale as the node-README class above."""

    WORKSPACE_READMES = (
        "crates/velesdb-cli/README.md",
        "crates/velesdb-migrate/README.md",
        "crates/velesdb-mobile/README.md",
        "crates/velesdb-python/README.md",
        "crates/velesdb-server/README.md",
        "crates/velesdb-wasm/README.md",
        "crates/tauri-plugin-velesdb/README.md",
    )

    def test_every_workspace_crate_readme_footer_is_a_target(self):
        for readme in self.WORKSPACE_READMES:
            self.assertIn(
                (readme, "crate_footer_stamp"),
                cvs.TARGETS,
                f"{readme}'s footer must track the workspace version",
            )

    def test_the_core_readme_stamp_is_a_target(self):
        # velesdb-core's footer carries no crate-version half; its
        # `Applies to:` stamp is the pinned form instead.
        self.assertIn(("crates/velesdb-core/README.md", "applies_to_stamp"), cvs.TARGETS)

    def test_the_memory_readme_footer_is_a_memory_target(self):
        self.assertIn(
            ("crates/velesdb-memory/README.md", "crate_footer_stamp"),
            cvs.MEMORY_TARGETS,
            "the memory crate versions independently; its footer tracks 0.x",
        )

    def test_the_reader_is_registered(self):
        self.assertIs(cvs._READERS["crate_footer_stamp"], cvs._read_crate_footer_stamp)


if __name__ == "__main__":
    unittest.main()


class CargoLockCoreVersionTests(unittest.TestCase):
    def _read(self, text: str) -> str:
        with tempfile.TemporaryDirectory() as tmp:
            lock = Path(tmp) / "Cargo.lock"
            lock.write_text(text, encoding="utf-8")
            return cvs._READERS["cargo_lock_core"](lock)

    def test_reads_the_version_of_the_core_package(self) -> None:
        text = (
            '[[package]]\nname = "serde"\nversion = "1.0.200"\n\n'
            '[[package]]\nname = "velesdb-core"\nversion = "7.1.0"\n'
        )
        self.assertEqual(self._read(text), "7.1.0")

    def test_a_lockfile_without_the_core_is_an_error_not_a_silent_skip(self) -> None:
        with self.assertRaises(RuntimeError):
            self._read('[[package]]\nname = "serde"\nversion = "1.0.200"\n')


class CargoLockMemoryAndNodeVersionTests(unittest.TestCase):
    """The workspace lockfile's independently-versioned crates are policed.

    release-memory.yml `cargo package --locked` refused the 0.17.1 tag
    because the manifest said 0.17.1 while the lockfile still said 0.17.0
    (#2649). These assert both the parsing and the wiring — the cheapest way
    to mute the gate would be deleting a registry entry.
    """

    TEXT = (
        '[[package]]\nname = "velesdb-core"\nversion = "8.1.0"\n\n'
        '[[package]]\nname = "velesdb-memory"\nversion = "0.17.1"\n\n'
        '[[package]]\nname = "velesdb-node"\nversion = "0.17.1"\n'
    )

    def _read(self, fmt: str, text: str = TEXT) -> str:
        with tempfile.TemporaryDirectory() as tmp:
            lock = Path(tmp) / "Cargo.lock"
            lock.write_text(text, encoding="utf-8")
            return cvs._READERS[fmt](lock)

    def test_reads_the_memory_package_version(self) -> None:
        self.assertEqual(self._read("cargo_lock_memory"), "0.17.1")

    def test_reads_the_node_package_version(self) -> None:
        self.assertEqual(self._read("cargo_lock_node"), "0.17.1")

    def test_a_lockfile_without_the_package_is_an_error(self) -> None:
        with self.assertRaises(RuntimeError):
            self._read("cargo_lock_memory", '[[package]]\nname = "serde"\nversion = "1.0.200"\n')

    def test_the_root_lockfile_is_a_workspace_target(self) -> None:
        self.assertIn(("Cargo.lock", "cargo_lock_core"), cvs.TARGETS)

    def test_the_root_lockfile_is_a_memory_target(self) -> None:
        self.assertIn(("Cargo.lock", "cargo_lock_memory"), cvs.MEMORY_TARGETS)

    def test_the_root_lockfile_is_a_node_target(self) -> None:
        self.assertIn(("Cargo.lock", "cargo_lock_node"), cvs.MEMORY_TARGETS)


class SupportedVersionsTableTests(unittest.TestCase):
    """The first row of SECURITY.md's table is the workspace minor.

    The table says which release lines get fixes. Nothing read it: the tree
    released as 8.2.0 still opened on `8.1.x`, so the page told the reader of
    the current release that it was not the supported one.
    """

    TABLE = (
        "# Security Policy\n\n## Supported Versions\n\n"
        "| Version | Supported |\n|---------|-----------|\n"
        "| {first}   | Yes       |\n| 8.0.x   | Security fixes only |\n| < 8.0   | No        |\n"
    )

    def _tree(self, tmp: str, workspace: str, first: "str | None") -> Path:
        root = Path(tmp)
        (root / "Cargo.toml").write_text(
            f'[workspace.package]\nversion = "{workspace}"\n\n[workspace.dependencies]\n'
            f'velesdb-core = {{ path = "crates/velesdb-core", version = "{workspace}" }}\n',
            encoding="utf-8",
        )
        memory = root / "crates" / "velesdb-memory"
        memory.mkdir(parents=True)
        (memory / "Cargo.toml").write_text('[package]\nversion = "0.18.0"\n', encoding="utf-8")
        if first is not None:
            (root / "SECURITY.md").write_text(self.TABLE.format(first=first), encoding="utf-8")
        return root

    def _run(self, workspace: str, first: "str | None") -> "tuple[int, str]":
        out = io.StringIO()
        with tempfile.TemporaryDirectory() as tmp:
            root = self._tree(tmp, workspace, first)
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
                code = cvs.main(["--root", str(root)])
        return code, out.getvalue()

    def test_reads_the_first_minor_row_and_not_the_range_row(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = self._tree(tmp, "8.2.0", "8.2.x")
            self.assertEqual(cvs._read_supported_minor(root / "SECURITY.md"), "8.2")

    def test_the_table_of_the_current_minor_is_accepted(self) -> None:
        code, out = self._run("8.2.3", "8.2.x")
        self.assertEqual(code, 0, out)
        self.assertIn("SECURITY.md [supported_minor]: 8.2", out)

    def test_a_table_one_minor_behind_is_refused_and_says_both(self) -> None:
        code, out = self._run("8.3.0", "8.2.x")
        self.assertEqual(code, 1, out)
        self.assertIn("SECURITY.md [supported_minor]: expected 8.3, found 8.2", out)

    def test_a_table_ahead_of_the_workspace_is_refused_too(self) -> None:
        code, out = self._run("8.2.0", "8.3.x")
        self.assertEqual(code, 1, out)

    def test_a_major_is_compared_with_its_minor(self) -> None:
        code, out = self._run("9.0.0", "8.0.x")
        self.assertEqual(code, 1, out)
        self.assertIn("expected 9.0, found 8.0", out)

    def test_a_page_without_a_minor_row_cannot_be_read(self) -> None:
        out = io.StringIO()
        with tempfile.TemporaryDirectory() as tmp:
            root = self._tree(tmp, "8.2.0", None)
            (root / "SECURITY.md").write_text("| latest | Yes |\n| < 8.0 | No |\n", encoding="utf-8")
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
                code = cvs.main(["--root", str(root)])
        # One refusal named by the page, exit 1, never a traceback: the
        # boundary of every version tool (docs round 20 item 38).
        self.assertEqual(code, 1, out.getvalue())
        self.assertIn("check-version-sync: cannot read", out.getvalue())
        self.assertIn("No `X.Y.x` row in the supported-versions table", out.getvalue())

    def test_the_row_read_is_the_first_one(self) -> None:
        code, out = self._run("8.0.0", "7.9.x")
        self.assertEqual(code, 1, out)
        self.assertIn("expected 8.0, found 7.9", out)

    def test_a_tree_without_the_page_is_skipped_like_any_missing_target(self) -> None:
        code, out = self._run("8.2.0", None)
        self.assertEqual(code, 0, out)
        self.assertIn("SKIP  SECURITY.md", out)

    def test_the_table_of_this_tree_is_read(self) -> None:
        root = SCRIPT_PATH.parent.parent
        minor = ".".join(cvs._read_cargo_version(root).split(".")[:2])
        self.assertEqual(cvs._read_supported_minor(root / "SECURITY.md"), minor)
