"""One table of stamp shapes, and no history read from the words around a
stamp (review r10 M1, M2, M3; docs round 17 item 18).

Three rounds found the same class of defect: whether a line in a stamp's
shape was history was inferred from the words around it, and each reading
(the sentence, then the line before the version) was wrong somewhere:

* M1: the bumper asked the history test about its own patterns, whose
  group 1 is the text before the version, so `**VelesDB version:** 8.1.0
  or later` was rewritten to the release;
* M2: any qualifier earlier on the line (`Before you start, pin the
  client: ...`, `Since 8.0 the image ...`) hid a stale pin from every tool;
* M3: a memory tag named in prose as history (`the velesdb-memory-v0.14.0
  tag introduced the facet split`, wrapped or not) was refused and then
  rewritten by the memory release.

The rule now: `doc_version_claims.STAMP_SHAPES` is the one table of shapes,
each with a named `version` group (which tool reads which entry:
docs/contributing/RELEASE.md, held by test_claims_made_true). A line in a stamp shape is
current whatever words surround it, except a floor, known only by the
grammar right at its version (`or later`, `+`, `>=`, `at least`), and a
line marked `<!-- veles:history -->` outside code. A memory tag is a stamp
only in code, in a fetch command or a URL; outside code, it is prose.
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

from scripts.tests.version_stamps_fixture import ROOT, SOME_DAY, StampRepo, bump, workspace_manifest

if str(ROOT / "scripts") not in sys.path:
    sys.path.insert(0, str(ROOT / "scripts"))

import doc_version_claims as claims  # noqa: E402  (a sibling module, not a package)

SYNC = bump.load_version_sync()
GUARD = bump.load_guard()
MARK = "<!-- veles:history -->"
CHEATSHEET = "docs/reference/VELESQL_CHEATSHEET.md"
SWEPT = "docs/getting-started.md"
MEMORY_PAGE = "docs/guides/AGENT_MEMORY.md"
PAGE = "# Start\n\nApplies to: velesdb-core 8.2.0\n"
MEMORY_BASE = "# Memory\n\nApplies to: velesdb-memory 0.18.0\n"
SHAPE_FORMATS = ("md_version_label", "doc_toml_header", "doc_guide_version_header", "md_title_version", "ts_sdk_banner")


def real(rel: str) -> str:
    return (ROOT / rel).read_text(encoding="utf-8")


def freshness(files: "dict[str, str]") -> "list[str]":
    """The docs freshness guard's version failures on a tree holding `files`."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        tree = {
            "Cargo.toml": workspace_manifest("8.2.0"),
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


def workspace_release(text: str, rel: str = SWEPT) -> str:
    return bump.release_rewrite(text, ROOT / rel, list(bump.SWEPT_FORMATS), "8.3.0", SOME_DAY)


def memory_release(text: str, rel: str = MEMORY_PAGE) -> str:
    return bump.release_rewrite(text, ROOT / rel, list(bump.MEMORY_SWEPT_FORMATS), "0.19.0", SOME_DAY)


class TableTests(unittest.TestCase):
    def test_every_shape_names_its_version(self):
        for name, shape in claims.STAMP_SHAPES.items():
            with self.subTest(shape=name):
                self.assertIn("version", shape.pattern.groupindex)

    def test_the_bumper_has_no_pattern_of_its_own_for_a_shape(self):
        self.assertFalse(set(claims.STAMP_SHAPES) & set(bump.PATTERN_RULES))
        for fmt in (*SHAPE_FORMATS, "node_readme_stamp", "memory_git_tag"):
            with self.subTest(fmt=fmt):
                self.assertIn(fmt, bump.SHAPE_RULES)

    def test_the_memory_tag_claim_is_the_table_shape(self):
        claim = next(c for c in claims.VERSION_CLAIMS if c.name == "memory-git-tag")
        self.assertIs(claim.pattern, claims.STAMP_SHAPES["memory_git_tag"].pattern)

    def test_no_stamp_decision_reads_the_words_around_a_stamp(self):
        for line in (
            "Historical, kept for reference: **VelesDB version:** 1.4.0\n",
            "Removed in 7.0, see below. **VelesDB version:** 1.4.0\n",
            "Since 8.0 the labels moved: **VelesDB version:** 1.4.0\n",
        ):
            with self.subTest(line=line):
                self.assertEqual([m.group("version") for m in claims.current_stamps("md_version_label", line)], ["1.4.0"])


class FloorTests(unittest.TestCase):
    """M1: a floor is left by the bumper at any version, and read by no reader."""

    FLOORS = (
        ("md_version_label", "> **VelesDB version:** 8.1.0 or later\n"),
        ("md_version_label", "> **VelesDB version:** 8.1.0+\n"),
        ("ts_sdk_banner", "**v8.1.0** or later\n"),
        ("doc_toml_header", "# Version: 8.1.0 or later\n"),
        ("doc_guide_version_header", "*Version 8.1.0 or later -- the legacy layout*\n"),
        ("memory_git_tag", "Requires velesdb-memory-v0.8.0 or later.\n"),
    )

    def test_the_bumper_leaves_a_floor_at_any_version(self):
        for fmt, line in self.FLOORS:
            with self.subTest(line=line):
                self.assertEqual(bump.release_rewrite(line, ROOT / CHEATSHEET, [fmt], "9.9.9", SOME_DAY), line)

    def test_the_sync_reader_reads_the_current_line_only(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "page.md"
            page.write_text("> **VelesDB version:** 8.2.0\n> **VelesDB version:** 8.1.0 or later\n", encoding="utf-8")
            self.assertEqual(SYNC._READERS["md_version_label"](page), "8.2.0")

    def test_the_stamp_guard_accepts_a_floor_added_beside_a_stamp(self):
        base = real(CHEATSHEET)
        head = base.replace("> **VelesDB version:** 8.2.0\n", "> **VelesDB version:** 8.2.0\n> **VelesDB version:** 8.1.0 or later\n", 1)
        self.assertNotEqual(base, head)
        code, out = stamp_guard({CHEATSHEET: base}, {CHEATSHEET: head})
        self.assertEqual(code, 0, out)

    def test_a_memory_floor_in_prose_is_prose_to_every_tool(self):
        line = "A store written by `velesdb-memory-v0.14.0` or later opens without a migration.\n"
        self.assertEqual(freshness({MEMORY_PAGE: MEMORY_BASE + line}), [])
        code, out = stamp_guard({MEMORY_PAGE: MEMORY_BASE}, {MEMORY_PAGE: MEMORY_BASE + line})
        self.assertEqual(code, 0, out)
        self.assertIn(line, memory_release(MEMORY_BASE + line))


class QualifierBeforeAStampTests(unittest.TestCase):
    """M2: a word earlier on the line hides no stale pin from any tool."""

    PINS = (
        "Before you start, pin the client: `pip install velesdb==8.1.0`.\n",
        "Since 8.0 the image bundles the server: `docker pull velesdb/velesdb:8.1.0`.\n",
    )

    def test_the_docs_freshness_guard_flags_each_pin(self):
        failures = freshness({SWEPT: PAGE + "".join(self.PINS)})
        self.assertEqual(len([f for f in failures if "[install-command-core]" in f]), 2, failures)

    def test_the_stamp_guard_refuses_each_pin(self):
        for line in self.PINS:
            with self.subTest(line=line):
                code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
                self.assertEqual(code, 1, out)

    def test_the_bumper_moves_each_pin(self):
        written = workspace_release(PAGE + "".join(self.PINS))
        self.assertIn("velesdb==8.3.0", written)
        self.assertIn("velesdb/velesdb:8.3.0", written)

    def test_the_sync_reader_reads_a_label_after_a_qualifier(self):
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory) / "page.md"
            page.write_text("> **VelesDB version:** 8.2.0\nSince 8.0 the labels moved: **VelesDB version:** 8.1.0\n", encoding="utf-8")
            self.assertEqual(SYNC._READERS["md_version_label"](page), "8.2.0/8.1.0")


class HistoryInProseTests(unittest.TestCase):
    """M3: history named in prose is prose; history inside a stamp shape is marked."""

    TAGS = "The `velesdb-memory-v0.14.0` tag introduced the facet split.\nThe loader bug was fixed in\n`velesdb-memory-v0.12.0`.\n"
    LAST = "`pip install velesdb==7.4.0` was the last release before the 8.x API."

    def test_a_tag_named_in_prose_is_prose_to_every_tool(self):
        self.assertEqual(freshness({MEMORY_PAGE: MEMORY_BASE + self.TAGS}), [])
        code, out = stamp_guard({MEMORY_PAGE: MEMORY_BASE}, {MEMORY_PAGE: MEMORY_BASE + self.TAGS})
        self.assertEqual(code, 0, out)
        self.assertIn(self.TAGS, memory_release(MEMORY_BASE + self.TAGS))

    def test_a_marked_install_command_is_history_to_every_tool(self):
        line = f"{self.LAST} {MARK}\n"
        self.assertEqual(freshness({SWEPT: PAGE + line}), [])
        code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
        self.assertEqual(code, 0, out)
        self.assertIn("1 line marked as history", out)
        self.assertIn(line, workspace_release(PAGE + line))

    def test_the_same_command_unmarked_is_a_stale_pin(self):
        line = self.LAST + "\n"
        self.assertEqual(len(freshness({SWEPT: PAGE + line})), 1)
        self.assertIn("velesdb==8.3.0", workspace_release(PAGE + line))


class MarkerTests(unittest.TestCase):
    def test_a_marker_on_the_current_version_is_refused(self):
        line = f"`pip install velesdb==8.2.0` {MARK}\n"
        code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
        self.assertEqual(code, 1, out)
        self.assertIn("marks the current version 8.2.0 as history", out)

    def test_a_marker_on_a_label_of_the_current_release_is_refused(self):
        """`8.2.0.post1` and `8.2.0+cpu` are the release 8.2.0 under a label:
        no older than the current version, so no history (review r14 nit a)."""
        for label in ("8.2.0.post1", "8.2.0+cpu"):
            line = f"`pip install velesdb=={label}` {MARK}\n"
            code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
            with self.subTest(label=label):
                self.assertEqual(code, 1, out)
                self.assertIn(f"marks {label}, the release of the current version 8.2.0, as history", out)

    def test_a_marker_on_a_pre_release_of_the_current_version_is_history(self):
        """A pre-release sorts below its release (full release ordering), so
        `8.2.0-rc.1`, `8.2.0rc1` and `8.2.0.dev1` came before the current
        8.2.0: a line that names one on purpose is history (review r15 nit)."""
        for line in ("`cargo add velesdb-core@8.2.0-rc.1`", "`pip install velesdb==8.2.0rc1`", "`pip install velesdb==8.2.0.dev1`"):
            code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + f"{line} {MARK}\n"})
            with self.subTest(line=line):
                self.assertEqual(code, 0, out)

    def test_a_marker_on_a_line_without_a_stamp_shape_is_refused(self):
        line = f"This line names no release. {MARK}\n"
        code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
        self.assertEqual(code, 1, out)
        self.assertIn("holds no stamp shape", out)


    def test_a_page_that_names_the_marker_in_code_marks_nothing(self):
        line = f"A history line ends with `{MARK}`.\n"
        code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
        self.assertEqual(code, 0, out)
        self.assertNotIn("marked as history", out)


class MemoryTagShapeTests(unittest.TestCase):
    """A memory tag is a stamp where a reader is told to fetch it, in code
    (review r11 N1, docs round 18 item 27): the scope of the install pins."""

    REPO = "https://github.com/cyberlife-coder/VelesDB"
    COMMANDS = (
        "`git checkout velesdb-memory-v0.17.0`",
        "`git checkout -q velesdb-memory-v0.17.0`",
        "`git checkout tags/velesdb-memory-v0.17.0`",
        "`git -C VelesDB checkout velesdb-memory-v0.17.0`",
        "`git switch -d velesdb-memory-v0.17.0`",
        f"`git clone --branch velesdb-memory-v0.17.0 {REPO}`",
        f"```bash\ngit clone \\\n  --branch velesdb-memory-v0.17.0 {REPO}\n```",
        "`git fetch origin tag velesdb-memory-v0.17.0`",
        "`git worktree add ../memory velesdb-memory-v0.17.0`",
        "`gh release download velesdb-memory-v0.17.0 --pattern '*.mcpb'`",
        f"`cargo install --git {REPO} --tag velesdb-memory-v0.17.0 velesdb-memory`",
        f"`{REPO}/releases/tag/velesdb-memory-v0.17.0`",
        f"`{REPO}/releases/download/velesdb-memory-v0.17.0/bundle.mcpb`",
        f"`{REPO}/archive/refs/tags/velesdb-memory-v0.17.0.tar.gz`",
        f"`{REPO}/tree/velesdb-memory-v0.17.0`",
    )
    PROSE = (
        "The git checkout velesdb-memory-v0.14.0 step is gone.",
        f"See {REPO}/releases/tag/velesdb-memory-v0.14.0 for the notes.",
        "The `velesdb-memory-v0.14.0` tag fixed the loader.",
    )

    def test_each_command_or_url_in_code_is_a_stamp(self):
        for line in self.COMMANDS:
            with self.subTest(line=line):
                self.assertEqual(len(freshness({MEMORY_PAGE: MEMORY_BASE + line + "\n"})), 1)
                self.assertIn("velesdb-memory-v0.19.0", memory_release(MEMORY_BASE + line + "\n"))

    def test_a_tag_outside_code_is_prose_to_every_tool(self):
        for line in self.PROSE:
            with self.subTest(line=line):
                page = MEMORY_BASE + line + "\n"
                self.assertEqual(freshness({MEMORY_PAGE: page}), [])
                self.assertEqual(memory_release(page), page.replace("velesdb-memory 0.18.0", "velesdb-memory 0.19.0"))
                code, out = stamp_guard({MEMORY_PAGE: MEMORY_BASE}, {MEMORY_PAGE: page})
                self.assertEqual(code, 0, out)


class MarkerScopeTests(unittest.TestCase):
    """A marker marks from outside code: inside it, a reader copies it (review r11 N3)."""

    def test_a_marker_inside_code_on_a_stamp_line_is_refused_and_not_honoured(self):
        for line in (
            f"`pip install velesdb==7.4.0 {MARK}`\n",
            f"```bash\npip install velesdb==7.4.0  # {MARK}\n```\n",
        ):
            with self.subTest(line=line):
                code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
                self.assertEqual(code, 1, out)
                self.assertIn("inside code", out)
                self.assertEqual(len(freshness({SWEPT: PAGE + line})), 1)
                self.assertIn("velesdb==8.3.0", workspace_release(PAGE + line))

    def test_a_marker_named_in_code_on_a_line_without_a_stamp_is_a_mention(self):
        for line in (f"Write `x {MARK} y` after the code.\n", f"```html\n{MARK}\n```\n"):
            with self.subTest(line=line):
                code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
                self.assertEqual(code, 0, out)
                self.assertNotIn("marked as history", out)

    def test_the_guard_prints_each_marked_line(self):
        line = f"`pip install velesdb==7.4.0` was the last 7.x release. {MARK}\n"
        code, out = stamp_guard({SWEPT: PAGE}, {SWEPT: PAGE + line})
        self.assertEqual(code, 0, out)
        self.assertIn(f"{SWEPT}:4", out)


if __name__ == "__main__":
    unittest.main()
