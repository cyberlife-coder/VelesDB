"""A run's lock, its undo steps and what it says it left.

* The lock is taken once per directory, whatever its spelling: a HOME
  that is a symbolic link and a `CODEX_HOME` spelled with the resolved
  path name one directory, and locking it twice in one process waited on
  itself for ever.
* A lock that cannot be taken (the directory cannot be opened, `flock`
  answers `EBADF`, `ENOLCK`, `EOPNOTSUPP`) never ends the run in a
  traceback: the run goes on unlocked and says so once. A platform with no
  `flock` runs unlocked without a word (test_sync_agent_hooks_wait.py).
  A lock another run holds is waited for, and the run says it waits.
* Every undo step is checked: a staging tree, a staged registry, a backup
  placeholder or a `--stage` staging directory that cannot be removed is
  named with its error, under the write's own error, and the client is
  never said to be "rolled back" while something is left.
* A single-client run that changed something before it failed says where
  it stands, as `--client all` does; the wizard shows what the installer
  said, not a bare "ok"; and an uninstall names every installed file this
  source does not ship, the set `--check` reports, removing one only when
  a handler of ours runs it.
"""

from __future__ import annotations

import contextlib
import errno
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_prechecks import ROOT_VARIABLES
from scripts.tests.test_sync_agent_hooks_rollback import OLD_BACKUP, SCRIPT, _broken, _failing, _full, _Run
from scripts.tests.wizard_test_support import SCRATCH

# drives the install wizard's hooks step: the wizard tests' shared scratch HOME
setUpModule, tearDownModule = SCRATCH.enter, SCRATCH.leave

WAITING = "waiting for another run of sync-agent-hooks\n"


def _staging_module():
    return sys.modules["agent_hooks_staging"]


def _rmtree_failing(fails):
    """`shutil.rmtree` failing with EIO on a tree FAILS(path) holds for,
    and doing nothing there when told to ignore errors (as a tree it cannot
    remove does); running as before elsewhere."""
    real = shutil.rmtree

    def rmtree(path, *args, **kwargs):
        if fails(Path(path)):
            if kwargs.get("ignore_errors") or (len(args) >= 1 and args[0]):
                return None
            raise OSError(errno.EIO, "Input/output error", str(path))
        return real(path, *args, **kwargs)

    return mock.patch.object(shutil, "rmtree", rmtree)


class ALockIsTakenOncePerDirectory(_Run):
    def symlinked_home(self) -> "tuple[Path, Path]":
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        (root / "real").mkdir()
        (root / "link").symlink_to(root / "real")
        return root / "link", root / "real"

    def test_a_symlinked_home_with_codex_home_spelled_resolved_installs(self) -> None:
        if _staging_module().fcntl is None:
            self.skipTest("no flock on this platform: runs are not locked")
        link, real = self.symlinked_home()
        environment = {name: value for name, value in os.environ.items() if name not in ROOT_VARIABLES}
        environment.update(HOME=str(link), CODEX_HOME=str(real / ".codex"))
        run = subprocess.Popen(
            [sys.executable, str(SCRIPT), "--install", "--client", "codex"],
            env=environment, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        )
        try:
            out, err = run.communicate(timeout=60)
        except subprocess.TimeoutExpired:
            run.kill()
            run.communicate()
            self.fail("the install waited on a lock it held itself")
        self.assertEqual(run.returncode, 0, out + err)
        self.assertTrue((real / ".codex" / "hooks" / "velesdb-memory" / "session-start.sh").is_file())

    def test_one_directory_under_two_spellings_is_locked_once(self) -> None:
        staging = _staging_module()
        if staging.fcntl is None:
            self.skipTest("no flock on this platform: runs are not locked")
        link, real = self.symlinked_home()
        locked = []
        real_flock = staging.fcntl.flock

        def flock(descriptor, operation):
            locked.append(os.fstat(descriptor).st_ino)
            return real_flock(descriptor, operation)

        def hold() -> None:
            with staging.held([link, real, real / "."], exclusive=True):
                pass

        with mock.patch.object(staging.fcntl, "flock", flock):
            holder = threading.Thread(target=hold, daemon=True)
            holder.start()
            holder.join(timeout=20)
        self.assertFalse(holder.is_alive(), "the run waited on a lock it held itself")
        self.assertEqual(locked, [real.stat().st_ino])


class ALockThatCannotBeTakenRunsUnlocked(_Run):
    def test_flock_refused_runs_unlocked_and_says_so_once(self) -> None:
        staging = _staging_module()
        if staging.fcntl is None:
            self.skipTest("no flock on this platform: runs are not locked")
        for code_ in (errno.EBADF, errno.ENOLCK, errno.EOPNOTSUPP):
            def flock(descriptor, operation, code_=code_):
                raise OSError(code_, os.strerror(code_))

            for mode in ("--install", "--check"):
                with self.subTest(error=errno.errorcode[code_], mode=mode):
                    with mock.patch.object(staging.fcntl, "flock", flock):
                        code, out, err = self.main(mode, "--client", "codex")
                    self.assertEqual(code, 0, out + err)
                    self.assertEqual(err, f"not locked: {os.strerror(code_)} ({self.home})\n")
                    self.assertTrue((self.tree / "session-start.sh").is_file())
                    self.assertIn(b"velesdb-memory", self.registry.read_bytes())

    def test_a_directory_that_cannot_be_opened_runs_unlocked_and_says_so(self) -> None:
        staging = _staging_module()
        if staging.fcntl is None:
            self.skipTest("no flock on this platform: runs are not locked")
        real_open = os.open

        def opened(path, flags, *args, **kwargs):
            if Path(path) == self.home and flags & getattr(os, "O_DIRECTORY", 0):
                raise PermissionError(errno.EACCES, "Permission denied", str(path))
            return real_open(path, flags, *args, **kwargs)

        with mock.patch.object(staging.os, "open", opened):
            code, out, err = self.main("--install", "--client", "codex")
        self.assertEqual(code, 0, out + err)
        self.assertEqual(err, f"not locked: Permission denied ({self.home})\n")

    def test_a_run_that_waits_for_another_says_so(self) -> None:
        staging = _staging_module()
        if staging.fcntl is None:
            self.skipTest("no flock on this platform: runs are not locked")
        environment = dict(os.environ, HOME=str(self.home))
        with staging.held([self.home], exclusive=False):
            install = subprocess.Popen(
                [sys.executable, str(SCRIPT), "--install", "--client", "codex"],
                env=environment, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            )
            time.sleep(1.5)
            self.assertIsNone(install.poll(), "the install waits while a check holds the lock")
        out, err = install.communicate(timeout=120)
        self.assertEqual(install.returncode, 0, out + err)
        self.assertEqual(err, WAITING)

    def test_a_free_lock_is_taken_without_a_word(self) -> None:
        if _staging_module().fcntl is None:
            self.skipTest("no flock on this platform: runs are not locked")
        code, out, err = self.main("--install", "--client", "codex")
        self.assertEqual((code, err), (0, ""), out)


class EveryUndoStepIsChecked(_Run):
    def test_a_staging_tree_that_cannot_be_removed_is_named_never_rolled_back(self) -> None:
        for clients in ("codex", "all"):
            with self.subTest(clients=clients):
                shutil.rmtree(self.home / ".codex", ignore_errors=True)
                self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
                real_copytree = shutil.copytree

                def copytree(source, destination, *args, **kwargs):
                    real_copytree(source, destination, *args, **kwargs)
                    if ".velesdb-memory.staging-" in str(destination) and "/.codex/" in str(destination):
                        raise OSError(errno.ENOSPC, "No space left on device", str(Path(destination) / "x"))
                    return destination

                with mock.patch.object(shutil, "copytree", copytree), \
                        _rmtree_failing(lambda path: ".velesdb-memory.staging-" in path.name):
                    code, out, err = self.main("--install", "--client", clients)

                self.assertEqual(code, 1, out + err)
                staging = sorted(self.tree.parent.glob(".velesdb-memory.staging-*"))
                self.assertEqual(len(staging), 1, "the staging tree is still there")
                standing = f"  left part way: codex (left behind: {staging[0]})\n"
                self.assertEqual(
                    err,
                    f"--install --client codex: No space left on device ({self.tree})\n"
                    f"  undoing it failed too: Input/output error ({staging[0]})\n"
                    + ("  installed: claude\n" + standing + "  not attempted: windsurf, devin\n"
                       if clients == "all" else standing),
                )
                self.assertNotIn("rolled back", err)
                self.assertTrue((self.tree / "session-start.sh").is_file(), "the installed tree is put back")
                shutil.rmtree(staging[0])

    def test_a_backup_that_cannot_be_set_aside_names_the_placeholder_it_left(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        self.backup.write_bytes(OLD_BACKUP)

        def replace(src: Path, dst: Path) -> "OSError | None":
            return _broken("set aside") if ".kept-" in dst.name else None

        def unlink(path: Path) -> "OSError | None":
            return _broken("unlink placeholder") if ".kept-" in path.name else None

        with _failing(replace=replace, unlink=unlink):
            code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        kept = self.kept()
        self.assertEqual(len(kept), 1, "the placeholder is still there")
        self.assertEqual(
            err,
            f"--install --client codex: Input/output error [set aside] ({self.registry})\n"
            f"  undoing it failed too: Input/output error [unlink placeholder] ({kept[0]})\n"
            f"  left part way: codex (left behind: {kept[0]})\n",
        )
        self.assertEqual(self.backup.read_bytes(), OLD_BACKUP, "the backup that was there stays")

    def test_a_staged_registry_that_cannot_be_written_or_removed_is_named(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        registry_module = sys.modules["agent_hooks_registry"]
        real_chmod = os.chmod

        def chmod(path, mode, *args, **kwargs):
            if Path(path).name.startswith(".hooks.json.staging-"):
                raise _full("chmod")
            return real_chmod(path, mode, *args, **kwargs)

        def unlink(path: Path) -> "OSError | None":
            return _broken("unlink") if path.name.startswith(".hooks.json.staging-") else None

        with mock.patch.object(registry_module.os, "chmod", chmod), _failing(unlink=unlink):
            code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        staged = sorted(self.registry.parent.glob(".hooks.json.staging-*"))
        self.assertEqual(len(staged), 1)
        self.assertEqual(
            err,
            f"--install --client codex: No space left on device [chmod] ({self.registry})\n"
            f"  undoing it failed too: Input/output error [unlink] ({staged[0]})\n"
            f"  left part way: codex (left behind: {staged[0]})\n",
        )


class AStagingDirectoryThatCannotBeRemovedIsNamed(unittest.TestCase):
    def setUp(self) -> None:
        from scripts.tests.test_sync_agent_hooks import load_installer

        self.installer = load_installer()
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.target = self.tmp / "staged"

    def stage(self) -> "tuple[int, str, str]":
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = self.installer.run_stage(str(self.target), ("codex",), False)
        return code, out.getvalue(), err.getvalue()

    def test_a_staged_run_names_the_staging_directory_it_could_not_remove(self) -> None:
        with _rmtree_failing(lambda path: path.name.startswith(".staging-")):
            code, out, err = self.stage()

        self.assertEqual(code, 0, out + err)
        staging = sorted(self.target.glob(".staging-*"))
        self.assertEqual(len(staging), 1)
        self.assertEqual(
            out, f"  staged codex\n  left behind, could not be removed: Input/output error ({staging[0]})\n"
        )

    def test_a_failed_stage_names_the_staging_directory_it_could_not_remove(self) -> None:
        def fails(client: str, staging: Path) -> None:
            raise OSError(errno.ENOSPC, "No space left on device", str(staging))

        with mock.patch.object(self.installer, "stage_source", fails), \
                _rmtree_failing(lambda path: path.name.startswith(".staging-")):
            code, out, err = self.stage()

        self.assertEqual(code, 1, out + err)
        staging = sorted(self.target.glob(".staging-*"))
        self.assertEqual(len(staging), 1)
        self.assertNotIn("nothing was staged", err)
        self.assertIn(f"  undoing it failed too: Input/output error ({staging[0]})\n", err)
        self.assertIn(f"  left behind: {self.target}, {staging[0]}\n", err, "DIR was made for the run: both are named")

    def test_a_move_whose_undo_fails_names_the_tree_it_left(self) -> None:
        real_replace = os.replace
        moved = []

        def replace(source, destination, *args, **kwargs):
            moved.append(destination)
            if len(moved) == 2:
                raise OSError(errno.EXDEV, "Invalid cross-device link", str(destination))
            if Path(source) == self.target / "claude-code":
                raise OSError(errno.EIO, "Input/output error", str(destination))
            return real_replace(source, destination, *args, **kwargs)

        out, err = io.StringIO(), io.StringIO()
        with mock.patch.object(self.installer.os, "replace", replace), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = self.installer.run_stage(str(self.target), ("claude", "codex"), False)

        self.assertEqual(code, 1, out.getvalue() + err.getvalue())
        self.assertRegex(err.getvalue(), rf"  undoing it failed too: Input/output error \({self.target}/\.staging-[^/]+/claude-code\)\n")
        self.assertIn(f"{self.target / 'claude-code'}\n", err.getvalue().splitlines(keepends=True)[-1])
        self.assertEqual(sorted(os.listdir(self.target)), ["claude-code"], "the staging directory went, the tree stays")


class TheUndoHelperChecksWhatItRemoved(unittest.TestCase):
    def test_a_tree_still_there_once_removed_is_named(self) -> None:
        registry = sys.modules.get("agent_hooks_registry")
        if registry is None:
            from scripts.tests.test_sync_agent_hooks import load_installer

            load_installer()
            registry = sys.modules["agent_hooks_registry"]
        tree = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, tree)
        with mock.patch.object(shutil, "rmtree", lambda *args, **kwargs: None):
            stuck = registry.removed([tree])
        self.assertEqual([path for path, _error in stuck], [tree])
        self.assertEqual(str(stuck[0][1].strerror), "still there once removed")


class ASingleClientSaysWhereItStands(_Run):
    def test_an_uninstall_that_cannot_remove_a_file_is_left_part_way(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        stop = self.tree / "stop.sh"

        def unlink(path: Path) -> "OSError | None":
            return PermissionError(errno.EACCES, "Permission denied", str(path)) if path == stop else None

        with _failing(unlink=unlink):
            code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(
            err,
            f"--uninstall --client codex: Permission denied ({self.tree})\n"
            f"  left part way: codex (left behind: {stop})\n",
        )
        entries = len(self.installer.module.hooks_for("codex"))
        files = len(self.installer.module.source_files("codex")) - 1
        self.assertEqual(
            out,
            f"  removed {files} shipped hook file(s) from {self.tree}\n"
            f"  removed {entries} entr(y/ies) from {self.registry}\n",
        )
        self.assertNotIn(b"velesdb-memory", self.registry.read_bytes(), "the registry entries are gone")
        self.assertEqual([path.name for path in self.tree.rglob("*") if path.is_file()], ["stop.sh"])

    def test_an_uninstall_that_removed_every_file_then_failed_is_left_part_way(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        real = self.installer.module.uninstall_scripts

        def uninstall_scripts(client: str, names: "list[str]"):
            real(client, names)
            raise OSError(errno.EIO, "Input/output error", str(self.tree))

        self.installer.patch(self, "uninstall_scripts", uninstall_scripts)
        code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(err, f"--uninstall --client codex: Input/output error ({self.tree})\n  left part way: codex\n")

    def test_an_uninstall_that_changed_nothing_names_no_standing(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        self.registry.write_text('{"theme": "x"}\n', encoding="utf-8")

        def unlink(path: Path) -> "OSError | None":
            return PermissionError(errno.EACCES, "Permission denied", str(path)) if self.tree in path.parents else None

        with _failing(unlink=unlink):
            code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual((code, out), (1, ""), err)
        self.assertEqual(err, f"--uninstall --client codex: Permission denied ({self.tree})\n")

    def test_a_single_client_install_that_was_rolled_back_names_no_standing(self) -> None:
        def replace(src: Path, dst: Path) -> "OSError | None":
            return self.new_registry_fails(src, dst)

        with _failing(replace=replace):
            code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(err, f"--install --client codex: No space left on device [new-registry] ({self.registry})\n")


class TheWizardShowsWhatTheInstallerSaid(_Run):
    def test_a_leftover_is_forwarded_under_the_client(self) -> None:
        from scripts.tests.wizard_test_support import wizard_skills_hooks as wizard

        if shutil.which("bash") is None:
            self.skipTest("bash is not installed")
        claude = self.home / ".claude"
        claude.mkdir()
        (claude / "settings.json").write_text("{}\n", encoding="utf-8")
        (claude / "settings.json.velesdb-backup").write_bytes(OLD_BACKUP)
        plan = {"platform": {"os": "linux"}, "harnesses": [{"name": "claude-code", "installed": True}]}

        def unlink(path: Path) -> "OSError | None":
            return _broken("unlink") if ".kept-" in path.name else None

        with _failing(unlink=unlink):
            statuses = wizard.install_hooks(plan)

        kept = sorted(claude.glob(".settings.json.velesdb-backup.kept-*"))
        self.assertEqual(len(kept), 1)
        self.assertEqual(len(statuses), 1)
        lines = statuses[0].splitlines()
        self.assertEqual(lines[0], "hooks claude: ok")
        self.assertIn(f"    left behind, could not be removed: Input/output error [unlink] ({kept[0]})", lines)
        self.assertIn("    installed session-start.sh", lines)


class AnUninstallNamesEveryUnexpectedFile(_Run):
    def unexpected(self, name: str, registered: bool) -> Path:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        extra = self.tree / name
        extra.write_text("#!/bin/sh\n", encoding="utf-8")
        if registered:
            document = json.loads(self.registry.read_text(encoding="utf-8"))
            command = sys.modules["agent_hooks_registry"].command_for(name, "codex")
            document["hooks"]["Notification"] = [{"hooks": [{"type": "command", "command": command}]}]
            self.registry.write_text(json.dumps(document), encoding="utf-8")
        return extra

    def checked_unexpected(self) -> "list[str]":
        code, out, err = self.main("--check", "--client", "codex")
        return [line.split(":")[0].strip() for line in out.splitlines() if "unexpected (installed" in line]

    def test_one_not_registered_as_ours_is_named_and_left(self) -> None:
        extra = self.unexpected("update-daemon.sh", registered=False)
        self.assertEqual(self.checked_unexpected(), ["update-daemon.sh"])
        why = "not shipped by this repository, not registered as ours"
        code, out, err = self.main("--uninstall", "--client", "codex", "--dry-run")
        self.assertEqual(code, 0, out + err)
        self.assertIn(f"  would leave update-daemon.sh in {self.tree}: {why}\n", out)
        code, out, err = self.main("--uninstall", "--client", "codex")
        self.assertEqual(code, 0, out + err)
        self.assertIn(f"  left update-daemon.sh in {self.tree}: {why}\n", out)
        self.assertTrue(extra.is_file())

    def test_one_registered_as_ours_is_named_and_removed(self) -> None:
        extra = self.unexpected("old-hook.sh", registered=True)
        self.assertEqual(self.checked_unexpected(), ["old-hook.sh"])
        why = "not shipped by this repository, registered as ours"
        code, out, err = self.main("--uninstall", "--client", "codex", "--dry-run")
        self.assertEqual(code, 0, out + err)
        self.assertIn(f"  would remove old-hook.sh from {self.tree}: {why}\n", out)
        self.assertTrue(extra.is_file())
        code, out, err = self.main("--uninstall", "--client", "codex")
        self.assertEqual(code, 0, out + err)
        self.assertIn(f"  removed old-hook.sh from {self.tree}: {why}\n", out)
        self.assertFalse(extra.exists())
        self.assertFalse(self.tree.exists(), "nothing of ours is left")


if __name__ == "__main__":
    unittest.main()
