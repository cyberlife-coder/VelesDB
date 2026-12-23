"""Where each agent client keeps its hooks, and what its registry holds.

The client half of `sync-agent-hooks.py`: each client's root, hook table and
matchers, the exact handler this installer owns for an event, and the
reading, merging and atomic writing of the client's JSON registry
(`settings.json`, `hooks.json` or Devin's `config.json`). Nothing here
touches a hook script; the installer owns the trees and the composed
library and imports this module, which it ships beside (in a checkout, the
source bundle and the packaged wizard alike: `BUNDLED_RESOURCES`).

The registry belongs to its owner. A handler is ours if and only if its
command is byte-identical to a command an installer wrote, or a release's
by-hand instructions gave, for a file directly in this installer's tree
(`is_ours`, through `agent_hooks_commands`); every merge and strip works at
hook granularity so a foreign hook in the same group survives, and the
document is never printed. Every rename goes through `agent_hooks_renames`, and a write's
undo acts only on what it recorded.
"""

from __future__ import annotations

import errno
import json
import os
import stat
import sys
import shutil
from pathlib import Path
from typing import Iterable

from agent_hooks_commands import documented_script, names_tree, written_command, written_script
from agent_hooks_renames import Renames, new_file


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

    @property
    def standing(self) -> str:
        """Where the write left its client, as `Interrupted.standing` says it."""
        return "unchanged" if self.unchanged else "undone" if self.undone else "left"


class Interrupted(KeyboardInterrupt):
    """Ctrl-C, and where it left the client it landed on (`standing`: one of
    `agent_hooks_staging.STOPPED`'s outcomes, "unchanged" until a write
    began, "done" once the write stands, whatever is interrupted after its
    commit point), with every path it left (`leftovers`: what a write could not put back, or
    what its cleanup had not removed yet) and what it could not put back at
    all (`missing`: a target a put-back stopped before renaming back). It
    is a `KeyboardInterrupt`, so an in-process caller (the install wizard)
    stops on it; only the command line turns it into exit 130 and one line:
    `line` once the run has said where its clients stand
    (`interrupted_line`), else "interrupted; nothing changed"."""

    def __init__(
        self, standing: str = "unchanged", leftovers: "Iterable[Path]" = (), line: "str | None" = None,
        missing: "Iterable[Path]" = (),
    ) -> None:
        super().__init__()
        self.standing = standing
        self.leftovers = tuple(leftovers)
        self.line = line
        self.missing = tuple(missing)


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
    return written_command(hooks_target(client), script)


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
    """Whether HOOK is ours, and the file of CLIENT's installed tree it
    runs: one read of the command, so `is_ours`, `registered_scripts`,
    `--check` and `--uninstall` never disagree.

    A handler is ours if and only if its command is byte-identical to a
    command an installer wrote (`agent_hooks_commands.written_script`), or
    a release's by-hand instructions gave (`documented_script`), for a file
    directly in the tree. Any other command is not, whatever it runs: the
    user's handler stays theirs (`handlers_left`).
    """
    command, tree = hook.get("command", ""), hooks_target(client)
    scripts = [script for _event, script in hooks_for(client)]
    name = written_script(command, tree) or documented_script(command, tree, scripts)
    return name is not None, ({name} if name is not None else set())


def handlers_left(document: dict, client: str = "claude") -> "list[str]":
    """The event of each handler in DOCUMENT that names CLIENT's tree
    (`agent_hooks_commands.names_tree`) and is not ours: an install and an
    uninstall leave it in place, every mode names it, and `--check --strict`
    fails on it."""
    left, tree = [], hooks_target(client)
    for event, entries in document.get("hooks", {}).items():
        hooks = entries if client == "windsurf" else [hook for group in entries for hook in group.get("hooks", [])]
        left += [event for hook in hooks if names_tree(hook.get("command"), tree) and not is_ours(hook, client)]
    return left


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


class Commit:
    """A write's commit point, its last rename (`rename`, through the
    rename primitive): the write stands (`done`) once that rename happened,
    which is read off the disk (its source gone) at the first look after
    a Ctrl-C stopped it, never after an `OSError`, and kept, so the undo
    that follows a write that did not stand, which removes that source too,
    cannot turn it into one that did. A Ctrl-C anywhere, the instructions around the rename
    included, is read the same way on every platform. `pending` is every
    path the write's run still has to remove once it stands (what a Ctrl-C
    after it names when still there); STANDS is a write that needs no
    rename (an uninstall whose registry holds none of ours); `cleanup`
    removes what the write set aside (`removed`), and the installer's own
    (`agent_hooks_staging.RunCommit`) says the write stands on a Ctrl-C
    there."""

    def __init__(self, pending: "Iterable[Path]" = (), stands: bool = False) -> None:
        self.pending: "list[Path]" = list(pending)
        self.moves = Renames()
        self._stands = stands

    @property
    def done(self) -> bool:
        return self._stands or any(move.happened for move in self.moves.moves)

    def rename(self, source: Path, target: Path) -> None:
        self.moves.rename(source, target)

    def cleanup(self, paths: "list[Path]") -> "list[tuple[Path, OSError]]":
        return removed(paths)


def write_settings(document: dict, client: str = "claude", commit: "Commit | None" = None) -> "list[tuple[Path, OSError]]":
    """Back up, then replace atomically; a failure changes nothing.

    The document is serialized consistently with two-space indentation and a
    trailing newline. Semantic content outside this tool's entries is kept.
    Existing permissions are preserved; a new registry starts private (0600).
    The backup and the new document are written in full beside the registry
    (each file named before it is created) before either is renamed into
    place. Before the commit, whatever stopped the write, its undo renames
    back every rename that happened (`Renames.undo`: the backup that was
    there is put back, never removed) and removes the files it created: the
    registry's directory is then as it was. When the undoing fails too,
    `WriteFailed` names every file it left, with the write's own error as
    its cause.

    Returns:
        What could not be removed once the new registry was in place (the
        backup that was there, set aside): each path, with its error. The
        write itself stands; a leftover never rolls it back. COMMIT (a
        `Commit` by default) renames the new registry into place and removes
        what was set aside: a caller that reports a Ctrl-C reads COMMIT's
        `done` (the new registry's staging file gone), never where the code
        stood, and it is read here before the undo removes that file.
    """
    commit = commit if commit is not None else Commit()
    registry = settings_path(client)
    path = settings_write_target(client)
    path.parent.mkdir(parents=True, exist_ok=True)
    mode = stat.S_IMODE(path.stat().st_mode) if path.is_file() else 0o600
    text = json.dumps(document, indent=2, ensure_ascii=False) + "\n"
    made: "list[Path]" = []
    moves = Renames()
    try:
        backup_staging = _staged(path, "backup-staging", mode, path.read_bytes(), made) if path.is_file() else None
        # A new file is created private (0600) before its first byte is
        # written, avoiding a transient world-readable registry.
        staging = _staged(path, "staging", mode, text.encode("utf-8"), made)
        left = _rename_into_place(path, (staging, backup_staging), moves, made, commit)
        if registry.is_symlink() and not registry.samefile(path):
            raise SystemExit(f"registry symlink changed during update: {registry}")
    except BaseException as error:
        _undo_unless_committed(registry, error, (made, moves), commit)
        raise
    return left


def _undo_unless_committed(registry: Path, error: BaseException, wrote: "tuple[list[Path], Renames]",
                           commit: Commit) -> None:
    """Undo a write ERROR stopped, unless COMMIT says it stands (read off
    the disk first: the undo takes the staging file away): every rename of
    WROTE that happened is put back, then every file it made that no rename
    left holding something is removed; a failure that left any is raised
    as a `WriteFailed`, and a Ctrl-C (ERROR, or one in the undo) as
    `interrupted_undo` says."""
    if commit.done:
        return
    made, moves = wrote
    try:
        put_back = moves.undo()
        stuck = removed(path for path in made if not moves.holds(path))
        if isinstance(error, KeyboardInterrupt):
            raise error
    except KeyboardInterrupt:
        raise interrupted_undo(error, moves, made) from None
    if isinstance(error, Exception):
        _raise_with_leftovers(registry, error, stuck, put_back, moves.left())


def interrupted_undo(error: BaseException, moves: Renames, made: "list[Path]", clean: str = "unchanged") -> Interrupted:
    """Where a Ctrl-C leaves a write ERROR stopped, however far its undo
    went, read off the disk: "left", naming what ERROR already did, what
    each of MOVES that stands left where it put it, each of MADE (what the
    write created) still there, and what was moved away with nothing in its
    place; CLEAN when there is none of these. The one account of it, for
    the registry's undo and the hook tree's (`agent_hooks_staging`)."""
    named = [*getattr(error, "leftovers", ()), *made, *moves.left()]
    left = [path for path in dict.fromkeys(named) if os.path.lexists(path)]
    missing = [*getattr(error, "missing", ()), *moves.gone(made)]
    return Interrupted("left" if left or missing else clean, left, missing=missing)


def _raise_with_leftovers(registry: Path, error: Exception, stuck: "list[tuple[Path, OSError]]",
                          put_back: "list[tuple[Path, OSError]]" = (), held: "list[Path]" = ()) -> None:
    """Raise ERROR as a `WriteFailed` naming what it left (what a rename
    put back could not move again, HELD, then STUCK), when it left anything."""
    if not stuck and not put_back and not isinstance(error, WriteFailed):
        return
    paths = tuple(held) + tuple(path for path, _error in stuck)
    undoing = tuple((undo_error, path) for path, undo_error in [*put_back, *stuck])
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
    The file is added to MADE before it exists (`new_file`), so the
    caller's undo removes it, and names it when it cannot."""
    descriptor, staging = new_file(path.parent, f".{path.name}.{kind}-", made)
    with os.fdopen(descriptor, "wb") as handle:
        handle.write(content)
    os.chmod(staging, mode)
    return staging


def _rename_into_place(
    path: Path, staged: "tuple[Path, Path | None]", moves: Renames, made: "list[Path]", commit: Commit
) -> "list[tuple[Path, OSError]]":
    """Rename STAGED's backup staging onto PATH's backup (the backup that
    was there set aside first) and its staging onto PATH (the commit point:
    COMMIT's rename), every rename through MOVES; the caller's undo puts
    back those that happened when one fails or is interrupted before the
    commit. Returns what could not be removed once both are in place, by
    COMMIT's cleanup (`write_settings`)."""
    staging, backup_staging = staged
    if backup_staging is None:
        commit.rename(staging, path)
        return []
    backup = path.with_name(path.name + ".velesdb-backup")
    aside = _set_aside(backup, moves, made, commit)
    moves.rename(backup_staging, backup)
    commit.rename(staging, path)
    return commit.cleanup(aside)


def _set_aside(backup: Path, moves: Renames, made: "list[Path]", commit: Commit) -> "list[Path]":
    """Move an existing BACKUP (a file or a link, as it is) through MOVES to
    a new hidden name beside it, made (and named in MADE and COMMIT's
    pending) before the move, and return that name; none when there is no
    backup. The undo puts it back; once the write stands it is removed."""
    if not os.path.lexists(backup):
        return []
    descriptor, kept = new_file(backup.parent, f".{backup.name}.kept-", made)
    os.close(descriptor)
    commit.pending.insert(0, kept)
    moves.rename(backup, kept)
    return [kept]
