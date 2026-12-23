"""Every process cargo starts runs with the update check off.

`velesdb` and `velesdb-server` send an update check to velesdb.com in a
background thread when they start, in CI as anywhere else (CI only marks
the payload); `VELESDB_NO_UPDATE_CHECK=1` turns it off. A test can start them
in more shapes than a source scan can list (`cargo_bin_cmd!`, a name held in
a constant, a path built to `target/debug/velesdb`, a root `tests/` or
`benches/` file), so the variable has one owner instead: the `[env]` table of
`.cargo/config.toml`, forced, which cargo sets on every process it runs (each
test and bench binary, and every child it starts, inherits it).

This contract holds the owner in place, and behind it, as defense in depth,
refuses what would take the variable away from a child, in test and bench
files and in the unit tests under a crate's `src/` (a `*_tests.rs` or
`tests.rs` file, a `tests/` directory, and what follows a file's
`#[cfg(test)]`), comments left out. A value is "off" as
`crates/velesdb-core/src/update_check/config.rs` reads it: anything but
`0`, `false`, `no` or `off`, in any case. Refused:

* naming the variable other than to set it off (`.env(VAR, "1")`, `"true"`,
  rustfmt's trailing comma, or `VAR=1` in a command line), to read it
  (`env::var(VAR)`), or to bind its name to a `const`, `static` or `let`: an
  `env_remove`, an `unset VAR` in a `sh -c` line, a value the code reads as
  on, set through a bound name too (what an `env` does with the variable is
  judged as `env` reads it, below);
* removing a variable not spelled out as a plain string (`env_remove(name)`,
  `env_remove(concat!(…))`), from a child's command, or from the test's own
  process in a file that starts one;
* starting `env` that empties its environment (`-i`, a cluster holding it
  such as `-iv` or `-0i`, `-` as its first operand, `--ignore-environment`
  or a prefix getopt takes for it such as `--ignore-env`, and `--i` or
  `--ignore`, which an older `env` takes for it; a cluster holding `-0`
  counts, though GNU `env` refuses `-0` beside a program) without the variable set
  off among its `NAME=VALUE` operands; that unsets the variable itself
  (`-u VAR`, `-uVAR`, `-vuVAR`, `--unset=VAR`, in a split string too, or
  through a bound name) or sets it to a value the code reads as on, without
  setting it off after; or that unsets (`-u NAME`, `-uNAME`,
  `--unset=NAME`, a prefix of it) a name it does not spell out: a constant
  of another module, a `format!` placeholder (`format!("--unset={NAME}")`),
  a concatenation (`"--unset=" + NAME`), a shell expansion (`env -u
  "$NAME"`) or a split string's `${NAME}` (`-S "-u ${NAME} velesdb"`).
  `env` is read where a test starts it: named by `Command::new` or duct's
  `cmd!`, as `env`, by a path (`/usr/bin/env`) or through a name bound to
  one, its arguments those of the `cmd!`, each `.arg(…)` and each literal
  list of `.args(…)`, or at the command position of a command line in a
  string literal or a `format!` template (`sh -c "cd /tmp && env - velesdb"`).
  `scripts/tests/env_argv.py` reads the arguments the way GNU `env` does:
  options until the program, wherever they stand (`-v -C /tmp -i`), `--`
  ending them; a split string (`-S`, `--split-string` or a prefix of it,
  attached or the next argument) replaced by the words `env` makes of it
  and read on from there, so a split string inside one is read too; an
  option after the program is the program's (`env velesdb -i`); a string
  literal read with the escapes Rust reads (`"-\\x69"` is `-i`);
* starting `env` with an argument the source does not spell out where an
  option can stand (a binding to anything but a string literal, a
  function's result, `"$OPTS"`, a `format!` placeholder, the list of an
  `.args(…)` held in a variable): it could be
  `-i`, so it is refused, never taken for the program; `--` before it ends
  the options (`env -u RUST_LOG -- bin`);
* clearing a command's environment (`env_clear()`, duct's `full_env(…)`)
  without setting the variable off after the clear and before the next
  `spawn`, `output`, `status`, `assert`, `run`, `start`, `read` or `reader`;
* calling `isolate` (which removes it). Only the update-check wiring tests,
  which point the check at a loopback endpoint they serve, may turn it on,
  through `update_check_support::isolate`.

Named exceptions: the velesdb-memory files that clear a child's environment
start only `velesdb-memory`, and the core configuration reader's unit tests
set and clear the variable in their own process and start none; a test
holds each. The repository's shell scripts that start a binary export the
variable (`SHELL_LAUNCHERS`); a test finds a direct start and a start
through `$VELESDB`.

What it does not read, which the `[env]` owner still covers for every
process cargo starts: a command whose clear and start are read in source
order, not per command value (a clear on one command undone on another
passes); a variable name built at run time other than through
`env_remove`/`remove_var` (`format!`, a lookup table); a program held in a
binding that is not a string literal, or passed through a function; an
environment map handed to `full_env` that holds the variable (refused,
though it keeps it off, unless set again after); a character literal
holding `"` confuses the comment and string reader; a shell script that
starts a binary through another variable; the
arguments of `env` given in another statement than the one that starts it;
a command line held other than in a
string literal or a `format!` template (`concat!`, a concatenation), split
by a line continuation, or run through a shell construct the reader does
not follow (`xargs env`, an alias, a function, `$(…)` holding quotes); a build script
or a non-test helper crate.
"""

from __future__ import annotations

import re
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path

from scripts.tests.env_argv import UNREAD as UNREAD_PART
from scripts.tests.env_argv import EnvRun, argument_regions, built_argv, read_env, shell_argvs, string_texts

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
#: The values `is_falsy` in crates/velesdb-core/src/update_check/config.rs
#: reads as "check on"; any other value of the variable turns it off.
FALSY = frozenset({"0", "false", "no", "off"})
#: The ways a test may name the variable: setting it to a value the code
#: reads as off (on a command, rustfmt's trailing comma included, or as
#: `VAR=<value>` in a command line), reading it, or binding its name to a
#: `const`, `static` or `let`. None takes it from a child.
ENV_CALL_RE = re.compile(r'\.env\(\s*(?P<name>"[^"\\]*"|[A-Za-z_]\w*)\s*,\s*(?P<value>"[^"\\]*"|[^,()]*(?:\([^()]*\))?[^,()]*?)\s*,?\s*\)')
READ_RE = re.compile(r'\benv::var(?:_os)?\(\s*"' + VARIABLE + r'"\s*\)')
ASSIGN_RE = re.compile(r"\b" + VARIABLE + r"=(?P<value>[^\s\"'`;&|)]*)")
BINDING_RE = re.compile(r'\b(?:const|static|let)\s+(?:mut\s+)?(?P<name>[A-Za-z_]\w*)\s*(?::\s*&(?:\'static\s+)?str\s*)?=\s*"(?P<value>[^"\\]*)"\s*;')
NAMED_RE = re.compile(r"\b" + VARIABLE + r"\b")
#: What empties a command's environment: `env_clear`, or duct's `full_env`.
CLEAR_RE = re.compile(r"\.(?:env_clear\(\s*\)|full_env\()")
#: What starts a configured command: the clear must be undone before it.
START_RE = re.compile(r"\.(?:spawn|output|status|assert|run|start|read|reader)\s*\(")
#: A program a test starts, by `Command::new` or duct's `cmd!`: a literal or a bound name.
PROGRAM_RE = re.compile(r'(?:Command::new|\bcmd!)\(\s*(?P<program>"[^"\\]*"|[A-Za-z_]\w*\b(?!\s*!))')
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


def is_off(value: str) -> bool:
    """Whether the code reads a value of the variable as "check off"."""
    return value.lower() not in FALSY


def bindings(code: str) -> "dict[str, str]":
    """The names a file binds to a string literal (`const`, `static`, `let`)."""
    return {m.group("name"): m.group("value") for m in BINDING_RE.finditer(code)}


def _names_variable(name: str, bound: "dict[str, str]") -> bool:
    return name == f'"{VARIABLE}"' or bound.get(name) == VARIABLE


def _sets_off(call: "re.Match[str]") -> bool:
    value = call.group("value")
    return value.startswith('"') and is_off(value.strip('"'))


def _undone_before_start(code: str, clear_end: int, bound: "dict[str, str]") -> bool:
    """Whether the variable is set off after a clear and before the next start."""
    start = START_RE.search(code, clear_end)
    calls = ENV_CALL_RE.finditer(code, clear_end, start.start() if start else len(code))
    return any(_names_variable(call.group("name"), bound) and _sets_off(call) for call in calls)


def _allowed_names(code: str, bound: "dict[str, str]") -> int:
    """How many times a file names the variable in a way that keeps it off."""
    literal_off = [call for call in ENV_CALL_RE.finditer(code) if call.group("name") == f'"{VARIABLE}"' and _sets_off(call)]
    assigned_off = [m for m in ASSIGN_RE.finditer(code) if is_off(m.group("value"))]
    return len(literal_off) + len(READ_RE.findall(code)) + len(assigned_off) + list(bound.values()).count(VARIABLE)


def _naming_violations(rel: str, code: str) -> "list[str]":
    """The variable named other than to set it off or read it, in `code`
    outside the arguments of a built `env` (`env` itself judges those): a
    command line's `env` that unsets it, or sets it to a value that turns
    the check on, names it too, and is judged as `env` by `env_runs`."""
    bound = bindings(code)
    found = [f'{rel}: names {VARIABLE} other than to set it off or read it'] * (len(NAMED_RE.findall(code)) - _allowed_or_judged(code, bound))
    found += [
        f"{rel}: sets {VARIABLE}, through the name {call.group('name')}, to a value that turns the check on"
        for call in ENV_CALL_RE.finditer(code)
        if call.group("name") in bound and _names_variable(call.group("name"), bound) and not _sets_off(call)
    ]
    removals = list(CHILD_REMOVE_RE.finditer(code))
    if LAUNCH_RE.search(code):
        removals += PROCESS_REMOVE_RE.finditer(code)
    found += [f"{rel}: removes a variable it does not name in a plain string" for _ in removals]
    return found


def _allowed_or_judged(code: str, bound: "dict[str, str]") -> int:
    """The names of the variable the naming rule leaves: allowed, or judged as `env` reads them."""
    judged = sum(_judged_by_env(run) for text in string_texts(code) for run in map(read_env, shell_argvs(text)))
    return _allowed_names(code, bound) + judged


def _env_starts(code: str, bound: "dict[str, str]") -> "list[int]":
    """Where `env` is built as a command: `Command::new`, `cmd!`, its path or a bound name."""
    return [
        m.start()
        for m in PROGRAM_RE.finditer(code)
        if bound.get(m.group("program"), m.group("program").strip('"')).rsplit("/", 1)[-1] == "env"
    ]


def _judged_by_env(run: EnvRun) -> int:
    """How many times an `env` of a command line names the variable as a
    word in a way `env_runs` judges: an unset, or a value that turns the check on."""
    unsets = run.unsets.count(VARIABLE) - run.attached.count(VARIABLE)
    return unsets + sum(1 for name, value in run.assigns if name == VARIABLE and not is_off(value))


def outside_env_arguments(code: str, bound: "dict[str, str]") -> str:
    """`code` with the arguments of each `env` it builds blanked: `env` reads them."""
    for at in _env_starts(code, bound):
        for _kind, start, end in argument_regions(_statement(code, at)):
            code = code[: at + start] + re.sub(r"[^\n]", " ", code[at + start : at + end]) + code[at + end :]
    return code


def env_runs(code: str, bound: "dict[str, str]") -> "list[EnvRun]":
    """What each `env` a file starts does: built as a command, or in a command line."""
    built = [read_env(built_argv(_statement(code, at), bound)) for at in _env_starts(code, bound)]
    return built + [read_env(argv) for text in string_texts(code) for argv in shell_argvs(text)]


def _set_to(run: EnvRun) -> "str | None":
    """The value an `env` sets the variable to last, None when it sets none."""
    values = [value for name, value in run.assigns if name == VARIABLE]
    return values[-1] if values else None


def _keeps_off(run: EnvRun) -> bool:
    value = _set_to(run)
    return value is not None and is_off(value)


def _takes_variable(run: EnvRun) -> bool:
    """Whether an `env` unsets the variable or sets it on, and does not set it off after."""
    value = _set_to(run)
    return VARIABLE in run.unsets and value is None or value is not None and not is_off(value)


def _unsets_unread(run: EnvRun) -> bool:
    return any(UNREAD_PART in name for name in run.unsets)


def _clears_not_undone(code: str, bound: "dict[str, str]") -> "list[re.Match[str]]":
    return [m for m in CLEAR_RE.finditer(code) if not _undone_before_start(code, m.end(), bound)]


#: What an `env` a test starts must not do, and how it is refused.
ENV_REFUSALS = (
    (lambda run: run.empties and not _keeps_off(run), f"starts `env -i` without {VARIABLE} set off"),
    (_unsets_unread, "starts `env -u` with a variable it does not name in a plain string"),
    (lambda run: run.unread, "starts `env` with an argument it cannot read where an option can stand; write `--` before it"),
    (_takes_variable, f"starts `env` that unsets {VARIABLE} or sets it on, and does not set it off again"),
)


def _env_refusal(run: EnvRun) -> "str | None":
    """Why one `env` a test starts is refused, the first reason of `ENV_REFUSALS`: one refusal per `env`."""
    return next((message for refuses, message in ENV_REFUSALS if refuses(run)), None)


def _environment_violations(rel: str, code: str) -> "list[str]":
    """A child started with an emptied environment that does not get the variable back."""
    bound = bindings(code)
    found = [f"{rel}: {why}" for why in map(_env_refusal, env_runs(code, bound)) if why]
    if rel not in CLEARS_A_MEMORY_DAEMON:
        found += [f"{rel}: clears the environment without setting {VARIABLE} again before the start" for _ in _clears_not_undone(code, bound)]
    return found


def file_violations(rel: str, text: str) -> "list[str]":
    """Each place a test or bench file takes the variable away from a child."""
    code = without_comments(test_code(rel, text))
    found = [] if rel in IN_PROCESS_READER_TESTS else _naming_violations(rel, outside_env_arguments(code, bindings(code)))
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
                # Binds the name (allowed), and removes a name it does not spell out.
                (f'const OFF: &str = "{VARIABLE}"; cmd.env_remove(OFF);', 1),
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

    def test_the_forms_review_r10_found_unread_are_refused(self):
        # (review r10 L1) Each empties a child's environment, and none was read.
        for body in (
            'Command::new("/usr/bin/env").arg("-i").arg(bin).spawn();',
            'let e = "env";\nCommand::new(e).arg("-i").arg(bin).spawn();',
            'Command::new("sh").arg("-c").arg("env - velesdb repl").spawn();',
            'Command::new("sh").args(["-c", "env -iv velesdb repl"]).spawn();',
            'duct::cmd!("env", "-i", bin).run().unwrap();',
            'cmd!("/usr/bin/env", "--ignore-environment", bin).run().unwrap();',
            "duct::cmd!(bin).full_env(vars).run().unwrap();",
            f'const OFF: &str = "{VARIABLE}";\nCommand::new(bin).env(OFF, "0").spawn();',
            f'cmd.env("{VARIABLE}", "off");',
        ):
            with self.subTest(body=body):
                self.assertEqual(len(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"}))), 1)

    def test_the_forms_review_r11_found_unread_are_refused(self):
        # (review r11 N4) `env` takes the variable away through a getopt
        # prefix of --ignore-environment, a cluster holding -0, or -u given a
        # name that is not a plain string.
        for body in (
            'Command::new("env").args(["--ignore-env", bin]).spawn();',
            'Command::new("env").arg("--i").arg(bin).spawn();',
            'Command::new("env").args(["-0i", bin]).spawn();',
            'Command::new("sh").args(["-c", "env -0i velesdb repl"]).spawn();',
            'Command::new("sh").args(["-c", "env --ignore-env velesdb repl"]).spawn();',
            'Command::new("env").args(["-u", update_check::NO_CHECK, bin]).spawn();',
            'Command::new("env").arg("-u").arg(NAME).arg(bin).spawn();',
            'duct::cmd!("env", "--unset", NAME, bin).run().unwrap();',
        ):
            with self.subTest(body=body):
                self.assertEqual(len(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"}))), 1)

    def test_the_forms_review_r12_found_unread_are_refused(self):
        # (review r12 N3) `env -S` splits a string into its own arguments, so
        # an emptying flag or an unset of an expanded name can sit inside it;
        # `--unset=` takes the name in the same word.
        for body in (
            'Command::new("env").args(["-S", "-i velesdb repl"]).spawn();',
            'Command::new("env").args(["--split-string=-iv velesdb repl"]).spawn();',
            'Command::new("env").arg("--split").arg("--ignore-environment velesdb").spawn();',
            'Command::new("env").args(["-S", "-u ${NAME} velesdb repl"]).spawn();',
            'Command::new("sh").args(["-c", "env -S \'-i velesdb repl\'"]).spawn();',
            'Command::new("env").args([format!("--unset={NAME}"), bin]).spawn();',
            'Command::new("env").arg(String::from("--unset=") + NAME).arg(bin).spawn();',
        ):
            with self.subTest(body=body):
                self.assertEqual(len(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"}))), 1)

    def test_the_split_and_unset_forms_that_keep_the_variable_are_accepted(self):
        for body in (
            'Command::new("env").args(["--unset=RUST_LOG", "--", bin]).spawn();',
            'Command::new("env").args(["-S", "velesdb repl"]).spawn();',
            f'Command::new("env").args(["-S", "-i {VARIABLE}=1 velesdb repl"]).spawn();',
        ):
            with self.subTest(body=body):
                self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"})), [])

    def test_the_forms_review_r13_found_misread_are_refused(self):
        # (review r13 L3) `env` reads options until its program, wherever they
        # stand and however they are built: a split string inside a split
        # string, an option after another, a command line built by `format!`.
        for body in (
            'Command::new("env").args(["-S", "-S \'-i velesdb repl\'"]).spawn();',
            'Command::new("env").args(["-v", "-C", "/tmp", "-i", bin]).spawn();',
            'Command::new("sh").args(["-c", "env -v -i velesdb repl"]).spawn();',
            'Command::new("sh").args(["-c", "cd /tmp && env -C /tmp --ignore-environment velesdb"]).spawn();',
            'Command::new("sh").args(["-c", "env -- - velesdb"]).spawn();',
            'Command::new("sh").args(["-c", &format!("env -i {bin} repl")]).spawn();',
            'Command::new("sh").args(["-c", &format!("env -u {} {bin}", NAME)]).spawn();',
            'Command::new("env").args([format!("-0u{NAME}"), bin]).spawn();',
            'Command::new("env").args(["-S", "-v -S\'-i\' velesdb"]).spawn();',
            'cmd!("env", "-uRUST_LOG", "-i", bin).run().unwrap();',
        ):
            with self.subTest(body=body):
                self.assertEqual(len(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"}))), 1)

    def test_an_option_after_the_program_is_the_programs(self):
        # (review r13 L3) The first operand is the program; what follows is its.
        for body in (
            'Command::new("env").args(["velesdb", "-i"]).spawn();',
            'Command::new("env").args(["--", bin, "-i"]).spawn();',
            'Command::new("env").args(["RUST_LOG=debug", bin, "--ignore-environment"]).spawn();',
            'cmd!("env", "--", bin, "-u", NAME).run().unwrap();',
            'Command::new("sh").args(["-c", "env velesdb -i repl"]).spawn();',
            'Command::new("env").args(["-S", "velesdb -i repl"]).spawn();',
            'Command::new("env").args(["--", "-i", bin]).spawn();',
        ):
            with self.subTest(body=body):
                self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"})), [])

    def test_every_spelling_of_an_unset_of_the_variable_is_refused_once(self):
        # (review r14 L2) An attached `-uVAR` was read by no rule: the naming
        # rule looks for the name as a word of its own. `env` itself is the
        # one reader of what it unsets.
        for body in (
            f'Command::new("env").args(["-u{VARIABLE}", bin]).spawn();',
            f'Command::new("env").args(["-vu{VARIABLE}", bin]).spawn();',
            f'Command::new("env").args(["-S", "-u{VARIABLE} velesdb"]).spawn();',
            f'cmd!("env", "-u{VARIABLE}", bin).run().unwrap();',
            f'Command::new("sh").args(["-c", "env -u{VARIABLE} velesdb"]).spawn();',
            f'Command::new("env").args(["-u", "{VARIABLE}", bin]).spawn();',
            f'Command::new("env").args(["--unset={VARIABLE}", bin]).spawn();',
            f'Command::new("sh").args(["-c", "env --unset {VARIABLE} velesdb"]).spawn();',
            f'const N: &str = "{VARIABLE}";\nCommand::new("env").args(["-u", N, bin]).spawn();',
            f'Command::new("env").args(["{VARIABLE}=0", bin]).spawn();',
            f'Command::new("sh").args(["-c", "env {VARIABLE}=no velesdb"]).spawn();',
        ):
            with self.subTest(body=body):
                self.assertEqual(len(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"}))), 1)

    def test_an_unset_of_the_variable_set_off_again_is_accepted(self):
        for body in (
            f'Command::new("env").args(["-u{VARIABLE}", "{VARIABLE}=1", bin]).spawn();',
            f'Command::new("env").args(["-u", "{VARIABLE}", "{VARIABLE}=1", bin]).spawn();',
            f'Command::new("sh").args(["-c", "env -u {VARIABLE} {VARIABLE}=1 velesdb"]).spawn();',
            f'cmd!("env", "-i", "-u{VARIABLE}", "{VARIABLE}=true", bin).run().unwrap();',
        ):
            with self.subTest(body=body):
                self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"})), [])

    def test_an_argument_it_cannot_read_where_an_option_can_stand_is_refused(self):
        # (review r14 nit b) `bin` could hold `-i`: fail closed, never take it
        # for the program. `--` before it ends the options.
        for body in (
            'Command::new("env").args([bin, "-i"]).spawn();',
            'Command::new("env").args(["-u", "RUST_LOG", bin]).spawn();',
            'cmd!("env", bin, "-u", NAME).run().unwrap();',
            'Command::new("env").arg(format!("-{opt}")).arg("velesdb").spawn();',
            'Command::new("env").args(["-S", "${OPTS} velesdb"]).spawn();',
            'Command::new("sh").args(["-c", "env \\"$OPTS\\" velesdb"]).spawn();',
            # The list of `.args(…)` held in a variable: its items are unread.
            'Command::new("env").args(opts).arg("velesdb").spawn();',
        ):
            with self.subTest(body=body):
                found = contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"}))
                self.assertEqual(len(found), 1, found)
                self.assertIn("an argument it cannot read where an option can stand", found[0])

    def test_a_rust_escape_is_read_as_rust_reads_it(self):
        # (review r14 nit b) `\x69` is `i`, `\u{69}` too, and a backslash at
        # the end of a line continues the string past the next line's indent.
        refused = (
            'Command::new("env").args(["-\\x69", "velesdb"]).spawn();',
            'Command::new("env").args(["-\\u{69}", "velesdb"]).spawn();',
            'Command::new("env").args(["-\\\n        i", "velesdb"]).spawn();',
            f'Command::new("env").args(["-u\\x{ord(VARIABLE[0]):x}{VARIABLE[1:]}", "velesdb"]).spawn();',
        )
        for body in refused:
            with self.subTest(body=body):
                found = contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"}))
                self.assertEqual(len(found), 1, found)
                self.assertNotIn("cannot read", found[0])
                self.assertNotIn("does not name", found[0])
        kept = f'Command::new("env").args(["-\\x69", "{VARIABLE}=\\u{{31}}", "velesdb"]).spawn();'
        self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {kept} }}\n"})), [])

    def test_a_name_the_shell_expands_is_not_spelled_out(self):
        for body in (
            'Command::new("sh").args(["-c", "env -u \\"$NAME\\" velesdb"]).spawn();',
            'Command::new("sh").args(["-c", "exec env --unset=$NAME velesdb"]).spawn();',
            'Command::new("sh").arg("-c").arg(r#"true; /usr/bin/env -iv velesdb"#).spawn();',
        ):
            with self.subTest(body=body):
                self.assertEqual(len(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"}))), 1)

    def test_a_macro_named_env_starts_no_env(self):
        body = 'Command::new(env!("CARGO_BIN_EXE_velesdb")).args(["-i", "repl"]).spawn();'
        self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"})), [])

    def test_one_function_reads_the_argv_of_env(self):
        from scripts.tests.env_argv import read_env

        for argv, empties, program in (
            (["-i", "velesdb"], True, "velesdb"),
            (["-v", "-0", "-i", "velesdb"], True, "velesdb"),
            (["velesdb", "-i"], False, "velesdb"),
            (["-S", "-S '-i velesdb'"], True, "velesdb"),
            (["-", "velesdb"], True, "velesdb"),
            (["--", "-", "velesdb"], True, "velesdb"),
            (["--", "-i", "velesdb"], False, "-i"),
            (["FOO=1", "-i"], False, "-i"),
            (["--ignore-e", "-uX", "velesdb"], True, "velesdb"),
            (["-S", "#-i velesdb"], False, None),
        ):
            with self.subTest(argv=argv):
                run = read_env(argv)
                self.assertEqual((run.empties, run.program), (empties, program))

    def test_the_contract_names_the_split_string_and_the_attached_unset(self):
        doc = " ".join(__doc__.split())
        self.assertIn("`-S`", doc)
        self.assertIn("`--unset=NAME`", doc)

    def test_the_env_forms_that_keep_the_variable_are_accepted(self):
        for body in (
            'Command::new("env").args(["-u", "RUST_LOG", "--", bin]).spawn();',
            'Command::new("env").args(["--ignore-signal", "velesdb"]).spawn();',
            'Command::new("env").args(["-0", "--", bin]).spawn();',
            'Command::new(bin).arg("-u").arg(name).spawn();',
        ):
            with self.subTest(body=body):
                self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"})), [])

    def test_the_forms_review_r10_refused_wrongly_are_accepted(self):
        # (review r10 L1) Each keeps the check off, as the code reads the value.
        for body in (
            f'cargo_bin_cmd!("velesdb")\n    .env(\n        "{VARIABLE}",\n        "1",\n    )\n    .assert();',
            f'cmd.env("{VARIABLE}", "true").spawn();',
            f'const OFF: &str = "{VARIABLE}";\nCommand::new(bin).env(OFF, "1").spawn();',
            f'Command::new(path).env_clear()\n    .env(\n        "{VARIABLE}",\n        "true",\n    )\n    .spawn();',
            f'Command::new("/usr/bin/env").args(["-i", "{VARIABLE}=1", bin]).spawn();',
            f'duct::cmd!(bin).full_env(vars).env("{VARIABLE}", "1").run().unwrap();',
        ):
            with self.subTest(body=body):
                self.assertEqual(contract_violations(self.tree({"crates/velesdb-cli/tests/t.rs": f"fn t() {{ {body} }}\n"})), [])

    def test_the_contract_says_it_is_defense_in_depth(self):
        self.assertIn("defense in depth", " ".join(__doc__.split()))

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
