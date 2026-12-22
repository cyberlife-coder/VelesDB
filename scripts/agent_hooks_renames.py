"""Every rename the agent-hook installer makes, and which of them happened.

The one rename primitive of the hooks code (`Renames.rename`): the
registry's write, the backup it sets aside, the tree it swaps in,
`--stage`'s moves and every undo of them go through it, and nothing else
in the hooks code renames (test_sync_agent_hooks_renames scans for it).
Each one is recorded before it is made. One that raised an `OSError` did
not happen; when anything else stops it, a Ctrl-C just after it returned
included, it happened if and only if its source is gone, read off the disk
at the first look and kept (`Move.happened`). An undo acts only on that
record (`Renames.undo`): it renames each move that happened back to its source, last first, so a
file the write moved aside is put back, never deleted, and a destination
another run owns (a rename that did not happen) is never touched.

A file or directory created for a write (`new_file`, `new_directory`) is
named in the caller's list before it exists, so the write's undo removes
it whatever stopped the write, a Ctrl-C just after it was created
included.

It ships beside the installer, as its other halves do (`BUNDLED_RESOURCES`).
"""

from __future__ import annotations

import errno
import os
import secrets
from pathlib import Path


class Move:
    """One rename: from `source` to `target`; whether it happened, read off
    the disk at the first look unless it returned (`happened`), then kept;
    and the move that put it back, once one was tried (`back`)."""

    def __init__(self, source: Path, target: Path) -> None:
        self.source, self.target = Path(source), Path(target)
        self._happened: "bool | None" = None
        self.back: "Move | None" = None

    @property
    def happened(self) -> bool:
        if self._happened is None:
            self._happened = not os.path.lexists(self.source)
        return self._happened

    @property
    def stands(self) -> bool:
        """Whether it happened and was not put back."""
        return self.happened and not (self.back is not None and self.back.happened)

    def make(self) -> None:
        """Rename `source` to `target`. An `OSError` is the system saying it
        did not happen, whatever became of the source since; whether it
        happened when anything else stopped it is read off the disk then."""
        try:
            os.replace(self.source, self.target)
        except OSError:
            self._happened = False
            raise
        except BaseException:
            self.happened  # noqa: B018 - read now, before anything else touches the source
            raise
        self._happened = True


class Renames:
    """The renames of one write, in the order they were made (`moves`)."""

    def __init__(self) -> None:
        self.moves: "list[Move]" = []

    def rename(self, source: Path, target: Path) -> None:
        """Rename SOURCE to TARGET, recorded before it is made."""
        move = Move(source, target)
        self.moves.append(move)
        move.make()

    def standing(self) -> "list[Move]":
        """The moves that happened and were not put back, each read once."""
        return [move for move in self.moves if move.stands]

    def holds(self, path: Path) -> bool:
        """Whether PATH holds what a move that stands put there."""
        return any(move.target == Path(path) for move in self.standing())

    def undo(self) -> "list[tuple[Path, OSError]]":
        """Put back every move that stands, last first: its target renamed
        back to its source, never over something that is there now (another
        run's: it is left alone). It stops at the first that cannot be put
        back: returned with its error, named by the path it was put back
        to; every move still standing is then left where it is (`left`)."""
        for move in reversed(self.standing()):
            try:
                if os.path.lexists(move.source):
                    raise FileExistsError(errno.EEXIST, "something else is there now", str(move.source))
                move.back = Move(move.target, move.source)
                move.back.make()
            except OSError as exc:
                return [(move.source, exc)]
        return []

    def left(self) -> "list[Path]":
        """Where each move that stands left what it moved."""
        return [move.target for move in self.standing() if os.path.lexists(move.target)]

    def gone(self, made: "list[Path]") -> "list[Path]":
        """What was there before (none of MADE, the write's own files) that a
        move that stands took away, with nothing in its place."""
        return [move.source for move in self.standing() if move.source not in made and not os.path.lexists(move.source)]


def new_file(directory: Path, prefix: str, made: "list[Path]") -> "tuple[int, Path]":
    """A new file in DIRECTORY named PREFIX and a random part, open for
    writing, private (0600); it is added to MADE before it exists, so the
    caller's undo removes it whenever it was made."""
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOINHERIT", 0)
    while True:
        path = directory / f"{prefix}{secrets.token_hex(4)}"
        made.append(path)
        try:
            return os.open(path, flags, 0o600), path
        except FileExistsError:
            made.remove(path)


def new_directory(directory: Path, prefix: str, made: "list[Path]") -> Path:
    """A new private directory in DIRECTORY named PREFIX and a random part,
    added to MADE before it exists (`new_file`)."""
    while True:
        path = directory / f"{prefix}{secrets.token_hex(4)}"
        made.append(path)
        try:
            os.mkdir(path, 0o700)
            return path
        except FileExistsError:
            made.remove(path)
