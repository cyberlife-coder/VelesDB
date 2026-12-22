#!/usr/bin/env python3
"""Keep supported agent hooks installed under the user's home in step with this repo.

## The defect this closes

The hooks a session actually runs live under `~/.claude/hooks/` or
`~/.codex/hooks/`, outside any repository — the same blind spot as the
installed skills of #1712. The Claude install had drifted in BOTH directions
at once when measured on 2026-08-02:

* the repository was ahead on the text — `session-start.sh` carried the
  corrected `{found, working, other_sessions}` guidance while the installed
  copy still told the model *"if it returns null, nothing was saved yet"*. The
  tool never returns null, so a model reading that never checks
  `other_sessions` and starts fresh on top of work a typo hid from it;
* the install was ahead on function — `lib/freshness.sh` and
  `update-daemon.sh` existed only there.

A mirror-the-repo installer would have deleted working code. So the source
absorbed the local layer first, and this tool exists only because the two
sides now describe the same thing.

## Two artefacts per client, not one

A hook is *scripts on disk* AND an entry in the client's registry
(`~/.claude/settings.json` or `~/.codex/hooks.json`). Either alone does
nothing: a script nobody registers never runs, an entry pointing at a missing
script fails every session. Both are reported, per hook and per client.

## The settings file belongs to its owner

It holds other people's hooks, a theme, permissions, a status line. This tool
touches exactly the entries that are ours: a hook command is ours if and only
if it is byte-identical to a command an installer wrote, or a release's
by-hand instructions gave, for a file directly in the installed hook tree. Any
other handler stays in place. One names the tree if and only if its command
holds, quotes aside and with or without its backslashes, the path of that
client's tree (absolute, from the home directory as `~`, `$HOME` or `${HOME}`,
or from `$CODEX_HOME` or `$DEVIN_CONFIG_HOME` when set), starting and ending
where a path does: every mode names each such handler, and `--check --strict`
fails on it.

The merge works at HOOK granularity, never at group granularity: on a real
machine `SessionStart` held a foreign hook and ours in the SAME group, so
replacing a group would silently delete the neighbour.

The document is never printed. A hook command carries paths and project names,
and a report that echoed it is how one ends up in a log.

## One shared library, composed per host

`lib/common.sh` exists once, as the composition source
`integrations/agent-hooks/shared/hooks/lib/common.sh`, and each host's copy
is generated from it into the staged tree at install time — `# >>> only:
<host>…` regions name the hosts a block belongs to. The repository holds the
text once; every installed tree still carries its own standalone copy, which
is what lets each host directory install without a reference back into the
repository (#2337).

Usage:
    python3 scripts/sync-agent-hooks.py --check                    # Claude; drift fails
    python3 scripts/sync-agent-hooks.py --check --strict           # Claude; absent, or not ours and naming the tree, fails
    python3 scripts/sync-agent-hooks.py --install --client codex   # repo -> ~/.codex
    python3 scripts/sync-agent-hooks.py --install --client windsurf # repo -> ~/.codeium/windsurf
    python3 scripts/sync-agent-hooks.py --install --client all     # every supported client
    python3 scripts/sync-agent-hooks.py --install --dry-run        # say it, write nothing
    python3 scripts/sync-agent-hooks.py --uninstall --client codex # remove ours, only ours
    python3 scripts/sync-agent-hooks.py --stage "$(mktemp -d)"     # installable trees, nowhere near HOME
    python3 scripts/sync-agent-hooks.py --stage DIR --client codex --dry-run # one host's tree, said, not written

A run that writes locks HOME (and a client root outside it) against every
other run, `--stage DIR` locks DIR once it is made, and a check takes a
shared lock. On Windows, which has no flock, runs
are not locked against each other: do not run two at once there. Ctrl-C
releases what the run locked and exits 130 with one line: before a client's
write stands, the write is put back (an uninstall's removals are not) and
the line says "interrupted; nothing changed", or where each client stands;
once it stands, the client is done and every path left behind is named.
"""

from __future__ import annotations

import signal
import sys


def _stopped_while_loading(_signal: int, _frame: object) -> None:
    """The SIGINT handler while this script loads its modules: a Ctrl-C
    then changed nothing, and ends the run as one (exit 130, one line, no
    traceback). `as_command` puts the default handler back."""
    print("interrupted; nothing changed", file=sys.stderr)
    raise SystemExit(130)


if __name__ == "__main__":
    signal.signal(signal.SIGINT, _stopped_while_loading)

import argparse  # noqa: E402
import contextlib  # noqa: E402
import os  # noqa: E402
import re  # noqa: E402
import shutil  # noqa: E402
from pathlib import Path  # noqa: E402
from typing import Callable, Iterable  # noqa: E402

# The client half — each client's root, hook table and JSON registry — sits
# beside this file in a checkout, the source bundle and the packaged wizard
# (which loads this script by path, so its directory is not on sys.path).
_HERE = str(Path(__file__).resolve().parent)
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

# devin_root and matcher_for are not used here: they are this script's
# names for the wizard and the installer's tests, as before the split.
from agent_hooks_registry import (  # noqa: E402,F401
    HOST_DIRS,
    client_root,
    devin_root,
    entry_state,
    handlers_left,
    hooks_for,
    hooks_target,
    hooks_write_target,
    matcher_for,
    merge_entries,
    owned_hooks,
    read_settings,
    registered_scripts,
    settings_path,
    settings_refusal,
    settings_write_target,
    source_for,
    strip_entries,
    unexpected_owned_entries,
    write_settings,
)
from agent_hooks_staging import (  # noqa: E402
    Leftovers,
    Interrupted,
    WriteFailed,
    RunCommit,
    as_command,
    held,
    interrupted_line,
    lock_directories,
    say_waiting,
    leftover_report,
    gone,
    past_commit,
    remove_installed,
    replace_tree,
    say_handlers,
    say_removal,
    say_states,
    say_unexpected,
    stage_all,
    stage_refusal,
    say_staged,
    staged_when_interrupted,
    read_failure,
    refused_stage,
    say_stopped,
    uninstall_standing,
    unusable_path,
    unwritable_path,
)

REPO = Path(__file__).resolve().parents[1]

#: The one place the shared library lives. Each host's `lib/common.sh` is
#: composed from it into the staged tree at install time, so the repository
#: holds the text once while every install still ships standalone (#2337).
#: `# >>> only: <host>…` / `# <<< only` regions are emitted only for the
#: named hosts; every other line passes verbatim. Regions never nest.
SHARED_LIB = REPO / "integrations" / "agent-hooks" / "shared" / "hooks" / "lib" / "common.sh"
ONLY_BEGIN = re.compile(r"^# >>> only: ([a-z-]+(?: +[a-z-]+)*)$")
ONLY_END = "# <<< only"


#: The composed artefact every staged tree carries. Not committed per host:
#: a copy under a host directory would be a second source of truth.
COMPOSED_LIB = "lib/common.sh"


#: Files an installed tree may hold that the repo does not ship. Same rule as
#: the skill installer's: one named file, never "anything extra", so a stale
#: script from an older version is still reported.
LOCAL_FILES: "tuple[str, ...]" = ("LOCAL.md",)


def source_files(client: str = "claude") -> "list[str]":
    source = source_for(client)
    files = sorted(
        str(p.relative_to(source)) for p in source.rglob("*") if p.is_file()
    )
    # The shared library is composed into every tree, so it is a shipped file
    # even though no host directory holds it.
    files.append(COMPOSED_LIB)
    return sorted(files)


def compose_library(host_dir: str) -> str:
    """Emit one host's `lib/common.sh` from the shared composition source.

    A `# >>> only: <dirs>` region is emitted only for the named hosts; every
    other line passes verbatim. Region markers are directives and never
    reach the artefact. Regions never nest, so a depth counter is enough;
    a malformed source refuses rather than emitting a silently
    half-written library.
    """
    if host_dir not in HOST_DIRS.values():
        raise SystemExit(f"compose_library: unknown hook host {host_dir!r}")
    out: list[str] = []
    # None outside a region; inside one, whether host_dir keeps its lines.
    region: "bool | None" = None
    for lineno, line in enumerate(
        SHARED_LIB.read_text(encoding="utf-8").splitlines(keepends=True), start=1
    ):
        state = _region_after(line.rstrip("\n"), lineno, region, host_dir)
        if state is _NOT_A_DIRECTIVE:
            if region is not False:
                out.append(line)
        else:
            region = state
    if region is not None:
        raise SystemExit(f"{SHARED_LIB}: an `only:` region is never closed")
    return "".join(out)


#: What `_region_after` returns for a line that is no region directive.
_NOT_A_DIRECTIVE = object()


def _region_after(text: str, lineno: int, region: "bool | None", host_dir: str):
    """The region state after the directive TEXT, or `_NOT_A_DIRECTIVE`."""
    opened = ONLY_BEGIN.match(text)
    if opened:
        return host_dir in _region_hosts(opened.group(1).split(), lineno, region)
    if text == ONLY_END:
        if region is None:
            raise SystemExit(f"{SHARED_LIB}:{lineno}: `# <<< only` opens nothing")
        return None
    return _NOT_A_DIRECTIVE


def _region_hosts(hosts: "list[str]", lineno: int, region: "bool | None") -> "list[str]":
    """The hosts an `only:` directive names, refused nested or unknown."""
    if region is not None:
        raise SystemExit(
            f"{SHARED_LIB}:{lineno}: nested `only:` region — regions "
            "stay flat so a reader can see what each host gets"
        )
    unknown = set(hosts) - set(HOST_DIRS.values())
    if unknown:
        raise SystemExit(
            f"{SHARED_LIB}:{lineno}: `only:` names unknown host(s) "
            f"{sorted(unknown)} — known hosts: {sorted(HOST_DIRS.values())}"
        )
    return hosts


def host_refusal(client: str) -> "str | None":
    """Why CLIENT's tree cannot be built, read without writing anything, or None.

    The one check of a host, for `stage_source` and for `--stage` (whose
    dry run must refuse what its real run refuses): every precondition the
    writer needs. The host's source tree must be a directory; a committed
    `lib/common.sh` under it would mean two sources of truth; the shared
    library must be readable UTF-8 and well formed, or it cannot be composed.
    """
    missing = source_refusal(client)
    if missing is not None:
        return missing
    committed = source_for(client) / "lib" / "common.sh"
    if committed.exists():
        return (
            f"{committed} must not exist — lib/common.sh is composed from "
            f"{SHARED_LIB.relative_to(REPO)}; a committed copy is the duplication "
            "this composition removes"
        )
    try:
        compose_library(HOST_DIRS[client])
    except SystemExit as exc:
        return str(exc)
    except (OSError, UnicodeDecodeError) as exc:
        reason = exc.strerror if isinstance(exc, OSError) and exc.strerror else str(exc)
        return f"{SHARED_LIB} cannot be read ({reason}): lib/common.sh is composed from it"
    return None


def source_refusal(client: str) -> "str | None":
    """Why the repository has no hook tree for CLIENT, or None: the one
    check of it, for every mode (an uninstall names what it removes from it)."""
    source = source_for(client)
    if not source.is_dir():
        return f"{source} is not a directory: the repository has no {HOST_DIRS[client]} hook tree"
    return None


def stage_source(client: str, staging: Path) -> None:
    """Build CLIENT's installable hooks tree at `staging`.

    The host's own scripts are copied; `lib/common.sh` is composed from the
    shared source so the staged tree is standalone. A host `host_refusal`
    refuses is refused before anything is copied.
    """
    refusal = host_refusal(client)
    if refusal is not None:
        raise SystemExit(refusal)
    source = source_for(client)
    shutil.copytree(source, staging)
    (staging / "lib").mkdir(parents=True, exist_ok=True)
    # Bytes, not text: a native Windows Python (the packaged install wizard)
    # would translate "\n" to "\r\n", and bash cannot parse a CRLF library.
    (staging / COMPOSED_LIB).write_bytes(compose_library(HOST_DIRS[client]).encode("utf-8"))


def expected_bytes(script: str, client: str = "claude") -> bytes:
    """What `script` must contain on disk — the source file's bytes, or the
    composed library's for `lib/common.sh`."""
    if script == COMPOSED_LIB:
        return compose_library(HOST_DIRS[client]).encode("utf-8")
    return (source_for(client) / script).read_bytes()


def script_state(script: str, client: str = "claude") -> str:
    """`in step` / `drifted` / `absent` for one script on disk."""
    installed = hooks_target(client) / script
    if installed.is_symlink():
        return "drifted"
    if not installed.is_file():
        return "drifted" if installed.exists() else "absent"
    if installed.read_bytes() != expected_bytes(script, client):
        return "drifted"
    return "in step"


def extra_installed_files(client: str = "claude") -> "list[str]":
    """Installed files the repo does not ship, minus the permitted local layer:
    the one set `--check` reports as unexpected and `--uninstall` names."""
    target = hooks_target(client)
    if not target.is_dir():
        return []
    present = {
        str(p.relative_to(target))
        for p in target.rglob("*")
        if p.is_file() or p.is_symlink()
    }
    return sorted(present - set(source_files(client)) - set(LOCAL_FILES))


def install_scripts(client: str = "claude", then: "Callable[[], Leftovers] | None" = None, commit=None) -> Leftovers:
    """Replace CLIENT's hook tree by rename, carrying the local layer across,
    then run THEN (the registry write, by COMMIT) with the new tree in place;
    a failure of either before COMMIT is done puts back what was there
    (`replace_tree`). Returns what could not be removed once both were in
    place."""
    target = hooks_write_target(client)
    return replace_tree(target, lambda staging: _stage_with_local_layer(client, target, staging), then, commit)


def _stage_with_local_layer(client: str, target: Path, staging: Path) -> None:
    """Stage CLIENT's tree, carrying the installed local layer across."""
    stage_source(client, staging)
    for name in LOCAL_FILES:
        if (target / name).is_file():
            shutil.copy2(target / name, staging / name)


def installed_shipped_files(client: str = "claude") -> "list[str]":
    """The files this repository ships that are installed for CLIENT."""
    target = hooks_target(client)
    if not target.is_dir():
        return []
    return [name for name in source_files(client) if (target / name).is_file() or (target / name).is_symlink()]


def our_entry_count(document: dict, client: str = "claude") -> int:
    """How many handlers of ours the registry DOCUMENT holds, under any event."""
    return sum(len(owned_hooks(entries, client)) for entries in document.get("hooks", {}).values())


def uninstall_scripts(client: str, names: "list[str]") -> Leftovers:
    """Remove NAMES from CLIENT's installed tree as far as it goes, keeping
    machine-local files; what could not be removed (`remove_installed`)."""
    return remove_installed(hooks_write_target(client), names)


def unexpected_files(client: str, document: dict) -> "tuple[list[str], list[str]]":
    """The installed files this source does not ship (`extra_installed_files`),
    split: those a handler of ours in DOCUMENT runs, then the others."""
    ours = registered_scripts(document, client)
    extras = extra_installed_files(client)
    return [name for name in extras if name in ours], [name for name in extras if name not in ours]


def collect_states(client: str = "claude") -> "tuple[list[str], list[str], list[str]]":
    """`(in step, drifted, absent)` lines, one per artefact."""
    document = read_settings(client)
    fine, drifted, absent = [], [], []
    event_scripts = {script for _event, script in hooks_for(client)}
    for event, script in hooks_for(client):
        for what, state in (
            (f"{script}", script_state(script, client)),
            (f"{event} entry", entry_state(document, event, script, client)),
        ):
            {"in step": fine, "drifted": drifted, "absent": absent}[state].append(what)
    # A shipped file no event names — lib/common.sh and friends — drifts just
    # as silently as an event script, and until now nothing compared it.
    for relative in source_files(client):
        if relative in event_scripts:
            continue
        state = script_state(relative, client)
        {"in step": fine, "drifted": drifted, "absent": absent}[state].append(relative)
    return fine, drifted, absent


def _link_refusal(client: str) -> "str | None":
    """A registry that is not a file or a link to one, or a hook tree that
    is a link or holds one: what no mode follows. `None` otherwise."""
    try:
        settings_write_target(client)
        hooks_write_target(client)
    except SystemExit as exc:
        return str(exc)
    return None


def _unsafe_destination(client: str, installing: bool) -> "str | None":
    """Why the registry or the hook tree may not be written, or `None`.

    Read off the paths alone: what `_link_refusal` refuses; for an install
    a directory either is to be created in that cannot be (a link to
    nothing, or a file) — an uninstall creates nothing: where no directory
    can be, nothing is installed and it has nothing to do; and, in both, a
    directory written in that cannot be written.
    """
    refusal = _link_refusal(client)
    if refusal is None and installing:
        refusal = unusable_path(settings_path(client).parent) or unusable_path(hooks_target(client).parent)
    if refusal is not None:
        return refusal
    found = (unwritable_path(path) for path in _written_directories(client, installing))
    return next((message for message in found if message is not None), None)


def _written_directories(client: str, installing: bool) -> "list[Path]":
    """The directories an install or an uninstall of CLIENT writes in.

    An install writes beside the registry and beside the hook tree (each
    directory created as needed, so its nearest existing ancestor is what
    is written), and empties the tree it replaces. An uninstall writes only
    where something of ours is: beside a registry that holds an entry of
    ours, and in each directory holding a shipped file (an emptied
    directory is removed where it can be, and kept where it cannot).
    """
    registry, tree = settings_write_target(client), hooks_target(client)
    if not installing:
        return _uninstalled_directories(client, registry, tree)
    found = [registry.parent, tree.parent]
    if tree.is_dir():
        found += [tree, *(path for path in tree.rglob("*") if path.is_dir())]
    return found


def _uninstalled_directories(client: str, registry: Path, tree: Path) -> "list[Path]":
    """Where an uninstall of CLIENT writes: beside a registry holding an
    entry of ours (a document that cannot be used is refused by name,
    `settings_refusal`, never read here), and beside each shipped file."""
    readable = registry.is_file() and settings_refusal(client) is None
    ours = readable and our_entry_count(read_settings(client), client) > 0
    files = {(tree / name).parent for name in installed_shipped_files(client)}
    return ([registry.parent] if ours else []) + sorted(files)


@contextlib.contextmanager
def _writing(path: Path, undone: bool = False):
    """Raise an `OSError` while PATH is written as `WriteFailed(PATH, UNDONE)`."""
    try:
        yield
    except OSError as exc:
        raise WriteFailed(path, undone) from exc


def _missing_jq(installed: bool) -> "list[str]":
    """The missing runtime dependency of an installed tree, printed."""
    if not installed or shutil.which("jq") is not None:
        return []
    print("  jq: absent (installed hooks cannot evaluate their payloads)")
    return ["runtime dependency missing: jq"]


#: What `--check --strict` says of each handler that names the tree and is not ours.
_REFUSED_BY_STRICT = ("a handler under {event} names the installed hook tree and is not ours: "
                      "an install leaves it, remove it by hand")


def run_check(strict: bool, client: str = "claude") -> int:
    unsafe = _link_refusal(client)
    if unsafe is not None:
        print(f"Unsafe agent-hook installation: {unsafe}", file=sys.stderr)
        return 1
    fine, drifted, absent = collect_states(client)
    extras, document = extra_installed_files(client), read_settings(client)
    extra_entries, kept = unexpected_owned_entries(document, client), handlers_left(document, client)
    say_states((fine, drifted, absent), extras, extra_entries)
    say_handlers("found", kept, client)

    dependency = _missing_jq(bool(fine or drifted))

    problems = (
        list(drifted)
        + extras
        + extra_entries
        + dependency
        + (absent + [_REFUSED_BY_STRICT.format(event=event) for event in kept] if strict else [])
    )
    if problems:
        print(
            "\nAgent hook(s) are not in step with the repository:\n\n    "
            + "\n    ".join(problems)
            + "\n\nThe repository is the source of truth. Re-sync with:\n"
            f"    python3 scripts/sync-agent-hooks.py --install --client {client}\n",
            file=sys.stderr,
        )
        return 1
    if absent:
        print("\n  (absent hooks are not treated as drift here; --strict makes them fail)")
    return 0


def _jq_refusal() -> "str | None":
    """Why no hook may be installed on this machine, or `None`."""
    if shutil.which("jq") is None:
        return "jq is required by every installed hook; refusing to install an inert guard"
    return None


def _print_install_plan(
    client: str, pending: "list[str]", extras: "list[str]", extra_entries: "list[str]"
) -> None:
    """What `--install` would do, as `--dry-run` reports it."""
    print(
        f"  would install {len(source_files(client))} file(s) "
        f"into {hooks_target(client)}"
    )
    print(
        f"  would reconcile {len(hooks_for(client))} entr(y/ies) "
        f"in {settings_path(client)}"
    )
    for name in pending:
        print(f"  would repair: {name}")
    for name in extras:
        print(f"  would remove unexpected file: {name}")
    for name in extra_entries:
        print(f"  would remove unexpected registry entry: {name}")
    if not pending and not extras and not extra_entries:
        print("  would change nothing — already in step")


def run_install(dry_run: bool, client: str = "claude") -> int:
    refusal = host_refusal(client) or _jq_refusal()
    if refusal is not None:
        print(refusal, file=sys.stderr)
        return 1
    # Validate linked destinations before any mutation so a broken dotfile
    # link cannot leave an otherwise refused install half-applied.
    settings_write_target(client)
    hooks_write_target(client)
    _, drifted, absent = collect_states(client)
    extras = extra_installed_files(client)
    document = read_settings(client)
    extra_entries, kept = unexpected_owned_entries(document, client), handlers_left(document, client)
    if dry_run:
        _print_install_plan(client, drifted + absent, extras, extra_entries)
        say_handlers("would leave", kept, client)
        return 0
    # The install stands once its registry's rename happened (COMMIT's done:
    # the staging file gone): a Ctrl-C after it says installed, wherever
    # the code stood.
    commit = RunCommit()
    with past_commit(commit):
        left = install_scripts(client, then=lambda: _register(client, commit), commit=commit)
        for _event, script in hooks_for(client):
            print(f"  installed {script}")
        print(f"  reconciled {len(hooks_for(client))} entr(y/ies) in {settings_path(client).name}")
        say_handlers("left", kept, client)
        _say_leftovers(left)
    return 0


def _register(client: str, commit: RunCommit) -> Leftovers:
    """Write CLIENT's entries into its registry: the second half of an install.
    An `OSError` from `write_settings` left the registry as it was; one
    whose undoing failed is a `WriteFailed` naming what it left. Its rename
    (COMMIT's) is the install's commit point."""
    with _writing(settings_path(client), undone=True):
        return write_settings(merge_entries(read_settings(client), client), client, commit)


def _say_leftovers(left: Leftovers) -> None:
    """Name what a run that succeeded could not remove: it stands, and those are left."""
    for line in leftover_report(left):
        print(line)


def run_uninstall(dry_run: bool, client: str = "claude") -> int:
    target, registry = hooks_target(client), settings_path(client)
    # Refuse unsafe links before changing either half of the installation.
    settings_write_target(client)
    hooks_write_target(client)
    document = read_settings(client)
    files, entries = installed_shipped_files(client), our_entry_count(document, client)
    ours, foreign = unexpected_files(client, document)
    kept = handlers_left(document, client)
    if dry_run:
        say_removal("would remove", len(files), entries, target, registry)
        say_unexpected(("would remove", "would leave"), ours, foreign, target)
        say_handlers("would leave", kept, client)
        for name in LOCAL_FILES:
            if (target / name).is_file():
                print(f"  would preserve machine-local {name}")
        return 0
    # A registry holding none of ours is not rewritten, nor backed up: the
    # first file removed is then the change. Its registry written (COMMIT's
    # done), an uninstall stands part way until its files go, and a Ctrl-C
    # names every hook file still there.
    hook_files = [hooks_write_target(client) / name for name in files + ours]
    commit, left = RunCommit(hook_files, stands=not entries), []
    with past_commit(commit, lambda: uninstall_standing(hook_files, bool(entries))):
        if entries:
            with _writing(registry, undone=True):
                left = write_settings(strip_entries(document, client), client, commit)
        stuck = _removed_files(client, files + ours)
        _say_uninstalled(client, (files, ours, foreign, kept), entries, (stuck, left))
        _say_leftovers(left)
    return 0


def _say_uninstalled(client: str, found: "tuple[list[str], list[str], list[str], list]", entries: int,
                     stopped: "tuple[dict[str, BaseException], Leftovers]") -> None:
    """Say what an uninstall removed from CLIENT's tree, and the handlers it
    left (FOUND's last); when a file could not be removed (STOPPED's
    first), raise how it stands (`_raise_left_part_way`, STOPPED's second
    named with it)."""
    files, ours, foreign, kept = found
    stuck, left = stopped
    gone_files, gone_ours = gone(files, stuck), gone(ours, stuck)
    changed = bool(gone_files or gone_ours or entries)
    if changed or not stuck:
        say_removal("removed", len(gone_files), entries, hooks_target(client), settings_path(client))
    say_unexpected(("removed", "left"), gone_ours, foreign, hooks_target(client))
    say_handlers("left", kept, client)
    if stuck:
        _raise_left_part_way(client, stuck, left, changed)


def _removed_files(client: str, names: "list[str]") -> "dict[str, BaseException]":
    """Remove NAMES from CLIENT's tree; each one still there, with the error
    that kept it (a failure that names none keeps every one still there)."""
    tree = hooks_write_target(client)
    try:
        stuck = {str(path.relative_to(tree)): error for path, error in uninstall_scripts(client, names)}
    except OSError as exc:
        stuck = {name: exc for name in names if os.path.lexists(tree / name)}
        stuck = stuck or {"": exc}
    return stuck


def _raise_left_part_way(client: str, stuck: "dict[str, BaseException]", left: Leftovers, changed: bool) -> None:
    """Raise what kept an uninstall from removing every file: left part way,
    every path left named, once it changed something; unchanged otherwise."""
    tree = hooks_write_target(client)
    leftovers = [tree / name for name in stuck if name] + [path for path, _error in left]
    failed = WriteFailed(hooks_target(client), False, leftovers if changed else (), unchanged=not changed)
    raise failed from next(iter(stuck.values()))


def stage_refusals(raw: str, clients: "tuple[str, ...]", holding: bool = True) -> "list[str]":
    """Everything that refuses `--stage raw` for `clients`, decided before
    anything is written: the target first (what it holds only when
    HOLDING: a run that writes reads that under its lock, `stage_all`),
    then every host (each message once — a malformed shared library
    refuses every host alike)."""
    refusal = stage_refusal(raw, holding)
    if refusal is not None:
        return [refused_stage(refusal)]
    found = (host_refusal(client) for client in clients)
    return list(dict.fromkeys(message for message in found if message is not None))


def run_stage(raw: str, clients: "tuple[str, ...]" = tuple(HOST_DIRS), dry_run: bool = False) -> int:
    """Build the installable hooks tree of each of `clients` under `target/<host>/`.

    What `--install` would lay down, written nowhere near HOME: the harness
    runs hooks from these staged trees, which is also how the composed
    library gets exercised with `shared/` absent. Every selected host is
    validated before anything is written, in both modes: a dry run refuses
    what a real run refuses, and a refused real run leaves no host staged.
    A dry run then says which trees it would build and writes nothing.

    A new tree every time: a staged tree is copied from or inspected, and one
    replaced in part would mix two versions of the hooks.
    """
    refusals = stage_refusals(raw, clients, holding=dry_run)
    for message in refusals:
        print(message, file=sys.stderr)
    if refusals:
        return 1
    target = Path(raw)
    commit = RunCommit()
    with staged_when_interrupted(clients), past_commit(commit):
        failure, left = stage_all(target, clients, stage_source, commit) if not dry_run else (None, [])
        if failure is not None:
            print(failure, file=sys.stderr)
            return 1
        say_staged(target, clients, dry_run, left)
    return 0


def _client_refusals(client: str, installing: bool) -> "list[str]":
    """CLIENT's full no-write check: its document, its destinations, and for
    an install its source tree — present, and everything `--stage` checks
    of it (`host_refusal`), since an install stages it the same way."""
    found = [settings_refusal(client), _unsafe_destination(client, installing)]
    if installing:
        found.append(host_refusal(client) or _jq_refusal())
    else:
        found.append(_uninstall_source_refusal(client))
    return [message for message in found if message is not None]


def _uninstall_source_refusal(client: str) -> "str | None":
    """An uninstall removes the files the repository ships for CLIENT, named
    from its source tree: without one it cannot tell which, and removes none."""
    missing = source_refusal(client)
    if missing is None:
        return None
    return f"{missing}: the hook files an install put in place cannot be named without it, so nothing was removed"


def write_refusals(clients: "tuple[str, ...]", installing: bool) -> "list[str]":
    """Print and return why `--install` or `--uninstall` may not write for
    any of `clients`, each message once.

    Every selected client is checked before any is written, dry run or not:
    `--client all` writes nothing when one client's document, destination
    or source refuses, and its dry run refuses what its real run refuses.
    """
    return _said(message for client in clients for message in _client_refusals(client, installing))


def check_refusals(clients: "tuple[str, ...]") -> "list[str]":
    """Print and return why `--check` cannot compare any of `clients`.

    A registry document that cannot be used, and a host tree that cannot be
    built as an install would build it (`host_refusal`: what the installed
    files are compared with), each message once.
    """
    return _said(message for client in clients for message in (settings_refusal(client), host_refusal(client)))


def _said(messages: "Iterable[str | None]") -> "list[str]":
    """MESSAGES without `None` and repeats, each printed to stderr."""
    refusals = list(dict.fromkeys(message for message in messages if message is not None))
    for message in refusals:
        print(message, file=sys.stderr)
    return refusals


def chosen_clients(client: "str | None", default: str) -> "tuple[str, ...]":
    """The hosts `--client` names: `all` (or, for `--stage`, no `--client`)
    is every host; no `--client` is `default` for the other modes."""
    named = client if client is not None else default
    return tuple(HOST_DIRS) if named == "all" else (named,)


#: The modes, as parsed. A message names its mode as `--<mode>`.
MODES = ("check", "install", "uninstall", "stage")


def parse_arguments(argv: "list[str] | None") -> argparse.Namespace:
    """The command line, with `mode` set to the one of `MODES` it chose."""
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="report drift, exit 1 if any")
    mode.add_argument("--install", action="store_true", help="copy hooks and merge entries")
    mode.add_argument("--uninstall", action="store_true", help="remove ours, and only ours")
    mode.add_argument(
        "--stage",
        metavar="DIR",
        help="build the installable tree of each host --client names (every host "
        "when it is not given) under DIR, nothing installed",
    )
    parser.add_argument("--strict", action="store_true", help="with --check: absent fails too, and so does a "
                        "handler that names the client's hook tree and is not ours")
    parser.add_argument("--dry-run", action="store_true", help="report, write nothing")
    parser.add_argument(
        "--client",
        choices=(*HOST_DIRS, "all"),
        default=None,
        help="client to reconcile (default: claude; with --stage, every host)",
    )
    args = parser.parse_args(argv)
    # `--stage` given is `--stage` honoured: an empty DIR is a refusal of
    # this mode, never a reason to fall through to the install below.
    args.mode = "stage" if args.stage is not None else next(mode for mode in MODES if getattr(args, mode))
    return args


def main(argv: "list[str] | None" = None, on_wait: "Callable[[str], None]" = say_waiting) -> int:
    """Run the mode ARGV names; ON_WAIT is told when the run waits for another (`held`)."""
    args = parse_arguments(argv)
    if args.mode == "stage":
        return run_stage(args.stage, chosen_clients(args.client, "all"), args.dry_run)
    return _run_clients(args, chosen_clients(args.client, "claude"), on_wait)


def _run_clients(args: argparse.Namespace, clients: "tuple[str, ...]", on_wait: "Callable[[str], None]") -> int:
    """Refuse, or run the mode on each of CLIENTS until one fails, under the
    lock; a Ctrl-C, until the lock is released, is raised as an
    `Interrupted` that says where each client stands."""
    results: "list[int]" = []
    stops: "list[BaseException]" = []
    try:
        with held(lock_directories(clients), exclusive=args.mode != "check", on_wait=on_wait):
            return 1 if _refused(args, clients) else _each_client(args, clients, results, stops)
    except KeyboardInterrupt as interrupt:
        mode = "check" if args.dry_run else args.mode
        raise Interrupted(line=interrupted_line(mode, clients, len(results), [*stops, interrupt][0])) from None


def _refused(args: argparse.Namespace, clients: "tuple[str, ...]") -> "list[str]":
    return check_refusals(clients) if args.mode == "check" else write_refusals(clients, args.mode == "install")


def _each_client(
    args: argparse.Namespace, clients: "tuple[str, ...]", results: "list[int]", stops: "list[BaseException]"
) -> int:
    """Run the mode on each of CLIENTS until one fails, each result added to
    RESULTS; what stops it on one, a failure or a Ctrl-C, is added to STOPS."""
    for index, client in enumerate(clients):
        if len(clients) > 1:
            print(f"{client}:")
        try:
            results.append(_run_client(args, client))
        except (OSError, WriteFailed) as exc:
            # An `OSError` is a read that failed (a race, a permission):
            # nothing was written for CLIENT. No later client is written.
            stops.append(exc if isinstance(exc, WriteFailed) else read_failure(exc, client))
            say_stopped(args.mode, clients, index, stops[0], exc.__cause__ if stops[0] is exc else exc)
            return 1
        except KeyboardInterrupt as interrupt:
            stops.append(interrupt)
            raise
    return max(results, default=0)


def _run_client(args: argparse.Namespace, client: str) -> int:
    """Run the mode ARGS chose for one client."""
    if args.mode == "check":
        return run_check(args.strict, client)
    if args.mode == "uninstall":
        return run_uninstall(args.dry_run, client)
    return run_install(args.dry_run, client)


if __name__ == "__main__":
    sys.exit(as_command(main))
