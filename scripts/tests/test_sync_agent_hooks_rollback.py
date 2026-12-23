"""What the agent-hook installer says when undoing a failed write fails too,
and what it leaves when a write succeeds.

* A rollback that itself fails is reported as such: the write's own error,
  the error that stopped the put-back, and every path left behind — the
  backup set aside (`.kept-`), a fresh `.velesdb-backup`, the replaced
  tree (`.previous-<pid>`, the local layer in it) — under "left part way",
  for one client as for several. Before, the put-back's error replaced the
  write's, and the run said "rolled back" with those files on disk.
* Cleanup after the commit point is best effort: a backup set aside that
  cannot be removed once the new registry is in place no longer rolls the
  install back (it removed the hook tree and left the registry pointing
  at it); the run succeeds and names the file left.
* `--uninstall` checks every client before writing, like `--install` and
  `--check`: a malformed registry is a refusal naming each client's,
  never a `SystemExit` naming the first.
* The reason of a `copytree` error is read off its entry, whatever the
  platform wrote (`[WinError 5] ...`), never the staging path.
* `--uninstall` without the repository's hook tree cannot name what it
  installed: it refuses and removes nothing (it removed `lib/common.sh`
  alone and answered 0).
* A read that fails is "unchanged", not "rolled back"; `--check --client
  all` names the clients it did not check; a lone surrogate in a registry
  is refused by name; and two runs never interleave (an advisory lock).
"""

from __future__ import annotations

import errno
import os
import shutil
import subprocess
import sys
import time
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks import load_installer
from scripts.tests.test_sync_agent_hooks_client_all import _snapshot
from scripts.tests.test_sync_agent_hooks_prechecks import Installer

SCRIPT = Path(__file__).resolve().parents[1] / "sync-agent-hooks.py"
OLD_BACKUP = b'{"an": "older backup"}\n'
FOREIGN = b'{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"theirs"}]}]},"theme":"x"}'


def _failing(replace=None, unlink=None):
    """`os.replace` and `os.unlink` failing where REPLACE(src, dst) or
    UNLINK(path) answers an `OSError`; running as before elsewhere."""
    real_replace, real_unlink = os.replace, os.unlink

    def replaced(src, dst, *args, **kwargs):
        error = replace(Path(src), Path(dst)) if replace else None
        if error is not None:
            raise error
        return real_replace(src, dst, *args, **kwargs)

    def unlinked(path, *args, **kwargs):
        error = unlink(Path(path)) if unlink else None
        if error is not None:
            raise error
        return real_unlink(path, *args, **kwargs)

    return mock.patch.multiple(os, replace=replaced, unlink=unlinked)


def _full(what: str) -> OSError:
    return OSError(errno.ENOSPC, f"No space left on device [{what}]")


def _broken(what: str) -> OSError:
    return OSError(errno.EIO, f"Input/output error [{what}]")


class _Run(unittest.TestCase):
    def setUp(self) -> None:
        if shutil.which("jq") is None:
            self.skipTest("jq is not installed: every install is refused for it")
        self.installer = Installer(self)
        self.home = self.installer.home
        self.registry = self.home / ".codex" / "hooks.json"
        self.backup = self.registry.with_name("hooks.json.velesdb-backup")
        self.tree = self.home / ".codex" / "hooks" / "velesdb-memory"

    def main(self, *argv: str) -> "tuple[int, str, str]":
        return self.installer.main(*argv)

    def kept(self) -> "list[Path]":
        return sorted(self.registry.parent.glob(".hooks.json.velesdb-backup.kept-*"))

    def registry_with_backup(self) -> None:
        self.registry.parent.mkdir()
        self.registry.write_bytes(FOREIGN)
        self.backup.write_bytes(OLD_BACKUP)

    def new_registry_fails(self, src: Path, dst: Path) -> "OSError | None":
        return _full("new-registry") if dst == self.registry and "staging-" in src.name else None

    def restore_fails(self, src: Path, dst: Path) -> "OSError | None":
        if dst == self.registry and "staging-" in src.name:
            return _full("new-registry")
        return _broken("restore") if dst == self.backup and ".kept-" in src.name else None


class ARollbackThatFailsIsReportedAsIncomplete(_Run):
    def test_a_backup_that_cannot_be_put_back_names_both_errors_and_every_file_left(self) -> None:
        for clients in ("codex", "all"):
            with self.subTest(clients=clients):
                shutil.rmtree(self.home / ".codex", ignore_errors=True)
                self.registry_with_backup()
                with _failing(replace=self.restore_fails):
                    code, out, err = self.main("--install", "--client", clients)

                self.assertEqual(code, 1, out + err)
                kept = self.kept()
                self.assertEqual(len(kept), 1, "the backup that was there is set aside, and still there")
                self.assertEqual(kept[0].read_bytes(), OLD_BACKUP)
                self.assertFalse(os.path.lexists(self.backup), "the fresh backup was put back to its staging name and removed")
                standing = f"  left part way: codex (left behind: {kept[0]})\n"
                self.assertEqual(
                    err,
                    f"--install --client codex: No space left on device [new-registry] ({self.registry})\n"
                    f"  undoing it failed too: Input/output error [restore] ({self.backup})\n"
                    + ("  installed: claude\n" + standing + "  not attempted: windsurf, devin\n"
                       if clients == "all" else standing),
                )
                self.assertNotIn("rolled back", err)

    def test_a_fresh_backup_that_cannot_be_put_back_is_named(self) -> None:
        self.registry.parent.mkdir()
        self.registry.write_bytes(FOREIGN)

        def replace(src: Path, dst: Path) -> "OSError | None":
            if src == self.backup and ".backup-staging-" in dst.name:
                return _broken("put back")
            return self.new_registry_fails(src, dst)

        with _failing(replace=replace):
            code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        staged = sorted(self.registry.parent.glob(".hooks.json.backup-staging-*"))
        self.assertEqual(staged, [], "the staging name it was put back to is not there: nothing was created there")
        self.assertRegex(
            err,
            rf"\A--install --client codex: No space left on device \[new-registry\] \({self.registry}\)\n"
            rf"  undoing it failed too: Input/output error \[put back\] \({self.registry.parent}/\.hooks\.json\.backup-staging-[^)]+\)\n"
            rf"  left part way: codex \(left behind: {self.backup}\)\n\Z",
        )
        self.assertEqual(self.backup.read_bytes(), FOREIGN, "the fresh backup is the one left")

    def test_a_staged_registry_that_cannot_be_removed_is_named(self) -> None:
        self.registry.parent.mkdir()
        self.registry.write_bytes(FOREIGN)

        def unlink(path: Path) -> "OSError | None":
            return _broken("unlink") if path.name.startswith(".hooks.json.staging-") else None

        with _failing(replace=self.new_registry_fails, unlink=unlink):
            code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        staged = sorted(self.registry.parent.glob(".hooks.json.staging-*"))
        self.assertEqual(len(staged), 1)
        self.assertEqual(
            err,
            f"--install --client codex: No space left on device [new-registry] ({self.registry})\n"
            f"  undoing it failed too: Input/output error [unlink] ({staged[0]})\n"
            f"  left part way: codex (left behind: {staged[0]})\n",
        )

    def test_an_uninstall_whose_rollback_fails_is_left_part_way_never_unchanged(self) -> None:
        self.assertEqual(self.main("--install", "--client", "all")[0], 0)
        self.backup.write_bytes(OLD_BACKUP)
        with _failing(replace=self.restore_fails):
            code, out, err = self.main("--uninstall", "--client", "all")

        self.assertEqual(code, 1, out + err)
        kept = self.kept()
        self.assertIn(f"  left part way: codex (left behind: {kept[0]})\n", err)
        self.assertIn("  uninstalled: claude\n", err)
        self.assertNotIn("unchanged", err)

    def test_a_replaced_tree_that_cannot_be_put_back_is_named_with_its_local_layer(self) -> None:
        for clients in ("codex", "all"):
            with self.subTest(clients=clients):
                shutil.rmtree(self.home / ".codex", ignore_errors=True)
                self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
                (self.tree / "LOCAL.md").write_text("mine\n", encoding="utf-8")

                def replace(src: Path, dst: Path) -> "OSError | None":
                    if ".previous-" in src.name and dst == self.tree:
                        return _broken("put back")
                    return self.new_registry_fails(src, dst)

                with _failing(replace=replace):
                    code, out, err = self.main("--install", "--client", clients)

                self.assertEqual(code, 1, out + err)
                previous = sorted(self.tree.parent.glob(".velesdb-memory.previous-*"))
                self.assertEqual(len(previous), 1)
                self.assertEqual((previous[0] / "LOCAL.md").read_text(encoding="utf-8"), "mine\n")
                self.assertIn(f"  undoing it failed too: Input/output error [put back] ({self.tree})\n", err)
                self.assertIn(f"  left part way: codex (left behind: {previous[0]})\n", err)
                self.assertNotIn("rolled back", err)
                shutil.rmtree(previous[0])

    def test_the_write_s_own_error_is_the_cause(self) -> None:
        self.registry_with_backup()
        module = self.installer.module
        with _failing(replace=self.restore_fails), self.assertRaises(module.WriteFailed) as raised:
            module.write_settings({"theme": "y"}, "codex")

        failed = raised.exception
        self.assertIn("[new-registry]", str(failed.__cause__))
        self.assertEqual(len(failed.restores), 1)
        self.assertIn("[restore]", str(failed.restores[0][0]))
        self.assertEqual(failed.restores[0][1], self.backup)
        self.assertFalse(failed.undone)
        self.assertEqual(failed.leftovers, tuple(self.kept()), "the user's backup, where it was set aside")


class CleanupAfterTheCommitIsBestEffort(_Run):
    def test_a_backup_set_aside_that_cannot_be_removed_leaves_the_install_in_place(self) -> None:
        self.registry_with_backup()

        def unlink(path: Path) -> "OSError | None":
            return _broken("unlink") if ".kept-" in path.name else None

        with _failing(unlink=unlink):
            code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        kept = self.kept()
        self.assertEqual(len(kept), 1)
        self.assertTrue((self.tree / "session-start.sh").is_file(), "the tree stays")
        self.assertIn(b"velesdb-memory", self.registry.read_bytes(), "and the registry names it")
        self.assertTrue(out.endswith(f"  left behind, could not be removed: Input/output error [unlink] ({kept[0]})\n"), out)

    def test_an_uninstall_names_a_backup_it_could_not_remove(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        self.backup.write_bytes(OLD_BACKUP)

        def unlink(path: Path) -> "OSError | None":
            return _broken("unlink") if ".kept-" in path.name else None

        with _failing(unlink=unlink):
            code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        kept = self.kept()
        self.assertEqual(len(kept), 1)
        self.assertNotIn(b"velesdb-memory", self.registry.read_bytes(), "the uninstall stands")
        self.assertTrue(out.endswith(f"  left behind, could not be removed: Input/output error [unlink] ({kept[0]})\n"), out)

    def test_a_replaced_tree_that_cannot_be_removed_is_named(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        staging = sys.modules["agent_hooks_staging"]
        real = shutil.rmtree

        def rmtree(path, *args, **kwargs):
            if ".previous-" in Path(path).name and not kwargs.get("ignore_errors"):
                raise _broken("rmtree")
            return real(path, *args, **kwargs)

        with mock.patch.object(staging.shutil, "rmtree", rmtree):
            code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        previous = sorted(self.tree.parent.glob(".velesdb-memory.previous-*"))
        self.assertEqual(len(previous), 1)
        self.assertIn(f"  left behind, could not be removed: Input/output error [rmtree] ({previous[0]})\n", out)
        shutil.rmtree(previous[0])


class UninstallRefusesBeforeWriting(_Run):
    def test_a_malformed_registry_is_a_refusal_naming_every_client(self) -> None:
        (self.home / ".codex").mkdir()
        self.registry.write_text("{not json", encoding="utf-8")
        (self.home / ".claude").mkdir()
        (self.home / ".claude" / "settings.json").write_text("[1]", encoding="utf-8")
        before = _snapshot(self.home)
        for clients in ("codex", "all"):
            with self.subTest(clients=clients):
                code, out, err = self.main("--uninstall", "--client", clients)

                self.assertEqual(code, 1, out + err)
                self.assertIn(f"refusing registry {self.registry}: the document is not valid JSON", err)
                if clients == "all":
                    self.assertIn(f"refusing registry {self.home / '.claude' / 'settings.json'}: the document is a list", err)
                self.assertEqual(_snapshot(self.home), before)

    def test_without_the_source_tree_nothing_is_removed(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        missing = self.home.parent / f"{self.home.name}-no-codex-tree"
        real = self.installer.module.source_for
        self.installer.patch(self, "source_for", lambda client: missing if client == "codex" else real(client))
        before = _snapshot(self.home)
        for dry_run in ((), ("--dry-run",)):
            with self.subTest(dry_run=bool(dry_run)):
                code, out, err = self.main("--uninstall", "--client", "codex", *dry_run)

                self.assertEqual((code, out), (1, ""))
                self.assertEqual(
                    err,
                    f"{missing} is not a directory: the repository has no codex hook tree: the hook files "
                    "an install put in place cannot be named without it, so nothing was removed\n",
                )
                self.assertEqual(_snapshot(self.home), before)


class TheReasonIsReadOffTheEntry(unittest.TestCase):
    def describe(self, *entry) -> str:
        load_installer()
        return sys.modules["agent_hooks_staging"].describe_failure(shutil.Error([entry]), Path("final"))

    def test_a_windows_entry_gives_its_reason_and_the_final_path(self) -> None:
        source, staged = "C:\\repo\\hooks\\a.sh", "C:\\Users\\me\\.codex\\.velesdb-memory.staging-12\\a.sh"
        written = "[WinError 5] Access is denied: " + repr(staged)

        self.assertEqual(self.describe(source, staged, written), "Access is denied (final)")

    def test_a_posix_entry_gives_its_reason_and_the_final_path(self) -> None:
        staged = "/home/me/.codex/.velesdb-memory.staging-12/a.sh"
        written = f"[Errno 28] No space left on device: {staged!r}"

        self.assertEqual(self.describe("/repo/a.sh", staged, written), "No space left on device (final)")

    def test_an_entry_naming_another_path_never_names_it(self) -> None:
        written = "[WinError 32] The process cannot access the file: 'C:\\\\x\\\\.staging-3\\\\lib'"

        self.assertEqual(self.describe("a", "b", written), "The process cannot access the file (final)")

    def test_an_entry_holding_the_error_itself_gives_its_reason(self) -> None:
        error = OSError(errno.EACCES, "Permission denied", "/x/.staging-1/a.sh")

        self.assertEqual(self.describe("a", "b", error), "Permission denied (final)")


class AStoppedRunSaysWhereEachClientStands(_Run):
    def fail_for(self, name: str, client: str, error: OSError) -> None:
        real = getattr(self.installer.module, name)

        def failing(*args, **kwargs):
            if client in args or kwargs.get("client") == client:
                raise error
            return real(*args, **kwargs)

        self.installer.patch(self, name, failing)

    def test_a_check_names_the_clients_it_did_not_check(self) -> None:
        self.fail_for("collect_states", "codex", PermissionError(errno.EACCES, "Permission denied", "/x/stop.sh"))
        code, out, err = self.main("--check", "--client", "all")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(
            err,
            "--check --client codex: Permission denied (/x/stop.sh)\n"
            "  checked: claude\n  not checked: codex, windsurf, devin\n",
        )

    def test_a_read_that_fails_is_unchanged_never_rolled_back(self) -> None:
        self.fail_for("collect_states", "codex", PermissionError(errno.EACCES, "Permission denied", "/x/stop.sh"))
        code, out, err = self.main("--install", "--client", "all")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(
            err,
            "--install --client codex: Permission denied (/x/stop.sh)\n"
            "  installed: claude\n  unchanged: codex\n  not attempted: windsurf, devin\n",
        )


class ALoneSurrogateIsRefusedByName(_Run):
    def test_every_mode_refuses_it_and_changes_nothing(self) -> None:
        (self.home / ".codex").mkdir()
        self.registry.write_text('{"note": "\\ud800"}', encoding="utf-8")
        before = _snapshot(self.home)
        for mode in ("--install", "--uninstall", "--check"):
            with self.subTest(mode=mode):
                code, out, err = self.main(mode, "--client", "codex")

                self.assertEqual(code, 1, out + err)
                self.assertEqual(
                    err,
                    f"refusing registry {self.registry}: the document holds a lone surrogate (\\ud800), which "
                    "UTF-8 cannot encode, so it could not be written back. Nothing was changed; fix or move "
                    "the file and run again\n",
                )
                self.assertEqual(_snapshot(self.home), before)


class TwoRunsNeverInterleave(_Run):
    def run_script(self, *argv: str) -> subprocess.Popen:
        environment = dict(os.environ, HOME=str(self.home))
        return subprocess.Popen(
            [sys.executable, str(SCRIPT), *argv], env=environment, stdout=subprocess.PIPE, stderr=subprocess.PIPE
        )

    def test_a_run_waits_for_the_lock_another_holds(self) -> None:
        staging = sys.modules["agent_hooks_staging"]
        if staging.fcntl is None:
            self.skipTest("no flock on this platform: runs are not locked")
        self.assertEqual(self.installer.module.lock_directories(("codex", "claude")), {self.home})
        with staging.held([self.home], exclusive=False):
            install = self.run_script("--install", "--client", "codex")
            time.sleep(1.0)
            self.assertIsNone(install.poll(), "the install waits while a check holds the lock")
        out, err = install.communicate(timeout=120)
        self.assertEqual(install.returncode, 0, out + err)

    def test_a_client_root_outside_home_is_locked_too(self) -> None:
        elsewhere = self.home.parent / f"{self.home.name}-codex"
        with mock.patch.dict(os.environ, {"CODEX_HOME": str(elsewhere / "codex")}):
            found = self.installer.module.lock_directories(("codex", "claude"))

        self.assertEqual(found, {self.home, self.home.parent})

    def test_install_uninstall_and_check_run_together(self) -> None:
        """The reviewer's loop: 15 rounds of the three at once. Unlocked, an
        install lost its tree to the uninstall ("No such file or directory")."""
        for _ in range(15):
            runs = [self.run_script(f"--{mode}", "--client", "all") for mode in ("install", "uninstall", "check")]
            answers = [(run.wait(timeout=120), *run.communicate()) for run in runs]
            for code, out, err in answers[:2]:
                self.assertEqual(code, 0, out + err)
            self.assertNotIn(b"Traceback", answers[2][2])
            marks = (".staging-", ".previous-", ".kept-")
            self.assertEqual([path for path in self.home.rglob("*") if any(mark in path.name for mark in marks)], [])


if __name__ == "__main__":
    unittest.main()
