"""Every rename the hooks code makes goes through one primitive, and every
undo acts on what it recorded.

The primitive (`agent_hooks_renames.Renames`) records each rename before it
is made. One that raised an `OSError` did not happen; when anything else
stops it, a Ctrl-C just after it returned included, it happened if and only
if its source is gone, read off the disk. An undo acts only on that record: it
renames each move that happened back to its source, last first, so a user
file a write moved aside (the registry's `.velesdb-backup`, a tree the
install replaced) is put back, never deleted, and a destination another
run owns is never touched. Before, the flag that said a rename happened
was set by the next statement: a Ctrl-C between the two deleted the user's
backup while the run said "rolled back" (review r16 L1), or left a new
tree in place while it said "nothing changed" (L4).

* No hooks module renames anything but through the primitive, whatever name
  it imports the rename under.
* A Ctrl-C just after each rename of an install returns leaves the disk
  as the line says, byte for byte: "rolled back" with the tree, registry
  and backup as they were; "nothing changed" with HOME as it was;
  "installed" with the new tree and registry in place. In process and with
  a real SIGINT, for one client and for `--client all`.
* A file the write creates beside the registry (`.staging-`,
  `.backup-staging-`, `.kept-`) or the staging directory of `--stage` is
  named before it exists: a Ctrl-C just after it is created leaves none
  behind.
"""

from __future__ import annotations

import ast
import os
import re
import signal
import subprocess
import sys
import textwrap
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_client_all import _snapshot
from scripts.tests.test_sync_agent_hooks_disk_commit import _closed, _CommandLine
from scripts.tests.test_sync_agent_hooks_interrupt_commit import CODEX, _Interrupted
from scripts.tests.test_sync_agent_hooks_rollback import SCRIPT

SCRIPTS = Path(__file__).resolve().parents[1]
#: The hooks code: the installer and every module it imports from beside itself.
HOOKS_CODE = ("sync-agent-hooks.py", "agent_hooks_registry.py", "agent_hooks_staging.py",
              "agent_hooks_commands.py", "agent_hooks_renames.py")
PRIMITIVE = "agent_hooks_renames.py"
NOTHING_CHANGED = "interrupted; nothing changed"
ALL = ("--install", "--client", "all")


#: What renames, by its full name; a `Path` method is also found by its call.
RENAMERS = {"os.replace", "os.rename", "os.renames", "shutil.move", "pathlib.Path.rename", "pathlib.Path.replace"}


def _renames(tree: ast.AST) -> "list[str]":
    """Every rename TREE makes or names, whatever it imported it as: one of
    `RENAMERS` (called or not), `getattr` or a star import giving one, and a
    call of a `.rename`/`.replace` method with one argument (a path's;
    `str.replace` takes two, and so does the primitive's own `rename`).

    These spellings and no more (`test_the_scan_finds_each_way_to_rename`
    lists them): it keeps an honest edit on the primitive, and does not
    follow a name rebound by assignment, `importlib`, `eval`, a computed
    `getattr` name, or a rename made by a program it runs."""
    names = _imported(tree)
    return [f"{found} at line {node.lineno}" for node in ast.walk(tree)
            for found in (_named_rename(node, names), _method_rename(node), _hidden_rename(node)) if found]


def _imported(tree: ast.AST) -> "dict[str, str]":
    """The full name of each name TREE imports, under the name it gives it."""
    imports = [node for node in ast.walk(tree) if isinstance(node, (ast.Import, ast.ImportFrom))]
    return {alias.asname or alias.name: f"{getattr(node, 'module', None) or ''}.{alias.name}".lstrip(".")
            for node in imports for alias in node.names}


def _full_name(node: ast.AST, names: "dict[str, str]") -> str:
    if isinstance(node, ast.Name):
        return names.get(node.id, node.id)
    return f"{_full_name(node.value, names)}.{node.attr}" if isinstance(node, ast.Attribute) else ""


def _named_rename(node: ast.AST, names: "dict[str, str]") -> "str | None":
    """The one of `RENAMERS` NODE names, once NAMES are read as imported."""
    name = _full_name(node, names)
    return name if name in RENAMERS else None


def _method_rename(node: ast.AST) -> "str | None":
    """A call at NODE of a `.rename`/`.replace` method with one argument."""
    if not (isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)):
        return None
    if node.func.attr not in ("rename", "replace") or len(node.args) + len(node.keywords) != 1:
        return None
    return f".{node.func.attr}()"


def _hidden_rename(node: ast.AST) -> "str | None":
    """A `getattr` of a renamer's name, or `from os import *`, at NODE."""
    if isinstance(node, ast.ImportFrom) and node.module in ("os", "shutil"):
        return next((f"from {node.module} import *" for alias in node.names if alias.name == "*"), None)
    if isinstance(node, ast.Call) and _full_name(node.func, {}) == "getattr":
        return _renamer_s_name(node.args[1:2])
    return None


def _renamer_s_name(arguments: "list[ast.expr]") -> "str | None":
    wanted = {name.rpartition(".")[2] for name in RENAMERS}
    named = [argument.value for argument in arguments if isinstance(argument, ast.Constant)]
    return next((f"getattr {name}" for name in named if name in wanted), None)


class OneRenamePrimitive(unittest.TestCase):
    def test_no_hooks_module_renames_but_through_it(self) -> None:
        for name in HOOKS_CODE:
            with self.subTest(module=name):
                found = _renames(ast.parse((SCRIPTS / name).read_text(encoding="utf-8")))
                if name == PRIMITIVE:
                    self.assertEqual(len([found for found in found if found.startswith("os.replace")]), 1, found)
                else:
                    self.assertEqual(found, [], f"{name} renames outside {PRIMITIVE}")

    def test_the_scan_finds_each_way_to_rename(self) -> None:
        for source in ("import os\nos.replace(a, b)", "import os\nos.rename(a, b)", "import os\nf = os.replace",
                       "import os\nos.renames(a, b)", "import shutil\nshutil.move(a, b)",
                       "p.rename(q)", "p.replace(q)", "p.rename(target=q)",
                       "from os import replace\nreplace(a, b)", "from os import rename as r\nr(a, b)",
                       "import os as o\no.replace(a, b)", "from shutil import move\nmove(a, b)",
                       "import shutil as s\ns.move(a, b)", "from os import *",
                       "from pathlib import Path\nPath.rename(a, b)", "import pathlib\npathlib.Path.replace(a, b)",
                       "from pathlib import Path as P\nP.rename(a, b)",
                       "import os\ngetattr(os, 'replace')(a, b)", "getattr(p, 'rename')(q)"):
            with self.subTest(source=source):
                self.assertEqual(len(_renames(ast.parse(source))), 1)
        for source in ("s.replace('a', 'b')", "commit.rename(a, b)", "getattr(error, 'standing', None)",
                       "from os import path\npath.exists(a)"):
            with self.subTest(source=source):
                self.assertEqual(_renames(ast.parse(source)), [])


def _after(pattern: str, raising=KeyboardInterrupt):
    """`os.replace` raising RAISING just after the rename whose
    "<source name> -> <destination name>" PATTERN matches returns."""
    real = os.replace

    def replace(src, dst, *args, **kwargs):
        real(src, dst, *args, **kwargs)
        if re.fullmatch(pattern, f"{Path(src).name} -> {Path(dst).name}"):
            raise raising()

    return mock.patch("os.replace", replace)


#: Each rename of an install, by "<source> -> <destination>".
SET_ASIDE = r"hooks\.json\.velesdb-backup -> \.hooks\.json\.velesdb-backup\.kept-.*"
NEW_BACKUP = r"\.hooks\.json\.backup-staging-.* -> hooks\.json\.velesdb-backup"
REGISTRY = r"\.hooks\.json\.staging-.* -> hooks\.json"
TREE_ASIDE = r"velesdb-memory -> \.velesdb-memory\.previous-.*"
TREE_IN = r"\.velesdb-memory\.staging-.* -> velesdb-memory"


class _Renamed(_Interrupted):
    def line(self, pattern: str, *argv: str) -> str:
        with _after(pattern), self.assertRaises(KeyboardInterrupt) as raised:
            self.main(*argv)
        return getattr(raised.exception, "line", None) or NOTHING_CHANGED

    def installed_twice_with_a_backup(self) -> None:
        """An install whose registry has a backup, a tree it replaced, and its own."""
        for _time in range(2):
            self.assertEqual(self.main(*CODEX)[0], 0)
        self.backup.write_bytes(b'{"the": "user\'s backup"}\n')
        (self.tree / "session-start.sh").write_text("# the tree before\n", encoding="utf-8")


class AnErrorMeansTheRenameDidNotHappen(_Renamed):
    """`os.replace` raising an `OSError` did not rename, whatever became of
    the source: one another process removed does not make the move ours."""

    def test_an_undo_leaves_the_destination_of_a_rename_that_failed(self) -> None:
        renames = sys.modules["agent_hooks_renames"].Renames()
        theirs = self.home / "theirs"
        theirs.write_text("another run's\n", encoding="utf-8")

        with self.assertRaises(FileNotFoundError):
            renames.rename(self.home / "gone", theirs)

        self.assertFalse(renames.moves[0].happened)
        self.assertEqual((renames.undo(), renames.left()), ([], []))
        self.assertEqual(theirs.read_text(encoding="utf-8"), "another run's\n")

    def test_a_registry_whose_staging_file_went_is_not_installed(self) -> None:
        self.installed_twice_with_a_backup()
        before = _snapshot(self.home)
        real = os.replace

        def replace(src, dst, *args, **kwargs):
            if re.fullmatch(REGISTRY, f"{Path(src).name} -> {Path(dst).name}"):
                os.unlink(src)
            real(src, dst, *args, **kwargs)

        with mock.patch("os.replace", replace):
            code, out, err = self.main(*CODEX)

        self.assertEqual((code, _snapshot(self.home)), (1, before), out + err)


class ACtrlCJustAfterEachRenameIsReadOffTheDisk(_Renamed):
    def test_before_the_registry_s_rename_a_reinstall_is_rolled_back_as_it_was(self) -> None:
        for pattern in (SET_ASIDE, NEW_BACKUP, TREE_ASIDE, TREE_IN):
            with self.subTest(after=pattern):
                self.installed_twice_with_a_backup()
                before = _snapshot(self.home)

                line = self.line(pattern, *CODEX)

                self.assertEqual(line, "interrupted; rolled back: codex")
                self.assertEqual(_snapshot(self.home), before)
                self.assertEqual(self.backup.read_bytes(), b'{"the": "user\'s backup"}\n', "the backup survives")

    def test_after_it_the_reinstall_stands(self) -> None:
        self.installed_twice_with_a_backup()
        registry = self.registry.read_bytes()

        line = self.line(REGISTRY, *CODEX)

        self.assertTrue(line.startswith("interrupted; installed: codex"), line)
        self.assertEqual(self.backup.read_bytes(), registry, "the backup is the registry it replaced")
        self.assertNotEqual((self.tree / "session-start.sh").read_text(encoding="utf-8"), "# the tree before\n")
        for path in re.findall(r"(/[^,;)]+)", line.partition("left behind: ")[2]):
            self.assertTrue(os.path.lexists(path), f"named as left, and there: {path}")

    def test_a_first_install_beside_a_file_of_the_user_s_says_nothing_changed(self) -> None:
        mine = self.tree.parent / "mine.sh"
        mine.parent.mkdir(parents=True)
        mine.write_text("# the user's\n", encoding="utf-8")
        before = _snapshot(self.home)

        line = self.line(TREE_IN, *CODEX)

        self.assertEqual(line, NOTHING_CHANGED)
        self.assertEqual(_snapshot(self.home), before)

    def test_of_every_client_the_one_interrupted_is_as_it_was(self) -> None:
        self.assertEqual(self.main(*CODEX)[0], 0)
        (self.tree / "session-start.sh").write_text("# the tree before\n", encoding="utf-8")
        codex = self.home / ".codex"
        before = _snapshot(codex)

        with self.assertRaises(KeyboardInterrupt) as raised:
            self._codex_second(*ALL)

        self.assertEqual(raised.exception.line,
                         "interrupted; installed: claude; rolled back: codex; not attempted: windsurf, devin")
        self.assertEqual(_snapshot(codex), before)
        self.assertTrue((self.home / ".claude" / "hooks" / "velesdb-memory" / "session-start.sh").is_file())

    def _codex_second(self, *argv: str) -> None:
        """Run ARGV with a Ctrl-C just after codex's tree is renamed in, claude's let through."""
        real = os.replace

        def replace(src, dst, *args, **kwargs):
            real(src, dst, *args, **kwargs)
            dst = Path(dst)
            if dst.name == "velesdb-memory" and ".staging-" in Path(src).name and dst.parent.parent.name == ".codex":
                raise KeyboardInterrupt

        with mock.patch("os.replace", replace):
            self.main(*argv)


#: Run the installer as `python3 sync-agent-hooks.py ARGV` would, napping
#: just after the rename whose "<source> -> <destination>" AFTER matches,
#: so a real SIGINT lands once it returned.
_NAPPING = textwrap.dedent(
    """
    import os, re, runpy, sys, time
    real = os.replace
    def replace(src, dst, *args, **kwargs):
        real(src, dst, *args, **kwargs)
        if re.fullmatch(os.environ["AFTER"], os.path.basename(str(src)) + " -> " + os.path.basename(str(dst))):
            sys.stderr.write("NAP\\n")
            sys.stderr.flush()
            time.sleep(60)
    os.replace = replace
    script = sys.argv[1]
    sys.argv = sys.argv[1:]
    runpy.run_path(script, run_name="__main__")
    """
)


class ARealSigintJustAfterEachRename(_CommandLine):
    def run_to_nap(self, after: str, *argv: str) -> "tuple[int, str, str]":
        from scripts.tests.test_sync_agent_hooks_interrupt import _environment

        run = subprocess.Popen([sys.executable, "-c", _NAPPING, str(SCRIPT), *argv],
                               env=dict(_environment(self.home), AFTER=after),
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.addCleanup(_closed, run)
        self.addCleanup(run.wait)
        self.addCleanup(run.kill)
        self.assertEqual(run.stderr.readline(), "NAP\n")
        run.send_signal(signal.SIGINT)
        out, err = run.communicate(timeout=60)
        return run.returncode, out, err

    def install(self) -> None:
        from scripts.tests.test_sync_agent_hooks_interrupt import _environment

        subprocess.run([sys.executable, str(SCRIPT), *CODEX], env=_environment(self.home), capture_output=True,
                       timeout=120, check=True)

    def test_the_user_s_backup_and_tree_are_put_back(self) -> None:
        for pattern in (SET_ASIDE, TREE_IN):
            with self.subTest(after=pattern):
                self.install()
                self.install()
                backup = self.home / ".codex" / "hooks.json.velesdb-backup"
                backup.write_bytes(b'{"the": "user\'s backup"}\n')
                before = _snapshot(self.home)

                code, out, err = self.run_to_nap(pattern, *CODEX)

                self.assertEqual((code, out, err), (130, "", "interrupted; rolled back: codex\n"))
                self.assertEqual(_snapshot(self.home), before)

    def test_a_first_install_beside_a_file_of_the_user_s_changes_nothing(self) -> None:
        mine = self.home / ".codex" / "hooks" / "mine.sh"
        mine.parent.mkdir(parents=True)
        mine.write_text("# the user's\n", encoding="utf-8")
        before = _snapshot(self.home)

        code, out, err = self.run_to_nap(TREE_IN, *CODEX)

        self.assertEqual((code, out, err), (130, "", NOTHING_CHANGED + "\n"))
        self.assertEqual(_snapshot(self.home), before)


def _creating(infix: str):
    """`os.open` and `os.mkdir` raising a Ctrl-C just after they first
    create a path whose name holds INFIX."""
    real_open, real_mkdir = os.open, os.mkdir
    fired = []

    def created(path) -> None:
        if not fired and infix in os.path.basename(os.fsdecode(path)):
            fired.append(path)
            raise KeyboardInterrupt

    def opened(path, flags, *args, **kwargs):
        descriptor = real_open(path, flags, *args, **kwargs)
        if flags & os.O_CREAT:
            created(path)
        return descriptor

    def made(path, *args, **kwargs):
        real_mkdir(path, *args, **kwargs)
        created(path)

    return mock.patch.multiple(os, open=opened, mkdir=made)


class AFileIsNamedBeforeItIsCreated(_Renamed):
    def test_a_ctrl_c_just_after_each_temporary_file_leaves_none(self) -> None:
        for infix in (".hooks.json.staging-", ".hooks.json.backup-staging-", ".hooks.json.velesdb-backup.kept-"):
            with self.subTest(file=infix):
                self.installed_twice_with_a_backup()
                before = _snapshot(self.home)

                with _creating(infix), self.assertRaises(KeyboardInterrupt) as raised:
                    self.main(*CODEX)

                self.assertEqual(raised.exception.line, "interrupted; rolled back: codex")
                self.assertEqual(_snapshot(self.home), before)

    def test_a_ctrl_c_just_after_the_stage_s_directory_leaves_none(self) -> None:
        out = self.home / "staged"
        out.mkdir()

        with _creating(".staging-"), self.assertRaises(KeyboardInterrupt) as raised:
            self.main("--stage", str(out))

        self.assertEqual(getattr(raised.exception, "line", None) or NOTHING_CHANGED, NOTHING_CHANGED)
        self.assertEqual(os.listdir(out), [])


if __name__ == "__main__":
    unittest.main()
