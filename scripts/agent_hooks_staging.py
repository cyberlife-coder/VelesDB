"""Where the agent-hook installer may write, how `--stage` writes, and how
a failed write is told.

The path half of `sync-agent-hooks.py`: the checks read off a path before
anything is written there (`unusable_path`, `unwritable_path`), the
`--stage DIR` build that leaves `DIR` as it found it when it fails part
way, the one description of a write that failed (`describe_failure`,
`WriteFailed`, `stopped_report`), for every mode, the removal of an
installed tree's files (`remove_installed`), and the advisory lock a run
holds (`held`). Every undo step goes through one checked helper
(`removed`): what it cannot remove is named, never ignored. The installer
owns the host trees and the composed library, so the build takes the
function that stages one host (`build`) from it; this module imports only
the client table, the failure type and that helper from the registry
module. It ships beside the installer (in a checkout, the source bundle and
the packaged wizard alike: `BUNDLED_RESOURCES`).
"""

from __future__ import annotations

import contextlib
import os
import shutil
import sys
import tempfile
from pathlib import Path
from typing import Callable, Iterable, Iterator

from agent_hooks_registry import HOST_DIRS, WriteFailed, client_root, removed

try:
    import fcntl
except ImportError:  # pragma: no cover - Windows has no flock: runs are not locked there
    fcntl = None  # type: ignore[assignment]

#: What a run left that it could not remove, each with its error.
Leftovers = "list[tuple[Path, OSError]]"


def describe_failure(exc: BaseException, path: Path) -> str:
    """How writing `path` failed: the error's own reason, then `path`.

    `path` is the destination the user knows — never a staging path, which
    is gone by the time this is read. The exception is read, never changed:
    an `OSError`'s reason is its `strerror`; a `shutil.Error` (a `copytree`
    that failed for some files) carries one entry per file, and the reason
    is the first entry's.
    """
    return f"{_reason(exc)} ({path})"


def _reason(exc: BaseException) -> str:
    if isinstance(exc, shutil.Error):
        return _first_entry_reason(exc)
    if isinstance(exc, OSError):
        return exc.strerror or str(exc)
    return str(exc) or type(exc).__name__


def _first_entry_reason(exc: shutil.Error) -> str:
    """The reason of a `shutil.Error`'s first entry, read off the entry.

    `copytree` records each file it could not copy as `(src, dst, reason)`,
    the reason being `str()` of the `OSError` — `[Errno 28] No space left
    on device: '<dst>'` on POSIX, `[WinError 5] Access is denied: '<dst>'`
    on Windows. The reason is what is left once the bracketed code and the
    entry's own paths are cut, whatever the platform wrote, so a staging
    path never reaches the message.
    """
    entries = exc.args[0] if exc.args and isinstance(exc.args[0], list) else []
    if not entries or not isinstance(entries[0], tuple) or len(entries[0]) != 3:
        return str(exc)
    source, destination, reason = entries[0]
    if isinstance(reason, OSError):
        return reason.strerror or str(reason)
    return _without_code(_without_path(str(reason), (str(destination), str(source))))


def _without_path(text: str, paths: "tuple[str, ...]") -> str:
    """TEXT without a trailing `: '<path>'` naming one of PATHS (or any path
    once those are tried: what follows the last `: '`)."""
    for path in paths:
        for written in (repr(path), f"'{path}'", f'"{path}"'):
            if text.endswith(f": {written}"):
                return text[: -len(written) - 2]
    for quote in ("'", '"'):
        cut = text.rfind(f": {quote}")
        if cut > 0 and text.endswith(quote):
            return text[:cut]
    return text


def _without_code(text: str) -> str:
    """TEXT without a leading bracketed error code (`[Errno 28] `, `[WinError 5] `)."""
    if text.startswith("[") and "] " in text:
        return text.split("] ", 1)[1]
    return text


def nearest_existing(target: Path) -> Path:
    """`target` when it exists, else its nearest existing ancestor: where
    anything created for `target` is created. A link is followed."""
    return next(path for path in (target, *target.parents) if path.exists())


def unusable_path(target: Path) -> "str | None":
    """Why nothing can be created at `target`, read off the path alone."""
    for path in (target, *target.parents):
        if path.is_symlink() and not path.exists():
            return f"{path} is a symbolic link to a path that does not exist"
    nearest = nearest_existing(target)
    if not nearest.is_dir():
        return f"{nearest} is not a directory"
    return None


def unwritable_path(target: Path) -> "str | None":
    """Why nothing can be written at `target`, or None.

    What is written there lands in `target` when it exists, and otherwise
    in the nearest existing ancestor, which the missing directories are
    created in: that one directory must be writable and searchable.
    """
    nearest = nearest_existing(target)
    if not os.access(nearest, os.W_OK | os.X_OK):
        return f"{nearest} is not writable"
    return None


def stage_refusal(raw: str) -> "str | None":
    """Why the host trees cannot be built under the path `raw`, or None.

    Decided before anything is written, so a refused run leaves the target
    as it found it: no path at all (what `--stage "$(mktemp -d)"` passes when
    `mktemp` failed), a path that is or sits below a symbolic link to
    nothing or anything else that is not a directory, a directory it cannot
    write in (an existing target, or the nearest existing ancestor a new one
    is created in: nothing is written anywhere else), and a directory that already holds one of the host trees (a
    link to nothing in its place included).
    """
    if not raw.strip():
        return "--stage was given an empty path"
    target = Path(raw)
    unusable = unusable_path(target) or unwritable_path(target)
    if unusable is not None:
        return unusable
    present = [host_dir for host_dir in HOST_DIRS.values() if os.path.lexists(target / host_dir)]
    if present:
        return f"{target} already holds {', '.join(present)}"
    return None


def stage_all(
    target: Path, clients: "tuple[str, ...]", build: "Callable[[str, Path], None]"
) -> "tuple[str | None, Leftovers]":
    """Stage every host of `clients` under `target` with `build`, or say why not.

    The trees are built in a hidden directory inside `target` (created
    first when it is new) and moved into place only once every host is
    staged: the moves never leave `target`'s filesystem, so a `target` that
    is a mount point stages like any other, and nothing is written outside
    it. A failure part way (a copy, a full disk, a move) undoes what was
    done, the directories it created included, so `target` is left as it
    was found; an undo step that fails is named with what it left. Returns
    the refusal (`None` once staged) and what could not be removed once
    staged (the emptied staging directory); an interrupt (Ctrl-C) is undone
    the same way, then raised again (as `Interrupted`, naming what it
    left, when the undo failed).
    """
    found = _listing(target)
    created = missing_directories(target)
    # The tree being built or moved, as the user will find it in `target`,
    # the staging directory once made, and what an undo step could not remove.
    state: dict = {"writing": target, "staging": None, "stuck": []}
    try:
        target.mkdir(parents=True, exist_ok=True)
        state["staging"] = Path(tempfile.mkdtemp(prefix=".staging-", dir=target))
        for client in clients:
            state["writing"] = target / HOST_DIRS[client]
            build(client, state["staging"] / HOST_DIRS[client])
        _move_into_place(target, [HOST_DIRS[client] for client in clients], state)
    except BaseException as exc:
        failure = _stage_failure(target, describe_failure(exc, state["writing"]), found, created, state)
        if isinstance(exc, (OSError, SystemExit)):
            return failure, []
        if isinstance(exc, KeyboardInterrupt) and "could not be put back" in failure:
            raise Interrupted("left", line=f"interrupted; {failure.splitlines()[0]}") from None
        raise
    return None, removed([state["staging"]])


def replace_tree(
    target: Path, build: "Callable[[Path], None]", then: "Callable[[], Leftovers | None] | None" = None
) -> Leftovers:
    """Replace `target` by the tree `build` makes, by rename, then run `then`
    with the new tree in place.

    The tree is built beside `target` and swapped in; a failure of the
    build, the swap or `then`, or an interrupt, puts back what was there:
    the tree it replaced, or nothing at all (the directories made for the
    new one included). A failed write is raised as `WriteFailed`, naming
    `target` (or what `then` named) and whether the put-back worked; when
    it did not, every path it left is named (the replaced tree is kept
    beside `target` for recovery), with the error that stopped it. A
    Ctrl-C is raised again as `Interrupted`: rolled back, or left part way
    with every path the put-back left.

    Returns:
        What could not be removed once the new tree was in place (the tree
        it replaced, and what `then` returns): the write itself stands.
    """
    existed = os.path.lexists(target)
    created = missing_directories(target.parent)
    staging = target.parent / f".{target.name}.staging-{os.getpid()}"
    previous = target.parent / f".{target.name}.previous-{os.getpid()}"
    swapped = False
    left: Leftovers = []
    try:
        target.parent.mkdir(parents=True, exist_ok=True)
        for leftover in (staging, previous):
            shutil.rmtree(leftover, ignore_errors=True)
        build(staging)
        if existed:
            os.replace(target, previous)
        os.replace(staging, target)
        swapped = True
        if then is not None:
            left = list(then() or [])
    except BaseException as exc:
        stuck = removed([staging])
        put_back = _put_back(target, previous, swapped, existed, created)
        failed = _as_write_failure(exc, target, put_back, stuck)
        if failed is None:
            _raise_interrupted(exc, put_back, stuck)
        raise failed from (exc.__cause__ if isinstance(exc, WriteFailed) else exc)
    return removed([previous]) + left


def _raise_interrupted(exc: BaseException, put_back: "PutBack", stuck: Leftovers) -> None:
    """Raise EXC again; a Ctrl-C as `Interrupted`, rolled back or left part
    way with the paths the put-back left (`_put_back`, STUCK)."""
    if not isinstance(exc, KeyboardInterrupt):
        raise exc
    left = [path for path, _error in stuck] + put_back[0]
    raise Interrupted("left" if left else "undone", left) from None


#: What `_put_back` leaves: the paths, and the error that stopped it.
PutBack = "tuple[list[Path], tuple[BaseException, Path] | None]"


def _as_write_failure(exc: BaseException, target: Path, put_back: PutBack, stuck: Leftovers) -> "WriteFailed | None":
    """EXC as the `WriteFailed` it reports, now that the undo is known:
    undone only when it, the staging tree's removal (STUCK) and what `then`
    raised all were."""
    leftovers, restore = put_back
    paths = [path for path, _error in stuck] + leftovers
    undoing = [(error, path) for path, error in stuck] + ([restore] if restore is not None else [])
    if isinstance(exc, WriteFailed):
        return WriteFailed(exc.path, exc.undone, exc.leftovers + tuple(paths), exc.restores + tuple(undoing))
    return WriteFailed(target, True, paths, undoing) if isinstance(exc, OSError) else None


def _put_back(target: Path, previous: Path, swapped: bool, existed: bool, created: "list[Path]") -> PutBack:
    """Put back what `replace_tree` found at `target`; what it could not.

    The new tree goes once it was swapped in (a tree that appeared there
    otherwise is not ours, and the replaced one then stays beside it), the
    replaced tree comes back, and the directories made for the new one go.
    Returns every path still left — the replaced tree, the new one, a
    directory made for it — and the error that stopped the put-back.
    """
    restore = _swapped_back(target, previous, swapped)
    _remove_directories(created)
    left = [previous] if previous.exists() else []
    if swapped and os.path.lexists(target) and (left or not existed):
        left.append(target)
    return left + [path for path in created if os.path.lexists(path)], restore


def _swapped_back(target: Path, previous: Path, swapped: bool) -> "tuple[BaseException, Path] | None":
    """Remove the new tree (once swapped in) and rename the replaced one
    back; the error that stopped it, with `target`, or `None`."""
    try:
        if swapped:
            shutil.rmtree(target)
        if previous.exists() and not os.path.lexists(target):
            os.replace(previous, target)
    except OSError as exc:
        return exc, target
    return None


def remove_installed(tree: Path, names: "list[str]") -> Leftovers:
    """Remove each of NAMES from TREE as far as it goes (`removed`), then
    every directory of TREE left empty, TREE included: a file kept (a
    machine-local one, one that could not be removed) keeps its directory.
    Returns what could not be removed, each with its error."""
    if not tree.is_dir():
        return []
    stuck = removed([tree / name for name in names])
    directories = sorted((path for path in tree.rglob("*") if path.is_dir()), key=lambda path: len(path.parts))
    _remove_directories([*reversed(directories), tree])
    return stuck


def _remove_directories(created: "list[Path]") -> bool:
    """Remove the (empty) directories CREATED, deepest first; whether all went."""
    for path in created:
        with contextlib.suppress(OSError):
            path.rmdir()
    return not any(os.path.lexists(path) for path in created)


def missing_directories(target: Path) -> "list[Path]":
    """`target` and its ancestors that do not exist yet, deepest first."""
    return [path for path in (target, *target.parents) if not os.path.lexists(path)]


def _listing(target: Path) -> "list[str] | None":
    """What `target` holds, or None when there is nothing there."""
    return sorted(os.listdir(target)) if target.is_dir() else None


def _move_into_place(target: Path, host_dirs: "list[str]", state: dict) -> None:
    """Move each staged tree into `target`, undoing the moves if one fails
    or is interrupted (what cannot be removed goes to `state["stuck"]`).
    `state["writing"]` is kept on the tree being moved."""
    moved = []
    try:
        for host_dir in host_dirs:
            state["writing"] = target / host_dir
            os.replace(state["staging"] / host_dir, state["writing"])
            moved.append(state["writing"])
    except BaseException:
        state["stuck"] += removed(moved)
        raise


def _stage_failure(target: Path, reason: str, found: "list[str] | None", created: "list[Path]", state: dict) -> str:
    """Undo a failed `stage_all` and name the failure, and whether it was
    undone: when it was not, every undo step that failed, with its error,
    and every path left in or for `target`."""
    stuck = state["stuck"] + removed([state["staging"]] if state["staging"] is not None else [])
    _remove_directories(created)
    if not stuck and _as_found(target, found):
        return f"--stage {target}: {reason}: nothing was staged: {target} is as it was"
    lines = [f"--stage {target}: {reason}, and {target} could not be put back as it was: look under it before staging again"]
    lines += [f"  undoing it failed too: {describe_failure(error, path)}" for path, error in stuck]
    left = _left_in(target, found, created)
    if left:
        lines.append(f"  left behind: {', '.join(str(path) for path in left)}")
    return "\n".join(lines)


def _as_found(target: Path, found: "list[str] | None") -> bool:
    """Whether `target` holds what it held (FOUND), or is still absent."""
    return _listing(target) == found and (found is not None or not os.path.lexists(target))


def _left_in(target: Path, found: "list[str] | None", created: "list[Path]") -> "list[Path]":
    """What a failed `--stage` left: each entry of `target` it did not hold,
    and each directory made for it that is still there."""
    new = sorted(set(_listing(target) or ()) - set(found or ()))
    return [path for path in reversed(created) if os.path.lexists(path)] + [target / name for name in new]


def say_removal(verb: str, files: int, entries: int, target: Path, registry: Path) -> None:
    """What an uninstall removes (VERB "removed") or would remove: what it finds."""
    if not files and not entries:
        print(f"  nothing to remove: no shipped hook file in {target}, no entry of ours in {registry}")
        return
    if files:
        print(f"  {verb} {files} shipped hook file(s) from {target}")
    if entries:
        print(f"  {verb} {entries} entr(y/ies) from {registry}")


def say_unexpected(verbs: "tuple[str, str]", ours: "list[str]", foreign: "list[str]", target: Path) -> None:
    """Each installed file this source does not ship: removed (or would be)
    when a handler of ours runs it, else left where it is, and named."""
    removing, leaving = verbs
    for name in ours:
        print(f"  {removing} {name} from {target}: not shipped by this repository, registered as ours")
    for name in foreign:
        print(f"  {leaving} {name} in {target}: not shipped by this repository, not registered as ours")


def gone(names: "list[str]", stuck: "dict[str, BaseException]") -> "list[str]":
    """NAMES without those still there (STUCK)."""
    return [name for name in names if name not in stuck]


#: Where each client of a run stands once one stopped it, by its outcome:
#: done, put back as it was, never written, left part way, not reached.
STOPPED = {
    "install": ("installed", "rolled back", "unchanged", "left part way", "not attempted"),
    "uninstall": ("uninstalled", "unchanged", "unchanged", "left part way", "not attempted"),
    "check": ("checked", "not checked", "not checked", "not checked", "not checked"),
}


def stopped_report(mode: str, clients: "tuple[str, ...]", index: int, failed: WriteFailed, cause) -> "list[str]":
    """The lines that name the failure that stopped CLIENTS at INDEX.

    The error and the destination; when an undo step failed too, each
    error; and where each client stands — for one client as for several,
    whenever the run changed something it could not put back ("left part
    way", every path left named with it).
    """
    lines = [f"--{mode} --client {clients[index]}: {describe_failure(cause, failed.path)}"]
    lines += [f"  undoing it failed too: {describe_failure(*restore)}" for restore in failed.restores]
    if len(clients) > 1 or not (failed.undone or failed.unchanged):
        lines += _standings(STOPPED[mode], clients, index, failed)
    return lines


def say_stopped(mode: str, clients: "tuple[str, ...]", index: int, failed: WriteFailed, cause) -> None:
    """Name the failure that stopped CLIENTS at INDEX on stderr (`stopped_report`)."""
    for line in stopped_report(mode, clients, index, failed, cause):
        print(line, file=sys.stderr)


def read_failure(exc: OSError, client: str) -> WriteFailed:
    """A read of CLIENT's that failed with EXC, as the failure that stops a
    run: the file it names, else CLIENT's root; nothing was written."""
    path = Path(os.fsdecode(exc.filename)) if exc.filename is not None else client_root(client)
    return WriteFailed(path, True, unchanged=True)


def _standings(labels: "tuple[str, ...]", clients: "tuple[str, ...]", index: int, failed: WriteFailed) -> "list[str]":
    """Where each client stands, one line per label, the failed one's
    leftovers named with it."""
    done, undone, unchanged, left, unreached = labels
    stood = unchanged if failed.unchanged else undone if failed.undone else left
    standing = {}
    for label, names in ((done, clients[:index]), (stood, [_named_with_leftovers(clients[index], failed)]),
                         (unreached, clients[index + 1:])):
        standing.setdefault(label, []).extend(names)
    return [f"  {label}: {', '.join(names)}" for label, names in standing.items() if names]


def _named_with_leftovers(client: str, failed: WriteFailed) -> str:
    if not failed.leftovers:
        return client
    return f"{client} (left behind: {', '.join(str(path) for path in failed.leftovers)})"


def leftover_report(left: Leftovers) -> "list[str]":
    """The lines that name what a run that succeeded could not remove."""
    return [f"  left behind, could not be removed: {describe_failure(error, path)}" for path, error in left]


#: What a run says when another run holds a lock it needs, before it waits.
WAITING = "waiting for another run of sync-agent-hooks"


class Interrupted(KeyboardInterrupt):
    """Ctrl-C, and where it left the client it landed on (`standing`: one of
    `STOPPED`'s outcomes, "unchanged" until a write began), with the paths
    a write it interrupted could not put back. It is a `KeyboardInterrupt`,
    so an in-process caller (the install wizard) stops on it; only the
    command line turns it into exit 130 and one line: `line` once the run
    has said where its clients stand (`interrupted_line`), else "interrupted;
    nothing changed"."""

    def __init__(self, standing: str = "unchanged", leftovers: "Iterable[Path]" = (), line: "str | None" = None) -> None:
        super().__init__()
        self.standing = standing
        self.leftovers = tuple(leftovers)
        self.line = line


class LockWaitInterrupted(Interrupted):
    """Ctrl-C while a run waited for a lock: every lock it took is released,
    and nothing was written."""


def as_command(main: "Callable[[], int]") -> int:
    """MAIN() as a command: a Ctrl-C ends it with exit 130 and one line on
    stderr (`Interrupted.line`), never a traceback. In process, the
    installer's `main()` lets the interrupt reach its caller."""
    try:
        return main()
    except KeyboardInterrupt as interrupt:
        print(getattr(interrupt, "line", None) or "interrupted; nothing changed", file=sys.stderr)
        return 130


@contextlib.contextmanager
def interrupted_as(standing: str) -> Iterator[None]:
    """Raise a Ctrl-C in the block as `Interrupted(standing)`, unless it
    already says where it left things."""
    try:
        yield
    except Interrupted:
        raise
    except KeyboardInterrupt:
        raise Interrupted(standing) from None


def interrupted_line(mode: str, clients: "tuple[str, ...]", done: int, interrupt: BaseException) -> str:
    """The one line a Ctrl-C ends a run with: what is left as it was found
    is "nothing changed"; otherwise where each client stands, by the
    outcomes of `STOPPED` (the one interrupted named with what it left)."""
    labels = dict(zip(("done", "undone", "unchanged", "left", "unreached"), STOPPED[mode]))
    standing = getattr(interrupt, "standing", "unchanged")
    if mode == "check" or (not done and standing == "unchanged"):
        return "interrupted; nothing changed"
    stood = {}
    for label, names in ((labels["done"], clients[:done]), (labels[standing], _interrupted(clients, done, interrupt)),
                         (labels["unreached"], clients[done + 1:])):
        stood.setdefault(label, []).extend(names)
    return "interrupted; " + "; ".join(f"{label}: {', '.join(names)}" for label, names in stood.items() if names)


def _interrupted(clients: "tuple[str, ...]", done: int, interrupt: BaseException) -> "list[str]":
    """The client the interrupt landed on, with what it left; none past the last."""
    if done >= len(clients):
        return []
    left = getattr(interrupt, "leftovers", ())
    return [f"{clients[done]} (left behind: {', '.join(str(path) for path in left)})" if left else clients[done]]


def say_waiting(line: str) -> None:
    """The default `on_wait`: say LINE on stderr."""
    print(line, file=sys.stderr, flush=True)


def lock_directories(clients: "tuple[str, ...]") -> "set[Path]":
    """The directories a run on CLIENTS locks (`held`): HOME, which every run
    with it shares and none creates, and the nearest existing directory of
    each client root outside it (`CODEX_HOME`, `DEVIN_CONFIG_HOME`)."""
    home = nearest_existing(Path.home())
    outside = (client_root(client) for client in clients)
    return {home} | {nearest_existing(root) for root in outside if home not in (root, *root.parents)}


@contextlib.contextmanager
def held(
    directories: "Iterable[Path]", exclusive: bool, on_wait: "Callable[[str], None]" = say_waiting
) -> Iterator[None]:
    """Hold an advisory lock on each of DIRECTORIES for the block: exclusive
    for a run that writes, shared for one that reads.

    Two runs that write never interleave (an uninstall removing the tree an
    install is renaming into place); a check never reads a half-written
    install. A directory is locked once however it is spelled (a link to
    it, its resolved path: one `(st_dev, st_ino)`), and the locks are taken
    in one order, so a run never waits on itself and two runs cannot each
    hold one the other waits for. A lock another run holds is waited for,
    and `on_wait` is told so (`WAITING`), once, before the wait: the install
    wizard, which captures what the run says, shows it while the run waits.
    Ctrl-C during the wait releases every lock already taken and raises
    `LockWaitInterrupted` (an `Interrupted`: nothing was written). The platform without `flock` (Windows) runs
    unlocked and says nothing: that is a property of the platform, stated
    once in `--help`, the hooks README and the CHANGELOG. A lock that
    should have worked and cannot be taken — a directory that cannot be
    read or opened, `flock` refused (`ENOLCK`, `EOPNOTSUPP`, `EBADF` on some
    network filesystems) — leaves the whole run unlocked, and it says so
    once (`_lock_all`).
    """
    descriptors: "list[int]" = []
    try:
        try:
            _lock_all(directories, exclusive, descriptors, on_wait)
        except KeyboardInterrupt:
            raise LockWaitInterrupted() from None
        yield
    finally:
        _release(descriptors)


def _lock_all(
    directories: "Iterable[Path]", exclusive: bool, taken: "list[int]", on_wait: "Callable[[str], None]"
) -> None:
    """Fill TAKEN with the descriptors holding the lock on each distinct
    directory of DIRECTORIES; empty it, said once on stderr, when one that
    should have been taken cannot be."""
    if fcntl is None:
        return
    waiting = [False]
    directory = None
    try:
        for directory in _distinct(directories):
            taken.append(os.open(directory, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0)))
            _lock(taken[-1], exclusive, waiting, on_wait)
    except OSError as exc:
        _release(taken)
        taken.clear()
        print(f"not locked: {describe_failure(exc, directory or _named(exc))}", file=sys.stderr)


def _named(exc: OSError) -> Path:
    """The path an `OSError` names, else HOME: every run locks it."""
    return Path(os.fsdecode(exc.filename)) if exc.filename is not None else Path.home()


def _distinct(directories: "Iterable[Path]") -> "list[Path]":
    """One spelling of each directory of DIRECTORIES, by identity (a link
    and its target are one), in the order of their identities."""
    found: "dict[tuple[int, int], Path]" = {}
    for directory in directories:
        status = os.stat(directory)
        found.setdefault((status.st_dev, status.st_ino), directory)
    return [found[identity] for identity in sorted(found)]


def _lock(descriptor: int, exclusive: bool, waiting: "list[bool]", on_wait: "Callable[[str], None]") -> None:
    """Lock DESCRIPTOR; when another run holds it, tell ON_WAIT (once) and wait."""
    operation = fcntl.LOCK_EX if exclusive else fcntl.LOCK_SH
    try:
        fcntl.flock(descriptor, operation | fcntl.LOCK_NB)
    except BlockingIOError:
        if not waiting[0]:
            on_wait(WAITING)
            waiting[0] = True
        fcntl.flock(descriptor, operation)


def _release(descriptors: "list[int]") -> None:
    for descriptor in reversed(descriptors):
        os.close(descriptor)
