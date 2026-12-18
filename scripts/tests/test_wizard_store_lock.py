"""Install wizard tests (#2759): the store lock (wizard_store_lock) — whether
it is held, and which process holds it, on POSIX and on Windows."""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
import unittest.mock
from pathlib import Path

from scripts.tests.wizard_test_support import SCRATCH, wizard_store_lock

setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave  # the shared scratch HOME


class LockTests(unittest.TestCase):
    def test_free_lock(self):
        with tempfile.TemporaryDirectory() as d:
            store = Path(d)
            store.mkdir(exist_ok=True)
            lock = wizard_store_lock.detect_lock(store)
            self.assertFalse(lock["locked"])

    def test_held_lock_detected(self):
        import fcntl
        with tempfile.TemporaryDirectory() as d:
            store = Path(d)
            lock_path = store / wizard_store_lock.LOCK_FILENAME
            fd = os.open(lock_path, os.O_RDWR | os.O_CREAT)
            fcntl.flock(fd, fcntl.LOCK_EX)  # hold it in this process
            try:
                lock = wizard_store_lock.detect_lock(store)
                self.assertTrue(lock["locked"])
            finally:
                fcntl.flock(fd, fcntl.LOCK_UN)
                os.close(fd)
            self.assertFalse(wizard_store_lock.detect_lock(store)["locked"])


class FakeTools:
    """The programs on PATH and what each prints: `which` finds the names
    given, `run` answers by program and records every command line."""

    def __init__(self, outputs: "dict[str, object]", returncode: int = 0):
        self.outputs, self.returncode, self.ran = outputs, returncode, []

    def which(self, name: str) -> "str | None":
        return f"/bin/{name}" if name in self.outputs else None

    def run(self, argv, **_kwargs):
        self.ran.append(argv)
        out = self.outputs[Path(argv[0]).name]
        if isinstance(out, Exception):
            raise out
        return subprocess.CompletedProcess(argv, self.returncode, stdout=out, stderr="")

    @contextlib.contextmanager
    def on_path(self):
        with unittest.mock.patch.object(shutil, "which", side_effect=self.which), \
             unittest.mock.patch.object(subprocess, "run", side_effect=self.run):
            yield self


class LockHolderTests(unittest.TestCase):
    """Who holds the store lock: lsof, then fuser, then pgrep on POSIX."""

    LOCK = Path("/s/velesdb.lock")

    def holder(self, outputs: "dict[str, object]") -> "tuple[object, list]":
        with FakeTools(outputs).on_path() as tools:
            return wizard_store_lock._lock_holder(self.LOCK), tools.ran

    def test_lsof_names_the_pid_and_ps_its_command(self):
        found, ran = self.holder({"lsof": "4242\n", "fuser": "1", "ps": "velesdb-memory --store /s\n"})
        self.assertEqual(found, (4242, "velesdb-memory --store /s"))
        self.assertEqual(ran, [["lsof", "-t", str(self.LOCK)], ["ps", "-o", "args=", "-p", "4242"]])

    def test_fuser_answers_when_lsof_is_missing(self):
        found, ran = self.holder({"fuser": " 4243 4244", "ps": ""})
        self.assertEqual(found, (4243, None))
        self.assertEqual(ran[0], ["fuser", str(self.LOCK)])

    def test_words_that_are_no_pid_are_skipped(self):
        self.assertEqual(self.holder({"lsof": "p x 12", "ps": "vm"})[0], (12, "vm"))

    def test_a_tool_that_fails_gives_way_to_the_next(self):
        found, ran = self.holder({"lsof": subprocess.TimeoutExpired("lsof", 5), "fuser": "7", "ps": "vm"})
        self.assertEqual(found, (7, "vm"))
        self.assertEqual([argv[0] for argv in ran], ["lsof", "fuser", "ps"])

    def test_pgrep_names_any_live_velesdb_memory_when_no_tool_names_a_pid(self):
        found, ran = self.holder({"lsof": "", "fuser": "", "pgrep": "77 velesdb-memory --port 1\n88 other\n"})
        self.assertEqual(found, (77, "77 velesdb-memory --port 1"))
        self.assertEqual(ran[-1], ["pgrep", "-af", "velesdb-memory"])

    def test_no_holder_found(self):
        self.assertEqual(self.holder({"pgrep": ""})[0], (None, None))
        self.assertEqual(self.holder({"pgrep": "x velesdb-memory"})[0], (None, None))
        self.assertEqual(self.holder({"pgrep": subprocess.SubprocessError()})[0], (None, None))
        self.assertEqual(self.holder({}), ((None, None), []))

    def test_windows_asks_its_own_tools(self):
        with unittest.mock.patch.object(sys, "platform", "win32"), \
             unittest.mock.patch.object(wizard_store_lock, "_lock_holder_windows", return_value=(5, "vm.exe")) as windows:
            self.assertEqual(wizard_store_lock._lock_holder(self.LOCK), (5, "vm.exe"))
        windows.assert_called_once_with()


class WindowsLockHolderTests(unittest.TestCase):
    """Who holds the store lock on Windows: PowerShell's process list, then
    tasklist."""

    CIM = json.dumps({"ProcessId": 900, "CommandLine": "C:\\vm\\velesdb-memory.exe --store C:\\s"})
    TASKLIST = '"velesdb-memory.exe","1234","Console","1","10,000 K"\r\n'

    def holder(self, outputs: "dict[str, object]", returncode: int = 0) -> "tuple[object, list]":
        with FakeTools(outputs, returncode).on_path() as tools:
            return wizard_store_lock._lock_holder_windows(), tools.ran

    def test_powershell_names_the_pid_and_command_line(self):
        found, ran = self.holder({"pwsh": self.CIM, "tasklist": self.TASKLIST})
        self.assertEqual(found, (900, "C:\\vm\\velesdb-memory.exe --store C:\\s"))
        self.assertEqual(len(ran), 1)
        self.assertEqual(ran[0][:3], ["/bin/pwsh", "-NoProfile", "-Command"])
        self.assertIn("Win32_Process", ran[0][3])

    def test_pwsh_is_preferred_to_windows_powershell(self):
        self.assertEqual(self.holder({"powershell": self.CIM, "pwsh": self.CIM})[1][0][0], "/bin/pwsh")
        self.assertEqual(self.holder({"powershell": self.CIM})[1][0][0], "/bin/powershell")

    def test_tasklist_answers_when_powershell_does_not(self):
        nameless = json.dumps({"ProcessId": 900, "CommandLine": None})
        for answer in ("", "not json", nameless, json.dumps({"ProcessId": 0, "CommandLine": "vm"}),
                       json.dumps({"ProcessId": "x", "CommandLine": "vm"}), subprocess.TimeoutExpired("pwsh", 15)):
            with self.subTest(answer=answer):
                found, ran = self.holder({"pwsh": answer, "tasklist": self.TASKLIST})
                self.assertEqual(found, (1234, "velesdb-memory.exe"))
                self.assertEqual(ran[-1], ["tasklist", "/FI", "IMAGENAME eq velesdb-memory*.exe", "/FO", "CSV", "/NH"])

    def test_a_failed_powershell_gives_way_to_tasklist(self):
        self.assertEqual(self.holder({"pwsh": self.CIM, "tasklist": self.TASKLIST}, returncode=1)[0],
                         (1234, "velesdb-memory.exe"))

    def test_tasklist_rows_without_a_pid_are_skipped(self):
        rows = ('INFO: No tasks are running which match the specified criteria.\r\n'
                '"velesdb-memory.exe","N/A"\r\n"VELESDB-MEMORY-2.EXE","77","Console"\r\n')
        self.assertEqual(self.holder({"tasklist": rows})[0], (77, "VELESDB-MEMORY-2.EXE"))

    def test_no_holder_found(self):
        self.assertEqual(self.holder({"tasklist": "INFO: No tasks\r\n"})[0], (None, None))
        self.assertEqual(self.holder({"tasklist": subprocess.SubprocessError()})[0], (None, None))
        self.assertEqual(self.holder({}), ((None, None), []))


if __name__ == "__main__":
    unittest.main()
