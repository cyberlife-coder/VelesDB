"""The arguments of a documented curl command, read as curl reads them.

Two tools read the curl commands of the pages: `check-curl-openapi.py` holds
each body to its schema, `replay-doc-commands.py` runs each command against a
server. Both need to know the same things about the words after `curl`: which
word is the value of an option (`-H 'Origin: http://...'`, `-e <url>`), which
words are the URLs the request goes to, where `--next` starts another request,
and what the body is. This module is that one reading.

The words are the lexed words of `doc_shell_lexer.py`. An option that takes a
value takes the next word, or the rest of a short cluster (`-XPOST`,
`-d'{}'`). curl has no `--name=value` form: such a word is an unknown option
to curl, and is read as an option that takes nothing. Every other word that
does not start with `-` is a URL curl requests, as is the value of `--url`.
Every option is also recorded by the name it is read under (`-X` as
`--request`, `-s` as `--silent`, a letter this module does not name as itself),
so a reader can hold a command to the options it accepts.
"""

from __future__ import annotations

import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Iterator

sys.path.insert(0, str(Path(__file__).resolve().parent))

import doc_shell_lexer as shell  # noqa: E402  (a sibling module, not a package)

DATA = frozenset(("--data", "--data-raw", "--data-binary", "--data-ascii", "--data-urlencode", "--json"))
#: The short options that take a value, by the long name they are read under.
SHORT = {
    "d": "--data", "X": "--request", "H": "--header", "o": "--output", "u": "--user", "A": "--user-agent",
    "e": "--referer", "b": "--cookie", "c": "--cookie-jar", "w": "--write-out", "m": "--max-time",
    "x": "--proxy", "F": "--form", "T": "--upload-file", "K": "--config", "E": "--cert", "r": "--range",
    "z": "--time-cond", "y": "--speed-time", "Y": "--speed-limit", "C": "--continue-at", "Q": "--quote",
    "U": "--proxy-user", "D": "--dump-header",
}  # fmt: skip
#: The short options that take no value and have a long name a reader may list.
FLAGS = {"s": "--silent", "S": "--show-error", "G": "--get"}
#: Every option whose next word is its value, and so neither a URL nor a body.
VALUED = DATA | frozenset(SHORT.values()) | frozenset((
    "--url", "--connect-timeout", "--retry", "--retry-delay", "--retry-max-time", "--cacert", "--capath",
    "--key", "--resolve", "--unix-socket", "--form-string", "--oauth2-bearer", "--max-redirs",
    "--limit-rate", "--interface", "--ciphers", "--proto", "--proto-default", "--noproxy", "--trace",
    "--trace-ascii", "--stderr", "--aws-sigv4", "--tls-max", "--pinnedpubkey",
))  # fmt: skip

NO_VALUE = "a data option with no value: curl stops on it and sends nothing"


@dataclass
class Body:
    text: str = ""
    #: What holds the body when the page does not.
    hidden: str = ""
    broken: str = ""
    #: Sent by `--data-urlencode`: the content leaves URL-encoded, never as JSON.
    url_encoded: bool = False


@dataclass
class Request:
    line: int
    method: str = ""
    #: The values of `--url`, in order.
    urls: list[str] = field(default_factory=list)
    #: The words that are no option and no option's value: URLs to curl.
    plain: list[str] = field(default_factory=list)
    bodies: list[Body] = field(default_factory=list)
    query: bool = False
    #: The values of `-H`/`--header`, in order.
    headers: list[str] = field(default_factory=list)
    #: Every option given, by the name it is read under, in order.
    options: list[str] = field(default_factory=list)
    #: A finding that needs no schema, and a reason not to judge at all.
    broken: str = ""
    unjudged: str = ""

    def targets(self) -> list[str]:
        """Every URL curl sends this request to: `--url` values, then the plain words."""
        return self.urls + self.plain


def _from_standard_input(stdin: shell.Stdin | None) -> Body:
    if stdin is None:
        return Body(hidden="standard input, which nothing on the page feeds")
    if stdin.kind == "a here-document":
        return Body(text=stdin.text)
    return Body(hidden=f"standard input, fed by {stdin.kind}")


def _body(name: str, value: shell.Word | None, stdin: shell.Stdin | None) -> Body:
    if value is None:
        return Body(broken=NO_VALUE)
    if value.hidden:
        return Body(hidden=value.hidden)
    if name == "--data-urlencode":
        return Body(text=value.text, url_encoded=True)
    if name == "--data-raw" or not value.text.startswith("@"):
        return Body(text=value.text)
    return _from_standard_input(stdin) if value.text == "@-" else Body(hidden=f"the file `{value.text[1:]}`")


class Arguments:
    """The words after the command word, read into requests."""

    def __init__(self, command: shell.Command, words: list[shell.Word]) -> None:
        self.stdin, self.rest = command.stdin, iter(words)
        self.request = Request(command.line)

    def requests(self) -> Iterator[Request]:
        for word in self.rest:
            if word.text == "--next":
                yield self.request
                self.request = Request(word.line)
            else:
                self._argument(word)
        yield self.request

    def _argument(self, word: shell.Word) -> None:
        text = word.text
        if text.startswith("--"):
            self._option(text, None)
        elif text.startswith("-") and len(text) > 1:
            self._cluster(text)
        else:
            self.request.plain.append(text)

    def _cluster(self, text: str) -> None:
        """`-sS`, `-XPOST`, `-d'{}'`: the first letter that takes a value takes the rest."""
        for index, letter in enumerate(text[1:], start=2):
            if letter == "G":
                self.request.query = True
            if letter not in SHORT:
                self.request.options.append(FLAGS.get(letter, f"-{letter}"))
            else:
                glued = shell.Word(text[index:], self.request.line) if text[index:] else None
                self._option(SHORT[letter], glued)
                return

    def _option(self, name: str, glued: shell.Word | None) -> None:
        self.request.options.append(name)
        if name == "--get":
            self.request.query = True
        if name in VALUED:
            self._valued(name, glued or next(self.rest, None))

    def _valued(self, name: str, value: shell.Word | None) -> None:
        if name in DATA:
            self.request.bodies.append(_body(name, value, self.stdin))
        elif value is None:
            return
        elif name == "--request":
            self.request.method = value.text.upper()
        elif name == "--url":
            self.request.urls.append(value.text)
        elif name == "--header":
            self.request.headers.append(value.text)


def curl_at(command: shell.Command) -> int | None:
    """The index of the command's curl word, if it has one."""
    return next((index for index, word in enumerate(command.words) if shell.is_curl(word.text)), None)


def requests(command: shell.Command) -> list[Request]:
    """Every request of a curl command, one per `--next`; none when it is not curl's."""
    index = curl_at(command)
    return [] if index is None else list(Arguments(command, command.words[index + 1 :]).requests())
