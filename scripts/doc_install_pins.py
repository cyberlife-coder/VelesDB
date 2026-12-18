"""The version an install command in the documentation pins, and its train.

The one reader of "a pinned VelesDB version in an install command", for the
docs freshness guard's `install-command-core` and `install-command-memory`
claims, the release bumpers that rewrite them, and the sync check's readers
of the pages it holds an install line on. A command is read in code only
(a fenced block, or an inline code span; a script is code throughout), as a
command, token by token, with the quoting `shlex` applies, not by one
pattern over its text. What it reads, exactly:

* a Python install: `pip install`, `pip3 install`, `python -m pip install`
  (`python3`, `python3.X`), `uv pip install`, `pipx install`, `uv add` and
  `uv tool install`. Each requirement `<package>[extras]==X` (or `===X`, and
  `<package>@X` for `uv tool install`) it names is a pin, whatever its
  position and whatever options stand before it; a post-, dev- or
  pre-release and a local label (`X.post1`, `X+local`, in any case:
  `X.POST1`) are part of the version, compared whole. `~=X`, `>=X` and any other specifier is a floor
  or a range, not a pin, and is not read;
* a crate install, `cargo install`, `cargo binstall` or `cargo add`:
  `<crate>@X` (or `<crate>@=X`, and a semver pre-release or build label,
  `@X-rc.1`, part of the version, compared whole) for each crate of a
  train it names, and `--version X` (or
  `--version=X`, `--vers`, and `--version =X` with the requirement's `=`
  operator) only when every crate it names is a crate of one train. The
  crates are its words less its options and their values (`--features
  velesdb-core` names no crate). `<crate>@X.Y` is a release line, read as
  a prefix like a `:X.Y` tag;
* a JavaScript install, `npm install` (`npm i`, `npm add`), `pnpm add`
  (`pnpm install`, `pnpm i`), `yarn add`, or a run of a package by `npx`:
  `@wiscale/<package>@X`;
* a container pull or run (`docker` or `podman`, `pull` or `run`, with
  `container` or `image` before it), and a compose file's `image:` key in
  code: the tag of each image of `IMAGES` it names, matched by its exact
  name: `X.Y.Z`, or the `X.Y` release line, which agrees with every release
  it is a prefix of (`Pin.exact` is False); a suffix after it (`-alpine`)
  is kept by the release. A tag a digest follows (`:X.Y.Z@sha256:…`) is
  read, so a stale or a future one is refused, and written by no release
  (`Pin.writable` is False): the digest of the image it would name is not
  known before that image is built, so a person moves both.

The train of a pin is its package's: `velesdb-memory`, its Node addon
`velesdb-node` and the npm `@wiscale/velesdb-memory-node` version with the
memory crate (`MEMORY`); every other package whose name holds `velesdb`, and
the images, with the workspace (`WORKSPACE`). A command runs to the end of
its line, across a trailing `\\` (before LF or CRLF), and stops at `;`, `&`,
`|`, a backtick or a `#` comment. A fence may open in a blockquote or a list
item. Text after the closing backtick of a command is not read: `` `pip
install velesdb==X` or later `` pins X. Not read: a requirement split
around its `==` (`velesdb == X`), a range or a floor (`--version ^X`,
`velesdb>=X`), a major alone (a `:8` tag, `<crate>@8`: it agrees with every
release of that major, so it names none), an image named by its `@sha256:`
digest alone (`velesdb@sha256:…`: no version to compare), a command built from variables, a requirements file,
an install command outside code, and an image under another name (a local
build tagged `velesdb:X`, a mirror).
"""

from __future__ import annotations

import functools
import re
import shlex
from typing import Iterator, NamedTuple, Sequence

#: The trains: the manifest each one's version is read from.
WORKSPACE, MEMORY = "velesdb-core", "velesdb-memory"
COMMAND_RE = re.compile(
    r"(?<![\w./-])(?:"
    r"(?P<tool>uv\s+tool\s+install)"
    r"|(?P<pip>(?:python(?:3(?:\.\d+)?)?\s+-m\s+|uv\s+)?pip3?\s+install|pipx\s+install|uv\s+add)"
    r"|(?P<crate>cargo\s+(?:install|add|binstall))"
    r"|(?P<npm>npm\s+(?:install|i|add)|pnpm\s+(?:add|install|i)|yarn\s+add|npx)"
    r"|(?P<image>(?:docker|podman)\s+(?:(?:container|image)\s+)?(?:pull|run))"
    r")(?![\w-])"
    # A compose file's `image:` key: a key of its own, after a space, a list
    # item's `-` or the backtick of an inline span.
    r"|(?<![^\s\-`])(?P<compose>image:)(?=[ \t])"
)
#: The rest of a command: up to the end of its line (a `\` continues it), a
#: separator, a backtick, or a `#` that opens a comment.
REST_RE = re.compile(r"(?:\\\r?\n|[^\n;&|`#]|(?<=\S)#)*")
#: One word, its quotes kept: they are taken off by `shlex`.
WORD_RE = re.compile(r"(?:\"[^\"\n]*\"|'[^'\n]*'|[^\s\"'\\])+")
VERSION = r"(\d+\.\d+\.\d+)"
PACKAGE = r"[\w.-]*velesdb(?![\w.-]*memory)[\w.-]*"
#: A Python version a requirement pins: a post-, dev- or pre-release and a
#: local label are part of it, compared whole and written over by the release.
PYTHON_VERSION = r"(\d+\.\d+\.\d+(?:\.?(?:post|dev|a|b|rc)\d+)*(?:\+[\w.]+)?)"
REQUIREMENT_RE = re.compile(r"(?i)" + PACKAGE + r"(?:\[[^\]]*\])?===?" + PYTHON_VERSION)
#: `uv tool install` also takes `<package>@X`.
TOOL_REQUIREMENT_RE = re.compile(r"(?i)" + PACKAGE + r"(?:\[[^\]]*\])?(?:===?|@)" + PYTHON_VERSION)
#: A crate's `@X.Y.Z` (a semver pre-release or build label part of it), or
#: its `@X.Y` release line (a prefix), each with the `=` operator or none.
CRATE_RE = re.compile(
    r"(?P<name>velesdb-[\w-]+|tauri-plugin-velesdb)"
    r"(?:@=?(?P<version>\d+\.\d+(?:\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?)?))?"
)
#: The crates and the npm packages that version with the memory crate.
MEMORY_PACKAGES = frozenset({"velesdb-memory", "velesdb-node", "velesdb-memory-node"})
NPM_RE = re.compile(r"@wiscale/(?P<name>[\w.-]*velesdb[\w.-]*)@" + VERSION)
#: `--version X`, `--version=X`, and the requirement's `=` operator (`--version =X`).
VERSION_OPTION_RE = re.compile(r"--vers(?:ion)?(?:==?" + VERSION + r")?")
OPTION_VALUE_RE = re.compile(r"=?" + VERSION)
#: The images the workspace publishes or is pulled as, by their exact name.
IMAGES = ("ghcr.io/cyberlife-coder/velesdb", "velesdb/velesdb", "docker.io/velesdb/velesdb")
#: An image tag: the release (`X.Y.Z`) or its `X.Y` line, a suffix
#: (`-alpine`) the release keeps, and a digest after it (`@sha256:…`).
IMAGE_RE = re.compile(
    "(?:" + "|".join(re.escape(image) for image in IMAGES) + r"):(\d+\.\d+(?:\.\d+)?)(?:-[\w.-]+)?"
    r"(?P<digest>@sha256:[0-9a-fA-F]+)?"
)
#: The options of `cargo install` that take the next word as their value.
CARGO_VALUE_OPTIONS = frozenset(
    {"--version", "--vers", "--features", "-F", "--git", "--branch", "--tag", "--rev", "--path", "--root",
     "--registry", "--index", "--target", "--target-dir", "--profile", "-j", "--jobs", "--bin", "--example",
     "--config", "-Z", "--color", "--rename", "--package", "-p", "--manifest-path"}
)


def train_of(name: str) -> str:
    """The train a package of the given name versions with."""
    return MEMORY if name in MEMORY_PACKAGES else WORKSPACE


class Word(NamedTuple):
    value: str
    start: int
    end: int


class Pin:
    """A pinned version, read as the claim patterns' matches are: the group
    `version` (or 1) is the version, group 0 the word that holds it; `train`
    is the train its package versions with."""

    def __init__(self, text: str, word: Word, version_start: int, version: str, train: str = WORKSPACE) -> None:
        self._text = text
        self._spans = ((word.start, word.end), (version_start, version_start + len(version)))
        self.train = train
        #: False for a tag that names a release line (`8.2`): it agrees with
        #: every release it is a prefix of.
        self.exact = version.count(".") >= 2
        #: The kind of command that pins it: `pip`, `crate`, `npm` or `image`.
        self.kind = ""
        #: False for a tag a digest follows: no release knows the digest of
        #: the image it would name, so none writes it.
        self.writable = True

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
#: It may open in a blockquote or a list item (`> `, `- `, `1. `), and its
#: line ends may be CRLF.
FENCE_RE = re.compile(
    r"(?ms)^[ \t]*(?:>[ \t]*)*(?:(?:[-*+]|\d+[.)])[ \t]+)?(?P<fence>`{3,}|~{3,})[^\n]*\n"
    r".*?(?:^[ \t>]*(?P=fence)[ \t]*\r?$|\Z)"
)
#: An inline code span on one line.
INLINE_CODE_RE = re.compile(r"(?<!`)(?P<ticks>`+)(?!`)[^\n]+?(?<!`)(?P=ticks)(?!`)")


@functools.lru_cache(maxsize=16)
def code_spans(text: str) -> "tuple[tuple[int, int], ...]":
    """Where a page holds code: its fenced blocks, and the inline spans outside them."""
    fenced = [m.span() for m in FENCE_RE.finditer(text)]
    inline = [m.span() for m in INLINE_CODE_RE.finditer(text) if not any(a <= m.start() < b for a, b in fenced)]
    return tuple(sorted(fenced + inline))


def in_code(text: str, position: int) -> bool:
    """Whether `position` of a page stands in code."""
    return _in_code(code_spans(text), position)


def _in_code(spans: "Sequence[tuple[int, int]]", position: int) -> bool:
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


def _pin(text: str, word: Word, version: str, train: str = WORKSPACE) -> Pin:
    """The pin of `version` in `word`, at its place in the raw text."""
    raw = text[word.start : word.end]
    return Pin(text, word, word.start + raw.rindex(version), version, train)


def _requirements(text: str, words: "list[Word]", pattern: "re.Pattern[str]" = REQUIREMENT_RE) -> "Iterator[Pin]":
    for word in words:
        m = pattern.fullmatch(word.value)
        if m and not word.value.startswith("-"):
            yield _pin(text, word, m.group(1))


def _tool(text: str, words: "list[Word]") -> "Iterator[Pin]":
    return _requirements(text, words, TOOL_REQUIREMENT_RE)


def _crate_option(text: str, words: "list[Word]", train: str) -> "Iterator[Pin]":
    """The version `--version X` or `--version=X` gives, wherever it stands."""
    for index, word in enumerate(words):
        m = VERSION_OPTION_RE.fullmatch(word.value)
        if m and m.group(1):
            yield _pin(text, word, m.group(1), train)
        elif m and index + 1 < len(words) and OPTION_VALUE_RE.fullmatch(words[index + 1].value):
            value = OPTION_VALUE_RE.fullmatch(words[index + 1].value).group(1)
            yield _pin(text, words[index + 1], value, train)


def _positional(words: "list[Word]") -> "list[Word]":
    """The crates `cargo install` is given: its words less the options and their values."""
    crates, skip = [], False
    for word in words:
        if skip:
            skip = False
        elif word.value.startswith("-"):
            skip = word.value in CARGO_VALUE_OPTIONS
        else:
            crates.append(word)
    return crates


def _one_train(named: "list[tuple[Word, re.Match[str] | None]]") -> "str | None":
    """The train every crate a command names is of, if there is one."""
    trains = {train_of(m.group("name")) if m else None for _word, m in named}
    return next(iter(trains)) if len(trains) == 1 else None


def _crates(text: str, words: "list[Word]") -> "Iterator[Pin]":
    """`<crate>@X` of each crate of a train, and `--version X` when every crate the command names is of one train."""
    named = [(word, CRATE_RE.fullmatch(word.value)) for word in _positional(words)]
    yield from (_pin(text, word, m.group("version"), train_of(m.group("name"))) for word, m in named if m and m.group("version"))
    train = _one_train(named)
    if train:
        yield from _crate_option(text, words, train)


def _npm(text: str, words: "list[Word]") -> "Iterator[Pin]":
    for word in words:
        m = NPM_RE.fullmatch(word.value)
        if m:
            yield _pin(text, word, m.group(2), train_of(m.group("name")))


def _images(text: str, words: "list[Word]") -> "Iterator[Pin]":
    for word in words:
        m = IMAGE_RE.fullmatch(word.value)
        if m:
            pin = _pin(text, word, m.group(1))
            pin.writable = not m.group("digest")
            yield pin


READERS = {"pip": _requirements, "tool": _tool, "crate": _crates, "npm": _npm, "image": _images, "compose": _images}
#: The kind of a pin: a compose `image:` key pins an image as a pull does.
KINDS = {"compose": "image"}


def install_pins(text: str, script: bool = False) -> "list[Pin]":
    """Every version an install command in the code of `text` pins, in order;
    all of `text` is code when it is a `script`."""
    pins: "list[Pin]" = []
    spans = ((0, len(text)),) if script else code_spans(text)
    for command in COMMAND_RE.finditer(text):
        if not _in_code(spans, command.start()):
            continue
        rest = REST_RE.match(text, command.end())
        words = _words(text, command.end(), rest.end())
        for pin in READERS[command.lastgroup](text, words):
            pin.kind = KINDS.get(command.lastgroup, command.lastgroup)
            pins.append(pin)
    return sorted(pins, key=lambda pin: pin.start(1))
