"""A rename happened if and only if its source is gone, and a Ctrl-C is read so.

Nothing holds Ctrl-C off a rename, on any platform: what a Ctrl-C reports
is read off the disk once, at the first look after it. A registry write
stands once its staging file is gone; a `--stage` move happened once its
staged tree is gone, and the last one is the stage's commit point. So:

* A Ctrl-C as the registry's rename returns says `interrupted; installed:
  <client>`, the registry naming a tree that stands, whatever the client's
  directory held before (nothing, `config.toml`, a registry with no hook,
  Claude's `settings.json`). One that lands before it puts the write back:
  `interrupted; nothing changed` for a first install, HOME as it was;
  `interrupted; rolled back: codex` only once a replaced tree is put back.
* A stage interrupted as a move returns, before its last, says
  `interrupted; nothing changed`, and DIR is removed: every tree moved is
  undone. As its last move returns, it says `interrupted; staged: ...`.
* The undo removes only trees this run moved: a destination another run
  put there first (the rename refused it) is left as it is. Two runs
  staging one DIR are serialized by a lock on it: the second waits, then
  refuses DIR, which holds the first one's trees.

Each Ctrl-C is driven in process (raised as the rename returns) and on the
command line (a real SIGINT while the run naps just after the rename).
"""

from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_interrupt import _environment
from scripts.tests.test_sync_agent_hooks_interrupt_commit import CODEX, _Interrupted
from scripts.tests.test_sync_agent_hooks_rollback import SCRIPT
from scripts.tests.test_sync_agent_hooks_stage import _snapshot
from scripts.tests.test_sync_agent_hooks_wait import _needs_flock

NOTHING_CHANGED = "interrupted; nothing changed"
#: The client directory a first install finds, and what it holds: what the
#: install's tree and registry then go beside.
PRE_STATES = {
    "nothing": ("codex", {}),
    "a codex config": ("codex", {".codex/config.toml": 'model = "x"\n'}),
    "a codex registry with no hook": ("codex", {".codex/hooks.json": '{"hooks": {}}\n'}),
    "a claude settings file": ("claude", {".claude/settings.json": "{}\n"}),
}
REGISTRY = {"codex": ".codex/hooks.json", "claude": ".claude/settings.json"}
TREE = {"codex": ".codex/hooks/velesdb-memory", "claude": ".claude/hooks/velesdb-memory"}


def _registry_rename(src: Path, dst: Path) -> bool:
    return dst.name in ("hooks.json", "settings.json") and "staging-" in src.name


def _replacing(around, at):
    """`os.replace` with a Ctrl-C raised where AT(src, dst) says: AROUND
    "after" the rename returns, "instead" of it."""
    real = os.replace

    def replace(src, dst, *args, **kwargs):
        if around == "instead" and at(Path(src), Path(dst)):
            raise KeyboardInterrupt
        real(src, dst, *args, **kwargs)
        if around == "after" and at(Path(src), Path(dst)):
            raise KeyboardInterrupt

    return mock.patch("os.replace", replace)


class _Disk(_Interrupted):
    def line(self, around: str, at, *argv: str) -> str:
        """The one line the run ends with on the Ctrl-C AROUND/AT raise."""
        with _replacing(around, at), self.assertRaises(KeyboardInterrupt) as raised:
            self.main(*argv)
        return getattr(raised.exception, "line", None) or NOTHING_CHANGED

    def pre_state(self, files: dict) -> None:
        for name, text in files.items():
            (self.home / name).parent.mkdir(parents=True, exist_ok=True)
            (self.home / name).write_text(text, encoding="utf-8")

    def fresh(self) -> None:
        for name in os.listdir(self.home):
            shutil.rmtree(self.home / name)


class AFirstInstallIsReadOffItsRegistrysStagingFile(_Disk):
    def test_as_the_registry_rename_returns_it_is_installed_whatever_was_there(self) -> None:
        for name, (client, files) in PRE_STATES.items():
            with self.subTest(pre_state=name):
                self.fresh()
                self.pre_state(files)

                line = self.line("after", _registry_rename, "--install", "--client", client)

                self.assertEqual(line, f"interrupted; installed: {client}")
                registry = (self.home / REGISTRY[client]).read_text(encoding="utf-8")
                self.assertIn(str(self.home / TREE[client]), registry)
                self.assertTrue((self.home / TREE[client] / "session-start.sh").is_file(), "the tree it names stands")

    def test_before_the_registry_rename_nothing_changed_whatever_was_there(self) -> None:
        for name, (client, files) in PRE_STATES.items():
            with self.subTest(pre_state=name):
                self.fresh()
                self.pre_state(files)
                before = _snapshot(self.home)

                line = self.line("instead", _registry_rename, "--install", "--client", client)

                self.assertEqual(line, NOTHING_CHANGED)
                self.assertEqual(_snapshot(self.home), before)
                for path, text in files.items():
                    self.assertEqual((self.home / path).read_text(encoding="utf-8"), text)

    def test_a_reinstall_before_it_is_rolled_back_to_the_tree_it_replaced(self) -> None:
        self.assertEqual(self.main(*CODEX)[0], 0)
        (self.tree / "session-start.sh").write_text("# the tree before\n", encoding="utf-8")

        line = self.line("instead", _registry_rename, *CODEX)

        self.assertEqual(line, "interrupted; rolled back: codex")
        self.assertEqual((self.tree / "session-start.sh").read_text(encoding="utf-8"), "# the tree before\n")
        self.assertEqual(self.previous(), [])

    def test_of_several_clients_rolled_back_names_a_tree_put_back_only(self) -> None:
        self.assertEqual(self.main(*CODEX)[0], 0)
        codex = lambda src, dst: _registry_rename(src, dst) and dst.parent.name == ".codex"  # noqa: E731
        claude = lambda src, dst: _registry_rename(src, dst) and dst.parent.name == ".claude"  # noqa: E731

        self.assertEqual(
            self.line("instead", codex, "--install", "--client", "all"),
            "interrupted; installed: claude; rolled back: codex; not attempted: windsurf, devin",
        )
        self.fresh()
        self.assertEqual(
            self.line("instead", codex, "--install", "--client", "all"),
            "interrupted; installed: claude; unchanged: codex; not attempted: windsurf, devin",
        )
        self.fresh()
        self.assertEqual(self.line("instead", claude, "--install", "--client", "all"), NOTHING_CHANGED)


class AStageMoveHappenedOnceItsStagedTreeIsGone(_Disk):
    def setUp(self) -> None:
        super().setUp()
        self.out = self.home / "staged"

    def moving(self, host_dir: str):
        return lambda src, dst: dst == self.out / host_dir and ".staging-" in str(src)

    def test_a_ctrl_c_as_an_earlier_move_returns_undoes_every_move(self) -> None:
        for host_dir in ("claude-code", "codex", "windsurf"):
            with self.subTest(after=host_dir):
                line = self.line("after", self.moving(host_dir), "--stage", str(self.out))

                self.assertEqual(line, NOTHING_CHANGED)
                self.assertFalse(os.path.lexists(self.out), "every tree moved is removed, DIR with them")

    def test_a_ctrl_c_as_the_last_move_returns_is_staged(self) -> None:
        line = self.line("after", self.moving("devin"), "--stage", str(self.out))

        staging = sorted(self.out.glob(".staging-*"))
        self.assertEqual(line, "interrupted; staged: claude, codex, windsurf, devin; left behind: " + str(staging[0]))
        self.assertEqual(sorted(os.listdir(self.out)), sorted(["claude-code", "codex", "windsurf", "devin", staging[0].name]))

    def test_a_destination_another_run_put_there_first_is_left_as_it_is(self) -> None:
        real = os.replace

        def replace(src, dst, *args, **kwargs):
            if Path(dst) == self.out / "codex" and not os.path.lexists(dst):
                (self.out / "codex").mkdir()
                (self.out / "codex" / "theirs.sh").write_text("# another run's\n", encoding="utf-8")
            return real(src, dst, *args, **kwargs)

        with mock.patch("os.replace", replace):
            code, _out, err = self.main("--stage", str(self.out))

        self.assertEqual(code, 1, err)
        self.assertIn("could not be put back as it was", err)
        self.assertEqual((self.out / "codex" / "theirs.sh").read_text(encoding="utf-8"), "# another run's\n")
        self.assertEqual(sorted(os.listdir(self.out)), ["codex"], "the tree this run moved is removed, the other kept")


#: Run the installer as `python3 sync-agent-hooks.py ARGV` would, napping
#: just after the rename onto a path named AFTER whose source was staged:
#: the SIGINT lands in the nap, the rename done. With HOLD set, it instead
#: waits before that rename until HOLD exists (a run paused part way).
_NAPPING = textwrap.dedent(
    """
    import os, runpy, sys, time
    real = os.replace
    def replace(src, dst, *args, **kwargs):
        named = os.path.basename(str(dst)) == os.environ["AFTER"] and "staging-" in str(src)
        if named and os.environ.get("HOLD"):
            sys.stderr.write("PAUSED\\n")
            sys.stderr.flush()
            while not os.path.exists(os.environ["HOLD"]):
                time.sleep(0.05)
        real(src, dst, *args, **kwargs)
        if named and not os.environ.get("HOLD"):
            sys.stderr.write("NAP\\n")
            sys.stderr.flush()
            time.sleep(60)
    os.replace = replace
    script = sys.argv[1]
    sys.argv = sys.argv[1:]
    runpy.run_path(script, run_name="__main__")
    """
)


def _closed(run: subprocess.Popen) -> None:
    """RUN's pipes closed, whatever the test read of them."""
    for pipe in (run.stdout, run.stderr):
        if pipe is not None:
            pipe.close()


class _CommandLine(unittest.TestCase):
    def setUp(self) -> None:
        if shutil.which("jq") is None:
            self.skipTest("jq is not installed: every install is refused for it")
        if os.name == "nt":
            self.skipTest("no SIGINT can be sent to another process here (Windows)")
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.home)

    def start(self, after: str, *argv: str, **extra: str) -> subprocess.Popen:
        run = subprocess.Popen(
            [sys.executable, "-c", _NAPPING, str(SCRIPT), *argv],
            env=dict(_environment(self.home), AFTER=after, **extra),
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        self.addCleanup(_closed, run)
        self.addCleanup(run.wait)
        self.addCleanup(run.kill)
        return run

    def signalled(self, after: str, *argv: str) -> "tuple[int, str, str]":
        run = self.start(after, *argv)
        self.assertEqual(run.stderr.readline(), "NAP\n")
        run.send_signal(signal.SIGINT)
        out, err = run.communicate(timeout=60)
        return run.returncode, out, err


class ARealSigintJustAfterTheRenameOnTheCommandLine(_CommandLine):
    def test_a_first_install_in_each_pre_state_is_installed(self) -> None:
        for name, (client, files) in PRE_STATES.items():
            with self.subTest(pre_state=name):
                for entry in os.listdir(self.home):
                    shutil.rmtree(self.home / entry)
                for path, text in files.items():
                    (self.home / path).parent.mkdir(parents=True, exist_ok=True)
                    (self.home / path).write_text(text, encoding="utf-8")

                code, out, err = self.signalled(Path(REGISTRY[client]).name, "--install", "--client", client)

                self.assertEqual((code, out, err), (130, "", f"interrupted; installed: {client}\n"))
                self.assertIn(str(self.home / TREE[client]), json.dumps(json.loads((self.home / REGISTRY[client]).read_text())))
                self.assertTrue((self.home / TREE[client] / "session-start.sh").is_file())

    def test_a_stage_is_undone_before_its_last_move_and_staged_after_it(self) -> None:
        out_dir = self.home / "staged"
        code, out, err = self.signalled("codex", "--stage", str(out_dir))
        self.assertEqual((code, out, err), (130, "", NOTHING_CHANGED + "\n"))
        self.assertFalse(os.path.lexists(out_dir))

        code, out, err = self.signalled("devin", "--stage", str(out_dir))
        staging = sorted(out_dir.glob(".staging-*"))
        self.assertEqual((code, out), (130, ""))
        self.assertEqual(err, f"interrupted; staged: claude, codex, windsurf, devin; left behind: {staging[0]}\n")


class TwoRunsStagingOneDirAreSerialized(_CommandLine):
    def test_the_second_waits_then_refuses_and_the_first_one_s_trees_stand(self) -> None:
        _needs_flock(self)
        out_dir, release = self.home / "staged", self.home / "release"
        first = self.start("claude-code", "--stage", str(out_dir), HOLD=str(release))
        self.assertEqual(first.stderr.readline(), "PAUSED\n")
        second = self.start("none", "--stage", str(out_dir))
        self.assertEqual(second.stderr.readline(), "waiting for another run of sync-agent-hooks\n")
        release.touch()

        _out, first_err = first.communicate(timeout=60)
        self.assertEqual(first.returncode, 0, first_err)
        _out, err = second.communicate(timeout=60)
        self.assertEqual(second.returncode, 1)
        self.assertIn(f"{out_dir} already holds claude-code, codex, windsurf, devin", err)
        for host_dir in ("claude-code", "codex", "windsurf", "devin"):
            self.assertTrue(any((out_dir / host_dir).rglob("*.sh")), f"{host_dir} stands")


#: Run `--stage` as the command line would, stopped on its move onto
#: `<DIR>/codex`: it says READY, waits until GO exists (another run is then
#: waiting for its lock), and fails there (`STOP=oserror`: a full disk) or
#: is interrupted (`STOP=interrupt`); each directory its undo removes is
#: then removed slowly, so a run let in before the undo ends would show.
_STOPPED = textwrap.dedent(
    """
    import errno, os, runpy, shutil, sys, time
    real_replace, real_rmtree = os.replace, shutil.rmtree
    def replace(src, dst, *args, **kwargs):
        if os.path.basename(str(dst)) == "codex" and ".staging-" in str(src):
            sys.stderr.write("READY\\n")
            sys.stderr.flush()
            while not os.path.exists(os.environ["GO"]):
                time.sleep(0.05)
            if os.environ["STOP"] == "interrupt":
                raise KeyboardInterrupt
            raise OSError(errno.ENOSPC, "No space left on device", str(dst))
        return real_replace(src, dst, *args, **kwargs)
    def rmtree(path, *args, **kwargs):
        time.sleep(1)
        return real_rmtree(path, *args, **kwargs)
    os.replace, shutil.rmtree = replace, rmtree
    script = sys.argv[1]
    sys.argv = sys.argv[1:]
    runpy.run_path(script, run_name="__main__")
    """
)


class AStageStoppedWhileAnotherWaitsKeepsItsLockToTheEnd(_CommandLine):
    """The lock on DIR covers the whole of a `--stage` run: what it reads
    first, its moves, its undo and what it reports. A run stopped while
    another waits names only what it left itself, and the other then
    stages every tree."""

    def test_the_stopped_run_names_its_own_and_the_waiting_one_stages(self) -> None:
        _needs_flock(self)
        for stop, said in (("oserror", "nothing was staged: {out} is as it was"), ("interrupt", NOTHING_CHANGED)):
            for existed in (True, False):
                with self.subTest(stop=stop, dir_existed=existed):
                    out_dir, go = self.home / f"staged-{stop}-{existed}", self.home / f"go-{stop}-{existed}"
                    if existed:
                        out_dir.mkdir()
                    stopped = self.start_stopped(out_dir, go, stop)
                    self.assertEqual(stopped.stderr.readline(), "READY\n")
                    waiting = self.start("none", "--stage", str(out_dir))
                    self.assertEqual(waiting.stderr.readline(), "waiting for another run of sync-agent-hooks\n")
                    go.touch()

                    _out, err = stopped.communicate(timeout=120)
                    self.assertIn(said.format(out=out_dir), err)
                    self.assertNotIn("left behind", err)
                    _out, waited = waiting.communicate(timeout=120)
                    self.assertEqual(waiting.returncode, 0, waited)
                    self.assertEqual(sorted(os.listdir(out_dir)), ["claude-code", "codex", "devin", "windsurf"])
                    for host_dir in ("claude-code", "codex", "windsurf", "devin"):
                        self.assertTrue(any((out_dir / host_dir).rglob("*.sh")), f"{host_dir} stands")

    def start_stopped(self, out_dir: Path, go: Path, stop: str) -> subprocess.Popen:
        run = subprocess.Popen(
            [sys.executable, "-c", _STOPPED, str(SCRIPT), "--stage", str(out_dir)],
            env=dict(_environment(self.home), GO=str(go), STOP=stop),
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        self.addCleanup(_closed, run)
        self.addCleanup(run.wait)
        self.addCleanup(run.kill)
        return run


if __name__ == "__main__":
    unittest.main()
