"""A ``MetadataFilters`` selects what LlamaIndex's own reference filter selects.

``llama_index.core.vector_stores.utils.build_metadata_filter_fn`` is what
LlamaIndex's in-memory store filters with. The store used to hand each
comparison to the engine as it stood: ``FilterCondition.NOT`` was refused,
``!=`` followed the installed engine's reading of an absent key, ``CONTAINS``
was a substring test and a nested ``MetadataFilters`` was refused with a
message about its key. ``NIN``, ``ANY``, ``ALL``, ``TEXT_MATCH_INSENSITIVE`` and
``IS_EMPTY`` were refused, and ``CONTAINS`` on a string selected nothing where
the reference tests a substring. Generated filters are run through the store and through
the reference; the suite runs on the floor wheel and on the tree binding.
"""

from __future__ import annotations

import itertools
import random
from types import SimpleNamespace

import pytest
from llama_index.core.vector_stores.types import (
    FilterCondition,
    FilterOperator,
    MetadataFilter,
    MetadataFilters,
    VectorStoreQuery,
)
from llama_index.core.vector_stores.utils import build_metadata_filter_fn

from conftest import embed, text_node
from llamaindex_velesdb.filter_ops import metadata_filters_to_core_filter

METADATA = {
    "a": {"n": 2, "s": "xa", "flag": True, "tags": ["p", "q"], "t": "Hello World"},
    "b": {"n": 3, "s": "yb", "flag": False, "tags": ["q"], "t": "50% OFF_x"},
    "c": {"n": 2.5, "s": "xa", "tags": [], "t": ""},
    "d": {"n": None, "s": None, "tags": None, "t": None},
    "e": {},
    "f": {"n": -1, "s": "", "tags": ["2"], "t": "a\\b hello"},
}
ALL = sorted(METADATA)

NUMBERS = [2, 3, 2.5, 2.0, 4, -1]
STRINGS = ["xa", "yb", "zz", "", "a"]
ORDERINGS = (FilterOperator.GT, FilterOperator.GTE, FilterOperator.LT, FilterOperator.LTE)


EQUALITY_VALUES = {
    "n": NUMBERS + ["xa"],
    "s": STRINGS + [2],
    "tags": [["q"], ["p", "q"], "q"],
    "missing": [2, "xa"],
}
ORDERED = {"n": NUMBERS, "missing": NUMBERS, "s": STRINGS}
LISTS = (("n", NUMBERS), ("s", STRINGS), ("missing", STRINGS))
# Keys whose every value is a string or a list (or none): the reference's
# ``value in metadata`` raises TypeError on a number, the store selects nothing.
HOLDERS = ("tags", "s", "t", "missing")
HELD = ["q", "p", "2", "a", "x", "", "o"]
INSENSITIVE = ["HELLO", "world", "xA", "", "%", "_x", "% off", "a\\B", "zz"]


def _leaf(key, operator, value):
    return MetadataFilter(key=key, operator=operator, value=value)


def _comparison_leaves():
    for key, values in EQUALITY_VALUES.items():
        for operator in (FilterOperator.EQ, FilterOperator.NE):
            yield from (_leaf(key, operator, value) for value in values)
    for key, values in ORDERED.items():
        for operator in ORDERINGS:
            yield from (_leaf(key, operator, value) for value in values)


def _list_and_text_leaves():
    for key, pool in LISTS:
        for size in (0, 1, 2):
            for chosen in itertools.combinations(pool, size):
                yield _leaf(key, FilterOperator.IN, list(chosen))
    for key, value in itertools.product(("s", "missing"), STRINGS):
        yield _leaf(key, FilterOperator.TEXT_MATCH, value)
    for key, value in itertools.product(("tags", "missing"), ("q", "p", "2", "zz", 2)):
        yield _leaf(key, FilterOperator.CONTAINS, value)
    for key, value in itertools.product(("s", "t"), ("a", "x", "", "o W", "%")):
        yield _leaf(key, FilterOperator.CONTAINS, value)


def _operators_that_were_refused():
    for key, pool in LISTS:
        for size in (0, 1, 2):
            for chosen in itertools.combinations(pool, size):
                yield _leaf(key, FilterOperator.NIN, list(chosen))
    for key, operator in itertools.product(HOLDERS, (FilterOperator.ANY, FilterOperator.ALL)):
        for size in (0, 1, 2):
            for chosen in itertools.combinations(HELD, size):
                yield _leaf(key, operator, list(chosen))
    for key, value in itertools.product(("s", "t", "missing"), INSENSITIVE):
        yield _leaf(key, FilterOperator.TEXT_MATCH_INSENSITIVE, value)
    for key in ("n", "s", "tags", "t", "flag", "missing"):
        yield _leaf(key, FilterOperator.IS_EMPTY, None)


def _leaves():
    yield from _comparison_leaves()
    yield from _list_and_text_leaves()
    yield from _operators_that_were_refused()


LEAVES = list(_leaves())
CONDITIONS = (FilterCondition.AND, FilterCondition.OR, FilterCondition.NOT)


def _tree(rng: random.Random, depth: int) -> MetadataFilters:
    children = []
    for _ in range(rng.randint(1, 3)):
        if depth > 0 and rng.random() < 0.45:
            children.append(_tree(rng, depth - 1))
        else:
            children.append(rng.choice(LEAVES))
    return MetadataFilters(filters=children, condition=rng.choice(CONDITIONS))


def _reference_matches(filters: MetadataFilters, metadata: dict) -> bool:
    """The reference, extended to nested filters the way its conditions read."""
    results = []
    for item in filters.filters:
        if isinstance(item, MetadataFilters):
            results.append(_reference_matches(item, metadata))
        else:
            single = MetadataFilters(filters=[item])
            results.append(build_metadata_filter_fn(lambda _: metadata, single)("_"))
    if filters.condition == FilterCondition.AND:
        return all(results)
    if filters.condition == FilterCondition.OR:
        return any(results)
    return not any(results)


def _reference(filters: MetadataFilters):
    return sorted(key for key in METADATA if _reference_matches(filters, METADATA[key]))


@pytest.fixture(scope="module")
def store(tmp_path_factory):
    from llamaindex_velesdb import VelesDBVectorStore

    built = VelesDBVectorStore(
        path=str(tmp_path_factory.mktemp("filters") / "db"), collection_name="docs"
    )
    built.add([text_node(key, **metadata) for key, metadata in METADATA.items()])
    return built


def _selected(store, filters):
    query = VectorStoreQuery(
        query_embedding=embed("a"), similarity_top_k=len(METADATA), filters=filters
    )
    return sorted(node.node_id for node in store.query(query).nodes)


def _differences(store, filters_list):
    return [
        (repr(filters), expected, got)
        for filters in filters_list
        for expected, got in [(_reference(filters), _selected(store, filters))]
        if expected != got
    ]


@pytest.mark.parametrize("condition", CONDITIONS)
def test_every_filter_selects_what_the_reference_selects(store, condition):
    assert len(LEAVES) > 400

    different = _differences(
        store, [MetadataFilters(filters=[leaf], condition=condition) for leaf in LEAVES]
    )

    assert different[:5] == []


def test_nested_filters_select_what_the_reference_selects(store):
    rng = random.Random(20260)

    different = _differences(store, [_tree(rng, 3) for _ in range(1200)])

    assert different[:5] == []


# ---------------------------------------------------------------------------
# The cases the old translation got wrong, one by one
# ---------------------------------------------------------------------------


def _filters(*leaves, condition=FilterCondition.AND):
    return MetadataFilters(filters=list(leaves), condition=condition)


EQ_2 = MetadataFilter(key="n", operator=FilterOperator.EQ, value=2)
S_XA = MetadataFilter(key="s", operator=FilterOperator.EQ, value="xa")


class TestNot:
    def test_not_selects_the_nodes_the_filter_does_not(self, store):
        assert _selected(store, _filters(EQ_2, condition=FilterCondition.NOT)) == [
            "b", "c", "d", "e", "f",
        ]

    def test_not_over_several_filters_selects_the_nodes_none_of_them_does(self, store):
        assert _selected(store, _filters(EQ_2, S_XA, condition=FilterCondition.NOT)) == [
            "b", "d", "e", "f",
        ]


class TestMissingFields:
    def test_a_node_without_the_key_differs_from_any_value(self, store):
        ne = MetadataFilter(key="n", operator=FilterOperator.NE, value=2)

        assert _selected(store, _filters(ne)) == ["b", "c", "d", "e", "f"]

    def test_a_node_without_the_key_is_not_selected_by_its_negated_difference(self, store):
        ne = MetadataFilter(key="n", operator=FilterOperator.NE, value=2)

        assert _selected(store, _filters(ne, condition=FilterCondition.NOT)) == ["a"]

    def test_equal_to_none_selects_nothing_and_different_from_none_everything(self, store):
        eq = MetadataFilter(key="n", operator=FilterOperator.EQ, value=None)
        ne = MetadataFilter(key="n", operator=FilterOperator.NE, value=None)

        assert (_reference(_filters(eq)), _reference(_filters(ne))) == ([], ALL)
        assert (_selected(store, _filters(eq)), _selected(store, _filters(ne))) == ([], ALL)


class TestContainsAndTextMatch:
    def test_contains_is_membership_of_a_list(self, store):
        contains = MetadataFilter(key="tags", operator=FilterOperator.CONTAINS, value="q")

        assert _selected(store, _filters(contains)) == ["a", "b"]

    def test_text_match_is_a_substring_of_a_string(self, store):
        match = MetadataFilter(key="s", operator=FilterOperator.TEXT_MATCH, value="a")

        assert _selected(store, _filters(match)) == ["a", "c"]

    def test_contains_on_a_string_is_a_substring_test(self, store):
        contains = MetadataFilter(key="s", operator=FilterOperator.CONTAINS, value="a")

        assert _reference(_filters(contains)) == ["a", "c"]
        assert _selected(store, _filters(contains)) == ["a", "c"]


def _one(key, operator, value):
    return _filters(MetadataFilter(key=key, operator=operator, value=value))


class TestTheOperatorsThatWereRefused:
    def test_nin_selects_the_nodes_without_the_key_too(self, store):
        assert _selected(store, _one("n", FilterOperator.NIN, [2, 3])) == ["c", "d", "e", "f"]

    def test_any_is_one_value_held(self, store):
        assert _selected(store, _one("tags", FilterOperator.ANY, ["p", "2"])) == ["a", "f"]

    def test_all_is_every_value_held(self, store):
        assert _selected(store, _one("tags", FilterOperator.ALL, ["p", "q"])) == ["a"]

    def test_all_of_no_value_is_every_node_with_the_key(self, store):
        assert _selected(store, _one("tags", FilterOperator.ALL, [])) == ["a", "b", "c", "f"]

    def test_text_match_insensitive_ignores_case(self, store):
        assert _selected(store, _one("t", FilterOperator.TEXT_MATCH_INSENSITIVE, "HELLO")) == [
            "a", "f",
        ]

    def test_text_match_insensitive_reads_wildcards_as_text(self, store):
        assert _selected(store, _one("t", FilterOperator.TEXT_MATCH_INSENSITIVE, "%")) == ["b"]
        assert _selected(store, _one("t", FilterOperator.TEXT_MATCH_INSENSITIVE, "f_x")) == [
            "b",
        ]

    def test_is_empty_is_absent_null_empty_string_or_empty_list(self, store):
        assert _selected(store, _one("tags", FilterOperator.IS_EMPTY, None)) == ["c", "d", "e"]
        assert _selected(store, _one("s", FilterOperator.IS_EMPTY, None)) == ["d", "e", "f"]


class TestNested:
    def test_a_nested_filter_is_a_condition_of_its_own(self, store):
        inner = _filters(EQ_2, S_XA, condition=FilterCondition.OR)
        has_q = MetadataFilter(key="tags", operator=FilterOperator.CONTAINS, value="q")

        assert _selected(store, _filters(inner, has_q)) == ["a"]
        assert _selected(store, _filters(inner, has_q, condition=FilterCondition.NOT)) == [
            "d", "e", "f",
        ]

    def test_an_empty_nested_filter_is_refused(self):
        with pytest.raises(ValueError, match="empty nested MetadataFilters"):
            metadata_filters_to_core_filter(_filters(MetadataFilters(filters=[]), EQ_2))


class TestRefusals:
    def test_an_operator_the_store_does_not_know_is_refused_by_name(self):
        leaf = SimpleNamespace(key="s", operator="regex", value="x.*")

        with pytest.raises(ValueError) as refusal:
            metadata_filters_to_core_filter(SimpleNamespace(filters=[leaf], condition="and"))

        assert "'regex'" in str(refusal.value)
        assert "Supported" in str(refusal.value)

    @pytest.mark.parametrize(
        "operator", [FilterOperator.NIN, FilterOperator.ANY, FilterOperator.ALL]
    )
    def test_a_list_operator_wants_a_list(self, operator):
        with pytest.raises(ValueError, match="list"):
            metadata_filters_to_core_filter(_one("s", operator, "xa"))

    def test_text_match_insensitive_wants_a_string(self):
        leaf = SimpleNamespace(key="s", operator="text_match_insensitive", value=2)

        with pytest.raises(ValueError, match="string"):
            metadata_filters_to_core_filter(SimpleNamespace(filters=[leaf], condition="and"))

    @pytest.mark.parametrize("operator", ORDERINGS)
    def test_an_ordering_needs_a_value(self, operator):
        leaf = MetadataFilter(key="n", operator=operator, value=None)

        with pytest.raises(ValueError, match="needs a value"):
            metadata_filters_to_core_filter(_filters(leaf))

    @pytest.mark.parametrize("operator", ["gt", "gte", "lt", "lte"])
    def test_an_ordering_against_a_boolean_is_refused(self, operator):
        """``MetadataFilter`` takes no boolean; a filter object of another type may."""
        leaf = SimpleNamespace(key="flag", operator=operator, value=False)

        with pytest.raises(ValueError, match="boolean"):
            metadata_filters_to_core_filter(SimpleNamespace(filters=[leaf], condition="and"))

    def test_in_wants_a_list(self):
        leaf = MetadataFilter(key="s", operator=FilterOperator.IN, value="xa")

        with pytest.raises(ValueError, match="list"):
            metadata_filters_to_core_filter(_filters(leaf))

    def test_text_match_wants_a_string(self):
        leaf = MetadataFilter(key="s", operator=FilterOperator.TEXT_MATCH, value=2)

        with pytest.raises(ValueError, match="string"):
            metadata_filters_to_core_filter(_filters(leaf))

    def test_an_unknown_condition_is_refused(self):
        with pytest.raises(ValueError, match="condition"):
            metadata_filters_to_core_filter(SimpleNamespace(filters=[EQ_2], condition="xor"))


class TestWhatStays:
    def test_a_boolean_is_not_a_number_in_the_store(self, store):
        """Python has ``True == 1``; the engine keeps booleans and numbers apart."""
        one = MetadataFilter(key="flag", operator=FilterOperator.EQ, value=1)

        assert _reference(_filters(one)) == ["a"]
        assert _selected(store, _filters(one)) == []

    def test_a_plain_dict_is_an_equality_per_key(self):
        assert metadata_filters_to_core_filter({"lang": "en"}) == {
            "condition": {"type": "eq", "field": "lang", "value": "en"}
        }

    def test_an_engine_filter_is_passed_through(self):
        engine_filter = {"condition": {"type": "ilike", "field": "s", "pattern": "X%"}}

        assert metadata_filters_to_core_filter(engine_filter) is engine_filter

    @pytest.mark.parametrize("filters", [None, MetadataFilters(filters=[])])
    def test_no_filter_is_none(self, filters):
        assert metadata_filters_to_core_filter(filters) is None
