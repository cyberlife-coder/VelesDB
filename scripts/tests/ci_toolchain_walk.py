"""The toolchain guard's walk of a job: where each step reaches cargo, and
whether `rust-toolchain.toml`'s toolchain is installed before it.

Split out of `test_ci_toolchain_pin.py`, the guard's self-test, as a pure
move; the guard's rule is stated there.
"""

from __future__ import annotations

import posixpath
import yaml

from pathlib import Path

from scripts.tests.ci_toolchain_workflow import ALWAYS, AUTO_INSTALL, AUTO_INSTALL_MENTION_RE, AUTO_INSTALL_OFF, AUTO_INSTALL_PAST_TOP_LEVEL, BUILD_RE, CACHE_ACTION, CHECKOUT_ACTION, DIRECTORY_COMMANDS, FOREIGN, INSTALL_ELSEWHERE, Job, OUTSIDE, OVERRIDE_VERBS, PLUS_RE, REPO_ROOT, RUNS_AFTER_FAILURE_RE, RUSTUP_RE, RUST_CACHE_ACTION, Step, THIS_REPOSITORY, TOOLCHAIN_ACTION, TOOLCHAIN_PATHS_RE, UNCONDITIONAL, UNKNOWN_DIR, UNREADABLE, Workflow, _job_needs, _mapping_pairs, _pairs, _value, _value_scalars, parse
from scripts.tests.ci_toolchain_shell import _CaseArms, _Reasons, _Shell, _assigned, _cd, _change_directory, _command, _installs, _key_findings, _logical_lines, _named, _pin_findings, _pins, _prefix_toolchain, _reach, _resolve, _scalar_findings, _script, _segments, _verb, _within, script_builds


# --- the walk: what each job installs, and what each call needs ------------------------


class _Walk:
    """One job, step by step: its checkouts, the toolchains it installed, and what each call needs."""

    def __init__(self, name: str, job: Job, workflow: Workflow, reasons: _Reasons, root: Path) -> None:
        self.name, self.job, self.workflow, self.reasons, self.root = name, job, workflow, reasons, root
        self.needs = _job_needs(job, workflow)
        self.copies: dict[str, str] = {}  # checkout path -> repository ("" for this one)
        self.installed: dict[str, set[str]] = {}  # toolchain -> the `if:` of each step that installed it
        self.override: str | None = None  # `rustup override set <toolchain>`
        self.exported: str | None = None  # RUSTUP_TOOLCHAIN written to $GITHUB_ENV
        self.found: list[str] = []

    def file(self, directory: str) -> str:
        """The rust-toolchain.toml a call in `directory` resolves through."""
        if directory == UNKNOWN_DIR:
            return UNREADABLE
        owners = [copy for copy in self.copies if _within(directory, copy)]
        if not owners:
            return OUTSIDE
        copy = max(owners, key=len)
        return f"{FOREIGN}{self.copies[copy]}" if self.copies[copy] else f"file:{copy}"

    def toolchain(self, step: Step, directory: str, line_env: str | None = None) -> str:
        chosen = (
            line_env
            or step.env.get("RUSTUP_TOOLCHAIN")
            or self.exported
            or self.job.env.get("RUSTUP_TOOLCHAIN")
            or self.workflow.env.get("RUSTUP_TOOLCHAIN")
        )
        return chosen or self.override or self.file(directory)

    def require(self, where: str, step: Step, needed: str) -> None:
        """A call of `step` needs `needed`, installed under `always()` or the call's own `if:`.

        An install with no `if:` also covers a call that runs only while every earlier
        step succeeded.
        """
        conditions = self.installed.get(needed, set())
        covering = {ALWAYS, step.condition} | (set() if RUNS_AFTER_FAILURE_RE.search(step.condition) else {UNCONDITIONAL})
        if conditions & covering:
            return
        only = "".join(f" (installed only under `if: {c}`)" for c in sorted(conditions))
        self.found.append(f"{where} {_reach(needed)}{only}")

    def script(self, where: str, directory: str, command: list[str]) -> bool:
        """Whether the command runs a repository script that reaches cargo; a script it cannot read is a finding."""
        named = _script(command)
        if named is None:
            return False
        script, must_read = named
        path, problem = self._script_path(directory, script)
        if path is not None and (self.root / path).is_file():
            return script_builds(self.root, path)
        if must_read:
            self.found.append(f"{where} runs {script!r}, which the guard cannot read: {problem or 'no such file in the repository'}")
        return False

    def _script_path(self, directory: str, script: str) -> tuple[str | None, str | None]:
        """The script's path inside this repository, or why the guard cannot tell it."""
        if "$" in script or "`" in script or directory == UNKNOWN_DIR:
            return None, "its path is not a literal the guard can resolve"
        target = _cd(directory, script)
        if target == UNKNOWN_DIR:
            return None, "its path leaves the workspace"
        owner = self.file(target)
        if owner.startswith(FOREIGN):
            return None, f"it is a file of {owner.removeprefix(FOREIGN)}, not of this repository"
        if not owner.startswith("file:"):
            return None, "it is outside every checkout of this repository"
        return posixpath.relpath(target, owner.removeprefix("file:")), None

    def visit(self, index: int, step: Step) -> None:
        where = f"{self.name}: step {index}"
        self._visit_uses(where, step)
        shell = _Shell(directory=_resolve(step.directory or self.job.directory or self.workflow.directory))
        lines, problems = _logical_lines(step.run)
        self.found += [f"{where} {problem}" for problem in problems]
        arms = _CaseArms()
        for offset, words in lines:
            for segment in _segments(arms.commands(words)):
                self._visit_segment(where, step, step.run_line + offset, _command(segment), shell)

    def _visit_uses(self, where: str, step: Step) -> None:
        if step.uses.startswith(CHECKOUT_ACTION):
            self._checkout(step)
        elif step.uses.startswith(TOOLCHAIN_ACTION):
            self._toolchain_action(where, step)
        elif step.uses.startswith(RUST_CACHE_ACTION):
            self.require(where, step, self.toolchain(step, "."))
        elif step.uses.startswith(CACHE_ACTION) and TOOLCHAIN_PATHS_RE.search(step.inputs.get("path", "")):
            self.found.append(f"{where} caches a toolchain path: {step.inputs['path']!r}")

    def _checkout(self, step: Step) -> None:
        """A checkout of this repository carries its rust-toolchain.toml; one of another repository does not."""
        repository = step.inputs.get("repository", "")
        self.copies[_resolve(step.inputs.get("path", ""))] = "" if repository in THIS_REPOSITORY else repository

    def _toolchain_action(self, where: str, step: Step) -> None:
        if "toolchain" in step.inputs:
            self.installed.setdefault(step.inputs["toolchain"], set()).add(step.condition)
        else:
            self.found.append(f"{where} installs the action's ref, not rust-toolchain.toml's toolchain")

    def _visit_segment(self, where: str, step: Step, line: int, command: list[str], shell: _Shell) -> None:
        if command and command[0] in DIRECTORY_COMMANDS:
            self._change_directory(where, command, shell)
            return
        text = " ".join(command)
        explained = range(step.first, step.last)
        self.found += _pin_findings(line, _pins(text), lambda: self.reasons.given(explained, self.needs))
        line_env = self._line_toolchain(where, step, command, shell)
        for match in PLUS_RE.finditer(text):
            self.require(where, step, match.group(1))
        if self.script(where, shell.directory, command) or BUILD_RE.search(text):
            self.require(where, step, self.toolchain(step, shell.directory, line_env))

    def _change_directory(self, where: str, command: list[str], shell: _Shell) -> None:
        target = _change_directory(command, shell, _cd)
        if target:
            self.found.append(f"{where} changes to a directory the guard cannot resolve: {target!r}")

    def _line_toolchain(self, where: str, step: Step, command: list[str], shell: _Shell) -> str | None:
        """The toolchain this command line runs under: `rustup run`, a prefix, or an export."""
        text = " ".join(command)
        return self._rustup(where, step, text, shell.directory) or self._environment(command, text, shell) or shell.exported

    def _environment(self, command: list[str], text: str, shell: _Shell) -> str | None:
        """RUSTUP_TOOLCHAIN set for this command; record what `export` and $GITHUB_ENV set for later."""
        if "GITHUB_ENV" in text:
            self.exported = _assigned(command) or self.exported
        elif command[:1] == ["export"]:
            shell.exported = _assigned(command) or shell.exported
        return _prefix_toolchain(command)

    def _rustup(self, where: str, step: Step, text: str, directory: str) -> str | None:
        """Record what the command installs or overrides; return the toolchain `rustup run` names."""
        ran = None
        for match in RUSTUP_RE.finditer(text):
            verb, named = _verb(match), _named(match.group(2))
            if _installs(verb, named):
                self._install(where, step, named or self.file(directory))
            elif verb in OVERRIDE_VERBS and named:
                self.override = named
            elif verb == "run":
                ran = named
        return ran

    def _install(self, where: str, step: Step, target: str) -> None:
        if target in INSTALL_ELSEWHERE:
            self.found.append(f"{where} {INSTALL_ELSEWHERE[target]}")
        elif target.startswith(FOREIGN):
            self.found.append(f"{where} installs in a checkout of {target.removeprefix(FOREIGN)}, not from this repository's rust-toolchain.toml")
        else:
            self.installed.setdefault(target, set()).add(step.condition)


def _job_findings(name: str, job: Job, workflow: Workflow, reasons: _Reasons, root: Path) -> list[str]:
    walk = _Walk(name, job, workflow, reasons, root)
    for index, step in enumerate(job.steps):
        walk.visit(index, step)
    return walk.found


def findings(text: str, channel: str, root: Path = REPO_ROOT) -> list[str]:
    """What is wrong with a workflow whose repository scripts live under `root`."""
    workflow = parse(text)
    reasons = _Reasons(workflow.raw)
    found = workflow.problems + _key_findings(workflow, reasons) + _scalar_findings(workflow, reasons, channel)
    for name, job in workflow.jobs.items():
        found += job.problems + _job_findings(name, job, workflow, reasons, root)
    return found


def auto_install_findings(text: str) -> list[str]:
    """Where a workflow or composite action lets rustup install a toolchain on its own."""
    workflow = parse(text)
    if "jobs" in _pairs(workflow.root):
        found, allowed = _workflow_auto_install(workflow)
    else:
        found, allowed = _composite_auto_install(workflow)
    return list(workflow.problems) + found + _auto_install_mentions(workflow, allowed)


def _workflow_auto_install(workflow: Workflow) -> tuple[list[str], set[int]]:
    """A workflow turns it off in its top-level env; that key is the one mention allowed."""
    found = []
    if workflow.env.get(AUTO_INSTALL) != AUTO_INSTALL_OFF:
        found.append(f'the workflow does not set {AUTO_INSTALL}: "{AUTO_INSTALL_OFF}" in its top-level env')
    allowed = {id(key) for key, _ in [_pairs(_value(_pairs(workflow.root), "env")).get(AUTO_INSTALL, (None, None))]}
    return found, allowed


def _composite_auto_install(workflow: Workflow) -> tuple[list[str], set[int]]:
    """A composite action turns it off in every step's env; those keys are the mentions allowed."""
    found = [
        f'{name}: step {index} of a composite action does not set {AUTO_INSTALL}: "{AUTO_INSTALL_OFF}"'
        for name, job in workflow.jobs.items()
        for index, step in enumerate(job.steps)
        if step.env.get(AUTO_INSTALL) != AUTO_INSTALL_OFF
    ]
    steps = _value(_pairs(_value(_pairs(workflow.root), "runs")), "steps")
    items = steps.value if isinstance(steps, yaml.SequenceNode) else []
    allowed = {id(pair[0]) for item in items if (pair := _pairs(_value(_pairs(item), "env")).get(AUTO_INSTALL))}
    return found, allowed


def _auto_install_mentions(workflow: Workflow, allowed: set[int]) -> list[str]:
    """Every mention of the variable but the allowed keys.

    Past the one key that turns it off, any mention may set, unset or re-enable it
    (`env -u`, `unset`, `Remove-Item Env:`, a `shell:` wrapper, `$GITHUB_ENV`): no form is parsed.
    """
    scalars = [key for key, _, _ in _mapping_pairs(workflow.root)] + [node for node, _ in _value_scalars(workflow.root)]
    return [
        f"line {node.start_mark.line + 1} {AUTO_INSTALL_PAST_TOP_LEVEL}: {node.value.strip()[:80]!r}"
        for node in scalars
        if isinstance(node, yaml.ScalarNode) and id(node) not in allowed and AUTO_INSTALL_MENTION_RE.search(node.value)
    ]
