"""The toolchain guard's reader of a Dockerfile, and the files of the
repository it reads (workflows, Dockerfiles, the loom claims).

Split out of `test_ci_toolchain_pin.py`, the guard's self-test, as a pure
move; the guard's rule is stated there.
"""

from __future__ import annotations

import posixpath
import re
import shlex
import subprocess

from dataclasses import dataclass, field
from pathlib import Path

from scripts.tests.ci_toolchain_workflow import ARG_REF_RE, ASSIGN_RE, BUILD_RE, COMMENT_RE, DIRECTORY_COMMANDS, DOCKERFILE_NAME_RE, DOCKER_ENV_RE, DOC_SUFFIXES, FROM_VERSION_RE, HEREDOC_RE, INSTALL_VERBS, LOOM_CLAIM_EXEMPT, PLUS_RE, REPO_ROOT, RUSTUP_RE, RUST_VERSION_RE, UNKNOWN_DIR, UNREADABLE, _needs, _unquote, toolchain_file
from scripts.tests.ci_toolchain_shell import _Reasons, _Shell, _change_directory, _command, _named, _past, _pin_findings, _pins, _reach, _segments, _split, _verb
from scripts.tests.ci_toolchain_walk import auto_install_findings, findings


# --- Dockerfiles, which have no parser at hand: fail closed -------------------------


@dataclass
class _Stage:
    """One Dockerfile stage: where it builds, and what it copied and installed so far."""

    workdir: str = "/"
    toolchain_dirs: set[str] = field(default_factory=set)  # where rust-toolchain.toml landed
    repository: bool = False  # the repository's sources are in the stage
    default: str | None = None  # `rustup default <toolchain>`
    env: str | None = None  # ENV RUSTUP_TOOLCHAIN
    installed: set[str] = field(default_factory=set)


@dataclass
class _Dockerfile:
    """A Dockerfile being read: its build arguments, and the stage so far."""

    args: dict[str, str | None] = field(default_factory=dict)
    stage: _Stage = field(default_factory=_Stage)


def _instruction(lines: list[str], index: int) -> tuple[int, str]:
    """The instruction starting at `index`, `\\` continuations joined, and its last line."""
    body = ""
    while True:
        body += " " + lines[index].strip().removesuffix("\\")
        if not lines[index].rstrip().endswith("\\") or index + 1 >= len(lines):
            return index, body.strip()
        index += 1


def _instructions(text: str) -> list[tuple[int, str, str, bool]]:
    """(0-based line, INSTRUCTION, arguments, opens a heredoc), heredoc bodies skipped."""
    lines, out, index = text.splitlines(), [], 0
    while index < len(lines):
        if lines[index].strip() and not COMMENT_RE.match(lines[index]):
            start = index
            index, body = _instruction(lines, index)
            word, _, args = body.partition(" ")
            heredoc = HEREDOC_RE.search(args)
            if heredoc:
                index = _past(lines, index + 1, heredoc.group(2))
            out.append((start, word.upper(), args, heredoc is not None))
        index += 1
    return out


def _options(args: str) -> tuple[list[str], str]:
    """An instruction's leading `--opt` words, and the rest."""
    options, rest = [], args.lstrip()
    while rest.startswith("--"):
        option, _, rest = rest.partition(" ")
        options.append(option)
        rest = rest.lstrip()
    return options, rest


def _docker_path(base: str, path: str) -> str:
    """`path` resolved against `base` inside the image, or UNKNOWN_DIR when it cannot be."""
    if base == UNKNOWN_DIR or "$" in path or path.startswith("~"):
        return UNKNOWN_DIR
    return posixpath.normpath(posixpath.join(base, path))


def _expand(text: str, args: dict[str, str | None]) -> str:
    """`${NAME}`, `${NAME:-default}` and `$NAME` replaced by build-argument defaults; others left as written."""

    def value(match: re.Match[str]) -> str:
        known = args.get(match.group(1) or match.group(3))
        if known is not None:
            return known
        return match.group(2) if match.group(2) is not None else match.group(0)

    return ARG_REF_RE.sub(value, text)


def _docker_from(where: str, args: str, build_args: dict[str, str | None]) -> list[str]:
    words = _options(args)[1].split()
    image = words[0] if words else ""
    expanded = _expand(image, build_args)
    if "$" in expanded:
        return [f"{where} FROM the guard cannot resolve: {image!r}"]
    match = FROM_VERSION_RE.match(expanded)
    return [f"{where} names a Rust image by version (rust:{match.group(1)}); rust-toolchain.toml owns the version"] if match else []


def _docker_arg(dockerfile: _Dockerfile, where: str, word: str, args: str, heredoc: bool) -> list[str]:
    try:
        words = shlex.split(args)
    except ValueError:
        return [f"{where} ARG the guard cannot tokenize"]
    for arg in words:
        name, sep, default = arg.partition("=")
        dockerfile.args[name] = default if sep else dockerfile.args.get(name)
    return []


def _copy_landing(stage: _Stage, sources: list[str], dest: str) -> str:
    """The directory rust-toolchain.toml lands in, or UNKNOWN_DIR."""
    target = _docker_path(stage.workdir, dest)
    if dest.endswith("/") or dest in (".", "./") or len(sources) > 1 or sources == ["."]:
        return target
    if posixpath.basename(dest) == "rust-toolchain.toml" and target != UNKNOWN_DIR:
        return posixpath.dirname(target)
    return UNKNOWN_DIR  # one file copied to a path that may be a directory or a new name


def _docker_copy(dockerfile: _Dockerfile, where: str, word: str, args: str, heredoc: bool) -> list[str]:
    options, rest = _options(args)
    if any(option.startswith("--from") for option in options):
        return []
    if heredoc:
        return [f"{where} {word} uses a heredoc, which the guard cannot read"]
    if rest.startswith("["):
        return [f"{where} {word} in exec (JSON) form, which the guard cannot read"]
    parts = rest.split()
    sources, dest = parts[:-1], (parts[-1] if parts else ".")
    names = {posixpath.basename(posixpath.normpath(source)) for source in sources}
    stage = dockerfile.stage
    if names & {"rust-toolchain.toml", "."}:
        stage.toolchain_dirs.add(_copy_landing(stage, sources, dest))
    stage.repository |= bool(names & {".", "Cargo.toml", "Cargo.lock", "crates"})
    return []


def _docker_workdir(dockerfile: _Dockerfile, where: str, word: str, args: str, heredoc: bool) -> list[str]:
    dockerfile.stage.workdir = _docker_path(dockerfile.stage.workdir, _unquote(args))
    return []


def _docker_env(dockerfile: _Dockerfile, where: str, word: str, args: str, heredoc: bool) -> list[str]:
    match = ASSIGN_RE.search(args) or re.search(r"\bRUSTUP_TOOLCHAIN\s+([^\s=]+)", args)
    dockerfile.stage.env = _unquote(match.group(1)) if match else dockerfile.stage.env
    return []


def _governing(stage: _Stage, directory: str) -> str | None:
    """The directory whose rust-toolchain.toml governs `directory`: None when none does."""
    if directory == UNKNOWN_DIR or UNKNOWN_DIR in stage.toolchain_dirs:
        return UNKNOWN_DIR
    owners = [owner for owner in stage.toolchain_dirs if directory == owner or directory.startswith(owner.rstrip("/") + "/")]
    return max(owners, key=len, default=None)


def _docker_file_install(stage: _Stage, where: str, owner: str | None) -> list[str]:
    if owner in (None, UNKNOWN_DIR):
        return [f"{where} installs where no rust-toolchain.toml the guard can see governs, so not the file's toolchain"]
    stage.installed.add(f"file:{owner}")
    return []


def _docker_rustup(stage: _Stage, where: str, text: str, owner: str | None) -> list[str]:
    found: list[str] = []
    for match in RUSTUP_RE.finditer(text):
        verb, named = _verb(match), _named(match.group(2))
        if verb == "default" and named:
            stage.default = named
        if named and (verb in INSTALL_VERBS or verb == "default"):
            stage.installed.add(named)
        elif verb in INSTALL_VERBS:
            found += _docker_file_install(stage, where, owner)
    return found


def _docker_plus(stage: _Stage, where: str, text: str) -> list[str]:
    return [f"{where} reaches cargo on {m.group(1)!r} before installing it"
            for m in PLUS_RE.finditer(text) if m.group(1) not in stage.installed]


def _docker_needed(stage: _Stage, owner: str | None) -> str | None:
    if stage.env:
        return stage.env
    if owner == UNKNOWN_DIR:
        return UNREADABLE
    return f"file:{owner}" if owner else stage.default


def _docker_build(stage: _Stage, where: str, text: str, owner: str | None) -> list[str]:
    if not (stage.repository and BUILD_RE.search(text)):
        return []
    needed = _docker_needed(stage, owner)
    return [] if needed in stage.installed else [f"{where} {_reach(needed)}"]


def _touches_rust(text: str) -> bool:
    return any(regex.search(text) for regex in (BUILD_RE, PLUS_RE, RUSTUP_RE))


def _docker_segment(stage: _Stage, where: str, command: list[str], shell: _Shell) -> list[str]:
    if command and command[0] in DIRECTORY_COMMANDS:
        target = _change_directory(command, shell, _docker_path)
        return [f"{where} changes to a directory the guard cannot resolve: {target!r}"] if target else []
    text, owner = " ".join(command), _governing(stage, shell.directory)
    found = _docker_rustup(stage, where, text, owner)
    return found + _docker_plus(stage, where, text) + _docker_build(stage, where, text, owner)


def _docker_run(dockerfile: _Dockerfile, where: str, word: str, args: str, heredoc: bool) -> list[str]:
    rest = _options(args)[1]
    if heredoc:
        return [f"{where} RUN uses a heredoc, which the guard cannot read"]
    if rest.startswith("["):
        return [f"{where} RUN in exec (JSON) form, which the guard cannot read"] if _touches_rust(rest) else []
    try:
        words = _split(rest)
    except ValueError:
        return [f"{where} RUN the guard cannot tokenize"]
    stage, shell, found = dockerfile.stage, _Shell(directory=dockerfile.stage.workdir), []
    for segment in _segments(words):
        found += _docker_segment(stage, where, _command(segment), shell)
    return found


DOCKER_INSTRUCTIONS = {
    "ARG": _docker_arg,
    "COPY": _docker_copy,
    "ADD": _docker_copy,
    "WORKDIR": _docker_workdir,
    "ENV": _docker_env,
    "RUN": _docker_run,
}


def _dockerfile_literals(text: str, channel: str) -> list[str]:
    """Toolchains named, and version copies, on any line but a comment."""
    raw, reasons = text.splitlines(), _Reasons(text.splitlines())
    needs = _needs("\n".join(args for _, word, args, _ in _instructions(text) if word == "RUN" or "FLAGS" in args))
    channel_re = re.compile(r"(?<![\w.])" + re.escape(channel) + r"(?![\w.])")
    found = []
    for index, line in enumerate(raw):
        if not COMMENT_RE.match(line):
            found += _dockerfile_line(index, line, lambda i=index: reasons.given([i], needs), channel_re)
    return found


def _dockerfile_line(index: int, line: str, explained, channel_re: re.Pattern[str]) -> list[str]:
    keyed = DOCKER_ENV_RE.match(line)
    found = _pin_findings(index, _pins(line) + ([(_unquote(keyed.group(1)), True)] if keyed else []), explained)
    if RUST_VERSION_RE.search(line) or channel_re.search(line):
        found.append(f"line {index + 1} copies the toolchain version: {line.strip()!r}")
    return found


def dockerfile_findings(text: str, channel: str) -> list[str]:
    found = _dockerfile_literals(text, channel)
    dockerfile = _Dockerfile()
    for number, word, args, heredoc in _instructions(text):
        where = f"line {number + 1}"
        if word == "FROM":
            dockerfile.stage = _Stage()
            found += _docker_from(where, args, dockerfile.args)
        elif word in DOCKER_INSTRUCTIONS:
            found += DOCKER_INSTRUCTIONS[word](dockerfile, where, word, args, heredoc)
    return found


# --- the tree ----------------------------------------------------------------------


def workflow_files(root: Path = REPO_ROOT) -> list[Path]:
    workflows, actions = root / ".github" / "workflows", root / ".github" / "actions"
    found = [*workflows.glob("*.yml"), *workflows.glob("*.yaml"), *actions.glob("**/action.yml"), *actions.glob("**/action.yaml")]
    return sorted(set(found))


def _tracked(root: Path) -> list[str]:
    listed = subprocess.run(["git", "ls-files", "-z"], cwd=root, capture_output=True, check=True).stdout
    return [name for name in listed.decode("utf-8").split("\0") if name]


def dockerfiles(root: Path = REPO_ROOT) -> list[Path]:
    return [root / name for name in _tracked(root) if DOCKERFILE_NAME_RE.search(name)]


def loom_nightly_claims(root: Path = REPO_ROOT) -> list[str]:
    claims = []
    for name in _tracked(root):
        if Path(name).suffix not in DOC_SUFFIXES or name in LOOM_CLAIM_EXEMPT:
            continue
        try:
            text = (root / name).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        claims += [f"{name}:{n}: {line.strip()}" for n, line in enumerate(text.splitlines(), 1)
                   if "loom" in line.lower() and "nightly" in line.lower()]
    return claims


def real_findings() -> dict[str, list[str]]:
    channel, _ = toolchain_file()
    report = {}
    for path in workflow_files():
        text = path.read_text(encoding="utf-8")
        found = findings(text, channel) + auto_install_findings(text)
        if found:
            report[path.relative_to(REPO_ROOT).as_posix()] = found
    return report
