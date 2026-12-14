"""Tests for scripts/check-version-stamps.py (#2751 family B)."""

from __future__ import annotations

import contextlib
import datetime
import importlib.util
import io
import re
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent.parent / "check-version-stamps.py"


def _load_script() -> types.ModuleType:
    spec = importlib.util.spec_from_file_location("check_version_stamps", SCRIPT_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {SCRIPT_PATH}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


mod = _load_script()


class FooterTests(unittest.TestCase):
    def test_footer_matching_workspace_passes(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "Cargo.toml").write_text('version = "8.2.0"\n', encoding="utf-8")
            (root / "docs").mkdir()
            (root / "docs" / "GUIDE.md").write_text(
                "Last updated: 2026-11-11 - Applies to: velesdb-core 8.2.0\n", encoding="utf-8"
            )
            self.assertEqual(mod.footer_violations(root, mod.workspace_version(root)), [])
            self.assertEqual(mod.main(["--root", d]), 0)

    def test_stale_footer_refused(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "Cargo.toml").write_text('version = "8.2.0"\n', encoding="utf-8")
            (root / "docs").mkdir()
            (root / "docs" / "GUIDE.md").write_text(
                "Applies to: velesdb-core 8.1.0\n", encoding="utf-8"
            )
            violations = mod.footer_violations(root, mod.workspace_version(root))
            self.assertTrue(any("8.1.0" in v for v in violations), violations)
            self.assertEqual(mod.main(["--root", d]), 1)

    def test_changelog_excluded_from_footer_scan(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "Cargo.toml").write_text('version = "8.2.0"\n', encoding="utf-8")
            (root / "CHANGELOG.md").write_text(
                "## [8.1.0] - 2026-11-06\n\nApplies to: velesdb-core 8.1.0\n", encoding="utf-8"
            )
            self.assertEqual(mod.footer_violations(root, "8.2.0"), [])


class HardcodedAssertTests(unittest.TestCase):
    def test_hardcoded_version_in_test_assertion_refused(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "Cargo.toml").write_text('version = "8.2.0"\n', encoding="utf-8")
            tests = root / "crates" / "velesdb-cli" / "tests"
            tests.mkdir(parents=True)
            (tests / "serve_tests.rs").write_text(
                'assert!(get(port, "/v1/health").is_some_and(|b| b.contains("8.1.0")));\n',
                encoding="utf-8",
            )
            violations = mod.hardcoded_assert_violations(root)
            self.assertEqual(len(violations), 1, violations)
            self.assertIn("CARGO_PKG_VERSION", violations[0])
            self.assertEqual(mod.main(["--root", d]), 1)

    def test_allowlisted_historical_fixture_passes(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "Cargo.toml").write_text('version = "8.2.0"\n', encoding="utf-8")
            tests = root / "crates" / "velesdb-core" / "src"
            tests.mkdir(parents=True)
            (tests / "config_tests.rs").write_text(
                'warns.iter().filter(|w| w.contains("7.0.0")).collect()\n', encoding="utf-8"
            )
            # fixture not allowlisted -> refused
            self.assertEqual(len(mod.hardcoded_assert_violations(root)), 1)
            scripts = root / "scripts"
            scripts.mkdir()
            (scripts / "version-stamp-assert-allowlist.txt").write_text(
                "crates/velesdb-core/src/config_tests.rs 7.0.0\n", encoding="utf-8"
            )
            self.assertEqual(mod.hardcoded_assert_violations(root), [])

    def test_env_pkg_version_assertion_passes(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "Cargo.toml").write_text('version = "8.2.0"\n', encoding="utf-8")
            tests = root / "crates" / "velesdb-cli" / "tests"
            tests.mkdir(parents=True)
            (tests / "serve_tests.rs").write_text(
                'assert!(get(port, "/v1/health").is_some_and(|b| b.contains(env!("CARGO_PKG_VERSION"))));\n',
                encoding="utf-8",
            )
            self.assertEqual(mod.hardcoded_assert_violations(root), [])



class StampPatternTests(unittest.TestCase):
    """What the memory train calls a stamp: no script writes it, so the guard reads it by name."""

    def test_a_memory_name_beside_a_version_is_a_stamp(self):
        for line in ("velesdb-memory 0.18.0.", "currently velesdb-node 0.18.0", "npm `@wiscale/velesdb-memory-node@0.18.0`",
                     "`velesdb-memory v0.18.0` · Last updated: 2026-11-02 · [Report a docs error](https://example.test)"):
            self.assertIsNotNone(mod.MEMORY_STAMP_RE.search(line), line)

    def test_an_ipv4_address_is_not_a_version(self):
        # README.md names `velesdb-memory` and https://127.0.0.1:18090 on one line;
        # the dotted quad held `127.0.0` and `0.0.1` as two fake versions.
        line = "A missing `velesdb-memory` is installed, then `https://127.0.0.1:18090/health` answers."
        self.assertIsNone(mod.MEMORY_STAMP_RE.search(line))

    def test_a_release_named_by_its_tag_is_not_a_memory_stamp(self):
        for line in ("`velesdb-node v0.18.0` is the first release with the batch API.", "velesdb-memory-v0.18.0 is the tag"):
            self.assertIsNone(mod.MEMORY_STAMP_RE.search(line), line)

    def test_every_crate_of_the_workspace_is_a_name_a_stamp_may_carry(self):
        # A crate that takes the workspace version belongs to the workspace
        # train, one that declares its own to the memory train.
        root = SCRIPT_PATH.parent.parent
        for manifest in sorted(root.glob("crates/*/Cargo.toml")):
            package = manifest.read_text(encoding="utf-8").split("[package]", 1)[1].split("\n[", 1)[0]
            inherited = re.search(r"(?m)^version(\.workspace\s*=\s*true|\s*=\s*\{\s*workspace\s*=\s*true)", package)
            owner = mod.WORKSPACE if inherited else mod.MEMORY
            self.assertEqual(mod.PACKAGES.get(manifest.parent.name), owner, manifest.parent.name)


ROOT = SCRIPT_PATH.parent.parent


def _load_bump() -> types.ModuleType:
    spec = importlib.util.spec_from_file_location("bump_version_for_stamp_tests", SCRIPT_PATH.with_name("bump_version.py"))
    if spec is None or spec.loader is None:
        raise RuntimeError("cannot load bump_version.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


bump = _load_bump()
SOME_DAY = datetime.date(2000, 1, 1)
#: Two releases no line carries both of, as the oracle of "a line the release writes".
PROBES = (("0.0.0", datetime.date(1970, 1, 1)), ("1.1.1", datetime.date(2000, 2, 2)))
#: One line each format of the sweep rewrites, on a page the docs freshness guard sweeps.
SWEPT_SAMPLES = {
    "applies_to_stamp": "Last updated: 2026-11-11 · Applies to: velesdb-core 8.2.0",
    "cargo_dep_pin": 'velesdb-core = { version = "8.2.0", features = ["persistence"] }',
    "workspace_stamp": "> **Last updated:** 2026-11-09 — applies to v8.x (workspace 8.2.0).",
    "published_packages_core": "The published v8.2.0 packages carry it.",
    "prose_core_version": "Requires velesdb-wasm 8.2.0 or later.",
}
#: Lines no rule of the release rewrites, on a page it sweeps.
PROSE = (
    "The release is currently 8.2.0 here.",
    "velesdb-core requires tokio 1.40.0 or later.",
    "The workspace MSRV is Rust 1.89.0.",
    "`velesdb-core` is pinned by git tag `v3.9.0` in the old note.",
    "The `velesdb-wasm` loader changed in v7.0.0; see the migration guide.",
)


def rewritten(text: str, path: Path, formats: "list[str]") -> "set[int]":
    """The 1-based lines of `text` a release rewrites, as bump_version.py does it."""
    lines = text.split("\n")
    found: "set[int]" = set()
    for version, date in PROBES:
        written = bump.release_rewrite(text, path, formats, version, date).split("\n")
        found |= {n for n, (old, new) in enumerate(zip(lines, written), start=1) if old != new}
    return found


def hand_edit(line: str) -> str:
    """The line edited by hand: its date moved when it has one, a word added otherwise."""
    moved = bump._stamp_date(line, datetime.date(2031, 1, 2))
    return moved if moved != line else line + " Edited."


def markdown_targets() -> "list[tuple[str, str]]":
    """The Markdown pages of TARGETS the stamp guard reads, with their format."""
    return [(rel, fmt) for rel, fmt in bump.TARGETS if rel.endswith(".md") and not mod.VERSIONED_MD_EXCLUDE.search(rel)]


class ReleaseLineTests(unittest.TestCase):
    """M1, round 6: a line is a stamp exactly when the release rewrites it."""

    def repo(self, files: "dict[str, str]") -> "_Repo":
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return _Repo(directory.name, files)

    def assert_hand_edit_refused(self, rel: str, text: str, number: int) -> None:
        lines = text.split("\n")
        repo = self.repo({rel: text})
        lines[number - 1] = hand_edit(lines[number - 1])
        repo.write({rel: "\n".join(lines)})
        code, out = repo.verdict()
        self.assertEqual(code, 1, f"{rel}:{number} {lines[number - 1]!r}: {out}")
        self.assertIn(rel, out)

    def test_every_markdown_target_marks_a_line_of_its_page(self):
        # bump_version.py fails a release on a target whose rule matches nothing.
        for rel, fmt in markdown_targets():
            with self.subTest(target=rel, fmt=fmt):
                self.assertTrue(rewritten((ROOT / rel).read_text(encoding="utf-8"), ROOT / rel, [fmt]))

    def test_a_hand_edit_of_a_line_each_target_rule_rewrites_is_refused(self):
        for rel, fmt in markdown_targets():
            text = (ROOT / rel).read_text(encoding="utf-8")
            for number in sorted(rewritten(text, ROOT / rel, [fmt])):
                with self.subTest(target=rel, fmt=fmt, line=number):
                    self.assert_hand_edit_refused(rel, text, number)

    def test_a_hand_edit_of_a_line_each_swept_rule_rewrites_is_refused(self):
        self.assertEqual(set(bump.SWEPT_FORMATS), set(SWEPT_SAMPLES))
        for fmt, line in SWEPT_SAMPLES.items():
            text = f"# Guide\n\n{line}\n"
            with self.subTest(fmt=fmt):
                self.assertEqual({3}, rewritten(text, ROOT / "docs/GUIDE.md", [fmt]))
                self.assert_hand_edit_refused("docs/GUIDE.md", text, 3)

    def test_the_date_of_a_guide_header_is_a_stamp(self):
        # The review's probe: only the date of `*Version X -- Last updated: D*` edited.
        header = "# Search modes\n\n*Version {} -- Last updated: {}*\n"
        repo = self.repo({"docs/guides/SEARCH_MODES.md": header.format("8.2.0", "2026-09-10")})
        repo.write({"docs/guides/SEARCH_MODES.md": header.format("8.2.0", "2026-12-14")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("no owning version changes", out)

    def test_a_release_writes_the_guide_header_and_nothing_else_there(self):
        header = "# Search modes\n\n*Version {} -- Last updated: 2026-09-10*\n"
        repo = self.repo({"docs/guides/SEARCH_MODES.md": header.format("8.2.0")})
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', "docs/guides/SEARCH_MODES.md": header.format("8.3.0")})
        self.assertEqual(repo.verdict()[0], 0)
        repo.write({"docs/guides/SEARCH_MODES.md": header.format("8.3.1")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("8.3.1 where the workspace declares 8.3.0", out)

    def test_a_hand_set_date_on_a_line_the_release_writes_without_one_is_refused(self):
        # R3-L1: the header rule writes the version and keeps the date; a release
        # that also moves the date has a hand in it.
        header = "# Search modes\n\n*Version {} -- Last updated: {}*\n"
        repo = self.repo({"docs/guides/SEARCH_MODES.md": header.format("8.2.0", "2026-09-10")})
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', "docs/guides/SEARCH_MODES.md": header.format("8.3.0", "2026-12-14")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("not the line the release writes for the workspace 8.3.0", out)

    def test_a_release_dates_a_line_whose_rule_writes_a_date_with_any_day(self):
        # The release dates such a line with the day it runs, which no diff can know.
        rel = "docs/reference/ECOSYSTEM_PARITY.md"
        page = "# Parity\n\nLast updated: {} (v{})\n"
        repo = self.repo({rel: page.format("2026-11-09", "8.2.0")})
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', rel: page.format("2027-03-04", "8.3.0")})
        self.assertEqual(repo.verdict(), (0, "PASSED: version stamps are single-sourced.\n"))

    def test_a_release_that_removes_the_line_it_writes_is_refused(self):
        # R3-L2: inside a release diff, a stamp line taken out and not put back.
        page = "# Guide\n\nA paragraph.\n\nLast updated: 2026-11-11 · Applies to: velesdb-core 8.2.0\n"
        repo = self.repo({"docs/GUIDE.md": page})
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', "docs/GUIDE.md": "# Guide\n\nA paragraph.\n"})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("the line the release writes is gone", out)
        repo.write({"docs/GUIDE.md": page.replace("8.2.0", "8.3.0")})
        self.assertEqual(repo.verdict()[0], 0)

    def test_an_edit_that_unmakes_the_stamp_is_refused(self):
        # The edited line is no longer one a rule rewrites; the line it replaced was.
        repo = self.repo({"ROADMAP.md": "> Status: covers v8.2.0 (current).\n"})
        repo.write({"ROADMAP.md": "> Status: covers version 8.2.0 (current).\n"})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("covers v8.2.0", out)

    def test_a_stamp_line_removed_is_refused_and_a_prose_line_removed_is_not(self):
        page = "# Guide\n\nA paragraph.\n\nLast updated: 2026-11-11 · Applies to: velesdb-core 8.2.0\n"
        repo = self.repo({"docs/GUIDE.md": page})
        repo.write({"docs/GUIDE.md": page.replace("A paragraph.\n\n", "")})
        self.assertEqual(repo.verdict()[0], 0)
        repo.write({"docs/GUIDE.md": page.replace("Last updated: 2026-11-11 · Applies to: velesdb-core 8.2.0\n", "")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertEqual(out.count("edits a version stamp"), 1, out)

    def test_a_prose_line_no_rule_rewrites_is_accepted(self):
        page = "# Guide\n\n" + "\n".join(PROSE) + "\n"
        self.assertEqual(set(), rewritten(page, ROOT / "docs/GUIDE.md", list(bump.SWEPT_FORMATS)))
        repo = self.repo({"docs/GUIDE.md": page})
        repo.write({"docs/GUIDE.md": "# Guide\n\n" + "\n".join(hand_edit(line) for line in PROSE) + "\n"})
        self.assertEqual(repo.verdict(), (0, "PASSED: version stamps are single-sourced.\n"))

    def test_a_version_line_on_a_page_no_rule_reads_is_accepted(self):
        # examples/ is neither a target nor swept: the release writes nothing there.
        repo = self.repo({"examples/demo/README.md": "Built on velesdb-core 8.2.0.\n"})
        repo.write({"examples/demo/README.md": "Built on velesdb-core 8.1.0, then 8.2.0.\n"})
        self.assertEqual(repo.verdict()[0], 0)


class _Repo:
    """A repository with the two manifests that own a version, and one commit."""

    def __init__(self, directory: str, files: "dict[str, str]") -> None:
        self.root = Path(directory)
        self.write({"Cargo.toml": 'version = "8.2.0"\n', "crates/velesdb-memory/Cargo.toml": 'version = "0.18.0"\n'})
        self.write(files)
        self.git("init", "-q")
        self.commit("base")

    def git(self, *args: str) -> None:
        subprocess.run(["git", "-C", str(self.root), *args], check=True, capture_output=True)

    def commit(self, message: str) -> None:
        self.git("add", "-A")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", message)

    def move(self, old: str, new: str) -> None:
        (self.root / new).parent.mkdir(parents=True, exist_ok=True)
        self.git("mv", old, new)

    def write(self, files: "dict[str, str]") -> None:
        for name, text in files.items():
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")

    def verdict(self) -> "tuple[int, str]":
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = mod.main(["--root", str(self.root), "--base", "HEAD"])
        return code, out.getvalue()


class DiffModeTests(unittest.TestCase):
    """A stamp is derived from the version that owns it: it moves with it, and only with it."""

    FOOTER = "Last updated: 2026-11-11 · Applies to: velesdb-core {}\n"
    MEMORY_FOOTER = "`velesdb-memory v{}` · Last updated: 2026-11-02 · [Report](https://example.test)\n"
    NODE_FOOTER = "`velesdb-node v{0}` (npm `@wiscale/velesdb-memory-node@{0}`) · Applies to: velesdb-core {1}\n"

    def repo(self, files: "dict[str, str]") -> _Repo:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return _Repo(directory.name, files)

    def test_a_stamp_line_edited_without_a_version_change_is_refused(self):
        repo = self.repo({"docs/GUIDE.md": self.FOOTER.format("8.2.0")})
        repo.write({"docs/GUIDE.md": self.FOOTER.format("8.2.0").replace("2026-11-11", "2026-12-14")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("docs/GUIDE.md", out)
        self.assertIn("no owning version changes", out)

    def test_a_release_moves_the_stamps_of_the_workspace(self):
        repo = self.repo({"docs/GUIDE.md": self.FOOTER.format("8.2.0"), "docs/PIN.md": 'velesdb-core = "8.2.0"\n'})
        repo.write({
            "Cargo.toml": 'version = "8.3.0"\n',
            "docs/GUIDE.md": self.FOOTER.format("8.3.0"),
            "docs/PIN.md": 'velesdb-core = "8.3.0"\n',
        })
        self.assertEqual(repo.verdict(), (0, "PASSED: version stamps are single-sourced.\n"))

    def test_a_release_does_not_cover_a_stamp_left_on_another_value(self):
        repo = self.repo({"docs/GUIDE.md": self.FOOTER.format("8.2.0"), "docs/WASM.md": "velesdb-wasm 8.2.0 loads it.\n"})
        repo.write({
            "Cargo.toml": 'version = "8.3.0"\n',
            "docs/GUIDE.md": self.FOOTER.format("8.3.0"),
            "docs/WASM.md": "velesdb-wasm 8.2.1 loads it.\n",
        })
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("docs/WASM.md", out)
        self.assertIn("8.2.1", out)
        self.assertNotIn("docs/GUIDE.md", out)

    def test_a_release_does_not_cover_a_line_that_does_not_carry_its_version(self):
        # The memory stamp is right, and nothing on the line moved with the
        # release: the edit is a hand edit that happens to sit in its diff.
        repo = self.repo({"docs/GUIDE.md": self.FOOTER.format("8.2.0"), "docs/MEM.md": "velesdb-memory 0.18.0 ships it.\n"})
        repo.write({
            "Cargo.toml": 'version = "8.3.0"\n',
            "docs/GUIDE.md": self.FOOTER.format("8.3.0"),
            "docs/MEM.md": "velesdb-memory 0.18.0 ships it, reworded.\n",
        })
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("docs/MEM.md", out)
        self.assertNotIn("docs/GUIDE.md", out)

    def test_a_memory_release_moves_its_own_stamps_and_no_other(self):
        repo = self.repo({
            "crates/velesdb-memory/README.md": self.MEMORY_FOOTER.format("0.18.0"),
            "docs/GUIDE.md": self.FOOTER.format("8.2.0"),
        })
        repo.write({
            "crates/velesdb-memory/Cargo.toml": 'version = "0.19.0"\n',
            "crates/velesdb-memory/README.md": self.MEMORY_FOOTER.format("0.19.0"),
        })
        self.assertEqual(repo.verdict()[0], 0)
        repo.write({"docs/GUIDE.md": self.FOOTER.format("8.2.0").replace("2026-11-11", "2026-12-14")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("docs/GUIDE.md", out)
        self.assertNotIn("velesdb-memory/README.md", out)

    def test_a_line_stamped_by_both_trains_follows_the_one_that_moved(self):
        repo = self.repo({"crates/velesdb-node/README.md": self.NODE_FOOTER.format("0.18.0", "8.2.0")})
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', "crates/velesdb-node/README.md": self.NODE_FOOTER.format("0.18.0", "8.3.0")})
        self.assertEqual(repo.verdict()[0], 0)
        repo.write({"crates/velesdb-node/README.md": self.NODE_FOOTER.format("0.19.0", "8.3.0")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("0.19.0", out)

    def refused(self, base: "dict[str, str]", change: "dict[str, str]") -> str:
        repo = self.repo(base)
        repo.write(change)
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        return out

    def test_a_workspace_stamp_does_not_take_the_version_of_the_memory_train(self):
        out = self.refused(
            {"docs/WASM.md": "Requires velesdb-wasm 8.2.0 or later.\n"},
            {"crates/velesdb-memory/Cargo.toml": 'version = "0.19.0"\n', "docs/WASM.md": "Requires velesdb-wasm 0.19.0 or later.\n"},
        )
        self.assertIn("0.19.0 where the workspace declares 8.2.0", out)

    def test_a_memory_stamp_does_not_take_the_version_of_the_workspace(self):
        out = self.refused(
            {"docs/MEM.md": "velesdb-memory 0.18.0 ships it.\n"},
            {"Cargo.toml": 'version = "8.3.0"\n', "docs/MEM.md": "velesdb-memory 8.3.0 ships it.\n"},
        )
        self.assertIn("8.3.0 where the memory train declares 0.18.0", out)

    def test_every_version_a_name_introduces_on_the_line_is_read(self):
        out = self.refused(
            {"docs/WASM.md": "velesdb-wasm 8.2.0 loads it.\n"},
            {"Cargo.toml": 'version = "8.3.0"\n', "docs/WASM.md": "velesdb-wasm 8.3.0 loads it, 7.0.0 did not.\n"},
        )
        self.assertIn("7.0.0 where the workspace declares 8.3.0", out)

    def test_the_new_version_under_another_owner_s_name_does_not_cover_the_line(self):
        out = self.refused(
            {"docs/MEM.md": "velesdb-memory 0.18.0 ships it.\n"},
            {"Cargo.toml": 'version = "8.3.0"\n', "docs/MEM.md": "velesdb-memory 0.18.0 ships it (see 8.3.0 notes), reworded.\n"},
        )
        self.assertIn("8.3.0 where the memory train declares 0.18.0", out)

    def test_a_version_no_rule_writes_is_no_stamp_on_either_train(self):
        # `currently X.Y.Z` names no package, and no rule of the release writes
        # it: the line is prose, edited like any other.
        repo = self.repo({"docs/NOTE.md": "The release is currently 8.2.0 here.\n"})
        repo.write({"docs/NOTE.md": "The release is currently 8.3.1 here, 8.3.0 soon.\n"})
        self.assertEqual(repo.verdict()[0], 0)

    def test_a_release_named_by_its_tag_on_a_stamped_line_is_left_alone(self):
        # docs/GPU_ACCELERATION.md: the release moves the stamp, and the tag
        # further on says when the feature came.
        line = "> Last updated: 2026-06-12 · Applies to: velesdb-core {} (feature introduced: VelesDB v2.0.0)\n"
        repo = self.repo({"docs/GPU.md": line.format("8.2.0")})
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', "docs/GPU.md": line.format("8.3.0")})
        self.assertEqual(repo.verdict(), (0, "PASSED: version stamps are single-sourced.\n"))

    def test_a_version_no_name_introduces_is_left_alone(self):
        # crates/velesdb-migrate/README.md: the format version of the first
        # cell is no stamp, and the release moves the last one.
        row = "| VelesDB destination format | 8.0.0 | Written through `velesdb-core` {} |\n"
        repo = self.repo({"crates/velesdb-migrate/README.md": row.format("8.2.0")})
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', "crates/velesdb-migrate/README.md": row.format("8.3.0")})
        self.assertEqual(repo.verdict()[0], 0)

    PAGE = "# Guide\n\nA first paragraph.\n\nA second one, longer than the first.\n\n"

    def test_a_page_that_is_renamed_adds_no_stamp(self):
        repo = self.repo({"docs/GUIDE.md": self.PAGE + self.FOOTER.format("8.2.0")})
        repo.move("docs/GUIDE.md", "docs/guides/MANUAL.md")
        self.assertEqual(repo.verdict(), (0, "PASSED: version stamps are single-sourced.\n"))

    def test_a_stamp_edited_in_a_renamed_page_is_refused(self):
        repo = self.repo({"docs/GUIDE.md": self.PAGE + self.FOOTER.format("8.2.0")})
        repo.move("docs/GUIDE.md", "docs/guides/MANUAL.md")
        repo.write({"docs/guides/MANUAL.md": self.PAGE + self.FOOTER.format("8.2.0").replace("2026-11-11", "2026-12-14")})
        repo.git("add", "-A")
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("docs/guides/MANUAL.md", out)
        self.assertEqual(out.count("edits a version stamp"), 1, out)

    def test_a_line_that_opens_with_two_plus_signs_is_read(self):
        # In a diff such a line reads `+++ …`, as the header naming the file does.
        repo = self.repo({"docs/GUIDE.md": self.PAGE})
        repo.write({"docs/GUIDE.md": self.PAGE + "++ velesdb-core 8.2.1 is out\n"})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("8.2.1", out)

    def test_a_page_whose_name_holds_a_blank_is_read(self):
        repo = self.repo({"docs/MY GUIDE.md": self.PAGE + self.FOOTER.format("8.2.0")})
        repo.write({"docs/MY GUIDE.md": self.PAGE + self.FOOTER.format("8.2.0").replace("2026-11-11", "2026-12-14")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("docs/MY GUIDE.md", out)

    def test_a_rename_adds_nothing_where_git_is_told_not_to_detect_renames(self):
        repo = self.repo({"docs/GUIDE.md": self.PAGE + self.FOOTER.format("8.2.0")})
        repo.git("config", "diff.renames", "false")
        repo.move("docs/GUIDE.md", "docs/guides/MANUAL.md")
        self.assertEqual(repo.verdict(), (0, "PASSED: version stamps are single-sourced.\n"))

    def test_a_page_whose_name_reads_as_a_stamp_is_judged_on_its_lines(self):
        # The header of its diff names the file on a line that opens with `+++`.
        name = "docs/velesdb-core 8.2.0 notes.md"
        repo = self.repo({name: self.PAGE})
        repo.write({name: self.PAGE + "One more paragraph.\n"})
        self.assertEqual(repo.verdict(), (0, "PASSED: version stamps are single-sourced.\n"))

    def test_an_added_line_with_no_stamp_is_not_judged(self):
        repo = self.repo({"docs/GUIDE.md": self.PAGE})
        repo.write({"docs/GUIDE.md": self.PAGE + "A third paragraph: the image ships tokio 1.40.0.\n"})
        self.assertEqual(repo.verdict(), (0, "PASSED: version stamps are single-sourced.\n"))

    def test_a_memory_stamp_is_not_covered_by_a_workspace_release_to_the_same_number(self):
        repo = self.repo({"crates/velesdb-memory/Cargo.toml": 'version = "8.3.0"\n', "docs/GUIDE.md": self.PAGE})
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', "docs/GUIDE.md": self.PAGE + "velesdb-memory 8.3.0 ships it.\n"})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("docs/GUIDE.md", out)

    def test_the_roadmap_clause_is_held_to_the_workspace(self):
        header = "> Status of the roadmap: covers v{} (current).\n"
        repo = self.repo({"ROADMAP.md": header.format("8.2.0")})
        repo.write({"crates/velesdb-memory/Cargo.toml": 'version = "0.19.0"\n', "ROADMAP.md": header.format("0.19.0")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("0.19.0 where the workspace declares 8.2.0", out)

    def test_a_base_git_does_not_know_is_not_a_verdict(self):
        repo = self.repo({"docs/GUIDE.md": self.PAGE})
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()) as err:
            code = mod.main(["--root", str(repo.root), "--base", "no-such-ref"])
        self.assertEqual(code, 2, err.getvalue())
        self.assertIn("cannot diff against base no-such-ref", err.getvalue())

    def test_the_changelog_is_left_to_its_own_guard(self):
        repo = self.repo({"CHANGELOG.md": "# Changelog\n", "crates/velesdb-memory/CHANGELOG.md": "# Changelog\n"})
        repo.write({"CHANGELOG.md": "# Changelog\n\n- velesdb-core 8.2.1 fixed it.\n", "crates/velesdb-memory/CHANGELOG.md": "# Changelog\n\n- velesdb-memory 0.17.0 did.\n"})
        self.assertEqual(repo.verdict()[0], 0)

    def test_a_minor_past_nine_is_a_later_release(self):
        # 8.10.0 follows 8.9.0: the parts are numbers, not text.
        repo = self.repo({"Cargo.toml": 'version = "8.9.0"\n', "docs/GUIDE.md": self.FOOTER.format("8.9.0")})
        repo.write({"Cargo.toml": 'version = "8.10.0"\n', "docs/GUIDE.md": self.FOOTER.format("8.10.0")})
        self.assertEqual(repo.verdict()[0], 0)
        repo.commit("8.10.0")
        repo.write({"Cargo.toml": 'version = "8.9.0"\n', "docs/GUIDE.md": self.FOOTER.format("8.9.0")})
        self.assertIn("no owning version changes", repo.verdict()[1])

    def test_a_manifest_that_appears_is_not_a_release(self):
        # Nothing was released before it: there is no earlier version to move from.
        repo = self.repo({"docs/GUIDE.md": self.PAGE})
        repo.git("rm", "-q", "crates/velesdb-memory/Cargo.toml")
        repo.commit("no memory crate")
        repo.write({"crates/velesdb-memory/Cargo.toml": 'version = "0.19.0"\n', "docs/GUIDE.md": self.PAGE + "velesdb-memory 0.19.0 ships it.\n"})
        repo.git("add", "-A")
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("no owning version changes", out)

    def test_a_version_that_goes_back_is_not_a_release(self):
        # A branch cut before a release, diffed against the released base:
        # every stamp reads as moved back. Nothing derives a stamp that way.
        repo = self.repo({"docs/GUIDE.md": self.FOOTER.format("8.2.0")})
        repo.write({"Cargo.toml": 'version = "8.1.0"\n', "docs/GUIDE.md": self.FOOTER.format("8.1.0")})
        code, out = repo.verdict()
        self.assertEqual(code, 1, out)
        self.assertIn("no owning version changes", out)

    def test_the_last_updated_line_a_release_dates_is_covered(self):
        # `doc_last_updated_version` writes the workspace version as `(vX.Y.Z`,
        # beside a memory stamp it leaves alone.
        line = "Last updated: {} (v{}; velesdb-memory 0.18.0)\n"
        page = "docs/reference/ECOSYSTEM_PARITY.md"
        repo = self.repo({page: line.format("2026-11-09", "8.2.0")})
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', page: line.format("2026-12-14", "8.3.0")})
        self.assertEqual(repo.verdict()[0], 0)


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

    def repo(self, files: "dict[str, str]") -> _Repo:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return _Repo(directory.name, files)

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

    def test_a_minimum_the_workspace_release_writes_follows_the_release(self):
        # A swept page's `Requires velesdb-wasm X.Y.Z` is a current claim for
        # the docs guard and the release alike: the stamp guard accepts what
        # the release writes there, and nothing else.
        page = {"docs/WASM.md": "Requires velesdb-wasm 8.1.0 or later.\n"}
        self.assertEqual(self.verdict(page, {"docs/WASM.md": "Requires velesdb-wasm 8.2.0 or later.\n"}), self.PASSED)
        self.refused(page, {"docs/WASM.md": "Requires velesdb-wasm 8.1.1 or later.\n"})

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
                self.refused({"ROADMAP.md": before}, {"ROADMAP.md": after})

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
            {"docs/WASM.md": "Requires velesdb-wasm 8.2.0 or later.\n"},
            {"Cargo.toml": 'version = "8.1.0"\n', "docs/WASM.md": "Requires velesdb-wasm 8.1.0 or later.\n"},
        )
        self.assertIn("no owning version changes", out)


if __name__ == "__main__":
    unittest.main()
