"""A Ctrl-C past a write's commit point says the write is done.

The commit point owns the status a run reports. Before it, a Ctrl-C is put
back and says so; once the new tree and the registry stand, a Ctrl-C in
what follows — the removal of the tree they replaced (`.previous-<pid>`),
of the registry backup set aside (`.kept-`), of `--stage`'s emptied
staging directory, or the lines that report the run — says the client is
done and names every path it left. It never says "nothing changed" or
"rolled back" while the write stands, and it never rolls a written
registry's tree back. A second Ctrl-C while a write is put back stops the
put-back where it is and names what it left, the replaced tree kept
beside the target included, and what is missing. The cases are driven in
process at each step, and once on the command line with a real SIGINT.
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
from scripts.tests.test_sync_agent_hooks_rollback import FOREIGN, SCRIPT, _broken, _failing, _Run
from scripts.tests.test_sync_agent_hooks_wait import _needs_flock

CODEX = ("--install", "--client", "codex")


def _interrupt() -> KeyboardInterrupt:
    return KeyboardInterrupt()


def _removing(marker: str, error):
    """`shutil.rmtree` raising ERROR() on a path whose name holds MARKER."""
    real = shutil.rmtree

    def rmtree(path, *args, **kwargs):
        if marker in Path(path).name and os.path.lexists(path):
            raise error()
        return real(path, *args, **kwargs)

    return mock.patch("shutil.rmtree", rmtree)


def _saying(prefix: str, nth: int = 1):
    """`print` interrupted on the NTH line that starts with PREFIX."""
    import builtins

    real = builtins.print
    seen = []

    def printed(*args, **kwargs):
        if args and str(args[0]).startswith(prefix):
            seen.append(args[0])
            if len(seen) == nth:
                raise KeyboardInterrupt
        return real(*args, **kwargs)

    return mock.patch("builtins.print", printed)


class _Interrupted(_Run):
    def interrupted(self, *argv: str) -> str:
        """The line `main(ARGV)` ends with on the Ctrl-C it must raise, as `as_command` says it."""
        with self.assertRaises(KeyboardInterrupt) as raised:
            self.main(*argv)
        return getattr(raised.exception, "line", None) or "interrupted; nothing changed"

    def previous(self) -> "list[Path]":
        return sorted(self.tree.parent.glob(".velesdb-memory.previous-*"))

    def assertInstalled(self) -> None:
        self.assertTrue((self.tree / "session-start.sh").is_file(), "the new tree stands")
        self.assertIn("velesdb-memory", self.registry.read_text(encoding="utf-8"), "the registry stands")


class AnInstallPastItsCommitPointIsDone(_Interrupted):
    def test_while_the_tree_it_replaced_is_removed(self) -> None:
        self.assertEqual(self.main(*CODEX)[0], 0)
        with _removing(".previous-", _interrupt):
            line = self.interrupted(*CODEX)

        previous = self.previous()
        self.assertEqual(len(previous), 1)
        self.assertEqual(line, f"interrupted; installed: codex (left behind: {previous[0]})")
        self.assertInstalled()

    def test_while_the_registry_backup_it_set_aside_is_removed(self) -> None:
        self.registry_with_backup()
        with _failing(unlink=lambda path: KeyboardInterrupt() if ".kept-" in path.name else None):
            line = self.interrupted(*CODEX)

        kept = self.kept()
        self.assertEqual(len(kept), 1)
        self.assertEqual(line, f"interrupted; installed: codex (left behind: {kept[0]})")
        self.assertInstalled()
        self.assertEqual(self.backup.read_bytes(), FOREIGN, "the backup is the registry it replaced")

    def test_while_it_reports_naming_what_it_left(self) -> None:
        self.assertEqual(self.main(*CODEX)[0], 0)
        with _removing(".previous-", lambda: _broken("previous")), _saying("  installed"):
            line = self.interrupted(*CODEX)

        previous = self.previous()
        self.assertEqual(line, f"interrupted; installed: codex (left behind: {previous[0]})")
        self.assertInstalled()

    def test_on_a_later_client_the_earlier_ones_are_named_installed(self) -> None:
        with _saying("  reconciled", nth=2):
            line = self.interrupted("--install", "--client", "all")

        self.assertEqual(line, "interrupted; installed: claude, codex; not attempted: windsurf, devin")

    def test_a_dry_run_interrupted_on_a_later_client_installed_none(self) -> None:
        with _saying("codex:"):
            line = self.interrupted("--install", "--client", "all", "--dry-run")

        self.assertEqual(line, "interrupted; nothing changed")

    def test_a_failure_s_report_interrupted_still_says_what_it_left(self) -> None:
        def replace(src: Path, dst: Path):
            return _broken("registry") if dst == self.registry else None

        with _failing(replace=replace), _removing(".staging-", lambda: _broken("staging")), _saying("--install"):
            line = self.interrupted(*CODEX)

        self.assertRegex(line, r"^interrupted; left part way: codex \(left behind: .*\.staging-\d+")


class AnUninstallPastItsRegistryWriteIsLeftPartWay(_Interrupted):
    def setUp(self) -> None:
        super().setUp()
        self.registry_with_backup()
        self.assertEqual(self.main(*CODEX)[0], 0)

    def test_while_the_registry_backup_it_set_aside_is_removed(self) -> None:
        with _failing(unlink=lambda path: KeyboardInterrupt() if ".kept-" in path.name else None):
            line = self.interrupted("--uninstall", "--client", "codex")

        kept = self.kept()
        named = line.removeprefix("interrupted; left part way: codex (left behind: ").removesuffix(")").split(", ")
        files = sorted(str(path) for path in self.tree.rglob("*") if path.is_file())
        self.assertEqual((named[0], sorted(named[1:])), (str(kept[0]), files), "the backup, then every hook file left")
        self.assertNotIn("velesdb-memory", self.registry.read_text(encoding="utf-8"))
        self.assertTrue((self.tree / "session-start.sh").is_file(), "its files are not removed yet")

    def test_while_it_reports_once_everything_is_removed(self) -> None:
        with _saying("  removed"):
            line = self.interrupted("--uninstall", "--client", "codex")

        self.assertEqual(line, "interrupted; uninstalled: codex")
        self.assertFalse((self.tree / "session-start.sh").exists())


class ACtrlCWhileTheLockIsReleasedSaysWhatWasDone(_Interrupted):
    def released(self, *argv: str, directory: "Path | None" = None, **failing) -> str:
        """The line ARGV ends with on a Ctrl-C as its lock on DIRECTORY (HOME) is released."""
        _needs_flock(self)
        locked, real = os.stat(directory or self.home).st_ino, os.close

        def close(descriptor: int) -> None:
            releasing = os.fstat(descriptor).st_ino == locked
            real(descriptor)
            if releasing:
                raise KeyboardInterrupt

        with _failing(**failing), mock.patch("os.close", close):
            return self.interrupted(*argv)

    def test_by_an_install_and_an_uninstall(self) -> None:
        self.assertEqual(self.released(*CODEX), "interrupted; installed: codex")
        self.assertInstalled()
        self.assertEqual(self.released("--install", "--client", "all"),
                         "interrupted; installed: claude, codex, windsurf, devin")
        self.assertEqual(self.released("--uninstall", "--client", "codex"), "interrupted; uninstalled: codex")

    def test_by_a_stage(self) -> None:
        out = self.home / "staged"
        out.mkdir()
        self.assertEqual(self.released("--stage", str(out), "--client", "codex", directory=out),
                         "interrupted; staged: codex")

    def test_by_a_run_that_writes_nothing(self) -> None:
        for argv in (("--check", "--client", "codex"), (*CODEX, "--dry-run"), ("--uninstall", "--client", "all", "--dry-run")):
            with self.subTest(argv=argv):
                self.assertEqual(self.released(*argv), "interrupted; nothing changed")

    def test_by_a_run_that_refused(self) -> None:
        self.registry.parent.mkdir()
        self.registry.write_text("not json", encoding="utf-8")
        self.assertEqual(self.released(*CODEX), "interrupted; nothing changed")

    def test_by_a_run_that_failed_or_was_interrupted_and_left_something(self) -> None:
        self.assertEqual(self.main(*CODEX)[0], 0)
        for error in (_broken, lambda _step: KeyboardInterrupt()):

            def replace(src: Path, dst: Path, error=error):
                if dst == self.registry:
                    return error("registry")
                return _broken("restore") if ".previous-" in src.name else None

            with self.subTest(error=error("registry")):
                line = self.released(*CODEX, replace=replace)
                previous = self.previous()[0]
                self.assertIn("interrupted; left part way: codex (left behind: ", line)
                self.assertIn(str(previous), line)
                shutil.rmtree(self.tree, ignore_errors=True)
                os.replace(previous, self.tree)


class AStagePastItsCommitPointIsDone(_Interrupted):
    def test_while_the_emptied_staging_directory_is_removed(self) -> None:
        out = self.home / "staged"
        with _removing(".staging-", _interrupt):
            line = self.interrupted("--stage", str(out), "--client", "codex")

        staging = sorted(out.glob(".staging-*"))
        self.assertEqual(len(staging), 1)
        self.assertEqual(line, f"interrupted; staged: codex; left behind: {staging[0]}")
        self.assertTrue((out / "codex" / "session-start.sh").is_file())

    def test_while_it_reports(self) -> None:
        out = self.home / "staged"
        with _saying("  staged"):
            line = self.interrupted("--stage", str(out), "--client", "codex")

        self.assertEqual(line, "interrupted; staged: codex")
        self.assertEqual(sorted(os.listdir(out)), ["codex"])

    def test_a_dry_run_interrupted_while_it_reports_changed_nothing(self) -> None:
        out = self.home / "staged"
        with _saying("  would stage"), self.assertRaises(KeyboardInterrupt) as raised:
            self.main("--stage", str(out), "--client", "codex", "--dry-run")

        self.assertIsNone(getattr(raised.exception, "line", None))
        self.assertEqual(getattr(raised.exception, "standing", "unchanged"), "unchanged")
        self.assertFalse(out.exists())


class ASecondCtrlCWhileAWriteIsPutBackNamesWhatItLeft(_Interrupted):
    def setUp(self) -> None:
        super().setUp()
        self.assertEqual(self.main(*CODEX)[0], 0)

    def put_back_interrupted(self, again) -> str:
        """Interrupt the registry rename, then the put-back where AGAIN(src, dst) says."""

        def replace(src: Path, dst: Path):
            if dst == self.registry and "staging-" in src.name:
                return KeyboardInterrupt()
            return again(src, dst)

        with _failing(replace=replace):
            return self.interrupted(*CODEX)

    def test_while_the_replaced_tree_is_renamed_back(self) -> None:
        line = self.put_back_interrupted(
            lambda src, dst: KeyboardInterrupt() if ".previous-" in src.name else None
        )

        previous = self.previous()
        self.assertEqual(len(previous), 1)
        staging = sorted(self.tree.parent.glob(".velesdb-memory.staging-*"))
        self.assertEqual(len(staging), 1, "the new tree, renamed back to its staging name first")
        self.assertEqual(
            line, f"interrupted; left part way: codex (left behind: {staging[0]}, {previous[0]}; missing: {self.tree})"
        )
        self.assertTrue((previous[0] / "session-start.sh").is_file(), "the replaced tree is kept, whole")
        self.assertFalse(self.tree.exists())

    def test_while_the_new_tree_is_removed(self) -> None:
        def again(src: Path, dst: Path):
            return None

        with _removing("velesdb-memory", _interrupt):
            line = self.put_back_interrupted(again)

        staging = sorted(self.tree.parent.glob(".velesdb-memory.staging-*"))
        self.assertEqual(self.previous(), [], "the tree it replaced is back first")
        self.assertEqual(line, f"interrupted; left part way: codex (left behind: {staging[0]})")
        self.assertTrue((self.tree / "session-start.sh").is_file())

    def test_a_stage_whose_undo_is_interrupted_names_what_it_left(self) -> None:
        out = self.home / "staged"
        with _failing(replace=lambda src, dst: KeyboardInterrupt() if dst.name == "codex" else None), \
                _removing(".staging-", _interrupt):
            line = self.interrupted("--stage", str(out), "--client", "codex")

        staging = sorted(out.glob(".staging-*"))
        self.assertEqual(
            line,
            f"interrupted; --stage {out} could not be put back as it was: look under it before staging again"
            f" (left behind: {out}, {staging[0]})",
        )


#: Run the installer as `python3 sync-agent-hooks.py ARGV` would, with a
#: nap at one step: the driver sends a real SIGINT while it sleeps.
_NAPPING = textwrap.dedent(
    """
    import builtins, os, runpy, shutil, sys, time
    def nap():
        sys.stderr.write("NAP\\n")
        sys.stderr.flush()
        time.sleep(60)
    if os.environ["AT"] == "previous":
        real = shutil.rmtree
        def rmtree(path, *args, **kwargs):
            if ".previous-" in os.path.basename(str(path)) and os.path.lexists(path):
                nap()
            return real(path, *args, **kwargs)
        shutil.rmtree = rmtree
    if os.environ["AT"] == "import":
        real_import = builtins.__import__
        def importing(name, *args, **kwargs):
            if name == "agent_hooks_registry" and name not in sys.modules:
                nap()
            return real_import(name, *args, **kwargs)
        builtins.__import__ = importing
    script = sys.argv[1]
    sys.argv = sys.argv[1:]
    runpy.run_path(script, run_name="__main__")
    """
)


class ARealSigintOnTheCommandLine(unittest.TestCase):
    def setUp(self) -> None:
        if shutil.which("jq") is None:
            self.skipTest("jq is not installed: every install is refused for it")
        self.home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.home)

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

    def test_past_the_commit_point_the_install_is_done_and_its_leftover_named(self) -> None:
        installed = subprocess.run(
            [sys.executable, str(SCRIPT), *CODEX], env=_environment(self.home),
            capture_output=True, text=True, timeout=300,
        )
        self.assertEqual(installed.returncode, 0, installed.stderr)

        code, out, err = self.napping("previous", *CODEX)

        tree = self.home / ".codex" / "hooks" / "velesdb-memory"
        previous = sorted(tree.parent.glob(".velesdb-memory.previous-*"))
        self.assertEqual(len(previous), 1)
        self.assertEqual((code, out, err), (130, "", f"interrupted; installed: codex (left behind: {previous[0]})\n"))
        registry = json.loads((self.home / ".codex" / "hooks.json").read_text(encoding="utf-8"))
        self.assertIn("velesdb-memory", json.dumps(registry))

    def test_while_the_script_loads_it_exits_130_without_a_traceback(self) -> None:
        code, out, err = self.napping("import", *CODEX)

        self.assertEqual((code, out, err), (130, "", "interrupted; nothing changed\n"))
        self.assertEqual(os.listdir(self.home), [])


if __name__ == "__main__":
    unittest.main()
