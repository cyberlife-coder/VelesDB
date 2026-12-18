"""What a run says about its lock, and when; and what is ours, by one parse.

* The line that says a run waits for another reaches the user while it
  waits, in the install wizard too (which captures what the installer
  says): `held` takes an `on_wait` callback, and the wizard's prints to the
  stderr it was started with. What the wizard shows under a client keeps
  the order the installer said it in, stdout and stderr interleaved.
* A platform without `flock` (Windows) runs unlocked without a word on
  every run: the README, `--help` and the CHANGELOG say it once. `not
  locked: <reason> (<path>)` is said only for a lock that should have
  worked, and the wizard shows a given lock line once per run, not once per
  client.
* Ctrl-C while a run waits for a lock releases every lock it took, says
  "interrupted while waiting for another run" and exits 130, without a
  traceback.
* `is_ours` and the files a handler of ours runs come from one parse of
  its command, so an uninstall never removes a handler and then calls the
  file it ran "not registered as ours".
"""

from __future__ import annotations

import contextlib
import errno
import io
import json
import os
import signal
import subprocess
import sys
import tempfile
import threading
import time
import types
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_prechecks import ROOT_VARIABLES
from scripts.tests.test_sync_agent_hooks_rollback import SCRIPT, _Run

WAITING = "waiting for another run of sync-agent-hooks\n"
INTERRUPTED = "interrupted while waiting for another run\n"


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
        if self.process.poll() is None:
            self.process.stdin.write("\n")
            self.process.stdin.flush()
        self.process.wait(timeout=20)


def _needs_flock(test: unittest.TestCase) -> None:
    if _staging().fcntl is None:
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
        from scripts.tests.test_velesdb_install_wizard import mod as wizard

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
        from scripts.tests.test_velesdb_install_wizard import mod as wizard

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
        from scripts.tests.test_velesdb_install_wizard import mod as wizard

        _needs_flock(self)
        plan = {
            "platform": {"os": "linux"},
            "harnesses": [{"name": "claude-code", "installed": True}, {"name": "codex", "installed": True}],
        }
        (self.home / ".claude").mkdir()
        (self.home / ".claude" / "settings.json").write_text("{}\n", encoding="utf-8")

        def flock(descriptor, operation):
            raise OSError(errno.ENOLCK, os.strerror(errno.ENOLCK))

        real = wizard._load_resource_script

        def load(name):
            loaded = real(name)
            patcher = mock.patch.object(_staging().fcntl, "flock", flock)
            patcher.start()
            self.addCleanup(patcher.stop)
            return loaded

        with mock.patch.object(wizard, "_load_resource_script", load):
            statuses = wizard.install_hooks(plan)
        line = f"not locked: {os.strerror(errno.ENOLCK)} ({self.home})"
        self.assertEqual([status.splitlines()[0] for status in statuses], ["hooks claude: ok", "hooks codex: ok"])
        self.assertEqual(sum(status.count(line) for status in statuses), 1, statuses)


class CtrlCWhileWaitingReleasesEveryLock(_Run):
    def test_the_locks_taken_are_released_and_the_run_exits_130(self) -> None:
        _needs_flock(self)
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(os.rmdir, outside)
        staging = _staging()
        real = staging.fcntl.flock
        # The locks are taken in the order of their identities: the second waits.
        first, second = sorted((self.home, outside), key=lambda path: (path.stat().st_dev, path.stat().st_ino))

        def flock(descriptor, operation):
            if os.fstat(descriptor).st_ino != second.stat().st_ino:
                return real(descriptor, operation)
            if operation & staging.fcntl.LOCK_NB:
                raise BlockingIOError(errno.EWOULDBLOCK, "held")
            raise KeyboardInterrupt

        with mock.patch.dict(os.environ, {"CODEX_HOME": str(outside / ".codex")}), \
                mock.patch.object(staging.fcntl, "flock", flock):
            code, out, err = self.main("--install", "--client", "codex")
        self.assertEqual((code, out, err), (130, "", WAITING + INTERRUPTED))
        descriptor = os.open(first, os.O_RDONLY)
        try:
            real(descriptor, staging.fcntl.LOCK_EX | staging.fcntl.LOCK_NB)
        finally:
            os.close(descriptor)

    def test_sigint_while_waiting_ends_in_one_line_without_a_traceback(self) -> None:
        _needs_flock(self)
        holder = _Holder(self.home)
        self.addCleanup(holder.release)
        environment = {name: value for name, value in os.environ.items() if name not in ROOT_VARIABLES}
        run = subprocess.Popen(
            [sys.executable, str(SCRIPT), "--install", "--client", "codex"],
            env=dict(environment, HOME=str(self.home)), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        self.assertEqual(run.stderr.readline(), WAITING)
        run.send_signal(signal.SIGINT)
        out, err = run.communicate(timeout=60)
        self.assertEqual((run.returncode, out, err), (130, "", INTERRUPTED))
        self.assertFalse((self.home / ".codex").exists(), "nothing was written")


class WhatIsOursComesFromOneParse(_Run):
    COMMANDS = (
        "bash {tree}/old.sh",
        "VELESDB_X=1 bash {tree}/old.sh",
        "bash '{tree}/old.sh' --verbose",
        "bash -c 'bash {tree}/old.sh'",
        "bash {tree}/old.sh && echo done",
    )

    def test_a_handler_of_ours_names_the_file_it_runs_however_it_is_written(self) -> None:
        tree = self.home / ".codex" / "hooks" / "velesdb-memory"
        for command in self.COMMANDS:
            with self.subTest(command=command):
                hook = {"type": "command", "command": command.format(tree=tree)}
                document = {"hooks": {"Notification": [{"hooks": [hook]}]}}
                self.assertTrue(_registry().is_ours(hook, "codex"))
                self.assertEqual(_registry().registered_scripts(document, "codex"), {"old.sh"})

    def test_an_uninstall_removes_the_file_a_handler_it_removed_ran(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        (self.tree / "old.sh").write_text("#!/bin/sh\n", encoding="utf-8")
        document = json.loads(self.registry.read_text(encoding="utf-8"))
        command = f"VELESDB_X=1 bash {self.tree}/old.sh"
        document["hooks"]["Notification"] = [{"hooks": [{"type": "command", "command": command}]}]
        self.registry.write_text(json.dumps(document), encoding="utf-8")

        code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        self.assertIn(f"  removed old.sh from {self.tree}: not shipped by this repository, registered as ours\n", out)
        self.assertFalse((self.tree / "old.sh").exists())
        self.assertNotIn("Notification", json.loads(self.registry.read_text(encoding="utf-8")).get("hooks", {}))


if __name__ == "__main__":
    unittest.main()
