"""A hook command is ours if and only if an installer wrote it, or a
release's by-hand instructions gave it, byte for byte.

Ownership is not read by parsing a shell: every construct a parser gets
wrong (a heredoc body, a line continuation, an array, a function body, a
brace expansion, an empty expansion) made a user's handler look like ours,
and an uninstall then deleted it. This module holds the installers' half:
exactly `bash <path>`, the path quoted by `shlex.quote`, for a file
directly in the client's installed tree, the one form every release wrote
(`agent_hooks_commands.WRITTEN`, read off each release's own writer
below); the reader is that writer's literal inverse. The by-hand half is
test_sync_agent_hooks_by_hand's. Anything else, however close (an option
added, another quoting, `~` for the home directory, a second command), is
not ours: an uninstall leaves the handler in place and names it.

* Every command every writer produced, for every client and every script
  it registered, is ours, and names its script: the writers of the
  releases (`git show <tag>:...`, every tag that ships the installer
  listed in `WRITTEN`) and this one, under homes whose names hold shell
  syntax (`$USER`, `${HOME}`, `~`, a backslash, quotes, a space, `;`, `*`,
  `é`, a leading `-`, a backtick, `$(id)`, a tab). A shell runs each one as
  the tree's script, and a second install under such a home adds no entry.
* Every other command is not ours, and an uninstall keeps its handler and
  says so.
"""

from __future__ import annotations

import ast
import json
import os
import shlex
import shutil
import subprocess
import sys
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests.test_sync_agent_hooks_rollback import _Run

REPO = Path(__file__).resolve().parents[2]
#: The names a home directory is given, one per shell construct (review r16).
HOMES = ("$USER", "${HOME}", "~", "back\\slash", "it's", 'say"hi', "two words", "a;b", "star*", "é", "-lead",
         "back`tick", "$(id)", "tab\tbed")
#: Each release table's client, by the name the writer gave it.
TABLES = {"HOOKS": "claude", "CODEX_HOOKS": "codex", "WINDSURF_HOOKS": "windsurf", "DEVIN_HOOKS": "devin"}
#: What a release's writer needs to run: the roots, the tree, the command.
WRITER_NAMES = {"INSTALL_DIR", "claude_root", "codex_root", "windsurf_root", "devin_root", "client_root",
                "hooks_target", "command_for"}

#: Commands that are not ours, with `{T}` the codex tree (no character
#: `shlex.quote` quotes) and `{U}` a directory of the user's: each r16
#: counterexample, the user's own options, and every near spelling.
NOT_OURS = (
    "{U}/u.sh <<EOF\nbash {T}/stop.sh\nEOF",
    "bash \\\n{T}/stop.sh",
    "bash {T}/stop.sh \\\n",
    "A=(bash {T}/stop.sh)",
    "f() ( bash {T}/stop.sh ); f",
    "bash {T}/{stop.sh,x}",
    "X= ; python3 -W $X {T}/stop.sh",
    "bash -x {T}/stop.sh",
    "bash -e {T}/stop.sh",
    "bash --norc {T}/stop.sh",
    "bash {T}/stop.sh --verbose",
    "bash  {T}/stop.sh",
    " bash {T}/stop.sh",
    "bash {T}/stop.sh ",
    "bash '{T}/mine.sh'",
    "bash '{T}/stop.sh' --verbose",
    "bash '{T}/stop.sh'; echo done",
    "bash  '{T}/stop.sh'",
    'bash "{T}/stop.sh"',
    "bash ~/.codex/hooks/velesdb-memory/stop.sh",
    'bash "$HOME/.codex/hooks/velesdb-memory/stop.sh"',
    'bash "$HOME/.config/devin/hooks/velesdb-memory/stop.sh"',
    "bash ${HOME}/.codex/hooks/velesdb-memory/stop.sh",
    "sh {T}/stop.sh",
    "/bin/bash {T}/stop.sh",
    "{T}/stop.sh",
    "python3 {T}/stop.sh",
    "bash {T}/../velesdb-memory/stop.sh",
    "bash {T}//stop.sh",
    "bash {T}/sub/stop.sh",
    "bash {T}/",
    "bash {T}/.",
    "bash {T}/..",
    "bash {T}",
    "bash {T}/stop.sh && echo done",
    "echo start; bash {T}/stop.sh",
    "bash {T}/stop.sh\n",
    "{U}/u.sh '' {T}/stop.sh",
    "{U}/u.sh ';' {T}/stop.sh",
    "bash {U}/stop.sh",
    "bash",
    "",
)


def _registry():
    return sys.modules["agent_hooks_registry"]


class _Written(_Run):
    def at_home(self, name: str) -> Path:
        """HOME moved to a directory named NAME; skipped where it cannot be made."""
        home = self.home / "homes" / name
        try:
            home.mkdir(parents=True)
        except OSError as exc:
            self.skipTest(f"this filesystem refuses a directory named {name!r}: {exc}")
        patcher = mock.patch.dict(os.environ, {"HOME": str(home)})
        patcher.start()
        self.addCleanup(patcher.stop)
        return home

    def ours(self, command: str, client: str = "codex") -> "tuple[bool, set[str]]":
        hook = {"type": "command", "command": command}
        document = {"hooks": {"Notification": [{"hooks": [hook]}]}}
        if client == "windsurf":
            document = {"hooks": {"Notification": [hook]}}
        return _registry().is_ours(hook, client), _registry().registered_scripts(document, client)


class EveryCommandAWriterProducesIsOurs(_Written):
    def test_this_writer_s_every_command_for_every_home_and_client(self) -> None:
        registry = _registry()
        for name in HOMES:
            with self.subTest(home=name):
                self.at_home(name)
                for client in registry.HOST_DIRS:
                    for _event, script in registry.hooks_for(client):
                        command = registry.command_for(script, client)
                        self.assertEqual(self.ours(command, client), (True, {script}), command)

    def test_a_shell_runs_each_one_as_the_tree_s_script(self) -> None:
        if shutil.which("bash") is None or not os.path.exists("/bin/sh"):
            self.skipTest("no bash and /bin/sh here to run a hook command with")
        for name in HOMES:
            with self.subTest(home=name):
                home = self.at_home(name)
                tree = _registry().hooks_target("codex")
                tree.mkdir(parents=True)
                log = self.home / f"ran-{len(name)}-{abs(hash(name))}"
                (tree / "stop.sh").write_text(f"echo stop >> {shlex.quote(str(log))}\n", encoding="utf-8")

                subprocess.run(["/bin/sh", "-c", _registry().command_for("stop.sh", "codex")], cwd=home,
                               env=dict(os.environ), timeout=60, check=True)

                self.assertEqual(log.read_text(encoding="utf-8"), "stop\n")

    def test_a_second_install_under_such_a_home_adds_no_entry(self) -> None:
        for name in ("$USER", "a${HOME}b", "it's", "~"):
            with self.subTest(home=name):
                home = self.at_home(name)
                self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
                registry = home / ".codex" / "hooks.json"
                first = registry.read_bytes()

                self.assertEqual(self.main("--install", "--client", "codex")[0], 0)

                self.assertEqual(registry.read_bytes(), first)
                code, out, err = self.main("--check", "--strict", "--client", "codex")
                self.assertEqual(code, 0, out + err)

    def test_each_release_s_writer_wrote_commands_that_are_ours(self) -> None:
        releases = _releases_with_an_installer(self)
        written = {release for _form, shipped in _registry_commands().WRITTEN for release in shipped}
        self.assertEqual(sorted(set(releases) - written), [], "every release that shipped an installer is listed")
        home = self.at_home("release")
        for release, source in releases.items():
            with self.subTest(release=release):
                writer, tables = _writer_of(source)
                for table, scripts in tables.items():
                    client = TABLES[table]
                    for _event, script in scripts:
                        command = writer["command_for"](script, client)
                        self.assertTrue(command.startswith(f"bash {home}"), command)
                        self.assertEqual(self.ours(command, client), (True, {script}), (release, command))


class AnythingElseIsNotOurs(_Written):
    def commands(self) -> "list[str]":
        user = self.home / "user"
        return [command.replace("{T}", str(self.tree)).replace("{U}", str(user)) for command in NOT_OURS]

    def test_every_counterexample_and_near_spelling_is_not_ours(self) -> None:
        for command in self.commands():
            with self.subTest(command=command):
                self.assertEqual(self.ours(command), (False, set()))

    def test_another_client_s_command_is_not_ours(self) -> None:
        registry = _registry()
        for client in registry.HOST_DIRS:
            for other in registry.HOST_DIRS:
                if other != client:
                    with self.subTest(client=client, other=other):
                        self.assertEqual(self.ours(registry.command_for("stop.sh", other), client), (False, set()))

    def test_an_uninstall_keeps_each_handler_and_names_it(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        theirs = [command for command in self.commands() if "velesdb-memory" in command]
        document = json.loads(self.registry.read_text(encoding="utf-8"))
        document["hooks"]["Notification"] = [{"hooks": [{"type": "command", "command": c} for c in theirs]}]
        self.registry.write_text(json.dumps(document), encoding="utf-8")

        code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        kept = json.loads(self.registry.read_text(encoding="utf-8"))["hooks"]
        self.assertEqual(kept, {"Notification": [{"hooks": [{"type": "command", "command": c} for c in theirs]}]})
        line = (f"  left a handler under Notification in {self.registry}: it names {self.tree}, "
                "and is not a command this installer writes\n")
        naming = [command for command in theirs if "/.config/devin/" not in command]
        self.assertEqual(out.count(line), len(naming), "Devin's tree is not this client's: " + out)
        self.assertIn("  removed 4 entr(y/ies)", out)

    def test_a_dry_run_says_it_would_leave_them(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        document = json.loads(self.registry.read_text(encoding="utf-8"))
        document["hooks"]["Stop"][0]["hooks"].append({"type": "command", "command": f"bash -x {self.tree}/stop.sh"})
        self.registry.write_text(json.dumps(document), encoding="utf-8")

        code, out, err = self.main("--uninstall", "--dry-run", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        self.assertIn(f"  would leave a handler under Stop in {self.registry}: it names {self.tree}, "
                      "and is not a command this installer writes\n", out)


def _registry_commands():
    return sys.modules["agent_hooks_commands"]


def _git(*argv: str) -> "subprocess.CompletedProcess[str]":
    return subprocess.run(["git", "-C", str(REPO), *argv], capture_output=True, text=True, timeout=120, check=False)


def _releases_with_an_installer(test: unittest.TestCase) -> "dict[str, str]":
    """Each release tag whose tree ships the installer, with its writer's
    source; skipped outside a checkout that holds the tags."""
    if shutil.which("git") is None:
        test.skipTest("git is not installed: the releases' writers cannot be read")
    listed = _git("tag", "--list", "v*", "velesdb-memory-v*")
    if listed.returncode != 0 or not listed.stdout.split():
        test.skipTest("not a git checkout holding the release tags (a source bundle)")
    found = {}
    for tag in listed.stdout.split():
        files = _git("ls-tree", "-r", "--name-only", tag, "scripts").stdout.split()
        if "scripts/sync-agent-hooks.py" not in files:
            continue
        found[tag] = "".join(_git("show", f"{tag}:{name}").stdout for name in
                             ("scripts/sync-agent-hooks.py", "scripts/agent_hooks_registry.py",
                              "scripts/agent_hooks_commands.py") if name in files)
    return found


def _writer_of(source: str) -> "tuple[dict, dict[str, tuple]]":
    """The writer a release's SOURCE defines (its roots, tree and
    `command_for`, run as written), and its hook tables by name."""
    tree = ast.parse(source)
    kept, tables = [], {}
    for node in tree.body:
        name = _assigned(node) or getattr(node, "name", None)
        if name in WRITER_NAMES:
            kept.append(node)
        if name in TABLES:
            tables[name] = ast.literal_eval(node.value)
    namespace = {"os": os, "sys": sys, "shlex": shlex, "Path": Path}
    exec(compile(ast.Module(body=kept, type_ignores=[]), "<release writer>", "exec"), namespace)  # noqa: S102
    return namespace, tables


def _assigned(node: ast.AST) -> "str | None":
    if isinstance(node, ast.Assign) and isinstance(node.targets[0], ast.Name):
        return node.targets[0].id
    if isinstance(node, ast.AnnAssign) and isinstance(node.target, ast.Name):
        return node.target.id
    return None


if __name__ == "__main__":
    unittest.main()
