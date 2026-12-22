"""Tests for scripts/doc_shell_lexer.py: the code regions of a page, and the
commands of a region.

The lexer is what the curl guard stands on. Each rule it applies is one a
documented command once slipped through when the guard looked for `curl ` with
a regular expression, so each has a test that shows the words it yields.
"""

from __future__ import annotations

import importlib.util
import sys
import unittest
from pathlib import Path

SCRIPT_PATH = Path(__file__).resolve().parent.parent / "doc_shell_lexer.py"
_SPEC = importlib.util.spec_from_file_location("doc_shell_lexer", SCRIPT_PATH)
lexer = importlib.util.module_from_spec(_SPEC)
sys.modules[_SPEC.name] = lexer
_SPEC.loader.exec_module(lexer)


def commands(text: str, language: str = "") -> list[list[str]]:
    return [[word.text for word in command.words] for command in lexer.lex(text, language).commands]


def regions(markdown: str) -> list[tuple[int, str, str]]:
    return [(region.line, region.language, region.text) for region in lexer.code_regions(markdown)]


class RegionTests(unittest.TestCase):
    def test_a_fenced_block_is_a_region_with_its_language_and_line(self) -> None:
        page = "Text\n\n```bash\ncurl a\n```\n"
        self.assertEqual(regions(page), [(4, "bash", "curl a\n")])

    def test_a_tilde_fence_and_a_longer_fence_are_fences(self) -> None:
        page = "~~~sh\na\n~~~\n\n````\n```\nb\n````\n"
        self.assertEqual([text for _, _, text in regions(page)], ["a\n", "```\nb\n"])

    def test_a_fence_in_a_list_is_read_without_its_indentation(self) -> None:
        page = "1. Step\n\n   ```sh\n   curl a \\\n     -d x\n   ```\n"
        self.assertEqual(regions(page), [(4, "sh", "curl a \\\n  -d x\n")])

    def test_a_fence_in_a_blockquote_is_read_without_its_markers(self) -> None:
        page = "> Note\n>\n> ```sh\n> curl a\n> ```\n"
        self.assertEqual(regions(page), [(4, "sh", "curl a\n")])

    def test_the_language_is_the_first_word_of_the_info_string_in_lower_case(self) -> None:
        page = "```PowerShell title=x\na\n```\n"
        self.assertEqual(regions(page)[0][1], "powershell")

    def test_a_fence_left_open_runs_to_the_end_of_the_page(self) -> None:
        self.assertEqual(regions("```sh\ncurl a\n"), [(2, "sh", "curl a\n")])

    def test_an_indented_block_is_a_region(self) -> None:
        page = "Run:\n\n    curl a\n    curl b\n\nDone.\n"
        self.assertEqual(regions(page), [(3, "", "curl a\ncurl b\n")])

    def test_an_indented_block_runs_over_a_blank_line_and_stops_before_the_last(self) -> None:
        page = "Run:\n\n    curl a\n\n    curl b\n\n\nDone.\n"
        self.assertEqual(regions(page), [(3, "", "curl a\n\ncurl b\n")])

    def test_an_indented_block_ends_at_a_line_that_is_not_indented(self) -> None:
        page = "Run:\n\n    curl a\nDone with it.\n"
        self.assertEqual(regions(page), [(3, "", "curl a\n")])

    def test_an_indented_line_that_continues_a_paragraph_is_not_a_region(self) -> None:
        self.assertEqual(regions("Run it with\n    curl a\n"), [])
        self.assertEqual(regions("    curl a\n"), [(1, "", "curl a\n")])

    def test_a_pre_block_is_a_region_with_its_entities_decoded(self) -> None:
        page = "<pre><code>curl a -d &#39;{&quot;k&quot;: 1}&#39;\n</code></pre>\n"
        self.assertEqual(regions(page), [(1, "", "curl a -d '{\"k\": 1}'\n")])

    def test_a_pre_block_over_several_lines_keeps_its_first_line(self) -> None:
        page = "Intro\n<pre>\ncurl a\ncurl b\n</pre>\n"
        self.assertEqual(regions(page), [(2, "", "\ncurl a\ncurl b\n")])

    def test_a_one_line_code_span_is_a_region(self) -> None:
        page = "Send `curl a -d x` or ``curl `b` ``.\n"
        self.assertEqual(regions(page), [(1, "", "curl a -d x"), (1, "", "curl `b` ")])

    def test_a_code_span_over_two_lines_is_not_a_region(self) -> None:
        self.assertEqual(regions("Send `curl a\n-d x` now.\n"), [])

    def test_prose_is_not_a_region(self) -> None:
        self.assertEqual(regions("Use curl -d to send a body.\n"), [])


class ShellTests(unittest.TestCase):
    def test_words_are_split_on_blanks_and_commands_on_newlines(self) -> None:
        self.assertEqual(commands("curl a b\necho c\n"), [["curl", "a", "b"], ["echo", "c"]])

    def test_a_command_keeps_the_line_it_starts_on(self) -> None:
        lexed = lexer.lex("\n\ncurl a\n", "sh", first_line=10)
        self.assertEqual([command.line for command in lexed.commands], [12])

    def test_separators_and_pipes_end_a_command(self) -> None:
        self.assertEqual(commands("a 1; b 2 && c 3 || d 4 | e 5 & f"), [["a", "1"], ["b", "2"], ["c", "3"], ["d", "4"], ["e", "5"], ["f"]])

    def follows(self, text: str, language: str = "sh") -> list[tuple[str, str, bool]]:
        return [(command.words[0].text, command.follows, command.glued) for command in lexer.lex(text, language).commands]

    def test_a_command_says_what_separates_it_from_the_one_before(self) -> None:
        self.assertEqual(
            self.follows("a 1; b\nc | d && e & f\n"),
            [("a", "", False), ("b", ";", False), ("c", "\n", True), ("d", "|", False), ("e", "&&", False), ("f", "&", False)],
        )

    def test_a_separator_with_no_blank_on_either_side_is_glued(self) -> None:
        self.assertEqual(self.follows("curl a?x=1&y=2 -d b\n")[1], ("y=2", "&", True))
        self.assertEqual(self.follows("curl a& y\n")[1], ("y", "&", False))
        self.assertEqual(self.follows("curl a &y\n")[1], ("y", "&", False))
        self.assertEqual(self.follows("curl a?x=1&y=2\n", "cmd")[1], ("y=2", "&", True))

    def test_a_substitution_does_not_change_what_its_command_follows(self) -> None:
        self.assertEqual(self.follows("a; X=$(b & c) d & e\n"), [("a", "", False), ("b", "", False), ("c", "&", False), ("X=$(b & c)", ";", False), ("e", "&", False)])

    def test_a_backslash_newline_continues_the_command(self) -> None:
        self.assertEqual(commands("curl a \\\n  -d x\n"), [["curl", "a", "-d", "x"]])

    def test_a_page_saved_with_windows_line_ends_is_read_alike(self) -> None:
        self.assertEqual(commands("curl a \\\r\n  -d 'x\r\ny'\r\ncurl b\r\n"), [["curl", "a", "-d", "x\ny"], ["curl", "b"]])

    def test_a_backslash_newline_glued_to_a_word_joins_it(self) -> None:
        self.assertEqual(commands("curl\\\n -d x\ncu\\\nrl y"), [["curl", "-d", "x"], ["curl", "y"]])

    def test_a_single_quote_keeps_everything(self) -> None:
        self.assertEqual(commands("curl -d '{\"a\": \"$b\" #c}'"), [["curl", "-d", '{"a": "$b" #c}']])

    def test_a_double_quote_reads_its_escapes(self) -> None:
        self.assertEqual(commands('curl -d "{\\"a\\": 1}"'), [["curl", "-d", '{"a": 1}']])

    def test_a_double_quote_keeps_a_backslash_before_any_other_character(self) -> None:
        self.assertEqual(commands('curl -d "{\\"a\\": \\"x\\ny\\"}"'), [["curl", "-d", '{"a": "x\\ny"}']])

    def test_a_backslash_newline_inside_a_double_quote_joins_the_two_lines(self) -> None:
        self.assertEqual(commands('curl -d "{\\\n}" a\n'), [["curl", "-d", "{}", "a"]])

    def test_a_dollar_before_a_quote_is_not_part_of_the_word(self) -> None:
        """`$'…'` and `$"…"` are quotes: the `$` announces them."""
        self.assertEqual(commands("echo $'x y' $\"z\" a$\n"), [["echo", "x y", "z", "a$"]])

    def test_adjacent_quotes_make_one_word(self) -> None:
        self.assertEqual(commands("curl -d '{\"a\": '\"1\"'}'"), [["curl", "-d", '{"a": 1}']])

    def test_an_empty_quote_is_a_word(self) -> None:
        words = lexer.lex("curl -d ''", "sh").commands[0].words
        self.assertEqual([(word.text, word.quoted) for word in words], [("curl", False), ("-d", False), ("", True)])

    def test_a_comment_ends_at_the_line_and_is_kept(self) -> None:
        lexed = lexer.lex("# it's a note\ncurl a # tail\n", "sh")
        self.assertEqual(commands("# it's a note\ncurl a # tail\n"), [["curl", "a"]])
        self.assertEqual([(comment.line, comment.text) for comment in lexed.comments], [(1, "it's a note"), (2, "tail")])

    def test_a_hash_inside_a_word_is_not_a_comment(self) -> None:
        self.assertEqual(commands("curl http://h/p#frag x"), [["curl", "http://h/p#frag", "x"]])

    def test_a_variable_is_kept_as_written_and_marked(self) -> None:
        words = lexer.lex('curl "$BODY" ${HOST}/p pre$X', "sh").commands[0].words
        self.assertEqual([(word.text, word.hidden) for word in words[1:]], [("$BODY", "a variable"), ("${HOST}/p", ""), ("pre$X", "")])

    def test_a_word_says_whether_a_shell_would_expand_part_of_it(self) -> None:
        text = "curl \"$BODY\" ${HOST}/p pre$X `id` 'a $v b' \"cost \\$5\" plain $(( 1 << 2 ))"
        words = next(command.words for command in lexer.lex(text, "sh").commands if command.words[0].text == "curl")
        self.assertEqual(
            [(word.text, word.expands) for word in words[1:]],
            [("$BODY", True), ("${HOST}/p", True), ("pre$X", True), ("`id`", True), ("a $v b", False), ("cost $5", False), ("plain", False), ("$(( 1 << 2 ))", True)],
        )

    def test_a_substitution_is_one_word_and_its_commands_are_read(self) -> None:
        lexed = lexer.lex("R=$(curl a -d 'x y') ; echo \"$(date +%s)\"", "sh")
        self.assertEqual(
            [[word.text for word in command.words] for command in lexed.commands],
            [["curl", "a", "-d", "x y"], ["R=$(curl a -d 'x y')"], ["date", "+%s"], ["echo", "$(date +%s)"]],
        )
        self.assertEqual(lexed.commands[3].words[1].hidden, "the output of a command")

    def test_a_substitution_inside_a_double_quote_does_not_end_the_word(self) -> None:
        self.assertEqual(commands('curl -H "X: $(id -u) y" a')[-1], ["curl", "-H", "X: $(id -u) y", "a"])

    def test_a_back_tick_substitution_is_read_like_the_other(self) -> None:
        self.assertEqual(commands("curl -H \"T: `date`\" a"), [["date"], ["curl", "-H", "T: `date`", "a"]])

    def test_a_braced_expansion_is_one_word(self) -> None:
        self.assertEqual(commands('curl "${URL:-http://h}/p"'), [["curl", "${URL:-http://h}/p"]])

    def test_arithmetic_with_a_shift_is_not_a_here_document(self) -> None:
        self.assertEqual(commands("N=$(( 1 << 2 ))\ncurl a\n"), [["N=$(( 1 << 2 ))"], ["curl", "a"]])

    def test_an_arithmetic_command_with_a_shift_is_not_a_here_document(self) -> None:
        text = "(( n = 1 << 2 ))\ncurl a\n"
        self.assertEqual(commands(text), [["(( n = 1 << 2 ))"], ["curl", "a"]])
        self.assertIsNone(lexer.lex(text, "sh").unread)
        self.assertIsNone(lexer.lex(text, "sh").commands[0].stdin)

    def test_an_arithmetic_command_is_a_word_wherever_a_command_may_start(self) -> None:
        self.assertEqual(
            commands("if (( x << 1 > 4 )); then curl a; fi\n"),
            [["if", "(( x << 1 > 4 ))"], ["then", "curl", "a"], ["fi"]],
        )
        self.assertEqual(
            commands("for (( i = 1 << 2; i > 0; i-- )); do curl a; done\n"),
            [["for", "(( i = 1 << 2; i > 0; i-- ))"], ["do", "curl", "a"], ["done"]],
        )
        self.assertEqual(commands("N=$( (( 1 << 2 )) && echo 4 )\ncurl a\n")[-1], ["curl", "a"])

    def test_arithmetic_is_read_by_parenthesis_depth_at_any_nesting(self) -> None:
        for text in ("x=$(( (1 + (2 << 3)) ))", "(( a = (1 + ((2 << 3) * (4 << b))) ))", "echo $(( ((1 << 2)) ))", "(( a = 1 <<\n 2 ))"):
            with self.subTest(text=text):
                lexed = lexer.lex(f"{text}\ncurl a\n", "sh")
                self.assertEqual([[word.text for word in command.words] for command in lexed.commands][-1], ["curl", "a"])
                self.assertEqual(lexed.commands[0].words[-1].text, text.removeprefix("echo "))
                self.assertIsNone(lexed.unread)
                self.assertIsNone(lexed.commands[0].stdin)

    def test_parentheses_that_close_one_at_a_time_are_subshells(self) -> None:
        self.assertEqual(commands("((echo a) | (jq .))\n"), [["echo", "a"], ["jq", "."]])
        self.assertEqual(commands("X=$((echo a); echo b)\n"), [["echo", "a"], ["echo", "b"], ["X=$((echo a); echo b)"]])

    def test_a_subshell_inside_a_substitution_does_not_close_it(self) -> None:
        self.assertEqual(commands("Y=$( (a) | (b; (c)) ) d\n"), [["a"], ["b"], ["c"], ["Y=$( (a) | (b; (c)) )", "d"]])
        self.assertEqual(lexer.lex("Y=$( (a) d\n", "sh").unread.what, "substitution")

    def test_an_arithmetic_expansion_does_not_hide_a_curl(self) -> None:
        self.assertEqual(commands("X=$((curl a -d b))\n")[0], ["curl", "a", "-d", "b"])

    def test_a_semicolon_between_two_parentheses_makes_them_a_substitution(self) -> None:
        self.assertEqual(commands("X=$((cd d; pwd))\n"), [["cd", "d"], ["pwd"], ["X=$((cd d; pwd))"]])

    def test_powershell_has_no_arithmetic_expansion(self) -> None:
        self.assertEqual(commands("$x = $((Get-Date))\n", "powershell")[0], ["Get-Date"])

    def test_two_parentheses_around_a_curl_are_two_subshells(self) -> None:
        self.assertEqual(commands("((curl a))\n"), [["curl", "a"]])
        self.assertEqual(commands("((cd d; curl a) | jq .)\n"), [["cd", "d"], ["curl", "a"], ["jq", "."]])

    def test_two_parentheses_never_closed_are_not_arithmetic(self) -> None:
        lexed = lexer.lex("(( a << b\ncurl c\nb\n", "sh")
        self.assertEqual([[w.text for w in c.words] for c in lexed.commands], [["a"]])
        self.assertEqual(lexed.commands[0].stdin.text, "curl c\n")

    def test_a_here_document_is_the_standard_input_of_its_command(self) -> None:
        lexed = lexer.lex("curl a -d @- <<'EOF' | jq .\n{\"k\": 1}\nEOF\necho done\n", "sh")
        self.assertEqual(commands("curl a -d @- <<'EOF' | jq .\n{\"k\": 1}\nEOF\necho done\n"), [["curl", "a", "-d", "@-"], ["jq", "."], ["echo", "done"]])
        self.assertEqual((lexed.commands[0].stdin.kind, lexed.commands[0].stdin.text), ("a here-document", '{"k": 1}\n'))

    def test_a_dash_here_document_closes_on_an_indented_delimiter(self) -> None:
        lexed = lexer.lex("cat <<-END\n\tbody\n\tEND\ncurl a\n", "sh")
        self.assertEqual(lexed.commands[0].stdin.text, "\tbody\n")
        self.assertEqual(commands("cat <<-END\n\tbody\n\tEND\ncurl a\n"), [["cat"], ["curl", "a"]])

    def test_a_delimiter_followed_by_blanks_still_closes_its_here_document(self) -> None:
        """A shell would not close it. A page does not show a trailing blank,
        and the lexer reads what the writer sees: the commands after the
        delimiter are commands, not more body."""
        lexed = lexer.lex("cat <<EOF\nbody\nEOF  \ncurl a\n", "sh")
        self.assertIsNone(lexed.unread)
        self.assertEqual(lexed.commands[0].stdin.text, "body\n")
        self.assertEqual([word.text for word in lexed.commands[1].words], ["curl", "a"])

    def test_a_here_string_says_what_holds_it_when_it_is_one_expansion(self) -> None:
        kinds = [lexer.lex(f"curl -d @- <<< {word}\n", "sh").commands[-1].stdin.kind for word in ('"$BODY"', "$(cat f)", "'{}'", '"a $B"')]
        self.assertEqual(kinds, ["a variable", "the output of a command", "a here-document", "a here-document"])

    def test_a_here_string_is_standard_input(self) -> None:
        stdin = lexer.lex("curl a -d @- <<< '{\"k\": 1}'", "sh").commands[0].stdin
        self.assertEqual((stdin.kind, stdin.text), ("a here-document", '{"k": 1}'))

    def test_a_file_and_a_pipe_are_named_as_standard_input(self) -> None:
        lexed = lexer.lex("curl a < body.json\ncat b | curl c\n", "sh")
        self.assertEqual([command.stdin.kind for command in lexed.commands if command.stdin], ["a file", "a pipe"])

    def test_a_redirection_target_is_not_a_word(self) -> None:
        self.assertEqual(commands("curl a > out.json 2>&1 -d x"), [["curl", "a", "-d", "x"]])

    def test_a_prompt_that_ends_in_an_angle_bracket_keeps_its_command(self) -> None:
        self.assertEqual(commands("> curl a -d x"), [["curl", "a", "-d", "x"]])

    def test_a_back_tick_or_a_caret_before_a_newline_continues_an_unlabelled_block(self) -> None:
        self.assertEqual(commands("curl.exe a `\n  -d x\ncurl b ^\n  -d y\n"), [["curl.exe", "a", "-d", "x"], ["curl", "b", "-d", "y"]])


class UnreadTests(unittest.TestCase):
    def unread(self, text: str, language: str = "sh") -> tuple[str, int]:
        found = lexer.lex(text, language).unread
        return (found.what, found.line) if found else ("", 0)

    def test_what_closes_leaves_nothing_unread(self) -> None:
        self.assertEqual(self.unread("curl a -d '{}'\n"), ("", 0))

    def test_a_quote_never_closed_is_named_with_its_line(self) -> None:
        self.assertEqual(self.unread("echo ok\ncurl a -d '{\"k\": 1}\necho next\n"), ("quote", 2))
        self.assertEqual(self.unread('echo "open\n'), ("quote", 1))

    def test_a_substitution_never_closed_is_named(self) -> None:
        self.assertEqual(self.unread("X=$(curl a -d '{}'\n"), ("substitution", 1))
        self.assertEqual(self.unread("X=`curl a\n"), ("substitution", 1))
        self.assertEqual(self.unread("echo ${X\n"), ("substitution", 1))

    def test_a_here_document_never_closed_is_named(self) -> None:
        self.assertEqual(self.unread("cat <<EOF\nbody\n"), ("here-document", 1))

    def test_the_commands_before_the_opening_are_kept(self) -> None:
        lexed = lexer.lex("curl a\necho 'open\ncurl b\n", "sh")
        self.assertEqual([[word.text for word in command.words] for command in lexed.commands], [["curl", "a"]])

    def text(self, region: str, language: str = "sh") -> str:
        return lexer.lex(region, language).unread.text

    def test_the_text_given_starts_at_the_command_it_cuts(self) -> None:
        self.assertEqual(self.text("curl a -d '{\"k\": 1}\nmore\n"), "curl a -d '{\"k\": 1}\nmore\n")
        self.assertEqual(self.text("curl a\necho ok; cat 'open\ncurl b\n"), " cat 'open\ncurl b\n")

    def test_what_a_closed_quote_swallowed_before_the_open_one_is_in_the_text(self) -> None:
        """`it's` opens a quote the body's first quote closes: the curl
        command is inside the word in progress, and the quote left open is
        the body's last one."""
        region = "curl a\necho it's ready\ncurl b -d '{\"k\":1}'\n"
        found = lexer.lex(region, "sh").unread
        self.assertEqual((found.what, found.line), ("quote", 3))
        self.assertEqual(found.text, "echo it's ready\ncurl b -d '{\"k\":1}'\n")

    def test_the_text_starts_at_the_outer_command_when_a_substitution_is_cut(self) -> None:
        self.assertEqual(self.text("echo ok\ncurl b -d \"$(cat 'x)\"\n"), "curl b -d \"$(cat 'x)\"\n")
        self.assertEqual(self.text("echo ok\nX=$(curl b -d '{}'\n"), "X=$(curl b -d '{}'\n")

    def test_the_text_starts_at_the_command_a_here_document_feeds(self) -> None:
        self.assertEqual(self.text("echo ok\ncurl b -d @- <<EOF\nbody\n"), "curl b -d @- <<EOF\nbody\n")


class SourceTests(unittest.TestCase):
    """A word keeps the text it was read from, quotes and line breaks included."""

    def sources(self, text: str, language: str = "sh") -> list[str]:
        return [word.source for command in lexer.lex(text, language).commands for word in command.words]

    def test_a_word_keeps_its_quotes_and_escapes(self) -> None:
        self.assertEqual(self.sources("curl 'a b' \"c\\\"d\" e\\ f\n"), ["curl", "'a b'", '"c\\"d"', "e\\ f"])

    def test_a_quote_that_runs_over_a_line_break_is_one_source(self) -> None:
        self.assertEqual(self.sources("echo it's a\nb' c\n"), ["echo", "it's a\nb'", "c"])

    def test_a_redirection_target_named_curl_keeps_its_source(self) -> None:
        self.assertEqual(self.sources("PS C:\\> curl a\n", "powershell")[-2:], ["curl", "a"])


class PowerShellTests(unittest.TestCase):
    def test_a_doubled_quote_is_a_quote(self) -> None:
        self.assertEqual(commands("curl.exe -d 'it''s' \"say \"\"hi\"\"\"", "powershell"), [["curl.exe", "-d", "it's", 'say "hi"']])

    def test_a_back_tick_escapes(self) -> None:
        self.assertEqual(commands('curl.exe -d "{`"a`": 1}"', "pwsh"), [["curl.exe", "-d", '{"a": 1}']])

    def test_the_legacy_backslash_quote_is_read_in_both_quotes(self) -> None:
        text = "curl.exe -d '{\\\"a\\\": 1}' \"{\\\"b\\\": 2}\""
        self.assertEqual(commands(text, "ps1"), [["curl.exe", "-d", '{"a": 1}', '{"b": 2}']])

    def test_a_backslash_quote_beside_a_bare_quote_is_left_as_written(self) -> None:
        text = "curl.exe -d '{\"a\": \"x\\\"y\"}'"
        self.assertEqual(commands(text, "powershell"), [["curl.exe", "-d", '{"a": "x\\"y"}']])

    def test_a_backslash_is_an_ordinary_character(self) -> None:
        self.assertEqual(commands("type C:\\tmp\\a.json 'C:\\b'", "powershell"), [["type", "C:\\tmp\\a.json", "C:\\b"]])

    def test_a_back_tick_newline_continues_the_command(self) -> None:
        self.assertEqual(commands("curl.exe a `\n  -d x\n", "powershell"), [["curl.exe", "a", "-d", "x"]])

    def test_a_back_tick_newline_glued_to_a_word_ends_the_word(self) -> None:
        self.assertEqual(commands("curl.exe a`\n-d x\n", "powershell"), [["curl.exe", "a", "-d", "x"]])

    def test_variables_and_subexpressions_are_marked(self) -> None:
        words = lexer.lex("curl.exe $env:URL/p -d $body $(Get-Content b.json)", "powershell").commands[-1].words
        self.assertEqual([(word.text, word.hidden) for word in words[1:]], [("$env:URL/p", ""), ("-d", ""), ("$body", "a variable"), ("$(Get-Content b.json)", "the output of a command")])

    def test_a_here_string_is_one_word(self) -> None:
        text = "curl.exe a -d @'\n{\"k\": 'x'}\n'@\ncurl.exe b\n"
        self.assertEqual(commands(text, "powershell"), [["curl.exe", "a", "-d", "{\"k\": 'x'}"], ["curl.exe", "b"]])

    def test_comments_are_kept_apart(self) -> None:
        lexed = lexer.lex("# don't\n<# it's\n long #> curl.exe a\n", "powershell")
        self.assertEqual([[word.text for word in command.words] for command in lexed.commands], [["curl.exe", "a"]])
        self.assertEqual(lexed.comments[0].text, "don't")

    def test_two_angle_brackets_open_no_here_document(self) -> None:
        self.assertEqual(commands("a << b\ncurl.exe c\n", "powershell")[-1], ["curl.exe", "c"])
        self.assertIsNone(lexer.lex("a << b\ncurl.exe c\n", "powershell").unread)

    def test_a_quote_never_closed_is_unread(self) -> None:
        self.assertEqual(lexer.lex("curl.exe -d '{\"a\": 1}\n", "powershell").unread.what, "quote")


class CmdTests(unittest.TestCase):
    def test_only_the_double_quote_quotes(self) -> None:
        self.assertEqual(commands("curl -d '{\"a\": 1}' x", "cmd"), [["curl", "-d", "'{a:", "1}'", "x"]])

    def test_both_spellings_of_a_quote_inside_a_quote(self) -> None:
        self.assertEqual(commands('curl -d "{\\"a\\": 1}" "{""b"": 2}"', "bat"), [["curl", "-d", '{"a": 1}', '{"b": 2}']])

    def test_a_caret_escapes_and_continues(self) -> None:
        self.assertEqual(commands("curl a ^\n  -d x^&y\n", "cmd"), [["curl", "a", "-d", "x&y"]])

    def test_a_caret_newline_glued_to_a_word_ends_the_word(self) -> None:
        self.assertEqual(commands("curl a^\n-d x\n", "cmd"), [["curl", "a", "-d", "x"]])

    def test_a_percent_variable_is_marked(self) -> None:
        words = lexer.lex("curl %HOST%/p -d %BODY% 50%", "batch").commands[0].words
        self.assertEqual([(word.text, word.hidden) for word in words[1:]], [("%HOST%/p", ""), ("-d", ""), ("%BODY%", "a variable"), ("50%", "")])

    def test_rem_and_a_double_colon_open_a_comment_only_as_the_command_word(self) -> None:
        lexed = lexer.lex("REM it's a note\n:: another\ncurl a :: b rem c\n", "cmd")
        self.assertEqual([[word.text for word in command.words] for command in lexed.commands], [["curl", "a", "::", "b", "rem", "c"]])
        self.assertEqual([comment.text for comment in lexed.comments], ["it's a note", "another"])

    def test_a_quote_ends_at_the_line(self) -> None:
        """cmd.exe never carries a quote over a line: an odd one runs to its end."""
        lexed = lexer.lex('echo the 5" disk\ncurl a -d "x y"\n', "cmd")
        self.assertEqual([[word.text for word in command.words] for command in lexed.commands], [["echo", "the", "5 disk"], ["curl", "a", "-d", "x y"]])
        self.assertIsNone(lexed.unread)
        self.assertIsNone(lexer.lex('echo "open', "cmd").unread)

    def test_rem_is_a_comment_before_any_quote_is_read(self) -> None:
        lexed = lexer.lex('rem the "name field\n@REM a & curl b -d "c\ncurl a\n', "cmd")
        self.assertEqual([[word.text for word in command.words] for command in lexed.commands], [["curl", "a"]])
        self.assertEqual([comment.text for comment in lexed.comments], ['the "name field', 'a & curl b -d "c'])
        self.assertIsNone(lexed.unread)

    def test_rem_is_a_comment_after_a_separator_and_alone_on_its_line(self) -> None:
        lexed = lexer.lex("echo a & rem b\nrem\nremark c\n", "cmd")
        self.assertEqual([[word.text for word in command.words] for command in lexed.commands], [["echo", "a"], ["remark", "c"]])
        self.assertEqual([comment.text for comment in lexed.comments], ["b", ""])

    def test_separators_are_the_ampersand_and_the_pipe(self) -> None:
        self.assertEqual(commands("a 1 & b 2 && c; 3 | d", "dos"), [["a", "1"], ["b", "2"], ["c;", "3"], ["d"]])

    def test_two_angle_brackets_open_no_here_document(self) -> None:
        self.assertIsNone(lexer.lex("a << b\ncurl c\n", "cmd").unread)


class LanguageTests(unittest.TestCase):
    def test_each_shell_name_selects_its_rules(self) -> None:
        for language in ("powershell", "ps1", "pwsh"):
            self.assertEqual(commands("a 'b''c'", language), [["a", "b'c"]], language)
        for language in ("cmd", "bat", "batch", "dos"):
            self.assertEqual(commands("a 'b c'", language), [["a", "'b", "c'"]], language)
        for language in ("", "sh", "bash", "zsh", "shell", "console", "json", "python"):
            self.assertEqual(commands("a 'b c'", language), [["a", "b c"]], language)

    def test_the_shells_are_named(self) -> None:
        self.assertTrue({"", "sh", "bash", "powershell", "cmd"} <= lexer.SHELLS)
        self.assertFalse({"python", "json", "yaml", "text"} & lexer.SHELLS)


if __name__ == "__main__":
    unittest.main()
