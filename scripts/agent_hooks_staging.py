"""Where the agent-hook installer may write, how `--stage` writes, and how
a failed write is told.

The path half of `sync-agent-hooks.py`: the checks read off a path before
anything is written there (`unusable_path`, `unwritable_path`), the
`--stage DIR` build that leaves `DIR` as it found it when it fails part
way, the one description of a write that failed (`describe_failure`,
`WriteFailed`, `stopped_report`), for every mode, the removal of an
installed tree's files (`remove_installed`), and the advisory lock a run
holds (`held`). Every rename goes through the one rename primitive
(`agent_hooks_renames.Renames`: one that raised an `OSError` did not
happen, and one a Ctrl-C stopped did if and only if its source is gone, read
off the disk), and an undo renames back what it recorded:
a tree the install replaced is put back, never removed. Every removal goes
through one checked helper (`removed`): what it cannot remove is named,
never ignored. The installer owns the host trees and the composed library,
so the build takes the function that stages one host (`build`) from it;
this module imports only the client table and paths, the failure type, that
helper and the commit point (`Commit`) from the registry module. It ships
beside the installer (in a checkout, the source bundle and the packaged wizard
alike: `BUNDLED_RESOURCES`).
"""

from __future__ import annotations

import contextlib
import os
import shutil
import signal
import sys
from pathlib import Path
from typing import Callable, Iterable, Iterator

from agent_hooks_registry import HOST_DIRS, Commit, WriteFailed, client_root, hooks_target, removed, settings_path
from agent_hooks_renames import Renames, new_directory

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


def stage_refusal(raw: str, holding: bool = True) -> "str | None":
    """Why the host trees cannot be built under the path `raw`, or None.

    Decided before anything is written, so a refused run leaves the target
    as it found it: no path at all (what `--stage "$(mktemp -d)"` passes when
    `mktemp` failed), a path that is or sits below a symbolic link to
    nothing or anything else that is not a directory, a directory it cannot
    write in (an existing target, or the nearest existing ancestor a new one
    is created in: nothing is written anywhere else), and, unless HOLDING
    is false, a directory that already holds one of the host trees (a link
    to nothing in its place included): a run that writes reads that only
    once it holds the lock on the directory (`stage_all`).
    """
    if not raw.strip():
        return "--stage was given an empty path"
    target = Path(raw)
    unusable = unusable_path(target) or unwritable_path(target)
    if unusable is not None:
        return unusable
    present = [host_dir for host_dir in HOST_DIRS.values() if holding and os.path.lexists(target / host_dir)]
    if present:
        return f"{target} already holds {', '.join(present)}"
    return None


def stage_all(
    target: Path, clients: "tuple[str, ...]", build: "Callable[[str, Path], None]", commit: "Commit | None" = None
) -> "tuple[str | None, Leftovers]":
    """Stage every host of `clients` under `target` with `build`, or say why not.

    The run makes the directories `target` needs (each named before it is
    made), then holds an exclusive lock on `target` (`held`) for the rest
    of the run: what it finds there, the build, the moves, the undo and
    what it reports. Two runs staging one `target` never interleave: the
    second waits, then checks `target` again and refuses it when the first
    staged there (`stage_refusal`); one that finds `target` removed while it
    waited (the first one's undo) makes it again.

    The trees are built in a hidden directory inside `target` (named before
    it is made) and moved into place only once every host is staged: the
    moves never leave `target`'s filesystem, so a `target` that is a mount
    point stages like any other, and nothing is written outside it. A
    failure part way (a copy, a full disk, a move) undoes what was done:
    each move that happened is renamed back (`Renames.undo`), then the
    staging directory and the directories made for `target` are removed, so
    `target` is left as it was found; an undo step that fails is named with
    what it left. Returns the refusal (`None` once staged) and what could
    not be removed once staged (the emptied staging directory); an
    interrupt (Ctrl-C) is undone the same way, then raised again (as
    `Interrupted`, naming what it left, when the undo failed). Its commit
    point is the last tree's move (COMMIT's rename): past it, nothing is
    undone and a Ctrl-C is raised as it is, for the caller's `past_commit`.
    """
    commit = commit if commit is not None else RunCommit()
    created: "list[Path]" = []
    # The tree being built or moved, as the user will find it in `target`,
    # what the run made, the renames it made, and whether it holds the lock.
    state: dict = {"writing": target, "made": [], "moves": Renames(), "locked": False}
    try:
        with _locked(target, created):
            return _stage_locked(target, clients, build, commit, (created, state))
    except BaseException as exc:
        if state["locked"]:
            raise
        return _unlocked_failure(exc, target, created), []


def _stage_locked(
    target: Path, clients: "tuple[str, ...]", build: "Callable[[str, Path], None]", commit: Commit,
    run: "tuple[list[Path], dict]",
) -> "tuple[str | None, Leftovers]":
    """`stage_all` once it holds the lock on TARGET: what TARGET holds is
    read, then the trees are staged, or undone and reported."""
    created, state = run
    found = None if target in created else _listing(target)
    try:
        state["locked"] = True
        refusal = stage_refusal(str(target))
        if refusal is not None:  # another run staged `target` while this one waited
            _remove_directories(created)
            return refused_stage(refusal), []
        _stage_in(target, clients, build, state, commit)
    except BaseException as exc:
        if commit.done:
            raise
        return _stage_failed(exc, target, found, created, state), []
    return None, commit.cleanup(list(state["made"]))


@contextlib.contextmanager
def _locked(target: Path, created: "list[Path]") -> Iterator[None]:
    """Make TARGET and its missing parents (each added to CREATED before it
    is made), then hold an exclusive lock on it for the block; when TARGET
    is no longer the directory locked once the lock is held (another run's
    undo removed it while this one waited), make it and lock it again."""
    while True:
        for path in reversed(missing_directories(target)):
            created.insert(0, path)
            try:
                os.mkdir(path)
            except FileExistsError:
                created.remove(path)
        identity = _identity(target)
        with held([target], exclusive=True):
            if _identity(target) == identity:
                yield
                return


def _identity(path: Path) -> "tuple[int, int] | None":
    """PATH's `(st_dev, st_ino)`, or None when there is nothing there."""
    try:
        status = os.stat(path)
    except OSError:
        return None
    return status.st_dev, status.st_ino


def _unlocked_failure(exc: BaseException, target: Path, created: "list[Path]") -> str:
    """A stage stopped before it held the lock (making `target`, or waiting
    for it): only the directories it made are removed; a Ctrl-C is raised
    again (nothing was written), a failure named."""
    _remove_directories(created)
    if not isinstance(exc, OSError):
        raise exc
    reason, left = describe_failure(exc, target), _present(list(reversed(created)))
    if not left:
        return f"--stage {target}: {reason}: nothing was staged: {target} is as it was"
    return (f"--stage {target}: {reason}, and {target} could not be put back as it was: look under it before "
            f"staging again\n  left behind: {', '.join(str(path) for path in left)}")


def _stage_in(
    target: Path, clients: "tuple[str, ...]", build: "Callable[[str, Path], None]", state: dict, commit: Commit
) -> None:
    """Build every host of CLIENTS in a new staging directory in TARGET,
    then move each into place (`_move_into_place`)."""
    staging = new_directory(target, ".staging-", state["made"])
    commit.pending.append(staging)
    for client in clients:
        state["writing"] = target / HOST_DIRS[client]
        build(client, staging / HOST_DIRS[client])
    _move_into_place(target, staging, [HOST_DIRS[client] for client in clients], state, commit)


def refused_stage(refusal: str) -> str:
    """What `--stage` says when REFUSAL keeps it from writing anything."""
    return (
        f"{refusal}: --stage builds a new tree and replaces nothing. "
        'Give it a directory of its own, e.g. --stage "$(mktemp -d)".'
    )


def _stage_failed(exc: BaseException, target: Path, found: "list[str] | None", created: "list[Path]", state: dict) -> str:
    """Undo a stage that EXC stopped before its commit point: the refusal
    for a failed write; anything else raised again (a Ctrl-C whose undo
    left paths as `Interrupted("left")`, naming them)."""
    failure = _undo_stage(target, describe_failure(exc, state["writing"]), found, created, state)
    if isinstance(exc, KeyboardInterrupt) and "could not be put back" in failure:
        raise Interrupted("left", line=_stage_interrupted_line(failure)) from None
    if not isinstance(exc, (OSError, SystemExit)):
        raise exc
    return failure


def _undo_stage(target: Path, reason: str, found: "list[str] | None", created: "list[Path]", state: dict) -> str:
    """Undo a failed `stage_all` (`_stage_failure`). A second Ctrl-C stops
    the undo where it is: `Interrupted("left")`, every path left named."""
    try:
        return _stage_failure(target, reason, found, created, state)
    except KeyboardInterrupt:
        left = ", ".join(str(path) for path in _left_in(target, found, created))
        line = f"interrupted; --stage {target} could not be put back as it was: look under it before staging again"
        raise Interrupted("left", line=line + (f" (left behind: {left})" if left else "")) from None


def _stage_interrupted_line(failure: str) -> str:
    """The line an interrupted stage that could not be put back ends with:
    what it says first, and every path it left."""
    lines = failure.splitlines()
    left = [line.strip() for line in lines[1:] if line.startswith("  left behind: ")]
    return f"interrupted; {lines[0]}" + (f" ({left[0]})" if left else "")


def replace_tree(
    target: Path,
    build: "Callable[[Path], None]",
    then: "Callable[[], Leftovers | None] | None" = None,
    commit: "Commit | None" = None,
) -> Leftovers:
    """Replace `target` by the tree `build` makes, by rename, then run `then`
    with the new tree in place.

    The tree is built beside `target` and swapped in, each rename through
    the rename primitive; a failure of the build, the swap or `then`, or an
    interrupt, puts back what was there by renaming back each rename that
    happened, read off the disk: the tree it replaced, or nothing at all
    (the directories made for the new one included). A failed write is raised as `WriteFailed`, naming
    `target` (or what `then` named) and whether the put-back worked; when
    it did not, every path it left is named (the replaced tree is kept
    beside `target` for recovery), with the error that stopped it. A
    Ctrl-C is raised again as `Interrupted`: rolled back (the tree it
    replaced put back), unchanged (there was none, and nothing is left), or
    left part way with every path the put-back left. Once COMMIT (the
    write `then` makes; its rename's source gone) is done, nothing is put back: a Ctrl-C is `Interrupted("done")`, naming
    every path still to remove (the replaced tree among them).

    Returns:
        What could not be removed once the new tree was in place (the tree
        it replaced, and what `then` returns): the write itself stands.
    """
    commit = commit if commit is not None else RunCommit()
    swap = _Swap(target, os.path.lexists(target), missing_directories(target.parent))
    commit.pending.append(swap.previous)
    try:
        left = _swap_in(swap, build, then)
    except BaseException as exc:
        _raise_if_committed(exc, commit)
        stuck, put_back = _undo_swap(swap)
        failed = _as_write_failure(exc, swap, put_back, stuck)
        if failed is None:
            _raise_interrupted(exc, put_back, stuck, swap)
        raise failed from (exc.__cause__ if isinstance(exc, WriteFailed) else exc)
    return removed_after_commit([swap.previous], left)


def _raise_if_committed(exc: BaseException, commit: Commit) -> None:
    """A Ctrl-C once COMMIT is done (or one its cleanup raised as done) as
    `Interrupted("done")`, naming what it named and every path still to
    remove: the write stands, and nothing is put back."""
    if isinstance(exc, KeyboardInterrupt) and (commit.done or getattr(exc, "standing", None) == "done"):
        raise Interrupted("done", _committed_leftovers(exc, commit)) from None


def _committed_leftovers(exc: BaseException, commit: Commit) -> "list[Path]":
    """What EXC named, then each of COMMIT's pending paths still there, once each."""
    return list(dict.fromkeys([*getattr(exc, "leftovers", ()), *_present(commit.pending)]))


class _Swap:
    """Where `replace_tree` is: its target, whether one was there, the
    directories made for it, the trees beside it, and its renames."""

    def __init__(self, target: Path, existed: bool, created: "list[Path]") -> None:
        self.target, self.existed, self.created, self.moves = target, existed, created, Renames()
        self.staging = target.parent / f".{target.name}.staging-{os.getpid()}"
        self.previous = target.parent / f".{target.name}.previous-{os.getpid()}"


def _swap_in(swap: _Swap, build: "Callable[[Path], None]", then: "Callable[[], Leftovers | None] | None") -> Leftovers:
    """Build the new tree beside the target, swap it in, then run THEN: the
    write's commit point is THEN's own (the registry it writes)."""
    swap.target.parent.mkdir(parents=True, exist_ok=True)
    for leftover in (swap.staging, swap.previous):
        shutil.rmtree(leftover, ignore_errors=True)
    build(swap.staging)
    if swap.existed:
        swap.moves.rename(swap.target, swap.previous)
    swap.moves.rename(swap.staging, swap.target)
    return list(then() or []) if then is not None else []


def _undo_swap(swap: _Swap) -> "tuple[Leftovers, PutBack]":
    """Put back what `replace_tree` found at its target; what it could not.

    Each rename of the swap that happened is renamed back, last first (the
    new tree to its staging name, the tree it replaced to the target), then
    the new tree and the directories made for it go. Returns what could not
    be removed, then every path still left (the replaced tree kept beside
    the target, the new one, a directory made for it) with the error that
    stopped the put-back and the path it was putting back to. A second
    Ctrl-C stops the undo where it is: `Interrupted("left")` naming every
    path left and what is missing."""
    try:
        stopped = swap.moves.undo()
        stuck = removed([] if swap.moves.holds(swap.staging) else [swap.staging])
        _remove_directories(swap.created)
        return stuck, (_left_by_put_back(swap), (stopped[0][1], stopped[0][0]) if stopped else None)
    except KeyboardInterrupt:
        left = _present([swap.staging]) + _left_by_put_back(swap)
        raise Interrupted("left", left, missing=_missing(swap)) from None


def _present(paths: "list[Path]") -> "list[Path]":
    """Those of PATHS still there."""
    return [path for path in paths if os.path.lexists(path)]


def _missing(swap: _Swap) -> "list[Path]":
    """The target, when a tree was there and none is now."""
    return [swap.target] if swap.existed and not os.path.lexists(swap.target) else []


def _raise_interrupted(exc: BaseException, put_back: "PutBack", stuck: Leftovers, swap: _Swap) -> None:
    """Raise EXC again; a Ctrl-C as `Interrupted`: left part way with the
    paths the put-back left (`_put_back`, STUCK) and what is missing;
    rolled back once the tree it replaced is put back; unchanged when there
    was none, and nothing is left."""
    if not isinstance(exc, KeyboardInterrupt):
        raise exc
    left, missing = [path for path, _error in stuck] + put_back[0], _missing(swap)
    standing = "left" if left or missing else "undone" if swap.existed else "unchanged"
    raise Interrupted(standing, left, missing=missing) from None


def removed_after_commit(paths: "list[Path]", left: Leftovers = ()) -> Leftovers:
    """The cleanup once a write stands: remove PATHS (`removed`), returned
    with LEFT (what the write already left). A Ctrl-C here is past the
    commit point: `Interrupted("done")`, naming every path still there and
    LEFT's."""
    try:
        return removed(paths) + list(left)
    except KeyboardInterrupt:
        raise Interrupted("done", _present(paths) + [path for path, _error in left]) from None


class RunCommit(Commit):
    """The installer's commit point (`Commit`, read off the disk): a Ctrl-C
    in the cleanup once the write stands says so (`removed_after_commit`)."""

    def cleanup(self, paths: "list[Path]") -> Leftovers:
        return removed_after_commit(paths)


def uninstall_standing(hook_files: "list[Path]", changed: bool) -> str:
    """Where an interrupted uninstall stands: done once none of HOOK_FILES
    is left; part way once it CHANGED its registry or removed a file; else
    unchanged."""
    there = _present(hook_files)
    if not there:
        return "done"
    return "left" if changed or len(there) < len(hook_files) else "unchanged"


@contextlib.contextmanager
def past_commit(commit: Commit, standing: "str | Callable[[], str]" = "done") -> Iterator[None]:
    """A Ctrl-C in the block once COMMIT is done is past the write's commit
    point, wherever the code stood: `Interrupted(STANDING)` (a callable
    reads it then), naming what it named and every path of COMMIT's
    pending still there. Before the commit, or one that already says it
    was put back or left part way, it is raised as it is."""
    try:
        yield
    except KeyboardInterrupt as interrupt:
        if not commit.done or getattr(interrupt, "standing", None) in ("undone", "left"):
            raise
        stood = standing() if callable(standing) else standing
        raise Interrupted(stood, _committed_leftovers(interrupt, commit)) from None


#: What `_put_back` leaves: the paths, and the error that stopped it.
PutBack = "tuple[list[Path], tuple[BaseException, Path] | None]"


def _as_write_failure(exc: BaseException, swap: "_Swap", put_back: PutBack, stuck: Leftovers) -> "WriteFailed | None":
    """EXC as the `WriteFailed` it reports, now that the undo is known:
    undone only when it, the staging tree's removal (STUCK) and what `then`
    raised all were, and unchanged when it was undone with no tree there
    before (nothing was put back: "rolled back" names a tree put back)."""
    leftovers, restore = put_back
    paths = [path for path, _error in stuck] + leftovers
    undoing = [(error, path) for path, error in stuck] + ([restore] if restore is not None else [])
    if isinstance(exc, WriteFailed):
        failed = WriteFailed(exc.path, exc.undone, exc.leftovers + tuple(paths), exc.restores + tuple(undoing))
    elif isinstance(exc, OSError):
        failed = WriteFailed(swap.target, True, paths, undoing)
    else:
        return None
    failed.unchanged = failed.undone and not swap.existed
    return failed


def _left_by_put_back(swap: _Swap) -> "list[Path]":
    """What a put-back left, as far as it went: where each rename that
    still stands left what it moved, and the directories made for it."""
    return swap.moves.left() + _present(swap.created)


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


def _move_into_place(target: Path, staging: Path, host_dirs: "list[str]", state: dict, commit: Commit) -> None:
    """Move each tree staged in STAGING into `target`, through the run's
    renames (`state["moves"]`), the last by COMMIT's rename (the stage's
    commit point). `state["writing"]` is kept on the tree being moved. Each
    move is recorded with whether it happened, so the undo
    (`_stage_failure`) puts back exactly the trees this run moved, whatever
    stopped it: a rename that returned just before a Ctrl-C is put back,
    and a destination another run put there first (the rename refused it)
    is never touched."""
    for index, host_dir in enumerate(host_dirs, 1):
        state["writing"] = target / host_dir
        rename = commit.rename if index == len(host_dirs) else state["moves"].rename
        rename(staging / host_dir, state["writing"])


def _stage_failure(target: Path, reason: str, found: "list[str] | None", created: "list[Path]", state: dict) -> str:
    """Undo a failed `stage_all` and name the failure, and whether it was
    undone: every tree it moved is renamed back into the staging directory,
    which is then removed with the directories made for `target`; when it
    was not undone, every undo step that failed, with its error, and every
    path left in or for `target`."""
    moves = state["moves"]
    stuck = moves.undo()
    stuck += removed([path for path in state["made"] if not moves.holds(path)])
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


def say_handlers(verb: str, handlers: "list[tuple[str, str]]", client: str) -> None:
    """Name each of HANDLERS (`handlers_left`): it names CLIENT's tree but is
    not ours, so it stays where it is (VERB "found", "left", "would leave")."""
    for event, _command in handlers:
        print(f"  {verb} a handler under {event} in {settings_path(client)}: it names {hooks_target(client)}, "
              "and is not a command this installer writes")


def say_states(states: "tuple[list[str], list[str], list[str]]", extras: "list[str]",
               extra_entries: "list[str]") -> None:
    """One line per artefact a check compared: its state, then what is
    installed and not shipped."""
    for label, names in zip(("in step", "drifted", "absent"), states):
        for name in names:
            print(f"  {name}: {label}")
    for name in extras:
        print(f"  {name}: unexpected (installed, not shipped by this repository)")
    for name in extra_entries:
        print(f"  {name}: unexpected registry state")


def say_staged(target: Path, clients: "tuple[str, ...]", dry_run: bool, left: Leftovers) -> None:
    """Name each host tree `--stage` built under TARGET (would build, on a
    dry run), then what it could not remove: a Ctrl-C while it says so is
    past the commit point, every path LEFT named (a dry run changed
    nothing)."""
    with interrupted_as("unchanged" if dry_run else "done", left):
        for client in clients:
            verb = "would stage" if dry_run else "staged"
            print(f"  {verb} {HOST_DIRS[client]}" + (f" under {target}" if dry_run else ""))
        for line in leftover_report(left):
            print(line)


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
    `STOPPED`'s outcomes, "unchanged" until a write began, "done" once the
    write stands, whatever is interrupted after its commit point), with
    every path it left (`leftovers`: what a write could not put back, or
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


class LockWaitInterrupted(Interrupted):
    """Ctrl-C while a run waited for a lock: every lock it took is released,
    and nothing was written."""


def as_command(main: "Callable[[], int]") -> int:
    """MAIN() as a command: a Ctrl-C ends it with exit 130 and one line on
    stderr (`Interrupted.line`), never a traceback. The handler the script
    set while it loaded its modules gives way to the default one inside
    this guard, so no Ctrl-C falls between the two. In process, the installer's `main()` lets the
    interrupt reach its caller."""
    try:
        signal.signal(signal.SIGINT, signal.default_int_handler)
        return main()
    except KeyboardInterrupt as interrupt:
        print(getattr(interrupt, "line", None) or "interrupted; nothing changed", file=sys.stderr)
        return 130


@contextlib.contextmanager
def interrupted_as(standing: str, left: Leftovers = ()) -> Iterator[None]:
    """Raise a Ctrl-C in the block as `Interrupted(standing)`, naming what
    the run already left (LEFT), unless it already says where it left
    things."""
    try:
        yield
    except Interrupted:
        raise
    except KeyboardInterrupt:
        raise Interrupted(standing, [path for path, _error in left]) from None


@contextlib.contextmanager
def staged_when_interrupted(clients: "tuple[str, ...]") -> Iterator[None]:
    """`--stage`'s commit point: a Ctrl-C once every tree is in place
    (`Interrupted("done")`) ends it naming them staged, and every path it
    left."""
    try:
        yield
    except Interrupted as interrupt:
        if interrupt.standing != "done":
            raise
        left = ", ".join(str(path) for path in interrupt.leftovers)
        line = f"interrupted; staged: {', '.join(clients)}" + (f"; left behind: {left}" if left else "")
        raise Interrupted("done", interrupt.leftovers, line=line) from None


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
    named = (("left behind", getattr(interrupt, "leftovers", ())), ("missing", getattr(interrupt, "missing", ())))
    parts = [f"{label}: {', '.join(str(path) for path in paths)}" for label, paths in named if paths]
    return [f"{clients[done]} ({'; '.join(parts)})" if parts else clients[done]]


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
