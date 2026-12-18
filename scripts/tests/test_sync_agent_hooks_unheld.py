"""Where Ctrl-C cannot be held off a rename (Windows), what each run says.

On POSIX the installer holds Ctrl-C off from just before a write's last
rename until it marks the write done (`agent_hooks_staging.HeldCommit`).
Windows cannot (`_CAN_HOLD` is false there): a Ctrl-C that lands as that
rename returns, before the mark, is read as before the commit. These
tests run every mode that way, the Ctrl-C raised as the committing rename
returns, and pin what each one then prints and leaves, which the
CHANGELOG and the agent-hooks README state:

* a first install: `left part way`, naming the client's directory, which
  now holds a registry naming a tree the put-back removed;
* a re-install: `rolled back`, the replaced tree put back, the registry
  holding the new entries (which name the same tree);
* an uninstall: `nothing changed`, the registry stripped, every hook file
  still there;
* `--stage`: `nothing changed`, and it is so: each move is recorded before
  its rename, so the undo removes the tree moved last too.

Running the same command again settles each one.
"""

from __future__ import annotations

import os
import sys
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_interrupt_commit import CODEX, _Interrupted


def _unheld():
    return mock.patch.object(sys.modules["agent_hooks_staging"], "_CAN_HOLD", False)


def _interrupted_as_it_returns(commits):
    """`os.replace` raising Ctrl-C as the rename COMMITS(src, dst) returns."""
    real = os.replace

    def replace(src, dst, *args, **kwargs):
        real(src, dst, *args, **kwargs)
        if commits(Path(src), Path(dst)):
            raise KeyboardInterrupt

    return mock.patch("os.replace", replace)


class WithoutTheHold(_Interrupted):
    def unheld(self, *argv: str, commits=None) -> str:
        """The line the run prints, a Ctrl-C raised as the rename COMMITS
        names returns (by default, the registry's)."""
        commits = commits or (lambda src, dst: dst == self.registry and "staging-" in src.name)
        with _unheld(), _interrupted_as_it_returns(commits), self.assertRaises(KeyboardInterrupt) as raised:
            self.main(*argv)
        return getattr(raised.exception, "line", None) or "interrupted; nothing changed"

    def test_a_first_install_is_left_part_way_naming_the_client_s_directory(self) -> None:
        line = self.unheld(*CODEX)

        self.assertEqual(line, f"interrupted; left part way: codex (left behind: {self.registry.parent})")
        self.assertIn("velesdb-memory", self.registry.read_text(encoding="utf-8"), "the registry was written")
        self.assertFalse(self.tree.exists(), "the tree it names was put back: there was none")
        self.assertEqual(self.main(*CODEX)[0], 0, "the same command again settles it")
        self.assertTrue((self.tree / "session-start.sh").is_file())

    def test_a_reinstall_is_rolled_back_its_registry_written(self) -> None:
        self.assertEqual(self.main(*CODEX)[0], 0)
        (self.tree / "session-start.sh").write_text("# the tree before\n", encoding="utf-8")

        line = self.unheld(*CODEX)

        self.assertEqual(line, "interrupted; rolled back: codex")
        self.assertEqual((self.tree / "session-start.sh").read_text(encoding="utf-8"), "# the tree before\n")
        self.assertIn("velesdb-memory", self.registry.read_text(encoding="utf-8"))
        self.assertEqual(self.previous(), [])
        self.assertEqual(self.main(*CODEX)[0], 0, "the same command again settles it")
        self.assertNotEqual((self.tree / "session-start.sh").read_text(encoding="utf-8"), "# the tree before\n")

    def test_an_uninstall_says_nothing_changed_its_registry_stripped(self) -> None:
        self.assertEqual(self.main(*CODEX)[0], 0)

        line = self.unheld("--uninstall", "--client", "codex")

        self.assertEqual(line, "interrupted; nothing changed")
        self.assertNotIn("velesdb-memory", self.registry.read_text(encoding="utf-8"), "the registry was stripped")
        self.assertTrue((self.tree / "session-start.sh").is_file(), "no hook file was removed")
        self.assertEqual(self.main("--uninstall", "--client", "codex")[0], 0, "the same command again settles it")
        self.assertFalse((self.tree / "session-start.sh").exists())

    def test_a_stage_says_nothing_changed_and_its_last_move_is_undone(self) -> None:
        out = self.home / "staged"

        line = self.unheld(
            "--stage", str(out), "--client", "all",
            commits=lambda src, dst: dst.parent == out and not any(src.parent.iterdir()),
        )

        self.assertEqual(line, "interrupted; nothing changed")
        self.assertFalse(out.exists(), "every move undone, the new DIR removed")
        self.assertEqual(self.main("--stage", str(out), "--client", "all")[0], 0, "the same command again settles it")
