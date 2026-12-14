"""Tests for scripts/check-version-stamps.py (#2751 family B)."""

from __future__ import annotations

import importlib.util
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

    def test_a_version_glued_to_a_word_or_a_longer_dotted_run_is_not_one(self):
        for line in ("velesdb-core build x8.2.0", "workspace layout 1.2.3.4", "velesdb-core 10.8.2.0-rc"):
            self.assertIsNone(mod.STAMP_RE.search(line), line)

if __name__ == "__main__":
    unittest.main()
