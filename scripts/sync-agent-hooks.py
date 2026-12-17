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
touches exactly the entries whose command contains
`.claude/hooks/velesdb-memory/` and nothing else — measured on a real machine,
that marker matched 4 entries and none of the 4 foreign ones, and no foreign
entry mentions velesdb at all.

The merge works at HOOK granularity, never at group granularity: on that same
machine `SessionStart` holds a foreign hook and ours in the SAME group, so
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
    python3 scripts/sync-agent-hooks.py --check --strict           # Claude; absent fails too
    python3 scripts/sync-agent-hooks.py --install --client codex   # repo -> ~/.codex
    python3 scripts/sync-agent-hooks.py --install --client windsurf # repo -> ~/.codeium/windsurf
    python3 scripts/sync-agent-hooks.py --install --client all     # every supported client
    python3 scripts/sync-agent-hooks.py --install --dry-run        # say it, write nothing
    python3 scripts/sync-agent-hooks.py --uninstall --client codex # remove ours, only ours
    python3 scripts/sync-agent-hooks.py --stage "$(mktemp -d)"     # installable trees, nowhere near HOME
    python3 scripts/sync-agent-hooks.py --stage DIR --client codex --dry-run # one host's tree, said, not written
"""

from __future__ import annotations

import argparse
import contextlib
import os
import re
import shutil
import sys
from pathlib import Path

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
    hooks_for,
    hooks_target,
    hooks_write_target,
    matcher_for,
    merge_entries,
    read_settings,
    settings_path,
    settings_refusal,
    settings_write_target,
    source_for,
    strip_entries,
    unexpected_owned_entries,
    write_settings,
)
from agent_hooks_staging import (  # noqa: E402
    failure_reason,
    stage_all,
    stage_refusal,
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
    source = source_for(client)
    if not source.is_dir():
        return f"{source} is not a directory: {HOST_DIRS[client]} has no source tree to stage"
    committed = source / "lib" / "common.sh"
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
    """Installed files the repo does not ship, minus the permitted local layer."""
    target = hooks_target(client)
    if not target.is_dir():
        return []
    present = {
        str(p.relative_to(target))
        for p in target.rglob("*")
        if p.is_file() or p.is_symlink()
    }
    return sorted(present - set(source_files(client)) - set(LOCAL_FILES))


def install_scripts(client: str = "claude") -> None:
    """Replace the hook tree by rename, carrying the local layer across."""
    target = hooks_write_target(client)
    target.parent.mkdir(parents=True, exist_ok=True)
    staging = target.parent / f".{target.name}.staging-{os.getpid()}"
    previous = target.parent / f".{target.name}.previous-{os.getpid()}"
    shutil.rmtree(staging, ignore_errors=True)
    shutil.rmtree(previous, ignore_errors=True)
    # True once a tree is in place: the new one, or the old one put back.
    settled = False
    try:
        _stage_with_local_layer(client, target, staging)
        if target.exists():
            os.replace(target, previous)
        os.replace(staging, target)
        settled = True
    except BaseException:
        # The old tree has already moved when the final swap fails. Restore it
        # before propagating the error; deleting `previous` here would turn a
        # failed install into loss of both the hooks and their LOCAL.md layer.
        settled = _restore_previous(target, previous)
        raise
    finally:
        shutil.rmtree(staging, ignore_errors=True)
        # If rollback itself failed, keep `previous` for manual recovery.
        if settled:
            shutil.rmtree(previous, ignore_errors=True)


def _stage_with_local_layer(client: str, target: Path, staging: Path) -> None:
    """Stage CLIENT's tree, carrying the installed local layer across."""
    stage_source(client, staging)
    for name in LOCAL_FILES:
        if (target / name).is_file():
            shutil.copy2(target / name, staging / name)


def _restore_previous(target: Path, previous: Path) -> bool:
    """Put the moved-aside tree back; whether it was put back."""
    if previous.exists() and not target.exists():
        os.replace(previous, target)
        return True
    return False


def uninstall_scripts(client: str = "claude") -> None:
    """Remove shipped files while preserving machine-local files."""
    target = hooks_write_target(client)
    if not target.is_dir():
        return
    for relative in source_files(client):
        path = target / relative
        if path.is_file() or path.is_symlink():
            path.unlink()
    for directory in sorted(
        (path for path in target.rglob("*") if path.is_dir()),
        key=lambda path: len(path.parts),
        reverse=True,
    ):
        _remove_if_empty(directory)
    _remove_if_empty(target)


def _remove_if_empty(directory: Path) -> None:
    """Remove DIRECTORY when nothing is left in it (a local file keeps it)."""
    try:
        directory.rmdir()
    except OSError:
        pass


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
    is written), and empties the tree it replaces; an uninstall writes only
    where it finds something: beside an existing registry, and in every
    directory of an existing tree and beside it.
    """
    registry, tree = settings_write_target(client), hooks_target(client)
    found = [registry.parent] if installing or registry.is_file() else []
    if installing or tree.is_dir():
        found.append(tree.parent)
    if tree.is_dir():
        found += [tree, *(path for path in tree.rglob("*") if path.is_dir())]
    return found


@contextlib.contextmanager
def _writing(path: Path):
    """Name PATH in an `OSError` raised while it is written that names no file."""
    try:
        yield
    except OSError as exc:
        if exc.filename is None:
            exc.filename = str(path)
        raise


def _print_states(
    states: "tuple[list[str], list[str], list[str]]",
    extras: "list[str]",
    extra_entries: "list[str]",
) -> None:
    """One line per artefact: its state, then what is installed and not shipped."""
    fine, drifted, absent = states
    for label, names in (("in step", fine), ("drifted", drifted), ("absent", absent)):
        for name in names:
            print(f"  {name}: {label}")
    for name in extras:
        print(f"  {name}: unexpected (installed, not shipped by this repository)")
    for name in extra_entries:
        print(f"  {name}: unexpected registry state")


def _missing_jq(installed: bool) -> "list[str]":
    """The missing runtime dependency of an installed tree, printed."""
    if not installed or shutil.which("jq") is not None:
        return []
    print("  jq: absent (installed hooks cannot evaluate their payloads)")
    return ["runtime dependency missing: jq"]


def run_check(strict: bool, client: str = "claude") -> int:
    unsafe = _link_refusal(client)
    if unsafe is not None:
        print(f"Unsafe agent-hook installation: {unsafe}", file=sys.stderr)
        return 1
    fine, drifted, absent = collect_states(client)
    extras = extra_installed_files(client)
    extra_entries = unexpected_owned_entries(read_settings(client), client)
    _print_states((fine, drifted, absent), extras, extra_entries)

    dependency = _missing_jq(bool(fine or drifted))

    problems = (
        list(drifted)
        + extras
        + extra_entries
        + dependency
        + (list(absent) if strict else [])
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


def _install_refusal(source: Path) -> "str | None":
    """Why nothing may be installed from SOURCE, or `None`."""
    if not source.is_dir():
        return f"{source} is missing from the repository"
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
    source = source_for(client)
    refusal = _install_refusal(source)
    if refusal is not None:
        print(refusal, file=sys.stderr)
        return 1
    # Validate linked destinations before any mutation so a broken dotfile
    # link cannot leave an otherwise refused install half-applied.
    settings_write_target(client)
    hooks_write_target(client)
    _, drifted, absent = collect_states(client)
    extras = extra_installed_files(client)
    extra_entries = unexpected_owned_entries(read_settings(client), client)
    if dry_run:
        _print_install_plan(client, drifted + absent, extras, extra_entries)
        return 0
    with _writing(hooks_target(client)):
        install_scripts(client)
    with _writing(settings_path(client)):
        write_settings(merge_entries(read_settings(client), client), client)
    for _event, script in hooks_for(client):
        print(f"  installed {script}")
    print(f"  reconciled {len(hooks_for(client))} entr(y/ies) in {settings_path(client).name}")
    return 0


def run_uninstall(dry_run: bool, client: str = "claude") -> int:
    target = hooks_target(client)
    registry = settings_path(client)
    # Refuse unsafe links before changing either half of the installation.
    settings_write_target(client)
    hooks_write_target(client)
    if dry_run:
        print(f"  would remove shipped hook files from {target}")
        for name in LOCAL_FILES:
            if (target / name).is_file():
                print(f"  would preserve machine-local {name}")
        print(f"  would remove {len(hooks_for(client))} entr(y/ies) from {settings_path(client)}")
        return 0
    if registry.is_file():
        with _writing(registry):
            write_settings(strip_entries(read_settings(client), client), client)
    with _writing(target):
        uninstall_scripts(client)
    print(f"  removed shipped hook files from {target}")
    print(f"  removed {len(hooks_for(client))} entr(y/ies) from {settings_path(client).name}")
    return 0


def stage_refusals(raw: str, clients: "tuple[str, ...]") -> "list[str]":
    """Everything that refuses `--stage raw` for `clients`, decided before
    anything is written: the target first, then every host (each message
    once — a malformed shared library refuses every host alike)."""
    refusal = stage_refusal(raw)
    if refusal is not None:
        return [
            f"{refusal}: --stage builds a new tree and replaces nothing. "
            'Give it a directory of its own, e.g. --stage "$(mktemp -d)".'
        ]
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
    refusals = stage_refusals(raw, clients)
    for message in refusals:
        print(message, file=sys.stderr)
    if refusals:
        return 1
    target = Path(raw)
    if not dry_run:
        failure = stage_all(target, clients, stage_source)
        if failure is not None:
            print(failure, file=sys.stderr)
            return 1
    for client in clients:
        verb = "would stage" if dry_run else "staged"
        print(f"  {verb} {HOST_DIRS[client]}" + (f" under {target}" if dry_run else ""))
    return 0


def _client_refusals(client: str, installing: bool) -> "list[str]":
    """CLIENT's full no-write check: its document, its destinations, and for
    an install its source tree — present, and everything `--stage` checks
    of it (`host_refusal`), since an install stages it the same way."""
    found = [settings_refusal(client), _unsafe_destination(client, installing)]
    if installing:
        found.append(_install_refusal(source_for(client)) or host_refusal(client))
    return [message for message in found if message is not None]


def write_refusals(clients: "tuple[str, ...]", installing: bool) -> "list[str]":
    """Print and return why `--install` or `--uninstall` may not write for
    any of `clients`, each message once.

    Every selected client is checked before any is written, dry run or not:
    `--client all` writes nothing when one client's document, destination
    or source refuses, and its dry run refuses what its real run refuses.
    """
    found = (message for client in clients for message in _client_refusals(client, installing))
    refusals = list(dict.fromkeys(found))
    for message in refusals:
        print(message, file=sys.stderr)
    return refusals


def registry_refusals(clients: "tuple[str, ...]") -> "list[str]":
    """Print and return why any of `clients`' registry documents cannot be used.

    Every client's registry is read before any is changed, in every mode:
    `--client all` installs none when one document is malformed.
    """
    refusals = [message for message in map(settings_refusal, clients) if message is not None]
    for message in refusals:
        print(message, file=sys.stderr)
    return refusals


def chosen_clients(client: "str | None", default: str) -> "tuple[str, ...]":
    """The hosts `--client` names: `all` (or, for `--stage`, no `--client`)
    is every host; no `--client` is `default` for the other modes."""
    named = client if client is not None else default
    return tuple(HOST_DIRS) if named == "all" else (named,)


def main(argv: "list[str] | None" = None) -> int:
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
    parser.add_argument("--strict", action="store_true", help="with --check: absent fails too")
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
    if args.stage is not None:
        return run_stage(args.stage, chosen_clients(args.client, "all"), args.dry_run)
    clients = chosen_clients(args.client, "claude")
    refused = registry_refusals(clients) if args.check else write_refusals(clients, args.install)
    if refused:
        return 1
    results = []
    for client in clients:
        if len(clients) > 1:
            print(f"{client}:")
        try:
            results.append(_run_client(args, client))
        except OSError as exc:
            # Checked before any client was written, a write can still fail
            # (a full disk, a race): it is named, and no later client is written.
            mode = "--uninstall" if args.uninstall else "--install"
            print(f"{mode} --client {client}: {failure_reason(exc, client_root(client))}", file=sys.stderr)
            return 1
    return max(results, default=0)


def _run_client(args: argparse.Namespace, client: str) -> int:
    """Run the mode ARGS chose for one client."""
    if args.check:
        return run_check(args.strict, client)
    if args.uninstall:
        return run_uninstall(args.dry_run, client)
    return run_install(args.dry_run, client)


if __name__ == "__main__":
    sys.exit(main())
