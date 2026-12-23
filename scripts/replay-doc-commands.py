#!/usr/bin/env python3
"""Run the curl commands of a guide against a server, in page order.

Why. A cookbook page is a program nobody runs. Each recipe of the REST tour was
right when it was written, and the page as a whole was not: an edge was added
before its nodes existed, a collection deleted in section 1 was searched in
section 3. Comparing bodies with the OpenAPI schema (`check-curl-openapi.py`)
cannot see that; only running the page top to bottom can.

What it does. For each page of `PAGES`, every code block labelled as shell
(`bash`, `sh`, `shell`, `zsh`, `console`) is read by `doc_shell_lexer.py`, and
each command whose first word is `curl` is run with the real `curl`, with the
words the page wrote. Only one thing is changed: a word that is a URL on the
server the page names (`http://localhost:8080`) starts with `--server` instead.
curl is started with `-q` as its first argument, so it reads no `.curlrc`: a
proxy or a resolve rule of the user's own is never applied to the replay.
The status of the answer is then held to what the page announces:

  * any 2xx, when the page says nothing;
  * exactly the status of a comment `# expects HTTP <three digits>` written on
    the line right above the command. This is the one marker, and the reader
    of the page sees it too: an example shown for its error says so.

The replay expands nothing and feeds nothing: a command with a variable or a
substitution, one that carries an option outside `OPTIONS`, a command fed by
a pipe or a file, one that carries `--next`,
one where `curl` is not the first word, one that names several URLs or none,
and one that sends a request anywhere but the server of the page are
findings, and are not run. The URLs of a command are read as curl reads them
(`doc_curl_arguments.py`, the reader the curl guard uses): the plain words
and the values of `--url`, never the value of another option such as
`-e`/`--referer` or `-H`. A URL is the server of the page when its scheme,
host and port are those of `http://localhost:8080`, with no user in it.

The options are held fail closed. `OPTIONS` lists the ones a command may
carry: the method, a header, a body (`-d` and its forms, `--json`), `-G`,
`--url`, `-s` and `-S`. Every other option is a finding and the command is
not run, whatever it does: a proxy (`-x`, `--preproxy`, `--socks5`), a
resolve or connect-to rule, a config file (`-K`), a socket or an interface
would send the request somewhere other than `--server`, and `-L`, `-f`,
`-o`, `-w` or `-I` would change what comes back. A short option this module
cannot name is reported as its letter.

An announcement with no command under it, or written another way, is a
finding too.

What it leaves aside is printed as `not run` and counted: a command that is
not curl (`velesdb-server ...`, the `jq` after a pipe), and a curl command
outside a block labelled as shell.

It needs a fresh server. The page creates what it then reads, so a second run
against the same data directory answers 409 where the page expects 201.

Exit codes
==========
0 when every command run answered the status its page announces, 1 on any
finding, 2 when the replay could not run: a listed page is missing, `curl`
cannot be started or exits non-zero (no server at `--server`, an option it
does not know), or its output holds no status.
"""

from __future__ import annotations

import argparse
import re
import shlex
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from urllib.parse import urlsplit

sys.path.insert(0, str(Path(__file__).resolve().parent))

import doc_curl_arguments as curl_arguments  # noqa: E402  (a sibling module, not a package)
import doc_shell_lexer as shell  # noqa: E402

NAME = "replay-doc-commands"
#: The pages replayed, in this order, each against the same server.
PAGES = ("docs/guides/SERVER_REST_TOUR.md", "docs/guides/SEARCH_MODES.md")
#: The server a replayed page names in its commands.
ORIGIN = "http://localhost:8080"
SHELLS = frozenset(("bash", "sh", "shell", "zsh", "console"))
MARKER = re.compile(r"expects HTTP (\d{3})")
LOOKS_LIKE_A_MARKER = re.compile(r"expects?\s+HTTP\b", re.IGNORECASE)
MARKER_FORM = "`# expects HTTP <three digits>`"
#: Seconds curl waits for one answer. A stream that never ends is cut here.
MAX_TIME = "60"
STATUS = re.compile(r"\d{3}")
SERVER = re.compile(r"https?://[^/\s]+")
#: The curl options a replayed command may carry, by the name
#: `doc_curl_arguments.py` reads them under. Each one shapes the request
#: (method, header, body, query) or quiets curl; none changes where the request
#: goes, how it is routed or what curl prints. Any other option is a finding.
OPTIONS = frozenset((
    "--request", "--header", "--data", "--data-raw", "--data-binary", "--data-ascii", "--data-urlencode",
    "--json", "--get", "--url", "--silent", "--show-error",
))  # fmt: skip


class CannotRun(Exception):
    """The replay could not run; the answer is 2, never a verdict on a page."""


@dataclass
class Step:
    """One curl command of a page."""

    line: int
    #: The words after `curl`, as the page wrote them.
    words: list[str]
    stdin: str = ""
    #: The status the page announces; empty for any 2xx.
    expected: str = ""
    #: Why the command cannot be run as a shell would run it.
    refused: str = ""


@dataclass
class Page:
    steps: list[Step] = field(default_factory=list)
    #: `(line, reason)` of what was left aside.
    not_run: list[tuple[int, str]] = field(default_factory=list)
    #: `(line, text)` of what is wrong with the page besides a status.
    findings: list[tuple[int, str]] = field(default_factory=list)


# -- reading a page -------------------------------------------------------


def _expanded(command: shell.Command, _words: list[str]) -> str:
    expands = any(word.expands for word in command.words)
    return "a shell would expand part of it (a variable or a substitution), and the replay expands nothing" if expands else ""


def _is_origin(url: str) -> bool:
    """True for a URL on the server of the page: its scheme, host and port, and no user."""
    try:
        parts = urlsplit(url)
        port = parts.port
    except ValueError:
        return False
    named = (parts.scheme, parts.hostname, port, parts.username)
    return named == ("http", "localhost", 8080, None) and url.startswith(ORIGIN)


def _unlisted(command: shell.Command, _words: list[str]) -> str:
    """The first option outside `OPTIONS`: unknown, it may send the request elsewhere."""
    given = (option for request in curl_arguments.requests(command) for option in request.options)
    other = next((option for option in given if option not in OPTIONS), "")
    return f"`{other}` is not an option the replay runs (it runs only {', '.join(sorted(OPTIONS))})" if other else ""


def _several(command: shell.Command, _words: list[str]) -> str:
    requests = curl_arguments.requests(command)
    if len(requests) > 1:
        return "`--next` makes it several requests with one status to announce"
    if len(requests[0].targets()) > 1:
        return "it names several URLs, which curl sends as several requests with one status to announce"
    return ""


def _fed(command: shell.Command, _words: list[str]) -> str:
    if command.stdin is None or command.stdin.kind == "a here-document":
        return ""
    return f"its standard input is {command.stdin.kind}, which the replay does not feed"


def _elsewhere(command: shell.Command, _words: list[str]) -> str:
    """Why a request target is not the server of the page; an option's value is no target."""
    targets = curl_arguments.requests(command)[0].targets()
    if not targets:
        return "it names no URL"
    foreign = next((target for target in targets if not _is_origin(target)), "")
    return f"`{foreign}` is not {ORIGIN}, the server of the page" if foreign else ""


#: Why a curl command is not run, first reason first.
REFUSALS = (_expanded, _unlisted, _several, _fed, _elsewhere)


def _refusal(command: shell.Command) -> str:
    words = [word.text for word in command.words[1:]]
    return next((reason for reason in (rule(command, words) for rule in REFUSALS) if reason), "")


def _step(command: shell.Command, expected: str) -> Step:
    stdin = command.stdin.text if command.stdin is not None else ""
    return Step(command.line, [word.text for word in command.words[1:]], stdin, expected, _refusal(command))


def _has_curl(command: shell.Command) -> bool:
    return any(shell.is_curl(word.text) for word in command.words)


def _read_command(page: Page, command: shell.Command, expected: str) -> None:
    first = command.words[0].text
    if shell.is_curl(first):
        page.steps.append(_step(command, expected))
    elif _has_curl(command):
        page.steps.append(Step(command.line, [], refused=f"`curl` is not its first word (`{first}` is)"))
    else:
        page.not_run.append((command.line, f"`{first}` is not curl"))


def _read_markers(page: Page, comments: list[shell.Comment], starts: set[int]) -> dict[int, str]:
    """The status announced for the command starting on each line."""
    announced: dict[int, str] = {}
    for comment in comments:
        found = MARKER.fullmatch(comment.text)
        if found and comment.line + 1 in starts:
            announced[comment.line + 1] = found.group(1)
        elif found:
            page.findings.append((comment.line, "announces a status, and no curl command starts on the next line"))
        elif LOOKS_LIKE_A_MARKER.match(comment.text):
            page.findings.append((comment.line, f"looks like an announced status; the one form read is {MARKER_FORM}"))
    return announced


def _read_shell_block(page: Page, region: shell.Region) -> None:
    lexed = shell.lex(region.text, region.language, region.line)
    commands = [command for command in lexed.commands if command.words]
    starts = {command.line for command in commands if shell.is_curl(command.words[0].text)}
    announced = _read_markers(page, lexed.comments, starts)
    for command in commands:
        _read_command(page, command, announced.get(command.line, ""))
    if lexed.unread is not None:
        page.findings.append((lexed.unread.line, f"a {lexed.unread.what} opened here is never closed: the rest of the block was not read"))


def _read_other_region(page: Page, region: shell.Region) -> None:
    for command in shell.lex(region.text, region.language, region.line).commands:
        if command.words and shell.is_curl(command.words[0].text):
            page.not_run.append((command.line, "a curl command outside a block labelled as shell"))


def read_page(markdown: str) -> Page:
    """What a page holds for the replay: its steps, and what is left aside."""
    page = Page()
    for region in shell.code_regions(markdown):
        if region.language in SHELLS:
            _read_shell_block(page, region)
        else:
            _read_other_region(page, region)
    return page


# -- running it -----------------------------------------------------------


@dataclass
class Runner:
    curl: str
    server: str
    bodies: bool

    def answer(self, step: Step, where: str) -> tuple[str, str]:
        """The status and the body curl got for `step`."""
        words = [self.server + word[len(ORIGIN) :] if _is_origin(word) else word for word in step.words]
        # Neither ~/.curlrc nor a proxy of the environment may answer for the server.
        argv = [self.curl, "-q", "--noproxy", "*", "--silent", "--show-error", "--max-time", MAX_TIME, "--write-out", "\n%{http_code}", *words]
        try:
            with tempfile.TemporaryDirectory() as scratch:
                done = subprocess.run(argv, input=step.stdin.encode("utf-8"), capture_output=True, cwd=scratch, check=False)
        except OSError as error:
            raise CannotRun(f"`{self.curl}` cannot be started: {error}") from error
        if done.returncode != 0:
            raise CannotRun(f"{where}: curl exited {done.returncode}: {done.stderr.decode('utf-8', 'replace').strip()}")
        body, _, status = done.stdout.decode("utf-8", "replace").rpartition("\n")
        if not STATUS.fullmatch(status):
            raise CannotRun(f"{where}: curl printed no status, so the command changes what curl writes")
        return status, body

    def run_step(self, step: Step, where: str) -> bool:
        """Print the command and its verdict; True when it is as the page says."""
        shown = shlex.join(["curl", *step.words])
        if step.refused:
            print(f"{where}: not replayable: {step.refused}\n    {shown}")
            return False
        status, body = self.answer(step, where)
        print(f"{where}: {status} {shown}")
        if self.bodies:
            print("    " + body.strip().replace("\n", "\n    "))
        if status == step.expected or (not step.expected and status.startswith("2")):
            return True
        announced = step.expected or f"a 2xx status (no {MARKER_FORM} on the line above)"
        print(f"    ^ answered {status}; the page announces {announced}")
        return False


def replay_page(runner: Runner, relative: str, markdown: str) -> tuple[int, int, int]:
    """Run one page; the counts of commands run, of findings and of what was left aside."""
    page = read_page(markdown)
    events = [(step.line, step) for step in page.steps] + [(line, text) for line, text in page.not_run + page.findings]
    failed = len(page.findings)
    for line, event in sorted(events, key=lambda event: event[0]):
        if isinstance(event, Step):
            failed += not runner.run_step(event, f"{relative}:{line}")
        else:
            print(f"{relative}:{line}: {'not run: ' if (line, event) in page.not_run else ''}{event}")
    run = sum(not step.refused for step in page.steps)
    if run == 0:
        print(f"{relative}: no curl command to run in a block labelled as shell")
        failed += 1
    return run, failed, len(page.not_run)


def _plural(count: int, noun: str) -> str:
    return f"{count} {noun}{'' if count == 1 else 's'}"


def run(root: Path, runner: Runner) -> int:
    totals = [0, 0, 0]
    for relative in PAGES:
        path = root / relative
        if not path.is_file():
            raise CannotRun(f"{relative} is listed in PAGES and is not in {root}")
        counts = replay_page(runner, relative, path.read_text(encoding="utf-8"))
        totals = [total + count for total, count in zip(totals, counts)]
    ran, failed, aside = totals
    summary = f"{_plural(ran, 'command')} run{f', {aside} not run' if aside else ''} on {_plural(len(PAGES), 'page')} against {runner.server}"
    if failed:
        print(f"{NAME}: {_plural(failed, 'finding')}, listed above; {summary}. Correct the page, or announce the status with {MARKER_FORM}.")
        return 1
    print(f"{NAME}: {summary}; each answered the status its page announces")
    return 0


def _server(value: str) -> str:
    if not SERVER.fullmatch(value.rstrip("/")):
        raise argparse.ArgumentTypeError("a server is a scheme and a host, such as http://127.0.0.1:8080")
    return value.rstrip("/")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--server", type=_server, required=True, help=f"The running server that stands for {ORIGIN}")
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent.parent)
    parser.add_argument("--curl", default="curl", help="The curl executable to run")
    parser.add_argument("--bodies", action="store_true", help="Print each response under its command")
    args = parser.parse_args(argv)
    try:
        return run(args.root, Runner(args.curl, args.server, args.bodies))
    except CannotRun as error:
        print(f"{NAME}: cannot run: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
