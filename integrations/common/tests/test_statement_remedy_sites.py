"""Where a refusal's remedy comes from, and that it is the real fix.

* An edge arrow ``<--`` follows a node pattern: the ``(`` matching the
  ``)`` before it opens one (after ``MATCH``, ``-``, ``]``, ``>`` or a
  ``,`` of a ``MATCH`` pattern). After a call or a parenthesised value the
  ``--`` is a comment, and its remedy removes it.
* A keyword run together with the next word at a keyword's place
  (``SELECTCOUNT(*)``) is fixed by a space, not by backticks; backticks are
  named only where the word is a quotable name (a column, a property, an
  ``AS`` alias), and a word in a place without a quoted form is renamed.
  Every remedy is one change, with no alternative after it: none names a
  velesdb no release is (one with ``read_collections()``), and the
  ``_collection`` parameter's refusal names the one change that keeps the
  caller's intent, chosen by the name it holds (a store opened on another
  collection, or the parameter dropped).
* What cannot be classified says why: a ``--`` the lexer cannot read (an
  edge arrow ``<--`` is remedied as one, never removed as a comment), or a
  ``SELECT`` run together with the word after it.
* Every remedy is worded by ``_Refused``: the malformed answer of the
  binding's ``read_collections()`` and the unclassified statement too, so
  ``Database.execute_query`` is named only where it returns the method's
  rows, and there it is the one change (no reinstall after it). No other
  site words one.
* ``explain()`` and ``explain_query()`` handed a write, a schema change or
  another statement that is not a read refuse it by name, with no remedy
  that runs it: they plan reads only, and following
  ``Database.execute_query`` would run it.
"""

from __future__ import annotations

import ast
import re
from pathlib import Path
from typing import Any, List

import pytest

import velesdb
from velesdb_common import statements
from velesdb_common.statements import SELECT_AND_MATCH, SELECT_ONLY, admit_collections, admit_read_statement, classify

OWN = "docs"
COMMON = Path(statements.__file__).resolve().parent
RUNS = {
    "query": SELECT_AND_MATCH, "velesql": SELECT_AND_MATCH, "aggregate": SELECT_ONLY,
    "explain": SELECT_AND_MATCH, "explain_query": SELECT_AND_MATCH,
}


class _WithoutVerdicts:
    def __init__(self, parsed: Any) -> None:
        self._parsed = parsed

    def __getattr__(self, name: str) -> Any:
        if name in ("read_collections", "is_aggregation"):
            raise AttributeError(name)
        return getattr(self._parsed, name)


class _ListsOnly(_WithoutVerdicts):
    def read_collections(self) -> List[str]:
        return [OWN]


class _Malformed(_WithoutVerdicts):
    def read_collections(self) -> Any:
        return "docs"


def _parsed_as(monkeypatch, double) -> None:
    real = statements._parse
    monkeypatch.setattr(statements, "_parse", lambda query_str: double(real(query_str)))


@pytest.fixture
def fallback(monkeypatch):
    _parsed_as(monkeypatch, _WithoutVerdicts)


def _refusal(method: str, statement: str) -> str:
    with pytest.raises(ValueError) as refused:
        admit_read_statement(method, statement, OWN, runs=RUNS[method], classifies=method != "explain")
    return str(refused.value)


def _remedy(message: str) -> str:
    return message.rsplit(": ", 1)[1]


NOT_A_NODE = [
    "SELECT cat, COUNT(*) FROM docs WHERE MATCH (a)-[:R]->(b) GROUP BY cat HAVING COUNT(*)<-- c\n 3",
    "SELECT * FROM docs WHERE MATCH (a)-[:R]->(b) AND similarity(vector, $v)<-- c\n 0.5",
    "SELECT * FROM docs WHERE MATCH (a)-[:R]->(b) AND pin = 1 GROUP BY cat HAVING COUNT(*)<-- c\n 3",
]


@pytest.mark.parametrize("statement", NOT_A_NODE, ids=["having-count", "similarity", "having-points"])
@pytest.mark.parametrize("method", ["aggregate", "explain"])
def test_a_call_before_a_less_than_comment_is_no_node_pattern(fallback, method, statement):
    message = _refusal(method, statement)

    assert "remove the '--' comment" in message and "edge arrow '<--' as" not in message, message
    velesdb.VelesQL.parse(re.sub(r"--[^\n]*", "", statement))  # the remedy, followed, parses


@pytest.mark.parametrize(
    "statement",
    ["MATCH (a)-[:R]->(b)<--(c) RETURN a LIMIT 5", "MATCH(a)<--(b) RETURN a"],
)
def test_an_arrow_after_a_node_pattern_is_an_arrow(fallback, statement):
    message = _refusal("explain", statement)

    assert _remedy(message).startswith("write the edge arrow '<--' as '<-[]-'"), message
    velesdb.VelesQL.parse(statement.replace("<--", "<-[]-", 1))


GLUED_HEADS = [
    ("query", "SELECTCOUNT(*) FROM docs", "put a space after SELECT (`SELECT COUNT`) and run it through aggregate()"),
    ("aggregate", "SELECTCOUNT(*) FROM docs", "put a space after SELECT (`SELECT COUNT`)"),
    ("explain", "SELECTCOUNT(*) FROM docs", "put a space after SELECT (`SELECT COUNT`)"),
    ("query", "LET x = 1 SELECTCOUNT(*) FROM docs", "put a space after SELECT (`SELECT COUNT`) and run it through aggregate()"),
    ("query", "SELECT * FROM docs WHERE pin < (SELECTMAX(pin) FROM docs)", "put a space after SELECT (`SELECT MAX`)"),
]


@pytest.mark.parametrize("method, statement, change", GLUED_HEADS, ids=[str(index) for index in range(len(GLUED_HEADS))])
def test_a_keyword_run_together_with_the_next_word_is_fixed_by_a_space(fallback, method, statement, change):
    message = _refusal(method, statement)

    assert message.endswith(f": {change}"), message
    assert "backticks" not in message, message
    velesdb.VelesQL.parse(re.sub(r"SELECT(?=COUNT|MAX)", "SELECT ", statement))


def test_a_column_holding_a_keyword_is_quoted(fallback):
    message = _refusal("query", "SELECT COUNT(*) FROM docs WHERE selected = 1")

    assert _remedy(message).startswith("quote it with backticks (`selected`) and run it through aggregate()"), message


@pytest.mark.parametrize(
    "statement, what",
    [
        ("MATCH (a:SELECTED) RETURN a LIMIT 5", "label or relationship type 'SELECTED'"),
        ("MATCH (reunion)-[:R]->(b) RETURN reunion LIMIT 5", "node alias 'reunion'"),
    ],
)
@pytest.mark.parametrize("method", ["query", "explain"])
def test_a_name_without_a_quoted_form_is_renamed_never_sent_to_an_unreleased_velesdb(fallback, method, statement, what):
    message = _refusal(method, statement)

    assert _remedy(message).startswith(f"rename the {what} so that it holds no VelesQL keyword"), message
    assert "backticks" not in message, message
    assert "execute_query" not in message, message


@pytest.mark.parametrize("statement", ["SELECTCOUNT(*) FROM docs", "LET x = 1 SELECTCOUNT(*) FROM docs"])
def test_classify_names_a_select_run_together_as_the_reason(statement):
    with pytest.raises(ValueError) as refused:
        classify(statement)

    message = str(refused.value)
    assert "its SELECT is run together with the word after it ('SELECTCOUNT')" in message, message
    assert "'--'" not in message, message
    assert message.endswith(": put a space after SELECT (`SELECT COUNT`)"), message
    assert "use a velesdb" not in message, message


def test_classify_names_a_comment_as_the_reason_only_when_there_is_one():
    with pytest.raises(ValueError) as refused:
        classify("SELECT Count FROM docs -- a column or a call")

    message = str(refused.value)
    assert "'--'" in message and message.endswith(": write it without the '--' comment"), message


def test_an_unclassified_aggregate_handed_to_query_names_aggregate(monkeypatch):
    _parsed_as(monkeypatch, _ListsOnly)

    message = _refusal("query", "SELECTCOUNT(*) FROM docs")

    assert message.endswith(": put a space after SELECT (`SELECT COUNT`) and run it through aggregate()"), message


@pytest.mark.parametrize("method, target", [("query", " and run it through aggregate()"), ("aggregate", ""), ("explain", "")])
def test_an_edge_arrow_that_keeps_a_select_unclassified_is_remedied_as_an_arrow(monkeypatch, method, target):
    _parsed_as(monkeypatch, _ListsOnly)
    statement = "SELECT COUNT(*) FROM docs WHERE MATCH (a)<--(b)"

    if method == "explain":  # it plans what it cannot classify
        admit_read_statement(method, statement, OWN, runs=RUNS[method], classifies=False)
        return
    message = _refusal(method, statement)

    assert "its edge arrow '<--' keeps the lexer from reading it" in message and "comment" not in message, message
    assert message.endswith(f": write the edge arrow '<--' as '<-[]-'{target}"), message
    assert classify(statement.replace("<--", "<-[]-")).kind == "aggregate"


@pytest.mark.parametrize(
    "method, statement, engine",
    [
        ("query", "SELECT * FROM docs LIMIT 5", True),
        ("aggregate", "SELECT COUNT(*) FROM docs", False),
        ("query", "SELECT COUNT(*) FROM docs", False),
        ("query", "MATCH (a)-[:R]->(b) RETURN a LIMIT 5", False),
    ],
)
def test_a_malformed_engine_list_is_remedied_by_the_one_owner(monkeypatch, method, statement, engine):
    _parsed_as(monkeypatch, _Malformed)

    message = _refusal(method, statement)

    assert "read_collections() answered 'docs', not a list of collection names" in message, message
    one = "run the statement through Database.execute_query" if engine else "reinstall a velesdb whose read_collections() answers a list of names"
    assert message.endswith(f": {one}"), message
    assert ", or " not in _remedy(message), message


def test_a_malformed_engine_list_names_no_method_where_none_is_known(monkeypatch):
    _parsed_as(monkeypatch, _Malformed)

    with pytest.raises(ValueError) as refused:
        admit_collections("match_query", "SELECT * FROM docs LIMIT 5", OWN)

    assert "execute_query" not in str(refused.value), refused.value


def _docstrings(tree: ast.AST) -> set:
    """The ids of the docstring nodes of TREE."""
    owners = (node for node in ast.walk(tree) if isinstance(node, (ast.Module, ast.FunctionDef, ast.ClassDef)))
    firsts = (owner.body[0] for owner in owners if owner.body and isinstance(owner.body[0], ast.Expr))
    return {id(first.value) for first in firsts if isinstance(first.value, ast.Constant)}


def _owner_name(owner: ast.AST) -> str:
    return getattr(owner.targets[0], "id", "?") if isinstance(owner, ast.Assign) else owner.name


def _strings(path: Path):
    """Every string constant of PATH outside a docstring, with the name it is assigned to or the function it is in."""
    tree = ast.parse(path.read_text(encoding="utf-8"))
    docstrings = _docstrings(tree)
    for owner in (node for node in ast.walk(tree) if isinstance(node, (ast.Assign, ast.FunctionDef))):
        for node in ast.walk(owner):
            if isinstance(node, ast.Constant) and isinstance(node.value, str) and id(node) not in docstrings:
                yield _owner_name(owner), node.value


def test_database_execute_query_is_worded_in_one_place():
    sites = {
        (path.name, name)
        for path in sorted(COMMON.glob("*.py"))
        if path.name != "testing_remedies.py"  # it follows remedies, and words none
        for name, text in _strings(path)
        if "execute_query" in text
    }

    assert sites == {("statements.py", "_THROUGH_ENGINE"), ("statements.py", "_RUN_ELSEWHERE")}, sites


#: The fixed opening of every change the table words (none shorter: "{method}() adds ...").
OPENINGS = sorted({template.split("{")[0] for template in statements.CHANGES.values()} - {""})


def _wording(path: Path) -> set:
    """Where PATH words a change of the table: (module, owner, opening)."""
    return {
        (path.name, name, opening) for name, text in _strings(path) for opening in OPENINGS if opening.strip() in text
    }


def test_no_module_but_the_owner_words_a_change_of_the_table():
    sources = sorted(path for path in COMMON.parents[2].glob("*/src/**/*.py") if path.name != "statements.py")
    followers = {"testing_remedies.py"}  # it reads remedies back, and words none

    sites = set().union(*(_wording(path) for path in sources if path.name not in followers))

    assert sources and sites == set(), sites


NOT_READS = [
    ("DELETE FROM docs WHERE id = 1", "a write"),
    ("INSERT INTO docs (id, cat) VALUES (9, 'x')", "a write"),
    ("CREATE COLLECTION fresh (dimension = 2, metric = 'cosine')", "a schema change"),
    ("SHOW COLLECTIONS", "a statement that is no read"),
]
NOT_READ_IDS = ["delete", "insert", "create", "show"]


@pytest.mark.parametrize("statement, what", NOT_READS, ids=NOT_READ_IDS)
@pytest.mark.parametrize("method", ["explain", "explain_query"])
def test_a_plan_method_refuses_what_is_not_a_read_without_a_remedy_that_runs_it(fallback, method, statement, what):
    with pytest.raises(ValueError) as refused:
        admit_read_statement(method, statement, OWN, runs=RUNS[method], classifies=False)

    message = str(refused.value)
    assert message.endswith(f": {method}() plans reads only: {what} is refused, not run"), message
    assert "execute_query" not in message and "EXPLAIN takes" not in message, message


@pytest.mark.parametrize("statement, what", NOT_READS, ids=NOT_READ_IDS)
def test_a_read_method_names_where_a_write_runs(fallback, statement, what):
    message = _refusal("query", statement)

    assert message.endswith(": run it through Database.execute_query"), message
    assert "plans" not in message, message


SHAPES = [
    "SELECT * FROM docs LIMIT 5 -- note",
    "SELECT COUNT(*) FROM docs -- note",
    "SELECT * FROM docs WHERE MATCH (a)<--(b) LIMIT 5",
    "SELECT * FROM docs UNION SELECT * FROM docs",
    "SELECT COUNT(*) FROM docs JOIN other ON docs.id = other.id",
    "SELECT * FROM docs WHERE pin < (SELECT MAX(pin) FROM docs)",
    "SELECT * FROM docs WHERE joined = 1",
    "SELECTCOUNT(*) FROM docs",
    "MATCH (a:SELECTED)-[:R]->(b) RETURN a LIMIT 5",
    "MATCH (a)-[:R]->(b) RETURN a LIMIT 5 -- note",
]


@pytest.mark.parametrize("statement", SHAPES, ids=[str(index) for index in range(len(SHAPES))])
@pytest.mark.parametrize("method", ["query", "aggregate", "explain"])
def test_no_remedy_names_a_velesdb_no_release_is(fallback, method, statement):
    message = _refusal(method, statement)

    assert "read_collections" not in message and "use a velesdb" not in message, message
    assert ", or " not in message.rsplit(": ", 1)[1], message


@pytest.mark.parametrize(
    "params, remedy",
    [({"_collection": "other"}, "collection parameter naming another"), ({"_collection": "docs"}, "collection parameter")],
    ids=["another", "its own"],
)
def test_the_collection_parameter_is_remedied_by_one_change_chosen_by_the_name(params, remedy):
    """A store's statement reads the store's own collection, and
    ``_collection`` never changes it: naming another collection, a store
    opened there runs the statement; naming the store's own, it is dropped."""
    with pytest.raises(ValueError) as refused:
        statements.refuse_collection_param("query", params, OWN, runs=RUNS["query"])

    message = str(refused.value)
    assert _remedy(message) == statements.CHANGES[remedy].format(collection=params["_collection"]), message
    assert ", or " not in _remedy(message), message


@pytest.mark.parametrize(
    "remedy", ["remove the '--' comment", "run the statement through Database.execute_query"], ids=["comment", "engine"]
)
def test_the_follower_reads_a_remedy_as_one_change_and_nothing_after_it(remedy):
    from velesdb_common.testing_remedies import read_remedy

    assert read_remedy(f"query() refused it: {remedy}").key in ("comment", "engine")
    with pytest.raises(AssertionError, match="not one change"):
        read_remedy(f"query() refused it: {remedy}, or use a velesdb whose ParsedStatement has read_collections()")
