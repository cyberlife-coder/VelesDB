"""`workflow_conditions`: a job condition is a conjunction, read token by token."""

from __future__ import annotations

import unittest
from pathlib import Path

import yaml

from scripts.tests.workflow_conditions import (
    ConditionError,
    conjuncts,
    demanded_successes,
    load_yaml,
    tokens,
    triggers,
    uses_status_function,
)

REPO_ROOT = Path(__file__).resolve().parent.parent.parent


class Tokens(unittest.TestCase):
    def test_a_literal_is_one_token_with_its_escaped_quote(self) -> None:
        self.assertEqual(tokens("a == 'it''s (x)'"), ["a ==", "'it''s (x)'"])

    def test_the_braces_are_unwrapped(self) -> None:
        self.assertEqual(tokens("${{ a &&  b }}"), ["a", "&&", "b"])

    def test_what_cannot_be_read_is_refused(self) -> None:
        for expression in (
            "a == 'unterminated",
            "a & b",
            "a | b",
            "${{ a }} && ${{ b }}",
            # Closed early, the rest is text: `${{ x }} && y }}` is a non-empty
            # string, always true.
            "${{ always() }} && needs.guard.result == 'success' }}",
            "a }} && b",
            "a == '}}' }}",
        ):
            with self.subTest(expression=expression):
                with self.assertRaises(ConditionError):
                    tokens(expression)


class Conjuncts(unittest.TestCase):
    def test_the_top_level_terms(self) -> None:
        self.assertEqual(
            conjuncts("${{ !cancelled() && needs.a.result == 'success' && (b || c) }}"),
            ["!cancelled()", "needs.a.result == 'success'", "(b || c)"],
        )

    def test_a_group_that_is_a_conjunction_is_opened(self) -> None:
        self.assertEqual(conjuncts("a && (b && (c)) && !(d && e)"), ["a", "b", "c", "!(d && e)"])

    def test_a_parenthesis_inside_a_literal_is_not_a_group(self) -> None:
        self.assertEqual(conjuncts("a && contains(b, ')')"), ["a", "contains(b, ')')"])
        self.assertEqual(conjuncts("(x == '(')"), ["x == '('"])

    def test_a_top_level_or_is_refused(self) -> None:
        for expression in (
            "a && b || c",
            "(a) || (b)",
            # Literals that would balance a character scan around the `||`.
            "(a == '(' ) || ( b == ')' )",
        ):
            with self.subTest(expression=expression):
                with self.assertRaises(ConditionError):
                    conjuncts(expression)

    def test_an_unbalanced_or_empty_term_is_refused(self) -> None:
        for expression in ("(a && b", "a) && (b", "a && && b", "", "a &&"):
            with self.subTest(expression=expression):
                with self.assertRaises(ConditionError):
                    conjuncts(expression)


class EquivalentForms(unittest.TestCase):
    """The runner's own spellings read as the canonical term."""

    def test_spacing_around_operators_and_negation(self) -> None:
        self.assertEqual(
            conjuncts("! cancelled() && needs.a.result=='success' && b!='c'"),
            ["!cancelled()", "needs.a.result == 'success'", "b != 'c'"],
        )

    def test_a_brace_inside_a_literal_is_a_character(self) -> None:
        self.assertEqual(conjuncts("${{ a == '}}' }}"), ["a == '}}'"])


class StatusFunctions(unittest.TestCase):
    def test_each_status_function_is_found(self) -> None:
        # The runner matches function names ignoring case.
        for expression in (
            "always()",
            "!cancelled()",
            "a && failure()",
            "(success() && b)",
            "Always()",
            "ALWAYS()",
            "! Cancelled()",
        ):
            with self.subTest(expression=expression):
                self.assertTrue(uses_status_function(expression))

    def test_a_name_that_calls_nothing_is_not_one(self) -> None:
        for expression in (
            "contains(github.ref, 'always()')",
            "needs.always.result == 'success'",
            "inputs.success",
            "my_always()",
        ):
            with self.subTest(expression=expression):
                self.assertFalse(uses_status_function(expression))


class DemandedSuccesses(unittest.TestCase):
    def test_only_a_whole_term_is_a_demand(self) -> None:
        terms = conjuncts(
            "always() && needs.a.result == 'success'"
            " && (needs.b.result == 'success' || needs.b.result == 'failure')"
            " && needs.c.result != 'failure'"
        )
        self.assertEqual(demanded_successes(terms), {"a"})

    def test_the_runner_compares_strings_ignoring_case(self) -> None:
        terms = conjuncts(
            "always() && needs.a.result == 'SUCCESS' && 'success' == needs.b.result"
            " && needs.c.result=='Success'"
        )
        self.assertEqual(demanded_successes(terms), {"a", "b", "c"})


class Triggers(unittest.TestCase):
    """`on:` in each of its three forms, as one mapping."""

    def test_each_form(self) -> None:
        for document, expected in (
            ({True: "release"}, {"release": None}),
            ({"on": "push"}, {"push": None}),
            ({True: ["push", "create"]}, {"push": None, "create": None}),
            ({True: {"release": {"types": ["published"]}}}, {"release": {"types": ["published"]}}),
            ({}, {}),
        ):
            with self.subTest(document=document):
                self.assertEqual(triggers(document), expected)


class StrictLoading(unittest.TestCase):
    """A duplicate key is refused: PyYAML keeps the last, the runner refuses the file,
    and a suite reading the last one pins a workflow that never runs."""

    def test_a_duplicate_key_is_refused_by_name(self) -> None:
        for text, key in (
            ("jobs:\n  a:\n    if: always()\n    if: success()\n", "'if'"),
            ("on: push\non: release\n", "True"),
            ("a: 1\nb:\n  - c: 1\n    c: 2\n", "'c'"),
        ):
            with self.subTest(text=text):
                with self.assertRaises(yaml.YAMLError) as caught:
                    load_yaml(text)
                self.assertIn(f"duplicate key {key}", str(caught.exception))

    def test_keys_differing_only_in_case_are_refused(self) -> None:
        # An action input is one input whatever its case (`INPUT_TAGS`): a
        # `TAGS:` beside `tags:` would be read by the runner, not by a suite.
        for text in ("with:\n  tags: a\n  TAGS: b\n", "with:\n  flavor: latest=false\n  FLAVOR: latest=auto\n"):
            with self.subTest(text=text):
                with self.assertRaises(yaml.YAMLError) as caught:
                    load_yaml(text)
                self.assertIn("differ only in case", str(caught.exception))

    def test_a_well_formed_document_reads_as_safe_load_reads_it(self) -> None:
        text = "on:\n  push: {tags: ['v*']}\njobs:\n  a: &x {k: 1}\n  b: *x\nv: !!str 1\n"
        self.assertEqual(load_yaml(text), yaml.safe_load(text))

    def test_every_workflow_and_local_action_of_the_repository_reads(self) -> None:
        paths = sorted((REPO_ROOT / ".github" / "workflows").glob("*.y*ml"))
        paths += sorted((REPO_ROOT / ".github" / "actions").glob("**/action.y*ml"))
        self.assertGreater(len(paths), 10)
        for path in paths:
            with self.subTest(path=path.name):
                self.assertIsInstance(load_yaml(path.read_text(encoding="utf-8")), dict)


if __name__ == "__main__":
    unittest.main()
