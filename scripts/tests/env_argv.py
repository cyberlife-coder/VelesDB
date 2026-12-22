"""The arguments of GNU `env`, read as `env` reads them, and where a test gives them.

`read_env` is the one reader of an `env` argument vector (coreutils 9):
options until the first operand (getopt's `+` mode, `--` ending them); a
cluster of short options (`-iv`, `-0u NAME`, `-uNAME`); a long option or a
prefix getopt takes for it (`--ignore-env`, `--split`), its value attached
by `=` or the next argument; a split string (`-S`, `--split-string`)
replaced by the words `env` makes of it, and read again from there, so a
split string inside one is read too; then `-` as the first operand (an
emptied environment), the `NAME=VALUE` operands, and the program. What
follows the program is the program's. Where `env` versions differ, the
reading that refuses more wins: a prefix of `--ignore-environment` that a
newer `env` finds ambiguous with `--ignore-signal` (`--i`, `--ignore`) is
read as an older `env` took it, as emptying, and `-0`, which GNU `env`
refuses beside a program, is read as an `env` that ran it. An argument this
reader takes `env` to refuse (an unknown option, a missing value, an
unterminated quote in a split string) ends the reading with no program and
nothing emptied, unset or set: what `env` does with it is not judged.

`built_argv` reads the arguments of an `env` a Rust test builds as a
command (`cmd!` arguments, `.arg(…)`, `.args([…])`), its string literals
with the escapes Rust reads (`\\x69`, `\\u{69}`, a line continuation), and
`shell_argvs` the `env` commands of the command lines a test hands a
shell, in its string literals. A part of an argument the source does not
spell out (a name, a `format!` placeholder, a shell expansion, a
`${NAME}` of a split string) is `UNREAD`; one where an option can stand
ends the reading (`unread`), and the run is refused, never taken for the
program.
"""

from __future__ import annotations

import re
import shlex
from typing import NamedTuple

#: A part of an argument the source does not spell out.
UNREAD = "\0"

#: Long options of `env`, by what they take: nothing, a value, an optional
#: `=value`, or nothing and stop (`env` prints and runs no program).
NONE, VALUE, OPTIONAL, STOP = "none", "value", "optional", "stop"
LONG = {
    "argv0": VALUE, "block-signal": OPTIONAL, "chdir": VALUE, "debug": NONE, "default-signal": OPTIONAL,
    "help": STOP, "ignore-environment": NONE, "ignore-signal": OPTIONAL, "list-signal-handling": NONE,
    "null": NONE, "split-string": VALUE, "unset": VALUE, "version": STOP,
}
SHORT = {"i": "ignore-environment", "v": "debug", "0": "null", "a": "argv0", "C": "chdir", "S": "split-string", "u": "unset"}


class EnvRun(NamedTuple):
    """What one `env` does: whether it empties the environment, the names it
    unsets, the `NAME=VALUE` it sets, its program (None when it runs none or
    when an option could stand where an argument is not spelled out), and
    whether reading stopped there (`unread`): what follows is not read, and
    the contract refuses the run.
    `attached` holds each name unset in the word of its short option
    (`-uNAME`, `-vuNAME`), where a name is not a word of its own."""

    empties: bool
    unsets: "tuple[str, ...]"
    assigns: "tuple[tuple[str, str], ...]"
    program: "str | None"
    unread: bool
    attached: "tuple[str, ...]" = ()


class _Stop(Exception):
    """This reader takes `env` to refuse its arguments: the reading ends with no program."""


class _Unread(Exception):
    """An option could stand where the source does not spell the argument out."""


class _State:
    def __init__(self, argv: "list[str]") -> None:
        self.args, self.at, self.empties, self.unsets, self.attached = list(argv), 0, False, [], []

    def next_value(self) -> str:
        if self.at >= len(self.args):
            raise _Stop
        self.at += 1
        return self.args[self.at - 1]


def read_env(argv: "list[str]") -> EnvRun:
    """What `env` does with `argv` (its arguments, without its own name)."""
    state = _State(argv)
    try:
        _options(state)
    except _Unread:
        return EnvRun(state.empties, tuple(state.unsets), (), None, True, tuple(state.attached))
    except _Stop:
        return EnvRun(False, (), (), None, False)
    return _operands(state)


def _options(state: _State) -> None:
    while state.at < len(state.args):
        arg = state.args[state.at]
        if arg.startswith(UNREAD):
            raise _Unread
        if arg == "--" or not arg.startswith("-") or arg == "-":
            state.at += arg == "--"
            return
        state.at += 1
        if arg.startswith("--"):
            _long(state, arg[2:])
        else:
            _short(state, arg[1:])


def _long_name(prefix: str) -> str:
    """The long option getopt takes `prefix` for."""
    if UNREAD in prefix:
        raise _Unread
    if prefix in LONG:
        return prefix
    candidates = [name for name in LONG if name.startswith(prefix)]
    if "ignore-environment" in candidates or len(candidates) == 1:
        return "ignore-environment" if "ignore-environment" in candidates else candidates[0]
    raise _Stop


def _long(state: _State, body: str) -> None:
    name, equals, value = body.partition("=")
    option = _long_name(name)
    takes = LONG[option]
    if takes == STOP or (takes == NONE and equals):
        raise _Stop
    _apply(state, option, value if equals or takes != VALUE else state.next_value())


def _short(state: _State, cluster: str) -> None:
    for at, letter in enumerate(cluster):
        option = SHORT.get(letter)
        if option is None:
            raise _Unread if letter == UNREAD else _Stop
        if LONG[option] == VALUE:
            state.attached += [cluster[at + 1 :]] if option == "unset" and cluster[at + 1 :] else []
            _apply(state, option, cluster[at + 1 :] or state.next_value())
            return
        _apply(state, option, "")


def _apply(state: _State, option: str, value: str) -> None:
    if option == "ignore-environment":
        state.empties = True
    elif option == "unset":
        state.unsets.append(value)
    elif option == "split-string":
        state.args[state.at : state.at] = split_string(value)


def _operands(state: _State) -> EnvRun:
    args, at = state.args, state.at
    empties = state.empties or (at < len(args) and args[at] == "-")
    at += at < len(args) and args[at] == "-"
    assigns = []
    while at < len(args) and "=" in args[at]:
        name, _, value = args[at].partition("=")
        assigns.append((name, value))
        at += 1
    program = args[at] if at < len(args) else None
    return EnvRun(empties, tuple(state.unsets), tuple(assigns), program, False, tuple(state.attached))


#: A token of a split string, as `env` reads one.
SPLIT_TOKEN_RE = re.compile(
    r"(?P<space>[ \t\n\v\f\r]+)"
    r"|'(?P<single>(?:\\[\\']|[^'])*)'"
    r'|"(?P<double>(?:\\.|[^"\\])*)"'
    r"|\\(?P<escape>.)"
    r"|\$\{(?P<variable>[A-Za-z_]\w*)\}"
    r"|(?P<hash>\#)"
    r"|(?P<plain>[^ \t\n\v\f\r'\"\\$#]+)"
    r"|(?P<bad>.)",
    re.S,
)
#: The escapes `env` reads in a split string, outside single quotes.
ESCAPES = {"\\": "\\", '"': '"', "'": "'", "#": "#", "$": "$", "_": " ", "f": "\f", "n": "\n", "r": "\r", "t": "\t", "v": "\v"}


def split_string(text: str) -> "list[str]":
    """The words `env -S` makes of `text`."""
    words: "list[str]" = []
    word: "str | None" = None
    for m in SPLIT_TOKEN_RE.finditer(text):
        kind = m.lastgroup or "bad"
        ends = _ends(kind, m.group(kind), word is None)
        if ends:
            words, word = _flush(words, word), None
            if ends == "string":
                return words
        else:
            word = (word or "") + _piece(kind, m.group(kind))
    return _flush(words, word)


def _flush(words: "list[str]", word: "str | None") -> "list[str]":
    return words if word is None else words + [word]


def _ends(kind: str, value: str, at_word_start: bool) -> str:
    """What a token of a split string ends: a "word" (whitespace, `\\_`), the
    "string" (`\\c`, a `#` that starts a word), or nothing."""
    if kind == "space" or (kind == "escape" and value == "_"):
        return "word"
    if (kind == "escape" and value == "c") or (kind == "hash" and at_word_start):
        return "string"
    return ""


def _piece(kind: str, text: str) -> str:
    """The characters a token of a split string adds to its word."""
    if kind == "bad":
        raise _Stop
    if kind == "single":
        return re.sub(r"\\([\\'])", r"\1", text)
    if kind == "double":
        return re.sub(r"\\(.)|\$\{[A-Za-z_]\w*\}|\$", _double_escape, text, flags=re.S)
    if kind == "escape":
        if text not in ESCAPES:
            raise _Stop
        return ESCAPES[text]
    return UNREAD if kind == "variable" else text


def _double_escape(m: "re.Match[str]") -> str:
    if m.group(0).startswith("${"):
        return UNREAD
    if m.group(1) is None or m.group(1) not in ESCAPES:
        raise _Stop
    return ESCAPES[m.group(1)]


# --------------------------------------------------------------------------
# Where a Rust test gives `env` its arguments.
# --------------------------------------------------------------------------

#: A Rust string literal (raw or not), a bracket, or anything else.
RUST_TOKEN_RE = re.compile(r'r(#*)".*?"\1|"(?:\\.|[^"\\])*"|[()\[\]{}]|[^"()\[\]{}r]+|r', re.S)
STRING_RE = re.compile(r'^(?:"(?P<plain>(?:\\.|[^"\\])*)"|r(?P<hashes>#*)"(?P<raw>.*)"(?P=hashes))$', re.S)
RUST_ESCAPES = {"n": "\n", "t": "\t", "r": "\r", "0": UNREAD, "\\": "\\", '"': '"', "'": "'"}
#: An escape of a Rust string: `\x41`, `\u{41}`, a line continuation, or one character.
RUST_ESCAPE_RE = re.compile(r"\\(?:x(?P<byte>[0-7][0-9a-fA-F])|u\{(?P<code>[0-9a-fA-F_]{1,8})\}|(?P<continued>\n[ \t\n\r]*)|(?P<char>.))", re.S)
ARG_CALL_RE = re.compile(r"\.(?P<many>args|arg)\s*\(")
#: What leaves the argument it wraps as it is: a borrow, a conversion.
WRAP_HEAD_RE = re.compile(r"^(?:(?:String|OsString)::from|OsStr::new|Path::new)\s*\(")
WRAP_TAIL_RE = re.compile(r"\.(?:to_string|to_owned|into|as_str|as_ref)\(\s*\)$")
FORMAT_RE = re.compile(r"^format!\(\s*(?P<template>\"(?:\\.|[^\"\\])*\")(?P<rest>.*)\)$", re.S)
#: A string literal, raw or not, and the macro whose template it is, if one.
LITERAL_RE = re.compile(r'(?P<format>\b(?:format|print|println|eprint|eprintln|write|writeln)!\(\s*)?(?P<literal>\br(?P<hashes>#*)".*?"(?P=hashes)|"(?:\\.|[^"\\])*")', re.S)
PLACEHOLDER_RE = re.compile(r"\{\{|\}\}|\{[^{}]*\}")


def rust_string(literal: str) -> "str | None":
    """The text of a Rust string literal, None when `literal` is not one."""
    m = STRING_RE.match(literal)
    if m is None:
        return None
    if m.group("raw") is not None:
        return m.group("raw")
    return RUST_ESCAPE_RE.sub(_rust_escape, m.group("plain"))


def _rust_escape(e: "re.Match[str]") -> str:
    """The text one escape of a Rust string stands for; `UNREAD` when this reader does not know it."""
    if e.group("byte"):
        return chr(int(e.group("byte"), 16))
    if e.group("code"):
        code = int(e.group("code").replace("_", "") or "x", 16) if e.group("code").strip("_") else -1
        return chr(code) if 0 < code <= 0x10FFFF and not 0xD800 <= code <= 0xDFFF else UNREAD
    if e.group("continued") is not None:
        return ""
    return RUST_ESCAPES.get(e.group("char"), UNREAD)


def format_template(text: str) -> str:
    """A `format!` template with each placeholder `UNREAD`."""
    return PLACEHOLDER_RE.sub(lambda m: {"{{": "{", "}}": "}"}.get(m.group(0), UNREAD), text)


def _depth(token: str) -> int:
    """How a token changes the bracket depth."""
    return (token in ("(", "[", "{")) - (token in (")", "]", "}"))


def _balanced(text: str, start: int) -> "tuple[str, int]":
    """The text inside the bracket opening at `start`, and the offset after its closing one."""
    depth = 0
    for m in RUST_TOKEN_RE.finditer(text, start):
        depth += _depth(m.group(0))
        if depth == 0:
            return text[start + 1 : m.start()], m.end()
    return text[start + 1 :], len(text)


def _top_level(text: str, separator: str) -> "list[str]":
    """`text` split on `separator` where it stands outside brackets and strings."""
    parts, depth, last = [], 0, 0
    for m in RUST_TOKEN_RE.finditer(text):
        depth += _depth(m.group(0))
        for at in _cuts(m, separator, depth):
            parts.append(text[last:at])
            last = at + 1
    return [part for part in parts + [text[last:]] if part.strip()]


def _cuts(m: "re.Match[str]", separator: str, depth: int) -> "list[int]":
    """Where a token holds `separator` at the top level, outside a string."""
    token = m.group(0)
    if depth or token[0] in "\"r":
        return []
    return [m.start() + i for i, c in enumerate(token) if c == separator]


def arg_of(expression: str, bound: "dict[str, str]") -> str:
    """The argument an expression gives a command; `UNREAD` where it is not spelled out."""
    return "".join(_term(term, bound) for term in _top_level(expression, "+"))


def _unwrap(term: str) -> str:
    """`term` without the borrows and conversions around it."""
    while True:
        term = term.strip()
        tail, head = WRAP_TAIL_RE.search(term), WRAP_HEAD_RE.match(term)
        if tail:
            term = term[: tail.start()]
        elif term.startswith("&"):
            term = term[1:]
        elif head and term.endswith(")"):
            term = term[head.end() : -1]
        else:
            return term


def _term(term: str, bound: "dict[str, str]") -> str:
    term = _unwrap(term)
    text = rust_string(term)
    if text is not None:
        return text
    formatted = FORMAT_RE.match(term)
    if formatted:
        return format_template(rust_string(formatted.group("template")) or "")
    return bound.get(term, UNREAD)


def string_texts(code: str) -> "list[str]":
    """The text of each string literal of `code`, a `format!` template's placeholders `UNREAD`."""
    texts = []
    for m in LITERAL_RE.finditer(code):
        text = rust_string(m.group("literal")) or ""
        texts.append(format_template(text) if m.group("format") else text)
    return texts


def argument_regions(statement: str) -> "list[tuple[str, int, int]]":
    """Where a statement gives its command arguments: (`cmd`, `arg` or
    `args`, the start and the end of the text inside the brackets)."""
    regions = []
    head = re.match(r"\s*(?:\w+::)*cmd!\s*\(", statement)
    if head:
        regions.append(("cmd", head.end(), head.end() + len(_balanced(statement, head.end() - 1)[0])))
    at = 0
    while (call := ARG_CALL_RE.search(statement, at)) is not None:
        inside, at = _balanced(statement, call.end() - 1)
        regions.append((call.group("many"), call.end(), call.end() + len(inside)))
    return regions


def built_argv(statement: str, bound: "dict[str, str]") -> "list[str]":
    """The arguments of the command a statement builds: a `cmd!`'s after its
    program, then each `.arg(…)` and `.args([…])` in order."""
    args = []
    for kind, start, end in argument_regions(statement):
        inside = statement[start:end]
        if kind == "cmd":
            args += [arg_of(item, bound) for item in _top_level(inside, ",")[1:]]
        else:
            args += [arg_of(inside, bound)] if kind == "arg" else _list(inside, bound)
    return args


def _list(expression: str, bound: "dict[str, str]") -> "list[str]":
    """The arguments of an `.args(…)` call: a literal list, or one `UNREAD`."""
    expression = re.sub(r"^\s*(?:&\s*)?(?:vec!\s*)?", "", expression).strip()
    if not (expression.startswith("[") and expression.endswith("]")):
        return [UNREAD]
    return [arg_of(item, bound) for item in _top_level(expression[1:-1], ",")]


# --------------------------------------------------------------------------
# The `env` commands of a command line.
# --------------------------------------------------------------------------

#: Words that may stand before a command and leave it the command.
PREFIX_WORDS = frozenset({"exec", "command", "nohup", "time", "sudo", "then", "do", "else", "!", "{"})
ASSIGNMENT_RE = re.compile(r"^[A-Za-z_]\w*=")
EXPANSION_RE = re.compile(r"\$(?:\{[^}]*\}|\(\([^)]*\)\)|\([^)]*\)|\w+|.)")
OPERATOR_CHARS = ";&|()<>"


def shell_argvs(line: str) -> "list[list[str]]":
    """The arguments of each `env` a command line runs, a shell expansion `UNREAD`."""
    found = []
    for physical in line.split("\n"):
        lexer = shlex.shlex(physical, posix=True, punctuation_chars=OPERATOR_CHARS)
        lexer.whitespace_split = True
        try:
            tokens = [EXPANSION_RE.sub(UNREAD, token) for token in lexer]
        except ValueError:
            continue
        found += [command[1:] for command in _commands(tokens) if command and command[0].rsplit("/", 1)[-1] == "env"]
    return found


def _commands(tokens: "list[str]") -> "list[list[str]]":
    """The simple commands of a line, each from its command word on."""
    commands, current = [], []
    for token in tokens + [";"]:
        if token and all(c in OPERATOR_CHARS for c in token):
            while current and (current[0] in PREFIX_WORDS or ASSIGNMENT_RE.match(current[0])):
                current.pop(0)
            commands.append(current)
            current = []
        else:
            current.append(token)
    return commands
