"""Filter conditions that select the same points on every engine the floor admits.

The second half of this file runs every condition the module builds against a
real collection and compares the points it selects with a plain Python reading
of the condition. The suite runs on the published floor wheel and on the
binding built from the tree, whose engines disagree on what a comparison with
an absent field is worth: a condition that leaned on either reading fails here
on the other binding.
"""

from __future__ import annotations

import itertools

import pytest

from velesdb_common import filters

ROWS = {
    0: {},
    1: {"x": None},
    2: {"x": 2},
    3: {"x": 3},
    4: {"x": 2.0},
    5: {"x": "2"},
    6: {"x": True},
    7: {"x": False},
    8: {"x": [2, 3]},
    9: {"x": "abc"},
    10: {"x": ["abc", "d"]},
    11: {"x": ""},
    12: {"x": -5},
    13: {"x": "A%b_C\\d"},
    14: {"x": "ABC"},
    15: {"x": ["B", "abc"]},
}
VALUES = [2, 3, 2.0, 2.5, "2", "abc", "b", "", True, False, [2, 3]]
ORDERINGS = ("gt", "gte", "lt", "lte")


# ---------------------------------------------------------------------------
# Shapes
# ---------------------------------------------------------------------------


def test_null_tests_name_the_field():
    assert filters.is_null("x") == {"type": "is_null", "field": "x"}
    assert filters.is_not_null("x") == {"type": "is_not_null", "field": "x"}


def test_a_comparison_outside_a_negation_is_the_engines_own():
    assert filters.compare("eq", "x", 2, exact=False) == {
        "type": "eq", "field": "x", "value": 2,
    }


def test_an_exact_comparison_is_guarded_by_the_presence_of_the_field():
    assert filters.compare("gt", "x", 2, exact=True) == {
        "type": "and",
        "conditions": [
            {"type": "is_not_null", "field": "x"},
            {"type": "gt", "field": "x", "value": 2},
        ],
    }


@pytest.mark.parametrize("exact", [False, True])
def test_neq_is_guarded_whatever_the_caller_asks(exact):
    assert filters.compare("neq", "x", 2, exact=exact) == filters.differs(
        "x", 2, absent_matches=False
    )


def test_differs_says_which_way_an_absent_field_falls():
    neq = {"type": "neq", "field": "x", "value": 2}

    assert filters.differs("x", 2, absent_matches=True) == {
        "type": "or", "conditions": [filters.is_null("x"), neq],
    }
    assert filters.differs("x", 2, absent_matches=False) == {
        "type": "and", "conditions": [filters.is_not_null("x"), neq],
    }


@pytest.mark.parametrize("exact", [False, True])
def test_none_stands_for_no_value(exact):
    assert filters.compare("eq", "x", None, exact=exact) == filters.is_null("x")
    assert filters.compare("neq", "x", None, exact=exact) == filters.is_not_null("x")
    assert filters.differs("x", None, absent_matches=True) == filters.is_not_null("x")
    assert filters.compare("gt", "x", None, exact=exact) == filters.never("x")


def test_member_reads_none_in_the_list_as_no_value():
    assert filters.member("x", [2, None, "a"], exact=False) == {
        "type": "or",
        "conditions": [
            filters.is_null("x"),
            {"type": "in", "field": "x", "values": [2, "a"]},
        ],
    }
    assert filters.member("x", [None], exact=True) == filters.is_null("x")


def test_member_wants_a_list():
    with pytest.raises(ValueError, match="list"):
        filters.member("x", "abc", exact=False)


def test_one_condition_is_not_wrapped():
    leaf = filters.is_null("x")

    assert filters.all_of([leaf]) == leaf
    assert filters.any_of([leaf]) == leaf
    assert filters.all_of([leaf, leaf]) == {"type": "and", "conditions": [leaf, leaf]}
    assert filters.any_of([leaf, leaf]) == {"type": "or", "conditions": [leaf, leaf]}


@pytest.mark.parametrize("combine", [filters.all_of, filters.any_of])
def test_no_condition_is_refused(combine):
    with pytest.raises(ValueError, match="at least one condition"):
        combine([])


def test_as_filter_wraps_a_condition_and_keeps_no_filter_as_none():
    assert filters.as_filter(None) is None
    assert filters.as_filter(filters.is_null("x")) == {"condition": filters.is_null("x")}


@pytest.mark.parametrize("field", ["", None, 3, ["x"]])
def test_a_field_is_a_non_empty_string(field):
    with pytest.raises(ValueError, match="non-empty string"):
        filters.is_null(field)
    with pytest.raises(ValueError, match="non-empty string"):
        filters.compare("eq", field, 1, exact=False)


def test_an_unknown_comparison_is_refused_by_name():
    with pytest.raises(ValueError, match="'between'"):
        filters.compare("between", "x", 1, exact=False)


@pytest.mark.parametrize("operator", ORDERINGS)
@pytest.mark.parametrize("value", [True, False])
@pytest.mark.parametrize("exact", [False, True])
def test_an_ordering_against_a_boolean_is_refused(operator, value, exact):
    with pytest.raises(ValueError) as refusal:
        filters.compare(operator, "flag", value, exact=exact)

    message = str(refusal.value)
    assert repr(operator) in message and "'flag'" in message
    assert "eq / neq" in message


@pytest.mark.parametrize("operator", ["contains", "array_contains"])
def test_a_text_or_array_test_needs_a_value(operator):
    with pytest.raises(ValueError, match="needs a value"):
        filters.compare(operator, "x", None, exact=False)


def test_a_substring_test_needs_a_string():
    with pytest.raises(ValueError, match="string"):
        filters.compare("contains", "x", 3, exact=False)


def test_holds_needs_a_value():
    with pytest.raises(ValueError, match="needs a value"):
        filters.holds("x", None, exact=False)


@pytest.mark.parametrize("text", [2, None, ["a"]])
def test_a_text_ignoring_case_needs_a_string(text):
    with pytest.raises(ValueError, match="string"):
        filters.contains_text_ignoring_case("x", text, exact=False)


def test_a_text_ignoring_case_matches_wildcards_literally():
    condition = filters.contains_text_ignoring_case("x", "a%b_c\\", exact=False)

    assert condition == {"type": "ilike", "field": "x", "pattern": "%a\\%b\\_c\\\\%"}


def test_every_condition_type_the_module_emits_is_the_engines():
    from velesdb_common.security import ALLOWED_CONDITION_TYPES

    assert filters.EMITTED_CONDITION_TYPES <= ALLOWED_CONDITION_TYPES


# ---------------------------------------------------------------------------
# What the conditions select, on the engine under test
# ---------------------------------------------------------------------------


def _kind(value):
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, (int, float)):
        return "number"
    if isinstance(value, str):
        return "string"
    return "other"


def _ordered(operator, stored, value):
    if _kind(stored) != _kind(value) or _kind(value) not in ("number", "string"):
        return False
    return {
        "gt": stored > value, "gte": stored >= value,
        "lt": stored < value, "lte": stored <= value,
    }[operator]


def _same(stored, value):
    return _kind(stored) == _kind(value) and stored == value


def _holds(operator, stored, value):
    """What ``operator`` means for a field that holds ``stored``."""
    if operator == "eq":
        return _same(stored, value)
    if operator == "neq":
        return not _same(stored, value)
    if operator == "contains":
        return isinstance(stored, str) and value in stored
    if operator == "array_contains":
        return isinstance(stored, list) and any(_same(item, value) for item in stored)
    return _ordered(operator, stored, value)


def _present(row):
    return row.get("x") is not None


@pytest.fixture(scope="module")
def collection(tmp_path_factory):
    import velesdb

    database = velesdb.Database(str(tmp_path_factory.mktemp("filters") / "db"))
    stored = database.create_collection("rows", dimension=2, metric="cosine")
    stored.upsert(
        [{"id": key, "vector": [1.0, 0.0], "payload": row} for key, row in ROWS.items()]
    )
    return stored


def _selected(collection, condition):
    found = []
    for batch in collection.scroll(filter=filters.as_filter(condition)):
        found.extend(point["id"] for point in batch)
    return sorted(found)


def _expected(holds):
    return sorted(key for key, row in ROWS.items() if holds(row))


def _comparisons():
    for operator, value in itertools.product(
        ("eq", "neq", "contains", "array_contains") + ORDERINGS, VALUES
    ):
        if operator in ORDERINGS and isinstance(value, (bool, list)):
            continue
        if operator == "contains" and not isinstance(value, str):
            continue
        if operator == "array_contains" and isinstance(value, (bool, list)):
            continue
        yield operator, value


COMPARISONS = list(_comparisons())


@pytest.mark.parametrize("operator, value", COMPARISONS)
@pytest.mark.parametrize("exact", [False, True])
def test_a_comparison_selects_the_points_that_hold_it(collection, operator, value, exact):
    condition = filters.compare(operator, "x", value, exact=exact)

    assert _selected(collection, condition) == _expected(
        lambda row: _present(row) and _holds(operator, row["x"], value)
    )


@pytest.mark.parametrize("operator, value", COMPARISONS)
def test_the_negation_of_an_exact_comparison_selects_all_the_others(
    collection, operator, value
):
    condition = filters.negate(filters.compare(operator, "x", value, exact=True))

    assert _selected(collection, condition) == _expected(
        lambda row: not (_present(row) and _holds(operator, row["x"], value))
    )


@pytest.mark.parametrize("value", VALUES)
@pytest.mark.parametrize("absent_matches", [False, True])
@pytest.mark.parametrize("negated", [False, True])
def test_differs_puts_an_absent_field_where_it_is_told(
    collection, value, absent_matches, negated
):
    condition = filters.differs("x", value, absent_matches=absent_matches)

    def holds(row):
        if not _present(row):
            return absent_matches
        return not _same(row["x"], value)

    assert _selected(
        collection, filters.negate(condition) if negated else condition
    ) == _expected(lambda row: holds(row) != negated)


@pytest.mark.parametrize(
    "values", [[2, "abc"], [None, 2], [None], [], [True], [[2, 3]], [2.0, "", False]]
)
@pytest.mark.parametrize("exact", [False, True])
def test_member_selects_a_field_holding_one_of_the_values(collection, values, exact):
    def holds(row):
        if not _present(row):
            return None in values
        return any(item is not None and _same(row["x"], item) for item in values)

    condition = filters.member("x", values, exact=exact)

    assert _selected(collection, condition) == _expected(holds)
    if exact:
        assert _selected(collection, filters.negate(condition)) == _expected(
            lambda row: not holds(row)
        )


@pytest.mark.parametrize("negated", [False, True])
def test_the_null_tests_never_and_always(collection, negated):
    wrap = filters.negate if negated else (lambda condition: condition)

    assert _selected(collection, wrap(filters.is_null("x"))) == _expected(
        lambda row: _present(row) == negated
    )
    assert _selected(collection, wrap(filters.is_not_null("x"))) == _expected(
        lambda row: _present(row) != negated
    )
    assert _selected(collection, wrap(filters.never("x"))) == _expected(
        lambda row: negated
    )
    assert _selected(collection, wrap(filters.always("x"))) == _expected(
        lambda row: not negated
    )


HELD = [2, 3, 2.5, "2", "abc", "b", "B", "", "d"]


def _holds_value(stored, value):
    """The reference's ``value in stored``: a list member, or a substring."""
    if isinstance(stored, list):
        return any(_same(item, value) for item in stored)
    return isinstance(stored, str) and isinstance(value, str) and value in stored


@pytest.mark.parametrize("value", HELD)
@pytest.mark.parametrize("exact", [False, True])
def test_holds_is_a_list_member_or_a_substring(collection, value, exact):
    condition = filters.holds("x", value, exact=exact)

    def holds(row):
        return _present(row) and _holds_value(row["x"], value)

    assert _selected(collection, condition) == _expected(holds)
    if exact:
        assert _selected(collection, filters.negate(condition)) == _expected(
            lambda row: not holds(row)
        )


TEXTS = ["abc", "B", "", "%", "_c", "b_c", "\\d", "a%b", "x", "%b_"]


@pytest.mark.parametrize("text", TEXTS)
@pytest.mark.parametrize("exact", [False, True])
def test_a_text_ignoring_case_selects_the_strings_that_hold_it(collection, text, exact):
    condition = filters.contains_text_ignoring_case("x", text, exact=exact)

    def holds(row):
        stored = row.get("x")
        return isinstance(stored, str) and text.lower() in stored.lower()

    assert _selected(collection, condition) == _expected(holds)
    if exact:
        assert _selected(collection, filters.negate(condition)) == _expected(
            lambda row: not holds(row)
        )
