"""`--stage` validates every host before it writes one, in both modes.

Before (review r3, ts-hooks-ci L-1): the host checks lived in the writer,
`stage_source`. A dry run never reached it, so `--stage DIR --dry-run`
reported success where the real run refused: a host with a committed
`lib/common.sh`, or a malformed shared library. A real run checked each
host only as it staged it, so a refusal at the third host left the first
two staged under DIR. One validation pass over every selected host now
runs first in both modes, and a real run writes only after every host
passed it.
"""

from __future__ import annotations

import contextlib
import errno
import io
import os
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks import load_installer, run

ALL_HOSTS = ("claude", "codex", "windsurf", "devin")


class StageValidatesEveryHostFirst(unittest.TestCase):
    def setUp(self) -> None:
        self.installer = load_installer()
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.target = self.tmp / "staged"

    def stage(self, dry_run: bool) -> "tuple[int, str, str]":
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = self.installer.run_stage(str(self.target), ALL_HOSTS, dry_run)
        return code, out.getvalue(), err.getvalue()

    def commit_a_library_under(self, client: str) -> None:
        """Point CLIENT's source at a copy holding a committed lib/common.sh."""
        copy = self.tmp / "source" / client
        shutil.copytree(self.installer.source_for(client), copy)
        (copy / "lib").mkdir(exist_ok=True)
        (copy / "lib" / "common.sh").write_text("x=1\n", encoding="utf-8")
        real = self.installer.source_for
        patcher = mock.patch.object(
            self.installer, "source_for", lambda name: copy if name == client else real(name)
        )
        patcher.start()
        self.addCleanup(patcher.stop)

    def malform_the_shared_library(self, body: str) -> None:
        library = self.tmp / "common.sh"
        library.write_text(body, encoding="utf-8")
        patcher = mock.patch.object(self.installer, "SHARED_LIB", library)
        patcher.start()
        self.addCleanup(patcher.stop)

    def assert_refused_untouched(self, dry_run: bool, says: str) -> None:
        code, out, err = self.stage(dry_run)
        self.assertEqual(code, 1, out + err)
        self.assertIn(says, err)
        self.assertFalse(self.target.exists(), "a refused --stage writes nothing")
        self.assertNotIn("staged", out)

    def test_a_committed_library_is_refused_by_a_dry_run_and_a_real_run(self) -> None:
        # windsurf is the third host: a real run used to stage two first.
        self.commit_a_library_under("windsurf")
        for dry_run in (True, False):
            with self.subTest(dry_run=dry_run):
                self.assert_refused_untouched(dry_run, "must not exist")

    def test_a_malformed_shared_library_is_refused_by_both_modes(self) -> None:
        for label, body, says in (
            ("unclosed", "# >>> only: claude-code\nx=1\n", "never closed"),
            ("stray-close", "x=1\n# <<< only\n", "opens nothing"),
            ("unknown-host", "# >>> only: emacs\nx=1\n# <<< only\n", "unknown host"),
        ):
            self.malform_the_shared_library(body)
            for dry_run in (True, False):
                with self.subTest(label=label, dry_run=dry_run):
                    self.assert_refused_untouched(dry_run, says)

    def point_source_at(self, client: str, source: Path) -> None:
        real = self.installer.source_for
        patcher = mock.patch.object(
            self.installer, "source_for", lambda name: source if name == client else real(name)
        )
        patcher.start()
        self.addCleanup(patcher.stop)

    def test_a_missing_host_source_is_refused_by_both_modes(self) -> None:
        # Review r4 F1: the dry run said it would stage it; the real run
        # failed in copytree with a traceback, after staging two hosts.
        self.point_source_at("windsurf", self.tmp / "gone")
        for dry_run in (True, False):
            with self.subTest(dry_run=dry_run):
                self.assert_refused_untouched(dry_run, "the repository has no windsurf hook tree")

    def test_a_shared_library_that_cannot_be_read_is_refused_by_both_modes(self) -> None:
        # Review r4 F1: FileNotFoundError and IsADirectoryError escaped the
        # check, which caught SystemExit only.
        (self.tmp / "a-directory").mkdir()
        (self.tmp / "latin1.sh").write_bytes(b"x='\xe9'\n")
        for label, library in (
            ("missing", self.tmp / "gone.sh"),
            ("directory", self.tmp / "a-directory"),
            ("not-utf8", self.tmp / "latin1.sh"),
        ):
            patcher = mock.patch.object(self.installer, "SHARED_LIB", library)
            patcher.start()
            for dry_run in (True, False):
                with self.subTest(label=label, dry_run=dry_run):
                    self.assert_refused_untouched(dry_run, f"{library} cannot be read")
            patcher.stop()

    def test_a_valid_tree_is_staged_whole_and_a_dry_run_names_it(self) -> None:
        code, out, err = self.stage(True)
        self.assertEqual((code, self.target.exists()), (0, False), err)
        self.assertEqual(out.count("would stage"), len(ALL_HOSTS))

        code, out, err = self.stage(False)
        self.assertEqual(code, 0, err)
        self.assertEqual(
            sorted(p.name for p in self.target.iterdir()),
            ["claude-code", "codex", "devin", "windsurf"],
        )


def _snapshot(root: Path) -> "list[tuple[str, str]]":
    """What ROOT holds: each path under it, and whether it is a link, a directory or a file."""
    if not os.path.lexists(root):
        return [("", "absent")]
    kinds = []
    for path in sorted(root.rglob("*")):
        kind = "link" if path.is_symlink() else "dir" if path.is_dir() else "file"
        kinds.append((str(path.relative_to(root)), kind))
    return [("", "dir")] + kinds


class StageLeavesDirAsItFoundIt(unittest.TestCase):
    """Review r5 L1: the trees are staged in a private directory and moved
    into DIR only once every host is staged, so a real run that fails part
    way (a full disk, a copy error, a move that fails) leaves DIR as it
    found it by construction, not only when a pre-check saw it coming.

    Review r6 M3/M4: that directory sat beside DIR, so a DIR that is a
    mount point (a tmpfs) failed every move with EXDEV, and a DIR in a
    parent it could not write was refused. It is now a hidden directory
    inside DIR: the moves never leave DIR's filesystem, and only DIR (or,
    for a new DIR, its nearest existing ancestor) must be writable."""

    def setUp(self) -> None:
        self.installer = load_installer()
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)

    def stage(self, target: Path, dry_run: bool = False) -> "tuple[int, str, str]":
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = self.installer.run_stage(str(target), ALL_HOSTS, dry_run)
        return code, out.getvalue(), err.getvalue()

    def targets(self) -> "list[Path]":
        existing = self.tmp / "existing"
        existing.mkdir()
        (existing / "unrelated.txt").write_text("kept\n", encoding="utf-8")
        return [self.tmp / "absent", self.tmp / "absent-parent" / "deeper", existing]

    def assert_as_found(self, target: Path, before: tuple, code: int, out: str, err: str, says: str) -> None:
        self.assertEqual(code, 1, out + err)
        self.assertNotIn("Traceback", err)
        self.assertIn(says, err)
        self.assertIn(f"nothing was staged: {target} is as it was", err)
        self.assertEqual((_snapshot(target), sorted(os.listdir(self.tmp))), before, "nothing created, nothing left")

    def test_a_host_that_fails_to_stage_leaves_dir_as_found(self) -> None:
        real = self.installer.stage_source

        def third_fails(client: str, staging: Path) -> None:
            if client == "windsurf":
                raise OSError(errno.ENOSPC, "No space left on device", str(staging))
            real(client, staging)

        with mock.patch.object(self.installer, "stage_source", third_fails):
            for target in self.targets():
                with self.subTest(target=target.name):
                    before = (_snapshot(target), sorted(os.listdir(self.tmp)))
                    self.assert_as_found(target, before, *self.stage(target), "No space left on device")

    def test_a_move_that_fails_leaves_dir_as_found(self) -> None:
        real = os.replace
        calls = []

        def second_fails(source, destination):
            calls.append(destination)
            if len(calls) % 2 == 0:
                raise OSError(errno.EXDEV, "Invalid cross-device link", str(destination))
            return real(source, destination)

        for target in self.targets():
            with self.subTest(target=target.name):
                calls.clear()
                before = (_snapshot(target), sorted(os.listdir(self.tmp)))
                with mock.patch.object(self.installer.os, "replace", second_fails):
                    result = self.stage(target)
                self.assert_as_found(target, before, *result, "Invalid cross-device link")

    def test_an_interrupt_part_way_leaves_dir_as_found_and_still_interrupts(self) -> None:
        # Review r6 L2: only OSError and SystemExit were undone; a Ctrl-C
        # during a move left the trees moved so far in DIR.
        real_replace, real_stage = os.replace, self.installer.stage_source
        calls = []

        def second_move_interrupted(source, destination):
            calls.append(destination)
            if len(calls) == 2:
                raise KeyboardInterrupt
            return real_replace(source, destination)

        def third_host_interrupted(client: str, staging: Path) -> None:
            if client == "windsurf":
                raise KeyboardInterrupt
            real_stage(client, staging)

        faults = (
            (mock.patch.object(self.installer.os, "replace", second_move_interrupted), "move"),
            (mock.patch.object(self.installer, "stage_source", third_host_interrupted), "build"),
        )
        for target in self.targets():
            for fault, where in faults:
                with self.subTest(target=target.name, where=where):
                    calls.clear()
                    before = (_snapshot(target), sorted(os.listdir(self.tmp)))
                    with fault, self.assertRaises(KeyboardInterrupt):
                        self.stage(target)
                    self.assertEqual((_snapshot(target), sorted(os.listdir(self.tmp))), before)

    def test_a_failure_that_names_no_file_names_the_host_tree_being_written(self) -> None:
        real = self.installer.stage_source

        def third_fails(client: str, staging: Path) -> None:
            if client == "windsurf":
                raise OSError(errno.ENOSPC, "No space left on device")
            real(client, staging)

        target = self.tmp / "absent"
        with mock.patch.object(self.installer, "stage_source", third_fails):
            code, out, err = self.stage(target)
        self.assertEqual(code, 1, out + err)
        self.assertNotIn("(None)", err)
        # Review r7 M1: the staging directory it named is gone by then; the
        # tree is named where the user would find it.
        self.assertIn(f"No space left on device ({target / 'windsurf'})", err)
        self.assertNotIn(".staging-", err)

    def test_a_dangling_link_where_a_host_goes_is_refused_by_both_modes(self) -> None:
        target = self.tmp / "existing"
        target.mkdir()
        (target / "codex").symlink_to(self.tmp / "nowhere")
        before = _snapshot(target)
        for dry_run in (True, False):
            with self.subTest(dry_run=dry_run):
                code, out, err = self.stage(target, dry_run)
                self.assertEqual(code, 1, out + err)
                self.assertIn(f"{target} already holds codex", err)
                self.assertEqual(_snapshot(target), before)

    def test_an_unwritable_dir_is_refused_by_name_in_both_modes(self) -> None:
        # Root writes anywhere, so the permission is stood in for.
        for target, unwritable in ((self.tmp / "existing", self.tmp / "existing"), (self.tmp / "absent" / "x", self.tmp)):
            if target.name == "existing":
                target.mkdir()
            real = os.access

            def access(path, mode, *args, **kwargs):
                return False if Path(path) == unwritable else real(path, mode, *args, **kwargs)

            for dry_run in (True, False):
                with self.subTest(target=str(target), dry_run=dry_run):
                    before = _snapshot(target)
                    with mock.patch.object(self.installer.os, "access", access):
                        code, out, err = self.stage(target, dry_run)
                    self.assertEqual(code, 1, out + err)
                    self.assertIn(f"{unwritable} is not writable", err)
                    self.assertEqual(_snapshot(target), before)

    def test_a_staged_run_leaves_no_staging_directory_in_or_beside_dir(self) -> None:
        for target in self.targets():
            with self.subTest(target=target.name):
                code, out, err = self.stage(target)
                self.assertEqual(code, 0, err)
                self.assertTrue({"claude-code", "codex", "devin", "windsurf"} <= {p.name for p in target.iterdir()})
                self.assertEqual([p.name for p in self.tmp.iterdir() if p.name.startswith(".")], [])
                self.assertEqual([p.name for p in target.iterdir() if p.name.startswith(".")], [])

    def test_a_dir_on_a_filesystem_of_its_own_is_staged_from_inside_it(self) -> None:
        # A mount point is stood in for: a move that leaves DIR, or comes
        # into it from outside, crosses filesystems and fails with EXDEV.
        real = os.replace
        for target in self.targets():
            sources = []

            def within_dir(source, destination, target=target, sources=sources):
                sources.append(Path(source))
                if not (Path(source).is_relative_to(target) and Path(destination).is_relative_to(target)):
                    raise OSError(errno.EXDEV, "Invalid cross-device link", str(destination))
                return real(source, destination)

            with self.subTest(target=target.name):
                with mock.patch.object(self.installer.os, "replace", within_dir):
                    code, out, err = self.stage(target)
                self.assertEqual(code, 0, err)
                self.assertTrue({"claude-code", "codex", "devin", "windsurf"} <= {p.name for p in target.iterdir()})
                self.assertEqual(len(sources), 4)
                for source in sources:
                    self.assertEqual(source.parent.parent, target, "the staging directory sits inside DIR")
                    self.assertTrue(source.parent.name.startswith(".staging-"), source)

    def test_an_existing_dir_in_a_parent_it_cannot_write_is_staged(self) -> None:
        # Root writes anywhere, so the permission is stood in for.
        target = self.tmp / "existing"
        target.mkdir()
        real = os.access

        def parent_unwritable(path, mode, *args, **kwargs):
            return False if Path(path) == self.tmp else real(path, mode, *args, **kwargs)

        for dry_run in (True, False):
            with self.subTest(dry_run=dry_run):
                with mock.patch.object(self.installer.os, "access", parent_unwritable):
                    code, out, err = self.stage(target, dry_run)
                self.assertEqual(code, 0, err)
                self.assertNotIn("not writable", err)
        self.assertTrue({"claude-code", "codex", "devin", "windsurf"} <= {p.name for p in target.iterdir()})


class StageHelpNamesItsHosts(unittest.TestCase):
    def test_the_stage_help_says_client_chooses_the_hosts(self) -> None:
        with tempfile.TemporaryDirectory() as home:
            result = run("--help", home=Path(home))

        self.assertEqual(result.returncode, 0, result.stderr)
        stage_help = " ".join(result.stdout.rsplit("--stage DIR", 1)[-1].split())
        self.assertIn("--client", stage_help.split("--strict")[0])


if __name__ == "__main__":
    unittest.main()
