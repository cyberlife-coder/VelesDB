"""A handler is ours if and only if its command is one an installer wrote
or a release's by-hand instructions gave.

The installer writes `bash <path>`, the path of a file directly in the
client's tree quoted by `shlex.quote` (test_sync_agent_hooks_written holds
every writer to it); the by-hand spellings are held by
test_sync_agent_hooks_by_hand, for the client's hook scripts alone. Only
those commands, byte for byte, are ours: what the written one names is the
file an uninstall removes as "registered as ours". Every other spelling of
a command that runs or names a file of the tree (an option, a prefix,
another quoting, `~` or `$HOME`, a symlink, a second command, a path only
passed as an argument) is the user's: an uninstall leaves the
handler and the file, and names both. One reading serves `is_ours`,
`registered_scripts`, `--check` and `--uninstall`, so what an uninstall
removes and what it says agree in both directions.
"""

from __future__ import annotations

import json
import sys
import unittest

from scripts.tests.test_sync_agent_hooks_rollback import _Run

#: Commands that run or name old.sh of the codex tree, none the one the
#: installer writes; `{tree}` and `{home}` are filled in.
THEIRS = {
    "env prefix": "VELESDB_X=1 bash {tree}/old.sh",
    "env program": "env VELESDB_X=1 bash {tree}/old.sh",
    "quoted": "bash '{tree}/old.sh' --verbose",
    "tilde": "bash ~/.codex/hooks/velesdb-memory/old.sh",
    "$HOME": 'bash "$HOME/.codex/hooks/velesdb-memory/old.sh"',
    "${HOME}": "bash ${{HOME}}/.codex/hooks/velesdb-memory/old.sh",
    "dotdot": "bash {tree}/../velesdb-memory/old.sh",
    "double slash": "bash {tree}//old.sh",
    "subdirectory": "bash {tree}/sub/old.sh",
    "symlink": "bash {home}/link/old.sh",
    "bash -c": "bash -c '{tree}/old.sh'",
    "bash -e": "bash -e {tree}/old.sh",
    "and list": "bash {tree}/old.sh && echo done",
    "second command": "echo start; bash {tree}/old.sh",
    "direct": "{tree}/old.sh",
    "python": "python3 {tree}/old.sh",
    "an argument": "python3 {home}/bin/notify.py --state {tree}/old.sh",
    "a redirection": "bash {home}/bin/log.sh > {tree}/old.sh",
}
LEFT = "  left a handler under Notification in {registry}: it names {tree}, and is not a command this installer writes\n"


class _Ours(_Run):
    def hook(self, command: str) -> dict:
        return {"type": "command", "command": command.format(tree=self.tree, home=self.home)}

    def registry_module(self):
        return sys.modules["agent_hooks_registry"]

    def add_handler(self, command: str) -> None:
        document = json.loads(self.registry.read_text(encoding="utf-8"))
        document["hooks"]["Notification"] = [{"hooks": [self.hook(command)]}]
        self.registry.write_text(json.dumps(document), encoding="utf-8")


class OnlyTheWrittenCommandIsOurs(_Ours):
    def test_the_written_command_is_ours_and_names_its_file(self) -> None:
        hook = {"type": "command", "command": self.registry_module().command_for("old.sh", "codex")}
        document = {"hooks": {"Notification": [{"hooks": [hook]}]}}
        self.assertEqual(hook["command"], f"bash {self.tree}/old.sh")
        self.assertTrue(self.registry_module().is_ours(hook, "codex"))
        self.assertEqual(self.registry_module().registered_scripts(document, "codex"), {"old.sh"})

    def test_every_other_spelling_is_the_user_s(self) -> None:
        for name, command in THEIRS.items():
            with self.subTest(name=name):
                hook = self.hook(command)
                document = {"hooks": {"Notification": [{"hooks": [hook]}]}}
                self.assertFalse(self.registry_module().is_ours(hook, "codex"), hook["command"])
                self.assertEqual(self.registry_module().registered_scripts(document, "codex"), set())

    def test_an_uninstall_removes_the_file_the_written_command_ran(self) -> None:
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        (self.tree / "old.sh").write_text("#!/bin/sh\n", encoding="utf-8")
        self.add_handler("bash {tree}/old.sh")

        code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        self.assertIn(f"  removed old.sh from {self.tree}: not shipped by this repository, registered as ours\n", out)
        self.assertFalse((self.tree / "old.sh").exists())
        self.assertNotIn("Notification", json.loads(self.registry.read_text(encoding="utf-8")).get("hooks", {}))

    def test_an_uninstall_keeps_every_other_spelling_and_its_file_and_names_both(self) -> None:
        for name in ("tilde", "$HOME", "${HOME}", "dotdot", "env prefix", "and list"):
            with self.subTest(name=name):
                self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
                (self.tree / "old.sh").write_text("#!/bin/sh\n", encoding="utf-8")
                self.add_handler(THEIRS[name])

                code, out, err = self.main("--uninstall", "--client", "codex")

                self.assertEqual(code, 0, out + err)
                self.assertIn(f"  left old.sh in {self.tree}: not shipped by this repository, not registered as ours\n",
                              out)
                self.assertIn(LEFT.format(registry=self.registry, tree=self.tree), out)
                self.assertTrue((self.tree / "old.sh").exists())
                kept = json.loads(self.registry.read_text(encoding="utf-8"))["hooks"]["Notification"]
                self.assertEqual(kept, [{"hooks": [self.hook(THEIRS[name])]}])
                (self.tree / "old.sh").unlink()


class AUserFileNamedAsAnArgumentIsKept(_Ours):
    """The reviewer's case: a handler of the user's own reads a file they keep in our tree."""

    def setUp(self) -> None:
        super().setUp()
        self.assertEqual(self.main("--install", "--client", "codex")[0], 0)
        (self.tree / "my-notes.json").write_text('{"mine": true}\n', encoding="utf-8")
        self.add_handler(f"python3 {self.home}/bin/notify.py --state {self.tree}/my-notes.json")

    def test_an_uninstall_keeps_the_handler_and_the_file_and_names_them(self) -> None:
        code, out, err = self.main("--uninstall", "--client", "codex")

        self.assertEqual(code, 0, out + err)
        self.assertTrue((self.tree / "my-notes.json").exists())
        self.assertIn("Notification", json.loads(self.registry.read_text(encoding="utf-8"))["hooks"])
        self.assertIn(
            f"  left my-notes.json in {self.tree}: not shipped by this repository, not registered as ours\n", out
        )
        self.assertIn(LEFT.format(registry=self.registry, tree=self.tree), out)
        self.assertNotIn("removed my-notes.json", out)

    def test_check_does_not_count_the_user_s_handler_as_ours(self) -> None:
        code, out, err = self.main("--check", "--client", "codex")

        self.assertIn("  my-notes.json: unexpected (installed, not shipped by this repository)\n", out)
        self.assertNotIn("unexpected registry state", out)
        self.assertEqual(code, 1, out + err)


if __name__ == "__main__":
    unittest.main()
