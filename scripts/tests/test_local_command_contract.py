"""AGENTS.md's account of CI, held to the workflows it describes.

Three statements of the contributor contract are copies of facts owned by
`.github/workflows/ci.yml`, and each had drifted from it:

  * the list titled "CI-enforced — a PR breaking any cannot merge" held rules
    no job checks (complexity, function length, duplication, the lock crate,
    a std clock in wasm-reachable code);
  * the table of jobs the local replay does not cover named fewer than half
    of the jobs `CI Success` needs beyond the two replayed, and one of them
    under an id no job has;
  * the rule "tests run single-threaded" sat beside local commands that did
    not pass the flag.

So the copies are derived here instead of trusted: every rule of the list
cites a job `CI Success` needs, a guard script a rule cites is run by a job it
cites, every needed job is either replayed by `scripts/local-ci.sh` or named
in the table, and every `cargo test` command the three contract pages and the
two git hooks print carries `--test-threads=1`.

A fourth copy is the workspace sweep itself. The pages print the two strict
clippy passes of the `lint` job, and the hooks run workspace-wide clippy and
tests; each had its own idea of the features and of the crates to leave out
(`velesdb-node` was excluded from clippy here and there for a link failure
napi's `dyn-symbols` feature removed, and kept in test runs elsewhere). A
printed clippy sweep is one the `lint` job runs; a workspace-wide clippy run
leaves out the crates those sweeps leave out, and a workspace-wide test run
the crates the workflows' own workspace test run leaves out. `Makefile.toml`
is held to the same two rules: its clippy tasks said "mirrors CI" over one
sweep with other features and without the job's two `-A` flags. So are the
two cargo aliases of `.cargo/config.toml`, which passed `--all-features`, the
flag method 10 of AGENTS.md says not to substitute for the job's features,
and `scripts/local-ci.ps1`, whose one clippy pass was "word for word the
strict clippy of ci.yml" with three features fewer.

Regex over the workflow text, not PyYAML, for the reason
`test_ci_gate_reachability.py` gives: a suite about the gates stays buildable
from the standard library alone.
"""

from __future__ import annotations

import re
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
WORKFLOWS = ROOT / ".github" / "workflows"
CONTRACT_PAGES = ("AGENTS.md", "CONTRIBUTING.md", "QUALITY_BAR.md")

ENFORCED_HEADING = "## Non-negotiable constraints (CI-enforced"
REVIEW_HEADING = "### Held by review"
TABLE_HEADING = "## What the local replay does not cover"

JOB_ID = re.compile(r"^  ([A-Za-z0-9_-]+):\s*$", re.M)
JOB_CITATION = re.compile(r"`([\w-]+)` job")
SCRIPT_CITATION = re.compile(r"`(scripts/[\w./-]+\.(?:py|sh))`")
CALLED_WORKFLOW = re.compile(r"uses: \./\.github/workflows/([\w.-]+\.yml)")
FIRST_CELL_JOB = re.compile(r"`([\w-]+)`")

#: `CI Success` lists it and does not read its result (`CHAIN_EXEMPT` in
#: `test_ci_gate_reachability.py`), so no rule may rest on it.
REPORTS_ONLY = {"sonarcloud"}
HOOKS = (".githooks/pre-commit", ".githooks/pre-push")
#: Where a workspace sweep is printed or run outside the workflows.
SWEEP_SOURCES = CONTRACT_PAGES + ("docs/contributing/CODING_RULES.md", "README.md") + HOOKS
SWEEP = re.compile(r"cargo (clippy|test) --workspace\b[^`\n]*")


def _read(relative: str) -> str:
    return (ROOT / relative).read_text(encoding="utf-8")


def job_blocks() -> "dict[str, str]":
    """Each job of `ci.yml`, by id, with the text of its block."""
    text = _read(".github/workflows/ci.yml")
    text = text[text.index("\njobs:") :]
    marks = [(m.group(1), m.start()) for m in JOB_ID.finditer(text)]
    ends = [start for _, start in marks[1:]] + [len(text)]
    return {name: text[start:end] for (name, start), end in zip(marks, ends)}


def needed_jobs() -> "list[str]":
    """The `needs:` of the job named `CI Success`."""
    match = re.search(r"^    needs: \[([^\]]+)\]", job_blocks()["ci-success"], re.M)
    if match is None:
        raise AssertionError("`ci-success` has no inline `needs:` list")
    return [name.strip() for name in match.group(1).split(",")]


def job_source(name: str) -> str:
    """What a job runs: its block, and the workflow it calls when it calls one."""
    block = job_blocks()[name]
    called = CALLED_WORKFLOW.search(block)
    if called is None:
        return block
    return block + (WORKFLOWS / called.group(1)).read_text(encoding="utf-8")


def replayed_jobs() -> "list[str]":
    """The jobs `scripts/local-ci.sh` replays when no `JOBS` is given."""
    match = re.search(r'^JOBS="\$\{JOBS:-([\w,-]+)\}"', _read("scripts/local-ci.sh"), re.M)
    if match is None:
        raise AssertionError("scripts/local-ci.sh no longer sets a default `JOBS`")
    return match.group(1).split(",")


def _between(text: str, start: str, stop: "re.Pattern[str]") -> str:
    body = text[text.index(start) + len(start) :]
    end = stop.search(body)
    return body if end is None else body[: end.start()]


def enforced_rules() -> "list[str]":
    """The bullets of the CI-enforced list, each with its continuation lines."""
    body = _between(_read("AGENTS.md"), ENFORCED_HEADING, re.compile(r"^(?:###? |---$)", re.M))
    return ["- " + rule.strip() for rule in re.split(r"^- ", body, flags=re.M)[1:]]


def table_jobs() -> "list[str]":
    """The jobs named in the first column of the local-replay table."""
    body = _between(_read("AGENTS.md"), TABLE_HEADING, re.compile(r"^(?:## |---$)", re.M))
    rows = [line for line in body.splitlines() if line.startswith("| `")]
    return [job for row in rows for job in FIRST_CELL_JOB.findall(row.split("|")[1])]


def printed_test_commands(page: str) -> "list[str]":
    """Every `cargo test` command a page prints, continuation lines joined.

    A command has arguments: `cargo test` alone in a sentence names the tool.
    """
    text = re.sub(r"\\\n\s*", " ", _read(page))
    return [m.group(0).strip() for m in re.finditer(r"cargo test(?= +[^\s`])[^`\n]*", text)]


def sweeps(text: str, tool: str) -> "list[str]":
    """Every `cargo <tool> --workspace` command of a text, continuations joined."""
    joined = re.sub(r"\\\n\s*", " ", text)
    return [m.group(0) for m in SWEEP.finditer(joined) if m.group(1) == tool]


def sweep_shape(command: str) -> "tuple[frozenset[str], frozenset[str], tuple[str, ...]]":
    """What a sweep covers: its features, the crates it leaves out, its lint flags."""
    cargo_args, _, tool_args = command.partition(" -- ")
    features = re.search(r"--features[ =]([\w,-]+)", cargo_args)
    excluded = re.findall(r"--exclude[ =]([\w-]+)", cargo_args)
    lints = tuple(re.findall(r"-[DAW] [\w:]+", tool_args))
    return frozenset(features.group(1).split(",") if features else ()), frozenset(excluded), lints


def ci_clippy_sweeps() -> "list[str]":
    """The workspace clippy passes of the `lint` job."""
    return sweeps(job_source("lint"), "clippy")


def workflow_test_sweeps() -> "list[str]":
    """Every workspace-wide test run a workflow makes, coverage included.

    A comment is not a run: only the lines a runner executes are read.
    """
    lines = [
        line
        for path in sorted(WORKFLOWS.glob("*.yml"))
        for line in path.read_text(encoding="utf-8").splitlines()
        if not line.lstrip().startswith("#")
    ]
    text = "\n".join(lines)
    joined = re.sub(r"\\\n\s*", " ", text)
    covered = re.findall(r"cargo llvm-cov [^\n]*--workspace[^\n]*", joined)
    return sweeps(text, "test") + covered


def make_commands(tool: str) -> "dict[str, str]":
    """The workspace-wide `cargo <tool>` tasks of `Makefile.toml`, as command lines."""
    makefile = tomllib.loads(_read("Makefile.toml"))
    commands = {}
    for name, task in makefile["tasks"].items():
        args = task.get("args", [])
        if task.get("command") != "cargo" or args[:2] != [tool, "--workspace"]:
            continue
        line = " ".join(["cargo", *args])
        commands[name] = re.sub(r"\$\{(\w+)\}", lambda m: makefile["env"][m.group(1)], line)
    return commands


def left_out(commands: "list[str]") -> "frozenset[str]":
    """The crates a set of sweeps leaves out, when they all leave out the same."""
    excluded = {sweep_shape(command)[1] for command in commands}
    if len(excluded) != 1:
        raise AssertionError(f"the sweeps do not leave out the same crates: {sorted(map(sorted, excluded))}")
    return excluded.pop()


class WorkflowReaderTests(unittest.TestCase):
    def test_the_jobs_were_read(self) -> None:
        blocks = job_blocks()
        self.assertIn("lint", blocks)
        self.assertIn("ci-success", blocks)
        self.assertNotIn("push", blocks)

    def test_ci_success_needs_only_jobs_that_exist(self) -> None:
        self.assertEqual(set(needed_jobs()) - set(job_blocks()), set())

    def test_a_calling_job_is_read_through_the_workflow_it_calls(self) -> None:
        self.assertIn("check-pr-governance.py", job_source("pr-governance"))
        self.assertNotIn("check-pr-governance.py", job_blocks()["pr-governance"])


class EnforcedListTests(unittest.TestCase):
    """The list keeps the promise of its title: a job fails on each rule."""

    def test_the_list_was_read(self) -> None:
        rules = enforced_rules()
        self.assertGreaterEqual(len(rules), 8, rules)
        self.assertTrue(rules[0].startswith("- **No `.unwrap()`"), rules[0])

    def test_the_review_held_rules_are_not_in_the_list(self) -> None:
        text = _read("AGENTS.md")
        self.assertLess(text.index(ENFORCED_HEADING), text.index(REVIEW_HEADING))
        self.assertFalse([rule for rule in enforced_rules() if "Codacy" in rule or "jscpd" in rule])

    def test_every_rule_cites_a_job_that_can_hold_a_merge(self) -> None:
        holding = set(needed_jobs()) - REPORTS_ONLY
        for rule in enforced_rules():
            cited = set(JOB_CITATION.findall(rule))
            with self.subTest(rule=rule[:70]):
                self.assertTrue(cited, "no `<job>` job is cited")
                self.assertEqual(cited - holding, set(), "not a job `CI Success` reads")

    def test_a_cited_guard_script_is_run_by_a_cited_job(self) -> None:
        for rule in enforced_rules():
            sources = "".join(job_source(job) for job in JOB_CITATION.findall(rule) if job in job_blocks())
            for script in SCRIPT_CITATION.findall(rule):
                with self.subTest(rule=rule[:70], script=script):
                    self.assertTrue((ROOT / script).is_file(), "no such script")
                    self.assertIn(script, sources)


class LocalReplayTableTests(unittest.TestCase):
    """Every job `CI Success` needs is replayed locally or named in the table."""

    def test_the_replay_runs_jobs_ci_success_needs(self) -> None:
        self.assertEqual(set(replayed_jobs()) - set(needed_jobs()), set())

    def test_the_table_was_read(self) -> None:
        self.assertGreaterEqual(len(table_jobs()), 10, table_jobs())

    def test_every_needed_job_is_replayed_or_named(self) -> None:
        missing = set(needed_jobs()) - set(replayed_jobs()) - set(table_jobs())
        self.assertEqual(missing, set())

    def test_the_table_names_only_jobs_ci_success_needs(self) -> None:
        self.assertEqual(set(table_jobs()) - set(needed_jobs()), set())

    def test_a_replayed_job_has_no_row(self) -> None:
        self.assertEqual(set(table_jobs()) & set(replayed_jobs()), set())


class SingleThreadedTests(unittest.TestCase):
    """The rule and the commands printed beside it say the same thing."""

    def test_the_test_job_runs_single_threaded(self) -> None:
        self.assertIn("--test-threads=1", job_source("test"))

    def test_the_pages_print_test_commands(self) -> None:
        self.assertTrue(printed_test_commands("CONTRIBUTING.md"))

    def test_every_local_test_command_passes_the_flag(self) -> None:
        for page in CONTRACT_PAGES:
            for command in printed_test_commands(page):
                if "--doc" in command:
                    continue  # doctests: CI runs them without the flag too
                with self.subTest(page=page, command=command):
                    self.assertIn("--test-threads=1", command)

    def test_every_hook_test_command_passes_the_flag(self) -> None:
        found = 0
        for hook in HOOKS:
            for command in printed_test_commands(hook):
                found += 1
                with self.subTest(hook=hook, command=command):
                    self.assertIn("--test-threads=1", command)
        self.assertGreaterEqual(found, 2)


class WorkspaceSweepTests(unittest.TestCase):
    """A local workspace sweep covers what the workflows' sweep of that tool covers."""

    def test_the_lint_job_runs_two_strict_sweeps(self) -> None:
        shapes = [sweep_shape(command) for command in ci_clippy_sweeps()]
        self.assertEqual(len(shapes), 2, ci_clippy_sweeps())
        self.assertIn("gpu", shapes[0][0])
        self.assertNotIn("gpu", shapes[1][0])
        self.assertEqual(left_out(ci_clippy_sweeps()), {"velesdb-python"})

    def test_the_workflows_test_sweeps_leave_out_the_binding_crates(self) -> None:
        self.assertGreaterEqual(len(workflow_test_sweeps()), 2, workflow_test_sweeps())
        self.assertEqual(left_out(workflow_test_sweeps()), {"velesdb-python", "velesdb-node"})

    def test_a_printed_clippy_sweep_is_one_the_lint_job_runs(self) -> None:
        ran = {sweep_shape(command) for command in ci_clippy_sweeps()}
        found = 0
        for page in CONTRACT_PAGES:
            for command in sweeps(_read(page), "clippy"):
                found += 1
                with self.subTest(page=page, command=command[:90]):
                    self.assertIn(sweep_shape(command), ran)
        self.assertGreaterEqual(found, 2)

    def test_a_workspace_sweep_leaves_out_what_the_workflows_leave_out(self) -> None:
        owners = {"clippy": left_out(ci_clippy_sweeps()), "test": left_out(workflow_test_sweeps())}
        found = 0
        for source in SWEEP_SOURCES:
            for tool, excluded in owners.items():
                for command in sweeps(_read(source), tool):
                    found += 1
                    with self.subTest(source=source, command=command[:90]):
                        self.assertEqual(sweep_shape(command)[1], excluded)
        self.assertGreaterEqual(found, 8)

    def test_a_workspace_test_sweep_is_single_threaded(self) -> None:
        found = 0
        for source in SWEEP_SOURCES:
            for command in sweeps(_read(source), "test"):
                found += 1
                with self.subTest(source=source, command=command[:90]):
                    self.assertIn("--test-threads=1", command)
        self.assertGreaterEqual(found, 6)


class MakefileTaskTests(unittest.TestCase):
    """`cargo make` runs the sweeps the workflows run, not sweeps of its own."""

    def test_the_clippy_tasks_are_the_sweeps_of_the_lint_job(self) -> None:
        tasks = make_commands("clippy")
        self.assertEqual(len(tasks), len(ci_clippy_sweeps()))
        self.assertEqual(set(map(sweep_shape, tasks.values())), set(map(sweep_shape, ci_clippy_sweeps())))

    def test_the_gates_run_every_clippy_task(self) -> None:
        tasks = tomllib.loads(_read("Makefile.toml"))["tasks"]
        for gate in ("check", "ci"):
            with self.subTest(gate=gate):
                self.assertLessEqual(set(make_commands("clippy")), set(tasks[gate]["dependencies"]))

    def test_the_test_task_is_the_workspace_test_run_of_the_workflows(self) -> None:
        commands = make_commands("test")
        self.assertEqual(list(commands), ["test"])
        self.assertEqual(sweep_shape(commands["test"])[1], left_out(workflow_test_sweeps()))
        self.assertIn("--test-threads=1", commands["test"])


class CargoAliasTests(unittest.TestCase):
    """`cargo lint` and `cargo test-all` are sweeps the workflows run."""

    def setUp(self) -> None:
        aliases = tomllib.loads(_read(".cargo/config.toml"))["alias"]
        self.aliases = {name: "cargo " + command for name, command in aliases.items()}

    def test_no_alias_enables_every_feature(self) -> None:
        for name, command in self.aliases.items():
            with self.subTest(alias=name):
                self.assertNotIn("--all-features", command)

    def test_the_lint_alias_is_a_sweep_of_the_lint_job(self) -> None:
        ran = set(map(sweep_shape, ci_clippy_sweeps()))
        self.assertIn(sweep_shape(self.aliases["lint"]), ran)
        self.assertEqual(sweeps(self.aliases["lint"], "clippy"), [self.aliases["lint"]])

    def test_the_test_alias_is_the_workspace_test_run_of_the_workflows(self) -> None:
        command = self.aliases["test-all"]
        self.assertEqual(sweeps(command, "test"), [command])
        self.assertEqual(sweep_shape(command)[1], left_out(workflow_test_sweeps()))
        self.assertIn("--test-threads=1", command)


class PowerShellReplayTests(unittest.TestCase):
    """`scripts/local-ci.ps1` runs the sweeps the workflows run."""

    def setUp(self) -> None:
        # PowerShell continues a line with a backtick where a shell uses a backslash.
        self.script = re.sub(r"`\n\s*", " ", _read("scripts/local-ci.ps1"))

    def test_the_clippy_passes_are_the_sweeps_of_the_lint_job(self) -> None:
        passes = sweeps(self.script, "clippy")
        self.assertEqual(len(passes), len(ci_clippy_sweeps()))
        self.assertEqual(set(map(sweep_shape, passes)), set(map(sweep_shape, ci_clippy_sweeps())))

    def test_the_test_pass_is_the_workspace_test_run_of_the_workflows(self) -> None:
        self.assertNotIn("--all-features", self.script)
        passes = sweeps(self.script, "test")
        self.assertEqual(len(passes), 1, passes)
        self.assertEqual(sweep_shape(passes[0])[1], left_out(workflow_test_sweeps()))
        self.assertIn("--test-threads=1", passes[0])


if __name__ == "__main__":
    unittest.main()
