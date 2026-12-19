"""A command is read as the shell reads it, and as the installer writes it.

`agent_hooks_commands.words` splits a command the way the shell does: an
operator (`;`, `&&`, `|`, `(`, a newline) comes from the operator
characters themselves, never from a word's text, so a quoted `';'`,
`'&&'`, `'|'` or `'('` and an empty `''` are words, and a command holding
one is never split there. `~`, `$NAME` and `${NAME}` are expanded where the
shell expands them (unquoted; `$` inside double quotes too), never inside
single quotes. A command whose words cannot be known without running it
(an unterminated quote, a command substitution) names no file.

The reader is the inverse of the writer (`command_for`, which quotes with
`shlex.quote`): every command the installer writes for any client is read
back as ours, naming its script, whatever HOME holds (`$USER`, `${HOME}`,
a quote, a space, `~`), so a second install finds its own entries and adds
none.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import unittest
from unittest import mock

from scripts.tests.test_sync_agent_hooks_rollback import _Run


def _commands():
    return sys.modules["agent_hooks_commands"]


def _registry():
    return sys.modules["agent_hooks_registry"]


#: Each command and its words: (True, operator) or (False, word).
WORDS = {
    "a ';' b": [(False, "a"), (False, ";"), (False, "b")],
    "a '' b": [(False, "a"), (False, ""), (False, "b")],
    'a "" b': [(False, "a"), (False, ""), (False, "b")],
    "a '&&' '|' '(' b": [(False, "a"), (False, "&&"), (False, "|"), (False, "("), (False, "b")],
    "a;b && c|d": [(False, "a"), (True, ";"), (False, "b"), (True, "&&"), (False, "c"), (True, "|"), (False, "d")],
    "a\nb": [(False, "a"), (True, ";"), (False, "b")],
    "a#b c # d": [(False, "a#b"), (False, "c")],
    "a\\;b": [(False, "a;b")],
    "a 'x'\"y\"z": [(False, "a"), (False, "xyz")],
    'a "\\$x \\q"': [(False, "a"), (False, "$x \\q")],
    "a > f b": [(False, "a"), (True, ">"), (False, "f"), (False, "b")],
    "a '$HOME' \"$HOME\" $HOME ${HOME} ~ '~'": [
        (False, "a"), (False, "$HOME"), (False, "/h"), (False, "/h"), (False, "/h"), (False, "/h"), (False, "~"),
    ],
    "a $UNSET_FOR_THIS_TEST": [(False, "a"), (False, "$UNSET_FOR_THIS_TEST")],
}
UNREADABLE = ("a 'b", 'a "b', "a $(b)", "a `b`", 'a "$(b)"', "a ${HOME:-x}", "a $1", "a $SPACED")


class TheShellsWords(unittest.TestCase):
    def test_each_command_splits_into_the_words_the_shell_gives(self) -> None:
        with mock.patch.dict(os.environ, {"HOME": "/h", "SPACED": "x y"}):
            os.environ.pop("UNSET_FOR_THIS_TEST", None)
            for command, found in WORDS.items():
                with self.subTest(command=command):
                    self.assertEqual(_commands().words(command), found)
            for command in UNREADABLE:
                with self.subTest(command=command):
                    self.assertIsNone(_commands().words(command))
                    self.assertEqual(_commands().executed_files(command), [])


#: Commands a user may register that run their own script, the tree's file
#: only an argument: a quoted operator or an empty word splits nothing.
USERS = (
    "{U}/u.sh '' {T}/t.sh", '{U}/u.sh "" {T}/t.sh', "bash {U}/u.sh '' {T}/t.sh", "{U}/u.sh ';' {T}/t.sh",
    "{U}/u.sh '&&' {T}/t.sh", "{U}/u.sh '|' {T}/t.sh", "{U}/u.sh '(' {T}/t.sh", "{U}/u.sh --hook '' --then {T}/t.sh",
    "bash -c \"{U}/u.sh '' {T}/t.sh\"", "python3 {U}/u.py '' {T}/t.py", "node {U}/u.js '' {T}/t.js",
)
#: And commands of ours spelled with what a shell splits at.
OURS = ("{U}/u.sh ; {T}/t.sh", "{U}/u.sh && {T}/t.sh", "false || {T}/t.sh", "({T}/t.sh)", "{U}/u.sh\n{T}/t.sh")


class AQuotedOperatorOrAnEmptyWordIsAWord(_Run):
    def setUp(self) -> None:
        super().setUp()
        self.user = self.home / "user"
        self.log = self.home / "log"
        for directory, name in ((self.tree, "t"), (self.user, "u")):
            directory.mkdir(parents=True, exist_ok=True)
            for suffix, body in (("sh", f"echo {name} >> {self.log}\n"),
                                 ("py", f"open({str(self.log)!r}, 'a').write('{name}\\n')\n"),
                                 ("js", f"require('fs').appendFileSync({str(self.log)!r}, '{name}\\n')\n")):
                (directory / f"{name}.{suffix}").write_text(body, encoding="utf-8")
                os.chmod(directory / f"{name}.{suffix}", 0o755)

    def fill(self, form: str) -> str:
        return form.format(T=self.tree, U=self.user)

    def ran(self, command: str) -> "set[str]":
        self.log.unlink(missing_ok=True)
        subprocess.run(["bash", "-c", command], stdin=subprocess.DEVNULL, capture_output=True, cwd=self.home,
                       env=dict(os.environ, HOME=str(self.home)), timeout=10, check=False)
        return set(self.log.read_text(encoding="utf-8").split()) if self.log.exists() else set()

    def test_the_user_s_command_is_not_ours(self) -> None:
        for form in USERS:
            with self.subTest(form=form):
                self.assertFalse(_registry().is_ours({"command": self.fill(form)}, "codex"))

    def test_and_the_shell_agrees_where_it_is_installed(self) -> None:
        for form in USERS + OURS:
            interpreter = "node" if ".js" in form else "python3" if ".py" in form else "bash"
            if shutil.which(interpreter) is None:
                continue
            with self.subTest(form=form):
                command = self.fill(form)
                ours, ran = _registry().is_ours({"command": command}, "codex"), self.ran(command)
                self.assertEqual("t" in ran, ours, ran)

    def test_an_uninstall_keeps_them_registered(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        document = json.loads(self.registry.read_text(encoding="utf-8"))
        event = next(iter(document["hooks"]))
        stop = "~/.codex/hooks/velesdb-memory/stop.sh"
        theirs = [f"~/u.sh '' {stop}", f"~/u.sh ';' {stop}", f"~/u.sh '&&' {stop}"]
        document["hooks"][event].append({"hooks": [{"type": "command", "command": command} for command in theirs]})
        self.registry.write_text(json.dumps(document), encoding="utf-8")

        code, _out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 0, err)
        kept = json.loads(self.registry.read_text(encoding="utf-8"))["hooks"][event]
        self.assertEqual([hook["command"] for group in kept for hook in group["hooks"]], theirs)


#: HOMEs the writer quotes, each read back as written.
HOMES = ("plain", "with space", "it's", 'a"b', "x;y", "émoji-é", "a*b", "-dash", "-", "--", ";", "&&", "a$USER",
         "a${HOME}b", "~x", "a\\b", "a`b`", "tab\tx", "-c", "-O x")


class TheReaderIsTheWritersInverse(_Run):
    def test_every_command_written_for_any_home_is_read_back_as_ours(self) -> None:
        registry = _registry()
        for name in HOMES:
            home = self.home / "homes" / name
            home.mkdir(parents=True)
            with self.subTest(home=name), mock.patch.dict(os.environ, {"HOME": str(home), "USER": "someone"}):
                for client in registry.HOST_DIRS:
                    for event, script in registry.hooks_for(client):
                        handler = registry.handler_for(event, script, client)
                        document = {"hooks": {event: [handler] if client == "windsurf" else [{"hooks": [handler]}]}}
                        self.assertTrue(registry.is_ours(handler, client), handler["command"])
                        self.assertEqual(registry.registered_scripts(document, client), {script})

    def test_a_second_install_under_such_a_home_adds_no_entry(self) -> None:
        for name in ("a$USER", "a${HOME}b"):
            home = self.home / "homes" / name
            home.mkdir(parents=True)
            with self.subTest(home=name), mock.patch.dict(os.environ, {"HOME": str(home), "USER": "someone"}):
                registry = home / ".codex" / "hooks.json"
                self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
                first = registry.read_text(encoding="utf-8")
                code, _out, err = self.main("--install", "--client", "codex")

                self.assertEqual(code, 0, err)
                self.assertEqual(registry.read_text(encoding="utf-8"), first)
                self.assertEqual(self.main("--check", "--strict", "--client", "codex")[0], 0)


if __name__ == "__main__":
    unittest.main()
