"""Every loom test file of the workspace is one a CI loom command runs.

A fixed count of CI loom commands let a new loom suite land unrun, or an old
one be dropped while another was added. The rule is positive instead: each
tracked loom test file is selected by a `cargo test` the quality-deep loom job
runs, by its integration target (`--test`) or by a name filter on its module.

The rule is exact, not a guess from strings: a file's module is the one rustc mounts
it at, following `mod` declarations and `#[path]` from the crate's lib.rs; the
command must name the file's package with `-p`, set `--cfg loom` in RUSTFLAGS and
enable the `loom` feature; and nothing but a thread count may follow `--`, since
`--exact`, `--skip` and further filters change what runs.
"""

from __future__ import annotations

import re
import shlex
import tempfile
import unittest
from dataclasses import dataclass, field
from functools import cache
from pathlib import Path

from scripts.tests.ci_toolchain_docker import _tracked
from scripts.tests.ci_toolchain_fixture import _ci_loom_commands
from scripts.tests.ci_toolchain_workflow import REPO_ROOT

INTEGRATION = shlex.split("RUSTFLAGS='--cfg loom' cargo test --features loom,persistence -p velesdb-core "
                          "--test loom_tests -- --test-threads=1")
BY_NAME = shlex.split("RUSTFLAGS='--cfg loom' cargo test --features loom,persistence -p velesdb-core "
                      "storage::loom -- --test-threads=1")

ENV_ASSIGNMENT = re.compile(r"[A-Za-z_]\w*=")
# libtest options that change what runs (`--exact`, `--skip`, `--ignored`, a second filter...)
# are refused: only the thread count may follow `--`.
AFTER_SEPARATOR = re.compile(r"--test-threads=[1-9]\d*")
VALUE_OPTIONS = {"-p": "package", "--package": "package", "-F": "features", "--features": "features",
                 "--test": "targets"}


@dataclass
class LoomRun:
    """What a `cargo test` command line asks cargo for, as far as loom coverage is concerned."""

    env: dict[str, str] = field(default_factory=dict)
    package: list[str] = field(default_factory=list)
    features: list[str] = field(default_factory=list)
    targets: list[str] = field(default_factory=list)
    lib: bool = False
    filters: list[str] = field(default_factory=list)

    def has_loom_cfg(self) -> bool:
        flags = self.env.get("RUSTFLAGS", "").split()
        return "--cfg=loom" in flags or any(a == "--cfg" and b == "loom" for a, b in zip(flags, flags[1:]))

    def has_loom_feature(self) -> bool:
        return "loom" in {name for value in self.features for name in re.split(r"[,\s]+", value)}

    def runs_lib(self) -> bool:
        return self.lib or not self.targets


def _split_option(token: str) -> tuple[str, str | None]:
    name, equals, value = token.partition("=")
    return (name, value) if equals and name.startswith("--") else (token, None)


def _read_cargo_args(run: LoomRun, tokens: list[str]) -> bool:
    """Fill `run` from the arguments between `cargo test` and `--`; False on one the rule cannot vouch for."""
    rest = iter(tokens)
    for token in rest:
        name, value = _split_option(token)
        if name in VALUE_OPTIONS:
            getattr(run, VALUE_OPTIONS[name]).append(value if value is not None else next(rest, ""))
        elif token == "--lib":
            run.lib = True
        elif token.startswith("-"):
            return False
        else:
            run.filters.append(token)
    return len(run.filters) <= 1


def parse_loom_run(command: list[str]) -> LoomRun | None:
    """The run a loom command line asks for, or None when the rule cannot vouch for what it runs.

    Leading `NAME=value` tokens are its environment (a later one wins, as in a shell). Only
    `cargo test` is read; an unknown cargo option, a second test name, or anything after `--` but
    a thread count makes the command vouch for nothing.
    """
    run, position = LoomRun(), 0
    while position < len(command) and ENV_ASSIGNMENT.match(command[position]):
        key, _, value = command[position].partition("=")
        run.env[key], position = value, position + 1
    if command[position:position + 2] != ["cargo", "test"]:
        return None
    args = command[position + 2:]
    separator = args.index("--") if "--" in args else len(args)
    if not all(AFTER_SEPARATOR.fullmatch(token) for token in args[separator + 1:]):
        return None
    return run if _read_cargo_args(run, args[:separator]) else None


TOKEN = re.compile(r"""
      (?P<comment>//[^\n]*)
    | (?P<block>/\*)
    | (?<!\w)(?P<raw>b?r(?P<hashes>\#*)")
    | (?<!\w)(?P<string>b?"(?:\\.|[^"\\])*")
    | (?<!\w)(?P<char>b?'(?:\\.|[^'\\\n])')
    | (?P<path>\#\[\s*path\s*=\s*"(?P<path_value>[^"]*)"\s*\])
    | (?P<module>(?<!\w)mod\s+(?:r\#)?(?P<name>\w+)\s*(?P<end>[;{]))
    | (?P<open>\{)
    | (?P<close>\})
""", re.VERBOSE | re.DOTALL)


def _block_comment_end(text: str, start: int) -> int:
    """Where the (nestable) block comment opening at `start` ends."""
    depth, position = 0, start
    while position < len(text):
        if text.startswith("/*", position):
            depth, position = depth + 1, position + 2
        elif text.startswith("*/", position):
            depth, position = depth - 1, position + 2
            if depth == 0:
                return position
        else:
            position += 1
    return position


def _skip(text: str, match: re.Match[str]) -> int:
    """Where scanning resumes after a comment, a string or a character literal."""
    if match["block"]:
        return _block_comment_end(text, match.start())
    if match["raw"]:
        end = text.find('"' + match["hashes"], match.end())
        return len(text) if end < 0 else end + 1 + len(match["hashes"])
    return match.end()


def _scan(text: str):
    """The `#[path]`, `mod`, `{` and `}` tokens of Rust source, past comments and literals."""
    position = 0
    while match := TOKEN.search(text, position):
        position = _skip(text, match)
        if match["path"] or match["module"] or match["open"] or match["close"]:
            yield match


def _track_scope(scopes: list[str | None], match: re.Match[str]) -> None:
    """Enter an inline module or another block at `{`, leave it at `}`."""
    if match["module"] and match["end"] == "{":
        scopes.append(match["name"])
    elif match["open"]:
        scopes.append(None)
    elif match["close"] and scopes:
        scopes.pop()


def out_of_line_modules(text: str) -> list[tuple[list[str], str, str | None]]:
    """Each `mod name;` of a source file: its enclosing inline modules, its name, its `#[path]`.

    A declaration inside a function body or any other non-module block is not one rustc loads.
    """
    found, scopes, path = [], [], None
    for match in _scan(text):
        if match["path"]:
            path = match["path_value"]
            continue
        if match["module"] and match["end"] == ";" and None not in scopes:
            found.append(([*scopes], match["name"], path))
        _track_scope(scopes, match)
        path = None if match["module"] else path
    return found


def _module_file(source: Path, owns_dir: bool, inline: list[str], name: str, path: str | None) -> Path | None:
    """The file `mod name;` loads, by the Rust reference's rules for mod-rs and non-mod-rs files."""
    base = source.parent if owns_dir else source.parent / source.stem
    if path is not None:
        return (source.parent if not inline else base.joinpath(*inline)) / path
    directory = base.joinpath(*inline)
    candidates = [directory / f"{name}.rs", directory / name / "mod.rs"]
    return next((candidate for candidate in candidates if candidate.is_file()), None)


@cache
def module_paths(crate: Path) -> dict[Path, str]:
    """Every source file of a crate's library mounted through `mod` declarations, by its module path."""
    root = crate / "src" / "lib.rs"
    paths, pending = {}, [(root, "", True)]
    while pending:
        source, module, owns_dir = pending.pop()
        if source in paths or not source.is_file():
            continue
        paths[source] = module
        for inline, name, path in out_of_line_modules(source.read_text(encoding="utf-8")):
            child = _module_file(source, owns_dir, inline, name, path)
            if child is not None:
                child_owns_dir = path is not None or child.name == "mod.rs"
                pending.append((child.resolve(), "::".join(filter(None, [module, *inline, name])), child_owns_dir))
    return paths


@cache
def package_name(crate: Path) -> str:
    """The `[package] name` of a crate's manifest."""
    manifest = (crate / "Cargo.toml").read_text(encoding="utf-8")
    package = manifest.partition("[package]")[2]
    return re.search(r'^name\s*=\s*"([^"]+)"', package, re.MULTILINE)[1]


def _loom_run_for(command: list[str], crate: Path) -> LoomRun | None:
    """The run of a command that builds `crate`'s package with the loom cfg and feature, else None."""
    run = parse_loom_run(command)
    vouched = (run is not None and run.has_loom_cfg() and run.has_loom_feature()
               and run.package == [package_name(crate)])
    return run if vouched else None


def selects(command: list[str], path: str) -> bool:
    """Whether a loom command runs every test of the loom test file at `path` (repository-relative)."""
    crates, crate_name, *rest = Path(path).parts
    crate = REPO_ROOT / crates / crate_name
    run = _loom_run_for(command, crate)
    if run is None:
        return False
    if rest[0] == "tests":
        return Path(rest[1]).stem in run.targets and not run.filters
    module = module_paths(crate.resolve()).get((REPO_ROOT / path).resolve())
    return module is not None and run.runs_lib() and all(name in module for name in run.filters)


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
        self.assertTrue(selects(INTEGRATION, "crates/velesdb-core/tests/loom_tests.rs"))
        self.assertFalse(selects(INTEGRATION, "crates/velesdb-core/src/storage/loom_tests.rs"))
        self.assertTrue(selects(BY_NAME, "crates/velesdb-core/src/storage/loom_tests.rs"))
        self.assertFalse(selects(BY_NAME, "crates/velesdb-core/tests/loom_tests.rs"))


STORAGE = "crates/velesdb-core/src/storage/loom_tests.rs"
LOOM_FILES = ("crates/velesdb-core/tests/loom_tests.rs", STORAGE)
# A test file mounted by `#[path]` under another name than its own.
MOUNTED = "crates/velesdb-core/src/collection/graph/edge_concurrent/csr_state_tests.rs"


def _ci_command(word: str) -> list[str]:
    """The CI loom command that carries `word` as a token."""
    return next(command for command in _ci_loom_commands() if word in command)


def _replaced(command: list[str], old: str, new: str) -> list[str]:
    return [new if token == old else token for token in command]


class LoomCommandsThatRunNothingTests(unittest.TestCase):
    """Round 3 review: five commands the rule counted although cargo runs no loom test with them."""

    def assert_runs_no_loom_file(self, command: list[str]) -> None:
        for path in LOOM_FILES:
            with self.subTest(command=command, file=path):
                self.assertFalse(selects(command, path))

    def test_a_filter_must_name_the_module_the_path_attribute_mounts(self) -> None:
        command = _ci_command("storage::loom")
        self.assertTrue(selects(command, STORAGE))
        self.assertTrue(selects(_replaced(command, "storage::loom", "storage::loom_tests"), STORAGE))
        self.assertFalse(selects(_replaced(command, "storage::loom", "index::loom"), STORAGE))
        self.assertTrue(selects(_replaced(command, "storage::loom", "csr_state::tests"), MOUNTED))
        self.assertFalse(selects(_replaced(command, "storage::loom", "edge_concurrent::csr_state_tests"), MOUNTED))

    def test_a_command_without_the_loom_cfg_runs_no_loom_test(self) -> None:
        for command in _ci_loom_commands():
            self.assert_runs_no_loom_file([token for token in command if not token.startswith("RUSTFLAGS=")])
            self.assert_runs_no_loom_file(_replaced(command, "RUSTFLAGS=--cfg loom", "RUSTFLAGS=-D warnings"))

    def test_exact_after_the_separator_runs_no_loom_test(self) -> None:
        for command in _ci_loom_commands():
            self.assert_runs_no_loom_file([*command, "--exact"])

    def test_skip_after_the_separator_runs_no_loom_test(self) -> None:
        for command in _ci_loom_commands():
            self.assert_runs_no_loom_file([*command, "--skip", "loom"])

    def test_a_command_for_another_package_runs_no_core_loom_test(self) -> None:
        for command in _ci_loom_commands():
            self.assert_runs_no_loom_file(_replaced(command, "velesdb-core", "velesdb-server"))


class ModulePathTests(unittest.TestCase):
    def test_each_loom_file_is_mounted_where_rustc_mounts_it(self) -> None:
        crate = (REPO_ROOT / "crates/velesdb-core").resolve()
        paths = module_paths(crate)
        self.assertEqual(paths[(REPO_ROOT / MOUNTED).resolve()],
                         "collection::graph::edge_concurrent::csr_state::tests")
        self.assertEqual(paths[(crate / "src/storage/loom_tests.rs").resolve()], "storage::loom_tests")
        self.assertEqual(paths[(crate / "src/lib.rs").resolve()], "")

    def test_a_path_attribute_file_owns_its_directory_and_inline_modules_nest(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            crate = Path(scratch).resolve()
            files = {"src/lib.rs": '#[path = "odd/name.rs"] mod renamed;\nmod plain;\nmod outer { mod deep; }\n',
                     "src/odd/name.rs": "mod beside;\n", "src/odd/beside.rs": "",
                     "src/plain.rs": "mod below;\n", "src/plain/below/mod.rs": "", "src/outer/deep.rs": ""}
            for name, text in files.items():
                (crate / name).parent.mkdir(parents=True, exist_ok=True)
                (crate / name).write_text(text, encoding="utf-8")
            found = {str(file.relative_to(crate)): module for file, module in module_paths(crate).items()}
        self.assertEqual(found, {"src/lib.rs": "", "src/odd/name.rs": "renamed", "src/odd/beside.rs": "renamed::beside",
                                 "src/plain.rs": "plain", "src/plain/below/mod.rs": "plain::below",
                                 "src/outer/deep.rs": "outer::deep"})

    def test_declarations_in_comments_and_strings_are_not_modules(self) -> None:
        text = ('// mod commented;\n/* mod blocked; */ /* /* */ mod nested; */\nconst S: &str = "mod quoted;";\n'
                'const R: &str = r#"mod raw;"#;\nconst C: char = \'{\';\n'
                'mod outer { #[path = "elsewhere.rs"] mod inner; fn f() { mod in_body; } }\nmod last;\n')
        self.assertEqual(out_of_line_modules(text), [(["outer"], "inner", "elsewhere.rs"), ([], "last", None)])

    def test_a_command_without_the_loom_feature_runs_no_loom_test(self) -> None:
        for command in _ci_loom_commands():
            for path in LOOM_FILES:
                with self.subTest(command=command, file=path):
                    self.assertFalse(selects(_replaced(command, "loom,persistence", "persistence"), path))

    def test_a_target_with_a_name_filter_or_two_filters_vouches_for_nothing(self) -> None:
        integration, by_name = "crates/velesdb-core/tests/loom_tests.rs", "crates/velesdb-core/src/storage/loom_tests.rs"
        self.assertFalse(selects([*INTEGRATION[:-2], "concurrent", *INTEGRATION[-2:]], integration))
        self.assertFalse(selects([*BY_NAME[:-2], "storage", *BY_NAME[-2:]], by_name))

    def test_a_thread_count_is_the_one_argument_after_the_separator(self) -> None:
        self.assertIsNotNone(parse_loom_run([*INTEGRATION[:-1], "--test-threads=4"]))
        self.assertIsNone(parse_loom_run([*INTEGRATION[:-1], "--test-threads=0"]))
        self.assertIsNone(parse_loom_run([*INTEGRATION, "--nocapture"]))
        self.assertIsNone(parse_loom_run([*INTEGRATION, "loom"]))
        self.assertIsNone(parse_loom_run(_replaced(INTEGRATION, "--test", "--release")))


if __name__ == "__main__":
    unittest.main()
