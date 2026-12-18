"""A handler is ours when its command executes a file of our installed tree.

The program a command runs — past `VAR=value` (and `env`) prefixes, and for
a known interpreter (sh, bash, zsh, python, python3, node) the script it is
handed, a shell's `-c` string read the same way (an option cluster that
holds `c`, such as `-lc` or `-ec`, is `-c`; after `-s` the shell reads
standard input and the next words are its arguments, so no file is
executed) — is normalised as the
shell would find it (quotes, `~`, `$HOME`, `${HOME}`, `..`, a symlink) and
must resolve into the tree. A path that is only passed as an argument is
never ours: the user's handler that reads `<tree>/my-notes.json` stays
registered, and so does the file. One parse serves `is_ours`,
`registered_scripts`, `--check` and `--uninstall`, so what an uninstall
removes and what it says agree in both directions.
"""

from __future__ import annotations

import json
import sys
import unittest

from scripts.tests.test_sync_agent_hooks_rollback import _Run

#: Commands that execute old.sh (or sub/old.sh) of the codex tree, however
#: spelled; `{tree}` and `{home}` are filled in.
EXECUTED = {
    "plain": ("bash {tree}/old.sh", "old.sh"),
    "env prefix": ("VELESDB_X=1 bash {tree}/old.sh", "old.sh"),
    "env program": ("env VELESDB_X=1 bash {tree}/old.sh", "old.sh"),
    "quoted": ("bash '{tree}/old.sh' --verbose", "old.sh"),
    "tilde": ("bash ~/.codex/hooks/velesdb-memory/old.sh", "old.sh"),
    "$HOME": ('bash "$HOME/.codex/hooks/velesdb-memory/old.sh"', "old.sh"),
    "${HOME}": ("bash ${{HOME}}/.codex/hooks/velesdb-memory/old.sh", "old.sh"),
    "dotdot": ("bash {tree}/../velesdb-memory/old.sh", "old.sh"),
    "double slash": ("bash {tree}//old.sh", "old.sh"),
    "subdirectory": ("bash {tree}/sub/old.sh", "sub/old.sh"),
    "symlink": ("bash {home}/link/old.sh", "old.sh"),
    "bash -c": ("bash -c '{tree}/old.sh'", "old.sh"),
    "bash -c bash": ("bash -c 'bash {tree}/old.sh'", "old.sh"),
    "bash -lc": ("bash -lc 'bash {tree}/old.sh'", "old.sh"),
    "sh -ec": ("sh -ec 'bash {tree}/old.sh'", "old.sh"),
    "bash -eo pipefail": ("bash -eo pipefail {tree}/old.sh", "old.sh"),
    "bash -e": ("bash -e {tree}/old.sh", "old.sh"),
    "and list": ("bash {tree}/old.sh && echo done", "old.sh"),
    "second command": ("echo start; bash {tree}/old.sh", "old.sh"),
    "direct": ("{tree}/old.sh", "old.sh"),
    "python": ("python3 {tree}/old.sh", "old.sh"),
}

#: Commands that name a file of the tree without executing it.
NAMED_ONLY = {
    "an argument": "python3 {home}/bin/notify.py --state {tree}/old.sh",
    "cat": "cat {tree}/old.sh",
    "a redirection": "bash {home}/bin/log.sh > {tree}/old.sh",
    "python -m": "python3 -m tool {tree}/old.sh",
    "python -c": "python3 -c 'print(1)' {tree}/old.sh",
    "python -c, the tree's path as its code": "python3 -c {tree}/old.sh",
    "relative": "bash velesdb-memory/old.sh",
    "bash -s": "bash -s {tree}/old.sh",
    "bash -es": "bash -es {tree}/old.sh < {home}/bin/run.sh",
    "bash -lc's $0": "bash -lc 'echo hi' {tree}/old.sh",
}


class _Ours(_Run):
    def hook(self, command: str) -> dict:
        return {"type": "command", "command": command.format(tree=self.tree, home=self.home)}

    def registry_module(self):
        return sys.modules["agent_hooks_registry"]


class ExecutedFromTheTreeIsOurs(_Ours):
    def test_every_spelling_of_an_executed_file_is_ours_and_names_it(self) -> None:
        (self.home / "link").symlink_to(self.tree)
        for name, (command, script) in EXECUTED.items():
            with self.subTest(name=name):
                hook = self.hook(command)
                document = {"hooks": {"Notification": [{"hooks": [hook]}]}}
                self.assertTrue(self.registry_module().is_ours(hook, "codex"), hook["command"])
                self.assertEqual(self.registry_module().registered_scripts(document, "codex"), {script})

    def test_a_file_only_named_is_never_ours(self) -> None:
        for name, command in NAMED_ONLY.items():
            with self.subTest(name=name):
                hook = self.hook(command)
                document = {"hooks": {"Notification": [{"hooks": [hook]}]}}
                self.assertFalse(self.registry_module().is_ours(hook, "codex"), hook["command"])
                self.assertEqual(self.registry_module().registered_scripts(document, "codex"), set())

    def test_an_uninstall_removes_every_spelling_and_says_ours(self) -> None:
        for name in ("tilde", "$HOME", "${HOME}", "dotdot", "symlink"):
            with self.subTest(name=name):
                self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
                link = self.home / "link"
                if not link.is_symlink():
                    link.symlink_to(self.tree)
                (self.tree / "old.sh").write_text("#!/bin/sh\n", encoding="utf-8")
                self.add_handler(EXECUTED[name][0])

                code, out, err = self.main("--uninstall", "--client", "codex")

                self.assertEqual(code, 0, out + err)
                self.assertIn(f"  removed old.sh from {self.tree}: not shipped by this repository, registered as ours\n", out)
                self.assertFalse((self.tree / "old.sh").exists())
                self.assertNotIn("Notification", json.loads(self.registry.read_text(encoding="utf-8")).get("hooks", {}))

    def add_handler(self, command: str) -> None:
        document = json.loads(self.registry.read_text(encoding="utf-8"))
        document["hooks"]["Notification"] = [{"hooks": [self.hook(command)]}]
        self.registry.write_text(json.dumps(document), encoding="utf-8")


class AUserFileNamedAsAnArgumentIsKept(_Ours):
    """The reviewer's case: a handler of the user's own reads a file they keep in our tree."""

    def setUp(self) -> None:
        super().setUp()
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        (self.tree / "my-notes.json").write_text('{"mine": true}\n', encoding="utf-8")
        document = json.loads(self.registry.read_text(encoding="utf-8"))
        command = f"python3 {self.home}/bin/notify.py --state {self.tree}/my-notes.json"
        document["hooks"]["Notification"] = [{"hooks": [{"type": "command", "command": command}]}]
        self.registry.write_text(json.dumps(document), encoding="utf-8")

    def test_an_uninstall_keeps_the_handler_and_the_file_and_names_it(self) -> None:
        code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        self.assertTrue((self.tree / "my-notes.json").exists())
        self.assertIn("Notification", json.loads(self.registry.read_text(encoding="utf-8"))["hooks"])
        self.assertIn(
            f"  left my-notes.json in {self.tree}: not shipped by this repository, not registered as ours\n", out
        )
        self.assertNotIn("removed my-notes.json", out)

    def test_check_does_not_count_the_user_s_handler_as_ours(self) -> None:
        code, out, err = self.main("--check", "--client", "codex")

        self.assertIn("  my-notes.json: unexpected (installed, not shipped by this repository)\n", out)
        self.assertNotIn("unexpected registry state", out)
        self.assertEqual(code, 1, out + err)


if __name__ == "__main__":
    unittest.main()
