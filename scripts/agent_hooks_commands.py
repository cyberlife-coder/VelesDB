"""Which files a hook command executes, as the shell and the interpreter run it.

The command half of `agent_hooks_registry.is_ours`: a handler is ours only
when the file its command executes is a file of our tree, so this module
names, for a command, the files it executes (`executed_files`) and nothing
else. The rule is positive: past `VAR=value` and `env`, the program is the
file executed, and for a known interpreter (`INTERPRETERS`) the script it
is handed, once every option before that script is one that
interpreter's own table knows (`SHELLS` for bash, sh, dash and zsh, one
each; python's; node's), each verified against that interpreter, with
the words it takes and, where the interpreter checks them, the words it
accepts (`-o pipefail`). An option the table does not know, or one after
which no script file runs (`python -m`, `node -e`, `bash -s`,
`--version`), names no file: such a handler is never ours, the
safe direction, and its files are never removed for it. A shell's `-c`
string is a command of its own, read the same way.

It ships beside the installer, as the registry half does (`BUNDLED_RESOURCES`).
"""

from __future__ import annotations

import os
import re
import shlex
from typing import NamedTuple

#: What follows an option: its value words, or, for a shell's `c`, the
#: command string (`STRING`); after `END` (`--`), the script.
STRING, END = "a command string", "the end of the options"


class _Shell(NamedTuple):
    """One shell's options, each verified against that shell: the letters
    that take nothing, alone or run together, after `-` or `+` (`flags`);
    those that take the next word, only last in a cluster, with the words
    each accepts (`valued`: a name the shell refuses runs nothing); and the
    long options with the words they take, read only before any short one
    (`long`). Every shell also reads `c` (a command string, after `-` only)
    and `s` (standard input, so no script file runs: not ours)."""

    flags: "frozenset[str]"
    valued: "dict[str, frozenset[str]]"
    long: "dict[str, int]"


#: `set -o` names every shell here runs a script with; each shell adds its own.
_SET_NAMES = frozenset({"allexport", "errexit", "noglob", "nounset", "verbose", "xtrace"})
_SH = _Shell(frozenset("abeflmpuvxCE"), {"o": _SET_NAMES | {"noclobber"}}, {})
#: One table per shell. bash: `-O`/`+O` take a `shopt` name, and the long
#: options come first. sh and dash: POSIX letters only, no long option.
#: zsh: `-O`/`+O` is a flag (CORRECT_ALL) and `-b` ends the options, so it
#: is not known; zsh reads no bash long option. A letter not in a table
#: (`-n`, `-i`, `-r`, `-t`, `-D`, zsh's `-b`) is not known: not ours.
SHELLS = {
    "bash": _Shell(
        frozenset("abefhklmpuvxBCEHPT"),
        {
            "o": _SET_NAMES | {"noclobber", "pipefail", "posix"},
            "O": frozenset({"extglob", "globstar", "nullglob", "dotglob", "nocaseglob", "failglob", "lastpipe",
                            "inherit_errexit"}),
        },
        {"--login": 0, "--noprofile": 0, "--norc": 0, "--posix": 0, "--noediting": 0, "--verbose": 0,
         "--rcfile": 1, "--init-file": 1},
    ),
    "sh": _SH,
    "dash": _SH,
    "zsh": _Shell(frozenset("efluvxO"), {"o": _SET_NAMES | {"pipefail"}}, {}),
}
#: Python's options: flags (`-I`, `-E`, run together: `-Es`), those that take
#: a value (`-W ignore`, attached: `-Wignore`); `-c` and `-m` run no file,
#: nor do `-h`, `-V` and `--version`, which are not known; `-x` skips the
#: script's first line, and is not known either.
_PYTHON_FLAGS = frozenset("bBdEiIOPqsSuv")
_PYTHON_VALUED = frozenset("WX")
_PYTHON_LONG = {"--check-hash-based-pycs": frozenset({"default", "always", "never"})}
_PYTHON_OPTION = re.compile(
    "-[{flags}]*(?:[{flags}]|(?P<valued>[{valued}])(?P<value>.*))".format(
        flags="".join(sorted(_PYTHON_FLAGS)), valued="".join(sorted(_PYTHON_VALUED))
    ),
    re.S,
)
#: Node's options: those that take a value (`-r x`, `--require=x`), and flags.
_NODE_LONG = {
    "-r": 1, "--require": 1, "--import": 1, "--loader": 1, "--experimental-loader": 1, "--title": 1,
    "--env-file": 1, "--redirect-warnings": 1, "-C": 1, "--conditions": 1,
    "--no-warnings": 0, "--no-deprecation": 0, "--trace-warnings": 0, "--trace-deprecation": 0,
    "--throw-deprecation": 0, "--pending-deprecation": 0, "--enable-source-maps": 0,
    "--preserve-symlinks": 0, "--preserve-symlinks-main": 0, "--abort-on-uncaught-exception": 0,
}
INTERPRETERS = frozenset(SHELLS) | {"python", "python3", "node"}
_ASSIGNMENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*=")


def executed_files(command: str) -> "list[str]":
    """The file each simple command of COMMAND executes, as written: past
    `VAR=value` and `env`, the program, or a known interpreter's script
    (`INTERPRETERS`). A simple command whose file cannot be named for sure
    names none."""
    try:
        lexer = shlex.shlex(command, posix=True, punctuation_chars=True)
        lexer.whitespace_split = True
        words = list(lexer)
    except ValueError:
        return []
    return [path for simple in _simple_commands(words) for path in _program(simple)]


def _simple_commands(words: "list[str]") -> "list[list[str]]":
    """WORDS split at `;`, `&&`, `|` and the like, each redirection and its
    target dropped: a redirected-to path is written, never executed."""
    commands: "list[list[str]]" = [[]]
    for before, word in zip([""] + words, words):
        kind = _operator(word)
        if kind == "separator":
            commands.append([])
        elif not (kind or _operator(before) == "redirection"):
            commands[-1].append(word)
    return [simple for simple in commands if simple]


def _operator(word: str) -> str:
    """What shell operator WORD is: "redirection", "separator", or "" (a word)."""
    if not set(word) <= set("<>&|;()"):
        return ""
    return "redirection" if set(word) & set("<>") else "separator"


def _program(words: "list[str]") -> "list[str]":
    """The file one simple command executes (none for a script it cannot name)."""
    while words and (words[0] == "env" or _ASSIGNMENT.match(words[0])):
        words = words[1:]
    name = os.path.basename(words[0]) if words else ""
    if name not in INTERPRETERS:
        return words[:1]
    return _script(name, words[1:])


def _script(name: str, arguments: "list[str]") -> "list[str]":
    """The script interpreter NAME's ARGUMENTS hand it, past options its
    table knows (`_taken`); none past one it does not know, or one after
    which no script file runs. A shell's `-c` string is read as a command."""
    first = True
    while arguments and arguments[0].startswith(("-", "+")):
        taken = _taken(name, arguments[0], arguments[1:2], first)
        if taken == STRING:
            return executed_files(arguments[1]) if len(arguments) > 1 else []
        if taken is None:
            return []
        if taken == END:
            return arguments[1:2]
        first = first and arguments[0].startswith("--")
        arguments = arguments[1 + taken:]
    return arguments[:1]


def _taken(name: str, option: str, value: "list[str]", first: bool) -> "int | str | None":
    """How many words after OPTION it takes (VALUE is the next one, FIRST
    whether no short option came before): `STRING` for a shell's command
    string, `END` for the end of the options (`--`, and a shell's `-`);
    `None` for one NAME's table does not know, or one after which no
    script file runs (`-` is standard input to python and node)."""
    if option == "--" or (option == "-" and name in SHELLS):
        return END
    if name in SHELLS:
        return _shell_taken(SHELLS[name], option, value, first)
    if name == "node":
        return _node_taken(option)
    return _python_taken(option, value)


def _node_taken(option: str) -> "int | None":
    """Node's OPTION: one of `_NODE_LONG`, a value attached with `=` to one
    that takes it (`--require=x`)."""
    if option.startswith("--") and "=" in option:
        return 0 if _NODE_LONG.get(option.split("=", 1)[0]) == 1 else None
    return _NODE_LONG.get(option)


def _shell_taken(shell: _Shell, option: str, value: "list[str]", first: bool) -> "int | str | None":
    """SHELL's OPTION: a long one of its table while FIRST, or a cluster of
    known letters whose last may take VALUE (`-eo pipefail`), a word its
    table accepts; `c` makes the next word the command string, `s` reads
    standard input."""
    if option.startswith("--"):
        return shell.long.get(option) if first else None
    if not _runs_a_script(shell, option):
        return None
    if "c" in option:
        return STRING
    accepted = shell.valued.get(option[-1])
    if accepted is None:
        return 0
    return 1 if value and value[0] in accepted else None


def _runs_a_script(shell: _Shell, option: str) -> bool:
    """Whether SHELL's short OPTION is known and leaves a script to run:
    not standard input (`s`), nor a command string with a value (`-co`)."""
    letters = set(option[1:])
    return _known_cluster(shell, option) and "s" not in letters and not ("c" in letters and letters & set(shell.valued))


def _known_cluster(shell: _Shell, option: str) -> bool:
    """Whether every letter of OPTION is known to SHELL (`c` and `s` after
    `-` only), with one that takes a value only last."""
    letters = option[1:]
    known = shell.flags | set(shell.valued) | (frozenset("cs") if option[0] == "-" else frozenset())
    return bool(letters) and set(letters) <= known and not set(letters[:-1]) & set(shell.valued)


def _python_taken(option: str, value: "list[str]") -> "int | None":
    """Python's OPTION: flags run together, then perhaps one that takes a
    value, attached or the next word (`-EWignore`, `-W ignore`); a long
    one takes a VALUE its table accepts."""
    if option.startswith("--"):
        accepted = _PYTHON_LONG.get(option)
        return 1 if accepted is not None and value and value[0] in accepted else None
    found = _PYTHON_OPTION.fullmatch(option)
    if found is None:
        return None
    return 1 if found.group("valued") and not found.group("value") else 0
