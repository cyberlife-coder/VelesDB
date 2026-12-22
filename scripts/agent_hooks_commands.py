"""The commands that are ours: what an installer writes for a hook script,
and what the documentation says to write by hand.

The command half of `agent_hooks_registry.is_ours`. A hook command is ours
if and only if it is byte-identical to a command an installer wrote, or a
release's by-hand instructions gave, for a file directly in our tree.

* Every writer has produced one form (`WRITTEN`, with the releases that
  wrote it): `bash`, a space, and the script's path quoted by
  `shlex.quote` (`written_command`), read backwards by `written_script`.
* The by-hand instructions gave three (`documented_commands`), each for the
  client's hook scripts only (`documented_script`).

No shell is parsed, so no shell construct (a heredoc, a line continuation,
an array, a function body, a brace or an empty expansion) can make a user's
handler ours. Any other command, however close (an option added, another
quoting, `~` for the home directory, a second command), is not ours: an
install and an uninstall leave it in place, and its files are never removed
for it. One that names our tree (`names_tree`, the one test of it) is named
by every mode, and fails `--check --strict`.

It ships beside the installer, as the registry half does (`BUNDLED_RESOURCES`).
"""

from __future__ import annotations

import contextlib
import os
import re
import shlex
from pathlib import Path
from typing import Iterable

#: Every form an installer writer has produced, with the releases that wrote
#: it: each release's own `command_for` (`git show <tag>:scripts/...`; the
#: test that runs them also checks every tag that ships the installer is
#: listed). This version writes the same form.
WRITTEN = (
    (
        "bash <the script's path, quoted by shlex.quote>",
        (
            "v5.0.0", "v5.1.0", "v5.2.0", "v6.0.0", "v7.0.0", "v7.1.0", "v8.0.0", "v8.1.0", "v8.2.0",
            "velesdb-memory-v0.12.0", "velesdb-memory-v0.14.0", "velesdb-memory-v0.14.1", "velesdb-memory-v0.14.2",
            "velesdb-memory-v0.15.0", "velesdb-memory-v0.16.0", "velesdb-memory-v0.17.0", "velesdb-memory-v0.17.1",
        ),
    ),
)

_PROGRAM = "bash "

#: Devin's tree under HOME, as its hand-install snippet spells it.
_DEVIN_TREE = ".config/devin/hooks/velesdb-memory"

#: A path every shell reads as itself when it is not quoted.
_BARE = re.compile(r"[\w@%+=:,./-]+")

#: A character that carries a file name on: beside one, a tree's path is
#: part of another path.
_NAME = r"[\w.+~@%-]"

#: The variables that move a client's root (`agent_hooks_registry.client_root`).
ROOT_VARIABLES = ("CODEX_HOME", "DEVIN_CONFIG_HOME")


def written_command(tree: Path, script: str) -> str:
    """The command the installer writes for SCRIPT, a file directly in TREE."""
    return _PROGRAM + shlex.quote(str(tree / script))


def written_script(command: object, tree: Path) -> "str | None":
    """The file directly in TREE that COMMAND is the written command of,
    byte for byte (`written_command`, read backwards); `None` for any
    other command."""
    if not isinstance(command, str) or not command.startswith(_PROGRAM):
        return None
    quoted = command[len(_PROGRAM):]
    path = quoted[1:-1].replace("'\"'\"'", "'") if len(quoted) > 1 and quoted[0] == quoted[-1] == "'" else quoted
    folder, name = os.path.split(path)
    if folder != str(tree) or name in ("", ".", ".."):
        return None
    return name if written_command(tree, name) == command else None


def documented_commands(tree: Path, script: str) -> "list[str]":
    """Each command a release's by-hand instructions gave for SCRIPT in TREE.

    Literal templates, off the release tags (the test that reads every tag's
    documents checks none is missing). Each is given only where a shell
    reads its path as SCRIPT's: a HOME holding a space, or a quote, does not
    make an unquoted, or a quoted, one ours.
    """
    path = str(tree / script)
    found = []
    if _BARE.fullmatch(path):
        # Claude Code and Codex up to v4.2.0, Windsurf up to v8.0.0.
        found.append(f"bash {path}")
    if "'" not in path:
        # Claude Code and Codex from v5.0.0, Windsurf from v8.1.0.
        found.append(f"bash '{path}'")
    if tree == Path.home() / _DEVIN_TREE:
        # devin/hooks.v1.json, from v8.2.0.
        found.append(f'bash "$HOME/{_DEVIN_TREE}/{script}"')
    return found


def documented_script(command: object, tree: Path, scripts: "Iterable[str]") -> "str | None":
    """The one of SCRIPTS (a client's hook scripts, the only ones the
    by-hand instructions name) that COMMAND is a documented command of,
    byte for byte; `None` for any other command."""
    return next((script for script in scripts if command in documented_commands(tree, script)), None)


def names_tree(command: object, tree: Path) -> bool:
    """Whether COMMAND names TREE: it holds, quotes aside and with or
    without its backslashes, a spelling of TREE's path (`_spellings`) that
    starts and ends where a path does (no `_NAME` on either side, and no
    `}` before it: `${ROOT}/a` is not `/a`)."""
    return isinstance(command, str) and any(_holds(command, _spellings(tree), aside) for aside in ("'\"", "'\"\\"))


def _spellings(tree: Path) -> "list[str]":
    """TREE's path: absolute, or from the home directory (`~`, `$HOME`) or
    the directory a client's variable (`ROOT_VARIABLES`) is set to, a
    variable's name in braces or not. A variable set to the home directory
    of a user there is not (`~nobody-here/x`) gives none: it is read for
    every client, and stops only the one whose root it moves."""
    starts = {"~": Path.home(), "$HOME": Path.home(), "${HOME}": Path.home()}
    for name in filter(os.environ.get, ROOT_VARIABLES):
        with contextlib.suppress(RuntimeError):
            starts[f"${name}"] = starts[f"${{{name}}}"] = Path(os.environ[name]).expanduser()
    below = [f"{start}/{tree.relative_to(root).as_posix()}" for start, root in starts.items() if root in tree.parents]
    return [str(tree), tree.as_posix(), *below]


def _holds(command: str, paths: "list[str]", aside: str) -> bool:
    """Whether COMMAND holds one of PATHS whole, the characters ASIDE dropped from both."""
    drop = str.maketrans("", "", aside)
    spelled = "|".join(re.escape(path.translate(drop)) for path in paths)
    return re.search(rf"(?<!}})(?<!{_NAME})(?:{spelled})(?!{_NAME})", command.translate(drop)) is not None
