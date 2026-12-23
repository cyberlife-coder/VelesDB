#!/usr/bin/env python3
"""Hold the body of every documented `curl` command to `docs/openapi.json`.

Why. A `curl ... -d '{...}'` example in README.md or under docs/ is a second
copy of a request schema whose first copy is the spec, and nothing compared
them. No request type of the server refuses an unknown field, so an example
with a renamed field is not refused for it: the request runs as if the field
were absent, and the reader gets something other than what the page says.

What is read
============
Every code region of `README.md` and `docs/**/*.md`: fenced blocks (also in a
list or a blockquote), indented blocks, `<pre>` blocks and code spans written
on one line. `scripts/doc_shell_lexer.py` reads each region from its first
character, command by command, as POSIX shell, PowerShell or cmd according to
the fence language. A command is curl's when one of its words is `curl` or
`curl.exe` by base name, in any case: `sudo curl`, `/usr/bin/curl` and
`ID=$(curl ...)` are read alike. A run of comment lines that starts with the
command word is read as the command it comments out. A here-document fed to a
shell (`sh`, `bash`, `zsh`, `ksh`, `dash`) that reads it as its script (no
`-c`, and no script operand unless `-s` is given) is read as shell too. The
value of `-o`, `+o`, `-O`, `+O`, `--rcfile` and `--init-file` is no script
operand, and a shell run through `sudo`, `env`, `time`, `nice`, `command` or
`exec` (`PREFIXES`, with their options) is read the same way; what is still
not read is listed in `scripts/guards.json`.

The words after the command word are curl's arguments (a data option and its
value, glued or not, the options that take a value, `--next`), read by
`scripts/doc_curl_arguments.py`, which `replay-doc-commands.py` reads them
with too. Every URL of a
request is judged: its `--url` values and the plain words that look like a
URL, or the first plain word when none does. The method is the last `-X`, or
POST with a body and GET with `-G`. Only a request carrying a data option is
judged.

What is judged
==============
The request is matched to an operation by method and path, a leading `/v1`
dropped. On a local host or a host held in a variable the request must match
one. Then, at the top level of the body only:

- an unknown field on a closed schema, a missing required field, a field
  written twice;
- a body that is empty, is not JSON or is not an object, an elision (`...`)
  being read as one;
- a method the route does not have, a body sent to an operation without one;
- a data option with no value, or on a line of its own after a curl command,
  or cut from its curl command by an unquoted `&` glued into the URL
  (`/points?wait=true&ordering=strong -d ...`);
- a body the page does not hold: a file, a variable, the output of a command,
  a standard input fed by a pipe or a file. A here-document is on the page and
  is judged like a body written in the command;
- a `--data-urlencode` body in a command whose `-H` says JSON: curl sends the
  content URL-encoded, never as JSON. Without such a header the body is
  printed as `not judged`;
- a quote, a substitution or a here-document that is never closed in a shell
  block or in one with no language, when the word `curl` and a data option
  stand in what it cuts, from the command it cuts to the end of the block;
- a quoted string that runs over a line break and holds, after it, a curl
  command with a data option: the apostrophe of `echo it's ready` and the one
  of `echo it's done` make one string of the command between them.

Printed as `not judged` and counted, without failing: an operation whose body
is not JSON; data that `-G` turns into a query string; on a host that is
neither local nor a variable, a path no route matches or a body the page does
not hold; and the same unclosed construct or quoted string in a block of
another language.

What is not read at all is declared in `blind_spot` of `scripts/guards.json`
and pinned by `NotReadTests` in the self-test.

Exit code
=========
0 when every body read agrees with its schema, 1 on any finding, 2 when the
guard could not read what it judges: no page to read or one that is not
UTF-8, a spec that is missing or is not one, a `$ref` the spec does not
define or a JSON body it gives no schema, met on the way to a verdict. That
answer is one line and never a traceback.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from dataclasses import dataclass, field
from pathlib import Path
from typing import Iterator

sys.path.insert(0, str(Path(__file__).resolve().parent))

import doc_shell_lexer as shell  # noqa: E402  (a sibling module, not a package)
from doc_curl_arguments import DATA, Body, Request, curl_at, requests  # noqa: E402

SPEC = "docs/openapi.json"
JSON = "application/json"
NAME = "check-curl-openapi"

URL = re.compile(r"(?:[A-Za-z][A-Za-z0-9+.-]*://)?(?P<authority>[^/?#]*)(?P<path>/[^?#]*)?")
LOOKS_LIKE_A_URL = re.compile(r"://|^(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])(?=[:/]|$)", re.IGNORECASE)
LOCAL = re.compile(r"(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])(?::[^:@/]*)?", re.IGNORECASE)
#: A host written as a variable: `$HOST`, `${HOST}`, `$(cmd)`, `$env:HOST`, `%HOST%`, `<host>`, `{host}`.
VARIABLE = re.compile(r"\$\{?[A-Za-z_]|\$\(|%[A-Za-z_]\w*%|<[^<>]+>|\{[^{}]+\}")
V1 = re.compile(r"^/v1(?=/|$)")
STRING = re.compile(r'("(?:[^"\\]|\\.)*")')
DOTS = r"(?:\.\.\.|…)"
#: An elision outside a string, and what stands for it.
ELISIONS = (
    (re.compile(rf"(?<=:)\s*{DOTS}"), " null"),
    (re.compile(rf",\s*{DOTS}\s*(?=[\]}}])"), ""),
    (re.compile(rf"{DOTS}\s*,"), ""),
    (re.compile(rf"(?<=[\[{{])\s*{DOTS}\s*(?=[\]}}])"), ""),
)
CURL_IN_TEXT = re.compile(r"(?:^|[\s;|&(`$/\\])curl(?:\.exe)?(?=\s)", re.IGNORECASE)
DATA_IN_TEXT = re.compile(r"(?:^|\s)(?:-[A-Za-z]*d|--data(?:-raw|-binary|-ascii|-urlencode)?|--json)(?=[\s'\"@{$]|$)")

STRAY = (
    "a data option on a line of its own: the curl command above ended at a comment or at a line break "
    "that is not continued, and never sends this body"
)
CUT_BY_AMPERSAND = (
    "an unquoted `&` ends the curl command before this data option: the shell runs what stands before it "
    "in the background and never sends the body; quote the URL"
)
WRITE_IT = "write the JSON in the command or in a here-document"
INSIDE_A_STRING = "a curl command with a data option stands inside a quoted string"
URL_ENCODED = "--data-urlencode does not send JSON: it URL-encodes its content (`{` leaves as `%7B`)"
JSON_CONTENT_TYPE = re.compile(r"\s*content-type\s*:\s*application/json\b", re.IGNORECASE)
#: The programs that read a here-document fed to them as their script.
SHELL_PROGRAMS = frozenset(("sh", "bash", "zsh", "ksh", "dash"))
#: The long options of a shell whose value is the next word, never its script.
SHELL_VALUED = frozenset(("--rcfile", "--init-file"))


@dataclass(frozen=True)
class Prefix:
    """A command word that runs the rest of its line: the short options whose
    value follows (glued or as the next word), the long ones whose value is
    the next word, the short ones after which it runs nothing, and whether
    `NAME=value` words come before the command."""

    valued: str = ""
    valued_long: frozenset[str] = frozenset()
    stops: str = ""
    assignments: bool = False


#: The command prefixes a shell is read through: `sudo bash <<EOF`,
#: `env -i FOO=1 sh <<EOF`. A prefix this table does not name hides the shell.
PREFIXES = {
    "sudo": Prefix("CDghprRtTuU", frozenset((
        "--chdir", "--close-from", "--group", "--host", "--prompt", "--role", "--type",
        "--command-timeout", "--other-user", "--user", "--chroot",
    )), "lvVkK"),
    "env": Prefix("uCS", frozenset(("--unset", "--chdir", "--split-string")), assignments=True),
    "time": Prefix("fo", frozenset(("--format", "--output"))),
    "nice": Prefix("n", frozenset(("--adjustment",))),
    "command": Prefix(stops="vV"),
    "exec": Prefix("a"),
}  # fmt: skip


class CannotRun(Exception):
    """The guard could not read what it judges; the answer is 2, never 0."""


@dataclass
class Verdict:
    line: int
    label: str = ""
    findings: list[str] = field(default_factory=list)
    unjudged: str = ""


# -- the spec -------------------------------------------------------------


class _Object(dict):
    """A JSON object that remembers each name it was written with."""

    def __init__(self, pairs: list[tuple[str, object]]) -> None:
        super().__init__(pairs)
        self.names = [name for name, _ in pairs]


class Spec:
    def __init__(self, document: object) -> None:
        paths = document.get("paths") if isinstance(document, dict) else None
        if not isinstance(paths, dict) or not paths:
            raise CannotRun(f"{SPEC} declares no path")
        self.document = document
        self.routes = [(path.strip("/").split("/"), path, operations) for path, operations in paths.items()]

    @classmethod
    def read(cls, root: Path) -> "Spec":
        try:
            return cls(json.loads((root / SPEC).read_text(encoding="utf-8")))
        except (OSError, ValueError) as error:
            raise CannotRun(f"{SPEC} cannot be read: {error}") from error

    def route(self, path: str) -> tuple[str, dict] | None:
        """The route `path` matches, a literal segment winning over a parameter."""
        segments = V1.sub("", path).strip("/").split("/")
        scored = [(_score(template, segments), route, operations) for template, route, operations in self.routes]
        matching = [entry for entry in scored if entry[0] is not None]
        return max(matching, key=lambda entry: entry[0])[1:] if matching else None

    def schema(self, schema: dict) -> tuple[str, dict]:
        """`(name, schema)` with its reference followed and its `allOf` merged."""
        name = ""
        while "$ref" in schema:
            name = schema["$ref"].rsplit("/", 1)[-1]
            schema = self._component(name)
        if "allOf" in schema:
            schema = _merged([self.schema(member)[1] for member in schema["allOf"]])
        return name, schema

    def _component(self, name: str) -> dict:
        try:
            return self.document["components"]["schemas"][name]
        except (KeyError, TypeError) as error:
            raise CannotRun(f"{SPEC}: a `$ref` names `{name}`, which is not under components/schemas") from error


def _merged(members: list[dict]) -> dict:
    """One schema for the members of an `allOf`: closed when each of them is."""
    merged: dict = {"properties": {}, "required": []}
    for member in members:
        merged["properties"].update(member.get("properties", {}))
        merged["required"] += member.get("required", [])
    if not all(_closed(member) for member in members):
        merged["additionalProperties"] = {}
    return merged


def _score(template: list[str], segments: list[str]) -> int | None:
    if len(template) != len(segments):
        return None
    score = 0
    for expected, written in zip(template, segments):
        if expected == written:
            score += 1
        elif not (expected.startswith("{") and written):
            return None
    return score


def _closed(schema: dict) -> bool:
    """False for a schema that accepts a field it does not name."""
    extra = schema.get("additionalProperties")
    return bool(schema.get("properties")) and extra in (None, False) and not {"oneOf", "anyOf"} & schema.keys()


# -- from a command to its requests ---------------------------------------


def _is_data_option(text: str) -> bool:
    return text in DATA or (text.startswith("-") and not text.startswith("--") and "d" in text)


def _command_requests(command: shell.Command, after_curl: bool) -> Iterator[Request]:
    if curl_at(command) is not None:
        yield from (request for request in requests(command) if request.bodies)
    elif after_curl and _cut_off(command):
        yield Request(command.line, broken=_cut_off(command))


def _cut_off(command: shell.Command) -> str:
    """How a data option came to stand in a command that is not curl's, after one that is.

    A line of options with no command word, or what follows an `&` glued into
    the words around it. Empty for anything else: `curl ... & docker run -d`
    is two commands that were meant as two.
    """
    texts = [word.text for word in command.words]
    if not any(_is_data_option(text) for text in texts):
        return ""
    if texts[0].startswith("-"):
        return STRAY
    return CUT_BY_AMPERSAND if command.follows == "&" and command.glued else ""


def _commented(comments: list[shell.Comment], language: str) -> list[shell.Command]:
    """The commands of each run of comment lines that starts with the command word."""
    commands: list[shell.Command] = []
    run: list[shell.Comment] = []
    for comment in [*comments, shell.Comment(-1, "")]:
        if run and comment.line != run[-1].line + 1:
            commands += shell.lex("\n".join(line.text for line in run), language, run[0].line).commands
            run = []
        if run or shell.is_curl((comment.text.split() or [""])[0]):
            run.append(comment)
    return commands


def _hides_a_body(unread: shell.Unread) -> bool:
    return bool(CURL_IN_TEXT.search(unread.text) and DATA_IN_TEXT.search(unread.text))


def _unclosed(region: shell.Region, unread: shell.Unread) -> Request:
    if region.language in shell.SHELLS:
        what = f"a {unread.what} opened here is never closed, and a curl command with a body is in what it cuts"
        return Request(unread.line, broken=what)
    reason = (
        f"this `{region.language}` block is not shell: a {unread.what} opens here and does not close, "
        "and the curl command with a data option after it was not read"
    )
    return Request(unread.line, unjudged=reason)


def _swallowed(region: shell.Region, word: shell.Word) -> Iterator[Request]:
    """The finding for a word that holds a curl command after a line break.

    Only a quote carries a blank over a line break, so only a quoted string
    can hold one. What follows the first line break of the word is read as a
    region of its own: a request in it is a command the shell never runs.
    """
    _, line_break, rest = word.source.partition("\n")
    if not (line_break and CURL_IN_TEXT.search(rest)):
        return
    if next(_region_requests(shell.Region(word.line + 1, region.language, rest)), None) is None:
        return
    if region.language in shell.SHELLS:
        yield Request(word.line, broken=f"{INSIDE_A_STRING}: the string opens here and closes after the command")
    else:
        yield Request(word.line, unjudged=f"this `{region.language}` block is not shell: {INSIDE_A_STRING}, and was not read")


def _shell_option(word: str) -> tuple[str, int]:
    """The letters a shell option sets, and how many words it spans.

    `-o pipefail`, `+o posix`, `-O extglob`, `+O extglob`, `-eo pipefail`:
    the letter `o` or `O` takes the next word as its value, and so do
    `--rcfile` and `--init-file`. Another long option (`--norc`) sets no letter.
    """
    if word.startswith("--"):
        return "", 2 if word in SHELL_VALUED else 1
    letters = word[1:]
    width = 2 if "o" in letters or "O" in letters else 1
    return (letters if word.startswith("-") else ""), width


def _shell_arguments(words: list[str]) -> tuple[set[str], list[str]]:
    """The short option letters of a shell's arguments, and its operands.

    An option's value is neither; after `--` every word is an operand.
    """
    letters: set[str] = set()
    operands: list[str] = []
    at = 0
    while at < len(words) and words[at] != "--":
        if words[at].startswith(("-", "+")):
            set_here, width = _shell_option(words[at])
            letters |= set(set_here)
            at += width
        else:
            operands.append(words[at])
            at += 1
    return letters, operands + words[at + 1 :]


def _option_width(word: str, prefix: Prefix) -> int | None:
    """How many words a prefix's option spans, or None when the prefix then runs nothing."""
    if word.startswith("--"):
        return 2 if word in prefix.valued_long else 1
    for index, letter in enumerate(word[1:], start=1):
        if letter in prefix.stops:
            return None
        if letter in prefix.valued:
            return 1 if index < len(word) - 1 else 2
    return 1


def _after_prefix(words: list[str], prefix: Prefix) -> list[str] | None:
    """The command a prefix runs, its options and assignments taken off; None when it runs none."""
    at = 0
    while at < len(words):
        word = words[at]
        if word == "--":
            return words[at + 1 :]
        if not (word.startswith("-") or (prefix.assignments and "=" in word)):
            return words[at:]
        width = 1 if not word.startswith("-") else _option_width(word, prefix)
        if width is None:
            return None
        at += width
    return None


def _run_command(words: list[str]) -> list[str] | None:
    """The command a line runs once every prefix of `PREFIXES` is taken off."""
    while words and Path(words[0]).name in PREFIXES:
        words = _after_prefix(words[1:], PREFIXES[Path(words[0]).name])
        if words is None:
            return None
    return words or None


def _reads_its_script(words: list[str]) -> bool:
    """A shell reads its standard input as its script with no `-c` and no
    script operand, or with `-s` (`bash -s -- arg`)."""
    letters, operands = _shell_arguments(words)
    return "c" not in letters and (not operands or "s" in letters)


def _script(command: shell.Command) -> shell.Region | None:
    """The here-document a shell runs as its script, read as a region of its own."""
    stdin = command.stdin
    if not command.words or stdin is None or stdin.kind != "a here-document":
        return None
    texts = _run_command([word.text for word in command.words])
    if texts is None or Path(texts[0]).name not in SHELL_PROGRAMS or not _reads_its_script(texts[1:]):
        return None
    return shell.Region(stdin.line + 1, "sh", stdin.text)


def _region_requests(region: shell.Region) -> Iterator[Request]:
    """Every request a code region holds, and what in it could not be read."""
    lexed = shell.lex(region.text, region.language, region.line)
    commands = lexed.commands + _commented(lexed.comments, region.language)
    after_curl = False
    for command in sorted(commands, key=lambda command: command.line):
        yield from _command_requests(command, after_curl)
        for word in command.words:
            yield from _swallowed(region, word)
        script = _script(command)
        if script is not None:
            yield from _region_requests(script)
        after_curl = curl_at(command) is not None
    if lexed.unread and _hides_a_body(lexed.unread):
        yield _unclosed(region, lexed.unread)


def page_requests(markdown: str) -> Iterator[Request]:
    """Yield every curl request of the page that carries a data option."""
    for region in shell.code_regions(markdown):
        yield from _region_requests(region)


# -- from a request to its verdict ----------------------------------------


def _loads(text: str) -> object:
    """Parse a body, reading an elision outside a string as one."""
    try:
        return json.loads(text, object_pairs_hook=_Object)
    except ValueError as strict:
        pieces = STRING.split(text)
        for index in range(0, len(pieces), 2):
            for pattern, stands_for in ELISIONS:
                pieces[index] = pattern.sub(stands_for, pieces[index])
        try:
            return json.loads("".join(pieces), object_pairs_hook=_Object)
        except ValueError:
            raise strict from None


def _field_findings(names: list[str], name: str, schema: dict) -> list[str]:
    properties = schema.get("properties", {})
    findings = [f"field `{field}` is written {names.count(field)} times" for field in dict.fromkeys(names) if names.count(field) > 1]
    if _closed(schema):
        known = ", ".join(sorted(properties))
        findings += [f"unknown field `{field}`; `{name}` has: {known}" for field in dict.fromkeys(names) if field not in properties]
    return findings + [f"required field `{field}` is missing" for field in schema.get("required", []) if field not in names]


def _body_findings(text: str, name: str, schema: dict) -> list[str]:
    if not text.strip():
        return ["the body is empty"]
    try:
        value = _loads(text)
    except ValueError as error:
        return [f"the body is not JSON ({error})"]
    if not isinstance(value, _Object):
        return [f"the body is not a JSON object, and `{name}` is one"]
    return _field_findings(value.names, name, schema)


def _judge_body(verdict: Verdict, body: Body, ours: bool, schema: tuple[str, dict]) -> None:
    if body.broken:
        verdict.findings.append(body.broken)
    elif not body.hidden:
        verdict.findings += _body_findings(body.text, *schema)
    elif ours:
        verdict.findings.append(f"the body is in {body.hidden}, which the guard does not read: {WRITE_IT}")
    else:
        verdict.unjudged = f"the body is in {body.hidden}, on a host that is not this server"


def _routed(spec: Spec, request: Request, route: tuple[str, dict], ours: bool) -> Verdict:
    template, operations = route
    method = request.method or ("GET" if request.query else "POST")
    verdict = Verdict(request.line, f"{method} {template}")
    operation = operations.get(method.lower())
    if operation is None:
        answers = ", ".join(sorted(name.upper() for name in operations))
        verdict.findings.append(f"`{verdict.label}` is not an operation; the route answers {answers}")
    elif request.query:
        verdict.unjudged = "`-G` turns the data into a query string: no body is sent"
    else:
        _judge_bodies(spec, request, operation, verdict, ours)
    return verdict


def _judge_bodies(spec: Spec, request: Request, operation: dict, verdict: Verdict, ours: bool) -> None:
    content = operation.get("requestBody", {}).get("content")
    if content is None:
        verdict.findings.append(f"`{verdict.label}` takes no body")
    elif JSON not in content:
        verdict.unjudged = f"the body of `{verdict.label}` is not JSON ({', '.join(content)})"
    elif not isinstance(content[JSON].get("schema"), dict):
        raise CannotRun(f"{SPEC}: the JSON body of `{verdict.label}` declares no schema")
    else:
        schema = spec.schema(content[JSON]["schema"])
        for body in request.bodies:
            if body.url_encoded:
                _judge_url_encoded(verdict, request)
            else:
                _judge_body(verdict, body, ours, schema)


def _judge_url_encoded(verdict: Verdict, request: Request) -> None:
    """`--data-urlencode` content is no JSON body: a finding when the command says JSON."""
    if any(JSON_CONTENT_TYPE.match(header) for header in request.headers):
        verdict.findings.append(URL_ENCODED)
    else:
        verdict.unjudged = "--data-urlencode sends a URL-encoded form, not a JSON body"


def _unrouted(request: Request, url: str, path: str | None, ours: bool) -> Verdict:
    if not url:
        reason = "the command shows no URL"
    elif not path:
        reason = f"`{url}` shows no path to match a route of {SPEC}"
    else:
        reason = f"no route of {SPEC} matches `{path}`"
    if ours:
        return Verdict(request.line, url, findings=[reason])
    return Verdict(request.line, url, unjudged=f"{reason}, on a host that is not this server")


def judge(spec: Spec, request: Request, url: str) -> Verdict:
    """What `request`, sent to `url`, is held to."""
    if request.broken or request.unjudged:
        return Verdict(request.line, findings=[request.broken] if request.broken else [], unjudged=request.unjudged)
    found = URL.match(url)
    authority = found["authority"]
    ours = not authority or bool(LOCAL.fullmatch(authority.rsplit("@", 1)[-1]) or VARIABLE.search(authority))
    route = spec.route(found["path"]) if found["path"] else None
    if route is None:
        return _unrouted(request, url, found["path"], ours)
    return _routed(spec, request, route, ours)


def _urls(request: Request) -> list[str]:
    """Its `--url` values and the plain words that look like a URL, or the first plain word."""
    urls = request.urls + [word for word in request.plain if LOOKS_LIKE_A_URL.search(word)]
    return urls or request.plain[:1] or [""]


def verdicts(spec: Spec, markdown: str) -> Iterator[Verdict]:
    """Yield a verdict for every URL of every request that carries a data option."""
    for request in page_requests(markdown):
        for url in _urls(request):
            yield judge(spec, request, url)


# -- the report -----------------------------------------------------------


def documented_pages(root: Path) -> list[Path]:
    """`README.md` and every Markdown page below `docs/`, in a stable order."""
    pages = [root / "README.md", *sorted((root / "docs").rglob("*.md"))]
    return [page for page in pages if page.is_file()]


def _lines(where: str, verdict: Verdict, verbose: bool) -> list[str]:
    if verdict.findings:
        label = f"{verdict.label}: " if verdict.label else ""
        return [f"{where}: {label}{finding}" for finding in verdict.findings]
    if verdict.unjudged:
        return [f"{where}: not judged: {verdict.unjudged}"]
    return [f"{where}: ok: {verdict.label}"] if verbose else []


def run(root: Path, verbose: bool) -> int:
    """Confront every documented curl body under `root` with the spec."""
    spec = Spec.read(root)
    pages = documented_pages(root)
    if not pages:
        raise CannotRun(f"no README.md and no page under docs/ in {root}")
    counts = {"finding": 0, "not judged": 0, "ok": 0}
    for page in pages:
        relative = page.relative_to(root).as_posix()
        for verdict in verdicts(spec, _text(page, relative)):
            counts["finding" if verdict.findings else "not judged" if verdict.unjudged else "ok"] += 1
            print("\n".join(_lines(f"{relative}:{verdict.line}", verdict, verbose)), end="\n" if verbose or not _ok(verdict) else "")
    return _summary(counts)


def _text(page: Path, relative: str) -> str:
    try:
        return page.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as error:
        raise CannotRun(f"{relative} cannot be read: {error}") from error


def _ok(verdict: Verdict) -> bool:
    return not verdict.findings and not verdict.unjudged


def _summary(counts: dict[str, int]) -> int:
    aside = f"; {counts['not judged']} not judged, listed above" if counts["not judged"] else ""
    if counts["finding"]:
        total = sum(counts.values())
        print(
            f"{NAME}: findings in {counts['finding']} of {total} curl requests carrying a body, read against "
            f"{SPEC}{aside}. Correct the example; if the schema is what is wrong, correct the handler's type "
            "and regenerate the spec."
        )
        return 1
    print(f"{NAME}: {counts['ok']} curl bodies checked against {SPEC}, all match{aside}")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--verbose", action="store_true", help="List every body read, not only the findings")
    args = parser.parse_args(argv)
    try:
        return run(args.root, args.verbose)
    except CannotRun as error:
        print(f"{NAME}: cannot run: {error}")
        return 2


if __name__ == "__main__":
    sys.exit(main())
