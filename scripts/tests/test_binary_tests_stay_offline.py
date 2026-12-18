"""Every process cargo starts runs with the update check off.

`velesdb` and `velesdb-server` send an update check to velesdb.com in a
background thread when they start, in CI as anywhere else (CI only marks
the payload); `VELESDB_NO_UPDATE_CHECK=1` turns it off. A test can start them
in more shapes than a source scan can list (`cargo_bin_cmd!`, a name held in
a constant, a path built to `target/debug/velesdb`, a root `tests/` or
`benches/` file), so the variable has one owner instead: the `[env]` table of
`.cargo/config.toml`, forced, which cargo sets on every process it runs (each
test and bench binary, and every child it starts, inherits it).

This contract holds the owner in place and refuses what would take it away
from a child, in test and bench files and in the unit tests under a crate's
`src/` (a `*_tests.rs` or `tests.rs` file, a `tests/` directory, and what
follows a file's `#[cfg(test)]`), comments left out:

* naming the variable other than to set it to "1" (`.env(VAR, "1")`, or
  `VAR=1` in a command line) or to read it (`env::var(VAR)`): an
  `env_remove`, an `unset VAR` in a `sh -c` line, `env -u VAR`;
* removing a variable not spelled out as a plain string (`env_remove(name)`,
  `env_remove(concat!(…))`), from a child's command, or from the test's own
  process in a file that starts one;
* `env -i`, built as a command or in a command line, without `VAR=1` in the
  same statement;
* clearing a command's environment without setting the variable to "1"
  after the clear and before the next `spawn`, `output`, `status` or
  `assert`;
* calling `isolate` (which removes it). Only the update-check wiring tests,
  which point the check at a loopback endpoint they serve, may turn it on,
  through `update_check_support::isolate`.

Named exceptions: the velesdb-memory files that clear a child's environment
start only `velesdb-memory`, and the core configuration reader's unit tests
set and clear the variable in their own process and start none; a test
holds each. The repository's shell scripts that start a binary export the
variable (`SHELL_LAUNCHERS`); a test finds a direct start and a start
through `$VELESDB`.

What it does not read: a command whose clear and start are read in source
order, not per command value (a clear on one command undone on another
passes); a variable name built at run time other than through
`env_remove`/`remove_var` (`format!`, a lookup table); a character literal
holding `"` confuses the comment and string reader; a shell script that
starts a binary through another variable.
"""

from __future__ import annotations

import re
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
VARIABLE = "VELESDB_NO_UPDATE_CHECK"
#: Where test and bench code lives, in the crates and at the root, and the
#: unit tests under a crate's src/ (`test_code` keeps their test part).
SOURCES = (
    "crates/*/tests/**/*.rs",
    "crates/*/benches/**/*.rs",
    "tests/**/*.rs",
    "benches/**/*.rs",
    "crates/*/src/**/*.rs",
)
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
#: Unit tests of the configuration reader: they set and clear the variable
#: in their own process, and start no process (a test holds it).
IN_PROCESS_READER_TESTS = (
    "crates/velesdb-core/src/update_check/config_tests.rs",
    "crates/velesdb-core/src/update_check/check_tests.rs",
)
#: The repository's shell scripts that start `velesdb` or `velesdb-server`:
#: each exports the variable. `shell_launchers` finds a direct start.
SHELL_LAUNCHERS = ("demos/cli-demo.sh", "scripts/dx-timing/scenario_server.sh")
LAUNCH_RE = re.compile(r"Command::new\(([^)]*\)?)\)|cargo_bin(?:_cmd)?!?\(([^)]*)\)")
#: The ways a test may name the variable: setting it to "1" (on a command, or
#: as `VAR=1` in a command line), or reading it. Neither takes it from a child.
SET_OFF_RE = re.compile(r'\.env\(\s*"' + VARIABLE + r'"\s*,\s*"1"\s*\)')
READ_RE = re.compile(r'\benv::var(?:_os)?\(\s*"' + VARIABLE + r'"\s*\)')
ASSIGN_RE = re.compile(r"\b" + VARIABLE + r"=1\b")
NAMED_RE = re.compile(r"\b" + VARIABLE + r"\b")
CLEAR_RE = re.compile(r"\.env_clear\(\s*\)")
#: What starts a configured command: the clear must be undone before it.
START_RE = re.compile(r"\.(?:spawn|output|status|assert)\s*\(")
#: `env -i`, as a command a test builds or in a command line it runs.
IGNORE_ENV_RE = re.compile(r'Command::new\(\s*"env"\s*\)[^;]*?"(?:-i|--ignore-environment|-)"|\benv\s+(?:-i|--ignore-environment)\b')
#: A removal whose argument is not a plain string: what it removes cannot be
#: read. From a child's command always; from the test's own process where the
#: file starts a process (`LAUNCH_RE`), which then inherits the removal.
UNREAD = r'\(\s*(?!"[^"\\]*"\s*\))'
CHILD_REMOVE_RE = re.compile(r"\.env_remove" + UNREAD)
PROCESS_REMOVE_RE = re.compile(r"\bremove_var" + UNREAD)
ISOLATE_RE = re.compile(r"\bisolate\s*\(")
#: A character literal, a string, or a comment, as Rust writes them.
LEXEME_RE = re.compile(r"'(?:\\.|[^'\\\n])'|\"(?:\\.|[^\"\\])*\"|//[^\n]*|/\*.*?\*/", re.S)
STRING_OR_END_RE = re.compile(r'"(?:\\.|[^"\\])*"|;')
UNIT_TEST_FILE_RE = re.compile(r"(?:^|/)(?:tests\.rs|\w+_tests\.rs)$|(?:^|/)tests/")
SHELL_START_RE = re.compile(r'(?m)^\s*(?:exec\s+)?(?:\S*/)?velesdb(?:-server)?(?:\s|$)|"\$\{?VELESDB(?:_SERVER)?\}?"')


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


def without_comments(text: str) -> str:
    """`text` with each comment blanked, its offsets and strings kept."""
    return LEXEME_RE.sub(lambda m: m.group(0) if m.group(0)[0] in "'\"" else re.sub(r"[^\n]", " ", m.group(0)), text)


def test_code(rel: str, text: str) -> str:
    """The part of a file that is test code: a tests/ or benches/ file whole,
    a unit-test file under src/ whole, else what follows its `#[cfg(test)]`."""
    if "/src/" not in rel or UNIT_TEST_FILE_RE.search(rel.split("/src/", 1)[1]):
        return text
    start = text.find("#[cfg(test)]")
    return "" if start == -1 else " " * start + text[start:]


def _statement(code: str, start: int) -> str:
    """The statement from `start` to its `;`, a `;` inside a string not ending it."""
    for m in STRING_OR_END_RE.finditer(code, start):
        if m.group(0) == ";":
            return code[start : m.start()]
    return code[start:]


def _undone_before_start(code: str, clear_end: int) -> bool:
    """Whether the variable is set to "1" after a clear and before the next start."""
    start = START_RE.search(code, clear_end)
    return SET_OFF_RE.search(code, clear_end, start.start() if start else len(code)) is not None


def _naming_violations(rel: str, code: str) -> "list[str]":
    allowed = sum(len(pattern.findall(code)) for pattern in (SET_OFF_RE, READ_RE, ASSIGN_RE))
    found = [f'{rel}: names {VARIABLE} other than to set it to "1" or read it'] * (len(NAMED_RE.findall(code)) - allowed)
    removals = list(CHILD_REMOVE_RE.finditer(code))
    if LAUNCH_RE.search(code):
        removals += PROCESS_REMOVE_RE.finditer(code)
    found += [f"{rel}: removes a variable it does not name in a plain string" for _ in removals]
    return found


def _environment_violations(rel: str, code: str) -> "list[str]":
    """A child started with an emptied environment that does not get the variable back."""
    found = [f"{rel}: starts `env -i` without {VARIABLE}=1" for m in IGNORE_ENV_RE.finditer(code) if not ASSIGN_RE.search(_statement(code, m.start()))]
    if rel not in CLEARS_A_MEMORY_DAEMON:
        found += [f"{rel}: clears the environment without setting {VARIABLE} again before the start" for m in CLEAR_RE.finditer(code) if not _undone_before_start(code, m.end())]
    return found


def file_violations(rel: str, text: str) -> "list[str]":
    """Each place a test or bench file takes the variable away from a child."""
    code = without_comments(test_code(rel, text))
    found = [] if rel in IN_PROCESS_READER_TESTS else _naming_violations(rel, code)
    found += _environment_violations(rel, code)
    if rel not in LOOPBACK_TESTS:
        found += [f"{rel}: calls isolate, which turns the update check on; only {', '.join(LOOPBACK_TESTS)} serve its loopback endpoint" for _ in ISOLATE_RE.finditer(code)]
    return found


def contract_violations(root: Path) -> "list[str]":
    violations = owner_violations(root)
    for path in sorted({p for pattern in SOURCES for p in root.glob(pattern)}):
        rel = path.relative_to(root).as_posix()
        if rel != SUPPORT:
            violations += file_violations(rel, path.read_text(encoding="utf-8"))
    return violations


def shell_launchers(root: Path) -> "list[str]":
    """The tracked shell scripts that start `velesdb` or `velesdb-server` directly or through `$VELESDB`."""
    tracked = subprocess.run(["git", "-C", str(root), "ls-files", "*.sh"], capture_output=True, text=True, check=True).stdout.split()
    return [rel for rel in tracked if SHELL_START_RE.search((root / rel).read_text(encoding="utf-8"))]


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
            for body, count in (
                (f'cargo_bin_cmd!("velesdb").env_remove("{VARIABLE}").assert();', 1),
                # Names the variable, and removes a name it does not spell out.
                (f'const OFF: &str = "{VARIABLE}"; cmd.env_remove(OFF);', 2),
                ('Command::new("target/debug/velesdb").env_clear().spawn();', 1),
                (f'cargo_bin_cmd!().env("{VARIABLE}", "0");', 1),
                ("isolate(&mut command, home.path());", 1),
            ):
                with self.subTest(rel=rel, body=body):
                    self.assertEqual(len(contract_violations(self.tree({rel: f"fn t() {{ {body} }}\n"}))), count)

    def test_a_child_that_keeps_the_variable_is_accepted(self):
        for body in (
            'cargo_bin_cmd!("velesdb").arg("--help").assert();',
            f'Command::new(env!("CARGO_BIN_EXE_velesdb-server")).env("{VARIABLE}", "1").spawn();',
            f'Command::new(path).env_clear()\n    .env("PATH", p)\n    .env("{VARIABLE}", "1")\n    .spawn();',
            f'assert_eq!(std::env::var("{VARIABLE}").as_deref(), Ok("1"));',
        ):
            with self.subTest(body=body):
                self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"})), [])


    def test_the_forms_review_r9_found_unread_are_refused(self):
        # (review r9 L-c) Each takes the variable from a child, and none was read.
        for body in (
            'Command::new("env").arg("-i").arg(bin).spawn();',
            'Command::new("env").args(["--ignore-environment", "PATH=/usr/bin", bin]).spawn();',
            f'Command::new("sh").arg("-c").arg("unset {VARIABLE}; velesdb repl").spawn();',
            'cmd.env_remove(concat!("VELESDB_NO_", "UPDATE_CHECK"));',
            "for name in names { cmd.env_remove(name); }",
            'std::env::remove_var(concat!("VELESDB_NO_", "UPDATE_CHECK")); cargo_bin_cmd!().assert();',
        ):
            with self.subTest(body=body):
                self.assertEqual(len(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"}))), 1)

    def test_the_unit_tests_under_src_are_read(self):
        off = f'#[cfg(test)]\nmod tests {{ fn t() {{ cmd.env_remove("{VARIABLE}"); }} }}\n'
        for rel, text in (
            ("crates/velesdb-cli/src/repl.rs", f'fn product() {{ lookup("{VARIABLE}"); }}\n' + off),
            ("crates/velesdb-server/src/serve_tests.rs", off),
            ("crates/velesdb-core/src/update_check/tests/mod.rs", off),
        ):
            with self.subTest(rel=rel):
                self.assertEqual(len(contract_violations(self.tree({rel: text}))), 1)
        product = f'fn product() {{ lookup("{VARIABLE}"); }}\n'
        self.assertEqual(contract_violations(self.tree({"crates/velesdb-core/src/update_check/config.rs": product})), [])

    def test_a_clear_then_a_set_in_another_statement_is_accepted(self):
        for body in (
            f'let mut cmd = Command::new(bin);\ncmd.env_clear();\ncmd.env("{VARIABLE}", "1");\ncmd.spawn();',
            f'cmd.env_clear();\n// the variable again, before the start\ncmd.env("PATH", p).env("{VARIABLE}", "1");\ncmd.output();',
        ):
            with self.subTest(body=body):
                self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"})), [])
        late = f'cmd.env_clear();\ncmd.spawn();\ncmd.env("{VARIABLE}", "1");'
        self.assertEqual(len(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {late} }}\n"}))), 1)

    def test_a_comment_that_names_the_variable_is_no_use_of_it(self):
        body = f"// cargo runs this with {VARIABLE}=1\n/* {VARIABLE} */ cargo_bin_cmd!().assert();"
        self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"})), [])

    def test_the_in_process_reader_tests_start_no_process(self):
        for rel in IN_PROCESS_READER_TESTS:
            with self.subTest(rel=rel):
                self.assertNotRegex((ROOT / rel).read_text(encoding="utf-8"), r"Command::|std::process|cargo_bin")

    def test_every_shell_script_that_starts_a_binary_turns_the_check_off(self):
        for rel in SHELL_LAUNCHERS:
            with self.subTest(rel=rel):
                self.assertRegex((ROOT / rel).read_text(encoding="utf-8"), rf"(?m)^export {VARIABLE}=1\b")
        self.assertEqual(sorted(set(shell_launchers(ROOT)) - set(SHELL_LAUNCHERS)), [])


if __name__ == "__main__":
    unittest.main()
