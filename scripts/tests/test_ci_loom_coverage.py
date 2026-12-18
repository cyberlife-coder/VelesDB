"""Every loom test file of the workspace is one a CI loom command runs.

A fixed count of CI loom commands let a new loom suite land unrun, or an old
one be dropped while another was added. The rule is positive instead: each
tracked loom test file is selected by a `cargo test` the quality-deep loom job
runs, by its integration target (`--test`) or by a name filter on its module.
"""

from __future__ import annotations

import shlex
import unittest
from pathlib import Path

from scripts.tests.test_ci_toolchain_pin import REPO_ROOT, _ci_loom_commands, _tracked

INTEGRATION = shlex.split("cargo test --features loom,persistence -p velesdb-core --test loom_tests -- --test-threads=1")
BY_NAME = shlex.split("cargo test --features loom,persistence -p velesdb-core storage::loom -- --test-threads=1")


def loom_selection(command: list[str]) -> tuple[set[str], set[str]]:
    """The integration targets (`--test`) and the name filters a loom command passes cargo."""
    targets, filters, tokens = set(), set(), iter(command)
    for token in tokens:
        if token == "--":
            break
        if token in ("-p", "--features", "--test"):
            value = next(tokens, "")
            if token == "--test":
                targets.add(value)
        elif not token.startswith("-") and "=" not in token and token not in ("cargo", "test"):
            filters.add(token)
    return targets, filters


def selects(command: list[str], path: str) -> bool:
    """Whether a loom command runs the tests of the loom test file at `path`."""
    targets, filters = loom_selection(command)
    if "/tests/" in path:
        return Path(path).stem in targets and not filters
    module = path.partition("/src/")[2].removesuffix(".rs").replace("/", "::")
    return not targets and any(name in module for name in filters)


def loom_test_files() -> list[str]:
    """Every tracked loom test file of the workspace."""
    return [name for name in _tracked(REPO_ROOT)
            if name.startswith("crates/") and (Path(name).name == "loom_tests.rs" or name.endswith("_loom_tests.rs"))]


class LoomCoverageTests(unittest.TestCase):
    def test_every_loom_test_file_is_run_by_a_ci_loom_command(self) -> None:
        commands, files = _ci_loom_commands(), loom_test_files()
        self.assertIn("crates/velesdb-core/tests/loom_tests.rs", files)
        self.assertNotIn("crates/velesdb-core/src/cache/bloom_tests.rs", files)
        for path in files:
            with self.subTest(file=path):
                self.assertTrue(any(selects(command, path) for command in commands), (path, commands))

    def test_dropping_any_ci_loom_command_leaves_a_loom_file_unrun(self) -> None:
        commands, files = _ci_loom_commands(), loom_test_files()
        for dropped, command in enumerate(commands):
            rest = commands[:dropped] + commands[dropped + 1:]
            with self.subTest(dropped=command):
                self.assertFalse(all(any(selects(other, path) for other in rest) for path in files))

    def test_a_loom_command_selects_only_what_its_target_or_filter_names(self) -> None:
        validity = "crates/velesdb-core/src/collection/graph/edge_concurrent/validity_loom_tests.rs"
        self.assertTrue(selects(INTEGRATION, "crates/velesdb-core/tests/loom_tests.rs"))
        self.assertFalse(selects(INTEGRATION, "crates/velesdb-core/src/storage/loom_tests.rs"))
        self.assertTrue(selects(BY_NAME, "crates/velesdb-core/src/storage/loom_tests.rs"))
        self.assertFalse(selects(BY_NAME, "crates/velesdb-core/tests/loom_tests.rs"))
        self.assertFalse(selects(BY_NAME, validity))


if __name__ == "__main__":
    unittest.main()
