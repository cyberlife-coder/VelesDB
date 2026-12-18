"""A write stands once its last rename returns, and the run says so.

The status a Ctrl-C reports is read off the write's commit mark, set as the
rename that commits it returns, never off where the code stood. A Ctrl-C
that lands as that rename completes, or in the check that follows it (the
registry symlink guard), says the write is done: an install is installed
(never rolled back, the registry never left naming a tree put back), an
uninstall whose registry is stripped is left part way naming every hook
file it left, and a stage is staged. On POSIX the Ctrl-C is held off from
just before the rename until the mark is set, so the two go together: the
signal tests send a real SIGINT as the rename returns, in process and on
the command line.
"""

from __future__ import annotations

import json
import os
import pathlib
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
import threading
import traceback
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_interrupt import _environment
from scripts.tests.test_sync_agent_hooks_interrupt_commit import CODEX, _Interrupted
from scripts.tests.test_sync_agent_hooks_rollback import FOREIGN, SCRIPT

REGISTRIES = ("settings.json", "hooks.json")


def _committing(src: Path, dst: Path) -> bool:
    """Whether this rename commits a registry write."""
    return dst.name in REGISTRIES and "staging-" in src.name


def _in_the_guard():
    """A Ctrl-C raised once, inside the registry symlink check that follows
    the rename committing a registry write (`write_settings`)."""
    real_replace, real_is_symlink = os.replace, pathlib.Path.is_symlink
    committed, fired = set(), []

    def replace(src, dst, *args, **kwargs):
        real_replace(src, dst, *args, **kwargs)
        if _committing(Path(src), Path(dst)):
            committed.add(Path(dst))

    def is_symlink(path):
        writing = any(frame.name == "write_settings" for frame in traceback.extract_stack())
        if writing and path in committed and not fired:
            fired.append(path)
            raise KeyboardInterrupt
        return real_is_symlink(path)

    return mock.patch.multiple(os, replace=replace), mock.patch.object(pathlib.Path, "is_symlink", is_symlink), fired


def _signalled_as(commits):
    """A real SIGINT sent to the main thread once, as the rename that COMMITS
    (src, dst) returns."""
    real_replace, fired = os.replace, []

    def replace(src, dst, *args, **kwargs):
        real_replace(src, dst, *args, **kwargs)
        if commits(Path(src), Path(dst)) and not fired:
            fired.append(Path(dst))
            signal.pthread_kill(threading.main_thread().ident, signal.SIGINT)

    return mock.patch.multiple(os, replace=replace), fired


def _needs_a_real_sigint(test: unittest.TestCase) -> None:
    if not hasattr(signal, "pthread_kill"):
        test.skipTest("no thread-directed signals here (Windows)")
    if signal.getsignal(signal.SIGINT) is not signal.default_int_handler:
        test.skipTest("SIGINT is not Python's default handler in this runner")


class _AtTheMark(_Interrupted):
    """Each case driven twice: a Ctrl-C raised inside the post-commit guard,
    and a real SIGINT sent as the committing rename returns."""

    def at_the_mark(self, how: str, *argv: str, commits=_committing) -> str:
        if how == "guard":
            replacing, checking, fired = _in_the_guard()
            with replacing, checking:
                line = self.interrupted(*argv)
        else:
            _needs_a_real_sigint(self)
            replacing, fired = _signalled_as(commits)
            with replacing:
                line = self.interrupted(*argv)
        self.assertEqual(len(fired), 1, "the Ctrl-C landed where it was aimed")
        return line

    def named(self, line: str, prefix: str) -> "list[str]":
        """The paths LINE names after PREFIX, sorted; LINE must start with it."""
        if line == prefix.removesuffix(" (left behind: "):
            return []
        self.assertTrue(line.startswith(prefix) and line.endswith(")"), line)
        return sorted(line.removeprefix(prefix).removesuffix(")").split(", "))

    def hook_files(self, tree: Path) -> "list[str]":
        return sorted(str(path) for path in tree.rglob("*") if path.is_file())

    def assertPointsAtItsTree(self, registry: Path, tree: Path) -> None:
        self.assertIn(str(tree), registry.read_text(encoding="utf-8"), "the registry names the tree")
        self.assertTrue((tree / "session-start.sh").is_file(), "and that tree stands")


class AnInstallAtItsCommitMarkIsInstalled(_AtTheMark):
    def test_a_first_install(self) -> None:
        for how in ("guard", "signal"):
            with self.subTest(how=how):
                shutil.rmtree(self.home / ".codex", ignore_errors=True)
                line = self.at_the_mark(how, *CODEX)

                self.assertEqual(line, "interrupted; installed: codex")
                self.assertPointsAtItsTree(self.registry, self.tree)
                self.assertEqual(self.previous(), [])

    def test_a_reinstall_names_the_tree_it_replaced(self) -> None:
        for how in ("guard", "signal"):
            with self.subTest(how=how):
                self.assertEqual(self.main(*CODEX)[0], 0)
                line = self.at_the_mark(how, *CODEX)

                left = self.named(line, "interrupted; installed: codex (left behind: ")
                self.assertEqual(left, sorted(str(path) for path in [*self.previous(), *self.kept()]))
                self.assertEqual(len(self.previous()), 1, "the replaced tree is kept, not put back")
                self.assertPointsAtItsTree(self.registry, self.tree)
                for path in map(Path, left):
                    shutil.rmtree(path) if path.is_dir() else path.unlink()

    def test_the_backup_it_wrote_stands_and_the_one_it_set_aside_is_named(self) -> None:
        self.registry_with_backup()
        line = self.at_the_mark("signal", *CODEX)

        kept = self.kept()
        self.assertEqual(len(kept), 1, "the backup that was there is set aside, not put back")
        self.assertEqual(line, f"interrupted; installed: codex (left behind: {kept[0]})")
        self.assertEqual(self.backup.read_bytes(), FOREIGN, "the backup is the registry it replaced")
        self.assertPointsAtItsTree(self.registry, self.tree)


class AnUninstallAtItsCommitMarkNamesEveryHookFileLeft(_AtTheMark):
    def test_one_client(self) -> None:
        for how in ("guard", "signal"):
            with self.subTest(how=how):
                self.assertEqual(self.main(*CODEX)[0], 0)
                line = self.at_the_mark(how, "--uninstall", "--client", "codex")

                left = self.named(line, "interrupted; left part way: codex (left behind: ")
                files = self.hook_files(self.tree)
                self.assertTrue(files, "its files are not removed yet")
                self.assertEqual(left, sorted([*files, *map(str, self.kept())]))
                self.assertNotIn("velesdb-memory", self.registry.read_text(encoding="utf-8"))

    def test_every_client(self) -> None:
        claude = self.home / ".claude"
        for how in ("guard", "signal"):
            with self.subTest(how=how):
                self.assertEqual(self.main("--install", "--client", "all")[0], 0)
                line = self.at_the_mark(how, "--uninstall", "--client", "all")

                head, _, tail = line.partition("); ")
                self.assertEqual(tail, "not attempted: codex, windsurf, devin")
                left = self.named(head + ")", "interrupted; left part way: claude (left behind: ")
                files = self.hook_files(claude / "hooks" / "velesdb-memory")
                kept = sorted(str(path) for path in claude.glob(".settings.json.velesdb-backup.kept-*"))
                self.assertTrue(files)
                self.assertEqual(left, sorted(files + kept))
                self.assertNotIn("velesdb-memory", (claude / "settings.json").read_text(encoding="utf-8"))
                self.assertPointsAtItsTree(self.registry, self.tree)


class AStageAtItsCommitMarkIsStaged(_AtTheMark):
    def test_a_sigint_as_the_last_tree_is_moved_in(self) -> None:
        out = self.home / "staged"

        line = self.at_the_mark(
            "signal", "--stage", str(out),
            commits=lambda src, dst: dst.parent == out and not any(src.parent.iterdir()),
        )

        host_dirs = sys.modules["agent_hooks_registry"].HOST_DIRS
        staging = sorted(str(path) for path in out.glob(".staging-*"))
        self.assertEqual(
            line, f"interrupted; staged: {', '.join(host_dirs)}" + (f"; left behind: {staging[0]}" if staging else "")
        )
        for host_dir in host_dirs.values():
            self.assertTrue(any((out / host_dir).iterdir()), f"{host_dir} is staged, not undone")


#: Run the installer as `python3 sync-agent-hooks.py ARGV` would, napping
#: where AT says once the registry rename returned: inside the symlink
#: guard (a nap the SIGINT ends), or right after the rename (a short nap it
#: lands in, as a Ctrl-C that lands while the rename completes).
_NAPPING = textwrap.dedent(
    """
    import os, pathlib, runpy, sys, time, traceback
    committed = set()
    def nap(seconds):
        sys.stderr.write("NAP\\n")
        sys.stderr.flush()
        time.sleep(seconds)
    real_replace, real_is_symlink = os.replace, pathlib.Path.is_symlink
    def replace(src, dst, *args, **kwargs):
        real_replace(src, dst, *args, **kwargs)
        if os.path.basename(str(dst)) in ("settings.json", "hooks.json") and "staging-" in os.path.basename(str(src)):
            committed.add(pathlib.Path(dst))
            if os.environ["AT"] == "rename":
                nap(2)
    def is_symlink(path):
        if os.environ["AT"] == "guard" and path in committed:
            if any(frame.name == "write_settings" for frame in traceback.extract_stack()):
                committed.discard(path)
                nap(60)
        return real_is_symlink(path)
    os.replace, pathlib.Path.is_symlink = replace, is_symlink
    script = sys.argv[1]
    sys.argv = sys.argv[1:]
    runpy.run_path(script, run_name="__main__")
    """
)


class ARealSigintAtTheCommitMarkOnTheCommandLine(unittest.TestCase):
    def setUp(self) -> None:
        if shutil.which("jq") is None:
            self.skipTest("jq is not installed: every install is refused for it")
        if not hasattr(signal, "pthread_sigmask"):
            self.skipTest("Ctrl-C cannot be held off a rename here (Windows)")
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.home)
        self.registry = self.home / ".codex" / "hooks.json"
        self.tree = self.home / ".codex" / "hooks" / "velesdb-memory"

    def run_script(self, *argv: str) -> None:
        done = subprocess.run(
            [sys.executable, str(SCRIPT), *argv], env=_environment(self.home), capture_output=True, text=True,
            timeout=300,
        )
        self.assertEqual(done.returncode, 0, done.stderr)

    def napping(self, at: str, *argv: str) -> "tuple[int, str, str]":
        run = subprocess.Popen(
            [sys.executable, "-c", _NAPPING, str(SCRIPT), *argv],
            env=dict(_environment(self.home), AT=at), stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        self.addCleanup(run.wait)
        self.addCleanup(run.kill)
        self.assertEqual(run.stderr.readline(), "NAP\n")
        run.send_signal(signal.SIGINT)
        out, err = run.communicate(timeout=60)
        return run.returncode, out, err

    def test_an_install(self) -> None:
        for at in ("guard", "rename"):
            with self.subTest(at=at):
                shutil.rmtree(self.home / ".codex", ignore_errors=True)
                code, out, err = self.napping(at, *CODEX)

                self.assertEqual((code, out, err), (130, "", "interrupted; installed: codex\n"))
                registry = json.loads(self.registry.read_text(encoding="utf-8"))
                self.assertIn(str(self.tree), json.dumps(registry))
                self.assertTrue((self.tree / "session-start.sh").is_file(), "the tree the registry names stands")

    def test_an_uninstall(self) -> None:
        for at in ("guard", "rename"):
            with self.subTest(at=at):
                self.run_script(*CODEX)
                code, out, err = self.napping(at, "--uninstall", "--client", "codex")

                files = sorted(str(path) for path in self.tree.rglob("*") if path.is_file())
                kept = sorted(str(path) for path in self.registry.parent.glob(".hooks.json.velesdb-backup.kept-*"))
                self.assertEqual((code, out), (130, ""))
                self.assertTrue(files)
                prefix = "interrupted; left part way: codex (left behind: "
                self.assertTrue(err.startswith(prefix), err)
                self.assertEqual(sorted(err.removeprefix(prefix).removesuffix(")\n").split(", ")), sorted(files + kept))
                self.assertNotIn("velesdb-memory", self.registry.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
