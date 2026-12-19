"""A handler is ours when its command executes a file of our installed tree.

The program a command runs — past `VAR=value` (and `env`) prefixes, and for
a known interpreter (sh, dash, bash, zsh, python, python3, node, each
read with its own option table: test_sync_agent_hooks_shells) the script
it is handed, a shell's `-c` string read the same way (an option cluster that
holds `c`, such as `-lc` or `-ec`, is `-c`; after `-s` the shell reads
standard input and the next words are its arguments, so no file is
executed) — is read as its program receives it (quotes removed; `~`,
`$HOME` and `${HOME}` expanded where the shell expands them, never inside
single quotes: test_sync_agent_hooks_words) and must resolve into the tree
(`..`, a symlink). A path that is only passed as an argument is
never ours: the user's handler that reads `<tree>/my-notes.json` stays
registered, and so does the file. One parse serves `is_ours`,
`registered_scripts`, `--check` and `--uninstall`, so what an uninstall
removes and what it says agree in both directions.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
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
    "bash --norc": ("bash --norc {tree}/old.sh", "old.sh"),
    "bash --": ("bash -- {tree}/old.sh", "old.sh"),
    "bash -O": ("bash -O extglob {tree}/old.sh", "old.sh"),
    "python3 -I": ("python3 -I {tree}/old.sh", "old.sh"),
    "python3 -Wignore": ("python3 -Wignore {tree}/old.sh", "old.sh"),
    "node --require=": ("node --require={home}/bin/pre.js {tree}/old.sh", "old.sh"),
    "bash --rcfile, then the script": ("bash --rcfile {home}/bin/rc {tree}/old.sh", "old.sh"),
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
    "bash --rcfile": "bash --rcfile {tree}/old.sh {home}/bin/run.sh",
    "bash --init-file": "bash --init-file {tree}/old.sh {home}/bin/run.sh",
    "node --env-file": "node --env-file {tree}/old.sh {home}/bin/run.js",
    "node --redirect-warnings": "node --redirect-warnings {tree}/old.sh {home}/bin/run.js",
    "node -r": "node -r {tree}/old.sh {home}/bin/run.js",
    "node --require": "node --require {tree}/old.sh {home}/bin/run.js",
    "node --import": "node --import {tree}/old.sh {home}/bin/run.js",
    "node --loader": "node --loader {tree}/old.sh {home}/bin/run.js",
    "node --title": "node --title {tree}/old.sh {home}/bin/run.js",
    "an unknown option": "bash --unknown {tree}/old.sh",
    "an unknown letter": "bash -n {tree}/old.sh",
    "python3 -V": "python3 -V {tree}/old.sh",
    "node --version": "node --version {tree}/old.sh",
    "an unknown option with a value": "node --frobnicate=1 {tree}/old.sh",
    "bash -oe, the option's value": "bash -oe {tree}/old.sh {home}/bin/run.sh",
    "bash -co, the option's value": "bash -co {tree}/old.sh {home}/bin/run.sh",
    "python3 - reads standard input": "python3 - {tree}/old.sh",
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


#: Commands run for real (`bash -c`), with `{T}` our codex tree and `{U}` a
#: directory of the user's; `t.*` and `u.*` files there append their name to
#: a log when run. Those `is_ours` must name ours, the rest it must not.
REAL_OURS = (
    "bash -lc '{T}/t.sh'", "bash -ec '{T}/t.sh'", "bash -eo pipefail {T}/t.sh", "bash -o pipefail {T}/t.sh",
    "bash -e {T}/t.sh", "bash -x {T}/t.sh", "bash -O extglob {T}/t.sh", "bash +O extglob {T}/t.sh",
    "bash -- {T}/t.sh", "bash - {T}/t.sh", "bash --norc {T}/t.sh", "sh -c '{T}/t.sh'", "sh -ec '{T}/t.sh'",
    "python3 -I {T}/t.py", "python3 -W ignore {T}/t.py", "python3 -X dev {T}/t.py", "python3 -E -s {T}/t.py",
    "node {T}/t.js", "node --title x {T}/t.js", "node --no-warnings {T}/t.js", "node --require={U}/u.js {T}/t.js",
    "env A=1 bash {T}/t.sh", "A=1 {T}/t.sh", "bash --rcfile {U}/u.rc {T}/t.sh", "bash --init-file {U}/u.rc {T}/t.sh",
)
REAL_NOT_OURS = (
    "bash -s {T}/t.sh", "bash -e {U}/u.sh {T}/t.sh", "bash -s {U}/u.sh < {T}/t.sh", "bash -c -e '{T}/t.sh'",
    "bash -c '{U}/u.sh' {T}/t.sh", "bash --rcfile {T}/t.rc {U}/u.sh", "bash --init-file {T}/t.rc {U}/u.sh",
    "bash -n {T}/t.sh", "bash --unknown {T}/t.sh", "bash {U}/u.sh {T}/t.sh",
    "python3 -c 'import os' {T}/t.py", "python3 -m json.tool {T}/t.py", "python3 -Wignore {U}/u.py {T}/t.py",
    "python3 --check-hash-based-pycs always {U}/u.py", "python3 -V {T}/t.py",
    "node -e '1' {T}/t.js", "node -r {T}/t.js {U}/u.js", "node --env-file {T}/t.env {U}/u.js",
    "node --redirect-warnings {T}/w.log {U}/u.js", "node --version {T}/t.js", "env -i bash {T}/t.sh",
    "bash -oe {T}/t.sh {U}/u.sh", "bash -co {T}/t.sh {U}/u.sh", "python3 - {T}/t.py < {U}/u.py",
    "node --frobnicate=1 {T}/t.js",
)


class WhatTheInterpreterRunsDecides(_Ours):
    """`is_ours` against what bash, python3 and node run for real: a
    handler is ours only when its command runs a file of the tree; one
    with an option the table does not know is not (the safe direction)."""

    def test_a_command_named_ours_runs_a_file_of_the_tree(self) -> None:
        log = self.home / "log"
        tree, user = self._files(log)
        for command in REAL_OURS + REAL_NOT_OURS:
            if command.startswith("node") and shutil.which("node") is None:
                continue
            command = command.format(T="~/.codex/hooks/velesdb-memory", U=user)
            with self.subTest(command=command):
                ran = self._run(command, log)
                ours = self.registry_module().is_ours({"command": command}, "codex")
                self.assertEqual(ours, command in [c.format(T="~/.codex/hooks/velesdb-memory", U=user) for c in REAL_OURS])
                if ours:
                    self.assertTrue(any(name.startswith("t.") for name in ran), f"ours, and ran {ran}")

    def _files(self, log) -> "tuple":
        tree, user = self.tree, self.home / "user"
        for directory, name in ((tree, "t"), (user, "u")):
            directory.mkdir(parents=True, exist_ok=True)
            (directory / f"{name}.sh").write_text(f"echo {name}.sh >> {log}\n", encoding="utf-8")
            (directory / f"{name}.rc").write_text(f"echo {name}.rc >> {log}\n", encoding="utf-8")
            (directory / f"{name}.py").write_text(f"open({str(log)!r}, 'a').write('{name}.py\\n')\n", encoding="utf-8")
            (directory / f"{name}.js").write_text(
                f"require('fs').appendFileSync({str(log)!r}, '{name}.js\\n')\n", encoding="utf-8"
            )
            (directory / f"{name}.env").write_text("A=1\n", encoding="utf-8")
            os.chmod(directory / f"{name}.sh", 0o755)
        return tree, user

    def _run(self, command: str, log) -> "list[str]":
        log.unlink(missing_ok=True)
        subprocess.run(["bash", "-c", command], stdin=subprocess.DEVNULL, capture_output=True, cwd=self.home,
                       env=dict(os.environ, HOME=str(self.home)), timeout=60, check=False)
        return log.read_text(encoding="utf-8").split() if log.exists() else []


if __name__ == "__main__":
    unittest.main()
