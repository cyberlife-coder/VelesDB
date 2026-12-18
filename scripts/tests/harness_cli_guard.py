"""Keep a test module off the harness CLIs (`claude`, `codex`, ...).

On a developer's machine those programs read and write the developer's own
configuration, so a test must never reach them. Patching `subprocess.run`
caught that one API and nothing else: `Popen`, `check_call`, `os.system`, a
shell, or a script the test runs all went past it. A guard on PATH catches
every one of them, grandchildren included: a directory holding one shim per
harness CLI goes first on PATH; a shim records its command line and exits
non-zero, and tear_down fails naming every command that reached one. The
scripts.tests package installs one for all its modules (its __init__); a test
that expects a call puts its own fake earlier on PATH, and a test that builds a
PATH from scratch adds `bin_dir` to it.
"""

from __future__ import annotations

import importlib
import os
import shlex
import shutil
import sys
import tempfile
from pathlib import Path
from typing import Iterable

SCRIPTS = Path(__file__).resolve().parents[1]
#: Programs the wizard runs that are no harness CLI, let through by name, and
#: why: each only reads, and a test that needs a known answer puts a fake first
#: on PATH. The plan runs `node --version` once for Claude Desktop's bridge
#: (wizard_bridge.resolve).
ALLOWED = {"node": "`node --version`, the Node.js check of Claude Desktop's bridge: it reads, never configures"}


def harness_clis() -> frozenset[str]:
    """Every harness CLI the install wizard knows: its own table
    (wizard_harnesses.HARNESSES) is the list."""
    if str(SCRIPTS) not in sys.path:
        sys.path.insert(0, str(SCRIPTS))  # the wizard's modules import their siblings
    harnesses = importlib.import_module("wizard_harnesses")
    return frozenset(h["cli"] for h in harnesses.HARNESSES if h["cli"])


def _write_shim(directory: Path, name: str, log: Path) -> None:
    """A program called NAME that appends its command line to LOG and fails.
    On Windows it is a `.cmd`: shells and PATH lookups find it, but a direct
    CreateProcess of a bare NAME only looks for NAME.exe."""
    if sys.platform == "win32":
        body = f'@echo {name} %*>> "{log}"\r\n@exit /b 97\r\n'
        (directory / f"{name}.cmd").write_text(body, encoding="utf-8")
        return
    shim = directory / name
    shim.write_text(f'#!/bin/sh\nprintf "%s\\n" "{name} $*" >> {shlex.quote(str(log))}\nexit 97\n',
                    encoding="utf-8")
    shim.chmod(0o755)


class HarnessCliGuard:
    """Shims for NAMES (default: every harness CLI) first on PATH."""

    def __init__(self, names: "Iterable[str] | None" = None) -> None:
        self._names = None if names is None else frozenset(names)
        self._root: "Path | None" = None
        self._saved_path: "str | None" = None

    @property
    def bin_dir(self) -> Path:
        if self._root is None:
            raise RuntimeError("the guard is not installed")
        return self._root / "bin"

    def install(self) -> None:
        self._root = Path(tempfile.mkdtemp(prefix="harness-cli-guard-"))
        self.bin_dir.mkdir()
        for name in sorted(self._names if self._names is not None else harness_clis()):
            _write_shim(self.bin_dir, name, self._root / "calls.log")
        self._saved_path = os.environ.get("PATH")
        os.environ["PATH"] = os.pathsep.join(filter(None, (str(self.bin_dir), self._saved_path)))

    def calls(self) -> "list[str]":
        """The command lines that reached a shim so far."""
        log = self._root / "calls.log" if self._root is not None else None
        if log is None or not log.exists():
            return []
        return log.read_text(encoding="utf-8").splitlines()

    def uninstall(self) -> "list[str]":
        """Restore PATH, remove the shims, and return what reached them."""
        calls = self.calls()
        if self._saved_path is None:
            os.environ.pop("PATH", None)
        else:
            os.environ["PATH"] = self._saved_path
        if self._root is not None:
            shutil.rmtree(self._root, ignore_errors=True)
        self._root = None
        return calls

    def tear_down(self) -> None:
        calls = self.uninstall()
        if calls:
            raise AssertionError("tests reached a harness CLI instead of a fake first on PATH: "
                                 + "; ".join(calls))
