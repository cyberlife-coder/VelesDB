"""The VelesQL methods read the store's collection and no other (review r2 M3)."""

from __future__ import annotations

import pytest

from velesdb_test_bindings import WithoutVerdicts, parsed_as


def _fallback_refusal(call) -> str:
    """The refusal of ``call`` on a binding that names no collection a
    statement reads, where the packages' fallback words it; the installed
    binding refuses the statement too, whether or not it names them."""
    with pytest.raises(ValueError, match="this store's collection 'docs'"):
        call()
    with parsed_as(WithoutVerdicts), pytest.raises(ValueError, match="this store's collection 'docs'") as refusal:
        call()
    return str(refusal.value)


@pytest.fixture
def store(make_store):
    built = make_store()
    built.add_texts(["alpha", "beta"], metadatas=[{"cat": "a"}, {"cat": "b"}], ids=["1", "2"])
    other = built.client.create_collection("other", dimension=8, metric="cosine")
    other.upsert([{"id": 99, "vector": [1.0] + [0.0] * 7, "payload": {"text": "OTHER", "cat": "a", "pin": 4242}}])
    return built


@pytest.mark.parametrize(
    "call",
    [
        lambda s: s.query("SELECT * FROM docs JOIN other ON docs.id = other.id"),
        lambda s: s.query("SELECT * FROM docs UNION SELECT * FROM other"),
        lambda s: s.aggregate("SELECT COUNT(*) FROM docs UNION SELECT COUNT(*) FROM other"),
        lambda s: s.query("MATCH (a) RETURN a LIMIT 2", {"_collection": "other"}),
        lambda s: s.match_query("MATCH (a) RETURN a LIMIT 2", params={"_collection": "other"}),
        lambda s: s.explain("SELECT * FROM other"),
        lambda s: s.explain("SELECT * FROM docs JOIN other ON docs.id = other.id"),
    ],
    ids=["join", "union", "aggregate-union", "query-param", "match-param", "explain-from", "explain-join"],
)
def test_another_collection_is_refused_by_every_method(store, call):
    with pytest.raises(ValueError, match="this store's collection 'docs'"):
        call(store)


def test_the_own_collection_still_reads(store):
    assert sorted(d.id for d in store.query("SELECT * FROM docs LIMIT 5")) == ["1", "2"]
    assert store.explain("SELECT * FROM docs")


# Review r3 H1: what the reviewer ran, each reading the other collection.
SUBQUERY = "SELECT * FROM docs WHERE cat < (SELECT COUNT(*) FROM other WHERE pin > 4241) LIMIT 5"


@pytest.mark.parametrize(
    "call, construct",
    [
        (lambda s: s.query(SUBQUERY), "a subquery"),
        (lambda s: s.aggregate("SELECT COUNT(*) FROM docs WHERE cat < (SELECT MAX(pin) FROM other)"), "a subquery"),
        (lambda s: s.aggregate(
            "SELECT cat, COUNT(*) FROM docs GROUP BY cat HAVING COUNT(*) > (SELECT MAX(pin) FROM other)"
        ), "a subquery"),
        (lambda s: s.query("MATCH (a) WHERE a.pin = (SELECT MAX(pin) FROM other) RETURN a LIMIT 5"), "a subquery"),
        (lambda s: s.explain(SUBQUERY), "a subquery"),
        (lambda s: s.query("SELECT * FROM docs WHERE cat = 'z' -- it's\nUNION SELECT * FROM other WHERE cat = 'a'"),
         "the statement holds '--'"),
        (lambda s: s.query("SELECT * FROM docs WHERE `it's` = 1 UNION SELECT * FROM other WHERE `x'` = 1"), "a UNION"),
        (lambda s: s.query("MATCH (a@other) RETURN a LIMIT 5"), "a MATCH node annotation names 'other'"),
        (lambda s: s.match_query("MATCH (a@other) RETURN a LIMIT 5"), "a MATCH node annotation names 'other'"),
        (lambda s: s.match_query(
            "MATCH (a) WHERE a.pin = (SELECT MAX(pin) FROM other) RETURN a LIMIT 5"
        ), "a subquery"),
    ],
    ids=[
        "count-binary-search", "aggregate-subquery", "having-subquery", "match-subquery", "explain-subquery",
        "union-after-comment-quote", "union-after-backtick-quote", "annotation", "match-query-annotation",
        "match-query-subquery",
    ],
)
def test_a_statement_that_reads_another_collection_is_refused_by_name(store, call, construct):
    refusal = _fallback_refusal(lambda: call(store))

    assert f"this store's collection 'docs', and {construct}" in refusal


@pytest.mark.parametrize(
    "statement",
    [
        "SELECT * FROM docs WHERE `union` = 1 OR cat = 'a' LIMIT 5",
        "SELECT * FROM docs WHERE cat = 'a' OR cat = 'union' LIMIT 5",
    ],
    ids=["backtick-name", "literal"],
)
def test_a_word_in_a_name_or_a_literal_still_reads(store, statement):
    got = store.query(statement)

    assert [d.id for d in got] and "OTHER" not in str(got)


def test_select_edges_is_not_supported_here(store):
    with pytest.raises(ValueError, match="SELECT EDGES.*not supported"):
        store.query("SELECT EDGES FROM docs LIMIT 5")


# Review r4 H1/M1: a keyword glued into a word, and a subquery after `<--`,
# each read the other collection's values (probes p4, p6).
GLUED = "SELECT * FROM docs WHERE cat <= (SELECTCOUNT(*) FROM other WHERE pin > 4241) LIMIT 10"


@pytest.mark.parametrize(
    "call, refused",
    [
        (lambda s: s.query(GLUED), "the word 'SELECTCOUNT' holds SELECT"),
        (lambda s: s.explain(GLUED), "the word 'SELECTCOUNT' holds SELECT"),
        (lambda s: s.aggregate(
            "SELECT COUNT(*) FROM docs WHERE cat <= (SELECTCOUNT(*) FROM other WHERE pin > 4241)"
        ), "the word 'SELECTCOUNT' holds SELECT"),
        (lambda s: s.query("SELECT * FROM docs WHERE cat = 'z' UNIONSELECT * FROM other"), "the word 'UNIONSELECT'"),
        (lambda s: s.match_query(
            "MATCH (a) WHERE a.pin <= (SELECTCOUNT(*) FROM other WHERE pin > 4241) RETURN a LIMIT 10"
        ), "the word 'SELECTCOUNT' holds SELECT"),
        (lambda s: s.match_query(
            "MATCH (b)<--(a) WHERE b.pin <= (SELECT COUNT(*) FROM other WHERE pin > 0) RETURN a, b"
        ), "the statement holds '--'"),
        (lambda s: s.match_query("MATCH (b)<--(a@other) RETURN a, b"), "the statement holds '--'"),
    ],
    ids=["query", "explain", "aggregate", "union", "match-glued", "match-arrow-subquery", "match-arrow-annotation"],
)
def test_a_glued_keyword_or_an_arrow_does_not_hide_another_collection(store, call, refused):
    assert refused in _fallback_refusal(lambda: call(store))


# Review r5 H1 (probe p3): a `-->` comment holding a quote hid the next line
# from the check, and the engine ran it: a JOIN or a subquery on 'other'.
HIDDEN_BY_A_COMMENT = [
    "SELECT * FROM docs AS d --> '\nJOIN other AS o ON d.id = o.id -- '",
    "SELECT * FROM docs WHERE cat = --> '\n(SELECT COUNT(*) FROM other) -- '",
    "SELECT * FROM docs WHERE cat < --> '\n(SELECT COUNT(*) FROM other) -- '",
    "SELECT * FROM docs WHERE cat = 'z' --> '\nUNION SELECT * FROM other -- '",
]


@pytest.mark.parametrize("statement", HIDDEN_BY_A_COMMENT, ids=["join", "subquery-eq", "subquery-lt", "union"])
def test_a_line_after_a_comment_does_not_reach_another_collection(store, statement):
    # explain() plans what Database.execute_query would run: it names the change instead.
    for call, remedy in (
        (lambda: store.query(statement), "Database.execute_query"),
        (lambda: store.explain(statement), "remove the '--' comment"),
    ):
        message = _fallback_refusal(call)
        assert "this store's collection 'docs', and the statement holds '--'" in message
        assert remedy in message, message


# Review r6 L2: explain() and match_query() checked collections only, so
# explain() planned a DELETE, a DROP COLLECTION or a SHOW that query()
# refuses. Every read method takes the same admission now, and an EXPLAIN is
# refused by name.
EXPLAIN_REFUSES = [
    ("DELETE FROM docs WHERE cat = 'a'", "this one writes"),
    ("DROP COLLECTION docs", "this one changes the schema"),
    ("SHOW COLLECTIONS", "this one is not a {not_a}"),
    ("SELECT EDGES FROM docs", "SELECT EDGES is not supported here"),
    ("EXPLAIN SELECT * FROM docs", "is an EXPLAIN"),
    ("EXPLAIN SELECT * FROM other", "is an EXPLAIN"),
]


@pytest.mark.parametrize(
    "statement, says", EXPLAIN_REFUSES, ids=["delete", "drop", "show", "edges", "explain", "explain-other"]
)
@pytest.mark.parametrize("method", ["explain", "match_query"])
def test_explain_and_match_query_refuse_what_every_read_method_refuses(store, method, statement, says):
    spelled, not_a = KINDS[method]
    with pytest.raises(ValueError, match=says.format(not_a=not_a)) as refused:
        getattr(store, method)(statement)

    assert str(refused.value).startswith(f"{method}() runs {spelled} statements")


# Review r7 L2: each method names the kinds it runs. match_query() took a
# SELECT and the engine refused it in its own words ("Query is not a MATCH
# query"); every refusal said "SELECT and MATCH", match_query()'s too.
KINDS = {"explain": ("SELECT and MATCH", "SELECT or a MATCH"), "match_query": ("MATCH", "MATCH")}


def test_match_query_refuses_a_select_by_name_before_the_engine(store):
    with pytest.raises(ValueError) as refused:
        store.match_query("SELECT * FROM docs LIMIT 5")

    assert str(refused.value) == (
        "match_query() runs MATCH statements only, and this one is a SELECT: "
        "run it through query()"
    )
    assert store.query("SELECT * FROM docs LIMIT 5") is not None


def test_aggregate_refuses_a_match_by_name_before_the_engine(store):
    with pytest.raises(ValueError) as refused:
        store.aggregate("MATCH (a) RETURN a LIMIT 5")

    assert str(refused.value) == (
        "aggregate() runs SELECT statements only, and this one is a MATCH: run it through match_query()"
    )
