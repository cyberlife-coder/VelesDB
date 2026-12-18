"""Which files a hook command executes, as the shell and the interpreter run it.

The command half of `agent_hooks_registry.is_ours`: a handler is ours only
when the file its command executes is a file of our tree, so this module
names, for a command, the files it executes (`executed_files`) and nothing
else. The rule is positive: past `VAR=value` and `env`, the program is the
file executed, and for a known interpreter (`INTERPRETERS`) the script it
is handed, once every option before that script is one the interpreter's
table knows, with the number of words it takes. An option the table does
not know, or one after which no script file runs (`python -m`, `node -e`,
`bash -s`, `--version`), names no file: such a handler is never ours, the
safe direction, and its files are never removed for it. A shell's `-c`
string is a command of its own, read the same way.

It ships beside the installer, as the registry half does (`BUNDLED_RESOURCES`).
"""

from __future__ import annotations

import os
import re
import shlex

#: What follows an option: its value words, or, for a shell's `c`, the
#: command string (`STRING`); after `END` (`--`), the script.
STRING, END = "a command string", "the end of the options"
#: Options of a shell, one letter each, alone or run together (`-lc`, `-eo`):
#: those that change how the script runs, and those that take the next word
#: (`-o pipefail`, `-O extglob`) when last in the cluster. `c` reads a
#: command string; `s` reads standard input, so no script file runs; `n`,
#: `t`, `i`, `r` and `D` are not known (no run, one command, interactive,
#: restricted, a dump): a command with one is not ours.
_SHELL_FLAGS = frozenset("abefhklmpuvxBCEHPT")
_SHELL_VALUED = frozenset("oO")
_SHELL_LONG = {
    "--login": 0, "--noprofile": 0, "--norc": 0, "--posix": 0, "--noediting": 0, "--verbose": 0,
    "--rcfile": 1, "--init-file": 1,
}
#: Python's options: flags (`-I`, `-E`, run together: `-Es`), those that take
#: a value (`-W ignore`, attached: `-Wignore`); `-c` and `-m` run no file,
#: nor do `-h`, `-V` and `--version`, which are not known.
_PYTHON_FLAGS = frozenset("bBdEiIOPqsSuvx")
_PYTHON_VALUED = frozenset("WX")
_PYTHON_LONG = {"--check-hash-based-pycs": 1}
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
_SHELLS = frozenset({"sh", "bash", "zsh"})
INTERPRETERS = _SHELLS | {"python", "python3", "node"}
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
    while arguments and arguments[0].startswith(("-", "+")):
        taken = _taken(name, arguments[0])
        if taken == STRING:
            return executed_files(arguments[1]) if len(arguments) > 1 else []
        if taken is None:
            return []
        if taken == END:
            return arguments[1:2]
        arguments = arguments[1 + taken:]
    return arguments[:1]


def _taken(name: str, option: str) -> "int | str | None":
    """How many words after OPTION it takes: `STRING` for a shell's command
    string, `END` for the end of the options (`--`, and a shell's `-`);
    `None` for one NAME's table does not know, or one after which no
    script file runs (`-` is standard input to python and node)."""
    if option == "--" or (option == "-" and name in _SHELLS):
        return END
    if name in _SHELLS:
        return _shell_taken(option)
    if name == "node":
        return _node_taken(option)
    return _python_taken(option)


def _node_taken(option: str) -> "int | None":
    """Node's OPTION: one of `_NODE_LONG`, a value attached with `=` to one
    that takes it (`--require=x`)."""
    if option.startswith("--") and "=" in option:
        return 0 if _NODE_LONG.get(option.split("=", 1)[0]) == 1 else None
    return _NODE_LONG.get(option)


def _shell_taken(option: str) -> "int | str | None":
    """A shell's OPTION: a long one of `_SHELL_LONG`, or a cluster of known
    letters whose last may take the next word (`-eo pipefail`); `c` makes
    the next word the command string, `s` reads standard input."""
    if option.startswith("--"):
        return _SHELL_LONG.get(option)
    letters = set(option[1:])
    if not _known_cluster(option) or "s" in letters or ("c" in letters and letters & _SHELL_VALUED):
        return None
    if "c" in letters:
        return STRING
    return 1 if option[-1] in _SHELL_VALUED else 0


def _known_cluster(option: str) -> bool:
    """Whether every letter of a shell's OPTION is known (`c` and `s` after
    `-` only), with one that takes a value only last."""
    letters = option[1:]
    known = _SHELL_FLAGS | _SHELL_VALUED | (frozenset("cs") if option[0] == "-" else frozenset())
    return bool(letters) and set(letters) <= known and not set(letters[:-1]) & _SHELL_VALUED


def _python_taken(option: str) -> "int | None":
    """Python's OPTION: flags run together, then perhaps one that takes a
    value, attached or the next word (`-EWignore`, `-W ignore`)."""
    if option.startswith("--"):
        return _PYTHON_LONG.get(option)
    found = _PYTHON_OPTION.fullmatch(option)
    if found is None:
        return None
    return 1 if found.group("valued") and not found.group("value") else 0
