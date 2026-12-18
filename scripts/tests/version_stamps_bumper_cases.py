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

    def staged(self, base: "dict[str, str]", change: "dict[str, str]") -> "tuple[int, str]":
        """The verdict on a change git tracks: a new page is one once added."""
        repo = self.repo(base)
        repo.write(change)
        repo.git("add", "-A")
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
            "crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.19.0"\n',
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
        out = self.refused(page, {"ROADMAP.md": self.CADENCE.format("0.18.0").replace("0.x cadence", "0.x train")})
        self.assertIn("no owning version changes", out)
        # An edit that unmakes the stamp takes it out of the page.
        out = self.refused(page, {"ROADMAP.md": self.CADENCE.format("0.18.0").replace("its own", "its very own")})
        self.assertIn("a stamp removed", out)

    def test_a_line_that_names_a_memory_version_as_history_is_not_caught_up(self):
        # r4 M1: no bumper writes these lines. Round 15 (L4): a version named
        # in prose is prose on both trains, so the page states its history.
        for rel, line in self.HISTORY.items():
            old, new = line.format("0.12.0", "3.12.0"), line.format("0.13.0", "3.12.0")
            with self.subTest(page=rel):
                self.assertEqual(bump.release_rewrite(old, ROOT / rel, bump.memory_page_formats((rel,), {rel}), "0.18.0", SOME_DAY), old)
                self.assertEqual(self.verdict({rel: "# Page\n\n" + old}, {rel: "# Page\n\n" + new}), self.PASSED)

    def test_a_line_that_names_a_memory_tag_as_history_is_prose(self):
        # r6 L2 held a tag named as history by name; round 15 (L4): history
        # is prose on both trains, and no bumper writes it.
        rel = "docs/guides/MCP_SERVER_SETUP.md"
        page = {rel: "# Setup\n\nFixed in the `velesdb-memory-v0.14.1` release.\n"}
        self.assertEqual(bump.release_rewrite(page[rel], ROOT / rel, bump.memory_page_formats((rel,), {rel}), "0.19.0", SOME_DAY), page[rel])
        for edit in ("0.14.2", "0.19.0"):
            with self.subTest(edit=edit):
                self.assertEqual(self.verdict(page, {"crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.19.0"\n', rel: page[rel].replace("0.14.1", edit)}), self.PASSED)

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

    def test_a_stamp_moved_past_prose_is_judged_as_written(self):
        # r4 L1 asked for a move to be refused; round 13 judges stamps by
        # identity: prose is not read, so a stamp caught up and moved past
        # prose, in one hunk or two, is the stamp the bumper writes.
        prose = "A paragraph.\n"
        for before, after in (
            (prose + self.CADENCE.format("0.17.1"), self.CADENCE.format("0.18.0") + prose),
            (self.CADENCE.format("0.17.1") + prose, prose + self.CADENCE.format("0.18.0")),
            ("a\n" + self.CADENCE.format("0.17.1") + "b\nc\n", "a\nb\nc\n" + self.CADENCE.format("0.18.0")),
            ("a\n" + self.CADENCE.format("0.17.1") + "b\nc\n", "a\nB\n" + self.CADENCE.format("0.18.0") + "c\n"),
        ):
            with self.subTest(after=after):
                self.assertEqual(self.verdict({"ROADMAP.md": before}, {"ROADMAP.md": after}), self.PASSED)

    def test_a_stamp_moved_past_another_stamp_is_refused(self):
        # The page holds its stamps in the order of the base.
        rel = "ROADMAP.md"
        core, memory = "Applies to: velesdb-core 8.2.0\n", self.CADENCE.format("0.18.0")
        out = self.refused({rel: "# Roadmap\n\n" + core + memory}, {rel: "# Roadmap\n\n" + memory + core})
        self.assertIn("a stamp moved past another", out)

    def test_a_second_copy_of_a_current_stamp_is_accepted(self):
        # r6 M1: a memory release that also adds a second copy of the node
        # footer. Round 13 refused it; round 14 accepts an added stamp that
        # is the line the bumpers write at the head's versions, and refuses
        # any other.
        rel, footer = "crates/velesdb-node/README.md", self.NODE.format("0.19.0", "0.19.0", "8.2.0")
        page = {rel: "# Node\n\n" + self.NODE.format("0.18.0", "0.18.0", "8.2.0")}
        release = {"crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.19.0"\n'}
        for after in ("# Node\n\n" + footer + "\nMore.\n\n" + footer, "# Node\n\n" + footer + "\n" + footer, "# Node\n\n" + footer.replace("2026-11-02", "2026-11-05") + footer):
            with self.subTest(after=after):
                self.assertEqual(self.verdict(page, {**release, rel: after}), self.PASSED)
        stale = "# Node\n\n" + footer + "\n" + self.NODE.format("0.18.0", "0.18.0", "8.2.0")
        self.assertIn("a stamp added", self.refused(page, {**release, rel: stale}))

    def test_a_new_page_may_carry_the_stamps_the_bumpers_write_at_the_head(self):
        # Round 14: a new page with an `Applies to:` footer at the current
        # version, or naming the current memory version, is the bumpers' own
        # output; a stale or foreign value, or a day not yet come, is not.
        rel, base = "docs/NEW.md", {"docs/GUIDE.md": "# Guide\n"}
        footer = "# New\n\nText.\n\nLast updated: {} · Applies to: velesdb-core {}\n"
        memory = "# New\n\nApplies to: velesdb-memory {}\n"
        for page in (footer.format("2026-11-11", "8.2.0"), memory.format("0.18.0")):
            with self.subTest(page=page):
                self.assertEqual(self.staged(base, {rel: page}), self.PASSED)
        refused = (
            footer.format("2026-11-11", "8.1.0"),
            footer.format("2026-11-11", "8.2.1"),
            footer.format("2099-01-01", "8.2.0"),
            memory.format("0.17.0"),
            memory.format("0.19.0"),
        )
        for page in refused:
            with self.subTest(page=page):
                code, out = self.staged(base, {rel: page})
                self.assertEqual(code, 1, out)
                self.assertIn("docs/NEW.md: edits a version stamp", out)
                self.assertIn("a stamp added", out)

    def test_a_tag_the_page_names_is_held_to_the_memory_train_not_an_earlier_name(self):
        # r7 L-1: a memory tag after a workspace name on the line was held to
        # the workspace ("it carries 0.19.0 where the workspace declares
        # 8.2.0"). The train is the locator's: the tag is the memory train's.
        # A tag is a stamp in a command or a release URL (round 17).
        rel = "docs/GPU.md"
        line = "# GPU\n\n> Applies to: velesdb-core 8.2.0 · fetch the loader with `git checkout velesdb-memory-v{}`.\n"
        release = {"crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.19.0"\n', rel: line.format("0.19.0")}
        self.assertEqual(self.verdict({rel: line.format("0.18.0")}, release), self.PASSED)
        for change in ({rel: line.format("0.17.0")}, {rel: line.format("0.19.0")}):
            with self.subTest(change=change):
                out = self.refused({rel: line.format("0.18.0")}, change)
                self.assertNotIn("where the workspace declares", out)
        workspace = {"Cargo.toml": '[workspace.package]\nversion = "8.3.0"\n', rel: line.format("0.18.0").replace("8.2.0", "8.3.0")}
        self.assertEqual(self.verdict({rel: line.format("0.18.0")}, workspace), self.PASSED)

    def test_a_tag_named_in_prose_after_a_workspace_name_is_prose(self):
        # The r7 L-1 sentence as it was written: the tag names the release
        # that fixed the loader, which is history; no rule reads it, and no
        # wording had to be bent to keep it (round 17, review r10 M3).
        rel = "docs/GPU.md"
        line = "# GPU\n\n> Applies to: velesdb-core 8.2.0 · the velesdb-memory-v{} tag fixed the loader.\n"
        release = {"crates/velesdb-memory/Cargo.toml": '[package]\nversion = "0.19.0"\n'}
        self.assertEqual(self.verdict({rel: line.format("0.17.0")}, release), self.PASSED)
        written = bump.release_rewrite(line.format("0.17.0"), ROOT / rel, bump.memory_page_formats((rel,), {rel}), "0.19.0", SOME_DAY)
        self.assertEqual(written, line.format("0.17.0"))

    def test_prose_written_next_to_a_stamp_in_a_release_is_not_read(self):
        # r7 L-3: a release that also wrote a sentence right above the footer
        # was refused as "a stamp line moved": the two lines were paired by
        # place inside one hunk.
        rel, footer = "docs/GUIDE.md", "Last updated: 2026-11-11 · Applies to: velesdb-core {}\n"
        page = {rel: "# Guide\n\nA paragraph.\n" + footer.format("8.2.0")}
        for after in ("# Guide\n\nA paragraph.\nA new sentence.\n", "# Guide\n\nA reworded paragraph.\n\n"):
            with self.subTest(after=after):
                self.assertEqual(self.verdict(page, {"Cargo.toml": '[workspace.package]\nversion = "8.3.0"\n', rel: after + footer.format("8.3.0")}), self.PASSED)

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

    def test_a_stale_stamp_of_a_changed_page_is_held_to_what_the_bumpers_write(self):
        # Round 13: each stamp of the head is the one the bumpers write at the
        # head's versions, an untouched stale one too; before, a diff that
        # edited another line of the page left it unjudged.
        page = "# Page\n\nA paragraph.\n\n" + self.CADENCE.format("0.17.1")
        out = self.refused({"ROADMAP.md": page}, {"ROADMAP.md": page.replace("A paragraph.", "A longer paragraph.")})
        self.assertIn("0.17.1 where the memory train declares 0.18.0", out)
        dated = "# Parity\n\nA paragraph.\n\nLast updated: 2026-11-09 (v8.2.0)\n"
        rel = "docs/reference/ECOSYSTEM_PARITY.md"
        self.assertEqual(self.verdict({rel: dated}, {rel: dated.replace("A paragraph.", "A longer paragraph.")}), self.PASSED)

    def test_a_stamp_current_at_the_base_is_not_moved_when_its_owner_goes_back(self):
        out = self.refused(
            {"docs/PIN.md": 'velesdb-core = "8.2.0"\n'},
            {"Cargo.toml": '[workspace.package]\nversion = "8.1.0"\n', "docs/PIN.md": 'velesdb-core = "8.1.0"\n'},
        )
        self.assertIn("the workspace goes back from 8.2.0 to 8.1.0", out)
