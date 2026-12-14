"""The shell shapes a documented curl command takes, one test per shape.

Collected by `test_check_curl_openapi.py`, which imports these classes: the
file name keeps discovery from running them twice.

Each shape here once left the sweep without a trace, or was refused for a
reason the page did not deserve, while the guard looked for `curl ` in the text
of a page. The guard now reads a page command by command
(`scripts/doc_shell_lexer.py`), and these tests say what each shape gets.
"""

from __future__ import annotations

from scripts.tests.curl_openapi_fixture import BAD, GOOD, UNKNOWN, URL, Verdicts, fence, page_verdicts

POST = f"curl -X POST {URL}"
#: Every way a host is written as a variable, with the route after it.
VARIABLE_HOSTS = (
    "$VELESDB_URL/collections",
    "${VELESDB_URL}/collections",
    "http://$HOST:8080/collections",
    "http://${HOST}:${PORT}/collections",
    "https://$HOST/v1/collections",
    "$(veles url)/collections",
    "http://<host>:8080/collections",
    "http://{host}:8080/collections",
    "http://localhost:$PORT/collections",
)
WINDOWS_HOSTS = (("powershell", "$env:VELESDB_URL/collections"), ("powershell", "http://${env:HOST}:8080/collections"), ("cmd", "%VELESDB_URL%/collections"), ("cmd", "http://%HOST%:8080/collections"))


class CommandWordTests(Verdicts):
    """Nothing written before or around the command word hides the command."""

    def test_a_comment_above_a_command_does_not_swallow_it(self) -> None:
        self.assertRefused(fence("# don't forget the header", f"{POST} -d '{BAD}'"), UNKNOWN, line=3)
        self.assertAccepted(fence("# don't forget the header", f"{POST} -d '{GOOD}'"))

    def test_a_string_above_a_command_does_not_swallow_it(self) -> None:
        self.assertRefused(fence('echo "it\'s ready"', f"{POST} -d '{BAD}'"), UNKNOWN, line=3)

    def test_nested_arithmetic_above_a_command_does_not_hide_it(self) -> None:
        self.assertRefused(fence("x=$(( (1 + (2 << 3)) ))", f"{POST} -d '{BAD}'"), UNKNOWN, line=3)
        self.assertRefused(fence("(( n = (1 + (2 << 3)) ))", f"{POST} -d '{BAD}'"), UNKNOWN, line=3)

    def test_a_line_break_right_after_the_command_word_is_read(self) -> None:
        self.assertRefused(fence("curl \\", f"  -X POST {URL} \\", f"  -d '{BAD}'"), UNKNOWN, line=2)
        self.assertRefused(fence("curl\\", f" {URL} -d '{BAD}'"), UNKNOWN)

    def test_a_substitution_before_the_body_does_not_end_the_command(self) -> None:
        self.assertRefused(fence(f'{POST} -H "Authorization: Bearer $(cat token)" -d \'{BAD}\''), UNKNOWN)
        self.assertRefused(fence(f"{POST} -H \"X-Now: `date +%s`\" -d '{BAD}'"), UNKNOWN)
        self.assertRefused(fence(f"{POST} -H X-Id:$(id -u) -d '{BAD}'"), UNKNOWN)

    def test_the_command_word_is_matched_by_its_base_name_in_any_case(self) -> None:
        for word in ("/usr/bin/curl", "CURL", "curl.exe", "Curl.EXE", "./bin/curl", "C:\\\\tools\\\\curl.exe"):
            with self.subTest(word=word):
                self.assertRefused(fence(f"{word} -X POST {URL} -d '{BAD}'"), UNKNOWN)

    def test_a_word_that_merely_contains_curl_is_not_the_command(self) -> None:
        for word in ("curlie", "libcurl", "my-curl", "curl.sh", "curl-config"):
            with self.subTest(word=word):
                self.assertUnseen(fence(f"{word} -X POST {URL} -d '{BAD}'"))

    def test_what_stands_before_the_command_word_does_not_hide_it(self) -> None:
        for before in ("$ ", "sudo ", "TOKEN=abc ", "time ", "if ", "docker exec db ", "watch -n 5 "):
            with self.subTest(before=before):
                self.assertRefused(fence(f"{before}{POST} -d '{BAD}'"), UNKNOWN)

    def test_a_prompt_ending_in_an_angle_bracket_does_not_hide_it(self) -> None:
        self.assertRefused(fence(f"> {POST} -d '{BAD}'"), UNKNOWN)
        self.assertRefused(fence(f'PS C:\\> curl.exe -X POST {URL} -d \'{{"name": "docs", "dimenson": 4}}\'', language="powershell"), UNKNOWN)
        self.assertRefused(fence(f'C:\\> curl -X POST {URL} -d "{{\\"name\\": \\"docs\\", \\"dimenson\\": 4}}"', language="cmd"), UNKNOWN)

    def test_a_command_inside_a_substitution_is_read(self) -> None:
        self.assertRefused(fence(f"ID=$({POST} -d '{BAD}' | jq -r .id)"), UNKNOWN)
        self.assertRefused(fence(f"ID=`{POST} -d '{BAD}'`"), UNKNOWN)
        self.assertRefused(fence(f'echo "created: $({POST} -d \'{BAD}\')"'), UNKNOWN)

    def test_a_pre_block_is_code(self) -> None:
        page = f"<pre><code>{POST} \\\n  -d '{BAD}'\n</code></pre>\n"
        self.assertRefused(page, UNKNOWN, line=1)
        escaped = f"<pre>{POST} -d &#39;{BAD.replace(chr(34), '&quot;')}&#39;</pre>\n"
        self.assertRefused(escaped, UNKNOWN)

    def test_a_fence_in_a_list_or_a_blockquote_is_code(self) -> None:
        self.assertRefused(f"1. Create it:\n\n   ```sh\n   {POST} \\\n     -d '{BAD}'\n   ```\n", UNKNOWN, line=4)
        self.assertRefused(f"> ```sh\n> {POST} -d '{BAD}'\n> ```\n", UNKNOWN, line=2)

    def test_an_indented_block_and_a_one_line_span_are_code(self) -> None:
        self.assertRefused(f"Run:\n\n    {POST} -d '{BAD}'\n", UNKNOWN, line=3)
        self.assertRefused(f"Send `{POST} -d '{BAD}'` to create it.\n", UNKNOWN, line=1)

    def test_a_commented_out_command_is_still_an_example(self) -> None:
        self.assertRefused(fence(f"# {POST} \\", f"#   -d '{BAD}'"), UNKNOWN, line=2)
        self.assertAccepted(fence(f"# {POST} -d '{GOOD}'"))

    def test_a_comment_that_mentions_curl_is_not_a_command(self) -> None:
        self.assertUnseen(fence(f"# then {POST} -d '{BAD}'", "echo done"))
        self.assertUnseen(fence("# curl is needed for the next step", "echo done"))


class BrokenBlockTests(Verdicts):
    """What the lexer could not read is said, where a body may be in it."""

    def test_a_quote_never_closed_in_a_curl_command_is_refused_with_its_line(self) -> None:
        self.assertRefused(fence("echo start", f"{POST} \\", f"  -d '{GOOD}"), "a quote opened here is never closed", line=4)

    def test_a_quote_never_closed_above_a_body_is_refused(self) -> None:
        self.assertRefused(fence("echo 'starting", f"{POST} -d x"), "a quote opened here is never closed", line=2)
        self.assertRefused(fence('echo "starting', f"{POST} -d x"), "a quote opened here is never closed", line=2)

    def test_a_substitution_never_closed_around_a_body_is_refused(self) -> None:
        self.assertRefused(fence(f"ID=$({POST} -d '{BAD}'"), "a substitution opened here is never closed")

    def test_a_here_document_never_closed_under_a_body_is_refused(self) -> None:
        self.assertRefused(fence(f"{POST} -d @- <<EOF", GOOD), "a here-document opened here is never closed", line=2)

    def test_a_curl_command_swallowed_by_an_earlier_apostrophe_is_refused(self) -> None:
        """`it's` opens a quote that the body's first quote closes. Whether the
        body then leaves a quote open depends on the blanks it holds; the
        verdict does not."""
        compact = BAD.replace(" ", "")
        for body in (BAD, compact):
            with self.subTest(body=body):
                self.assertRefused(fence("echo it's ready", f"{POST} -d '{body}'"), "never closed")
                self.assertRefused(fence("$ ./setup", "Don't worry", f"$ {POST} -d '{body}'", language="console"), "never closed")
        self.assertRefused(fence('echo say "hi', f'{POST} -d "{compact.replace(chr(34), chr(92) + chr(34))}"'), "never closed")

    def test_a_quote_never_closed_inside_a_substitution_of_a_curl_command_is_refused(self) -> None:
        self.assertRefused(fence(f"{POST} -d \"$(cat 'body.json)\""), "never closed")

    def test_a_curl_command_inside_a_quote_that_closes_is_refused(self) -> None:
        """The balanced variant: a second apostrophe after the command closes
        what the first opened, nothing is left open, and the command is one
        quoted string."""
        inside = "a curl command with a data option stands inside a quoted string"
        compact = BAD.replace(" ", "")
        self.assertRefused(fence("echo it's fine", f"{POST} -d '{compact}'", "echo it's done"), inside, line=2)
        self.assertRefused(fence("echo it's fine", f"{POST} -d '{BAD}'", "echo that's all"), inside, line=2)
        self.assertRefused(fence('echo "start', f"sudo {POST} --json '{GOOD}'", 'echo end"'), inside, line=2)
        self.assertRefused(fence("sh -c '", f"  {POST} -d x", "'"), inside, line=2)

    def test_a_quote_over_several_lines_that_holds_no_curl_body_is_not_a_finding(self) -> None:
        self.assertAccepted(fence("echo 'line one", "line two'", f"{POST} -d '{GOOD}'"))
        self.assertAccepted(fence(f"{POST} -d '{{", '  "name": "docs",', '  "dimension": 4', "}'"))
        self.assertUnseen(fence("echo 'see", f"curl {URL}", "for the list'"))
        self.assertUnseen(fence("git commit -m 'fix", "", "-d is the data option of curl'"))

    def test_a_curl_command_inside_a_quote_of_other_code_is_reported_not_refused(self) -> None:
        page = fence('SCRIPT = """', f"{POST} -d x", '"""', language="python")
        self.assertNotJudged(page, "this `python` block is not shell")
        self.assertIn("stands inside a quoted string", page_verdicts(page)[0][2])

    def test_a_quote_never_closed_that_hides_no_body_is_not_a_finding(self) -> None:
        self.assertUnseen(fence("echo 'starting", "ls -l"))
        self.assertUnseen(fence("echo 'starting", f"curl {URL}"))
        self.assertUnseen("```\n+--------+\n| don't  |\n+--------+\n```\n")

    def test_a_long_data_option_behind_an_unclosed_quote_is_seen_too(self) -> None:
        for option in ("--data", "--data-raw", "--data-binary", "--json", "-sd"):
            with self.subTest(option=option):
                self.assertRefused(fence("echo 'starting", f"{POST} {option} '{BAD}'"), "never closed")

    def test_an_apostrophe_in_other_code_is_not_a_finding(self) -> None:
        self.assertUnseen(fence("# it's Python", "print('done')", language="python"))
        self.assertUnseen(fence('note = "don\'t"', language="toml"))
        self.assertUnseen(fence("title: it's", "size: 1", language="yaml"))

    def test_a_body_behind_an_apostrophe_in_other_code_is_reported_not_refused(self) -> None:
        page = fence("description: it's the client", f"run: {POST} -d x", language="yaml")
        self.assertNotJudged(page, "this `yaml` block is not shell")
        self.assertIn("quote opens here and does not close", page_verdicts(page)[0][2])
        self.assertEqual(page_verdicts(page)[0][0], 2)

    def test_the_same_block_without_a_language_is_refused(self) -> None:
        self.assertRefused(fence("# fine", "echo it's", f"{POST} -d x", language=""), "never closed", line=3)

    def test_a_data_option_cut_from_its_command_is_refused(self) -> None:
        cut = "a data option on a line of its own"
        self.assertEqual(
            [(line, kind) for line, kind, _ in page_verdicts(fence(f"{POST}", f"  -d '{GOOD}'"))],
            [(3, "finding")],
        )
        self.assertRefused(fence(f"{POST}", '  -H "Content-Type: application/json" \\', f"  -d '{GOOD}'"), cut, line=3)
        self.assertRefused(fence(f"{POST} \\ # create", f"  -d '{GOOD}'"), cut, line=3)

    def test_a_cut_line_of_options_is_a_finding_only_when_it_holds_a_data_option(self) -> None:
        self.assertUnseen(fence(f"{POST}", '  -H "Accept: application/json"'))
        self.assertUnseen(fence(f"{POST}", "  --header 'X-Trace: de'", "  -s"))
        self.assertRefused(fence(f"{POST}", f"  --data-raw '{GOOD}'"), "a data option on a line of its own", line=3)

    def test_a_body_cut_off_by_an_unquoted_ampersand_in_the_url_is_refused(self) -> None:
        cut = "an unquoted `&` ends the curl command"
        self.assertRefused(fence(f"curl -X PUT {URL}/docs/points?wait=true&ordering=strong -d '{BAD}'"), cut, line=2)
        self.assertRefused(fence(f"curl {URL}?a=1&b=2 \\", f"  --json '{GOOD}'"), cut, line=2)
        self.assertRefused(fence(f"curl {URL}?a=1&b=2 -d \"{{}}\"", language="cmd"), cut)

    def test_a_quoted_ampersand_and_a_command_run_in_the_background_are_not_findings(self) -> None:
        self.assertAccepted(fence(f"curl -X POST '{URL}?wait=true&x=1' -d '{GOOD}'"))
        self.assertUnseen(fence(f"curl {URL}?a=1&b=2"))
        self.assertUnseen(fence(f"curl {URL}/health & docker run -d velesdb"))
        self.assertUnseen(fence(f"curl {URL}/health &", "docker run -d velesdb"))
        self.assertUnseen(fence(f"wget {URL}?a=1&b=2 -d x"))

    def test_a_line_of_options_without_a_curl_command_is_not_a_finding(self) -> None:
        self.assertUnseen(fence("docker run \\", "  --name db", "-d velesdb:latest"))
        self.assertUnseen(fence("echo start", "-d '{}'"))
        self.assertUnseen(fence(f"curl {URL}", "echo -d"))


class HostTests(Verdicts):
    """A local host and a host held in a variable are this server."""

    ROUTE = "no route of docs/openapi.json matches `/"

    def unrouted(self, authority: str, language: str = "sh") -> list[str]:
        page = fence(f"curl -X POST {authority}/nowhere -d '{GOOD}'", language=language)
        return [kind for _, kind, _ in page_verdicts(page)]

    def test_every_local_authority_is_ours(self) -> None:
        for authority in ("http://localhost:8080", "http://localhost", "http://127.0.0.1:8080", "http://0.0.0.0:8080", "http://[::1]:8080", "localhost:8080", "127.0.0.1:8080", "https://name:word@localhost:8443", "HTTP://LOCALHOST:8080", "http://LocalHost"):
            with self.subTest(authority=authority):
                self.assertEqual(self.unrouted(authority), ["finding"])
                self.assertRefused(fence(f"curl -X POST {authority}/collections -d '{BAD}'"), UNKNOWN)

    def test_a_host_that_only_resembles_a_local_one_is_not_ours(self) -> None:
        for authority in ("http://localhost.example.com", "http://127.0.0.1.nip.io", "http://notlocalhost:8080", "http://10.0.0.1:8080", "https://localhost@example.com", "https://api.example.com"):
            with self.subTest(authority=authority):
                self.assertEqual(self.unrouted(authority), ["not judged"])

    def test_every_variable_host_is_ours(self) -> None:
        for url in VARIABLE_HOSTS:
            with self.subTest(url=url):
                page = fence(f"curl -X POST \"{url.replace('/collections', '/nowhere')}\" -d '{GOOD}'")
                self.assertRefused(page, self.ROUTE)

    def test_every_variable_host_reaches_its_route(self) -> None:
        for url in VARIABLE_HOSTS:
            with self.subTest(url=url):
                self.assertRefused(fence(f"curl -X POST \"{url}\" -d '{BAD}'"), UNKNOWN)
                self.assertAccepted(fence(f"curl -X POST \"{url}\" -d '{GOOD}'"))

    def test_a_powershell_variable_host_is_ours(self) -> None:
        page = fence("curl.exe -X POST $env:VELESDB_URL/nowhere -d '{\\\"name\\\": \\\"docs\\\"}'", language="powershell")
        self.assertRefused(page, self.ROUTE)

    def test_a_cmd_variable_host_is_ours(self) -> None:
        page = fence('curl -X POST %VELESDB_URL%/nowhere -d "{\\"name\\": \\"docs\\"}"', language="cmd")
        self.assertRefused(page, self.ROUTE)

    def test_a_windows_variable_host_reaches_its_route(self) -> None:
        for language, url in WINDOWS_HOSTS:
            with self.subTest(url=url):
                self.assertRefused(fence(f'curl.exe -X POST {url} -d "{{""name"": ""docs"", ""dimenson"": 4}}"', language=language), UNKNOWN)

    def test_a_url_that_is_only_a_variable_is_refused_in_every_shell(self) -> None:
        for language, url in (("sh", "$URL"), ("sh", '"${URL}"'), ("powershell", "$env:URL"), ("powershell", "$url"), ("cmd", "%URL%")):
            with self.subTest(url=url):
                body = '"{""name"": ""docs""}"' if language != "sh" else f"'{GOOD}'"
                self.assertRefused(fence(f"curl -X POST {url} -d {body}", language=language), "shows no path to match a route")

    def test_a_command_with_a_body_and_no_url_is_refused(self) -> None:
        self.assertRefused(fence(f"curl -X POST -d '{GOOD}'"), "the command shows no URL")


class WindowsBodyTests(Verdicts):
    """A PowerShell or cmd block is read with the quoting of its shell."""

    POWERSHELL = (
        "'{{\"name\": \"docs\", \"{field}\": 4}}'",
        "'{{\\\"name\\\": \\\"docs\\\", \\\"{field}\\\": 4}}'",
        '"{{`"name`": `"docs`", `"{field}`": 4}}"',
        '"{{""name"": ""docs"", ""{field}"": 4}}"',
        '"{{\\"name\\": \\"docs\\", \\"{field}\\": 4}}"',
        "@'\n{{\"name\": \"docs\", \"{field}\": 4}}\n'@",
    )

    def powershell(self, spelling: str, field: str) -> str:
        return fence(f"curl.exe -X POST {URL} `", '  -H "Content-Type: application/json" `', f"  -d {spelling.format(field=field)}", language="powershell")

    def test_every_powershell_spelling_of_a_good_body_is_accepted(self) -> None:
        for spelling in self.POWERSHELL:
            with self.subTest(spelling=spelling):
                self.assertAccepted(self.powershell(spelling, "dimension"))

    def test_every_powershell_spelling_of_a_bad_body_is_refused(self) -> None:
        for spelling in self.POWERSHELL:
            with self.subTest(spelling=spelling):
                self.assertRefused(self.powershell(spelling, "dimenson"), UNKNOWN)

    def test_a_powershell_continuation_is_one_command(self) -> None:
        self.assertEqual(page_verdicts(self.powershell(self.POWERSHELL[0], "dimension"))[0][0], 2)

    def test_both_cmd_spellings_of_a_body_are_read(self) -> None:
        for spelling in ('"{\\"name\\": \\"docs\\", \\"FIELD\\": 4}"', '"{""name"": ""docs"", ""FIELD"": 4}"'):
            with self.subTest(spelling=spelling):
                self.assertAccepted(fence(f"curl -X POST {URL} ^", f"  -d {spelling.replace('FIELD', 'dimension')}", language="cmd"))
                self.assertRefused(fence(f"curl -X POST {URL} ^", f"  -d {spelling.replace('FIELD', 'dimenson')}", language="bat"), UNKNOWN)

    def test_an_odd_quote_on_a_cmd_line_above_does_not_hide_the_command(self) -> None:
        body = '"{\\"name\\":\\"docs\\",\\"dimenson\\":4}"'
        for above in ('echo Creating the 5" collection', 'rem the "name field', 'REM a "note'):
            with self.subTest(above=above):
                self.assertRefused(fence(above, f"curl -X POST {URL} -d {body}", language="cmd"), UNKNOWN, line=3)

    def test_a_single_quoted_body_in_a_cmd_block_is_refused_as_what_cmd_sends(self) -> None:
        self.assertRefused(fence(f"curl -X POST {URL} -d '{GOOD}'", language="cmd"), "the body is not JSON")


class StandardInputTests(Verdicts):
    """A here-document is on the page and is judged; a file or a variable is
    not, and on this server that is said for what it is."""

    def here(self, body: str, opener: str = "<<'EOF'", url: str = URL) -> str:
        return fence(f"curl -X POST {url} \\", f"  -d @- {opener}", body, "EOF")

    def test_a_good_here_document_is_accepted(self) -> None:
        self.assertAccepted(self.here(GOOD))
        self.assertAccepted(self.here(GOOD, opener="<<EOF"))
        self.assertAccepted(fence(f"curl -X POST {URL} --data-binary @- <<JSON", "{", '  "name": "docs",', '  "dimension": 4', "}", "JSON"))

    def test_a_bad_here_document_is_refused_for_its_body(self) -> None:
        self.assertRefused(self.here(BAD), UNKNOWN, line=2)
        self.assertRefused(self.here("not json"), "the body is not JSON")

    def test_a_here_string_is_judged(self) -> None:
        self.assertRefused(fence(f"curl -X POST {URL} -d @- <<< '{BAD}'"), UNKNOWN)
        self.assertAccepted(fence(f"curl -X POST {URL} -d @- <<< '{GOOD}'"))

    def test_a_here_document_on_another_host_is_judged_too(self) -> None:
        self.assertRefused(self.here(BAD, url="https://api.example.com/collections"), UNKNOWN)

    def test_standard_input_fed_by_a_pipe_or_a_file_is_refused_on_our_host(self) -> None:
        for page in (
            fence(f"cat body.json | curl -X POST {URL} -d @-"),
            fence(f"cat <<EOF | curl -X POST {URL} -d @-", GOOD, "EOF"),
            fence(f"curl -X POST {URL} -d @- < body.json"),
            fence(f"curl -X POST {URL} -d @-"),
            fence(f"curl -X POST {URL} -d @body.json"),
            fence(f"curl -X POST {URL} --json @body.json"),
        ):
            with self.subTest(page=page):
                self.assertRefused(page, "write the JSON in the command or in a here-document")

    def test_the_reason_names_what_holds_the_body(self) -> None:
        for command, holder in (
            (f"curl -X POST {URL} -d @body.json", "the file `body.json`"),
            (f'curl -X POST {URL} -d "$BODY"', "a variable"),
            (f"curl -X POST {URL} -d $BODY", "a variable"),
            (f'curl -X POST {URL} -d "$(cat body.json)"', "the output of a command"),
            (f"cat body.json | curl -X POST {URL} -d @-", "standard input, fed by a pipe"),
            (f"curl -X POST {URL} -d @- < body.json", "standard input, fed by a file"),
            (f"curl -X POST {URL} -d @-", "standard input, which nothing on the page feeds"),
        ):
            with self.subTest(command=command):
                self.assertRefused(fence(command), f"the body is in {holder}")

    def test_a_variable_set_on_the_page_is_still_not_followed(self) -> None:
        self.assertRefused(fence(f"BODY='{GOOD}'", f'curl -X POST {URL} -d "$BODY"'), "the body is in a variable", line=3)

    def test_a_hidden_body_on_another_host_is_reported_not_refused(self) -> None:
        self.assertNotJudged(fence('curl -X POST https://api.example.com/collections -d "$BODY"'), "the body is in a variable")

    def test_a_windows_variable_body_is_refused_on_our_host(self) -> None:
        self.assertRefused(fence(f"curl.exe -X POST {URL} -d $body", language="powershell"), "the body is in a variable")
        self.assertRefused(fence(f"curl -X POST {URL} -d %BODY%", language="cmd"), "the body is in a variable")

    def test_an_at_sign_after_data_raw_is_not_a_file(self) -> None:
        self.assertRefused(fence(f"curl -X POST {URL} --data-raw @body.json"), "the body is not JSON")

    def test_a_hidden_body_is_refused_whatever_the_case_of_the_host(self) -> None:
        self.assertRefused(fence("curl -X POST http://LOCALHOST:8080/collections -d @body.json"), "the body is in the file")


class RequestTests(Verdicts):
    """Which request a curl command sends: its URLs, its method, its bodies."""

    def test_every_url_of_a_command_is_judged(self) -> None:
        page = fence(f"curl -X POST -d '{BAD}' {URL} http://localhost:8080/v1/collections")
        self.assertEqual([kind for _, kind, _ in page_verdicts(page)], ["finding", "finding"])
        page = fence(f"curl -X POST -d '{GOOD}' {URL} --url http://localhost:8080/nowhere")
        self.assertEqual(sorted(kind for _, kind, _ in page_verdicts(page)), ["finding", "ok"])

    def test_a_remote_url_beside_ours_is_reported_and_ours_is_judged(self) -> None:
        page = fence(f"curl -X POST -d '{BAD}' https://api.example.com/hooks {URL}")
        self.assertEqual([kind for _, kind, _ in page_verdicts(page)], ["not judged", "finding"])

    def test_next_starts_another_request_with_its_own_options(self) -> None:
        page = fence(f"curl -X POST {URL} -d '{GOOD}' --next -X POST http://localhost:8080/query -d '{BAD}'")
        found = page_verdicts(page)
        self.assertEqual([kind for _, kind, _ in found], ["ok", "finding"])
        self.assertIn("POST /query", found[1][2])
        self.assertAccepted(fence(f"curl {URL} --next -X POST {URL} -d '{GOOD}'"))

    def test_a_redirection_is_not_the_url(self) -> None:
        self.assertAccepted(fence(f"curl -s -X POST -d '{GOOD}' > out/created.json {URL}"))
        self.assertRefused(fence(f"curl -s -X POST -d '{BAD}' {URL} > out/created.json 2>&1"), UNKNOWN)

    def test_an_empty_body_gets_a_verdict(self) -> None:
        self.assertRefused(fence(f"curl -X POST {URL} -d ''"), "the body is empty")
        self.assertRefused(fence(f'curl -X POST {URL} -d ""'), "the body is empty")

    def test_a_data_option_without_a_value_gets_a_verdict(self) -> None:
        self.assertRefused(fence(f"curl -X POST {URL} -d"), "a data option with no value")
        self.assertRefused(fence(f"curl -X POST {URL} --data"), "a data option with no value")

    def test_each_body_of_a_command_is_judged(self) -> None:
        self.assertRefused(fence(f"curl -X POST {URL} -d '{GOOD}' -d '{BAD}'"), UNKNOWN)
        self.assertRefused(fence(f"curl -X POST {URL} -d '{BAD}' -d '{GOOD}'"), UNKNOWN)

    def test_a_hidden_body_beside_a_written_one_is_still_refused(self) -> None:
        self.assertRefused(fence(f"curl -X POST {URL} -d '{GOOD}' -d @more.json"), "the body is in the file `more.json`")

    def test_the_last_method_option_wins(self) -> None:
        self.assertAccepted(fence(f"curl -X GET -X POST {URL} -d '{GOOD}'"))
        self.assertRefused(fence(f"curl -X POST --request DELETE {URL} -d '{GOOD}'"), "`DELETE /collections` is not an operation")

    def test_the_method_defaults_to_post_with_a_body_and_to_get_with_a_query(self) -> None:
        self.assertAccepted(fence(f"curl {URL} -d '{GOOD}'"))
        self.assertRefused(fence(f"curl http://localhost:8080/guardrails -d '{{}}'"), "`POST /guardrails` is not an operation")
        self.assertNotJudged(fence(f"curl -G {URL} -d 'limit=5'"), "no body is sent")
        self.assertNotJudged(fence(f"curl --get {URL} -d 'limit=5'"), "no body is sent")
        self.assertRefused(fence("curl -G http://localhost:8080/query -d 'q=1'"), "`GET /query` is not an operation")

    def test_a_glued_method_and_a_glued_body_are_read(self) -> None:
        self.assertRefused(fence(f"curl -sXPOST {URL} -d'{BAD}'"), UNKNOWN)
        self.assertRefused(fence(f"curl -XDELETE {URL} -d'{GOOD}'"), "`DELETE /collections` is not an operation")

    def test_the_value_of_a_header_is_neither_a_url_nor_a_body(self) -> None:
        self.assertRefused(fence(f"curl -X POST -H 'Content-Type: application/json' --header 'X-Origin: http://localhost:8080/nowhere' {URL} -d '{BAD}'"), UNKNOWN)
        self.assertAccepted(fence(f"curl -X POST --header 'X-Origin: http://localhost:8080/nowhere' {URL} -d '{GOOD}'"))

    def test_a_fragment_does_not_end_the_url(self) -> None:
        self.assertRefused(fence(f"curl -X POST {URL}#create -d '{BAD}'"), UNKNOWN)
        self.assertRefused(fence(f"curl -X POST '{URL}?wait=true' -d '{BAD}'"), UNKNOWN)

    def test_the_word_that_looks_like_a_url_is_the_url(self) -> None:
        self.assertRefused(fence(f"curl -X POST --some-new-option value {URL} -d '{BAD}'"), UNKNOWN)

    def test_the_first_plain_word_is_the_url_when_none_looks_like_one(self) -> None:
        self.assertNotJudged(fence(f"curl -X POST api.internal/nowhere -d '{GOOD}'"), "no route")

    def test_the_value_of_an_option_this_guard_knows_is_not_a_url(self) -> None:
        for option in ("-o out.json", "--output out.json", "-u name", "--connect-timeout 5", "-w '%{http_code}'", "--cacert ca.pem", "-A agent", "--max-time 3"):
            with self.subTest(option=option):
                self.assertRefused(fence(f"curl -X POST {option} \"$VELESDB_URL/collections\" -d '{BAD}'"), UNKNOWN)
