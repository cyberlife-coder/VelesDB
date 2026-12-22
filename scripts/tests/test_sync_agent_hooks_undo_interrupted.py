"""A Ctrl-C while a write is undone says what the undo left, whatever it undoes.

The hook tree's put-back and the registry's share one account of it
(`agent_hooks_registry.interrupted_undo`). Before, a Ctrl-C in the registry's
undo of a write an `OSError` stopped passed as a plain Ctrl-C: the run said
`rolled back` (an uninstall, `nothing changed`) with the registry's staging
file, or the user's backup under a hidden name, still there and named nowhere.

The sweep fails each rename of the registry's write in turn, then lands a
Ctrl-C before and after each file operation that follows, for a reinstall
over a backup, a first install and an uninstall. The line is held to the
disk: what differs from before the run is named, what is named is so, and
"rolled back" or "nothing changed" means HOME is as it was.
"""

from __future__ import annotations

import os
import re
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_client_all import _snapshot
from scripts.tests.test_sync_agent_hooks_interrupt_commit import CODEX
from scripts.tests.test_sync_agent_hooks_renames import NEW_BACKUP, REGISTRY, SET_ASIDE, _Renamed
from scripts.tests.test_sync_agent_hooks_rollback import _broken, _failing, _full

UNINSTALL = ("--uninstall", "--client", "codex")
#: What changes a directory: every file operation of an undo.
CHANGES = ("replace", "unlink", "rmdir", "mkdir", "open")


class _Stopping:
    """`os` failing the rename PATTERN matches with a full disk, then raising
    a Ctrl-C BEFORE (or after) the NTH change of a directory that follows."""

    def __init__(self, pattern: str, nth: int, before: bool) -> None:
        self.pattern, self.nth, self.before = pattern, nth, before
        self.failed, self.seen = False, 0

    def patched(self):
        return mock.patch.multiple(os, **{name: self._wrapped(name, getattr(os, name)) for name in CHANGES})

    def _wrapped(self, name: str, real):
        def change(*args, **kwargs):
            if name == "open" and not args[1] & os.O_CREAT:
                return real(*args, **kwargs)
            if name == "replace" and not self.failed and self._matches(*args):
                self.failed = True
                raise _full("rename")
            return self._stopped(name, real, args, kwargs) if self.failed else real(*args, **kwargs)

        return change

    def _matches(self, source, target) -> bool:
        return re.fullmatch(self.pattern, f"{Path(source).name} -> {Path(target).name}") is not None

    def _stopped(self, name: str, real, args: tuple, kwargs: dict):
        self.seen += 1
        landing = self.seen == self.nth
        if landing and self.before:
            raise KeyboardInterrupt
        result = real(*args, **kwargs)
        if landing:
            if name == "open":
                os.close(result)
            raise KeyboardInterrupt
        return result


def _named(line: str, label: str) -> "set[str]":
    found = re.search(rf"{label}: ([^;)]+)", line)
    return set(found.group(1).split(", ")) if found else set()


class _Undone(_Renamed):
    def reinstall(self) -> None:
        self.installed_twice_with_a_backup()

    def first(self) -> None:
        self.registry.parent.mkdir(parents=True)
        self.registry.write_bytes(b'{"theme": "x"}')

    def assert_told(self, before: dict, line: str) -> None:
        """LINE says how HOME now differs from BEFORE, and nothing else."""
        now = _snapshot(self.home)
        changed = {str(self.home / path) for path in now if now[path] != before.get(path)}
        missing = {str(self.home / path) for path in before.keys() - now.keys()}
        left, gone = _named(line, "left behind"), _named(line, "missing")
        self.assertEqual(_outside(changed, left), set(), f"changed, unnamed: {line}")
        self.assertEqual(_outside(missing, gone | left), set(), f"missing, unnamed: {line}")
        self.assertEqual({path for path in left if _outside(changed, {path}) == changed}, set(), f"unchanged: {line}")
        self.assertLessEqual(gone, missing, line)
        self.assertEqual("left part way" in line, bool(changed | missing), line)


def _outside(paths: "set[str]", named: "set[str]") -> "set[str]":
    """Those of PATHS that are none of NAMED, nor in one."""
    return {path for path in paths if not named.intersection((path, *map(str, Path(path).parents)))}


class ACtrlCInTheRegistrysUndoSaysWhatItLeft(_Undone):
    def sweep(self, prepare, argv: "tuple[str, ...]", patterns: "tuple[str, ...]", clean: str) -> None:
        prepare()
        saved = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, saved)
        shutil.copytree(self.home, saved / "home")
        before, landed = _snapshot(self.home), 0
        for pattern in patterns:
            for land_before in (True, False):
                nth = 1
                while self.stopped(argv, _Stopping(pattern, nth, land_before), before, clean):
                    shutil.rmtree(self.home)
                    shutil.copytree(saved / "home", self.home)
                    nth, landed = nth + 1, landed + 1
        self.assertGreater(landed, 6, "the undo changes something at each failure")

    def stopped(self, argv: "tuple[str, ...]", stopping: _Stopping, before: dict, clean: str) -> bool:
        """Run ARGV into STOPPING; whether its Ctrl-C landed (the undo was
        still running), the line then checked against the disk."""
        with self.subTest(argv=argv, rename=stopping.pattern, nth=stopping.nth, before=stopping.before):
            with stopping.patched():
                try:
                    self.main(*argv)
                except KeyboardInterrupt as interrupt:
                    self.assert_told(before, interrupt.line)
                    if "left part way" not in interrupt.line:
                        self.assertEqual(interrupt.line, clean)
        self.assertTrue(stopping.failed, "the rename was reached")
        return stopping.seen >= stopping.nth

    def test_of_a_reinstall(self) -> None:
        self.sweep(self.reinstall, CODEX, (SET_ASIDE, NEW_BACKUP, REGISTRY), "interrupted; rolled back: codex")

    def test_of_a_first_install(self) -> None:
        self.sweep(self.first, CODEX, (NEW_BACKUP, REGISTRY), "interrupted; nothing changed")

    def test_of_an_uninstall(self) -> None:
        self.sweep(self.reinstall, UNINSTALL, (SET_ASIDE, NEW_BACKUP, REGISTRY), "interrupted; nothing changed")


class WhatTheRegistrysUndoLeftIsKept(_Undone):
    def test_by_a_ctrl_c_in_the_tree_s_put_back_that_follows(self) -> None:
        self.reinstall()

        def replace(src: Path, dst: Path):
            if ".previous-" in src.name:
                return KeyboardInterrupt()
            return self.restore_fails(src, dst)

        with _failing(replace=replace):
            line = self.interrupted(*CODEX)

        left = {self.kept()[0], *self.tree.parent.glob(".velesdb-memory.*")}
        self.assertEqual(len(left), 3, "the user's backup, the tree replaced, the new tree")
        self.assertEqual(_named(line, "left behind"), set(map(str, left)))
        self.assertEqual(_named(line, "missing"), {str(self.tree)})

    def test_when_nothing_is_left_and_the_backup_is_gone(self) -> None:
        """What was moved away was removed there (by another program): it is
        named missing, and the client left part way, with nothing to name left."""
        self.reinstall()

        def replace(src: Path, dst: Path):
            if ".kept-" in src.name:
                src.unlink()
            return KeyboardInterrupt() if dst == self.registry else None

        with _failing(replace=replace):
            line = self.interrupted(*CODEX)

        self.assertEqual(line, f"interrupted; left part way: codex (missing: {self.backup})")

    def test_when_a_ctrl_c_started_it_and_a_step_failed(self) -> None:
        self.reinstall()

        def replace(src: Path, dst: Path):
            if dst == self.registry:
                return KeyboardInterrupt()
            return _broken("restore") if ".kept-" in src.name else None

        with _failing(replace=replace):
            line = self.interrupted(*CODEX)

        self.assertEqual(line, f"interrupted; left part way: codex (left behind: {self.kept()[0]}; "
                               f"missing: {self.backup})")


if __name__ == "__main__":
    unittest.main()
