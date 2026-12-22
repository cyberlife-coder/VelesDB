"""Ids LangChain leaves out are generated, as its own stores generate them.

Before: ``add_documents`` with only some ``Document.id`` set (LangChain then
passes ``ids=[..., None]``) raised ``TypeError: A point id is a string or an
integer, got NoneType`` (review C-L6).
"""

from __future__ import annotations

from langchain_core.documents import Document


def test_the_missing_ids_are_generated_and_line_up_with_the_inputs(make_store):
    store = make_store()
    documents = [Document(page_content="alpha", id="a"), Document(page_content="beta"), Document(page_content="gamma", id="c")]

    returned = store.add_documents(documents)

    assert returned[0] == "a" and returned[2] == "c"
    assert returned[1] not in (None, "a", "c")
    assert [d.page_content for d in store.get_by_ids(returned)] == ["alpha", "beta", "gamma"]


def test_add_texts_takes_a_none_id_as_no_id(make_store):
    store = make_store()

    returned = store.add_texts(["alpha", "beta"], ids=[None, "b"])

    assert returned[1] == "b" and returned[0] is not None
    assert sorted(d.page_content for d in store.get_by_ids(returned)) == ["alpha", "beta"]
