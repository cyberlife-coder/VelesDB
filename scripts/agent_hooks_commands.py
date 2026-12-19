"""The command the installer writes for a hook script, and its inverse.

The command half of `agent_hooks_registry.is_ours`. A hook command is ours
if and only if it is byte-identical to a command an installer writer
produced for a file directly in our tree. Every writer has produced one
form (`WRITTEN`, with the releases that wrote it): `bash`, a space, and the
script's path quoted by `shlex.quote` (`written_command`). The reader is
that writer read backwards (`written_script`), and nothing else: no shell
is parsed, so no shell construct (a heredoc, a line continuation, an
array, a function body, a brace or an empty expansion) can make a user's
handler ours. Any other command, however close (an option added, another
quoting, `~` or `$HOME` for the home directory, a second command), is not
ours: an uninstall leaves it in place and names it, and its files are
never removed for it.

It ships beside the installer, as the registry half does (`BUNDLED_RESOURCES`).
"""

from __future__ import annotations

import os
import shlex
from pathlib import Path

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
