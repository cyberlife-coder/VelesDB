"""Tests for scripts/bump_version.py against the guard it feeds.

`check-version-sync.py` polices a `` `<crate> vX.Y.Z` `` footer in seven crate
READMEs, and `bump_version.py` rewrote none of them: the 7.0.0 release bump left
all seven at 6.0.0 and the guard failed on the release commit, to be fixed by
hand. A target the guard reads and the bumper does not write is a release step
nobody automated, so the parity is pinned here rather than remembered.
"""

from __future__ import annotations

import datetime
import importlib.util
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent.parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))


def _load(name: str, filename: str) -> types.ModuleType:
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / filename)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {filename}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


bump = _load("bump_version", "bump_version.py")
guard = _load("check_version_sync", "check-version-sync.py")
freshness = _load("check_doc_freshness", "check-doc-freshness.py")

# The memory crate versions on its own train (`velesdb-memory-v*` tags), so the
# workspace bump must leave its footer alone.
INDEPENDENT_TRAIN = {"crates/velesdb-memory/README.md"}


class OneBumperTests(unittest.TestCase):
    """`bump_version.py` is the only bumper.

    `bump-version.ps1` stayed in the tree after the Python script replaced it,
    with 43 targets where this one has its list and a sweep: run by someone
    who found it first, it left a tree `check-version-sync.py` refuses.
    """

    #: Where the removed script is still named: release history and the
    #: docstrings that say it is gone. A dated narrative that needs the old
    #: bumper says what it was without sending a reader to its file.
    HISTORY = {
        "CHANGELOG.md",
        "scripts/bump_version.py",
        "scripts/tests/test_bump_version.py",
    }

    def test_the_powershell_bumper_is_not_in_the_tree(self) -> None:
        self.assertFalse((SCRIPTS / "bump-version.ps1").exists())

    def test_no_page_or_script_sends_a_reader_to_it(self) -> None:
        listed = subprocess.run(
            ["git", "grep", "-lF", "bump-version.ps1"],
            cwd=SCRIPTS.parent, capture_output=True, text=True, check=False,
        )
        self.assertIn(listed.returncode, (0, 1), listed.stderr)
        self.assertEqual(set(listed.stdout.split()) - self.HISTORY, set())


class RoadmapHeaderTests(unittest.TestCase):
    """The ROADMAP header is one line, and the bump is its only writer.

    The header written for 8.0.0 named the packages published before it. The
    bump moved the release and left that clause, so 8.1.0 and 8.2.0 shipped a
    header naming predecessors that were no longer theirs, on a line no PR may
    correct (`check-version-stamps.py`).
    """

    HEADER = (
        "> **Last updated:** 2026-10-30 — covers v8.2.0 (current) — the workspace "
        "manifest version and the release this file ships with; the packages "
        "published before it are 7.1.0 and `velesdb-memory` 0.16.0. The v1.x-era "
        "horizon framing is retired.\n"
    )

    def _bumped(self, text: str, ver: str = "8.3.0") -> "tuple[str, int]":
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "ROADMAP.md"
            path.write_text(text, encoding="utf-8")
            n = bump.bump_file(path, "roadmap_current", ver, datetime.date(2026, 12, 14))
            return path.read_text(encoding="utf-8"), n

    def test_the_header_of_the_tree_is_the_shape_under_test(self) -> None:
        header = (SCRIPTS.parent / "ROADMAP.md").read_text(encoding="utf-8").splitlines()[6]
        self.assertTrue(header.startswith(self.HEADER.split(" The v1.x-era")[0]), header)

    def test_moves_the_release_the_file_covers(self) -> None:
        text, n = self._bumped(self.HEADER)
        self.assertEqual(n, 1)
        self.assertIn("covers v8.3.0 (current)", text)

    def test_does_not_carry_the_predecessors_of_another_release(self) -> None:
        text, _ = self._bumped(self.HEADER)
        self.assertEqual(
            text,
            "> **Last updated:** 2026-10-30 — covers v8.3.0 (current) — the workspace "
            "manifest version and the release this file ships with. The v1.x-era "
            "horizon framing is retired.\n",
        )

    def test_a_header_without_the_clause_only_moves_its_release(self) -> None:
        text, n = self._bumped("> covers v8.2.0 (current) — the release this file ships with. Next.\n")
        self.assertEqual((text, n), ("> covers v8.3.0 (current) — the release this file ships with. Next.\n", 1))

    def test_the_same_words_on_another_line_are_left_alone(self) -> None:
        body = "Note; the packages published before it are 7.1.0 and `velesdb-memory` 0.16.0. End.\n"
        text, _ = self._bumped(self.HEADER + "\n" + body)
        self.assertTrue(text.endswith(body), text)

    def test_a_file_without_the_marker_is_a_miss(self) -> None:
        text, n = self._bumped("# Roadmap\n")
        self.assertEqual((text, n), ("# Roadmap\n", 0))


class CrateFooterStampParityTests(unittest.TestCase):
    def test_every_workspace_footer_the_guard_reads_is_one_the_bumper_writes(self) -> None:
        guarded = {path for path, fmt in guard.TARGETS if fmt == "crate_footer_stamp"}
        bumped = {path for path, fmt in bump.TARGETS if fmt == "crate_footer_stamp"}
        self.assertEqual(guarded - INDEPENDENT_TRAIN, bumped)

    def test_the_independent_train_is_not_bumped_with_the_workspace(self) -> None:
        bumped = {path for path, _ in bump.TARGETS}
        self.assertTrue(INDEPENDENT_TRAIN.isdisjoint(bumped))


class CrateFooterStampRewriteTests(unittest.TestCase):
    FOOTER = (
        "`velesdb-server v6.0.0` · Last updated: 2026-09-02 · "
        "Applies to: velesdb-core 6.0.0 · [Report a docs error](https://example.test)\n"
    )

    def _bump(self, text: str) -> "tuple[int, str]":
        with tempfile.TemporaryDirectory() as tmp:
            crate = Path(tmp) / "velesdb-server"
            crate.mkdir()
            readme = crate / "README.md"
            readme.write_text(text, encoding="utf-8")
            n = bump.bump_file(readme, "crate_footer_stamp", "7.0.0", datetime.date(2026, 10, 25))
            return n, readme.read_text(encoding="utf-8")

    def test_moves_the_crate_version_and_nothing_else(self) -> None:
        n, out = self._bump(self.FOOTER)
        self.assertEqual(n, 1)
        self.assertIn("`velesdb-server v7.0.0`", out)
        self.assertIn("Last updated: 2026-09-02", out)
        self.assertIn("Applies to: velesdb-core 6.0.0", out)

    def test_a_footer_already_at_the_target_version_is_a_no_op(self) -> None:
        text = self.FOOTER.replace("v6.0.0", "v7.0.0")
        _, out = self._bump(text)
        self.assertEqual(out, text)

    def test_leaves_another_crates_stamp_alone(self) -> None:
        text = self.FOOTER.replace("velesdb-server", "velesdb-cli")
        n, out = self._bump(text)
        self.assertEqual(n, 0)
        self.assertEqual(out, text)


# The lockfiles of the crates built OUTSIDE the workspace. `cargo build` at the
# root refreshes the root `Cargo.lock` only, so these kept the old core version
# through the 7.1.0 bump and the fuzz compile check, which builds with
# `--locked`, failed on the release PR.
OUTSIDE_WORKSPACE_LOCKS = {
    "demos/tauri-rag-app/src-tauri/Cargo.lock",
    "examples/agent_memory/Cargo.lock",
    "examples/ecommerce_recommendation/Cargo.lock",
    "examples/mini_recommender/Cargo.lock",
    "examples/rust/Cargo.lock",
    "fuzz/Cargo.lock",
}


class OutsideWorkspaceLockfileTests(unittest.TestCase):
    LOCK = (
        '[[package]]\nname = "serde"\nversion = "1.0.200"\n\n'
        '[[package]]\nname = "velesdb-core"\nversion = "7.0.0"\n'
        'dependencies = [\n "serde",\n]\n'
    )

    def test_every_lockfile_the_guard_reads_is_one_the_bumper_writes(self) -> None:
        guarded = {path for path, fmt in guard.TARGETS if fmt == "cargo_lock_core"}
        bumped = {path for path, fmt in bump.TARGETS if fmt == "cargo_lock_core"}
        self.assertEqual(guarded, bumped)

    def test_the_lockfiles_built_outside_the_workspace_are_policed(self) -> None:
        guarded = {path for path, fmt in guard.TARGETS if fmt == "cargo_lock_core"}
        # The workspace root lockfile is guarded (and bumper-written) too, but
        # it is not "built outside the workspace" — the rest must match exactly.
        self.assertEqual(guarded - {"Cargo.lock"}, OUTSIDE_WORKSPACE_LOCKS)
        self.assertIn("Cargo.lock", guarded)

    def _bump(self, text: str) -> "tuple[int, str]":
        with tempfile.TemporaryDirectory() as tmp:
            lock = Path(tmp) / "Cargo.lock"
            lock.write_text(text, encoding="utf-8")
            n = bump.bump_file(lock, "cargo_lock_core", "7.1.0", datetime.date(2026, 10, 28))
            return n, lock.read_text(encoding="utf-8")

    def test_moves_the_core_version_and_no_other_package(self) -> None:
        n, out = self._bump(self.LOCK)
        self.assertEqual(n, 1)
        self.assertIn('name = "velesdb-core"\nversion = "7.1.0"', out)
        self.assertIn('name = "serde"\nversion = "1.0.200"', out)

    def test_a_lockfile_already_at_the_target_is_a_no_op(self) -> None:
        text = self.LOCK.replace("7.0.0", "7.1.0")
        _, out = self._bump(text)
        self.assertEqual(out, text)


class GuardedClaimParityTests(unittest.TestCase):
    """`check-doc-freshness.py --guard versions` reads three product-version
    claims in prose that `bump_version.py` did not write: the 7.0.0 bump left
    eleven `6.0.0` stamps (`workspace 6.0.0`, `VelesDB v6.0.0 - VelesQL REPL`,
    a `velesdb-migrate v6.0.0` footer, ...) and the guard failed on the release
    commit. The guard is the reference, so the bumper reads the guard's own
    patterns and its own idea of what is historical."""

    def _claim(self, name: str):
        return next(c for c in freshness.VERSION_CLAIMS if c.name == name)

    def test_every_exact_core_claim_the_guard_reads_has_a_bump_rule(self) -> None:
        # A Cargo pin and the workspace major (`applies to v8.x`) are non-exact
        # (a prefix is a legal value) but are rewritten all the same; the memory
        # claims ride their own train. Everything else the guard compares
        # exactly to the workspace version must be rewritable.
        exact_core = {
            c.name
            for c in freshness.VERSION_CLAIMS
            if c.crate == "velesdb-core" and c.exact
        }
        self.assertEqual(exact_core | {"cargo-pin-core", "workspace-major"}, set(bump.RULE_FOR_CLAIM))

    def _guard_failures(self, files: "dict[str, str]") -> "list[str]":
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text(
                '[workspace.package]\nversion = "7.0.0"\n\n[workspace.dependencies]\nvelesdb-core = { path = "crates/velesdb-core", version = "7.0.0" }\n', encoding="utf-8"
            )
            memory = root / "crates" / "velesdb-memory"
            memory.mkdir(parents=True)
            (memory / "Cargo.toml").write_text('[package]\nversion = "0.14.2"\n', encoding="utf-8")
            for rel, text in files.items():
                target = root / rel
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(text, encoding="utf-8")
            failures, _ = freshness.guard_versions(root)
            return failures

    def _bump_swept(self, rel: str, text: str) -> str:
        """Bump `rel` with every rule that applies to it, as a release does."""
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
            for fmt in sorted(set(bump.RULE_FOR_CLAIM.values())):
                bump.bump_file(path, fmt, "7.0.0", datetime.date(2026, 10, 25))
            return path.read_text(encoding="utf-8")

    FIXTURES = {
        "ARCHITECTURE.md": "> **Last updated:** 2026-09-20 \u2014 applies to v6.x (workspace 6.0.0).\n",
        "docs/guides/CLI_REPL_REFERENCE.md": "```text\nVelesDB v6.0.0 - VelesQL REPL\n```\n",
        "docs/guides/MIGRATE_CLI.md": (
            "| `-V, --version` | Help / version (`velesdb-migrate 6.0.0`) |\n\n"
            "`velesdb-migrate v6.0.0` \u00b7 Last updated: 2026-09-02\n"
        ),
        "docs/contributing/CODE_SIGNING.md": "Last updated: 2026-09-02 \u00b7 Applies to: VelesDB 6.0.0\n",
        "docs/reference/api-reference.md": "> **Last updated**: 2026-09-02 (VelesDB v6.0.0). Source.\n",
        "crates/velesdb-cli/README.md": "| format | velesdb-core 6.0.0 | assumed |\n",
    }

    def test_the_stale_fixtures_fail_the_guard_before_the_bump(self) -> None:
        # ARCHITECTURE.md's stamp is two spans (the workspace version and its
        # `v6.x` major), and the api-reference header is read as a header.
        self.assertEqual(len(self._guard_failures(self.FIXTURES)), 8)

    def test_the_guard_is_satisfied_after_the_bump(self) -> None:
        bumped = {rel: self._bump_swept(rel, text) for rel, text in self.FIXTURES.items()}
        self.assertEqual(self._guard_failures(bumped), [])

    def test_the_applies_to_major_marker_moves_with_the_workspace_stamp(self) -> None:
        out = self._bump_swept("ARCHITECTURE.md", self.FIXTURES["ARCHITECTURE.md"])
        self.assertIn("applies to v7.x (workspace 7.0.0)", out)

    def test_a_historical_reference_is_not_rewritten(self) -> None:
        text = (
            "Per-vector storage is available since VelesDB 6.0.0.\n\n"
            "Fixed in velesdb-core 5.2.1 and later.\n\n"
            "Current build: VelesDB 6.0.0.\n"
        )
        out = self._bump_swept("docs/guides/SOMETHING.md", text)
        self.assertIn("since VelesDB 6.0.0", out)
        self.assertIn("Fixed in velesdb-core 5.2.1", out)
        self.assertIn("Current build: VelesDB 7.0.0.", out)

    def test_a_minimum_is_not_rewritten(self) -> None:
        # Round 10: the floor a page states stays true at every release.
        text = (
            "Requires velesdb-wasm 6.0.0 or later.\n\n"
            "The loader needs at least VelesDB 5.0.0 on the page.\n\n"
            "Current build: VelesDB 6.0.0.\n"
        )
        out = self._bump_swept("docs/guides/SOMETHING.md", text)
        self.assertIn("Requires velesdb-wasm 6.0.0 or later.", out)
        self.assertIn("at least VelesDB 5.0.0", out)
        self.assertIn("Current build: VelesDB 7.0.0.", out)

    def test_a_file_with_only_historical_references_is_not_a_bump_target(self) -> None:
        text = "Available since VelesDB 6.0.0.\n"
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "docs" / "X.md"
            path.parent.mkdir()
            path.write_text(text, encoding="utf-8")
            claim = self._claim("prose-core-version")
            self.assertEqual(bump.claim_matches(path.read_text(encoding="utf-8"), claim), [])

    def test_a_second_bump_to_the_same_version_is_a_counted_no_op(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "docs" / "Y.md"
            path.parent.mkdir()
            path.write_text("workspace 7.0.0\n", encoding="utf-8")
            n = bump.bump_file(path, "workspace_stamp", "7.0.0", datetime.date(2026, 10, 25))
            self.assertEqual(n, 1)
            self.assertEqual(path.read_text(encoding="utf-8"), "workspace 7.0.0\n")




class IntegrationCommonFloorTests(unittest.TestCase):
    """The integrations import `velesdb_common` modules of their own release,
    so their `velesdb-common` floor moves with the workspace version."""

    INTEGRATIONS = {
        "integrations/langchain/pyproject.toml",
        "integrations/llamaindex/pyproject.toml",
        "integrations/haystack/pyproject.toml",
        "integrations/langgraph/pyproject.toml",
    }
    PYPROJECT = (
        '[project]\nname = "langchain-velesdb"\nversion = "8.0.0"\n'
        'dependencies = [\n    "velesdb>=5.1.0",\n    "velesdb-common>=4.0.0",\n]\n'
    )

    def test_every_floor_the_guard_reads_is_one_the_bumper_writes(self) -> None:
        guarded = {path for path, fmt in guard.TARGETS if fmt == "pip_common_floor"}
        bumped = {path for path, fmt in bump.TARGETS if fmt == "pip_common_floor"}
        self.assertEqual(guarded, bumped)
        self.assertEqual(guarded, self.INTEGRATIONS)

    def test_each_integration_importing_velesdb_common_is_policed(self) -> None:
        importing = {
            f"integrations/{p.parent.name}/pyproject.toml"
            for p in (SCRIPTS.parent / "integrations").glob("*/pyproject.toml")
            if p.parent.name != "common"
            and any(
                "velesdb_common" in src.read_text(encoding="utf-8")
                for src in (p.parent / "src").rglob("*.py")
            )
        }
        self.assertEqual(importing, self.INTEGRATIONS)

    def test_moves_the_common_floor_and_leaves_the_core_floor(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "pyproject.toml"
            path.write_text(self.PYPROJECT, encoding="utf-8")
            n = bump.bump_file(path, "pip_common_floor", "8.0.1", datetime.date(2026, 10, 30))
            out = path.read_text(encoding="utf-8")
        self.assertEqual(n, 1)
        self.assertIn('"velesdb-common>=8.0.1"', out)
        self.assertIn('"velesdb>=5.1.0"', out)
        self.assertIn('version = "8.0.0"', out)

    def test_the_guard_reads_the_floor(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "pyproject.toml"
            path.write_text(self.PYPROJECT, encoding="utf-8")
            self.assertEqual(guard._read_pip_common_floor(path), "4.0.0")


class MemoryTrainTests(unittest.TestCase):
    """The memory train has its bumper: `bump_version.py --memory X.Y.Z`.

    `velesdb-memory` and its Node addon version on their own, and nothing
    wrote their lines: each memory release left some behind (the roadmap and
    the architecture page at 0.17.1, the release guide at 0.1.0), and the
    stamp guard could only judge a hand edit by its pattern. The lines
    `check-version-sync.py` holds to the memory crate are the targets, each
    read by the sync check and written here under the same format name.
    """

    PROBE = "7.7.7"

    def test_the_owning_manifest_leads_the_targets(self) -> None:
        self.assertEqual(bump.memory_targets()[0], ("crates/velesdb-memory/Cargo.toml", "memory_manifest"))
        self.assertEqual(bump.memory_targets()[1:], list(guard.MEMORY_TARGETS))

    def test_every_memory_line_the_sync_check_reads_is_written_at_the_version_it_reads(self) -> None:
        root = SCRIPTS.parent
        for rel, fmt in guard.MEMORY_TARGETS:
            with self.subTest(target=rel, fmt=fmt), tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text((root / rel).read_text(encoding="utf-8"), encoding="utf-8")
                self.assertGreater(bump.bump_file(path, fmt, self.PROBE, datetime.date(2027, 2, 3)), 0)
                self.assertEqual(guard._READERS[fmt](path), self.PROBE)

    #: The napi binding's manifest, a dependency's `version` line above its
    #: own `[package]` table.
    NODE_MANIFEST = '[dependencies.napi]\nversion = "2.16.0"\n\n[package]\nname = "velesdb-node"\nversion = "0.18.0"\n'

    def test_the_node_manifest_is_read_and_written_at_its_package_version(self) -> None:
        # The binding versions with the memory crate, and its manifest is read
        # and written as the crate's is: the `version` of `[package]`, through
        # the one manifest reader and its span. A dependency's line above the
        # table is neither read as the binding's version nor moved.
        fmt = dict(guard.MEMORY_TARGETS)["crates/velesdb-node/Cargo.toml"]
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "Cargo.toml"
            path.write_text(self.NODE_MANIFEST, encoding="utf-8")
            self.assertEqual(guard._READERS[fmt](path), "0.18.0")
            self.assertEqual(bump.bump_file(path, fmt, "0.19.0", datetime.date(2027, 2, 3)), 1)
            self.assertEqual(path.read_text(encoding="utf-8"), self.NODE_MANIFEST.replace('"0.18.0"', '"0.19.0"'))
            path.write_text(self.NODE_MANIFEST.replace('version = "0.18.0"', "version.workspace = true"), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, r"Cargo\.toml: inherits the workspace version"):
                guard._READERS[fmt](path)

    def test_every_memory_claim_the_docs_guard_reads_has_a_bump_rule(self) -> None:
        memory = {c.name for c in freshness.VERSION_CLAIMS if c.crate == "velesdb-memory"}
        self.assertEqual(memory, set(bump.MEMORY_RULE_FOR_CLAIM))
        self.assertTrue(set(bump.MEMORY_RULE_FOR_CLAIM).isdisjoint(bump.RULE_FOR_CLAIM))

    def test_the_sweep_moves_a_current_claim_and_leaves_history(self) -> None:
        page = (
            "It came in velesdb-memory 0.12.0 (introduced), supported since velesdb-memory 0.14.1.\n\n"
            "Last updated: 2026-11-02 · Applies to: velesdb-memory 0.18.0\n"
        )
        written = bump.release_rewrite(page, Path("docs/guides/G.md"), list(bump.MEMORY_SWEPT_FORMATS), "0.19.0", datetime.date(2027, 2, 3))
        self.assertEqual(written, page.replace("velesdb-memory 0.18.0", "velesdb-memory 0.19.0"))

    def test_the_sweep_of_this_tree_reads_the_memory_footers_of_the_guides(self) -> None:
        swept = set(bump.memory_swept_targets())
        for rel in ("docs/guides/CONTEXT_COMPILER.md", "docs/guides/MCP_SERVER_SETUP.md", "docs/reference/MCP_TOOLS.md"):
            self.assertIn((rel, "swept_shapes_memory"), swept)

    #: r5 M2: a line naming a memory version as history, beside the current
    #: line of the same format. Each writer moves the current one only. A
    #: line in a stamp's shape is history by its marker (round 17); a tag
    #: named in prose is no stamp at all.
    HISTORY = {
        "crate_footer_stamp": "The `forget` tool was introduced in `velesdb-memory v0.14.1`. <!-- veles:history -->\n",
        "node_readme_stamp": "The addon is published since `@wiscale/velesdb-memory-node@0.14.0`. <!-- veles:history -->\n",
        "memory_git_tag": "The bug was fixed in the velesdb-memory-v0.14.1 tag.\n",
    }
    CURRENT = {
        "crate_footer_stamp": "`velesdb-memory v0.18.0` · Last updated: 2026-11-02 · [Report](x)\n",
        "node_readme_stamp": "`velesdb-node v0.18.0` (npm `@wiscale/velesdb-memory-node@0.18.0`) · Last updated: 2026-11-02\n",
        "memory_git_tag": "Install from the tag: `git checkout velesdb-memory-v0.18.0`.\n",
    }

    def test_a_writer_leaves_a_line_that_names_a_memory_version_as_history(self) -> None:
        rel = "crates/velesdb-memory/README.md"
        for fmt, history in self.HISTORY.items():
            with self.subTest(fmt=fmt):
                page = history + "\n" + self.CURRENT[fmt]
                written = bump._rewrite(page, fmt, bump._Bump(SCRIPTS.parent / rel, "0.19.0", datetime.date(2027, 2, 3)))[0]
                self.assertEqual(written, history + "\n" + self.CURRENT[fmt].replace("0.18.0", "0.19.0"))

    def test_the_registry_manifest_moves_the_versions_the_sync_check_reads_and_no_other(self) -> None:
        manifest = '{\n  "version": "0.18.0",\n  "packages": [\n    {\n      "version": "0.18.0",\n      "transport": {\n        "version": "2.0.0"\n      }\n    }\n  ]\n}\n'
        written, n = bump._rewrite(manifest, "mcp_server_json", bump._Bump(SCRIPTS.parent / "server.json", "0.19.0", datetime.date(2027, 2, 3)))
        self.assertEqual((written, n), (manifest.replace("0.18.0", "0.19.0"), 2))
        with self.assertRaises(RuntimeError):
            bump._rewrite(manifest.replace("\n  ", "\n    "), "mcp_server_json", bump._Bump(SCRIPTS.parent / "server.json", "0.19.0", datetime.date(2027, 2, 3)))

    def test_a_memory_release_moves_only_lines_that_state_the_current_version(self) -> None:
        # Nothing else is written: a line holding any other version of the
        # train (history, a floor) comes back as it was.
        root = SCRIPTS.parent
        current = guard._read_memory_crate_version(root)
        for rel, fmt in bump.memory_targets() + bump.memory_swept_targets():
            text = (root / rel).read_text(encoding="utf-8")
            written = bump._rewrite(text, fmt, bump._Bump(root / rel, self.PROBE, datetime.date(2027, 2, 3)))[0]
            for old, new in zip(text.split("\n"), written.split("\n")):
                if old != new:
                    with self.subTest(target=rel, fmt=fmt, line=old[:80]):
                        self.assertIn(current, old)

    def test_the_memory_train_is_not_written_by_the_workspace_bump(self) -> None:
        workspace = {fmt for _, fmt in bump.TARGETS} | set(bump.RULE_FOR_CLAIM.values())
        memory_only = {fmt for _, fmt in guard.MEMORY_TARGETS} - {"toml", "json", "crate_footer_stamp"}
        self.assertTrue(memory_only.isdisjoint(workspace))


class CorePinTests(unittest.TestCase):
    """The root manifest's pin of the workspace's own path dependency is read
    and written as TOML: the `version` of `velesdb-core` in
    `[workspace.dependencies]`, wherever its keys stand. Not a comment that
    quotes it, and not another crate's pin: a `velesdb-memory` path pin is
    on the memory train, and a crate that happens to share the workspace's
    version is not the workspace's to move."""

    MANIFEST = (
        '[workspace.package]\nversion = "8.2.0"\n\n'
        "[workspace.dependencies]\n"
        '# was: velesdb-core = { path = "crates/velesdb-core", version = "8.1.0" }\n'
        'velesdb-memory = { path = "crates/velesdb-memory", version = "0.18.0" }\n'
        'some-crate = { version = "8.2.0" }\n'
        'velesdb-core = { version = "8.2.0", path = "crates/velesdb-core", default-features = false }\n'
    )

    def test_the_sync_check_reads_the_pin_as_toml(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "Cargo.toml"
            path.write_text(self.MANIFEST, encoding="utf-8")
            self.assertEqual(guard._READERS["cargo_dep_pin"](path), "8.2.0")

    def test_a_workspace_release_moves_that_pin_and_no_other_line(self) -> None:
        self.assertIn((str(bump.load_sources().MANIFESTS["velesdb-core"]), "workspace_manifest"), bump.workspace_targets())
        bumped = bump._Bump(bump.REPO_ROOT / "Cargo.toml", "8.3.0", datetime.date(2026, 10, 30))
        text, n = bump._rewrite(self.MANIFEST, "workspace_manifest", bumped)
        self.assertEqual(n, 2)
        moved = self.MANIFEST.replace('version = "8.2.0"\n\n', 'version = "8.3.0"\n\n')
        self.assertEqual(text, moved.replace('{ version = "8.2.0", path', '{ version = "8.3.0", path'))


class SiblingCratePinTests(unittest.TestCase):
    def test_moves_every_workspace_crate_pin_and_no_other_crate(self) -> None:
        snippet = (
            'tauri-plugin-velesdb = "4.3.0"\n'
            'velesdb-core = { version = "4.3.0", features = ["persistence"] }\n'
            'velesdb-memory = "0.16.0"\n'
            'serde = "1.0.200"\n'
        )
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "README.md"
            path.write_text(snippet, encoding="utf-8")
            n = bump.bump_file(path, "cargo_dep_pin", "8.0.0", datetime.date(2026, 10, 30))
            out = path.read_text(encoding="utf-8")
        self.assertEqual(n, 2)
        self.assertIn('tauri-plugin-velesdb = "8.0.0"', out)
        self.assertIn('velesdb-core = { version = "8.0.0"', out)
        self.assertIn('velesdb-memory = "0.16.0"', out)
        self.assertIn('serde = "1.0.200"', out)


if __name__ == "__main__":
    unittest.main()
