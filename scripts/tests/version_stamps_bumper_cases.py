"""Round 9 of the version-stamp guard: a stamp line is the line a bumper writes.

Collected by `test_check_version_stamps.py`, which imports the class (the
guard's self-test in scripts/guards.json): the file name keeps discovery from
running it twice.
"""

from __future__ import annotations

import tempfile
import unittest

from scripts.tests.version_stamps_fixture import ROOT, SOME_DAY, StampRepo, bump


class BumperLineTests(unittest.TestCase):
    """Round 9: an edited stamp line is accepted when it is the line the
    bumpers of its trains write from the page the diff starts from, at the
    versions the tree declares; both trains on a line both write. A stale
    line is fixed by running the bumper, and a line that names a memory
    version as history is no line a bumper writes: its edit is refused."""

    NODE = "`velesdb-node v{0}` (npm `@wiscale/velesdb-memory-node@{1}`) · Last updated: 2026-11-02 · Applies to: velesdb-core {2} · [Report](https://example.test)\n"
    CADENCE = "`velesdb-memory` ({}) versions and releases on its own 0.x cadence.\n"
    ROW = "| **`velesdb-memory`** | MCP server | Independent `0.x` cadence (currently {}). Depends on `velesdb-core`. |\n"
    PASSED = (0, "PASSED: version stamps are single-sourced.\n")
    #: Lines of the tree that name a memory version as history (r4 M1), and
    #: what the round-8 catch-up let them become.
    HISTORY = {
        "docs/BENCHMARKS.md": "velesdb-memory {} as shipped on that date — a different machine.\n",
        "docs/reference/ECOSYSTEM_PARITY.md": (
            "- **Auto `_veles_date` stamp (introduced in velesdb-memory {})**: the package's `velesdb>={}` floor is kept.\n"
        ),
        "docs/guides/MCP_SERVER_SETUP.md": "`https://` reaches a hosted provider (supported since\nvelesdb-memory {}) — same variables.\n",
    }

    def repo(self, files: "dict[str, str]") -> StampRepo:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return StampRepo(directory.name, files)

    def verdict(self, base: "dict[str, str]", change: "dict[str, str]") -> "tuple[int, str]":
        repo = self.repo(base)
        repo.write(change)
        return repo.verdict()

    def refused(self, base: "dict[str, str]", change: "dict[str, str]") -> str:
        code, out = self.verdict(base, change)
        self.assertEqual(code, 1, out)
        return out

    def test_a_memory_release_moves_the_node_footer_both_trains_write(self):
        # r4 H1: the workspace keeps its half of the line, the memory release
        # moves the other; refused at 0b755df95 as a hand-set date.
        page = {"crates/velesdb-node/README.md": "# Node\n\n" + self.NODE.format("0.18.0", "0.18.0", "8.2.0")}
        moved = {
            "crates/velesdb-memory/Cargo.toml": 'version = "0.19.0"\n',
            "crates/velesdb-node/README.md": "# Node\n\n" + self.NODE.format("0.19.0", "0.19.0", "8.2.0"),
        }
        self.assertEqual(self.verdict(page, moved), self.PASSED)

    def test_a_stale_node_footer_is_caught_up_whole_and_never_by_half(self):
        # r4 M2: the bumper writes both memory versions of the footer.
        page = {"crates/velesdb-node/README.md": self.NODE.format("0.17.1", "0.17.1", "8.2.0")}
        whole = {"crates/velesdb-node/README.md": self.NODE.format("0.18.0", "0.18.0", "8.2.0")}
        self.assertEqual(self.verdict(page, whole), self.PASSED)
        for half in (self.NODE.format("0.18.0", "0.17.1", "8.2.0"), self.NODE.format("0.17.1", "0.18.0", "8.2.0")):
            with self.subTest(half=half):
                self.refused(page, {"crates/velesdb-node/README.md": half})

    def test_a_stale_line_the_memory_bumper_writes_is_caught_up_by_writing_it(self):
        for rel, line in (("ROADMAP.md", self.CADENCE), ("ARCHITECTURE.md", self.ROW)):
            with self.subTest(page=rel):
                page = {rel: "# Page\n\n" + line.format("0.17.1")}
                self.assertEqual(self.verdict(page, {rel: "# Page\n\n" + line.format("0.18.0")}), self.PASSED)

    def test_a_value_the_bumper_does_not_write_is_refused(self):
        # r4 L3: the architecture row is held by the stamp guard too.
        for rel, line in (("ROADMAP.md", self.CADENCE), ("ARCHITECTURE.md", self.ROW)):
            for old, new in (("0.17.1", "0.17.9"), ("0.18.0", "0.18.1"), ("0.18.0", "0.17.1")):
                with self.subTest(page=rel, old=old, new=new):
                    out = self.refused({rel: line.format(old)}, {rel: line.format(new)})
                    self.assertIn(f"{new} where the memory train declares 0.18.0", out)

    def test_a_catch_up_that_changes_anything_else_on_the_line_is_refused(self):
        page = {"ROADMAP.md": self.CADENCE.format("0.17.1")}
        for changed in (
            self.CADENCE.format("0.18.0").replace("its own", "its very own"),
            "`velesdb-memory` (0.18.0) versions and releases on its own 0.18.0 cadence.\n",
        ):
            with self.subTest(changed=changed):
                out = self.refused(page, {"ROADMAP.md": changed})
                self.assertIn("ROADMAP.md", out)

    def test_an_edit_of_a_line_that_is_already_current_is_refused(self):
        page = {"ROADMAP.md": self.CADENCE.format("0.18.0")}
        out = self.refused(page, {"ROADMAP.md": self.CADENCE.format("0.18.0").replace("its own", "its very own")})
        self.assertIn("no owning version changes", out)

    def test_a_line_that_names_a_memory_version_as_history_is_not_caught_up(self):
        # r4 M1: no bumper writes these lines, so no edit of them is one.
        for rel, line in self.HISTORY.items():
            old, new = line.format("0.12.0", "3.12.0"), line.format("0.18.0", "0.18.0")
            with self.subTest(page=rel):
                self.assertEqual(bump.release_rewrite(old, ROOT / rel, bump.memory_page_formats((rel,), {rel}), "0.18.0", SOME_DAY), old)
                out = self.refused({rel: "# Page\n\n" + old}, {rel: "# Page\n\n" + new})
                self.assertIn(rel, out)

    def test_a_line_that_names_a_memory_tag_as_history_is_held(self):
        # r6 L2: `velesdb-memory-v0.14.1`, a tag named as history, was not
        # read by name (the name stops before `-v`), so its edit passed.
        rel = "docs/guides/MCP_SERVER_SETUP.md"
        page = {rel: "# Setup\n\nFixed in the `velesdb-memory-v0.14.1` release.\n"}
        for edit in ("0.14.2", "0.19.0"):
            with self.subTest(edit=edit):
                self.refused(page, {"crates/velesdb-memory/Cargo.toml": 'version = "0.19.0"\n', rel: page[rel].replace("0.14.1", edit)})

    def test_a_minimum_is_a_floor_the_release_leaves_alone(self):
        # Round 10: `Requires velesdb-wasm X.Y.Z or later` names the oldest
        # version that works, true at every later release. No bumper writes
        # it, so the stamp guard reads it as prose, and the docs guard does
        # not call it stale.
        rel = "docs/WASM.md"
        floor = "Requires velesdb-wasm 8.1.0 or later.\n"
        formats = bump.page_formats((rel,), {rel})
        self.assertEqual(bump.release_rewrite(floor, ROOT / rel, formats, "8.3.0", SOME_DAY), floor)
        page = {rel: "# Wasm\n\n" + floor}
        for edit in ("Requires velesdb-wasm 8.2.0 or later.\n", "Requires velesdb-wasm 8.1.1 or later.\n"):
            with self.subTest(edit=edit):
                self.assertEqual(self.verdict(page, {rel: "# Wasm\n\n" + edit}), self.PASSED)

    def test_a_stamp_line_moved_is_refused(self):
        # r4 L1: caught up and moved, in one hunk or two.
        prose = "A paragraph.\n"
        for before, after in (
            (prose + self.CADENCE.format("0.17.1"), self.CADENCE.format("0.18.0") + prose),
            (self.CADENCE.format("0.17.1") + prose, prose + self.CADENCE.format("0.18.0")),
            ("a\n" + self.CADENCE.format("0.17.1") + "b\nc\n", "a\nb\nc\n" + self.CADENCE.format("0.18.0")),
            ("a\n" + self.CADENCE.format("0.17.1") + "b\nc\n", "a\nB\n" + self.CADENCE.format("0.18.0") + "c\n"),
        ):
            with self.subTest(after=after):
                out = self.refused({"ROADMAP.md": before}, {"ROADMAP.md": after})
                # r5 L4: the refusal names the move, not a date or a release.
                self.assertIn("a stamp line moved", out)
                self.assertNotIn("no owning version changes", out)
                self.assertNotIn("writes no date", out)

    def test_a_line_a_moved_train_adds_beside_its_line_in_place_is_added(self):
        # r6 M1: a memory release that also adds a second copy of the node
        # footer, the first still in its place, was refused as "a stamp line
        # moved" (passed at a62ddce3c). Nothing left its place: the copy is
        # added, and it is the line the release writes.
        rel, footer = "crates/velesdb-node/README.md", self.NODE.format("0.19.0", "0.19.0", "8.2.0")
        page = {rel: "# Node\n\n" + self.NODE.format("0.18.0", "0.18.0", "8.2.0")}
        for after in ("# Node\n\n" + footer + "\nMore.\n\n" + footer, "# Node\n\n" + footer + "\n" + footer):
            with self.subTest(after=after):
                self.assertEqual(self.verdict(page, {"crates/velesdb-memory/Cargo.toml": 'version = "0.19.0"\n', rel: after}), self.PASSED)

    def test_the_blank_line_before_a_memory_footer_is_prose(self):
        # r6 L1: the footer pattern's leading blanks spanned the line break, so
        # the blank line above the footer was held as a memory stamp and
        # writing a sentence on it was refused.
        rel = "crates/velesdb-memory/README.md"
        footer = "`velesdb-memory v0.18.0` · Last updated: 2026-11-02 · [Report a docs error](https://example.test)\n"
        page = {rel: "# Memory\n\nIntro.\n\n" + footer}
        for after in ("# Memory\n\nIntro.\nMore.\n" + footer, "# Memory\n\nIntro.\n\nMore.\n" + footer):
            with self.subTest(after=after):
                self.assertEqual(self.verdict(page, {rel: after}), self.PASSED)
        # The footer itself stays held.
        self.refused(page, {rel: page[rel].replace("v0.18.0", "v0.17.0")})

    def test_prose_moved_past_a_current_stamp_line_is_not_a_stamp_edit(self):
        # The stamp line's text is the one the bumper writes, before and after;
        # a line diff cannot tell this from the paragraph moving, and nothing
        # it states changes.
        prose = "A paragraph.\n"
        before, after = self.CADENCE.format("0.18.0") + prose, prose + self.CADENCE.format("0.18.0")
        self.assertEqual(self.verdict({"ROADMAP.md": before}, {"ROADMAP.md": after}), self.PASSED)

    def test_a_stale_line_the_diff_does_not_touch_is_not_judged(self):
        # The release would rewrite it; this diff edits another line of the page.
        page = "# Page\n\nA paragraph.\n\n" + self.CADENCE.format("0.17.1")
        self.assertEqual(self.verdict({"ROADMAP.md": page}, {"ROADMAP.md": page.replace("A paragraph.", "A longer paragraph.")}), self.PASSED)
        dated = "# Parity\n\nA paragraph.\n\nLast updated: 2026-11-09 (v8.2.0)\n"
        rel = "docs/reference/ECOSYSTEM_PARITY.md"
        self.assertEqual(self.verdict({rel: dated}, {rel: dated.replace("A paragraph.", "A longer paragraph.")}), self.PASSED)

    def test_a_stamp_current_at_the_base_is_not_moved_when_its_owner_goes_back(self):
        out = self.refused(
            {"docs/WASM.md": "The velesdb-wasm 8.2.0 package loads it.\n"},
            {"Cargo.toml": 'version = "8.1.0"\n', "docs/WASM.md": "The velesdb-wasm 8.1.0 package loads it.\n"},
        )
        self.assertIn("no owning version changes", out)
