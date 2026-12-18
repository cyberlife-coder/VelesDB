"""Where each agent client keeps its hooks, and what its registry holds.

The client half of `sync-agent-hooks.py`: each client's root, hook table and
matchers, the exact handler this installer owns for an event, and the
reading, merging and atomic writing of the client's JSON registry
(`settings.json`, `hooks.json` or Devin's `config.json`). Nothing here
touches a hook script; the installer owns the trees and the composed
library and imports this module, which it ships beside (in a checkout, the
source bundle and the packaged wizard alike: `BUNDLED_RESOURCES`).

The registry belongs to its owner. Only handlers whose command names this
installer's tree are ours (`is_ours`); every merge and strip works at hook
granularity so a foreign hook in the same group survives, and the document
is never printed.
"""

from __future__ import annotations

import errno
import json
import os
import re
import shlex
import stat
import sys
import shutil
import tempfile
from pathlib import Path
from typing import Callable, Iterable


class WriteFailed(Exception):
    """A write that failed, and where it left what it wrote.

    `path` is the destination the user knows. `undone` says that what was
    there before is back as it was. When it is not, `leftovers` names every
    file or directory the failed write left behind, and `restores` holds
    each error that kept an undo step from finishing, with the path it was
    removing or putting back (empty when nothing failed but the put-back
    could not be complete). `unchanged` marks a failure before anything was
    written (a read). The write's own error is the cause (`raise
    WriteFailed(...) from error`).
    """

    def __init__(self, path: Path, undone: bool, leftovers: "Iterable[Path]" = (),
                 restores: "Iterable[tuple[BaseException, Path]]" = (), unchanged: bool = False) -> None:
        super().__init__(str(path))
        self.path = path
        self.leftovers = tuple(dict.fromkeys(leftovers))
        self.undone = undone and not self.leftovers
        self.restores = tuple(restores)
        self.unchanged = unchanged


REPO = Path(__file__).resolve().parents[1]

SOURCE = REPO / "integrations" / "agent-hooks" / "claude-code" / "hooks"
CODEX_SOURCE = REPO / "integrations" / "agent-hooks" / "codex" / "hooks"
WINDSURF_SOURCE = REPO / "integrations" / "agent-hooks" / "windsurf" / "hooks"
DEVIN_SOURCE = REPO / "integrations" / "agent-hooks" / "devin" / "hooks"


#: Installer client -> host directory under `integrations/agent-hooks/`.
#: `only:` regions name directories, not clients, so a marker's spelling is
#: the same one a reader sees in the tree.
HOST_DIRS = {
    "claude": "claude-code",
    "codex": "codex",
    "windsurf": "windsurf",
    "devin": "devin",
}


#: `(settings.json event, script file)`. An explicit list, not a scan of the
#: source directory: `lib/` and `update-daemon.sh` ship with the hooks but are
#: not themselves events, and inventing an entry for them would register a
#: library as a hook.
HOOKS: "tuple[tuple[str, str], ...]" = (
    ("SessionStart", "session-start.sh"),
    ("Stop", "stop.sh"),
    ("PreCompact", "pre-compact.sh"),
    ("PreToolUse", "pre-tool-use.sh"),
    ("PostToolUse", "post-tool-use.sh"),
    ("PostToolUseFailure", "post-tool-use-failure.sh"),
)


CODEX_HOOKS: "tuple[tuple[str, str], ...]" = (
    ("SessionStart", "session-start.sh"),
    ("Stop", "stop.sh"),
    ("PreToolUse", "pre-tool-use.sh"),
    ("PostToolUse", "post-tool-use.sh"),
)


#: Windsurf's registry is `~/.codeium/windsurf/hooks.json`, and its per-event
#: value is a flat list of handlers — `{"command": …, "show_output": true}` —
#: not the matcher/group/hooks nesting Claude Code and Codex share.
WINDSURF_HOOKS: "tuple[tuple[str, str], ...]" = (
    ("pre_user_prompt", "pre-user-prompt.sh"),
)


#: Devin's registry is `~/.config/devin/config.json` under a top-level
#: `hooks` key with the same group/matcher nesting Claude uses — but its
#: lifecycle differs: no PreCompact (PostCompaction instead, after the fact)
#: and no PostToolUseFailure (one PostToolUse carries `success`).
DEVIN_HOOKS: "tuple[tuple[str, str], ...]" = (
    ("SessionStart", "session-start.sh"),
    ("Stop", "stop.sh"),
    ("PostCompaction", "post-compaction.sh"),
    ("PreToolUse", "pre-tool-use.sh"),
    ("PostToolUse", "post-tool-use.sh"),
)


#: The installed directory name. Ownership is resolved from the client's
#: actual root so a non-default CODEX_HOME is checked instead of ~/.codex.
INSTALL_DIR = "velesdb-memory"


CODEX_STATUS_MESSAGES: "dict[str, str]" = {
    "SessionStart": "velesdb-memory: resume working context",
    "Stop": "velesdb-memory: save working context",
    "PreToolUse": "velesdb-memory: require recall before edit",
    "PostToolUse": "velesdb-memory: record recall and working context",
}


def claude_root() -> Path:
    """`~/.claude`, resolved through the running HOME so the whole tool can be
    exercised against a fake one."""
    return Path.home() / ".claude"


def codex_root() -> Path:
    """Codex's configured home, defaulting to `~/.codex`."""
    override = os.environ.get("CODEX_HOME")
    if override:
        root = Path(override).expanduser()
        if not root.is_absolute():
            raise SystemExit("CODEX_HOME must be an absolute path")
        return root
    return Path.home() / ".codex"


def windsurf_root() -> Path:
    """`~/.codeium/windsurf`, resolved through the running HOME."""
    return Path.home() / ".codeium" / "windsurf"


def devin_root() -> Path:
    """Devin's config home: `~/.config/devin` (`%APPDATA%\\devin` on Windows),
    overridable for tests through DEVIN_CONFIG_HOME."""
    override = os.environ.get("DEVIN_CONFIG_HOME")
    if override:
        root = Path(override).expanduser()
        if not root.is_absolute():
            raise SystemExit("DEVIN_CONFIG_HOME must be an absolute path")
        return root
    appdata = os.environ.get("APPDATA")
    if sys.platform == "win32" and appdata:
        return Path(appdata) / "devin"
    return Path.home() / ".config" / "devin"


def client_root(client: str) -> Path:
    return {
        "claude": claude_root,
        "codex": codex_root,
        "windsurf": windsurf_root,
        "devin": devin_root,
    }[client]()


def source_for(client: str) -> Path:
    return {
        "claude": SOURCE,
        "codex": CODEX_SOURCE,
        "windsurf": WINDSURF_SOURCE,
        "devin": DEVIN_SOURCE,
    }[client]


def hooks_for(client: str) -> "tuple[tuple[str, str], ...]":
    return {
        "claude": HOOKS,
        "codex": CODEX_HOOKS,
        "windsurf": WINDSURF_HOOKS,
        "devin": DEVIN_HOOKS,
    }[client]


def marker_for(client: str) -> str:
    return f"{hooks_target(client)}/"


#: The edit tools a `PreToolUse` guard watches, per client (any other
#: client: the default).
PRE_TOOL_MATCHERS = {
    "claude": "^(Edit|Write)$",
    "devin": "^(edit|write|notebook_edit|apply_patch|Edit|Write)$",
}


DEFAULT_PRE_TOOL_MATCHER = "^(apply_patch|Edit|Write)$"


#: The matcher of every other `(client, event)` entry that has one.
EVENT_MATCHERS = {
    # Only a failed shell command is a check outcome; every other tool's
    # failure costs the hook nothing.
    ("claude", "PostToolUseFailure"): "^Bash$",
    ("codex", "PostToolUse"): "^mcp__velesdb[-_]memory__(recall|recall_fused|recall_where|compile_context|entity|why|save_working_context|load_working_context)$",
    # exec carries check outcomes; the velesdb-memory tools carry recall
    # evidence and working-context sessions. Everything else is skipped
    # before the hook spawns.
    ("devin", "PostToolUse"): "^(exec|mcp__velesdb[-_]memory__.*)$",
}


def matcher_for(client: str, event: str) -> "str | None":
    if event == "PreToolUse":
        return PRE_TOOL_MATCHERS.get(client, DEFAULT_PRE_TOOL_MATCHER)
    return EVENT_MATCHERS.get((client, event))


def hooks_target(client: str = "claude") -> Path:
    return client_root(client) / "hooks" / INSTALL_DIR


def hooks_write_target(client: str = "claude") -> Path:
    """Refuse a managed-tree symlink before any recursive replacement.

    Following an arbitrary directory link would let a mistaken dotfile target
    widen the atomic swap to a home directory or even the repository source.
    Replacing the link itself would silently break dotfile management. Neither
    is within this installer's ownership boundary.
    """
    target = hooks_target(client)
    if target.is_symlink():
        raise SystemExit(f"refusing symlinked hook tree {target}")
    if target.exists() and not target.is_dir():
        raise SystemExit(
            f"refusing hook tree {target}: existing target is not a directory"
        )
    if target.is_dir():
        linked = [path for path in target.rglob("*") if path.is_symlink()]
        if linked:
            raise SystemExit(f"refusing linked path inside hook tree {linked[0]}")
    return target


def settings_path(client: str = "claude") -> Path:
    if client == "claude":
        name = "settings.json"
    elif client == "devin":
        # Devin's hooks live under the top-level "hooks" key of its general
        # config file, beside "agent", "mcp_config" etc. — not a dedicated
        # registry.
        name = "config.json"
    else:
        name = "hooks.json"
    return client_root(client) / name


def _registry_file(path: Path) -> Path:
    """The regular file the registry at PATH is, through one symlink."""
    if not path.is_symlink():
        if path.exists() and not path.is_file():
            raise SystemExit(
                f"refusing registry {path}: existing target is not a file"
            )
        return path
    try:
        target = path.resolve(strict=True)
    except (OSError, RuntimeError) as exc:
        raise SystemExit(f"refusing to replace broken registry symlink {path}: {exc}")
    if not target.is_file():
        raise SystemExit(f"refusing registry symlink {path}: target is not a file")
    return target


def _refuse_hook_tree_alias(path: Path, target: Path, client: str) -> None:
    """Refuse a registry whose file lies inside the managed hook tree."""
    resolved_hook_tree = hooks_target(client).resolve(strict=False)
    try:
        target.resolve(strict=False).relative_to(resolved_hook_tree)
    except ValueError:
        return
    raise SystemExit(
        f"refusing registry {path}: its target aliases managed hook tree "
        f"{hooks_target(client)}"
    )


def settings_write_target(client: str = "claude") -> Path:
    """Resolve a registry symlink without replacing the link itself.

    Dotfile managers commonly link the client registry into another tree. A
    direct ``os.replace(..., settings_path)`` would silently replace that link
    with a regular file. Broken or non-file links are refused before any hook
    tree is changed because there is no safe owner document to reconcile.
    """
    path = settings_path(client)
    target = _registry_file(path)
    _refuse_hook_tree_alias(path, target, client)
    backup = target.with_name(target.name + ".velesdb-backup")
    if backup.exists() and not backup.is_file() and not backup.is_symlink():
        raise SystemExit(f"refusing registry backup {backup}: target is not replaceable")
    return target


def command_for(script: str, client: str = "claude") -> str:
    """The exact command an entry must carry, built from the running HOME."""
    return f"bash {shlex.quote(str(hooks_target(client) / script))}"


def handler_for(event: str, script: str, client: str = "claude") -> dict:
    """The exact handler fields this installer owns for one event."""
    if client == "windsurf":
        return {"command": command_for(script, client), "show_output": True}
    handler: dict = {"type": "command", "command": command_for(script, client)}
    if client == "codex":
        handler.update(timeout=10, statusMessage=CODEX_STATUS_MESSAGES[event])
    elif client == "devin":
        handler["timeout"] = 10
    return handler


def read_settings(client: str = "claude") -> dict:
    """CLIENT's registry document, read and validated; `{}` when there is none.

    The one reader of a registry: every mode, and the install wizard, walk
    what it returns. A document that cannot be read, is not JSON, or does
    not have the shape the walkers rely on is refused by name, never
    rewritten and never dropped in part.

    Raises:
        SystemExit: naming the file and what is wrong with it.
    """
    refusal, document = _load_settings(client)
    if refusal is not None:
        raise SystemExit(refusal)
    return document


def settings_refusal(client: str = "claude") -> "str | None":
    """Why CLIENT's registry document cannot be used, or None (see `read_settings`)."""
    return _load_settings(client)[0]


def _load_settings(client: str) -> "tuple[str | None, dict]":
    path = settings_path(client)
    if not path.is_file():
        return None, {}
    try:
        # utf-8-sig: an editor-written registry may start with a BOM.
        document = json.loads(path.read_text(encoding="utf-8-sig"))
    except json.JSONDecodeError as exc:
        problem = f"the document is not valid JSON ({exc.msg} at line {exc.lineno}, column {exc.colno})"
    except (OSError, UnicodeDecodeError) as exc:
        problem = f"the document cannot be read ({exc})"
    else:
        problem = _document_problem(document, client) or _unwritable_text(document)
    if problem is None:
        return None, document
    return (
        f"refusing registry {path}: {problem}. Nothing was changed; fix or move "
        "the file and run again",
        {},
    )


#: How a JSON value is named in a refusal.
_JSON_KINDS = ((bool, "a boolean"), (dict, "an object"), (list, "a list"), (str, "a string"),
               ((int, float), "a number"), (type(None), "null"))
_ABSENT = object()


def _not(where: str, value: object, wanted: str) -> str:
    kind = "missing" if value is _ABSENT else next(
        name for kinds, name in _JSON_KINDS if isinstance(value, kinds)
    )
    return f"{where} is {kind}, not {wanted}"


def _unwritable_text(document: object) -> "str | None":
    """A string the document holds that cannot be written back as UTF-8: a
    lone surrogate, which JSON's `\\ud800` escape reads but no file holds."""
    try:
        json.dumps(document, ensure_ascii=False).encode("utf-8")
    except UnicodeEncodeError as exc:
        found = exc.object[exc.start:exc.end]
        return (
            f"the document holds a lone surrogate ({found.encode('unicode_escape').decode()}), "
            "which UTF-8 cannot encode, so it could not be written back"
        )
    return None


def _document_problem(document: object, client: str) -> "str | None":
    """What is wrong with a parsed registry, located by its JSON path."""
    if not isinstance(document, dict):
        return _not("the document", document, "a JSON object")
    hooks = document.get("hooks", {})
    if not isinstance(hooks, dict):
        return _not('"hooks"', hooks, "an object of events")
    for event, entries in hooks.items():
        problem = _entries_problem(f'"hooks"."{event}"', entries, client)
        if problem is not None:
            return problem
    return None


def _entries_problem(where: str, entries: object, client: str) -> "str | None":
    """One event's entries: a list of groups, or of handlers for Windsurf."""
    if not isinstance(entries, list):
        return _not(where, entries, "a list")
    check = _windsurf_handler_problem if client == "windsurf" else _group_problem
    for index, entry in enumerate(entries):
        problem = check(f"{where}[{index}]", entry)
        if problem is not None:
            return problem
    return None


def _group_problem(where: str, group: object) -> "str | None":
    if not isinstance(group, dict):
        return _not(where, group, "a matcher group object")
    handlers = group.get("hooks", _ABSENT)
    if not isinstance(handlers, list):
        return _not(f'{where}."hooks"', handlers, "a list of handlers")
    for index, handler in enumerate(handlers):
        problem = _handler_problem(f'{where}."hooks"[{index}]', handler)
        if problem is not None:
            return problem
    return None


def _handler_problem(where: str, handler: object) -> "str | None":
    if not isinstance(handler, dict):
        return _not(where, handler, "a handler object")
    command = handler.get("command", "")
    if not isinstance(command, str):
        return _not(f'{where}."command"', command, "a string")
    return None


def _windsurf_handler_problem(where: str, handler: object) -> "str | None":
    """A Windsurf handler runs `command` (or, on Windows, `powershell`)."""
    problem = _handler_problem(where, handler)
    if problem is None and not any(isinstance(handler.get(key), str) for key in ("command", "powershell")):
        problem = f'{where} has no "command" string'
    return problem


def is_ours(hook: dict, client: str = "claude") -> bool:
    """Whether HOOK is a handler of ours (`_ours`)."""
    return _ours(hook, client)[0]


def _ours(hook: dict, client: str) -> "tuple[bool, set[str]]":
    """Whether HOOK is ours, and the files of CLIENT's installed tree its
    command executes: one read of the command, so `is_ours`,
    `registered_scripts`, `--check` and `--uninstall` never disagree.

    A handler is ours when it executes a file of the tree: the program of
    one of its commands (`_executed`), found as the shell finds it (`~`,
    `$HOME` and `${HOME}`, any variable set, `..`, a symlink), resolves
    into the tree. A path
    the command only hands to another program, or redirects to, is never
    ours: the user's handler that reads a file kept there stays theirs.
    """
    tree = os.path.realpath(hooks_target(client))
    found = (os.path.expanduser(os.path.expandvars(word)) for word in _executed(hook.get("command", "")))
    executed = {os.path.realpath(path) for path in found}
    inside = {os.path.relpath(path, tree) for path in executed if path.startswith(tree + os.sep)}
    return bool(inside), inside


#: The interpreters whose script argument is the file a command executes;
#: a shell's `-c` string is a command of its own.
_SHELLS = frozenset({"sh", "bash", "zsh"})
_INTERPRETERS = _SHELLS | {"python", "python3", "node"}
#: The options of those interpreters that take a value, and those after
#: which no script file follows (`python -m`, `node -e`).
_VALUED = frozenset({"-o", "+o", "-O", "+O", "-W", "-X", "-r", "--require"})
_NO_SCRIPT = frozenset({"-c", "-m", "-e", "-p", "--eval", "--print"})
#: A shell's one-letter options, alone or run together (`-c`, `-lc`, `-eo`),
#: and what an option that ends the options says follows: a command
#: string, or no script file (a shell's stdin, `python -m`, `node -e`).
_CLUSTER = re.compile(r"[-+][A-Za-z]+")
_STRING, _NO_FILE = "a command string", "no script file"
_ASSIGNMENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*=")


def _executed(command: str) -> "list[str]":
    """The file each simple command of COMMAND executes, as written: past
    `VAR=value` and `env`, the program, or a known interpreter's script."""
    try:
        lexer = shlex.shlex(command, posix=True, punctuation_chars=True)
        lexer.whitespace_split = True
        words = list(lexer)
    except ValueError:
        return []
    return [path for simple in _simple_commands(words) for path in _program(simple)]


def _simple_commands(words: "list[str]") -> "list[list[str]]":
    """WORDS split at `;`, `&&`, `|` and the like, each redirection and its
    target dropped: a redirected-to path is written, never executed."""
    commands: "list[list[str]]" = [[]]
    for before, word in zip([""] + words, words):
        kind = _operator(word)
        if kind == "separator":
            commands.append([])
        elif not (kind or _operator(before) == "redirection"):
            commands[-1].append(word)
    return [simple for simple in commands if simple]


def _operator(word: str) -> str:
    """What shell operator WORD is: "redirection", "separator", or "" (a word)."""
    if not set(word) <= set("<>&|;()"):
        return ""
    return "redirection" if set(word) & set("<>") else "separator"


def _program(words: "list[str]") -> "list[str]":
    """The file one simple command executes (none for a script it cannot name)."""
    while words and (words[0] == "env" or _ASSIGNMENT.match(words[0])):
        words = words[1:]
    if not words or os.path.basename(words[0]) not in _INTERPRETERS:
        return words[:1]
    return _script(os.path.basename(words[0]) in _SHELLS, words[1:])


def _script(shell: bool, arguments: "list[str]") -> "list[str]":
    """The script an interpreter's ARGUMENTS name, past its options; a
    shell's `-c` string read as a command of its own, and none after a
    shell's `-s` (it reads standard input; the next words are arguments)."""
    while arguments and arguments[0].startswith(("-", "+")):
        option = _option(shell, arguments[0])
        if option in (_STRING, _NO_FILE):
            return _executed(arguments[1]) if option == _STRING and len(arguments) > 1 else []
        arguments = arguments[2:] if option in _VALUED else arguments[1:]
    return arguments[:1]


def _option(shell: bool, option: str) -> str:
    """What an interpreter's OPTION says follows it: `_NO_FILE` after one
    of `_NO_SCRIPT` (not a shell's: `bash -e` is errexit) or a shell's `s`
    (it reads standard input; the next words are its arguments),
    `_STRING` after a shell's `c`, alone or run together (`-lc`, `-ec`),
    else the option, a shell's cluster as its last letter (`-eo` takes a
    value as `-o` does)."""
    if not shell:
        return _NO_FILE if option in _NO_SCRIPT else option
    if not _CLUSTER.fullmatch(option):
        return option
    if "c" in option[1:]:
        return _STRING
    return _NO_FILE if "s" in option[1:] else option[0] + option[-1]


def registered_scripts(document: dict, client: str = "claude") -> "set[str]":
    """The files of CLIENT's installed tree a handler of ours in DOCUMENT runs."""
    found: "set[str]" = set()
    for entries in document.get("hooks", {}).values():
        for _group, hook in owned_hooks(entries, client):
            found |= _ours(hook, client)[1]
    return found


def owned_hooks(entries: list, client: str = "claude") -> "list[tuple[dict | None, dict]]":
    """`(group, handler)` for each handler of ours in one event's entries.

    Windsurf lists handlers under the event directly (no group: `None`);
    every other client lists matcher groups that hold handlers.
    """
    if client == "windsurf":
        return [(None, hook) for hook in entries if is_ours(hook, client)]
    return [
        (group, hook)
        for group in entries
        for hook in group.get("hooks", [])
        if is_ours(hook, client)
    ]


def entry_state(document: dict, event: str, script: str, client: str = "claude") -> str:
    """Same three states for the `settings.json` entry."""
    ours = owned_hooks(document.get("hooks", {}).get(event, []), client)
    if not ours:
        return "absent"
    if len(ours) != 1:
        return "drifted"
    group, hook = ours[0]
    if hook != handler_for(event, script, client):
        return "drifted"
    if group is not None and group.get("matcher") != matcher_for(client, event):
        return "drifted"
    return "in step"


def unexpected_owned_entries(document: dict, client: str = "claude") -> list[str]:
    """VelesDB handlers living under an event this version does not own."""
    expected_events = {event for event, _script in hooks_for(client)}
    unexpected = []
    for event, entries in document.get("hooks", {}).items():
        if event in expected_events:
            continue
        count = len(owned_hooks(entries, client))
        if count:
            unexpected.append(f"{event}: {count} unexpected owned entr(y/ies)")
    return unexpected


def merge_entries(document: dict, client: str = "claude") -> dict:
    """Put this client's entries in, leaving every foreign hook untouched."""
    document = strip_entries(document, client)
    hooks = document.setdefault("hooks", {})
    for event, script in hooks_for(client):
        if client == "windsurf":
            hooks.setdefault(event, []).append(handler_for(event, script, client))
            continue
        group: dict = {"hooks": [handler_for(event, script, client)]}
        matcher = matcher_for(client, event)
        if matcher is not None:
            group["matcher"] = matcher
        hooks.setdefault(event, []).append(group)
    return document


def strip_entries(document: dict, client: str = "claude") -> dict:
    """Remove ours, and only ours. An event left with no hook at all loses its
    key, so an uninstall does not leave empty scaffolding behind."""
    hooks = document.get("hooks", {})
    for event in list(hooks):
        survivors = foreign_entries(hooks[event], client)
        if survivors:
            hooks[event] = survivors
        else:
            del hooks[event]
    if not hooks:
        document.pop("hooks", None)
    return document


def foreign_entries(entries: list, client: str = "claude") -> list:
    """One event's entries without ours; a group left with no handler goes."""
    if client == "windsurf":
        return [hook for hook in entries if not is_ours(hook, client)]
    groups = []
    for group in entries:
        survivors = [hook for hook in group.get("hooks", []) if not is_ours(hook, client)]
        if survivors:
            kept = dict(group)
            kept["hooks"] = survivors
            groups.append(kept)
    return groups


def write_settings(document: dict, client: str = "claude", cleanup: "Callable | None" = None) -> "list[tuple[Path, OSError]]":
    """Back up, then replace atomically; a failure changes nothing.

    The document is serialized consistently with two-space indentation and a
    trailing newline. Semantic content outside this tool's entries is kept.
    Existing permissions are preserved; a new registry starts private (0600).
    The backup and the new document are written in full beside the registry
    before either is renamed into place, and a rename that fails undoes the
    other: the registry's directory is then as it was (no new
    `.velesdb-backup`, and a backup that was there kept as it was). When
    the undoing fails too, `WriteFailed` names every file it left, with the
    write's own error as its cause.

    Returns:
        What could not be removed once the new registry was in place (the
        backup that was there, set aside): each path, with its error. The
        write itself stands; a leftover never rolls it back. CLEANUP removes
        it (`removed` by default); a caller that reports a Ctrl-C passes one
        that says the write stands (the installer's `removed_after_commit`).
    """
    registry = settings_path(client)
    path = settings_write_target(client)
    path.parent.mkdir(parents=True, exist_ok=True)
    mode = stat.S_IMODE(path.stat().st_mode) if path.is_file() else 0o600
    text = json.dumps(document, indent=2, ensure_ascii=False) + "\n"
    staged: "list[Path]" = []
    try:
        backup_staging = _staged(path, "backup-staging", mode, path.read_bytes(), staged) if path.is_file() else None
        # mkstemp creates mode 0600 before the first byte is written, avoiding
        # a transient world-readable registry under a permissive umask.
        staging = _staged(path, "staging", mode, text.encode("utf-8"), staged)
        left = _rename_into_place(registry, path, staging, backup_staging, cleanup)
    except BaseException as error:
        stuck = removed(staged)
        if isinstance(error, Exception):
            _raise_with_leftovers(registry, error, stuck)
        raise
    if registry.is_symlink() and not registry.samefile(path):
        raise SystemExit(f"registry symlink changed during update: {registry}")
    return left


def _raise_with_leftovers(registry: Path, error: Exception, stuck: "list[tuple[Path, OSError]]") -> None:
    """Raise ERROR as a `WriteFailed` naming what it left, when it left anything."""
    if not stuck and not isinstance(error, WriteFailed):
        return
    paths = tuple(path for path, _error in stuck)
    undoing = tuple((undo_error, path) for path, undo_error in stuck)
    if isinstance(error, WriteFailed):
        raise WriteFailed(
            error.path, False, error.leftovers + paths, error.restores + undoing
        ) from error.__cause__
    raise WriteFailed(registry, False, paths, undoing) from error


def removed(paths: "Iterable[Path]") -> "list[tuple[Path, OSError]]":
    """The one undo step: remove each of PATHS that is there (a directory
    with all it holds), as far as it goes, and check it went. Returns those
    still there, each with the error that kept it."""
    stuck = []
    for path in paths:
        try:
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path)
            else:
                path.unlink(missing_ok=True)
        except OSError as exc:
            stuck.append((path, exc))
            continue
        if os.path.lexists(path):
            stuck.append((path, OSError(errno.EEXIST, "still there once removed", str(path))))
    return stuck


def _staged(path: Path, kind: str, mode: int, content: bytes, made: "list[Path]") -> Path:
    """CONTENT written in full to a new hidden file beside PATH, with MODE.
    The file is added to MADE before a byte is written, so the caller's
    undo removes it, and names it when it cannot."""
    descriptor, name = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.{kind}-")
    staging = Path(name)
    made.append(staging)
    with os.fdopen(descriptor, "wb") as handle:
        handle.write(content)
    os.chmod(staging, mode)
    return staging


def _rename_into_place(
    registry: Path, path: Path, staging: Path, backup_staging: "Path | None" = None, cleanup: "Callable | None" = None
) -> "list[tuple[Path, OSError]]":
    """Rename BACKUP_STAGING onto PATH's backup and STAGING onto PATH, both
    or neither: when one fails, the backup that was there is put back (or
    the new one removed) before the error is raised again. Returns what
    could not be removed once both are in place, by CLEANUP
    (`write_settings`)."""
    if backup_staging is None:
        os.replace(staging, path)
        return []
    backup = path.with_name(path.name + ".velesdb-backup")
    kept = _set_aside(registry, backup)
    try:
        os.replace(backup_staging, backup)
        os.replace(staging, path)
    except BaseException as error:
        _put_backup_back(registry, error, backup, kept)
        raise
    return (cleanup or removed)([kept] if kept is not None else [])


def _put_backup_back(registry: Path, error: BaseException, backup: Path, kept: "Path | None") -> None:
    """Put back the backup that was there (or remove the new one) after
    ERROR; when that fails too, raise a `WriteFailed` naming what is left
    (an interrupt is raised again as it was)."""
    try:
        if kept is not None:
            os.replace(kept, backup)
        else:
            backup.unlink(missing_ok=True)
    except OSError as restore_error:
        if not isinstance(error, Exception):
            return
        left = tuple(found for found in (backup, kept) if found is not None and os.path.lexists(found))
        raise WriteFailed(registry, False, left, ((restore_error, backup),)) from error


def _set_aside(registry: Path, backup: Path) -> "Path | None":
    """Move an existing BACKUP (a file or a link, as it is) to a new hidden
    name beside it, and return that name; `None` when there is none. When
    the move fails and its placeholder cannot be removed, a `WriteFailed`
    names it, with the move's error as the cause."""
    if not os.path.lexists(backup):
        return None
    descriptor, name = tempfile.mkstemp(dir=backup.parent, prefix=f".{backup.name}.kept-")
    os.close(descriptor)
    kept = Path(name)
    try:
        os.replace(backup, kept)
    except BaseException as error:
        stuck = removed([kept])
        if stuck and isinstance(error, Exception):
            _raise_with_leftovers(registry, error, stuck)
        raise
    return kept
