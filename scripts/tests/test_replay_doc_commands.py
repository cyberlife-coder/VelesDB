"""Tests for scripts/replay-doc-commands.py: a guide's curl commands, run in
page order against a server, each held to the status the page announces.

The REST tour was a list of commands nobody had run top to bottom: an edge
added before its nodes, a search on a collection deleted three sections
earlier. The replay runs them. These tests hand it pages of their own and a
stand-in for `curl` that records what it was given and answers by URL
(`/missing` 404, `/boom` 500, `/refused` cannot connect, `/quiet` a body with
no status, anything else 200),
so each rule is seen to refuse; one test runs the real `curl` against a
listener of its own, to hold the options the replay passes to it.
"""

from __future__ import annotations

import contextlib
import http.server
import importlib.util
import io
import json
import os
import shutil
import stat
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

from scripts.tests import test_ci_gate_reachability as gates

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
SCRIPT_PATH = REPO_ROOT / "scripts" / "replay-doc-commands.py"
_SPEC = importlib.util.spec_from_file_location("replay_doc_commands", SCRIPT_PATH)
replay = importlib.util.module_from_spec(_SPEC)
sys.modules[_SPEC.name] = replay
_SPEC.loader.exec_module(replay)

PAGE = replay.PAGES[0]
#: The unit tests replay one page, written into a scratch root: the list is that page alone.
ONE_PAGE = mock.patch.object(replay, "PAGES", (PAGE,))
HOST = replay.ORIGIN
SERVER = "http://127.0.0.1:9"
DOUBLE = f"""#!{sys.executable}
import json, os, sys
args = sys.argv[1:]
url = next(arg for arg in args if arg.startswith("http"))
with open(os.environ["REPLAY_DOUBLE_LOG"], "a", encoding="utf-8") as log:
    log.write(json.dumps({{"argv": args, "stdin": sys.stdin.read() if "@-" in args else ""}}) + "\\n")
if "/refused" in url:
    sys.stderr.write("curl: (7) Failed to connect\\n")
    sys.exit(7)
if "/quiet" in url:
    sys.stdout.write("a body, and no status after it")
    sys.exit(0)
status = "404" if "/missing" in url else "500" if "/boom" in url else "200"
sys.stdout.write('{{"seen": true}}\\n' + status)
"""


def fence(*lines: str, language: str = "bash") -> str:
    return "\n".join((f"```{language}", *lines, "```", ""))


class Replay:
    """One run of the replay over a page, with the stand-in for curl."""

    def __init__(self, case: unittest.TestCase, page: "str | None", *extra: str) -> None:
        root = Path(tempfile.mkdtemp())
        case.addCleanup(shutil.rmtree, root)
        if page is not None:
            (root / PAGE).parent.mkdir(parents=True)
            (root / PAGE).write_text(page, encoding="utf-8")
        double, log = root / "curl-double", root / "calls.jsonl"
        double.write_text(DOUBLE, encoding="utf-8")
        double.chmod(double.stat().st_mode | stat.S_IXUSR)
        log.write_text("", encoding="utf-8")
        os.environ["REPLAY_DOUBLE_LOG"] = str(log)
        case.addCleanup(os.environ.pop, "REPLAY_DOUBLE_LOG", None)
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err), ONE_PAGE:
            self.code = replay.main(["--root", str(root), "--server", SERVER, "--curl", str(double), *extra])
        self.out, self.err = out.getvalue(), err.getvalue()
        self.calls = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]

    def urls(self) -> "list[str]":
        return [next(arg for arg in call["argv"] if arg.startswith("http")) for call in self.calls]


class RunTests(unittest.TestCase):
    def test_commands_run_in_page_order_against_the_server_given(self) -> None:
        page = "# Tour\n\n" + fence(f"curl {HOST}/v1/a") + "\nText.\n\n" + fence(
            f"curl -X POST {HOST}/v1/b \\",
            '  -H "Content-Type: application/json" \\',
            "  -d '{\"name\": \"two words\"}'",
            f"curl {HOST}/v1/c",
        )
        run = Replay(self, page)
        self.assertEqual(run.code, 0, run.out + run.err)
        self.assertEqual(run.urls(), [f"{SERVER}/v1/a", f"{SERVER}/v1/b", f"{SERVER}/v1/c"])
        second = run.calls[1]["argv"]
        self.assertEqual(second[second.index("-X") :][:6], ["-X", "POST", f"{SERVER}/v1/b", "-H", "Content-Type: application/json", "-d"])
        self.assertIn('{"name": "two words"}', second)

    def test_curl_reads_no_configuration_file(self) -> None:
        # `-q` must be the first argument, or curl has read ~/.curlrc (a
        # proxy, a resolve rule) before it sees it.
        run = Replay(self, "# Tour\n\n" + fence(f"curl {HOST}/v1/a"))
        self.assertEqual(run.code, 0, run.out + run.err)
        self.assertEqual(run.calls[0]["argv"][0], "-q")

    def test_each_command_is_printed_with_its_line_and_status(self) -> None:
        run = Replay(self, "# Tour\n\n" + fence(f"curl {HOST}/v1/a"))
        self.assertIn(f"{PAGE}:4: 200 curl {HOST}/v1/a", run.out)
        self.assertIn("1 command run", run.out)

    def test_a_here_document_is_what_curl_reads(self) -> None:
        run = Replay(self, fence(f"curl -d @- {HOST}/v1/a <<EOF", '{"k": 1}', "EOF"))
        self.assertEqual(run.code, 0, run.out + run.err)
        self.assertEqual(run.calls[0]["stdin"], '{"k": 1}\n')

    def test_the_response_is_printed_on_request(self) -> None:
        self.assertNotIn('{"seen": true}', Replay(self, fence(f"curl {HOST}/v1/a")).out)
        self.assertIn('{"seen": true}', Replay(self, fence(f"curl {HOST}/v1/a"), "--bodies").out)


class StatusTests(unittest.TestCase):
    def test_a_status_outside_2xx_fails_with_its_line(self) -> None:
        for path, status in (("missing", "404"), ("boom", "500")):
            with self.subTest(status=status):
                run = Replay(self, "# Tour\n\n" + fence(f"curl {HOST}/v1/ok", f"curl {HOST}/v1/{path}"))
                self.assertEqual(run.code, 1, run.out + run.err)
                self.assertIn(f"{PAGE}:5: {status} curl", run.out)
                self.assertIn("the page announces a 2xx", run.out)

    def test_the_commands_after_a_failure_still_run(self) -> None:
        run = Replay(self, fence(f"curl {HOST}/v1/missing", f"curl {HOST}/v1/after"))
        self.assertEqual((run.code, run.urls()), (1, [f"{SERVER}/v1/missing", f"{SERVER}/v1/after"]))

    def test_a_status_the_page_announces_is_accepted(self) -> None:
        run = Replay(self, fence("# An unknown collection", "# expects HTTP 404", f"curl {HOST}/v1/missing"))
        self.assertEqual(run.code, 0, run.out + run.err)

    def test_an_announced_status_must_be_the_one_answered(self) -> None:
        run = Replay(self, fence("# expects HTTP 404", f"curl {HOST}/v1/there"))
        self.assertEqual(run.code, 1, run.out + run.err)
        self.assertIn("the page announces 404", run.out)

    def test_an_announcement_covers_the_command_under_it_and_no_other(self) -> None:
        run = Replay(self, fence("# expects HTTP 404", f"curl {HOST}/v1/missing", f"curl {HOST}/v1/missing"))
        self.assertEqual(run.code, 1, run.out + run.err)
        self.assertEqual(run.out.count("the page announces a 2xx"), 1)

    def test_an_announcement_with_no_command_under_it_fails(self) -> None:
        for lines in (("# expects HTTP 404", "", f"curl {HOST}/v1/missing"), (f"curl {HOST}/v1/a", "# expects HTTP 404")):
            with self.subTest(lines=lines):
                run = Replay(self, fence(*lines))
                self.assertEqual(run.code, 1, run.out + run.err)
                self.assertIn("no curl command starts on the next line", run.out)

    def test_an_announcement_written_another_way_fails(self) -> None:
        """On a command that answers 200: the comment alone is what fails the page."""
        for comment in ("# expect HTTP 404", "# expects HTTP 4xx", "# Expects http 404 here"):
            with self.subTest(comment=comment):
                run = Replay(self, fence(comment, f"curl {HOST}/v1/there"))
                self.assertEqual(run.code, 1, run.out + run.err)
                self.assertIn("looks like an announced status; the one form read is `# expects HTTP <three digits>`", run.out)

    def test_an_announcement_inside_a_longer_comment_is_not_one(self) -> None:
        run = Replay(self, fence("# note: this expects HTTP 404 on a fresh server", f"curl {HOST}/v1/missing"))
        self.assertEqual(run.code, 1, run.out + run.err)
        self.assertIn("the page announces a 2xx", run.out)

    def test_an_announcement_above_a_command_that_is_not_curl_fails(self) -> None:
        run = Replay(self, fence("# expects HTTP 404", "velesdb-server --port 8080", f"curl {HOST}/v1/a"))
        self.assertEqual(run.code, 1, run.out + run.err)
        self.assertIn("no curl command starts on the next line", run.out)


class RefusedCommandTests(unittest.TestCase):
    """A command the replay cannot run as a shell would is a finding, and is not run."""

    def refused(self, *lines: str) -> Replay:
        """The page also holds a command that runs, so the refusal alone is what fails it."""
        run = Replay(self, fence(f"curl {HOST}/v1/ok", *lines))
        self.assertEqual(run.code, 1, run.out + run.err)
        self.assertEqual(run.urls(), [f"{SERVER}/v1/ok"])
        self.assertIn("not replayable", run.out)
        self.assertIn("1 command run", run.out)
        return run

    def test_a_command_a_shell_would_expand(self) -> None:
        for command in ('curl "$HOST/v1/a"', f"curl {HOST}/v1/$NAME", f"curl {HOST}/v1/a -d \"$(cat body.json)\""):
            with self.subTest(command=command):
                self.assertIn("the replay expands nothing", self.refused(command).out)

    def test_a_dollar_kept_literal_is_not_an_expansion(self) -> None:
        run = Replay(self, fence(f"curl {HOST}/v1/query -d '{{\"query\": \"SELECT * FROM t WHERE vector NEAR $v\"}}'"))
        self.assertEqual(run.code, 0, run.out + run.err)
        self.assertIn('{"query": "SELECT * FROM t WHERE vector NEAR $v"}', run.calls[0]["argv"])

    def test_a_command_to_another_server(self) -> None:
        for url in ("https://example.com/v1/a", "localhost:8080/v1/a", "http://localhost:9090/v1/a"):
            with self.subTest(url=url):
                self.assertIn(f"`{url}` is not {HOST}, the server of the page", self.refused(f"curl {url}").out)

    def test_a_url_that_only_starts_like_the_server_is_another_server(self) -> None:
        for url in (f"{HOST}.evil/v1/a", f"{HOST}1/v1/a", "http://localhost:80801/v1/a", f"http://u@evil.com:8080@{HOST[7:]}x/v1/a"):
            with self.subTest(url=url):
                self.assertIn(f"`{url}` is not {HOST}", self.refused(f"curl {url}").out)

    def test_the_server_named_in_an_option_value_is_not_a_request_target(self) -> None:
        for command in (f"curl -H 'Origin: {HOST}' https://example.com/v1/a", f"curl -H'Referer: {HOST}/' https://example.com/v1/a"):
            with self.subTest(command=command):
                self.assertIn(f"`https://example.com/v1/a` is not {HOST}", self.refused(command).out)

    def test_an_option_outside_the_allowlist_is_not_run(self) -> None:
        """Fail closed: an option the replay does not list may route the request elsewhere."""
        options = (
            ("-x http://127.0.0.1:3128", "--proxy"), ("--proxy http://127.0.0.1:3128", "--proxy"),
            ("--preproxy socks5://127.0.0.1:1080", "--preproxy"), ("--socks5 127.0.0.1:1080", "--socks5"),
            ("--socks5-hostname 127.0.0.1:1080", "--socks5-hostname"), ("--resolve localhost:8080:10.0.0.1", "--resolve"),
            ("--connect-to localhost:8080:example.com:80", "--connect-to"), ("-K curlrc", "--config"),
            ("--config curlrc", "--config"), ("--unix-socket /run/other.sock", "--unix-socket"),
            ("--abstract-unix-socket other", "--abstract-unix-socket"), ("--interface lo", "--interface"),
            ("-L", "-L"), ("--location", "--location"), ("--noproxy localhost", "--noproxy"),
            ("--doh-url https://dns.example", "--doh-url"), ("-f", "-f"), ("-sSf", "-f"), ("-o out.json", "--output"),
            ("-w '%{http_code}'", "--write-out"), ("-I", "-I"), (f"-e {HOST}/", "--referer"), ("--data=x", "--data=x"),
        )
        for option, name in options:
            with self.subTest(option=option):
                out = self.refused(f"curl {option} {HOST}/v1/a").out
                self.assertIn(f"`{name}` is not an option the replay runs", out)

    def test_a_foreign_proxy_beside_the_page_url_sends_nothing(self) -> None:
        run = self.refused(f"curl -x http://127.0.0.1:3128 -X POST {HOST}/v1/collections")
        self.assertNotIn("127.0.0.1:3128", json.dumps(run.calls))

    def test_the_options_of_the_allowlist_run(self) -> None:
        run = Replay(self, fence(
            f"curl -sS -X POST -H 'Content-Type: application/json' -d '{{}}' {HOST}/v1/a",
            f"curl --silent --show-error --request PUT --header 'A: b' --data-raw x {HOST}/v1/b",
            f"curl -G --data-urlencode 'q=a b' {HOST}/v1/c",
            f"curl --get --data-binary x --data-ascii y {HOST}/v1/d",
            f"curl --json '{{}}' --url {HOST}/v1/e",
            f"curl -XPOST -d'{{}}' --data z {HOST}/v1/f",
        ))
        self.assertEqual(run.code, 0, run.out + run.err)
        self.assertEqual(len(run.calls), 6)

    def test_every_target_of_a_command_is_held_to_the_server(self) -> None:
        self.assertIn("several requests", self.refused(f"curl {HOST}/v1/a https://example.com/v1/b").out)
        self.assertIn("several requests", self.refused(f"curl --url https://example.com/v1/b {HOST}/v1/a").out)

    def test_a_command_with_no_url_names_no_request(self) -> None:
        self.assertIn("it names no URL", self.refused("curl --silent -H 'Accept: application/json'").out)

    def test_a_url_given_with_the_url_option_is_run_against_the_server(self) -> None:
        run = Replay(self, fence(f"curl --url {HOST}/v1/a -H 'Origin: {HOST}'"))
        self.assertEqual(run.code, 0, run.out + run.err)
        self.assertIn(f"{SERVER}/v1/a", run.calls[0]["argv"])

    def test_a_command_fed_by_a_pipe_or_a_file(self) -> None:
        self.assertIn("a pipe", self.refused(f"echo '{{}}' | curl -d @- {HOST}/v1/a").out)
        self.assertIn("a file", self.refused(f"curl -d @- {HOST}/v1/a < body.json").out)

    def test_a_command_that_sends_several_requests(self) -> None:
        self.assertIn("--next", self.refused(f"curl {HOST}/v1/a --next {HOST}/v1/b").out)

    def test_a_command_where_curl_is_not_the_first_word(self) -> None:
        self.assertIn("is not its first word", self.refused(f"TOKEN=x curl {HOST}/v1/a").out)


class NotRunTests(unittest.TestCase):
    """What the replay leaves aside is printed and counted, never silent."""

    def test_a_command_that_is_not_curl_is_listed_and_does_not_fail(self) -> None:
        run = Replay(self, fence("velesdb-server --port 8080", f"curl {HOST}/v1/a | jq ."))
        self.assertEqual(run.code, 0, run.out + run.err)
        self.assertIn(f"{PAGE}:2: not run: `velesdb-server` is not curl", run.out)
        self.assertIn(f"{PAGE}:3: not run: `jq` is not curl", run.out)
        self.assertIn("1 command run, 2 not run", run.out)

    def test_a_curl_command_outside_a_shell_block_is_listed(self) -> None:
        page = fence(f"curl {HOST}/v1/a") + f"\nRun `curl {HOST}/v1/span` or:\n\n" + fence(f"curl {HOST}/v1/b", language="")
        run = Replay(self, page)
        self.assertEqual((run.code, run.urls()), (0, [f"{SERVER}/v1/a"]))
        self.assertEqual(run.out.count("not run: a curl command outside a block labelled"), 2)

    def test_what_is_left_aside_is_printed_where_the_page_has_it(self) -> None:
        run = Replay(self, fence("velesdb-server --port 8080", f"curl {HOST}/v1/a", "jq . out.json", f"curl {HOST}/v1/b"))
        lines = [line.split(": ", 1)[0] for line in run.out.splitlines() if line.startswith(PAGE)]
        self.assertEqual(lines, [f"{PAGE}:{number}" for number in (2, 3, 4, 5)])

    def test_a_console_block_is_replayed_and_a_prompt_is_not_curl(self) -> None:
        run = Replay(self, fence(f"curl {HOST}/v1/a", language="console"))
        self.assertEqual((run.code, run.urls()), (0, [f"{SERVER}/v1/a"]))
        prompted = Replay(self, fence(f"curl {HOST}/v1/a", f"$ curl {HOST}/v1/b", language="console"))
        self.assertEqual((prompted.code, prompted.urls()), (1, [f"{SERVER}/v1/a"]))
        self.assertIn("`curl` is not its first word (`$` is)", prompted.out)

    def test_a_sample_response_is_not_a_command(self) -> None:
        run = Replay(self, fence(f"curl {HOST}/v1/a") + fence('{"results": []}', language="json"))
        self.assertEqual(run.code, 0, run.out + run.err)
        self.assertIn("1 command run on", run.out)
        self.assertNotIn("not run", run.out)


class CannotRunTests(unittest.TestCase):
    def test_a_page_with_no_command_to_run_fails(self) -> None:
        run = Replay(self, "# Tour\n\nNothing to paste.\n\n" + fence('{"a": 1}', language="json"))
        self.assertEqual(run.code, 1, run.out + run.err)
        self.assertIn("no curl command to run", run.out)

    def test_a_block_left_open_fails_where_it_opens(self) -> None:
        run = Replay(self, fence(f"curl {HOST}/v1/a", "echo 'never closed", f"curl {HOST}/v1/b"))
        self.assertEqual((run.code, run.urls()), (1, [f"{SERVER}/v1/a"]))
        self.assertIn(f"{PAGE}:3: a quote opened here is never closed: the rest of the block was not read", run.out)

    def test_a_curl_that_prints_no_status_cannot_run(self) -> None:
        run = Replay(self, fence(f"curl {HOST}/v1/quiet"))
        self.assertEqual(run.code, 2, run.out + run.err)
        self.assertIn("curl printed no status", run.err)

    def test_a_listed_page_that_is_missing_cannot_run(self) -> None:
        run = Replay(self, None)
        self.assertEqual(run.code, 2, run.out + run.err)
        self.assertIn(PAGE, run.err)

    def test_curl_failing_is_not_a_verdict_on_the_page(self) -> None:
        run = Replay(self, fence(f"curl {HOST}/v1/refused", f"curl {HOST}/v1/after"))
        self.assertEqual(run.code, 2, run.out + run.err)
        self.assertIn("Failed to connect", run.err)
        self.assertEqual(len(run.calls), 1)

    def test_a_curl_that_does_not_exist_cannot_run(self) -> None:
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = replay.main(["--server", SERVER, "--curl", "/nonexistent/curl"])
        self.assertEqual(code, 2, out.getvalue() + err.getvalue())

    def test_a_server_that_is_not_a_url_is_a_usage_error(self) -> None:
        with self.assertRaises(SystemExit) as raised, contextlib.redirect_stderr(io.StringIO()):
            replay.main(["--server", "localhost:8080"])
        self.assertEqual(raised.exception.code, 2)


class _Listener(http.server.BaseHTTPRequestHandler):
    seen: "list[tuple[str, str, str]]" = []

    def _answer(self) -> None:
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode("utf-8")
        type(self).seen.append((self.command, self.path, body))
        self.send_response(404 if "missing" in self.path else 201 if self.command == "POST" else 200)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"{}")

    do_GET = do_POST = do_DELETE = _answer

    def log_message(self, *_args: object) -> None:
        pass


@unittest.skipUnless(shutil.which("curl"), "needs the curl executable")
class RealCurlTests(unittest.TestCase):
    """The options the replay hands to curl, held by curl itself."""

    def listener(self) -> str:
        """The address of a server that answers every request and records it."""
        _Listener.seen = []
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _Listener)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        return f"http://127.0.0.1:{server.server_address[1]}"

    def root_with(self, page: str) -> Path:
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        (root / PAGE).parent.mkdir(parents=True)
        (root / PAGE).write_text(page, encoding="utf-8")
        return root

    def test_a_proxy_of_the_environment_never_answers_for_the_server(self) -> None:
        proxy, root = self.listener(), self.root_with(fence(f"curl {HOST}/v1/a"))
        inherited = {"http_proxy": proxy, "ALL_PROXY": proxy, "NO_PROXY": "", "no_proxy": ""}
        out, err = io.StringIO(), io.StringIO()
        with mock.patch.dict(os.environ, inherited), ONE_PAGE, contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            # Port 1 of the loopback: nothing listens there.
            code = replay.main(["--root", str(root), "--server", "http://127.0.0.1:1"])
        self.assertEqual((code, _Listener.seen), (2, []), out.getvalue() + err.getvalue())

    def test_the_real_curl_sends_what_the_page_wrote(self) -> None:
        server = self.listener()
        root = self.root_with(
            fence(
                f"curl -X POST {HOST}/v1/collections \\",
                '  -H "Content-Type: application/json" \\',
                "  -d '{\"name\": \"demo\"}'",
                f"curl {HOST}/v1/collections",
                "# expects HTTP 404",
                f"curl -X DELETE {HOST}/v1/collections/missing",
            )
        )
        out = io.StringIO()
        with contextlib.redirect_stdout(out), ONE_PAGE:
            code = replay.main(["--root", str(root), "--server", server])
        self.assertEqual(code, 0, out.getvalue())
        self.assertEqual(
            _Listener.seen,
            [("POST", "/v1/collections", '{"name": "demo"}'), ("GET", "/v1/collections", ""), ("DELETE", "/v1/collections/missing", "")],
        )
        self.assertIn(":2: 201 curl", out.getvalue())


class ShippedPagesTests(unittest.TestCase):
    def test_every_listed_page_exists_and_holds_commands_to_run(self) -> None:
        for page in replay.PAGES:
            with self.subTest(page=page):
                read = replay.read_page((REPO_ROOT / page).read_text(encoding="utf-8"))
                # A program, not a lone sample: each page writes what it then reads.
                self.assertGreater(len(read.steps), 5)
                self.assertEqual([step.refused for step in read.steps if step.refused], [])
                self.assertEqual(read.findings, [])


class WiringTests(unittest.TestCase):
    """The heavy jobs of ci.yml no-op on a docs-only diff, and the replay is a
    step of one of them: a page it runs must not count as docs only, or the
    change that breaks the page is the one change that skips the replay."""

    def filter_arms(self) -> list[tuple[str, str]]:
        """The `pattern) body` arms of the path filter of ci.yml, in order."""
        workflow = (REPO_ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        block = workflow.split('case "$f" in', 1)[1].split("esac", 1)[0]
        arms = [line.strip().partition(")") for line in block.splitlines()]
        return [(pattern, body.strip()) for pattern, paren, body in arms if paren and " " not in pattern]

    def test_the_filter_is_read(self) -> None:
        arms = dict(self.filter_arms())
        self.assertTrue(arms["docs/*"].startswith(";;"), "the arm that makes a guide docs only")
        self.assertTrue(arms["*"].startswith("relevant=true ;;"))

    def test_a_change_to_a_replayed_page_starts_the_heavy_jobs(self) -> None:
        arms = self.filter_arms()
        patterns = [pattern for pattern, _ in arms]
        for page in replay.PAGES:
            with self.subTest(page=page):
                self.assertIn(page, patterns, "ci.yml treats the page as docs only: the replay would be skipped")
                self.assertLess(patterns.index(page), patterns.index("docs/*"), "the docs-only arm is tried first")
                self.assertTrue(dict(arms)[page].startswith("relevant=true ;;"))

    def test_the_replay_is_a_step_of_the_leg_that_builds_the_server_and_can_fail_it(self) -> None:
        workflow = gates.strip_comments(gates.CI_WORKFLOW.read_text(encoding="utf-8"))
        steps = [step for step in gates.step_blocks(gates.job_block(workflow, "test")) if SCRIPT_PATH.name in step]
        self.assertEqual(len(steps), 1, "one step of the `test` job runs the replay")
        self.assertIn("matrix.leg == 'server'", gates.step_condition(steps[0]))
        self.assertIn("cargo build -p velesdb-server", steps[0])
        self.assertNotIn("continue-on-error", steps[0])
        last = [line.strip() for line in steps[0].splitlines() if line.strip()][-1]
        self.assertEqual(last, f"python3 scripts/{SCRIPT_PATH.name} --server http://127.0.0.1:18080", "the replay's exit is the step's")

    def replay_step(self) -> "list[str]":
        """The lines of the one step of the `test` job that runs the replay."""
        workflow = gates.strip_comments(gates.CI_WORKFLOW.read_text(encoding="utf-8"))
        step = next(step for step in gates.step_blocks(gates.job_block(workflow, "test")) if SCRIPT_PATH.name in step)
        return [line.strip() for line in step.splitlines()]

    def test_the_server_the_replay_runs_against_makes_no_update_check(self) -> None:
        # Set by the command that starts it, not by an `env:` a later edit can drop.
        server = [line for line in self.replay_step() if "target/debug/velesdb-server" in line]
        self.assertEqual(len(server), 1, "the step starts one server")
        self.assertTrue(server[0].startswith("VELESDB_NO_UPDATE_CHECK=1 "), "the server is started with no update check")

    def test_the_step_s_own_probes_read_no_curlrc_and_no_proxy(self) -> None:
        probes = [line for line in self.replay_step() if line.startswith(("if curl", "if ! curl"))]
        self.assertEqual(len(probes), 2, "the wait loop's probe and the last one")
        for probe in probes:
            self.assertIn("curl -q --noproxy '*' ", probe)


if __name__ == "__main__":
    unittest.main()
