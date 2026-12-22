"""The shape of the engine filter a Haystack filter is translated to.

What the translated filter *selects* is measured against Haystack's reference
in ``test_real_haystack_filters.py``; this file pins the translation itself.
"""

from __future__ import annotations

import pytest

from haystack_velesdb.filters import payload_field, translate_filters
from velesdb_common import filters as conditions


def _leaf(operator, value, field="meta.x"):
    return {"field": field, "operator": operator, "value": value}


@pytest.mark.parametrize("filters", [None, {}])
def test_no_filter_is_none(filters):
    assert translate_filters(filters) is None


def test_the_translation_is_wrapped_as_the_binding_wants_it():
    assert translate_filters(_leaf("==", 1)) == {
        "condition": {"type": "eq", "field": "x", "value": 1}
    }


@pytest.mark.parametrize(
    "field, stored",
    [
        ("meta.source", "source"),
        ("meta.person.name", "person.name"),
        ("source", "source"),
        ("_doc_id", "_doc_id"),
        ("id", "_doc_id"),
        ("content", "content"),
    ],
)
def test_a_field_names_the_payload_field_it_is_stored_under(field, stored):
    assert payload_field(field) == stored


@pytest.mark.parametrize("field", ["", None, "meta.", 3])
def test_an_empty_field_is_refused(field):
    with pytest.raises(ValueError, match="non-empty 'field'"):
        payload_field(field, "==")


@pytest.mark.parametrize(
    "operator, tag", [("==", "eq"), (">", "gt"), (">=", "gte"), ("<", "lt"), ("<=", "lte")]
)
def test_a_comparison_outside_a_negation_is_the_engines(operator, tag):
    assert translate_filters(_leaf(operator, 42))["condition"] == {
        "type": tag, "field": "x", "value": 42,
    }


def test_not_equal_selects_the_absent_field_too():
    assert translate_filters(_leaf("!=", 42))["condition"] == conditions.differs(
        "x", 42, absent_matches=True
    )


def test_in_remaps_value_to_values():
    assert translate_filters(_leaf("in", ["a", "b"]))["condition"] == {
        "type": "in", "field": "x", "values": ["a", "b"],
    }


def test_not_in_negates_an_exact_membership():
    assert translate_filters(_leaf("not in", ["a"]))["condition"] == conditions.negate(
        conditions.member("x", ["a"], exact=True)
    )


@pytest.mark.parametrize("operator", ["in", "not in"])
def test_membership_wants_a_list(operator):
    with pytest.raises(ValueError, match=f"'{operator}' operator requires"):
        translate_filters(_leaf(operator, "scalar"))


@pytest.mark.parametrize("operator, tag", [("AND", "and"), ("OR", "or")])
def test_and_or_keep_their_conditions(operator, tag):
    out = translate_filters(
        {"operator": operator, "conditions": [_leaf("==", 1, "meta.a"), _leaf(">", 0, "meta.b")]}
    )

    assert out["condition"] == {
        "type": tag,
        "conditions": [
            {"type": "eq", "field": "a", "value": 1},
            {"type": "gt", "field": "b", "value": 0},
        ],
    }


def test_everything_under_a_not_is_exact():
    out = translate_filters(
        {
            "operator": "NOT",
            "conditions": [
                {"operator": "OR", "conditions": [_leaf("==", 1), _leaf("<", 5, "meta.y")]}
            ],
        }
    )

    assert out["condition"] == conditions.negate(
        conditions.any_of(
            [
                conditions.compare("eq", "x", 1, exact=True),
                conditions.compare("lt", "y", 5, exact=True),
            ]
        )
    )


def test_not_over_several_conditions_negates_their_conjunction():
    out = translate_filters(
        {"operator": "NOT", "conditions": [_leaf("==", 1), _leaf("==", 2, "meta.y")]}
    )

    assert out["condition"] == conditions.negate(
        conditions.all_of(
            [
                conditions.compare("eq", "x", 1, exact=True),
                conditions.compare("eq", "y", 2, exact=True),
            ]
        )
    )


def test_an_unknown_operator_is_refused_by_name():
    with pytest.raises(NotImplementedError, match="Unsupported Haystack filter operator: 'regex'"):
        translate_filters(_leaf("regex", ".*"))
    with pytest.raises(NotImplementedError, match="'XOR'"):
        translate_filters({"operator": "XOR", "conditions": [_leaf("==", 1)]})


def test_a_filter_that_is_not_a_dict_is_refused():
    with pytest.raises(ValueError, match="must be a dict"):
        translate_filters("not a dict")
    with pytest.raises(ValueError, match="must be a dict"):
        translate_filters({"operator": "AND", "conditions": ["x"]})


@pytest.mark.parametrize("operator", ["AND", "OR", "NOT"])
@pytest.mark.parametrize("children", [[], None, "x"])
def test_a_logical_operator_needs_conditions(operator, children):
    with pytest.raises(ValueError, match="non-empty 'conditions'"):
        translate_filters({"operator": operator, "conditions": children})


def test_a_comparison_needs_a_field():
    with pytest.raises(ValueError, match="non-empty 'field'"):
        translate_filters({"operator": "==", "value": 1})


@pytest.mark.parametrize(
    "filters, old_type",
    [
        ({"field": "meta.x", "operator": "regex", "value": "a"}, NotImplementedError),
        ({"field": "meta.x", "value": "a"}, NotImplementedError),
        ({"field": "meta.x", "operator": ">", "value": [1]}, ValueError),
        ({"field": "meta.x", "operator": "in", "value": "a"}, ValueError),
        ({"field": "meta.x", "operator": "=="}, ValueError),
        ({"operator": "AND"}, ValueError),
        ({"field": "embedding", "operator": "==", "value": 1}, ValueError),
        ({"field": "meta.flag", "operator": ">", "value": False}, ValueError),
    ],
)
def test_every_refusal_is_haystacks_filter_error_and_its_old_type(filters, old_type):
    from haystack.errors import FilterError

    with pytest.raises(FilterError) as refusal:
        translate_filters(filters)

    assert isinstance(refusal.value, old_type)
