"""Whether the velesdb-memory store is locked, and by which process.

`velesdb.lock` is a single-writer flock (VELES-031 DatabaseLocked in
velesdb-core Database::open_impl): a harness running velesdb-memory in
direct stdio holds it, and a second direct process would fail. The wizard
probes it without blocking and names the holder as best it can; it never
kills it.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

if sys.platform == "win32":
    import msvcrt  # noqa: F401  (Windows byte-range locking)
else:
    import fcntl


LOCK_FILENAME = "velesdb.lock"


def detect_lock(store: Path) -> dict:
    """Non-blocking probe of the store's single-writer flock (VELES-031).

    Returns {locked, holder_pid, holder_cmd, lock_path}. A held lock means a
    live process (harness in direct stdio, the shared daemon, velesdb-server,
    the CLI) owns the store; the wizard never kills it.
    """
    lock_path = store / LOCK_FILENAME
    result = {
        "lock_path": str(lock_path),
        "locked": False,
        "holder_pid": None,
        "holder_cmd": None,
    }
    if not lock_path.exists():
        return result
    try:
        fd = os.open(lock_path, os.O_RDWR)
    except OSError:
        return result
    try:
        try:
            if sys.platform == "win32":
                msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)  # byte 0, non-blocking
                msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
            else:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                fcntl.flock(fd, fcntl.LOCK_UN)
        except OSError:
            # BlockingIOError on POSIX, PermissionError/OSError on Windows:
            # the single-writer lock is held by a live process.
            result["locked"] = True
            result["holder_pid"], result["holder_cmd"] = _lock_holder(lock_path)
        return result
    finally:
        os.close(fd)


def _lock_holder(lock_path: Path) -> tuple[int | None, str | None]:
    """Best-effort identification of the lock holder, per platform:
    lsof/fuser + ps on POSIX, else any live velesdb-memory (pgrep);
    PowerShell or tasklist on Windows (no admin needed)."""
    if sys.platform == "win32":
        return _lock_holder_windows()
    for argv in (["lsof", "-t", str(lock_path)], ["fuser", str(lock_path)]):
        found = _opened_by(argv)
        if found:
            return found
    return _memory_process()


def _opened_by(argv: "list[str]") -> "tuple[int, str | None] | None":
    """The first pid ARGV, a tool listing who has the lock file open, prints,
    and its command; None when the tool is missing, fails or names none."""
    if not shutil.which(argv[0]):
        return None
    try:
        pids = [int(word) for word in _output(argv, 5).split() if word.isdigit()]
        return (pids[0], _output(["ps", "-o", "args=", "-p", str(pids[0])], 5).strip() or None) if pids else None
    except (subprocess.SubprocessError, ValueError):
        return None


def _memory_process() -> tuple[int | None, str | None]:
    """Any live velesdb-memory process, as pgrep lists it: its pid and line."""
    if not shutil.which("pgrep"):
        return None, None
    try:
        lines = _output(["pgrep", "-af", "velesdb-memory"], 5).strip().splitlines()
        return (int(lines[0].split()[0]), lines[0]) if lines else (None, None)
    except (subprocess.SubprocessError, ValueError):
        return None, None


def _output(argv: "list[str]", timeout: int) -> str:
    """What ARGV prints. Raises subprocess.SubprocessError."""
    return subprocess.run(argv, capture_output=True, text=True, timeout=timeout).stdout


def _lock_holder_windows() -> tuple[int | None, str | None]:
    """The first velesdb-memory process PowerShell's process list names,
    with its command line, else the one tasklist names, with its image."""
    return _cim_process() or _tasklist_process() or (None, None)


#: The first velesdb-memory process with its command line, as JSON.
_CIM_QUERY = ("Get-CimInstance Win32_Process -Filter \"Name like 'velesdb-memory%.exe'\" "
              "| Select-Object -First 1 ProcessId,CommandLine | ConvertTo-Json -Compress")


def _cim_process() -> "tuple[int, str] | None":
    """The process _CIM_QUERY finds, through PowerShell 7 else Windows
    PowerShell; None when neither is installed, the query fails or it names
    no pid or no command line."""
    ps = shutil.which("pwsh") or shutil.which("powershell")
    if ps is None:
        return None
    try:
        out = subprocess.run([ps, "-NoProfile", "-Command", _CIM_QUERY],
                             capture_output=True, text=True, timeout=15, stdin=subprocess.DEVNULL)
        return _cim_answer(out.stdout) if out.returncode == 0 else None
    except (subprocess.SubprocessError, ValueError):
        return None


def _cim_answer(stdout: str) -> "tuple[int, str] | None":
    """(pid, command line) of the process _CIM_QUERY printed, or None when it
    printed nothing or names no pid or no command line. Raises ValueError
    (json.JSONDecodeError among them)."""
    if not stdout.strip():
        return None
    info = json.loads(stdout)
    pid, cmd = info.get("ProcessId"), info.get("CommandLine")
    return (int(pid), str(cmd)) if pid and cmd else None


def _tasklist_process() -> "tuple[int, str] | None":
    """The first velesdb-memory row of tasklist's CSV with a pid, and its
    image name; None when tasklist is missing, fails or lists none."""
    if not shutil.which("tasklist"):
        return None
    try:
        rows = _output(["tasklist", "/FI", "IMAGENAME eq velesdb-memory*.exe", "/FO", "CSV", "/NH"], 10)
        return next(filter(None, map(_tasklist_row, rows.splitlines())), None)
    except (subprocess.SubprocessError, ValueError):
        return None


def _tasklist_row(line: str) -> "tuple[int, str] | None":
    """(pid, image) of a velesdb-memory row of tasklist's CSV, else None."""
    if "velesdb-memory" not in line.lower():
        return None
    parts = [cell.strip('"') for cell in line.split('","')]
    return (int(parts[1]), parts[0]) if len(parts) >= 2 and parts[1].isdigit() else None


def lock_holder_is_memory(lock: dict) -> bool:
    """True when the process holding the store lock is a direct velesdb-memory
    (stdio spawned by a harness), not the shared daemon or velesdb-server."""
    cmd = (lock.get("holder_cmd") or "").lower()
    if "velesdb-memory" not in cmd:
        return False
    # the shared daemon / velesdb-server hold the lock too — only a DIRECT
    # stdio spawn (no http/serve/daemon flag) triggers the lock-switch.
    return not any(flag in cmd for flag in ("daemon", "serve", "http", "--port"))
