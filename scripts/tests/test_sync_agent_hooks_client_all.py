"""`--client all` checks every client's destinations before it writes any.

Before (review r5, ts-hooks-ci M2): `--client all` read every client's
registry document first, but the destinations (`_unsafe_destination`: a
registry that is a directory or a link to nothing, a hook tree that is a
link or holds one) were checked client by client, as each was written. A
later client's unsafe destination ended the run after the earlier clients
had been installed or uninstalled; a dry run, which wrote nothing, said
nothing of it. Now `--install` and `--uninstall`, dry run or not, run every
selected client's full no-write check (its document, its destinations, and
for an install its source tree) before any client is written.
"""

from __future__ import annotations

import os
import shutil
import tempfile
import unittest
from pathlib import Path

import contextlib
import io
import unittest.mock

from scripts.tests.test_sync_agent_hooks import load_installer, run

LAST = ".config/devin"
MODES = (("--install",), ("--install", "--dry-run"), ("--uninstall",), ("--uninstall", "--dry-run"))


def _registry_directory(home: Path) -> str:
    (home / LAST / "config.json").mkdir(parents=True)
    return str(home / LAST / "config.json")


def _dangling_registry(home: Path) -> str:
    (home / LAST).mkdir(parents=True)
    (home / LAST / "config.json").symlink_to(home / "nowhere.json")
    return str(home / LAST / "config.json")


def _symlinked_tree(home: Path) -> str:
    elsewhere = home / "elsewhere"
    elsewhere.mkdir()
    (home / LAST / "hooks").mkdir(parents=True)
    (home / LAST / "hooks" / "velesdb-memory").symlink_to(elsewhere, target_is_directory=True)
    return str(home / LAST / "hooks" / "velesdb-memory")


def _link_inside_tree(home: Path) -> str:
    tree = home / LAST / "hooks" / "velesdb-memory"
    tree.mkdir(parents=True)
    (tree / "LOCAL.md").symlink_to(home / "nowhere.md")
    return str(tree / "LOCAL.md")


def _hooks_is_a_file(home: Path) -> str:
    (home / LAST).mkdir(parents=True)
    (home / LAST / "hooks").write_text("not a directory", encoding="utf-8")
    return str(home / LAST / "hooks")


#: Unsafe only for an install: there is no directory to create the tree
#: in, but an uninstall creates nothing and finds nothing installed there.
INSTALL_ONLY = {"hooks-is-a-file"}

UNSAFE = {
    "registry-directory": _registry_directory,
    "dangling-registry": _dangling_registry,
    "symlinked-tree": _symlinked_tree,
    "link-inside-tree": _link_inside_tree,
    "hooks-is-a-file": _hooks_is_a_file,
}


def _snapshot(home: Path) -> dict:
    """Every path under HOME with what it holds: bytes, a link's target, or a directory."""
    seen = {}
    for path in sorted(home.rglob("*")):
        relative = str(path.relative_to(home))
        if path.is_symlink():
            seen[relative] = ("link", os.readlink(path))
        elif path.is_dir():
            seen[relative] = ("dir",)
        else:
            seen[relative] = ("file", path.read_bytes())
    return seen


class ClientAllChecksEveryDestinationFirst(unittest.TestCase):
    def setUp(self) -> None:
        if shutil.which("jq") is None:
            self.skipTest("jq is not installed: every install is refused for it")

    def _home(self) -> Path:
        home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, home)
        # The earlier clients have a registry each, an install would change it.
        for relative in (".claude/settings.json", ".codex/hooks.json", ".codeium/windsurf/hooks.json"):
            (home / relative).parent.mkdir(parents=True)
            (home / relative).write_text("{}", encoding="utf-8")
        return home

    def test_a_later_client_unsafe_destination_refuses_every_client(self) -> None:
        for name, make_unsafe in UNSAFE.items():
            refusals = {}
            for mode in MODES:
                if name in INSTALL_ONLY and mode[0] == "--uninstall":
                    continue
                with self.subTest(unsafe=name, mode=mode):
                    home = self._home()
                    named = make_unsafe(home)
                    before = _snapshot(home)

                    result = run(*mode, "--client", "all", home=home)

                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertNotIn("Traceback", result.stderr)
                    self.assertIn(named, result.stderr)
                    self.assertEqual(_snapshot(home), before, "nothing is written for any client")
                    self.assertNotIn("installed", result.stdout)
                    self.assertNotIn("removed", result.stdout)
                    refusals[mode] = result.stderr.replace(str(home), "HOME")
            with self.subTest(unsafe=name, same_refusal_in_dry_run=True):
                self.assertEqual(refusals[("--install",)], refusals[("--install", "--dry-run")])
                if name not in INSTALL_ONLY:
                    self.assertEqual(refusals[("--uninstall",)], refusals[("--uninstall", "--dry-run")])

    def test_an_uninstall_writes_nothing_where_a_tree_cannot_be_created(self) -> None:
        for name in INSTALL_ONLY:
            for mode in MODES[2:]:
                with self.subTest(unsafe=name, mode=mode):
                    home = self._home()
                    UNSAFE[name](home)
                    before = _snapshot(home)
                    result = run(*mode, "--client", "devin", home=home)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                    self.assertEqual(_snapshot(home), before)

    def test_every_client_checked_is_named_once(self) -> None:
        home = self._home()
        _registry_directory(home)
        (home / ".codex" / "hooks").mkdir()
        (home / ".codex" / "hooks" / "velesdb-memory").symlink_to(home, target_is_directory=True)

        result = run("--install", "--dry-run", "--client", "all", home=home)

        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(str(home / ".codex" / "hooks" / "velesdb-memory"), result.stderr)
        self.assertIn(str(home / LAST / "config.json"), result.stderr)
        self.assertNotIn("would install", result.stdout)

    def test_a_later_client_without_its_source_refuses_the_install_of_every_client(self) -> None:
        installer = load_installer()
        home = self._home()
        real_source = installer.source_for
        missing = home / "no-devin-source"

        def source_for(client: str) -> Path:
            return missing if client == "devin" else real_source(client)

        before = _snapshot(home)
        stderr = io.StringIO()
        with unittest.mock.patch.dict(os.environ, {"HOME": str(home)}), unittest.mock.patch.object(
            installer, "source_for", source_for
        ), contextlib.redirect_stderr(stderr), contextlib.redirect_stdout(io.StringIO()):
            code = installer.main(["--install", "--client", "all"])

        self.assertEqual(code, 1)
        self.assertIn(f"{missing} is not a directory: the repository has no devin hook tree", stderr.getvalue())
        self.assertEqual(_snapshot(home), before, "no client is installed")


if __name__ == "__main__":
    unittest.main()
