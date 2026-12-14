"""Tests for scripts/check-version-stamps.py (#2751 family B)."""

from __future__ import annotations

import contextlib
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
    """What the --base diff mode calls a version stamp."""

    def test_a_crate_name_beside_a_version_is_a_stamp(self):
        for line in ("Applies to: velesdb-core 8.2.0", "velesdb-memory 0.18.0.", "currently velesdb-node 0.18.0"):
            self.assertIsNotNone(mod.STAMP_RE.search(line), line)

    def test_an_ipv4_address_is_not_a_version(self):
        # README.md names `velesdb-memory` and https://127.0.0.1:18090 on one line;
        # the dotted quad held `127.0.0` and `0.0.1` as two fake versions.
        line = "A missing `velesdb-memory` is installed, then `https://127.0.0.1:18090/health` answers."
        self.assertIsNone(mod.STAMP_RE.search(line))

    def test_the_clause_the_release_script_writes_in_the_roadmap_is_a_stamp(self):
        # ROADMAP.md: `bump_version.py` (`roadmap_current`) is its only writer.
        for line in ("> **Last updated:** 2026-10-30 — covers v8.2.0 (current) — the release this file ships with.", "covers 8.2.0 (current)"):
            self.assertIsNotNone(mod.STAMP_RE.search(line), line)

    def test_a_v_prefixed_version_is_a_stamp_in_the_footer_the_release_script_writes(self):
        # The `` `<crate> vX.Y.Z` `` half of a crate README footer, which
        # `crate_footer_stamp` writes; crates/velesdb-memory/README.md carries
        # that half alone.
        for line in ("`velesdb-memory v0.18.0` · Last updated: 2026-11-02 · [Report a docs error](https://example.test)", "  `tauri-plugin-velesdb v8.2.0` · Last updated: 2026-09-02"):
            self.assertIsNotNone(mod.STAMP_RE.search(line), line)

    def test_a_release_named_in_prose_is_not_a_stamp(self):
        # Three lines of the tree and a fourth of the same kind: each names a
        # crate, and a past release by its tag. Editing one is not a bump.
        for line in (
            "`velesdb-private/Cargo.toml` pins `velesdb-core` by git tag `v3.9.0` (the old note",
            '### 2. `Cargo.toml` advertised `rust-version = "1.83"` but `velesdb-core` actually requires Rust ≥ 1.89 — **resolved in v1.14.0**',
            "Up to and including v1.13.8 the workspace `Cargo.toml` declared an older toolchain.",
            "The `velesdb-wasm` loader changed in v7.0.0; see the migration guide.",
            "`velesdb-node v0.18.0` is the first release with the batch API.",
        ):
            self.assertIsNone(mod.STAMP_RE.search(line), line)

    def test_a_version_the_name_does_not_introduce_is_not_a_stamp(self):
        # Each line names one of our packages or keywords, and a version that
        # is somebody else's: a dependency, the CI image, the toolchain.
        for line in (
            "velesdb-core requires tokio 1.40.0 or later.",
            "The CI image is currently Ubuntu 24.04.1 based.",
            "The workspace MSRV is Rust 1.89.0.",
            "`velesdb-wasm` builds with wasm-bindgen 0.2.100.",
            "Applies to the build cache: sccache 0.8.1",
        ):
            self.assertIsNone(mod.STAMP_RE.search(line), line)

    def test_a_dependency_line_of_a_sample_is_not_a_stamp(self):
        # `check-doc-freshness.py --guard versions` holds its value
        # (`cargo-pin-core`): a sample may be added or reworded on develop.
        for line in ('velesdb-core = "8.2.0"', 'velesdb-core = { version = "8.2.0", features = ["gpu"] }', 'tauri-plugin-velesdb = "8.2.0"  # Add VelesDB plugin'):
            self.assertIsNone(mod.STAMP_RE.search(line), line)

    def test_the_stamps_of_the_tree_are_stamps(self):
        # One line of each shape a release writes in a page, as the tree has it.
        for line, version in (
            ("`velesdb-cli v8.2.0` · Last updated: 2026-09-02 · Applies to: velesdb-core 8.2.0 · [Report a docs error](https://example.test)", "8.2.0"),
            ("*Last updated: 2026-11-11 · Applies to: velesdb-core 8.2.0*", "8.2.0"),
            ("Last updated: 2026-09-02 · Applies to: VelesDB 8.2.0", "8.2.0"),
            ("> **Last updated:** 2026-11-09 — applies to v8.x (workspace 8.2.0).", "8.2.0"),
            ("| VelesDB database format | velesdb-core 8.2.0 | Same-version core is assumed |", "8.2.0"),
            ("| VelesDB destination format | 8.0.0 | Written through `velesdb-core` 8.2.0 |", "8.2.0"),
            ("| `velesdb-core` | 8.2.0 | Same workspace version |", "8.2.0"),
            ("`velesdb-memory` (0.18.0) versions and releases on its own 0.x cadence.", "0.18.0"),
            ("Last updated: 2026-11-09 (v8.2.0; velesdb-memory 0.18.0)", "0.18.0"),
            ("<script src=\"https://unpkg.com/@wiscale/velesdb-wasm@8.2.0/velesdb_wasm.js\">", "8.2.0"),
            ("`velesdb-node v0.18.0` (npm `@wiscale/velesdb-memory-node@0.18.0`) · Last updated: 2026-11-02", "0.18.0"),
            ("> a newer release (currently `3.12.0`) so it keeps installing cleanly", "3.12.0"),
        ):
            self.assertEqual(mod.stamp_values(line)[:1], [version], line)

    def test_every_crate_of_the_workspace_is_a_name_a_stamp_may_carry(self):
        # A crate that takes the workspace version belongs to the workspace
        # train, one that declares its own to the memory train.
        root = SCRIPT_PATH.parent.parent
        for manifest in sorted(root.glob("crates/*/Cargo.toml")):
            package = manifest.read_text(encoding="utf-8").split("[package]", 1)[1].split("\n[", 1)[0]
            inherited = re.search(r"(?m)^version(\.workspace\s*=\s*true|\s*=\s*\{\s*workspace\s*=\s*true)", package)
            owner = mod.WORKSPACE if inherited else mod.MEMORY
            self.assertEqual(mod.PACKAGES.get(manifest.parent.name), owner, manifest.parent.name)

    def test_a_version_glued_to_a_word_or_a_longer_dotted_run_is_not_one(self):
        for line in ("velesdb-core build x8.2.0", "workspace layout 1.2.3.4", "velesdb-core 10.8.2.0-rc"):
            self.assertIsNone(mod.STAMP_RE.search(line), line)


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

    def test_a_stamp_no_name_introduces_is_held_to_either_owner(self):
        # `currently X.Y.Z` names no package: the version of either train is
        # accepted, any other is refused.
        base = {"docs/NOTE.md": "The release is currently 8.2.0 here.\n"}
        repo = self.repo(base)
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', "docs/NOTE.md": "The release is currently 8.3.0 here.\n"})
        self.assertEqual(repo.verdict()[0], 0)
        out = self.refused(base, {"Cargo.toml": 'version = "8.3.0"\n', "docs/NOTE.md": "The release is currently 8.3.1 here, 8.3.0 soon.\n"})
        self.assertIn("8.3.1, which no owning version declares", out)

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
        repo = self.repo({"docs/PARITY.md": line.format("2026-11-09", "8.2.0")})
        repo.write({"Cargo.toml": 'version = "8.3.0"\n', "docs/PARITY.md": line.format("2026-12-14", "8.3.0")})
        self.assertEqual(repo.verdict()[0], 0)


if __name__ == "__main__":
    unittest.main()
