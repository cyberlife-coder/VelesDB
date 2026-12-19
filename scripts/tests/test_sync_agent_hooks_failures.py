"""How the agent-hook installer reports, and undoes, what it could not do.

Review r7 (ts-hooks) of the installer:

* M1 + L1: a failed write was described in three places, and wrongly in
  each: `_writing` filled the exception's `filename` in place, a
  `shutil.Error` from `copytree` (its reasons are in its entries) was
  printed as its whole entry list, and the path named was where the
  failure happened — a `.staging-*` directory that is gone by the time the
  message is read. One function now describes a failed write: the error's
  own reason, then the destination the user knows.
* L2: the mode a message names came from a guess (`--install` unless
  `--uninstall`), so a `--check` that could not read said `--install`.
* L3: `--client all` stopped by a failed write did not say which clients it
  had written, whether the failed one was put back, and which it never
  reached.
* P1: `--check` with a malformed or non-UTF-8 shared library ended in a
  traceback; it is refused by name, as an install is.
* P2 + P3: `--uninstall` re-serialized (and backed up) a registry holding
  none of our entries, needed to write where nothing of ours was, and said
  it removed what was never there.
* One owner: the source tree's absence was said two ways, and the nearest
  existing ancestor of a path was found twice.
"""

from __future__ import annotations

import errno
import os
import shutil
import sys
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_client_all import _snapshot
from scripts.tests.test_sync_agent_hooks_prechecks import Installer, _denying


def _copy_fails_for(installer: Installer, client: str):
    """`copytree` of CLIENT's source fails each file with a full disk, as a
    real `copytree` reports it: a `shutil.Error` once every file was tried."""
    real = shutil.copytree
    source = installer.module.source_for(client)

    def copytree(src, dst, *args, **kwargs):
        if Path(src) != source:
            return real(src, dst, *args, **kwargs)

        def copy(_src, _dst, *_args, **_kwargs):
            raise OSError(errno.ENOSPC, "No space left on device")

        return real(src, dst, *args, **dict(kwargs, copy_function=copy))

    return mock.patch.object(installer.module.shutil, "copytree", copytree)


def _fails_for(installer: Installer, name: str, client: str, error: BaseException):
    """Make the installer's NAME raise ERROR for CLIENT and run as before otherwise."""
    real = getattr(installer.module, name)
    clients = set(installer.module.HOST_DIRS)

    def failing(*args, **kwargs):
        named = next((value for value in (*args, *kwargs.values()) if isinstance(value, str) and value in clients), "claude")
        if named == client:
            raise error
        return real(*args, **kwargs)

    return mock.patch.object(installer.module, name, failing)


class _InstallerTest(unittest.TestCase):
    def setUp(self) -> None:
        if shutil.which("jq") is None:
            self.skipTest("jq is not installed: every install is refused for it")
        self.installer = Installer(self)
        self.home = self.installer.home
        self.tree = self.home / ".codex" / "hooks" / "velesdb-memory"
        self.registry = self.home / ".codex" / "hooks.json"

    def main(self, *argv: str) -> "tuple[int, str, str]":
        return self.installer.main(*argv)

    def shipped(self) -> str:
        """Every file the repository ships for codex, in the installed tree."""
        return ", ".join(str(self.tree / name) for name in self.installer.module.source_files("codex"))


class AFailedWriteIsDescribedOnce(_InstallerTest):
    def test_a_copy_that_fails_while_staging_names_the_host_tree(self) -> None:
        target = self.home / "staged"
        with _copy_fails_for(self.installer, "codex"):
            code, out, err = self.main("--stage", str(target), "--client", "codex")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(
            err, f"--stage {target}: No space left on device ({target / 'codex'}): nothing was staged: {target} is as it was\n"
        )
        self.assertFalse(target.exists())

    def test_a_copy_that_fails_while_installing_names_the_hook_tree_and_is_undone(self) -> None:
        with _copy_fails_for(self.installer, "codex"):
            code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(err, f"--install --client codex: No space left on device ({self.tree})\n")
        self.assertEqual(_snapshot(self.home), {}, "the directories made for the tree are gone too")

    def test_an_error_naming_a_staging_file_names_the_destination_and_is_not_changed(self) -> None:
        real = self.installer.module.stage_source
        raised = []

        def stage_source(client: str, staging: Path) -> None:
            real(client, staging)
            raised.append(OSError(errno.ENOSPC, "No space left on device", str(staging / "lib" / "common.sh")))
            raise raised[0]

        self.installer.patch(self, "stage_source", stage_source)
        code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(err, f"--install --client codex: No space left on device ({self.tree})\n")
        self.assertIn(".staging-", raised[0].filename, "the exception keeps the file it named")

    def test_an_error_naming_no_file_names_the_destination_and_is_not_changed(self) -> None:
        full = OSError(errno.ENOSPC, "No space left on device")
        self.installer.patch(self, "write_settings", mock.Mock(side_effect=full))
        code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(err, f"--install --client codex: No space left on device ({self.registry})\n")
        self.assertIsNone(full.filename, "the exception is read, never filled in")


class TheModeIsNamedAsParsed(_InstallerTest):
    def test_a_check_that_cannot_read_is_named_a_check(self) -> None:
        denied = PermissionError(errno.EACCES, "Permission denied", "/elsewhere/session-start.sh")
        self.installer.patch(self, "collect_states", mock.Mock(side_effect=denied))
        code, out, err = self.main("--check", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(err, "--check --client codex: Permission denied (/elsewhere/session-start.sh)\n")

    def test_an_uninstall_that_cannot_write_is_named_an_uninstall(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        with _fails_for(self.installer, "uninstall_scripts", "codex", OSError(errno.EROFS, "Read-only file system")):
            code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(
            err,
            f"--uninstall --client codex: Read-only file system ({self.tree})\n"
            f"  left part way: codex (left behind: {self.shipped()})\n",
        )


class ClientAllSaysWhereItStopped(_InstallerTest):
    def test_a_first_install_whose_tree_cannot_be_staged_is_unchanged_and_said(self) -> None:
        with _fails_for(self.installer, "_stage_with_local_layer", "codex", OSError(errno.EROFS, "Read-only file system")):
            code, out, err = self.main("--install", "--client", "all")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(
            err,
            f"--install --client codex: Read-only file system ({self.tree})\n"
            "  installed: claude\n  unchanged: codex\n  not attempted: windsurf, devin\n",
        )
        self.assertFalse((self.home / ".codex").exists())
        self.assertFalse((self.home / ".codeium").exists())

    def test_a_registry_that_cannot_be_written_removes_its_new_tree(self) -> None:
        with _fails_for(self.installer, "write_settings", "codex", PermissionError(errno.EACCES, "Permission denied")):
            code, out, err = self.main("--install", "--client", "all")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(
            err,
            f"--install --client codex: Permission denied ({self.registry})\n"
            "  installed: claude\n  unchanged: codex\n  not attempted: windsurf, devin\n",
        )
        self.assertFalse((self.home / ".codex").exists(), "no hook tree without its registry entries")

    def test_a_rolled_back_upgrade_keeps_the_tree_it_replaced(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        (self.tree / "session-start.sh").write_text("# the previous version\n", encoding="utf-8")
        (self.tree / "LOCAL.md").write_text("mine\n", encoding="utf-8")
        before = _snapshot(self.home)
        with _fails_for(self.installer, "write_settings", "codex", PermissionError(errno.EACCES, "Permission denied")):
            code, out, err = self.main("--install", "--client", "codex")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(_snapshot(self.home), before)

    def test_an_uninstall_stopped_part_way_says_so(self) -> None:
        self.assertEqual(self.main("--install", "--client", "all")[0], 0)
        with _fails_for(self.installer, "uninstall_scripts", "codex", OSError(errno.EROFS, "Read-only file system")):
            code, out, err = self.main("--uninstall", "--client", "all")

        self.assertEqual(code, 1, out + err)
        self.assertEqual(
            err,
            f"--uninstall --client codex: Read-only file system ({self.tree})\n"
            f"  uninstalled: claude\n  left part way: codex (left behind: {self.shipped()})\n"
            "  not attempted: windsurf, devin\n",
        )


class CheckRefusesASharedLibraryItCannotCompose(_InstallerTest):
    def test_a_malformed_or_undecodable_library_is_refused_by_name(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        library = self.home.parent / f"{self.home.name}-common.sh"
        self.addCleanup(library.unlink, missing_ok=True)
        for content, says in ((b"# >>> only: codex\nx=1\n", "is never closed"), (b"\xff\xfe x=1\n", "cannot be read")):
            with self.subTest(says=says):
                library.write_bytes(content)
                with mock.patch.object(self.installer.module, "SHARED_LIB", library):
                    code, out, err = self.main("--check", "--client", "codex")
                self.assertEqual(code, 1, out + err)
                self.assertIn(str(library), err)
                self.assertIn(says, err)


class UninstallTouchesOnlyWhatIsOurs(_InstallerTest):
    FOREIGN = b'{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"theirs"}]}]},"theme":"x"}'

    def foreign_registry(self) -> None:
        self.registry.parent.mkdir()
        self.registry.write_bytes(self.FOREIGN)

    def test_a_registry_holding_none_of_ours_is_not_rewritten(self) -> None:
        self.foreign_registry()
        before = _snapshot(self.home)
        code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        self.assertEqual(_snapshot(self.home), before, "no re-serialization, no backup")

    def test_a_directory_holding_nothing_of_ours_need_not_be_writable(self) -> None:
        self.foreign_registry()
        with mock.patch.object(self.installer.module.os, "access", _denying(self.home / ".codex")):
            code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        self.assertEqual(err, "")

    def test_it_says_what_it_removed(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        files = len(self.installer.module.source_files("codex"))
        entries = len(self.installer.module.hooks_for("codex"))
        said = {
            "--dry-run": f"  would remove {files} shipped hook file(s) from {self.tree}\n"
            f"  would remove {entries} entr(y/ies) from {self.registry}\n",
            "": f"  removed {files} shipped hook file(s) from {self.tree}\n"
            f"  removed {entries} entr(y/ies) from {self.registry}\n",
        }
        for dry_run, expected in said.items():
            with self.subTest(dry_run=dry_run):
                code, out, err = self.main("--uninstall", "--client", "codex", *([dry_run] if dry_run else []))
                self.assertEqual((code, out, err), (0, expected, ""))

    def test_it_says_when_there_is_nothing_to_remove(self) -> None:
        self.foreign_registry()
        nothing = f"  nothing to remove: no shipped hook file in {self.tree}, no entry of ours in {self.registry}\n"
        for dry_run in ((), ("--dry-run",)):
            with self.subTest(dry_run=bool(dry_run)):
                self.assertEqual(self.main("--uninstall", "--client", "codex", *dry_run), (0, nothing, ""))


def _rename_fails(fails):
    """A rename for which FAILS(src, dst) holds fails with a full disk;
    every other rename runs as before."""
    real = os.replace

    def replace(src, dst, *args, **kwargs):
        if fails(Path(src), Path(dst)):
            raise OSError(errno.ENOSPC, "No space left on device")
        return real(src, dst, *args, **kwargs)

    return mock.patch.object(os, "replace", replace)


class AFailedRegistryWriteLeavesItsDirectoryAsFound(_InstallerTest):
    """Review r8 (item 21): "rolled back" and "unchanged" are literal: the
    registry's directory, listing and bytes, is as it was — no fresh
    `.velesdb-backup` left behind, and a backup that was there kept as it was."""

    FOREIGN = UninstallTouchesOnlyWhatIsOurs.FOREIGN
    OLD_BACKUP = b'{"an": "older backup"}\n'

    @property
    def backup(self) -> Path:
        return self.registry.with_name(self.registry.name + ".velesdb-backup")

    def renames(self, backup_before: bool) -> dict:
        """Each rename a registry write makes, by what it does."""
        found = {
            "the new registry into place": lambda src, dst: dst == self.registry and "staging-" in src.name,
            "the new backup into place": lambda src, dst: dst == self.backup and "staging-" in src.name,
        }
        if backup_before:
            found["the backup that was there aside"] = lambda src, dst: src == self.backup
        return found

    def assert_found_as_was(self, *argv: str) -> None:
        for backup_before in (False, True):
            self.backup.unlink(missing_ok=True)
            if backup_before:
                self.backup.write_bytes(self.OLD_BACKUP)
            for rename, fails in self.renames(backup_before).items():
                with self.subTest(backup_before=backup_before, failing=rename):
                    before = _snapshot(self.home)
                    with _rename_fails(fails):
                        code, out, err = self.main(*argv)

                    self.assertEqual(code, 1, out + err)
                    self.assertEqual(err, f"--{argv[0][2:]} --client codex: No space left on device ({self.registry})\n")
                    self.assertEqual(_snapshot(self.home), before)

    def test_an_install_whose_registry_write_fails(self) -> None:
        self.registry.parent.mkdir()
        self.registry.write_bytes(self.FOREIGN)
        self.assert_found_as_was("--install", "--client", "codex")

    def test_an_uninstall_whose_registry_write_fails(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        self.assert_found_as_was("--uninstall", "--client", "codex")

    def test_a_write_that_succeeds_leaves_only_the_registry_and_its_backup(self) -> None:
        self.registry.parent.mkdir()
        self.registry.write_bytes(self.FOREIGN)
        self.backup.write_bytes(self.OLD_BACKUP)
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)

        self.assertEqual(sorted(path.name for path in self.registry.parent.iterdir()),
                         ["hooks", "hooks.json", "hooks.json.velesdb-backup"])
        self.assertEqual(self.backup.read_bytes(), self.FOREIGN, "the backup is the registry as it was")


class OneOwnerPerCheck(_InstallerTest):
    def test_a_missing_source_tree_is_named_alike_by_every_mode(self) -> None:
        missing = self.home.parent / f"{self.home.name}-no-codex-tree"
        real = self.installer.module.source_for
        self.installer.patch(self, "source_for", lambda client: missing if client == "codex" else real(client))
        said = f"{missing} is not a directory: the repository has no codex hook tree\n"
        for argv in (
            ("--install", "--client", "codex"),
            ("--install", "--client", "codex", "--dry-run"),
            ("--stage", str(self.home / "staged"), "--client", "codex"),
            ("--check", "--client", "codex"),
        ):
            with self.subTest(argv=argv):
                self.assertEqual(self.main(*argv), (1, "", said))

    def test_the_nearest_existing_ancestor_is_found_once(self) -> None:
        staging = sys.modules["agent_hooks_staging"]
        (self.home / "file").write_text("x", encoding="utf-8")

        self.assertEqual(staging.nearest_existing(self.home / "a" / "b"), self.home)
        self.assertEqual(staging.nearest_existing(self.home / "file" / "x"), self.home / "file")
        self.assertEqual(staging.nearest_existing(self.home), self.home)

    def test_both_path_checks_ask_it(self) -> None:
        staging = sys.modules["agent_hooks_staging"]
        target = self.home / "a" / "b"
        asked = []
        real = staging.nearest_existing

        def nearest(path):
            asked.append(path)
            return real(path)

        with mock.patch.object(staging, "nearest_existing", nearest):
            self.assertIsNone(staging.unusable_path(target))
            self.assertIsNone(staging.unwritable_path(target))

        self.assertEqual(asked, [target, target])


if __name__ == "__main__":
    unittest.main()
