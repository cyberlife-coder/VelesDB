"""Every process cargo starts runs with the update check off.

`velesdb` and `velesdb-server` send an update check to velesdb.com in a
background thread when they start outside CI; `VELESDB_NO_UPDATE_CHECK=1`
turns it off. A test can start them in more shapes than a source scan can
list (`cargo_bin_cmd!`, a name held in a constant, a path built to
`target/debug/velesdb`, a root `tests/` or `benches/` file), so the variable
has one owner instead: the `[env]` table of `.cargo/config.toml`, forced, which
cargo sets on every process it runs (each test and bench binary, and every
child it starts, inherits it).

This contract holds the owner in place and refuses what would take it away
from a child: a test or bench that names the variable other than to set it
to "1" or read it, clears the environment without setting it again in the
same statement, or calls `isolate` (which removes it). Only the update-check
wiring tests, which point the check at a loopback endpoint they serve, may
turn it on, through `update_check_support::isolate`.
"""

from __future__ import annotations

import re
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
VARIABLE = "VELESDB_NO_UPDATE_CHECK"
#: Where test and bench code lives, in the crates and at the root.
SOURCES = ("crates/*/tests/**/*.rs", "crates/*/benches/**/*.rs", "tests/**/*.rs", "benches/**/*.rs")
#: The helper that turns the check on for a child, and the tests that call
#: it: each serves the endpoint the child reports to on 127.0.0.1.
SUPPORT = "crates/velesdb-server/tests/update_check_support/mod.rs"
LOOPBACK_TESTS = (
    "crates/velesdb-server/tests/update_check_wiring_tests.rs",
    "crates/velesdb-cli/tests/update_check_wiring_tests.rs",
)
#: Files that clear a child's environment and start only `velesdb-memory`,
#: which makes no update check: each `Command::new` there names it.
CLEARS_A_MEMORY_DAEMON = (
    "crates/velesdb-memory/tests/backend_dispatch_bdd.rs",
    "crates/velesdb-memory/tests/embedding_provenance_bdd.rs",
)
LAUNCH_RE = re.compile(r"Command::new\(([^)]*\)?)\)|cargo_bin(?:_cmd)?!?\(([^)]*)\)")
#: The only ways a test may name the variable: setting it to "1", or reading it
#: (which takes nothing away from a child).
SET_OFF_RE = re.compile(r'\.env\(\s*"' + VARIABLE + r'"\s*,\s*"1"\s*\)')
READ_RE = re.compile(r'\benv::var(?:_os)?\(\s*"' + VARIABLE + r'"\s*\)')
CLEAR_RE = re.compile(r"\.env_clear\(\s*\)")
ISOLATE_RE = re.compile(r"\bisolate\s*\(")


def cargo_env(root: Path) -> "dict[str, object]":
    """The `[env]` table of the workspace's cargo configuration."""
    path = root / ".cargo" / "config.toml"
    return tomllib.loads(path.read_text(encoding="utf-8")).get("env", {}) if path.is_file() else {}


def owner_violations(root: Path) -> "list[str]":
    """What is missing from the one owner of the variable, if anything."""
    entry = cargo_env(root).get(VARIABLE)
    if entry == {"value": "1", "force": True}:
        return []
    return [f'.cargo/config.toml: [env] must hold {VARIABLE} = {{ value = "1", force = true }}, found {entry!r}']


def _statement(text: str, start: int) -> str:
    """The statement from `start` to its `;`."""
    end = text.find(";", start)
    return text[start : end if end != -1 else len(text)]


def file_violations(rel: str, text: str) -> "list[str]":
    """Each place a test or bench file takes the variable away from a child."""
    allowed = len(SET_OFF_RE.findall(text)) + len(READ_RE.findall(text))
    found = [f"{rel}: names {VARIABLE} other than to set it to \"1\" or read it" for _ in range(text.count(f'"{VARIABLE}"') - allowed)]
    if rel not in CLEARS_A_MEMORY_DAEMON:
        found += [f"{rel}: clears the environment without setting {VARIABLE} again" for m in CLEAR_RE.finditer(text) if not SET_OFF_RE.search(_statement(text, m.end()))]
    if rel not in LOOPBACK_TESTS:
        found += [f"{rel}: calls isolate, which turns the update check on; only {', '.join(LOOPBACK_TESTS)} serve its loopback endpoint" for _ in ISOLATE_RE.finditer(text)]
    return found


def contract_violations(root: Path) -> "list[str]":
    violations = owner_violations(root)
    for path in sorted({p for pattern in SOURCES for p in root.glob(pattern)}):
        rel = path.relative_to(root).as_posix()
        if rel != SUPPORT:
            violations += file_violations(rel, path.read_text(encoding="utf-8"))
    return violations


class BinaryTestsStayOfflineTests(unittest.TestCase):
    def tree(self, files: "dict[str, str]") -> Path:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        files = {".cargo/config.toml": '[env]\nVELESDB_NO_UPDATE_CHECK = { value = "1", force = true }\n', **files}
        for name, text in files.items():
            (root / name).parent.mkdir(parents=True, exist_ok=True)
            (root / name).write_text(text, encoding="utf-8")
        return root

    def test_the_tree_keeps_the_check_off_for_every_child(self):
        self.assertEqual(contract_violations(ROOT), [])

    def test_the_owner_is_forced_in_the_cargo_configuration(self):
        for config in ("", "[env]\n", '[env]\nVELESDB_NO_UPDATE_CHECK = "1"\n', '[env]\nVELESDB_NO_UPDATE_CHECK = { value = "0", force = true }\n'):
            with self.subTest(config=config):
                self.assertEqual(len(owner_violations(self.tree({".cargo/config.toml": config}))), 1)

    def test_the_named_loopback_tests_exist_and_call_isolate(self):
        for rel in LOOPBACK_TESTS:
            with self.subTest(rel=rel):
                self.assertRegex((ROOT / rel).read_text(encoding="utf-8"), ISOLATE_RE)
        self.assertIn(f'.env_remove("{VARIABLE}")', (ROOT / SUPPORT).read_text(encoding="utf-8"))

    def test_the_files_that_clear_a_memory_daemon_start_nothing_else(self):
        for rel in CLEARS_A_MEMORY_DAEMON:
            with self.subTest(rel=rel):
                launches = [m.group(0) for m in LAUNCH_RE.finditer((ROOT / rel).read_text(encoding="utf-8"))]
                self.assertTrue(launches)
                self.assertEqual([launch for launch in launches if "CARGO_BIN_EXE_velesdb-memory" not in launch], [])

    def test_a_child_that_loses_the_variable_is_refused_wherever_it_starts(self):
        for rel in ("crates/velesdb-cli/tests/new_tests.rs", "crates/velesdb-server/benches/start.rs", "tests/e2e.rs", "benches/b.rs"):
            for body in (
                f'cargo_bin_cmd!("velesdb").env_remove("{VARIABLE}").assert();',
                f'const OFF: &str = "{VARIABLE}"; cmd.env_remove(OFF);',
                'Command::new("target/debug/velesdb").env_clear().spawn();',
                f'cargo_bin_cmd!().env("{VARIABLE}", "0");',
                "isolate(&mut command, home.path());",
            ):
                with self.subTest(rel=rel, body=body):
                    self.assertEqual(len(contract_violations(self.tree({rel: f"fn t() {{ {body} }}\n"}))), 1)

    def test_a_child_that_keeps_the_variable_is_accepted(self):
        for body in (
            'cargo_bin_cmd!("velesdb").arg("--help").assert();',
            f'Command::new(env!("CARGO_BIN_EXE_velesdb-server")).env("{VARIABLE}", "1").spawn();',
            f'Command::new(path).env_clear()\n    .env("PATH", p)\n    .env("{VARIABLE}", "1")\n    .spawn();',
            f'assert_eq!(std::env::var("{VARIABLE}").as_deref(), Ok("1"));',
        ):
            with self.subTest(body=body):
                self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"})), [])


if __name__ == "__main__":
    unittest.main()
