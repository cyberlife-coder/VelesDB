"""What a run says about its lock, and when; and what is ours, by one parse.

* The line that says a run waits for another reaches the user while it
  waits, in the install wizard too (which captures what the installer
  says): `held` takes an `on_wait` callback, and the wizard's prints to the
  stderr it was started with. What the wizard shows under a client keeps
  the order the installer said it in, stdout and stderr interleaved.
* A platform without `flock` (Windows) runs unlocked without a word on
  every run: the README, `--help` and the CHANGELOG say it once. `not
  locked: <reason> (<path>)` is said only for a lock that should have
  worked, and the wizard shows a given `not locked:` line once per run, not
  once per client (the waiting line, on every wait). Ctrl-C while a run
  waits: `test_sync_agent_hooks_interrupt`.
* `is_ours` and the file a handler of ours runs come from one reading of
  its command (the installer's own, byte for byte), so an uninstall never
  removes a handler and then calls the file it ran "not registered as
  ours", nor keeps one and removes its file.
"""

from __future__ import annotations

import contextlib
import errno
import importlib.util
import io
import json
import os
import subprocess
import sys
import threading
import time
import types
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_rollback import SCRIPT, _Run
from scripts.tests.wizard_test_support import SCRATCH

# drives the install wizard's hooks step: the wizard tests' shared scratch HOME
setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave

WAITING = "waiting for another run of sync-agent-hooks\n"


def _staging():
    return sys.modules["agent_hooks_staging"]


def _registry():
    return sys.modules["agent_hooks_registry"]


class _Holder:
    """Another process holding an exclusive lock on DIRECTORY until released."""

    def __init__(self, directory: Path) -> None:
        code = (
            "import fcntl, os, sys; fd = os.open(sys.argv[1], os.O_RDONLY); "
            "fcntl.flock(fd, fcntl.LOCK_EX); print('held', flush=True); sys.stdin.readline()"
        )
        self.process = subprocess.Popen(
            [sys.executable, "-c", code, str(directory)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )
        self.process.stdout.readline()

    def release(self) -> None:
        """Let the holder go, wait for it, and close both pipes."""
        if self.process.poll() is None:
            self.process.stdin.write("\n")
            self.process.stdin.flush()
        self.process.wait(timeout=20)
        self.process.stdin.close()
        self.process.stdout.close()


def _needs_flock(test: unittest.TestCase) -> None:
    """Skip TEST where the installer takes no lock: no `fcntl`, as on Windows
    (read off the platform, so a test run on its own needs no loaded installer)."""
    if importlib.util.find_spec("fcntl") is None:
        test.skipTest("no flock on this platform: runs are not locked")


class TheWaitingLineReachesTheUserWhileTheRunWaits(_Run):
    def test_held_hands_the_line_to_on_wait_and_says_nothing_itself(self) -> None:
        _needs_flock(self)
        holder = _Holder(self.home)
        self.addCleanup(holder.release)
        told: "list[str]" = []
        entered = threading.Event()

        def hold() -> None:
            with _staging().held([self.home], exclusive=True, on_wait=told.append):
                entered.set()

        said = io.StringIO()
        with contextlib.redirect_stderr(said):
            waiter = threading.Thread(target=hold, daemon=True)
            waiter.start()
            for _ in range(100):
                if told:
                    break
                time.sleep(0.05)
            self.assertEqual(told, [WAITING.rstrip("\n")], "the callback is told before the wait ends")
            self.assertFalse(entered.is_set())
            holder.release()
            waiter.join(timeout=20)
        self.assertTrue(entered.is_set())
        self.assertEqual(said.getvalue(), "")

    def test_the_wizard_prints_it_to_the_terminal_during_the_wait(self) -> None:
        from scripts.tests.wizard_test_support import wizard_skills_hooks as wizard

        _needs_flock(self)
        holder = _Holder(self.home)
        self.addCleanup(holder.release)
        plan = {"platform": {"os": "linux"}, "harnesses": [{"name": "codex", "installed": True}]}
        statuses: "list[str]" = []
        terminal = io.StringIO()
        with contextlib.redirect_stderr(terminal):
            wizard_run = threading.Thread(target=lambda: statuses.extend(wizard.install_hooks(plan)), daemon=True)
            wizard_run.start()
            for _ in range(100):
                if terminal.getvalue():
                    break
                time.sleep(0.05)
            self.assertEqual(terminal.getvalue(), WAITING, "said while the other run still holds the lock")
            self.assertEqual(statuses, [])
            holder.release()
            wizard_run.join(timeout=120)
        self.assertEqual(statuses[0].splitlines()[0], "hooks codex: ok")
        self.assertNotIn("waiting", statuses[0])

    def test_the_wizard_keeps_the_order_the_installer_spoke_in(self) -> None:
        from scripts.tests.wizard_test_support import wizard_skills_hooks as wizard

        def main(argv, on_wait=None):
            print("first, on stdout")
            print("second, on stderr", file=sys.stderr)
            print("third, on stdout")
            return 0

        plan = {"platform": {"os": "linux"}, "harnesses": [{"name": "codex", "installed": True}]}
        status = wizard._deploy_hooks(types.SimpleNamespace(main=main), "codex", plan)

        self.assertEqual(
            status.splitlines(),
            ["hooks codex: ok", "    first, on stdout", "    second, on stderr", "    third, on stdout"],
        )


class APlatformWithoutFlockSaysItOnceInTheDocumentation(_Run):
    def test_a_run_without_flock_says_nothing_about_it(self) -> None:
        with mock.patch.object(_staging(), "fcntl", None):
            for mode in ("--check", "--install"):
                with self.subTest(mode=mode):
                    code, out, err = self.main(mode, "--client", "codex")
                    self.assertEqual((code, err), (0, ""), out)

    def test_help_states_the_platform_limit(self) -> None:
        result = subprocess.run([sys.executable, str(SCRIPT), "--help"], capture_output=True, text=True, check=True)
        self.assertIn("On Windows, which has no flock, runs are not locked", " ".join(result.stdout.split()))

    def test_the_wizard_shows_a_lock_line_once_per_run(self) -> None:
        from scripts.tests.wizard_test_support import wizard_skills_hooks as wizard

        _needs_flock(self)
        plan = {
            "platform": {"os": "linux"},
            "harnesses": [{"name": "claude-code", "installed": True}, {"name": "codex", "installed": True}],
        }
        (self.home / ".claude").mkdir()
        (self.home / ".claude" / "settings.json").write_text("{}\n", encoding="utf-8")

        def flock(descriptor, operation):
            raise OSError(errno.ENOLCK, os.strerror(errno.ENOLCK))

        real = wizard.wizard_resources.load_script

        def load(name):
            loaded = real(name)
            patcher = mock.patch.object(_staging().fcntl, "flock", flock)
            patcher.start()
            self.addCleanup(patcher.stop)
            return loaded

        with mock.patch.object(wizard.wizard_resources, "load_script", load):
            statuses = wizard.install_hooks(plan)
        line = f"not locked: {os.strerror(errno.ENOLCK)} ({self.home})"
        self.assertEqual([status.splitlines()[0] for status in statuses], ["hooks claude: ok", "hooks codex: ok"])
        self.assertEqual(sum(status.count(line) for status in statuses), 1, statuses)


class WhatIsOursComesFromOneParse(_Run):
    #: The command the installer writes for old.sh, then spellings of it that are the user's.
    WRITTEN = "bash {tree}/old.sh"
    THEIRS = (
        "VELESDB_X=1 bash {tree}/old.sh",
        "bash '{tree}/old.sh' --verbose",
        "bash -c 'bash {tree}/old.sh'",
        "bash {tree}/old.sh && echo done",
    )

    def test_the_written_handler_names_the_file_it_runs_and_no_other_does(self) -> None:
        for command in (self.WRITTEN, *self.THEIRS):
            with self.subTest(command=command):
                hook = {"type": "command", "command": command.format(tree=self.tree)}
                document = {"hooks": {"Notification": [{"hooks": [hook]}]}}
                ours = command == self.WRITTEN
                self.assertEqual(_registry().is_ours(hook, "codex"), ours)
                self.assertEqual(_registry().registered_scripts(document, "codex"), {"old.sh"} if ours else set())

    def test_an_uninstall_removes_the_file_a_handler_it_removed_ran_and_keeps_the_others(self) -> None:
        for command in (self.WRITTEN, self.THEIRS[0]):
            with self.subTest(command=command):
                self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
                (self.tree / "old.sh").write_text("#!/bin/sh\n", encoding="utf-8")
                document = json.loads(self.registry.read_text(encoding="utf-8"))
                handler = {"type": "command", "command": command.format(tree=self.tree)}
                document["hooks"]["Notification"] = [{"hooks": [handler]}]
                self.registry.write_text(json.dumps(document), encoding="utf-8")

                code, out, err = self.main("--uninstall", "--client", "codex")

                self.assertEqual(code, 0, out + err)
                left = json.loads(self.registry.read_text(encoding="utf-8")).get("hooks", {})
                if command == self.WRITTEN:
                    self.assertIn(f"  removed old.sh from {self.tree}: not shipped by this repository, "
                                  "registered as ours\n", out)
                    self.assertFalse((self.tree / "old.sh").exists())
                    self.assertNotIn("Notification", left)
                else:
                    self.assertIn(f"  left old.sh in {self.tree}: not shipped by this repository, "
                                  "not registered as ours\n", out)
                    self.assertTrue((self.tree / "old.sh").exists())
                    self.assertEqual(left["Notification"], [{"hooks": [handler]}])


if __name__ == "__main__":
    unittest.main()
