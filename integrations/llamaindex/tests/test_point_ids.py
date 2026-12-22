"""The LlamaIndex store keeps a node under ``velesdb_common.ids.point_id``."""

from __future__ import annotations

import pytest
from conftest import text_node

from llamaindex_velesdb._common import point_id as adapter_point_id
from velesdb_common.ids import point_id, stable_hash_id

U64_MAX = 2**64 - 1


def _stored_ids(store):
    return {row["id"] for row in store._collection.query("SELECT * FROM docs LIMIT 100")}


def test_the_adapter_has_no_rule_of_its_own():
    assert adapter_point_id is point_id


def test_a_canonical_decimal_node_id_is_the_point_it_names(make_store):
    """Every node id was hashed, ``"42"`` included: the node a LangChain
    store or a REST client wrote as point 42 was another point here."""
    store = make_store()
    store.add([text_node("42"), text_node("0"), text_node(str(U64_MAX))])

    assert _stored_ids(store) == {42, 0, U64_MAX}


@pytest.mark.parametrize("external", ["007", " 7 ", "+7", "٧", str(U64_MAX + 1), "node-a"])
def test_any_other_node_id_is_hashed(make_store, external):
    store = make_store()
    store.add([text_node(external), text_node("7")])

    assert _stored_ids(store) == {stable_hash_id(external), 7}


def test_read_and_delete_use_the_rule_the_write_used(make_store):
    store = make_store()
    store.add([text_node("42", "a"), text_node("007", "b"), text_node("node-a", "c")])

    assert sorted(n.text for n in store.get_nodes(["42", "007", "node-a"])) == ["a", "b", "c"]
    store.delete_nodes(["42"])
    store.delete_nodes(["node-a"])
    assert _stored_ids(store) == {point_id("007")}
