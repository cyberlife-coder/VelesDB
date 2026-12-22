"""An install made by hand, as the documentation says, is ours.

The README, the Codex and Devin snippets and the Codex `config.toml` block
tell users which commands to write by hand, in spellings the installer
does not write (`bash '<path>'`, `bash "$HOME/..."`). Ownership read only
the installer's own spelling: after following the README, an `--install`
added a second handler beside each one, `--check --strict` exited 0, and
an `--uninstall` removed the scripts and left every handler pointing at
them (review r17).

* Every by-hand command of the documentation here, and of every release's
  (`git grep` on its tag), is ours and names its script. The one exception
  is the per-project snippet: it runs a project's own copy
  (`$CLAUDE_PROJECT_DIR`), which this installer never lays down.
* For each client, following the documentation then installing leaves one
  handler per event, `--check --strict` passes, and an uninstall leaves no
  handler and no tree; so does an uninstall straight after the hand install.
* A form is ours only where a shell reads its path as the script's: not
  under a HOME that form does not quote.
* `--check` and `--install` name a handler that names the tree and is not
  ours; `--check --strict` fails on one that names a hook script.
* The README names every hook script, quotes every path, copies from a tree
  staged for the occasion, and its blocks end at the first step that fails.
"""

from __future__ import annotations

import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path, PureWindowsPath
from unittest import mock

from scripts.tests.test_sync_agent_hooks import BINDING_CODEX_HOOKS, EXPECTED_HOOKS, load_installer
from scripts.tests.test_sync_agent_hooks_stage import tree_of
from scripts.tests.test_sync_agent_hooks_written import _git, _registry, _releases_with_an_installer, _Written

REPO = Path(__file__).resolve().parents[2]
HOOKS = REPO / "integrations" / "agent-hooks"
#: A `command` value in a JSON or TOML snippet that runs an installed hook.
COMMAND = re.compile(r'"?command"?\s*[:=]\s*("(?:[^"\\]|\\.)*hooks/velesdb-memory/(?:[^"\\]|\\.)*")')
#: Any hook script of the tree run by bash, however a line holds it.
RUN_BY_BASH = re.compile(r"""bash [\\"']*[^\s\\"']*hooks/velesdb-memory/[\w-]+\.sh""")
#: The client whose tree a documented command names.
CLIENT_OF = {"/.claude/": "claude", "/.codex/": "codex", "/.codeium/windsurf/": "windsurf", "/.config/devin/": "devin"}
PER_PROJECT = "$CLAUDE_PROJECT_DIR"
JSON_BLOCK = re.compile(r"```json\n(.*?)```", re.DOTALL)


def _commands(text: str, home: Path) -> "list[tuple[str, str]]":
    """`(client, command)` for each by-hand command in TEXT, the example home
    directories (`/Users/you`, `/home/you`) read as HOME."""
    found = []
    for value in COMMAND.findall(text):
        command = json.loads(value)
        client = next(client for part, client in CLIENT_OF.items() if part in command)
        found.append((client, _at(command, home)))
    return found


def _at(text: str, home: Path) -> str:
    return text.replace("/Users/you", str(home)).replace("/home/you", str(home))


def _documents() -> "list[Path]":
    found = [path for root in (HOOKS, REPO / "docs") for path in root.rglob("*") if path.suffix in (".md", ".json")]
    return [path for path in found if "hooks/velesdb-memory/" in path.read_text(encoding="utf-8")]


class EveryDocumentedCommandIsOurs(_Written):
    def assert_ours(self, commands: "list[tuple[str, str]]") -> None:
        for client, command in commands:
            with self.subTest(client=client, command=command):
                script = re.search(r"([\w-]+\.sh)", command).group(1)
                expected = (False, set()) if PER_PROJECT in command else (True, {script})
                self.assertEqual(self.ours(command, client), expected)

    def test_in_every_document_and_snippet_here(self) -> None:
        clients = set()
        for path in _documents():
            text = path.read_text(encoding="utf-8")
            commands = _commands(text, self.home)
            with self.subTest(document=path.name):
                self.assertEqual(len(commands), len(RUN_BY_BASH.findall(text)), "a by-hand command was not read")
            self.assert_ours(commands)
            clients |= {client for client, command in commands if PER_PROJECT not in command}
        self.assertEqual(clients, set(_registry().HOST_DIRS), "each client has a by-hand install")

    def test_in_every_release_s_documents(self) -> None:
        _releases_with_an_installer(self)  # skips outside a checkout holding the tags
        tags = _git("tag", "--list", "v*", "velesdb-memory-v*").stdout.split()
        lines = _git("grep", "-hE", "command.*hooks/velesdb-memory/", *tags, "--",
                     "integrations/agent-hooks/*.md", "integrations/agent-hooks/*.json").stdout
        # A name shlex.quote quotes and a shell reads bare: each form is told apart.
        home = self.at_home("é")
        commands = sorted(set(_commands(lines, home)))
        self.assertGreater(len(commands), 20)
        self.assert_ours(commands)
        forms = {command[:len("bash ") + 1] for _client, command in commands if PER_PROJECT not in command}
        self.assertEqual(forms, {"bash /", "bash '", 'bash "'}, "unquoted, single-quoted and $HOME: all released")


class ADocumentedFormIsOursOnlyWhereItRunsTheScript(_Written):
    def test_a_path_the_form_does_not_quote_is_not_ours(self) -> None:
        for name, form in (("a;b", "bash {}"), ("$USER", "bash {}"), ("two words", "bash {}"), ("it's", "bash '{}'")):
            with self.subTest(home=name, form=form):
                self.at_home(name)
                command = form.format(_registry().hooks_target("codex") / "stop.sh")
                self.assertEqual(self.ours(command), (False, set()))

    def test_only_a_script_the_documentation_names_is_ours_so_spelled(self) -> None:
        self.assertEqual(self.ours(f"bash '{self.tree}/mine.sh'"), (False, set()))

    def test_devin_s_form_is_not_ours_for_another_root(self) -> None:
        command = 'bash "$HOME/.config/devin/hooks/velesdb-memory/stop.sh"'
        self.assertEqual(self.ours(command, "devin"), (True, {"stop.sh"}))
        with mock.patch.dict(os.environ, {"DEVIN_CONFIG_HOME": str(self.home / "elsewhere")}):
            self.assertEqual(self.ours(command, "devin"), (False, set()))


class AnInstallByHandIsTakenOver(_Written):
    def documented(self, client: str) -> dict:
        """The registry CLIENT's documentation says to write by hand."""
        if client == "codex":
            text = (HOOKS / "codex" / "hooks-snippet.json").read_text(encoding="utf-8")
        elif client == "devin":
            text = '{"hooks": %s}' % (HOOKS / "devin" / "hooks.v1.json").read_text(encoding="utf-8")
        else:
            part = next(part for part, name in CLIENT_OF.items() if name == client)
            blocks = JSON_BLOCK.findall((HOOKS / "README.md").read_text(encoding="utf-8"))
            text = next(block for block in blocks if f"{part}hooks/velesdb-memory/" in block)
        return json.loads(_at(text, self.home))

    def install_by_hand(self, client: str) -> Path:
        registry, target = _registry().settings_path(client), _registry().hooks_target(client)
        staged = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, staged)
        self.assertEqual(self.main("--stage", str(staged), "--client", client)[0], 0)
        shutil.copytree(staged / _registry().HOST_DIRS[client], target)
        registry.write_text(json.dumps(self.documented(client), indent=2), encoding="utf-8")
        return registry

    def handlers(self, registry: Path, client: str) -> "dict[str, int]":
        hooks = json.loads(registry.read_text(encoding="utf-8")).get("hooks", {})
        return {event: len(entries if client == "windsurf" else [h for group in entries for h in group["hooks"]])
                for event, entries in hooks.items()}

    def test_an_install_replaces_each_handler_and_an_uninstall_leaves_none(self) -> None:
        for client in _registry().HOST_DIRS:
            with self.subTest(client=client):
                registry = self.install_by_hand(client)
                one_each = {event: 1 for event, _script in _registry().hooks_for(client)}
                self.assertEqual(self.handlers(registry, client), one_each, "the documentation wires every event")

                self.assertEqual(self.main("--install", "--client", client)[0], 0)
                self.assertEqual(self.handlers(registry, client), one_each)
                code, out, err = self.main("--check", "--strict", "--client", client)
                self.assertEqual(code, 0, out + err)

                code, out, err = self.main("--uninstall", "--client", client)
                self.assert_gone(registry, client, (code, out, err))

    def test_an_uninstall_straight_after_leaves_none(self) -> None:
        for client in _registry().HOST_DIRS:
            with self.subTest(client=client):
                registry = self.install_by_hand(client)
                self.assert_gone(registry, client, self.main("--uninstall", "--client", client))

    def test_until_an_install_it_is_drifted_unless_the_installer_quotes_the_path_too(self) -> None:
        for name, drifted, in_step in (("plain", 6, 0), ("two words", 0, 6)):
            with self.subTest(home=name):
                self.home = self.at_home(name)
                (self.home / ".claude").mkdir()
                self.install_by_hand("claude")
                out = self.main("--check", "--client", "claude")[1]
                self.assertEqual((out.count(" entry: drifted"), out.count(" entry: in step")), (drifted, in_step), out)

    def assert_gone(self, registry: Path, client: str, result: "tuple[int, str, str]") -> None:
        code, out, err = result
        self.assertEqual(code, 0, out + err)
        self.assertEqual(self.handlers(registry, client), {})
        self.assertFalse(_registry().hooks_target(client).exists())
        self.assertNotIn("left a handler", out)


class AHandlerThatIsNotOursIsNamed(_Written):
    def setUp(self) -> None:
        super().setUp()
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)

    def add(self, command: str) -> None:
        document = json.loads(self.registry.read_text(encoding="utf-8"))
        document["hooks"]["Stop"][0]["hooks"].append({"type": "command", "command": command})
        self.registry.write_text(json.dumps(document), encoding="utf-8")

    def line(self, verb: str) -> str:
        return (f"  {verb} a handler under Stop in {self.registry}: it names {self.tree}, "
                "and is not a command this installer writes\n")

    def checked(self, command: str, client: str = "codex") -> "tuple[bool, int]":
        """Whether `--check` names COMMAND's handler, and what `--strict` exits with."""
        before = self.registry.read_bytes()
        self.add(command)
        code, out, err = self.main("--check", "--client", client)
        self.assertEqual(code, 0, out + err)
        strict, strict_out, strict_err = self.main("--check", "--strict", "--client", client)
        self.registry.write_bytes(before)
        named = self.line("found") in out
        self.assertEqual(self.line("found") in strict_out, named)
        self.assertEqual("a handler under Stop names the installed hook tree and is not ours: "
                         "an install leaves it, remove it by hand" in strict_err, named)
        return named, strict

    def test_strict_fails_on_every_one_that_names_the_tree(self) -> None:
        for command in (
            "bash -x {tree}/stop.sh", "cd {tree} && ./stop.sh", 'D={tree}; bash "$D/stop.sh"',
            "bash {tree}/{{stop,}}.sh",
            "bash '{tree}/mine.sh'", "python3 mine.py --state {tree}/LOCAL.md", 'bash "{tree}"/stop.sh', "ls {tree}",
            "bash ~/{below}/stop.sh", 'bash "$HOME/{below}/stop.sh"', 'bash "$HOME"/{below}/stop.sh',
            "bash ${{HOME}}/{below}/stop.sh", '(cd "${{HOME}}/{below}"; ./stop.sh)',
        ):
            command = command.format(tree=self.tree, below=self.tree.relative_to(self.home))
            with self.subTest(command=command):
                self.assertEqual(self.checked(command), (True, 1))

    def test_one_that_names_another_directory_is_neither_named_nor_refused(self) -> None:
        for command in (
            "bash /opt/team/hooks/velesdb-memory/stop.sh", "bash {home}/.claude/hooks/velesdb-memory/stop.sh",
            'bash "$CLAUDE_PROJECT_DIR/.codex/hooks/velesdb-memory/stop.sh"', "bash /mnt/backup{tree}/stop.sh",
            "bash {tree}-old/stop.sh", "bash {tree}.bak/stop.sh", "bash {tree}2/stop.sh", "bash ~/{below}-old/stop.sh",
            "bash $HOME/work/{below}/stop.sh", 'bash "${{ROOT}}{tree}/stop.sh"', "bash ${{ROOT}}/{below}/stop.sh",
            "bash {tree}~/stop.sh", "bash {tree}+x/stop.sh", "bash {tree}@2/stop.sh", "bash {tree}%/stop.sh",
            "bash $CODEX_HOME/hooks/velesdb-memory/stop.sh",
        ):
            command = command.format(tree=self.tree, below=self.tree.relative_to(self.home), home=self.home)
            with self.subTest(command=command):
                self.assertEqual(self.checked(command), (False, 0))

    def test_whatever_a_shell_escapes_in_its_path(self) -> None:
        for name in ("two words", "it's", "$USER", "a;b"):
            self.home = self.at_home(name)
            self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
            self.tree = _registry().hooks_target("codex")
            self.registry = _registry().settings_path("codex")
            escaped = re.sub(r"([^\w/.-])", r"\\\1", str(self.tree))
            for command in (f"bash {escaped}/stop.sh", f'bash -x "{self.tree}/stop.sh"', "bash -x "
                            + shlex.quote(f"{self.tree}/stop.sh")):
                with self.subTest(command=command):
                    self.assertEqual(self.checked(command), (True, 1))
            self.assertEqual(self.checked(f"bash /mnt{escaped}/stop.sh"), (False, 0))

    def test_a_handler_that_runs_no_command_names_none(self) -> None:
        document = json.loads(self.registry.read_text(encoding="utf-8"))
        document["hooks"]["Stop"][0]["hooks"].append({"type": "prompt", "prompt": f"read {self.tree}/LOCAL.md"})
        self.registry.write_text(json.dumps(document), encoding="utf-8")

        code, out, err = self.main("--check", "--strict", "--client", "codex")
        self.assertEqual((code, self.line("found") in out), (0, False), out + err)

    def test_a_tree_moved_by_codex_home_is_the_one_named(self) -> None:
        elsewhere = self.home / "elsewhere"
        with mock.patch.dict(os.environ, {"CODEX_HOME": str(elsewhere)}):
            self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
            here, self.registry = self.tree, elsewhere / "hooks.json"
            self.tree = elsewhere / "hooks" / "velesdb-memory"
            self.assertEqual(self.checked(f"bash -x {here}/stop.sh"), (False, 0))
            self.assertEqual(self.checked("bash ~/elsewhere/hooks/velesdb-memory/stop.sh"), (True, 1))
            self.assertEqual(self.checked("bash $DEVIN_CONFIG_HOME/hooks/velesdb-memory/stop.sh"), (False, 0))

    def test_a_tree_moved_by_its_variable_is_named_by_it(self) -> None:
        for client, variable, registry in (("codex", "CODEX_HOME", "hooks.json"),
                                           ("devin", "DEVIN_CONFIG_HOME", "config.json")):
            root = self.home / f"moved-{client}"
            with mock.patch.dict(os.environ, {variable: str(root)}):
                self.assertEqual(self.main("--install", "--client", client)[0], 0)
                self.tree, self.registry = root / "hooks" / "velesdb-memory", root / registry
                for form in ('bash "${}/hooks/velesdb-memory/stop.sh"', "bash ${{{}}}/hooks/velesdb-memory/stop.sh"):
                    command = form.format(variable)
                    with self.subTest(command=command):
                        self.assertEqual(self.checked(command, client), (True, 1))

    def test_a_variable_that_names_no_home_stops_no_other_client(self) -> None:
        with mock.patch.dict(os.environ, {"CODEX_HOME": "~no-such-user/x", "DEVIN_CONFIG_HOME": "~no-such-user/y"}):
            for mode in ("--install", "--check", "--uninstall"):
                with self.subTest(mode=mode):
                    code, out, err = self.main(mode, "--client", "claude")
                    self.assertEqual(code, 0, out + err)

    def test_a_windows_tree_is_named_with_either_separator(self) -> None:
        names_tree = sys.modules["agent_hooks_commands"].names_tree
        tree = PureWindowsPath(r"C:\Users\me\.codex\hooks\velesdb-memory")
        for command in (r"bash -x 'C:\Users\me\.codex\hooks\velesdb-memory\stop.sh'",
                        "bash -x C:/Users/me/.codex/hooks/velesdb-memory/stop.sh"):
            with self.subTest(command=command):
                self.assertTrue(names_tree(command, tree))

    def test_an_install_names_it_and_its_dry_run_says_it_would_leave_it(self) -> None:
        self.add(f"bash -x {self.tree}/stop.sh")

        for argv, verb in ((("--install", "--dry-run"), "would leave"), (("--install",), "left")):
            with self.subTest(argv=argv):
                code, out, err = self.main(*argv, "--client", "codex")
                self.assertEqual(code, 0, out + err)
                self.assertIn(self.line(verb), out)

    def test_an_install_in_step_names_none(self) -> None:
        for argv in (("--check", "--strict"), ("--install", "--dry-run"), ("--install",)):
            with self.subTest(argv=argv):
                self.assertNotIn("a handler under", "".join(self.main(*argv, "--client", "codex")[1:]))


class ManualInstructionsAgree(unittest.TestCase):
    """The README's hand-install JSON and what the tool writes must match.

    They already disagreed once, invisibly: the documented entries were
    unquoted (`bash /Users/you/…`), the tool quotes the path so a home
    directory containing a space does not split the command. Both "worked" on
    a machine without spaces, and `--check` reported drift on an install that
    had followed the documentation to the letter.
    """

    README = HOOKS / "README.md"
    CODEX_README = HOOKS / "codex" / "README.md"
    CODEX_SNIPPET = HOOKS / "codex" / "hooks-snippet.json"

    def test_every_documented_command_has_the_shape_the_tool_writes(self) -> None:
        body = self.README.read_text(encoding="utf-8")
        documented = [
            line
            for line in body.splitlines()
            if ".claude/hooks/velesdb-memory/" in line and '"command"' in line
        ]
        self.assertTrue(documented, "the README no longer documents the entries at all")
        for line in documented:
            self.assertIn(
                '"command": "bash \'/Users/you/',
                line,
                "a documented command leaves the path unquoted, so a HOME with a "
                f"space splits it — and --check calls the result drift:\n{line}",
            )

    def test_every_hook_script_is_named_in_the_readme(self) -> None:
        body = self.README.read_text(encoding="utf-8")
        for _event, script in EXPECTED_HOOKS:
            self.assertTrue(
                script in body, f"{script} is installed but never documented"
            )

    def test_codex_manual_commands_quote_home_paths(self) -> None:
        snippet = json.loads(self.CODEX_SNIPPET.read_text(encoding="utf-8"))
        commands = [
            hook["command"]
            for groups in snippet["hooks"].values()
            for group in groups
            for hook in group["hooks"]
        ]
        self.assertTrue(commands)
        for command in commands:
            arguments = shlex.split(command)
            self.assertEqual(arguments[0], "bash", command)
            self.assertTrue(arguments[1].endswith(".sh"), command)

    def test_codex_toml_commands_quote_home_paths(self) -> None:
        toml_commands = [
            line.strip()
            for line in self.CODEX_README.read_text(encoding="utf-8").splitlines()
            if line.strip().startswith("command =") and ".codex/hooks/" in line
        ]
        self.assertEqual(len(toml_commands), len(BINDING_CODEX_HOOKS))
        for line in toml_commands:
            self.assertTrue(line.startswith('command = "bash \''), line)
            self.assertTrue(line.endswith(".sh'\""), line)

    def test_the_absorbed_files_are_documented_too(self) -> None:
        """A capability that ships and is written down nowhere is a capability
        nobody turns on."""
        body = self.README.read_text(encoding="utf-8")
        self.assertIn("sync-agent-hooks.py", body)


README_BLOCK = re.compile(r"```bash\n(STAGED=.*?)```", re.DOTALL)


class ByHandBlocksStopAtTheFirstFailure(unittest.TestCase):
    """The README's by-hand blocks are pasted into a shell. A step that
    fails must end the block: with `mktemp -d` failing, `$STAGED` is empty,
    and the lines after it would copy from `/claude-code/.` into the user's
    hooks directory — or, before `--stage ""` was refused, install."""

    README = HOOKS / "README.md"

    def blocks(self) -> "list[str]":
        found = README_BLOCK.findall(self.README.read_text(encoding="utf-8"))
        self.assertEqual(len(found), 2, "the global and the per-project block")
        return [block.replace("/path/to/velesdb", str(REPO)) for block in found]

    def run_block(self, block: str, tmp: Path, path: str) -> "subprocess.CompletedProcess[str]":
        home, project = tmp / "home", tmp / "project"
        home.mkdir()
        project.mkdir()
        env = dict(os.environ, HOME=str(home), PATH=path)
        env.pop("CODEX_HOME", None)
        return subprocess.run(
            ["bash", "-c", block],
            capture_output=True,
            text=True,
            env=env,
            cwd=project,
            check=False,
        )

    def test_the_by_hand_install_copies_a_staged_tree(self) -> None:
        """The host directories hold no `lib/common.sh`: it is composed when
        a tree is staged. A `cp` out of the source therefore installs hooks
        that cannot start, so every documented copy reads a staged tree."""
        body = self.README.read_text(encoding="utf-8")
        copies = [
            line
            for line in body.splitlines()
            if line.strip().startswith("cp ") and "hooks/velesdb-memory" in line
        ]
        self.assertEqual(len(copies), 2, "the global and the per-project copy")
        for line in copies:
            self.assertIn('"$STAGED/claude-code/', line)
            self.assertNotIn("integrations/agent-hooks/", line)

    def test_the_by_hand_install_stages_into_a_new_directory_each_time(self) -> None:
        """`--stage` builds a new tree and replaces nothing, so a fixed
        staging path fails the second time the instructions are followed."""
        body = self.README.read_text(encoding="utf-8")
        self.assertNotIn("/tmp/velesdb-hooks", body)
        self.assertEqual(body.count('STAGED="$(mktemp -d)"'), 2)
        self.assertNotIn("/tmp/hooks", load_installer().__doc__)
        self.assertIn('--stage "$(mktemp -d)"', load_installer().__doc__)

    def test_a_failed_mktemp_ends_the_block_with_nothing_written(self) -> None:
        for block in self.blocks():
            with self.subTest(block=block.splitlines()[2]), tempfile.TemporaryDirectory() as tmp:
                stubs = Path(tmp) / "stubs"
                stubs.mkdir()
                (stubs / "mktemp").write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
                (stubs / "mktemp").chmod(0o755)

                result = self.run_block(
                    block, Path(tmp), f"{stubs}{os.pathsep}{os.environ['PATH']}"
                )

                self.assertNotEqual(result.returncode, 0, result.stdout)
                self.assertEqual(tree_of(Path(tmp) / "home"), [])
                self.assertEqual(tree_of(Path(tmp) / "project"), [])

    def test_the_block_as_written_lays_the_hooks_down(self) -> None:
        """The same block, nothing failing: the control for the test above."""
        for block in self.blocks():
            with self.subTest(block=block.splitlines()[2]), tempfile.TemporaryDirectory() as tmp:
                result = self.run_block(block, Path(tmp), os.environ["PATH"])

                self.assertEqual(result.returncode, 0, result.stderr)
                laid = tree_of(Path(tmp) / "home") + tree_of(Path(tmp) / "project")
                self.assertIn(".claude/hooks/velesdb-memory/lib/common.sh", laid)


if __name__ == "__main__":
    unittest.main()
