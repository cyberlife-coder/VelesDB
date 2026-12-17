"""The integration tests start the update-checking binaries offline.

`velesdb` and `velesdb-server` send an update check to velesdb.com in a
background thread when they start outside CI (`VELESDB_NO_UPDATE_CHECK=1`
turns it off). A test run on a developer's machine therefore reached the
network each time a test started one of them without the variable: six CLI
test files did. A test starts these binaries in one place per purpose: the
CLI's shared launcher (`crates/velesdb-cli/tests/common/mod.rs`) and the
server's settings wiring tests set the variable, and the update-check wiring
tests point the check at a loopback endpoint (`isolate` and `write_config`
of `update_check_support`). Any other file that starts one is refused.
"""

from __future__ import annotations

import re
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

#: A test starting `velesdb` or `velesdb-server` (not `velesdb-memory` or
#: another binary, which check for no update): by `assert_cmd` or by the path
#: cargo hands an integration test.
LAUNCH_RE = re.compile(r'cargo_bin!?\(\s*"(velesdb(?:-server)?)"\s*\)|CARGO_BIN_EXE_(velesdb(?:-server)?)"')
OFF = '.env("VELESDB_NO_UPDATE_CHECK", "1")'
LOOPBACK = "isolate(&mut command"
#: Where a test may start one, and what keeps its check off the network.
LAUNCHERS = {
    "crates/velesdb-cli/tests/common/mod.rs": OFF,
    "crates/velesdb-server/tests/server_settings_wiring_tests.rs": OFF,
    "crates/velesdb-cli/tests/update_check_wiring_tests.rs": LOOPBACK,
    "crates/velesdb-server/tests/update_check_wiring_tests.rs": LOOPBACK,
}


def launch_violations(root: Path) -> "list[str]":
    """Each integration test file under `root` that starts an update-checking binary outside the launchers."""
    violations = []
    for path in sorted(root.glob("crates/*/tests/**/*.rs")):
        text = path.read_text(encoding="utf-8")
        if not LAUNCH_RE.search(text):
            continue
        rel = path.relative_to(root).as_posix()
        guard = LAUNCHERS.get(rel)
        if guard is None:
            violations.append(f"{rel}: starts velesdb or velesdb-server itself; start it through crates/velesdb-cli/tests/common/mod.rs")
        elif guard not in text:
            violations.append(f"{rel}: starts velesdb or velesdb-server without {guard}")
    return violations


class BinaryTestsStayOfflineTests(unittest.TestCase):
    def tree(self, files: "dict[str, str]") -> Path:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        for name, text in files.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text, encoding="utf-8")
        return root

    def test_the_tree_starts_the_binaries_only_through_the_launchers(self):
        self.assertEqual(launch_violations(ROOT), [])

    def test_every_launcher_still_starts_a_binary(self):
        # A launcher the tree no longer has, or that starts nothing, is a
        # stale entry: the list says where the binaries start.
        for rel in LAUNCHERS:
            with self.subTest(rel=rel):
                self.assertRegex((ROOT / rel).read_text(encoding="utf-8"), LAUNCH_RE)

    def test_the_cli_tests_start_the_binary_through_the_shared_launcher(self):
        tests = ROOT / "crates/velesdb-cli/tests"
        users = [path.name for path in sorted(tests.glob("*.rs")) if "common::velesdb" in path.read_text(encoding="utf-8")]
        self.assertGreaterEqual(len(users), 9, users)

    def test_a_test_that_starts_a_binary_itself_is_refused(self):
        for launch in (
            'Command::cargo_bin("velesdb").unwrap()',
            'assert_cmd::cargo::cargo_bin("velesdb")',
            'cargo_bin!("velesdb-server")',
            'Command::new(env!("CARGO_BIN_EXE_velesdb"))',
            'Command::new(env!("CARGO_BIN_EXE_velesdb-server"))',
        ):
            with self.subTest(launch=launch):
                root = self.tree({"crates/velesdb-cli/tests/new_tests.rs": f"fn cli() {{ {launch}; }}\n"})
                self.assertEqual(len(launch_violations(root)), 1, launch)

    def test_a_launcher_that_lets_the_check_run_is_refused(self):
        root = self.tree({"crates/velesdb-cli/tests/common/mod.rs": 'pub fn velesdb() { Command::new(env!("CARGO_BIN_EXE_velesdb")); }\n'})
        self.assertIn("without .env", launch_violations(root)[0])

    def test_a_binary_with_no_update_check_is_not_held(self):
        root = self.tree({"crates/velesdb-memory/tests/cli.rs": 'fn m() { Command::new(env!("CARGO_BIN_EXE_velesdb-memory")); Command::cargo_bin("velesdb-memory"); }\n'})
        self.assertEqual(launch_violations(root), [])


if __name__ == "__main__":
    unittest.main()
