"""The toolchain guard's reader of a `run:` script: the comments that explain
a pin, the logical lines and commands of a shell script, the directory it
runs in, and the scripts it hands an interpreter.

Split out of `test_ci_toolchain_pin.py`, the guard's self-test, as a pure
move; the guard's rule is stated there.
"""

from __future__ import annotations

import posixpath
import re
import shlex
import yaml

from dataclasses import dataclass, field
from pathlib import Path

from scripts.tests.ci_toolchain_workflow import ALLOWED, ASSIGNMENT_WORD_RE, ASSIGN_RE, COMMENT_RE, FOREIGN, INLINE_CODE_FLAGS, INSTALL_VERBS, INTERPRETER_RE, MODULE_FLAG, NIGHTLY_REASON_RE, PINS_UNEXPLAINED, PLUS_RE, PYTHON_IMPORT_RE, REACH, RUSTUP_RE, RUST_VERSION_RE, SCRIPTS_THAT_ONLY_NAME_A_TOOL, SCRIPT_NAME_RE, SCRIPT_SUFFIX_RE, SCRIPT_TOOL_RE, SEPARATORS, SHELL_KEYWORDS, TOOLCHAIN_KEY_RE, UNKNOWN_DIR, VALUE_FLAGS, Workflow, _job_needs, _mapping_pairs, _needs, _scalar, _scalar_lines, _unquote, _value_scalars


class _Reasons:
    """The comment block right above each code line of a text."""

    def __init__(self, raw: list[str]) -> None:
        self.above: dict[int, list[str]] = {}
        pending: list[str] = []
        for index, line in enumerate(raw):
            if COMMENT_RE.match(line):
                pending.append(line)
                continue
            if line.strip() and pending:
                self.above[index] = pending
            pending = []

    def given(self, lines, needs: set[str]) -> bool:
        """A block above one of `lines` holds a `# nightly:` line and names something in `needs`."""
        blocks = [self.above.get(line, []) for line in lines]
        return any(any(NIGHTLY_REASON_RE.match(c) for c in block) and bool(_needs("\n".join(block)) & needs) for block in blocks)


def _pin_context(workflow: Workflow, line: int, parent: yaml.Node | None) -> tuple[list[int], set[str]]:
    """The code lines whose comments may explain a pin at `line`, and what its job runs on nightly."""
    for job in workflow.jobs.values():
        for step in job.steps:
            if step.first <= line < step.last:
                return list(range(step.first, step.last)), _job_needs(job, workflow)
        if job.first <= line < job.last:
            return _own_lines(line, parent), _job_needs(job, workflow)
    every = [_job_needs(job, workflow) for job in workflow.jobs.values()]
    return _own_lines(line, parent), set().union(*every)


def _own_lines(line: int, parent: yaml.Node | None) -> list[int]:
    return [line] + ([parent.start_mark.line] if parent is not None else [])


def _pins(text: str) -> list[tuple[str, bool]]:
    """(toolchain, is a pin site that must say why) for each toolchain a shell text names."""
    pins = [(match.group(1), False) for match in PLUS_RE.finditer(text)]
    pins += [(name, True) for match in RUSTUP_RE.finditer(text) if (name := _named(match.group(2)))]
    return pins + [(_unquote(match.group(1)), True) for match in ASSIGN_RE.finditer(text)]


def _pin_findings(line: int, pins: list[tuple[str, bool]], explained) -> list[str]:
    found = [f"line {line + 1} names toolchain {name!r}" for name, _ in pins if name != ALLOWED]
    if any(site for name, site in pins if name == ALLOWED) and not explained():
        found.append(f"line {line + 1} {PINS_UNEXPLAINED}")
    return found


def _key_findings(workflow: Workflow, reasons: _Reasons) -> list[str]:
    """Every `*toolchain` key and RUST_VERSION key of the document, at any depth."""
    found = []
    for key, value, parent in _mapping_pairs(workflow.root):
        line = key.start_mark.line
        if not isinstance(key, yaml.ScalarNode):
            found.append(f"line {line + 1} has a key the guard cannot read")
        elif key.value == "RUST_VERSION":
            found.append(f"line {line + 1} copies the toolchain version: 'RUST_VERSION'")
        elif TOOLCHAIN_KEY_RE.match(key.value):
            found += _toolchain_value(workflow, reasons, key, value, parent)
    return found


def _toolchain_value(workflow: Workflow, reasons: _Reasons, key: yaml.Node, value: yaml.Node, parent) -> list[str]:
    line, name = key.start_mark.line, _scalar(value)
    if name is None:
        return [f"line {line + 1} names a toolchain the guard cannot read"]
    lines, needs = _pin_context(workflow, line, parent)
    return _pin_findings(line, [(name, True)], lambda: reasons.given(lines, needs))


def _scalar_findings(workflow: Workflow, reasons: _Reasons, channel: str) -> list[str]:
    """Copies of the version in any scalar; toolchains named in any scalar but a `run:` (the walk reads those)."""
    channel_re = re.compile(r"(?<![\w.])" + re.escape(channel) + r"(?![\w.])")
    found = []
    for node, owner in _value_scalars(workflow.root):
        in_run = owner is not None and _scalar(owner) == "run"
        for line, text in _scalar_lines(node):
            if RUST_VERSION_RE.search(text) or channel_re.search(text):
                found.append(f"line {line + 1} copies the toolchain version: {text.strip()!r}")
            if not in_run:
                lines, needs = _pin_context(workflow, line, owner)
                found += _pin_findings(line, _pins(text), lambda: reasons.given(lines, needs))
    return found


# --- shell ------------------------------------------------------------------------


def _split(line: str) -> list[str]:
    lexer = shlex.shlex(line, posix=True, punctuation_chars=True)
    lexer.whitespace_split = True
    lexer.commenters = "#"
    return list(lexer)


def _read_line(lines: list[str], index: int) -> tuple[int, list[str] | None]:
    """One shell line from `index`: `\\` continuations and open quotes joined; its last line and words."""
    text = lines[index]
    while True:
        if text.rstrip().endswith("\\") and index + 1 < len(lines):
            index += 1
            text = text.rstrip()[:-1] + " " + lines[index]
            continue
        try:
            return index, _split(text)
        except ValueError:
            if index + 1 >= len(lines):
                return index, None
            index += 1
            text += "\n" + lines[index]


def _heredoc(words: list[str]) -> str | None:
    """The terminator of a heredoc the words open, if any."""
    for index, word in enumerate(words[:-1]):
        if word == "<<":
            return words[index + 1].lstrip("-")
    return None


def _past(lines: list[str], index: int, terminator: str) -> int:
    while index < len(lines) and lines[index].strip() != terminator:
        index += 1
    return index


def _logical_lines(script: str) -> tuple[list[tuple[int, list[str]]], list[str]]:
    """(offset, words) of each shell line, heredoc bodies skipped as data; what could not be read."""
    lines, out, problems, index = script.splitlines(), [], [], 0
    while index < len(lines):
        start = index
        index, words = _read_line(lines, index)
        if words is None:
            return out, [f"has a `run` the guard cannot tokenize from its line {start + 1}"]
        out.append((start, words))
        terminator = _heredoc(words)
        if terminator is not None:
            index = _past(lines, index + 1, terminator)
            problems += [f"has a heredoc without its `{terminator}` line"] if index >= len(lines) else []
        index += 1
    return out, problems


def _segments(words: list[str]) -> list[list[str]]:
    """The commands of a shell line: words split at `&&`, `||`, `;`, `|`, `&` and parentheses."""
    out, current = [], []
    for word in words:
        if word in SEPARATORS:
            out += [current] if current else []
            current = []
        else:
            current.append(word)
    return out + ([current] if current else [])


ARM_ENDS = frozenset({";;", ";&", ";;&"})


class _CaseArms:
    """The patterns of `case` arms, told from the commands of a script across its lines.

    A pattern is what stands between `case <word> in`, or the end of an arm, and
    the `)` that closes it: it runs nothing, though it may spell the path of a
    file of the repository. A `)` anywhere else closes no pattern.
    """

    def __init__(self) -> None:
        self.open = 0
        self.subject = self.patterns = False

    def commands(self, words: list[str]) -> list[str]:
        """The words of one shell line without its patterns; a `;` stands where a pattern list closed."""
        out, start = [], True
        for word in words:
            out += self._pattern(word) if self.patterns else self._word(word, start)
            start = word in SEPARATORS or word in SHELL_KEYWORDS
        return out

    def _pattern(self, word: str) -> list[str]:
        self.patterns = word not in (")", "esac")
        self.open -= word == "esac"
        return [] if self.patterns else [";"]

    def _word(self, word: str, start: bool) -> list[str]:
        if start and word == "case":
            self.open, self.subject = self.open + 1, True
        elif self.subject and word == "in":
            self.subject, self.patterns = False, True
        elif self.open:
            self.patterns = word in ARM_ENDS
            self.open -= word == "esac"
        return [word]


def _command(segment: list[str]) -> list[str]:
    index = 0
    while index < len(segment) and segment[index] in SHELL_KEYWORDS:
        index += 1
    return segment[index:]


def _prefix_toolchain(command: list[str]) -> str | None:
    """RUSTUP_TOOLCHAIN set for this command only, by a leading assignment word."""
    for word in command:
        if not ASSIGNMENT_WORD_RE.match(word):
            return None
        if word.startswith("RUSTUP_TOOLCHAIN="):
            return word.partition("=")[2]
    return None


def _assigned(words: list[str]) -> str | None:
    return next((word.partition("=")[2] for word in words if word.startswith("RUSTUP_TOOLCHAIN=")), None)


@dataclass
class _Shell:
    """Where a shell is, and what it exported, within one step or RUN."""

    directory: str
    stack: list[str] = field(default_factory=list)
    exported: str | None = None


def _target(command: list[str]) -> str:
    """Where `cd` or `pushd` goes: its first word that is not an option, else home."""
    targets = [word for word in command[1:] if not word.startswith("-")]
    return targets[0] if targets else "~"


def _change_directory(command: list[str], shell: _Shell, join) -> str | None:
    """Apply `cd`, `pushd` or `popd`; return a target the guard cannot resolve, if any."""
    if command[0] == "popd":
        shell.directory = shell.stack.pop() if shell.stack else UNKNOWN_DIR
        return None
    target = _target(command)
    if command[0] == "pushd":
        shell.stack.append(shell.directory)
    unresolvable = "$" in target or "`" in target
    shell.directory = UNKNOWN_DIR if unresolvable else join(shell.directory, target)
    return target if unresolvable else None


def _named(args: str) -> str | None:
    """The toolchain a rustup command line names, or None when it names none."""
    skip = False
    for token in args.split():
        if skip:
            skip = False
        elif token in VALUE_FLAGS:
            skip = True
        elif not token.startswith("-"):
            return token
    return None


def _verb(match: re.Match[str]) -> str:
    return " ".join(match.group(1).split())


def _installs(verb: str, named: str | None) -> bool:
    """`rustup toolchain install|add`, `rustup install`, or `rustup update <toolchain>`."""
    return verb in INSTALL_VERBS or (verb == "update" and named is not None)


def _installs_from_the_file(run: str) -> bool:
    return any(_verb(m) in INSTALL_VERBS and _named(m.group(2)) is None for m in RUSTUP_RE.finditer(run))


def _reach(needed: str | None) -> str:
    """What is wrong with a call that needs `needed` and finds it not installed."""
    if needed in REACH:
        return REACH[needed]
    if needed.startswith(FOREIGN):
        return f"reaches cargo in a checkout of {needed.removeprefix(FOREIGN)}, not of this repository"
    if needed.startswith("file:"):
        copy = needed.removeprefix("file:")
        prefix = "" if copy == "." or copy.startswith("/") else f"{copy}/"
        return f"reaches cargo before {prefix}rust-toolchain.toml's toolchain is installed"
    return f"reaches cargo on {needed!r} before installing it"


def _norm(directory: str) -> str:
    return posixpath.normpath(directory.strip() or ".")


def _resolve(directory: str) -> str:
    """A workspace-relative directory, or UNKNOWN_DIR when the guard cannot tell where it is."""
    normal = _norm(directory)
    if "${{" in directory or normal.startswith(("/", "$", "~", "..")) or normal == "-":
        return UNKNOWN_DIR
    return normal


def _within(directory: str, copy: str) -> bool:
    return copy == "." or directory == copy or directory.startswith(copy + "/")


def _cd(directory: str, target: str) -> str:
    return UNKNOWN_DIR if directory == UNKNOWN_DIR else _resolve(posixpath.join(directory, target))


# --- scripts: a step that runs one reaches cargo when the script does ------------------


def _script(command: list[str]) -> tuple[str, bool] | None:
    """The file a command runs, and whether the guard must read it; None when it runs no file.

    `bash x.sh`, `python3 -B x.py`, `node x.mjs` or `pwsh -File x.ps1` run a script
    that must be read. So does a path run as the command when it carries a script
    suffix (`./scripts/x.sh`); a suffixless one (`./mcp-publisher`, a binary an
    earlier step fetched) is read only when it is a file of the repository, and so
    is `python -m <module>`, an installed module otherwise. Inline code (`-c`, `-e`,
    `-p`, `-`) and a bare interpreter run no file.
    """
    words = _without_assignments(command)
    if not words:
        return None
    if INTERPRETER_RE.match(posixpath.basename(words[0])):
        return _interpreted(words[1:])
    return (words[0], SCRIPT_SUFFIX_RE.search(words[0]) is not None) if "/" in words[0] else None


def _without_assignments(command: list[str]) -> list[str]:
    """The command past its leading `NAME=value` words and `env`."""
    words = command[:]
    while words and (ASSIGNMENT_WORD_RE.match(words[0]) or words[0] == "env"):
        words.pop(0)
    return words


def _interpreted(arguments: list[str]) -> tuple[str, bool] | None:
    """The file an interpreter runs from its arguments; None for inline code or none."""
    rest = iter(arguments)
    for word in rest:
        if word in INLINE_CODE_FLAGS:
            return None
        if word == MODULE_FLAG:
            module = next(rest, "")
            return (module.replace(".", "/") + ".py", False) if module else None
        if not word.startswith("-"):
            return word, True
    return None


def script_builds(root: Path, path: str, exempt: dict[str, str] = SCRIPTS_THAT_ONLY_NAME_A_TOOL, seen: frozenset[str] = frozenset()) -> bool:
    """Whether the repository script at `path` (relative to `root`) names a tool, or a script that does.

    Every script name its text holds is followed where it resolves, against the
    script's directory or the root, whether the script calls it or only mentions
    it; a name that resolves nowhere is no file of the repository. A Python
    script's sibling modules are part of it: each module it imports that is a
    `.py` file of its own directory is followed too.
    """
    if path in exempt or path in seen:
        return False
    text = (root / path).read_text(encoding="utf-8", errors="replace")
    if SCRIPT_TOOL_RE.search(text):
        return True
    return any(script_builds(root, candidate, exempt, seen | {path}) for candidate in _followed(root, path, text))


def _followed(root: Path, path: str, text: str) -> list[str]:
    """The repository files the script at `path` names or imports, each once."""
    named = [posixpath.normpath(posixpath.join(base, name.lstrip("/")))
             for name in dict.fromkeys(SCRIPT_NAME_RE.findall(text)) for base in (posixpath.dirname(path), "")]
    return [candidate for candidate in dict.fromkeys(named + _sibling_imports(path, text))
            if not candidate.startswith(("..", "/")) and (root / candidate).is_file()]


def _sibling_imports(path: str, text: str) -> list[str]:
    """The sibling `.py` files a Python script's imports could name (not yet checked to exist)."""
    if not path.endswith(".py"):
        return []
    modules = [name.split()[0] for match in PYTHON_IMPORT_RE.finditer(text)
               for name in (match.group(1) or match.group(2)).split(",") if name.strip()]
    return [posixpath.join(posixpath.dirname(path), f"{module}.py") for module in modules]
