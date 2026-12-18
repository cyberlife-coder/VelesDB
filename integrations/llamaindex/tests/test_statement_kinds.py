"""``velesql()`` runs read statements on the store's own collection, on every binding.

Before: any statement went to ``Collection.query``. On the ``velesdb`` floor
wheel ``store.velesql("DROP COLLECTION docs")`` dropped the collection and
returned ``[]``, a ``DELETE`` deleted, a ``FROM other`` read ``docs``, and
an aggregate came back as the collection's points (the tests skipped there).
"""

from __future__ import annotations

import pytest

from conftest import text_node

TEXTS = ["alpha", "beta", "gamma"]
CATEGORIES = [{"cat": "a"}, {"cat": "a"}, {"cat": "b"}]
NOT_READS = [
    ("DELETE FROM docs WHERE cat = 'a'", "writes"),
    ("UPDATE docs SET cat = 'z' WHERE cat = 'a'", "writes"),
    ("DROP COLLECTION docs", "changes the schema"),
    ("TRUNCATE COLLECTION docs", "changes the schema"),
    ("FLUSH", "is not a SELECT or a MATCH"),
]


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add([text_node(text, cat=meta["cat"]) for text, meta in zip(TEXTS, CATEGORIES)])
    return built


def _stored(store):
    return sorted((node.text, node.metadata["cat"]) for node in store.get_nodes(TEXTS))


@pytest.mark.parametrize("statement, reason", NOT_READS)
def test_a_statement_that_is_not_a_read_is_refused_and_changes_nothing(store, statement, reason):
    with pytest.raises(ValueError, match="velesql\\(\\) runs SELECT and MATCH statements only") as refusal:
        store.velesql(statement)

    assert reason in str(refusal.value)
    assert _stored(store) == [("alpha", "a"), ("beta", "a"), ("gamma", "b")]


def test_a_statement_that_names_another_collection_is_refused(store):
    with pytest.raises(ValueError, match="collection 'docs', and the statement names 'other'"):
        store.velesql("SELECT * FROM other LIMIT 5")


def test_a_select_on_the_store_s_collection_returns_its_nodes(store):
    result = store.velesql("SELECT * FROM docs WHERE cat = 'b' LIMIT 10")

    assert result.ids == ["gamma"]


@pytest.mark.parametrize(
    "statement", ["SELECT COUNT(*) FROM docs", "SELECT cat, COUNT(*) FROM docs GROUP BY cat"]
)
def test_velesql_refuses_an_aggregate_on_every_binding_naming_aggregate(store, statement):
    """Before: on the floor wheel the points came back as the answer."""
    with pytest.raises(ValueError) as refused:
        store.velesql(statement)

    assert str(refused.value) == (
        "velesql() runs SELECT and MATCH statements that return nodes, and this one is "
        "an aggregate (COUNT, SUM, AVG, MIN, MAX or GROUP BY), whose rows are values: "
        "run it through aggregate()"
    )


def test_an_aggregate_returns_its_rows_or_says_the_wheel_cannot(store, answers_aggregates):
    """No skip: the floor wheel answers with points, and that is an error here."""
    if not answers_aggregates:
        with pytest.raises(RuntimeError, match="answered the aggregate statement with points"):
            store.aggregate("SELECT cat, COUNT(*) FROM docs GROUP BY cat")
        return

    assert store.aggregate("SELECT COUNT(*) FROM docs") == [{"count": 3}]
    groups = store.aggregate("SELECT cat, COUNT(*) FROM docs GROUP BY cat")
    assert sorted((row["cat"], row["count"]) for row in groups) == [("a", 2), ("b", 1)]


def test_aggregate_refuses_a_statement_that_returns_points(store):
    with pytest.raises(ValueError) as refused:
        store.aggregate("SELECT * FROM docs LIMIT 5")

    assert str(refused.value) == (
        "aggregate() runs SELECT statements that aggregate (COUNT, SUM, AVG, MIN, MAX "
        "or GROUP BY) only, and this one returns points: run it through velesql()"
    )


def test_contains_text_search_refuses_another_collection_s_name(store):
    """Before: ``contains_text_search("nonexistent", ...)`` searched ``docs``."""
    assert store.contains_text_search("docs", "text", "alpha").ids == ["alpha"]

    with pytest.raises(ValueError, match="collection 'docs', and collection names 'nonexistent'"):
        store.contains_text_search("nonexistent", "text", "alpha")


@pytest.mark.parametrize(
    "statement",
    ["SELECT COUNT(*) FROM docs WHERE cat = 'none'", "SELECT MAX(n) FROM docs WHERE cat = 'none'"],
)
def test_an_aggregate_over_no_point_is_its_one_row_or_an_error_never_nothing(store, statement):
    """Review r4 M2: 8.2.0 answered ``[]``, as if the aggregate had no value."""
    try:
        rows = store.aggregate(statement)
    except RuntimeError as error:
        assert "answered the aggregate statement with no row" in str(error)
        return

    assert len(rows) == 1
