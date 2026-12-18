"""Where the agent-hook installer may write, how `--stage` writes, and how
a failed write is told.

The path half of `sync-agent-hooks.py`: the checks read off a path before
anything is written there (`unusable_path`, `unwritable_path`), the
`--stage DIR` build that leaves `DIR` as it found it when it fails part
way, and the one description of a write that failed (`describe_failure`,
`WriteFailed`), for every mode. The installer owns the host trees and the
composed library, so the build takes the function that stages one host
(`build`) from it; this module imports only the client table. It ships beside the installer (in a
checkout, the source bundle and the packaged wizard alike:
`BUNDLED_RESOURCES`).
"""

from __future__ import annotations

import contextlib
import os
import re
import shutil
import tempfile
from pathlib import Path
from typing import Callable

from agent_hooks_registry import HOST_DIRS


class WriteFailed(Exception):
    """A write that failed: the destination the user knows (`path`), and
    whether what was there before is back as it was (`undone`). The error
    itself is the cause (`raise WriteFailed(...) from error`)."""

    def __init__(self, path: Path, undone: bool) -> None:
        super().__init__(str(path))
        self.path = path
        self.undone = undone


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


#: How `copytree` writes an entry's error: `str()` of the `OSError`.
_ENTRY_REASON = re.compile(r"\[Errno -?\d+\] ([^:]+)")


def _first_entry_reason(exc: shutil.Error) -> str:
    entries = exc.args[0] if exc.args and isinstance(exc.args[0], list) else []
    if not entries or not isinstance(entries[0], tuple) or len(entries[0]) != 3:
        return str(exc)
    found = _ENTRY_REASON.match(str(entries[0][2]))
    return found.group(1) if found else str(entries[0][2])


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
    target: Path, build: "Callable[[Path], None]", then: "Callable[[], None] | None" = None
) -> None:
    """Replace `target` by the tree `build` makes, by rename, then run `then`
    with the new tree in place.

    The tree is built beside `target` and swapped in; a failure of the
    build, the swap or `then`, or an interrupt, puts back what was there:
    the tree it replaced, or nothing at all (the directories made for the
    new one included). A failed write is raised as `WriteFailed`, naming
    `target` (or what `then` named) and whether the put-back worked; when
    it did not, the replaced tree is kept beside `target` for recovery. An
    interrupt is raised again as it was.
    """
    existed = os.path.lexists(target)
    created = missing_directories(target.parent)
    staging = target.parent / f".{target.name}.staging-{os.getpid()}"
    previous = target.parent / f".{target.name}.previous-{os.getpid()}"
    swapped = False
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
            then()
    except BaseException as exc:
        shutil.rmtree(staging, ignore_errors=True)
        failed = _as_write_failure(exc, target, _put_back(target, previous, swapped, existed, created))
        if failed is None:
            raise
        raise failed from (exc.__cause__ if isinstance(exc, WriteFailed) else exc)
    shutil.rmtree(previous, ignore_errors=True)


def _as_write_failure(exc: BaseException, target: Path, undone: bool) -> "WriteFailed | None":
    """EXC as the `WriteFailed` it reports, now that the put-back is known."""
    if isinstance(exc, WriteFailed):
        return WriteFailed(exc.path, undone)
    return WriteFailed(target, undone) if isinstance(exc, OSError) else None


def _put_back(target: Path, previous: Path, swapped: bool, existed: bool, created: "list[Path]") -> bool:
    """Put back what `replace_tree` found at `target`; whether it now is.

    The new tree goes once it was swapped in (a tree that appeared there
    otherwise is not ours, and the replaced one then stays beside it), the
    replaced tree comes back, and the directories made for the new one go.
    """
    if swapped:
        shutil.rmtree(target, ignore_errors=True)
    if previous.exists() and not os.path.lexists(target):
        with contextlib.suppress(OSError):
            os.replace(previous, target)
    gone = _remove_directories(created)
    return gone and os.path.lexists(target) == existed and not previous.exists()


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
