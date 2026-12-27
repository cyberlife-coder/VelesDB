"""Ctrl-C is the user's stop, wherever it lands.

* In process, the interrupt reaches the caller: `main()` never turns it
  into a return code, so a caller that installs several things (the install
  wizard) stops at once instead of going on with the next client.
* The command line turns it into exit 130 and one line on stderr, without
  a traceback: `interrupted; nothing changed` when it landed before
  anything was written, or where each client stands when a write was put
  back ("rolled back" once the tree it replaced is back, "unchanged" when
  there was none), done, or not reached.
* The wizard stops its hooks loop on it: no later client is written, the
  clients done and not started are named, and it exits 130.
"""

from __future__ import annotations

import errno
import io
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
import types
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_prechecks import ROOT_VARIABLES
from scripts.tests.test_sync_agent_hooks_rollback import SCRIPT, _Run
from scripts.tests.test_sync_agent_hooks_wait import WAITING, _Holder, _needs_flock, _staging
from scripts.tests.wizard_test_support import SCRATCH

# drives the install wizard's hooks step: the wizard tests' shared scratch HOME
setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave

REPO = Path(__file__).resolve().parents[2]
NOTHING_CHANGED = "interrupted; nothing changed\n"
THREE = ("claude-code", "codex", "windsurf")


#: `nap(seconds)` for a script the tests run in a process of its own: it says NAP,
#: then waits for the SIGINT the test sends once it read that. The
#: wait is many short sleeps: a signal that lands just before a sleep starts
#: is noted without ending it, and one sleep of a minute then outlasts the
#: test's patience.
NAP = textwrap.dedent(
    """
    def nap(seconds=60):
        import sys, time
        sys.stderr.write("NAP\\n")
        sys.stderr.flush()
        for _ in range(seconds * 100):
            time.sleep(0.01)
    """
)


def _environment(home: Path) -> "dict[str, str]":
    environment = {name: value for name, value in os.environ.items() if name not in ROOT_VARIABLES}
    return dict(environment, HOME=str(home), PYTHONDONTWRITEBYTECODE="1")


#: Run the installer as `python3 sync-agent-hooks.py ARGV` would, with a
#: Ctrl-C injected first: its siblings are imported, the injection patches
#: them, then the script runs as `__main__`.
_CLI = textwrap.dedent(
    """
    import os, runpy, sys
    sys.path.insert(0, os.path.dirname(sys.argv[1]))
    import agent_hooks_registry as registry, agent_hooks_staging as staging
    def interrupt(*args, **kwargs):
        raise KeyboardInterrupt
    real_replace = os.replace
    def replace(src, dst, *args, **kwargs):
        if os.environ["AT"] == "replace" and os.path.basename(str(dst)) == os.environ["WHERE"]:
            raise KeyboardInterrupt
        return real_replace(src, dst, *args, **kwargs)
    os.replace = replace
    real_unlink = os.unlink
    def unlink(path, *args, **kwargs):
        if os.environ["AT"] == "unlink" and os.path.basename(str(path)) == os.environ["WHERE"]:
            raise KeyboardInterrupt
        return real_unlink(path, *args, **kwargs)
    os.unlink = unlink
    if os.environ["AT"] == "before-lock":
        staging.nearest_existing = interrupt
    if os.environ["AT"] == "after-acquire":
        registry.settings_refusal = interrupt
    script = sys.argv[1]
    sys.argv = sys.argv[1:]
    runpy.run_path(script, run_name="__main__")
    """
)


class InProcessTheInterruptReachesTheCaller(_Run):
    def test_main_raises_it_and_releases_every_lock(self) -> None:
        _needs_flock(self)
        outside = Path(tempfile.mkdtemp())
        self.addCleanup(os.rmdir, outside)
        staging = _staging()
        real = staging.fcntl.flock
        first, second = sorted((self.home, outside), key=lambda path: (path.stat().st_dev, path.stat().st_ino))

        def flock(descriptor, operation):
            if os.fstat(descriptor).st_ino != second.stat().st_ino:
                return real(descriptor, operation)
            if operation & staging.fcntl.LOCK_NB:
                raise BlockingIOError(errno.EWOULDBLOCK, "held")
            raise KeyboardInterrupt

        with mock.patch.dict(os.environ, {"CODEX_HOME": str(outside / ".codex")}), \
                mock.patch.object(staging.fcntl, "flock", flock), self.assertRaises(KeyboardInterrupt):
            self.main("--install", "--client", "codex")
        descriptor = os.open(first, os.O_RDONLY)
        try:
            real(descriptor, staging.fcntl.LOCK_EX | staging.fcntl.LOCK_NB)
        finally:
            os.close(descriptor)

    def test_an_interrupted_write_is_put_back_and_still_raised(self) -> None:
        real = os.replace

        def replace(src, dst, *args, **kwargs):
            if Path(dst) == self.registry:
                raise KeyboardInterrupt
            return real(src, dst, *args, **kwargs)

        with mock.patch("os.replace", replace), self.assertRaises(KeyboardInterrupt):
            self.main("--install", "--client", "codex")
        self.assertFalse(self.tree.exists(), "the tree it swapped in is put back: there was none")
        self.assertFalse(self.registry.exists())


class TheCommandLineExits130WithOneLine(unittest.TestCase):
    def setUp(self) -> None:
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.home)

    def cli(self, at: str, *argv: str, where: str = "") -> "tuple[int, str, str]":
        environment = dict(_environment(self.home), AT=at, WHERE=where)
        run = subprocess.run(
            [sys.executable, "-c", _CLI, str(SCRIPT), *argv], env=environment, capture_output=True, text=True,
            timeout=300,
        )
        return run.returncode, run.stdout, run.stderr

    def assertNothingWritten(self) -> None:
        self.assertEqual(sorted(os.listdir(self.home)), [], "nothing was written")

    def test_before_the_lock(self) -> None:
        code, out, err = self.cli("before-lock", "--install", "--client", "codex")
        self.assertEqual((code, out, err), (130, "", NOTHING_CHANGED))
        self.assertNothingWritten()

    def test_once_the_lock_is_held(self) -> None:
        code, out, err = self.cli("after-acquire", "--install", "--client", "codex")
        self.assertEqual((code, out, err), (130, "", NOTHING_CHANGED))
        self.assertNothingWritten()

    def test_while_the_tree_is_swapped_in(self) -> None:
        # A first install put back leaves nothing: "rolled back" names a tree put back.
        code, out, err = self.cli("replace", "--install", "--client", "codex", where="velesdb-memory")
        self.assertEqual((code, out, err), (130, "", NOTHING_CHANGED))
        self.assertNothingWritten()

    def test_while_the_registry_is_replaced(self) -> None:
        code, out, err = self.cli("replace", "--install", "--client", "codex", where="hooks.json")
        self.assertEqual((code, out, err), (130, "", NOTHING_CHANGED))
        self.assertNothingWritten()

    def test_each_client_of_a_run_is_named_where_it_stands(self) -> None:
        code, out, err = self.cli("replace", "--install", "--client", "all", where="hooks.json")
        self.assertEqual(code, 130, out + err)
        self.assertEqual(err, "interrupted; installed: claude; unchanged: codex; not attempted: windsurf, devin\n")
        self.assertTrue((self.home / ".claude" / "hooks" / "velesdb-memory").is_dir())
        self.assertFalse((self.home / ".codex" / "hooks" / "velesdb-memory").exists())
        self.assertFalse((self.home / ".codeium").exists())

    def test_an_interrupted_uninstall_is_named_left_part_way(self) -> None:
        installed = subprocess.run(
            [sys.executable, str(SCRIPT), "--install", "--client", "codex"], env=_environment(self.home),
            capture_output=True, text=True, timeout=300,
        )
        self.assertEqual(installed.returncode, 0, installed.stderr)
        code, out, err = self.cli("unlink", "--uninstall", "--client", "codex", where="session-start.sh")
        tree = self.home / ".codex" / "hooks" / "velesdb-memory"
        left = sorted(str(path) for path in tree.rglob("*") if path.is_file())
        self.assertIn(str(tree / "session-start.sh"), left)
        self.assertEqual((code, out), (130, ""))
        named = err.removeprefix("interrupted; left part way: codex (left behind: ").removesuffix(")\n")
        self.assertNotEqual(named, err, "every hook file left is named")
        self.assertEqual(sorted(named.split(", ")), left)
        self.assertNotIn("velesdb-memory", (self.home / ".codex" / "hooks.json").read_text(encoding="utf-8"))

    def test_an_uninstall_interrupted_before_it_wrote_changed_nothing(self) -> None:
        installed = subprocess.run(
            [sys.executable, str(SCRIPT), "--install", "--client", "codex"], env=_environment(self.home),
            capture_output=True, text=True, timeout=300,
        )
        self.assertEqual(installed.returncode, 0, installed.stderr)
        code, out, err = self.cli("after-acquire", "--uninstall", "--client", "codex")
        self.assertEqual((code, out, err), (130, "", NOTHING_CHANGED))
        self.assertIn("velesdb-memory", (self.home / ".codex" / "hooks.json").read_text(encoding="utf-8"))

    def test_an_interrupted_stage_is_undone_and_says_nothing_changed(self) -> None:
        out = self.home / "staged"
        code, stdout, err = self.cli("replace", "--stage", str(out), "--client", "all", where="codex")
        self.assertEqual((code, stdout, err), (130, "", NOTHING_CHANGED))
        self.assertNothingWritten()

    def test_sigint_while_waiting(self) -> None:
        _needs_flock(self)
        holder = _Holder(self.home)
        self.addCleanup(holder.release)
        run = subprocess.Popen(
            [sys.executable, str(SCRIPT), "--install", "--client", "codex"],
            env=_environment(self.home), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        self.addCleanup(run.wait)
        self.addCleanup(run.kill)
        self.assertEqual(run.stderr.readline(), WAITING)
        run.send_signal(signal.SIGINT)
        out, err = run.communicate(timeout=60)
        self.assertEqual((run.returncode, out, err), (130, "", NOTHING_CHANGED))
        self.assertNothingWritten()


#: The wizard's hooks install, as the reviewer drove it: three harnesses.
#: SIGINT is given its default handler first: a suite started in the
#: background of a shell hands its children an ignored one.
_WIZARD = textwrap.dedent(
    """
    import signal, sys
    signal.signal(signal.SIGINT, signal.default_int_handler)
    sys.path.insert(0, sys.argv[1])
    from scripts.tests.wizard_test_support import wizard_skills_hooks as wizard
    plan = {"platform": {"os": "linux"}, "harnesses": [{"name": n, "installed": True} for n in sys.argv[2:]]}
    for status in wizard.install_hooks(plan):
        print("STATUS", status, flush=True)
    print("the wizard went on to the end", flush=True)
    """
)


class TheWizardStopsAtCtrlC(_Run):
    def test_sigint_while_a_client_waits_writes_no_other_client_and_exits_130(self) -> None:
        _needs_flock(self)
        holder = _Holder(self.home)
        self.addCleanup(holder.release)
        run = subprocess.Popen(
            [sys.executable, "-c", _WIZARD, str(REPO), *THREE], cwd=REPO,
            env=_environment(self.home), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        self.addCleanup(run.wait)
        self.addCleanup(run.kill)
        self.assertEqual(run.stderr.readline(), WAITING)
        run.send_signal(signal.SIGINT)
        out, err = run.communicate(timeout=60)

        self.assertEqual(run.returncode, 130, out + err)
        self.assertEqual(out, "", "no status, and the wizard did not go on")
        self.assertEqual(
            err,
            "hooks claude: interrupted; nothing changed\n"
            "hooks: stopped at Ctrl-C; not started: codex, windsurf\n",
        )
        self.assertFalse((self.home / ".codex").exists())
        self.assertFalse((self.home / ".codeium").exists())
        self.assertFalse((self.home / ".claude" / "hooks").exists())

    def test_the_clients_done_are_named_with_their_status(self) -> None:
        from scripts.tests.wizard_test_support import wizard_skills_hooks as wizard

        calls: "list[list[str]]" = []

        def main(argv, on_wait=None):
            calls.append(argv)
            if len(calls) == 2:
                interrupted = KeyboardInterrupt()
                interrupted.line = "interrupted; rolled back: codex"
                raise interrupted
            return 0

        plan = {"platform": {"os": "linux"}, "harnesses": [{"name": name, "installed": True} for name in THREE]}
        terminal = io.StringIO()
        try:
            with mock.patch.object(wizard.wizard_resources, "load_script", lambda name: types.SimpleNamespace(main=main)), \
                    mock.patch.object(wizard, "_missing_tools", lambda tools: []), \
                    mock.patch.object(sys, "stderr", terminal):
                wizard.install_hooks(plan)
        except SystemExit as stopped:
            self.assertEqual(stopped.code, 130)
        except KeyboardInterrupt:
            self.fail("the interrupt reached the wizard's caller instead of exit 130")
        else:
            self.fail("the wizard went on after Ctrl-C")
        self.assertEqual([argv[-1] for argv in calls], ["claude", "codex"], "windsurf is never started")
        self.assertEqual(
            terminal.getvalue(),
            "hooks codex: interrupted; rolled back: codex\n"
            "hooks: stopped at Ctrl-C; done: claude (ok); not started: windsurf\n",
        )

    def test_the_waiting_line_is_shown_on_every_wait(self) -> None:
        from scripts.tests.wizard_test_support import wizard_skills_hooks as wizard

        def main(argv, on_wait=None):
            on_wait(WAITING.rstrip("\n"))
            on_wait("not locked: No locks available (/x)")
            return 0

        plan = {"platform": {"os": "linux"}, "harnesses": [{"name": name, "installed": True} for name in THREE]}
        terminal = io.StringIO()
        with mock.patch.object(wizard.wizard_resources, "load_script", lambda name: types.SimpleNamespace(main=main)), \
                mock.patch.object(wizard, "_missing_tools", lambda tools: []), \
                mock.patch.object(sys, "stderr", terminal):
            statuses = wizard.install_hooks(plan)

        self.assertEqual([status.splitlines()[0] for status in statuses], [f"hooks {c}: ok" for c in ("claude", "codex", "windsurf")])
        self.assertEqual(terminal.getvalue(), WAITING + "not locked: No locks available (/x)\n" + WAITING * 2)


if __name__ == "__main__":
    unittest.main()
