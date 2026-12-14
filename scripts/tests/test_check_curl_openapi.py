"""Tests for scripts/check-curl-openapi.py, and above all its refusals.

A `curl ... -d '{...}'` example is a second copy of a request schema, and the
server ignores a field it does not know: an example with a renamed field is
not refused for it. The guard compares each documented body with `docs/openapi.json`.
These tests hand it pages of their own, because the repository, once correct,
can no longer show it refusing anything.

The shell shapes a command takes are in `curl_openapi_lexed_cases.py`, imported
below so that discovery runs them; what the guard declares it does not read is
pinned here, shape by shape, so that the declaration and the code cannot part.
"""

from __future__ import annotations

import json
import unittest

from scripts.tests.curl_openapi_fixture import BAD, GOOD, REPO_ROOT, SPEC, UNKNOWN, URL, Verdicts, fence, guard, page_verdicts, run, tree
from scripts.tests.curl_openapi_lexed_cases import (  # noqa: F401  (collected by discovery)
    BrokenBlockTests,
    CommandWordTests,
    HostTests,
    RequestTests,
    StandardInputTests,
    WindowsBodyTests,
)

HOST = "http://localhost:8080"
WORKFLOW = REPO_ROOT / ".github" / "workflows" / "doc-contract.yml"
#: Every file the guard and its self-test are made of.
SOURCES = (
    "scripts/check-curl-openapi.py",
    "scripts/doc_shell_lexer.py",
    "scripts/doc_code_regions.py",
    "scripts/doc_curl_arguments.py",
    "scripts/tests/test_check_curl_openapi.py",
    "scripts/tests/test_doc_shell_lexer.py",
    "scripts/tests/curl_openapi_fixture.py",
    "scripts/tests/curl_openapi_lexed_cases.py",
)


def post(path: str, body: str) -> str:
    return fence(f"curl -X POST {HOST}{path} \\", '  -H "Content-Type: application/json" \\', f"  -d '{body}'")


class SchemaTests(Verdicts):
    """What a body is held to: the top-level fields of its operation."""

    def test_a_body_that_matches_its_schema_is_accepted(self) -> None:
        self.assertAccepted(post("/collections", GOOD))
        self.assertAccepted(post("/v1/collections", GOOD))
        self.assertAccepted(post("/collections/docs/search", '{"vector": [0.1, 0.2], "top_k": 5}'))

    def test_an_unknown_field_is_refused_with_the_fields_the_schema_has(self) -> None:
        self.assertRefused(post("/collections", BAD), UNKNOWN, line=2)
        self.assertIn("`Create` has: dimension, metric, name", page_verdicts(post("/collections", BAD))[0][2])

    def test_a_missing_required_field_is_refused(self) -> None:
        self.assertRefused(post("/collections", '{"dimension": 4}'), "required field `name` is missing")

    def test_a_field_written_twice_is_refused(self) -> None:
        self.assertRefused(post("/collections", '{"name": "a", "name": "b"}'), "field `name` is written 2 times")

    def test_a_body_that_is_not_json_is_refused(self) -> None:
        self.assertRefused(post("/collections", "{name: docs}"), "the body is not JSON")
        self.assertRefused(post("/collections", "name=docs"), "the body is not JSON")

    def test_a_body_that_is_not_an_object_is_refused(self) -> None:
        self.assertRefused(post("/collections", '["docs"]'), "the body is not a JSON object")

    def test_an_elision_is_read_and_does_not_excuse_a_required_field(self) -> None:
        for body in ('{"vector": [0.1, 0.2, ...], "top_k": 5}', '{"vector": [...]}', '{"vector": ..., "filter": {...}}', '{"vector": [0.1, …, 0.9]}'):
            with self.subTest(body=body):
                self.assertAccepted(post("/collections/docs/search", body))
        self.assertRefused(post("/collections/docs/search", '{"top_k": 5, ...}'), "required field `vector` is missing")
        self.assertRefused(post("/collections/docs/search", '{..., "topk": 5}'), "unknown field `topk`")

    def test_dots_inside_a_string_are_a_value(self) -> None:
        self.assertAccepted(post("/query", '{"query": "SELECT ... FROM docs, ..."}'))

    def test_only_the_top_level_is_judged(self) -> None:
        self.assertAccepted(post("/collections/docs/search", '{"vector": [0.1], "filter": {"anything": {"goes": 1}}}'))
        self.assertAccepted(post("/collections", '{"name": 4, "dimension": "four"}'))

    def test_an_open_schema_accepts_any_field(self) -> None:
        self.assertAccepted(fence(f"curl -X PUT {HOST}/guardrails -d '{{\"anything\": 1}}'"))

    def test_a_schema_that_says_whether_it_takes_other_fields_is_believed(self) -> None:
        self.assertRefused(fence(f"curl -X PUT {HOST}/limits -d '{{\"rate\": 1, \"burst\": 2}}'"), "unknown field `burst`")
        self.assertAccepted(fence(f"curl -X PATCH {HOST}/limits -d '{{\"rate\": 1, \"burst\": 2}}'"))

    def test_an_all_of_schema_has_the_fields_and_the_required_of_its_members(self) -> None:
        self.assertAccepted(post("/collections/docs/search/hybrid", '{"vector": [0.1], "rrf_k": 60}'))
        self.assertRefused(post("/collections/docs/search/hybrid", '{"vector": [0.1], "rrf": 60}'), "unknown field `rrf`")
        self.assertRefused(post("/collections/docs/search/hybrid", '{"rrf_k": 60}'), "required field `vector` is missing")

    def test_a_schema_with_alternatives_names_only_some_of_its_fields(self) -> None:
        """`oneOf` and `anyOf` add fields the guard does not follow: such a
        schema is open, whatever `properties` it also declares."""
        for method in ("POST", "PUT"):
            with self.subTest(method=method):
                self.assertAccepted(fence(f"curl -X {method} {HOST}/shapes -d '{{\"kind\": \"a\", \"circle\": 1}}'"))

    def test_an_all_of_schema_with_an_open_member_is_open_and_keeps_what_is_required(self) -> None:
        self.assertAccepted(fence(f"curl -X PATCH {HOST}/shapes -d '{{\"vector\": [0.1], \"anything\": 1}}'"))
        self.assertRefused(fence(f"curl -X PATCH {HOST}/shapes -d '{{\"anything\": 1}}'"), "required field `vector` is missing")

    def test_a_route_that_does_not_exist_is_refused(self) -> None:
        self.assertRefused(post("/collections/docs/search/sparse", '{"vector": [0.1]}'), "no route of docs/openapi.json matches `/collections/docs/search/sparse`")

    def test_a_literal_segment_wins_over_a_parameter(self) -> None:
        """Whatever the order of the two routes in the spec: the fixture lists
        the parameter first, the tree of this repository the literal."""
        paths = list(SPEC["paths"])
        self.assertLess(paths.index("/collections/{name}/points/{id}"), paths.index("/collections/{name}/points/raw"))
        self.assertNotJudged(post("/collections/docs/points/raw", "x"), "is not JSON (application/octet-stream)")
        self.assertRefused(post("/collections/docs/points/7", "x"), "`POST /collections/{name}/points/{id}` is not an operation")

    def test_a_method_the_route_does_not_have_is_refused(self) -> None:
        page = fence(f"curl -X PUT {URL} -d '{GOOD}'")
        self.assertRefused(page, "`PUT /collections` is not an operation; the route answers GET, POST")

    def test_a_body_sent_to_an_operation_that_takes_none_is_refused(self) -> None:
        self.assertRefused(post("/collections/docs/flush", "{}"), "`POST /collections/{name}/flush` takes no body")

    def test_a_command_without_a_data_option_is_not_judged_at_all(self) -> None:
        self.assertUnseen(fence(f"curl {HOST}/nowhere", f"curl -X DELETE {HOST}/collections/docs", f"curl -X POST {HOST}/collections/docs/flush"))


class NotReadTests(Verdicts):
    """The shapes `blind_spot` in scripts/guards.json declares, one by one.

    Each of these is a body the guard does not compare. A test that starts to
    fail here means the guard reads more than it says: move the shape out of
    the declaration, and out of this class.
    """

    BODY = f"'{BAD}'"

    def test_a_form_or_an_upload_is_not_a_json_body(self) -> None:
        for option in ("-F", "--form", "--form-string", "-T", "--upload-file"):
            with self.subTest(option=option):
                self.assertUnseen(fence(f"curl -X POST {URL} {option} {self.BODY}"))

    def test_another_client_is_not_read(self) -> None:
        for command in (f"wget --post-data={self.BODY} {URL}", f"http POST {URL} dimenson=4", f"Invoke-RestMethod -Method Post -Uri {URL} -Body {self.BODY}"):
            with self.subTest(command=command):
                self.assertUnseen(fence(command))

    def test_a_command_handed_to_another_program_as_a_string_is_not_read(self) -> None:
        self.assertUnseen(fence(f'sh -c "curl -X POST {URL} -d {self.BODY}"'))
        self.assertUnseen(fence(f'subprocess.run(["curl", "-X", "POST", "{URL}", "-d", {self.BODY}])', language="python"))
        self.assertUnseen(fence(f'command = "curl -X POST {URL} -d {self.BODY}"', language="toml"))
        self.assertUnseen(fence(json.dumps({"run": f"curl -X POST {URL} -d {self.BODY}"}), language="json"))

    def test_prose_is_not_read(self) -> None:
        self.assertUnseen(f"Run curl -X POST {URL} -d {self.BODY} to create it.\n")

    def test_a_code_span_over_several_lines_is_not_read(self) -> None:
        self.assertUnseen(f"Run `curl -X POST {URL}\n-d {self.BODY}` to create it.\n")

    def test_a_comment_that_does_not_start_with_the_command_is_not_read(self) -> None:
        self.assertUnseen(fence(f"# e.g. curl -X POST {URL} -d {self.BODY}"))

    def test_a_commented_out_command_ends_at_the_first_line_that_is_not_a_comment(self) -> None:
        """The run of comment lines is the command: a comment further down,
        after a line of code, is not its continuation."""
        self.assertUnseen(fence(f"# curl -X POST {URL} \\", "echo between", f"#   -d {self.BODY}"))
        self.assertUnseen(fence(f"# curl -X POST {URL} \\", "", f"#   -d {self.BODY}"))

    def test_html_other_than_a_pre_block_is_not_read(self) -> None:
        self.assertUnseen(f"<code>curl -X POST {URL} -d {self.BODY}</code>\n")


class UrlEncodedDataTests(Verdicts):
    """`--data-urlencode` sends its content URL-encoded: `{"a": 1}` leaves as
    `%7B%22a%22...`, which no JSON operation reads, whatever it holds."""

    def test_a_json_content_type_with_url_encoded_data_is_refused(self) -> None:
        for header in ("-H 'Content-Type: application/json'", '--header "content-type: application/json; charset=utf-8"'):
            with self.subTest(header=header):
                self.assertRefused(fence(f"curl -X POST {URL} {header} --data-urlencode '{GOOD}'"), "--data-urlencode does not send JSON")

    def test_url_encoded_data_is_never_judged_as_a_json_body(self) -> None:
        self.assertNotJudged(fence(f"curl -X POST {URL} --data-urlencode '{BAD}'"), "--data-urlencode sends a URL-encoded form")


class ShellHereDocumentTests(Verdicts):
    """A here-document fed to a shell is a script on the page: its commands are read."""

    def test_a_curl_command_in_a_here_document_fed_to_a_shell_is_judged(self) -> None:
        for shell in ("sh", "bash", "zsh", "bash -s", "/bin/sh -s --", "sh -e", "bash --norc", "bash -s -- one two", "sh -"):
            with self.subTest(shell=shell):
                page = fence(f"{shell} <<'EOF'", "set -e", f"curl -X POST {URL} -d '{BAD}'", "EOF")
                self.assertRefused(page, UNKNOWN, line=4)
                self.assertAccepted(page.replace(BAD, GOOD))

    def test_a_shell_option_value_is_no_script_operand(self) -> None:
        for shell in (
            "bash -o pipefail", "bash -eo pipefail", "bash +o posix", "sh -o errexit -s", "bash -O extglob",
            "bash +O extglob", "bash --rcfile rc", "bash --init-file rc -s -- arg",
        ):
            with self.subTest(shell=shell):
                page = fence(f"{shell} <<'EOF'", "set -e", f"curl -X POST {URL} -d '{BAD}'", "EOF")
                self.assertRefused(page, UNKNOWN, line=4)
                self.assertAccepted(page.replace(BAD, GOOD))

    def test_a_shell_run_through_a_command_prefix_reads_its_script(self) -> None:
        for shell in (
            "sudo bash", "sudo -u root bash", "sudo -uroot -E bash", "sudo -E -- bash -e", "/usr/bin/sudo /bin/bash",
            "env bash", "env -i FOO=1 bash", "env -u HOME sh", "time bash", "time -p sh", "nice -n 5 bash",
            "nice -10 bash", "command bash", "exec bash", "exec -a name bash", "sudo env FOO=1 bash -o pipefail",
        ):
            with self.subTest(shell=shell):
                page = fence(f"{shell} <<'EOF'", "set -e", f"curl -X POST {URL} -d '{BAD}'", "EOF")
                self.assertRefused(page, UNKNOWN, line=4)
                self.assertAccepted(page.replace(BAD, GOOD))

    def test_a_here_document_fed_to_another_program_is_data(self) -> None:
        for program in (
            "cat", "tee script.sh", "python3 -", "sh -c 'echo hi'", "bash -ec 'echo hi'", "bash script.sh", "sh -- script.sh",
            "bash -o pipefail script.sh", "bash --rcfile rc script.sh", "sudo cat", "sudo bash -c 'echo hi'",
            "sudo -l bash", "command -v bash", "time python3 -", "env -S 'bash -e'", "nice -n 5 tee out.sh",
        ):
            with self.subTest(program=program):
                self.assertUnseen(fence(f"{program} <<'EOF'", f"curl -X POST {URL} -d '{BAD}'", "EOF"))


class CommandLineTests(unittest.TestCase):
    def test_a_tree_whose_bodies_match_answers_0_and_counts_them(self) -> None:
        root = tree(self, {"README.md": post("/collections", GOOD), "docs/guides/a.md": post("/query", '{"query": "SELECT 1"}')})
        code, out = run(root)
        self.assertEqual(code, 0, out)
        self.assertIn("check-curl-openapi: 2 curl bodies checked against docs/openapi.json, all match", out)

    def test_a_finding_answers_1_with_its_page_and_line(self) -> None:
        root = tree(self, {"docs/guides/a.md": "# A\n\n" + post("/collections", BAD)})
        code, out = run(root)
        self.assertEqual(code, 1, out)
        self.assertIn("docs/guides/a.md:4: POST /collections: unknown field `dimenson`", out)
        self.assertIn("findings in 1 of 1 curl requests carrying a body", out)

    def test_what_is_not_judged_is_printed_and_counted_without_failing(self) -> None:
        root = tree(self, {"README.md": post("/collections/docs/points/raw", "x") + post("/collections", GOOD)})
        code, out = run(root)
        self.assertEqual(code, 0, out)
        self.assertIn("README.md:2: not judged: the body of `POST /collections/{name}/points/raw` is not JSON", out)
        self.assertIn("1 curl bodies checked against docs/openapi.json, all match; 1 not judged", out)

    def test_each_line_of_the_report_stands_on_its_own(self) -> None:
        root = tree(self, {"README.md": post("/collections", GOOD) + post("/collections", BAD) + post("/query", "{}")})
        code, out = run(root)
        self.assertEqual(code, 1, out)
        self.assertEqual(
            [line.split(": ", 1)[0] for line in out.splitlines()[:2]], ["README.md:7", "README.md:12"], out
        )
        self.assertNotIn("\n\n", out)

    def test_bodies_that_match_print_nothing_but_the_summary(self) -> None:
        code, out = run(tree(self, {"README.md": post("/collections", GOOD) + post("/collections", GOOD)}))
        self.assertEqual((code, len(out.splitlines())), (0, 1), out)
        self.assertFalse(out.startswith("\n"), out)

    def test_verbose_lists_every_body_read(self) -> None:
        root = tree(self, {"README.md": post("/collections", GOOD)})
        self.assertNotIn("README.md:2", run(root)[1])
        self.assertIn("README.md:2: ok: POST /collections", run(root, "--verbose")[1])

    def test_only_the_readme_and_the_pages_under_docs_are_read(self) -> None:
        root = tree(self, {"crates/x/README.md": post("/collections", BAD), "CONTRIBUTING.md": post("/collections", BAD), "docs/a/b/c.md": post("/collections", GOOD)})
        code, out = run(root)
        self.assertEqual(code, 0, out)
        self.assertIn("1 curl bodies checked", out)

    def test_a_spec_that_cannot_be_read_answers_2(self) -> None:
        page = {"README.md": post("/collections", GOOD)}
        for spec in (None, "{not json", "{}", '{"paths": []}', '{"paths": {}}', '{"paths": ["/collections"]}'):
            with self.subTest(spec=spec):
                code, out = run(tree(self, page, spec=spec))
                self.assertEqual(code, 2, out)
                self.assertIn("check-curl-openapi: cannot run", out)

    def cannot_run(self, root, fragment: str) -> None:
        """Exit 2 on one line that names the cause: never a traceback, never a finding."""
        try:
            code, out = run(root)
        except Exception as error:  # noqa: BLE001  (the point: no exception leaves the guard)
            self.fail(f"the guard raised {error!r} instead of answering 2")
        self.assertEqual(code, 2, out)
        self.assertEqual(len(out.strip().splitlines()), 1, out)
        self.assertIn("check-curl-openapi: cannot run", out)
        self.assertIn(fragment, out)

    def test_a_page_that_is_not_utf_8_answers_2_and_names_the_page(self) -> None:
        root = tree(self, {"README.md": post("/collections", GOOD)})
        (root / "docs" / "latin.md").write_bytes("# Café\n".encode("latin-1"))
        self.cannot_run(root, "docs/latin.md cannot be read")

    def test_a_reference_the_spec_does_not_define_answers_2(self) -> None:
        dangling = json.loads(json.dumps(SPEC))
        del dangling["components"]["schemas"]["Create"]
        self.cannot_run(tree(self, {"README.md": post("/collections", GOOD)}, spec=dangling), "`Create`, which is not under components/schemas")
        del dangling["components"]
        self.cannot_run(tree(self, {"README.md": post("/collections", GOOD)}, spec=dangling), "`Create`")

    def test_a_json_body_the_spec_gives_no_schema_answers_2(self) -> None:
        bare = json.loads(json.dumps(SPEC))
        bare["paths"]["/collections"]["post"]["requestBody"]["content"]["application/json"] = {}
        self.cannot_run(tree(self, {"README.md": post("/collections", GOOD)}, spec=bare), "the JSON body of `POST /collections` declares no schema")

    def test_a_tree_without_a_page_answers_2(self) -> None:
        code, out = run(tree(self, {}))
        self.assertEqual(code, 2, out)


class RepositoryTests(unittest.TestCase):
    def test_every_documented_body_of_this_repository_matches_the_spec(self) -> None:
        code, out = run(REPO_ROOT)
        self.assertEqual(code, 0, out)

    def test_the_guard_is_registered_with_its_self_test(self) -> None:
        registry = json.loads((REPO_ROOT / "scripts" / "guards.json").read_text(encoding="utf-8"))
        entry = next(entry for entry in registry["guards"] if entry["script"] == "scripts/check-curl-openapi.py")
        self.assertEqual(entry["self_test"], "scripts.tests.test_check_curl_openapi")
        self.assertEqual(entry["workflow"], ".github/workflows/doc-contract.yml")

    def test_the_workflow_runs_the_guard_after_both_self_tests(self) -> None:
        text = WORKFLOW.read_text(encoding="utf-8")
        lexer = text.index("python3 -m unittest scripts.tests.test_doc_shell_lexer")
        suite = text.index("python3 -m unittest scripts.tests.test_check_curl_openapi")
        self.assertLess(max(lexer, suite), text.index("python3 scripts/check-curl-openapi.py"))

    def test_a_push_that_edits_the_guard_or_its_self_test_runs_the_workflow(self) -> None:
        text = WORKFLOW.read_text(encoding="utf-8")
        filter_ = text[text.index("paths:") : text.index("permissions:")]
        self.assertEqual([source for source in SOURCES if f"- '{source}'" not in filter_], [])
        self.assertEqual([source for source in SOURCES if not (REPO_ROOT / source).is_file()], [])
        self.assertIn("- 'docs/**'", filter_)


if __name__ == "__main__":
    unittest.main()
