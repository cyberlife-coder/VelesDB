"""A Haystack filter selects what Haystack's own reference filter selects.

``haystack.utils.filters.document_matches_filter`` is the reference every
document store is measured against. The store used to hand the comparison to
the engine as it stood, so the answer followed the engine's reading of an
absent field instead of Haystack's — and changed with the installed
``velesdb``. Generated filters are run through the store and through the
reference; the suite runs on the floor wheel and on the tree binding.
"""

from __future__ import annotations

import itertools
import random

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

from haystack.dataclasses import Document  # noqa: E402
from haystack.errors import FilterError  # noqa: E402
from haystack.utils.filters import document_matches_filter  # noqa: E402

from .conftest import embed  # noqa: E402

DOCS = [
    Document(id="a", content="alpha", embedding=embed("a"),
             meta={"n": 2, "s": "x", "flag": True, "tags": ["p", "q"], "nested": {"k": 3}}),
    Document(id="b", content="beta", embedding=embed("b"),
             meta={"n": 3, "s": "y", "flag": False, "tags": ["q"]}),
    Document(id="c", content="gamma", embedding=embed("c"),
             meta={"n": 2.5, "s": "x", "nested": {"k": 5}}),
    Document(id="d", content="delta", embedding=embed("d"),
             meta={"n": None, "s": None, "flag": None, "tags": None}),
    Document(id="e", content="epsilon", embedding=embed("e"), meta={}),
    Document(id="f", content=None, embedding=embed("f"), meta={"n": -1, "s": ""}),
]

NUMBERS = [2, 3, 2.5, 2.0, 4, -1, None]
ORDERINGS = (">", ">=", "<", "<=")
EQUALITIES = ("==", "!=")

# field -> the values it is compared with for equality and membership.
EQUALITY_VALUES = {
    "meta.n": NUMBERS + ["x"],
    "meta.s": ["x", "y", "zz", "", None, 2],
    "meta.flag": [True, False, None, "x"],
    "meta.tags": [["q"], ["p", "q"], None, "q"],
    "meta.nested.k": [3, 5, 4, None],
    "meta.missing": [2, "x", None, True],
    "id": ["a", "b", "zz", None],
    "content": ["alpha", "beta", "", None],
}
ORDERED_FIELDS = ("meta.n", "meta.nested.k", "meta.missing")


def _leaves():
    for field, values in EQUALITY_VALUES.items():
        for operator, value in itertools.product(EQUALITIES, values):
            yield {"field": field, "operator": operator, "value": value}
        for size in (0, 1, 2, 3):
            for chosen in itertools.combinations(values, size):
                for operator in ("in", "not in"):
                    yield {"field": field, "operator": operator, "value": list(chosen)}
    for field, operator, value in itertools.product(ORDERED_FIELDS, ORDERINGS, NUMBERS):
        yield {"field": field, "operator": operator, "value": value}


LEAVES = list(_leaves())


def _tree(rng: random.Random, depth: int) -> dict:
    if depth == 0 or rng.random() < 0.3:
        return rng.choice(LEAVES)
    operator = rng.choice(["AND", "OR", "NOT"])
    children = [_tree(rng, depth - 1) for _ in range(rng.randint(1, 3))]
    return {"operator": operator, "conditions": children}


def _trees(count: int, seed: int = 20260):
    rng = random.Random(seed)
    return [_tree(rng, 3) for _ in range(count)]


def _reference(filters: dict):
    return sorted(doc.id for doc in DOCS if document_matches_filter(filters, doc))


@pytest.fixture(scope="module")
def store(tmp_path_factory):
    from haystack_velesdb import VelesDBDocumentStore

    built = VelesDBDocumentStore(
        path=str(tmp_path_factory.mktemp("filters") / "db"),
        collection_name="docs",
        embedding_dim=len(DOCS[0].embedding),
    )
    built.write_documents(DOCS)
    built.flush()
    return built


def _differences(filters_list, select):
    return [
        (filters, expected, got)
        for filters in filters_list
        for expected, got in [(_reference(filters), select(filters))]
        if expected != got
    ]


def test_every_comparison_selects_what_the_reference_selects(store):
    assert len(LEAVES) > 500

    different = _differences(
        LEAVES, lambda f: sorted(d.id for d in store.filter_documents(f))
    )

    assert different[:5] == []


def test_nested_filters_select_what_the_reference_selects(store):
    different = _differences(
        _trees(1500), lambda f: sorted(d.id for d in store.filter_documents(f))
    )

    assert different[:5] == []


def test_a_retrieval_applies_the_same_filter(store):
    def retrieved(filters):
        found = store.embedding_retrieval(embed("a"), filters=filters, top_k=len(DOCS))
        return sorted(doc.id for doc in found)

    different = _differences(_trees(150, seed=7), retrieved)

    assert different[:5] == []


# ---------------------------------------------------------------------------
# The cases the old translation got wrong, one by one
# ---------------------------------------------------------------------------


def _ids(store, filters):
    return sorted(doc.id for doc in store.filter_documents(filters))


def test_a_document_without_the_field_differs_from_any_value(store):
    assert _ids(store, {"field": "meta.n", "operator": "!=", "value": 2}) == [
        "b", "c", "d", "e", "f",
    ]


def test_not_selects_the_documents_the_condition_does_not(store):
    eq = {"field": "meta.n", "operator": "==", "value": 2}

    assert _ids(store, {"operator": "NOT", "conditions": [eq]}) == [
        "b", "c", "d", "e", "f",
    ]


def test_not_over_several_conditions_is_not_all_of_them(store):
    both = [
        {"field": "meta.s", "operator": "==", "value": "x"},
        {"field": "meta.n", "operator": "==", "value": 2},
    ]

    assert _ids(store, {"operator": "NOT", "conditions": both}) == [
        "b", "c", "d", "e", "f",
    ]


def test_none_in_a_list_is_the_absent_field(store):
    assert _ids(store, {"field": "meta.n", "operator": "in", "value": [None, 3]}) == [
        "b", "d", "e",
    ]
    assert _ids(store, {"field": "meta.n", "operator": "not in", "value": [None, 3]}) == [
        "a", "c", "f",
    ]


def test_equal_to_none_is_the_absent_field(store):
    assert _ids(store, {"field": "meta.n", "operator": "==", "value": None}) == ["d", "e"]
    assert _ids(store, {"field": "meta.n", "operator": "!=", "value": None}) == [
        "a", "b", "c", "f",
    ]


@pytest.mark.parametrize("operator", ORDERINGS)
def test_an_ordering_against_none_matches_nothing_and_its_negation_everything(
    store, operator
):
    leaf = {"field": "meta.n", "operator": operator, "value": None}

    assert _ids(store, leaf) == []
    assert _ids(store, {"operator": "NOT", "conditions": [leaf]}) == [
        "a", "b", "c", "d", "e", "f",
    ]


def test_id_and_content_are_the_documents_own(store):
    assert _ids(store, {"field": "id", "operator": "in", "value": ["a", "f"]}) == ["a", "f"]
    assert _ids(store, {"field": "content", "operator": "==", "value": "beta"}) == ["b"]
    assert _ids(store, {"field": "content", "operator": "==", "value": None}) == ["f"]


def test_a_legacy_field_without_the_meta_prefix_reads_the_meta(store):
    assert _ids(store, {"field": "s", "operator": "==", "value": "y"}) == ["b"]


@pytest.mark.parametrize("filters", [None, {}])
def test_no_filter_selects_every_document(store, filters):
    assert _ids(store, filters) == ["a", "b", "c", "d", "e", "f"]


# ---------------------------------------------------------------------------
# What the store refuses
# ---------------------------------------------------------------------------


def test_a_comparison_without_a_value_is_refused_as_the_reference_refuses_it(store):
    leaf = {"field": "meta.n", "operator": "=="}

    with pytest.raises(FilterError):
        document_matches_filter(leaf, DOCS[0])
    with pytest.raises(ValueError, match="'value'"):
        store.filter_documents(leaf)


@pytest.mark.parametrize("operator", ORDERINGS)
def test_an_ordering_against_a_list_is_refused_as_the_reference_refuses_it(
    store, operator
):
    leaf = {"field": "meta.n", "operator": operator, "value": [1]}

    with pytest.raises(FilterError):
        document_matches_filter(leaf, DOCS[0])
    with pytest.raises(ValueError, match="list"):
        store.filter_documents(leaf)


@pytest.mark.parametrize("operator", ORDERINGS)
@pytest.mark.parametrize("value", [True, False])
def test_an_ordering_against_a_boolean_is_refused(store, operator, value):
    """The engines the package admits do not order booleans the same way."""
    leaf = {"field": "meta.flag", "operator": operator, "value": value}

    with pytest.raises(ValueError, match="boolean"):
        store.filter_documents(leaf)
    with pytest.raises(ValueError, match="boolean"):
        store.embedding_retrieval(embed("a"), filters={"operator": "NOT", "conditions": [leaf]})


@pytest.mark.parametrize("field", ["embedding", "score", "blob", "sparse_embedding", "meta"])
def test_a_document_field_the_store_does_not_keep_as_a_payload_field_is_refused(
    store, field
):
    with pytest.raises(ValueError, match="cannot be filtered"):
        store.filter_documents({"field": field, "operator": "==", "value": None})


# ---------------------------------------------------------------------------
# The differences that remain, pinned so that they cannot move unnoticed
# ---------------------------------------------------------------------------


def test_a_boolean_is_not_a_number_in_the_store(store):
    """Python has ``True == 1``; the engine keeps booleans and numbers apart."""
    one = Document(id="one", content="one", embedding=embed("one"), meta={"n": 1})
    leaf = {"field": "meta.n", "operator": "==", "value": True}

    assert document_matches_filter(leaf, one)
    assert _ids(store, leaf) == []
    assert _ids(store, {"field": "meta.flag", "operator": "==", "value": 1}) == []
    assert _ids(store, {"field": "meta.flag", "operator": "<", "value": 2}) == []


def test_strings_are_ordered_as_text_not_as_dates(store, make_store):
    dated = make_store("dated")
    dated.write_documents([
        Document(id="jan", content="jan", embedding=embed("jan"),
                 meta={"day": "2024-01-01T00:00:00"}),
        Document(id="feb", content="feb", embedding=embed("feb"),
                 meta={"day": "2024-02-01"}),
    ])
    dated.flush()

    def ids(filters):
        return sorted(doc.id for doc in dated.filter_documents(filters))

    # Same spelling on both sides: text order is date order.
    assert ids({"field": "meta.day", "operator": ">", "value": "2024-01-15"}) == ["feb"]
    # Two spellings of one instant are two strings.
    same_day = {"field": "meta.day", "operator": "==", "value": "2024-01-01"}
    assert document_matches_filter(same_day, Document(meta={"day": "2024-01-01T00:00:00"}))
    assert ids(same_day) == []
    # The reference refuses to order strings that are not dates; the store orders them.
    by_text = {"field": "meta.s", "operator": ">", "value": "x"}
    with pytest.raises(FilterError):
        document_matches_filter(by_text, DOCS[0])
    assert _ids(store, by_text) == ["b"]
