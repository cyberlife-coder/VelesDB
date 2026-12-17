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
import io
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
                self.assert_refused_untouched(dry_run, "has no source tree to stage")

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


class StageHelpNamesItsHosts(unittest.TestCase):
    def test_the_stage_help_says_client_chooses_the_hosts(self) -> None:
        with tempfile.TemporaryDirectory() as home:
            result = run("--help", home=Path(home))

        self.assertEqual(result.returncode, 0, result.stderr)
        stage_help = " ".join(result.stdout.rsplit("--stage DIR", 1)[-1].split())
        self.assertIn("--client", stage_help.split("--strict")[0])


if __name__ == "__main__":
    unittest.main()
