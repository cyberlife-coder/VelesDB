"""Where the agent-hook installer may write, and how `--stage` writes.

The path half of `sync-agent-hooks.py`: the checks read off a path before
anything is written there (`unusable_path`, `unwritable_path`), and the
`--stage DIR` build that leaves `DIR` as it found it when it fails part
way. The installer owns the host trees and the composed library, so the
build takes the function that stages one host (`build`) from it; this
module imports only the client table. It ships beside the installer (in a
checkout, the source bundle and the packaged wizard alike:
`BUNDLED_RESOURCES`).
"""

from __future__ import annotations

import contextlib
import os
import shutil
import tempfile
from pathlib import Path
from typing import Callable

from agent_hooks_registry import HOST_DIRS


def unusable_path(target: Path) -> "str | None":
    """Why nothing can be created at `target`, read off the path alone."""
    chain = (target, *target.parents)
    for path in chain:
        if path.is_symlink() and not path.exists():
            return f"{path} is a symbolic link to a path that does not exist"
    nearest = next(path for path in chain if path.exists())
    if not nearest.is_dir():
        return f"{nearest} is not a directory"
    return None


def unwritable_path(target: Path) -> "str | None":
    """Why nothing can be written at `target`, or None.

    What is written there lands in `target` when it exists, and otherwise
    in the nearest existing ancestor, which the missing directories are
    created in: that one directory must be writable and searchable.
    """
    nearest = next(path for path in (target, *target.parents) if path.exists())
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
    created = _missing_directories(target)
    staging = None
    # The path being written, named by a failure that names none itself.
    writing = [target]
    try:
        target.mkdir(parents=True, exist_ok=True)
        staging = Path(tempfile.mkdtemp(prefix=".staging-", dir=target))
        for client in clients:
            writing[0] = staging / HOST_DIRS[client]
            build(client, writing[0])
        _move_into_place(staging, target, [HOST_DIRS[client] for client in clients], writing)
        return None
    except BaseException as exc:
        failure = _stage_failure(target, failure_reason(exc, writing[0]), found, staging, created)
        if isinstance(exc, (OSError, SystemExit)):
            return failure
        raise
    finally:
        if staging is not None:
            shutil.rmtree(staging, ignore_errors=True)


def _missing_directories(target: Path) -> "list[Path]":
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


def failure_reason(exc: BaseException, writing: Path) -> str:
    """What failed while `writing` was written: an `OSError`'s own words and
    the file it names, or `writing` when it names none."""
    if not isinstance(exc, OSError):
        return str(exc) or type(exc).__name__
    where = exc.filename if exc.filename is not None else writing
    return f"{exc.strerror or exc} ({where})"


def _stage_failure(
    target: Path, reason: str, found: "list[str] | None", staging: "Path | None", created: "list[Path]"
) -> str:
    """Undo a failed `stage_all` and name the failure, and whether it was undone."""
    if staging is not None:
        shutil.rmtree(staging, ignore_errors=True)
    for path in created:
        with contextlib.suppress(OSError):
            path.rmdir()
    if _listing(target) == found and (found is not None or not os.path.lexists(target)):
        return f"--stage {target}: {reason}: nothing was staged: {target} is as it was"
    return f"--stage {target}: {reason}, and {target} could not be put back as it was: look under it before staging again"
