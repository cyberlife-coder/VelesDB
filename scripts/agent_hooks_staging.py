"""Where the agent-hook installer may write, how `--stage` writes, and how
a failed write is told.

The path half of `sync-agent-hooks.py`: the checks read off a path before
anything is written there (`unusable_path`, `unwritable_path`), the
`--stage DIR` build that leaves `DIR` as it found it when it fails part
way, the one description of a write that failed (`describe_failure`,
`WriteFailed`, `stopped_report`), for every mode, and the advisory lock a
run holds (`held`). The installer owns the host trees and the
composed library, so the build takes the function that stages one host
(`build`) from it; this module imports only the client table. It ships beside the installer (in a
checkout, the source bundle and the packaged wizard alike:
`BUNDLED_RESOURCES`).
"""

from __future__ import annotations

import contextlib
import os
import shutil
import tempfile
from pathlib import Path
from typing import Callable, Iterable, Iterator

from agent_hooks_registry import HOST_DIRS, WriteFailed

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
) -> "str | None":
    """Stage every host of `clients` under `target` with `build`, or say why not.

    The trees are built in a hidden directory inside `target` (created
    first when it is new) and moved into place only once every host is
    staged: the moves never leave `target`'s filesystem, so a `target` that
    is a mount point stages like any other, and nothing is written outside
    it. A failure part way (a copy, a full disk, a move) undoes what was
    done, the directories it created included, so `target` is left as it
    was found by construction. Returns the refusal, `None` once staged; an
    interrupt (Ctrl-C) is undone the same way, then raised again.
    """
    found = _listing(target)
    created = missing_directories(target)
    staging = None
    # The tree being built or moved, as the user will find it in `target`.
    writing = [target]
    try:
        target.mkdir(parents=True, exist_ok=True)
        staging = Path(tempfile.mkdtemp(prefix=".staging-", dir=target))
        for client in clients:
            writing[0] = target / HOST_DIRS[client]
            build(client, staging / HOST_DIRS[client])
        _move_into_place(staging, target, [HOST_DIRS[client] for client in clients], writing)
        return None
    except BaseException as exc:
        failure = _stage_failure(target, describe_failure(exc, writing[0]), found, staging, created)
        if isinstance(exc, (OSError, SystemExit)):
            return failure
        raise
    finally:
        if staging is not None:
            shutil.rmtree(staging, ignore_errors=True)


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
    beside `target` for recovery), with the error that stopped it. An
    interrupt is raised again as it was.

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
        shutil.rmtree(staging, ignore_errors=True)
        failed = _as_write_failure(exc, target, _put_back(target, previous, swapped, existed, created))
        if failed is None:
            raise
        raise failed from (exc.__cause__ if isinstance(exc, WriteFailed) else exc)
    return _removed_tree(previous) + left


def _removed_tree(tree: Path) -> Leftovers:
    """Remove TREE when it is there; `[(TREE, error)]` when it could not be."""
    try:
        if os.path.lexists(tree):
            shutil.rmtree(tree)
    except OSError as exc:
        return [(tree, exc)]
    return []


#: What `_put_back` leaves: the paths, and the error that stopped it.
PutBack = "tuple[list[Path], tuple[BaseException, Path] | None]"


def _as_write_failure(exc: BaseException, target: Path, put_back: PutBack) -> "WriteFailed | None":
    """EXC as the `WriteFailed` it reports, now that the put-back is known:
    undone only when both it and what `then` raised were."""
    leftovers, restore = put_back
    if isinstance(exc, WriteFailed):
        return WriteFailed(exc.path, exc.undone, exc.leftovers + tuple(leftovers), exc.restore or restore)
    return WriteFailed(target, True, tuple(leftovers), restore) if isinstance(exc, OSError) else None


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


def _move_into_place(staging: Path, target: Path, host_dirs: "list[str]", writing: "list[Path]") -> None:
    """Move each staged tree into `target`, undoing the moves if one fails
    or is interrupted. `writing[0]` is kept on the tree being moved."""
    moved = []
    try:
        for host_dir in host_dirs:
            writing[0] = target / host_dir
            os.replace(staging / host_dir, writing[0])
            moved.append(writing[0])
    except BaseException:
        for path in moved:
            shutil.rmtree(path, ignore_errors=True)
        raise


def _stage_failure(
    target: Path, reason: str, found: "list[str] | None", staging: "Path | None", created: "list[Path]"
) -> str:
    """Undo a failed `stage_all` and name the failure, and whether it was undone."""
    if staging is not None:
        shutil.rmtree(staging, ignore_errors=True)
    _remove_directories(created)
    if _listing(target) == found and (found is not None or not os.path.lexists(target)):
        return f"--stage {target}: {reason}: nothing was staged: {target} is as it was"
    return f"--stage {target}: {reason}, and {target} could not be put back as it was: look under it before staging again"


#: Where each client of a run stands once one stopped it, by its outcome:
#: done, put back as it was, never written, left part way, not reached.
STOPPED = {
    "install": ("installed", "rolled back", "unchanged", "left part way", "not attempted"),
    "uninstall": ("uninstalled", "unchanged", "unchanged", "left part way", "not attempted"),
    "check": ("checked", "not checked", "not checked", "not checked", "not checked"),
}


def stopped_report(mode: str, clients: "tuple[str, ...]", index: int, failed: WriteFailed, cause) -> "list[str]":
    """The lines that name the failure that stopped CLIENTS at INDEX.

    The error and the destination; when the put-back failed too, its error
    and every path it left, under "left part way" (for one client as for
    several); and, for several clients, where each one stands.
    """
    lines = [f"--{mode} --client {clients[index]}: {describe_failure(cause, failed.path)}"]
    if failed.restore is not None:
        lines.append(f"  undoing it failed too: {describe_failure(*failed.restore)}")
    if len(clients) > 1 or failed.leftovers:
        lines += _standings(STOPPED[mode], clients, index, failed)
    return lines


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


@contextlib.contextmanager
def held(directories: "Iterable[Path]", exclusive: bool) -> Iterator[None]:
    """Hold an advisory lock on each of DIRECTORIES for the block: exclusive
    for a run that writes, shared for one that reads.

    Two runs that write never interleave (an uninstall removing the tree an
    install is renaming into place); a check never reads a half-written
    install. The locks are taken in one order, so two runs cannot each hold
    one the other waits for. Where the platform has no `flock` (Windows),
    or a directory cannot be opened, the run is not locked.
    """
    descriptors = []
    try:
        for directory in sorted(set(directories), key=str):
            descriptor = _locked(directory, exclusive)
            if descriptor is not None:
                descriptors.append(descriptor)
        yield
    finally:
        for descriptor in reversed(descriptors):
            os.close(descriptor)


def _locked(directory: Path, exclusive: bool) -> "int | None":
    """A descriptor of DIRECTORY holding its lock, or `None` where none can be held."""
    if fcntl is None:
        return None
    try:
        descriptor = os.open(directory, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
    except OSError:
        return None
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX if exclusive else fcntl.LOCK_SH)
    except BaseException:
        os.close(descriptor)
        raise
    return descriptor
