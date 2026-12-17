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
    """Which directory `--stage target` must write in and may not, or None.

    An existing target takes the host trees, and its parent the private
    staging directory beside it; a new one is created, with that staging
    directory, under its nearest existing ancestor.
    """
    nearest = next(path for path in (target, *target.parents) if path.exists())
    needed = (target, target.parent) if nearest == target else (nearest,)
    for path in needed:
        if not os.access(path, os.W_OK | os.X_OK):
            return f"{path} is not writable"
    return None


def stage_refusal(raw: str) -> "str | None":
    """Why the host trees cannot be built under the path `raw`, or None.

    Decided before anything is written, so a refused run leaves the target
    as it found it: no path at all (what `--stage "$(mktemp -d)"` passes when
    `mktemp` failed), a path that is or sits below a symbolic link to
    nothing or anything else that is not a directory, a directory it cannot
    write in, and a directory that already holds one of the host trees (a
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

    The trees are built in a private directory beside `target` and moved
    into it only once every host is staged; a failure part way (a copy, a
    full disk, a move) undoes what was done, so `target` is left as it was
    found by construction. Returns the refusal, `None` once staged.
    """
    found = _listing(target)
    created = [path for path in (target.parent, *target.parent.parents) if not os.path.lexists(path)]
    staging = None
    try:
        target.parent.mkdir(parents=True, exist_ok=True)
        staging = Path(tempfile.mkdtemp(prefix=f".{target.name}.staging-", dir=target.parent))
        for client in clients:
            build(client, staging / HOST_DIRS[client])
        _move_into_place(staging, target, [HOST_DIRS[client] for client in clients])
        return None
    except (OSError, SystemExit) as exc:
        return _stage_failure(target, exc, found, staging, created)
    finally:
        if staging is not None:
            shutil.rmtree(staging, ignore_errors=True)


def _listing(target: Path) -> "list[str] | None":
    """What `target` holds, or None when there is nothing there."""
    return sorted(os.listdir(target)) if target.is_dir() else None


def _move_into_place(staging: Path, target: Path, host_dirs: "list[str]") -> None:
    """Move each staged tree into `target`, undoing the moves if one fails."""
    made = not target.exists()
    target.mkdir(exist_ok=True)
    moved = []
    try:
        for host_dir in host_dirs:
            os.replace(staging / host_dir, target / host_dir)
            moved.append(target / host_dir)
    except OSError:
        for path in moved:
            shutil.rmtree(path, ignore_errors=True)
        if made:
            target.rmdir()
        raise


def _stage_failure(
    target: Path, exc: BaseException, found: "list[str] | None", staging: "Path | None", created: "list[Path]"
) -> str:
    """Undo a failed `stage_all` and name the failure, and whether it was undone."""
    if staging is not None:
        shutil.rmtree(staging, ignore_errors=True)
    for path in created:
        with contextlib.suppress(OSError):
            path.rmdir()
    reason = f"{exc.strerror} ({exc.filename})" if isinstance(exc, OSError) and exc.strerror else str(exc)
    if _listing(target) == found and (found is not None or not os.path.lexists(target)):
        return f"--stage {target}: {reason}: nothing was staged: {target} is as it was"
    return f"--stage {target}: {reason}, and {target} could not be put back as it was: look under it before staging again"
