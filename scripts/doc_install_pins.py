"""The workspace version an install command in the documentation pins.

The one reader of "a pinned VelesDB version in an install command", for the
docs freshness guard's `install-command-core` claim and the release bumper
that rewrites it. A command is read as a command, token by token, with the
quoting `shlex` applies, not by one pattern over its text:

* a Python install (`pip`, `pip3`, `python -m pip`, `uv pip`) pins every
  requirement `<package>[extras]==X` it names, whatever its position and
  whatever options stand before it;
* a crate install pins `<crate>@X` for each crate it names, and `--version X`
  (or `--version=X`) anywhere in the command once it names a workspace crate;
* a container pull or run pins the tag of every image it names.

A package is a workspace package by its name: `velesdb` and the packages
whose name contains it, the memory train's excepted (it has its own
version). A command runs to the end of its line, across a trailing `\\`, and
stops at `;`, `&`, `|`, a backtick or a `#` comment. What this does not read
is stated here: a requirement split around its `==` (`velesdb == X`), a
command built from variables, and a requirements file.
"""

from __future__ import annotations

import re
import shlex
from typing import Iterator, NamedTuple

COMMAND_RE = re.compile(
    r"(?<![\w./-])(?:"
    r"(?P<pip>(?:python(?:3(?:\.\d+)?)?\s+-m\s+|uv\s+)?pip3?\s+install)"
    r"|(?P<crate>cargo\s+install)"
    r"|(?P<image>docker\s+(?:pull|run))"
    r")(?![\w-])"
)
#: The rest of a command: up to the end of its line (a `\` continues it), a
#: separator, a backtick, or a `#` that opens a comment.
REST_RE = re.compile(r"(?:\\\n|[^\n;&|`#]|(?<=\S)#)*")
#: One word, its quotes kept: they are taken off by `shlex`.
WORD_RE = re.compile(r"(?:\"[^\"\n]*\"|'[^'\n]*'|[^\s\"'\\])+")
VERSION = r"(\d+\.\d+\.\d+)"
PACKAGE = r"[\w.-]*velesdb(?![\w.-]*memory)[\w.-]*"
REQUIREMENT_RE = re.compile(r"(?i)" + PACKAGE + r"(?:\[[^\]]*\])?===?" + VERSION)
CRATE_RE = re.compile(r"(?:velesdb-(?!memory)[\w-]+|tauri-plugin-velesdb)(?:@" + VERSION + r")?")
VERSION_OPTION_RE = re.compile(r"--vers(?:ion)?(?:=" + VERSION + r")?")
IMAGE_RE = re.compile(r"(?:[\w.-]+(?::\d+)?/)*velesdb(?!-memory)[\w-]*:" + VERSION)


class Word(NamedTuple):
    value: str
    start: int
    end: int


class Pin:
    """A pinned version, read as the claim patterns' matches are: the group
    `version` (or 1) is the version, group 0 the word that holds it."""

    def __init__(self, text: str, word: Word, version_start: int, version: str) -> None:
        self._text = text
        self._spans = ((word.start, word.end), (version_start, version_start + len(version)))

    def span(self, group: "int | str" = 0) -> "tuple[int, int]":
        return self._spans[1 if group == "version" else group]

    def start(self, group: "int | str" = 0) -> int:
        return self.span(group)[0]

    def end(self, group: "int | str" = 0) -> int:
        return self.span(group)[1]

    def group(self, group: "int | str" = 0) -> str:
        start, end = self.span(group)
        return self._text[start:end]


#: A fenced code block, from its fence to the closing one (or the page's end).
FENCE_RE = re.compile(r"(?ms)^[ \t]*(?P<fence>`{3,}|~{3,})[^\n]*\n.*?(?:^[ \t]*(?P=fence)[ \t]*$|\Z)")
#: An inline code span on one line.
INLINE_CODE_RE = re.compile(r"(?<!`)(?P<ticks>`+)(?!`)[^\n]+?(?<!`)(?P=ticks)(?!`)")


def code_spans(text: str) -> "list[tuple[int, int]]":
    """Where a page holds code: its fenced blocks, and the inline spans outside them."""
    fenced = [m.span() for m in FENCE_RE.finditer(text)]
    inline = [m.span() for m in INLINE_CODE_RE.finditer(text) if not any(a <= m.start() < b for a, b in fenced)]
    return sorted(fenced + inline)


def _in_code(spans: "list[tuple[int, int]]", position: int) -> bool:
    return any(start <= position < end for start, end in spans)


def _words(text: str, start: int, end: int) -> "list[Word]":
    """The words of `text[start:end]`, unquoted as a shell reads them."""
    words = []
    for m in WORD_RE.finditer(text, start, end):
        try:
            values = shlex.split(m.group(0))
        except ValueError:
            continue
        if values:
            words.append(Word(values[0], m.start(), m.end()))
    return words


def _pin(text: str, word: Word, version: str) -> Pin:
    """The pin of `version` in `word`, at its place in the raw text."""
    raw = text[word.start : word.end]
    return Pin(text, word, word.start + raw.rindex(version), version)


def _requirements(text: str, words: "list[Word]") -> "Iterator[Pin]":
    for word in words:
        m = REQUIREMENT_RE.fullmatch(word.value)
        if m and not word.value.startswith("-"):
            yield _pin(text, word, m.group(1))


def _crate_option(text: str, words: "list[Word]") -> "Iterator[Pin]":
    """The version `--version X` or `--version=X` gives, wherever it stands."""
    for index, word in enumerate(words):
        m = VERSION_OPTION_RE.fullmatch(word.value)
        if m and m.group(1):
            yield _pin(text, word, m.group(1))
        elif m and index + 1 < len(words) and re.fullmatch(VERSION, words[index + 1].value):
            yield _pin(text, words[index + 1], words[index + 1].value)


def _crates(text: str, words: "list[Word]") -> "Iterator[Pin]":
    named = [(word, CRATE_RE.fullmatch(word.value)) for word in words]
    named = [(word, m) for word, m in named if m]
    if not named:
        return
    yield from (_pin(text, word, m.group(1)) for word, m in named if m.group(1))
    yield from _crate_option(text, words)


def _images(text: str, words: "list[Word]") -> "Iterator[Pin]":
    for word in words:
        m = IMAGE_RE.fullmatch(word.value)
        if m:
            yield _pin(text, word, m.group(1))


READERS = {"pip": _requirements, "crate": _crates, "image": _images}


def install_pins(text: str) -> "list[Pin]":
    """Every workspace version an install command in the code of `text` pins, in order."""
    pins: "list[Pin]" = []
    spans = code_spans(text)
    for command in COMMAND_RE.finditer(text):
        if not _in_code(spans, command.start()):
            continue
        rest = REST_RE.match(text, command.end())
        words = _words(text, command.end(), rest.end())
        pins += READERS[command.lastgroup](text, words)
    return sorted(pins, key=lambda pin: pin.start(1))
