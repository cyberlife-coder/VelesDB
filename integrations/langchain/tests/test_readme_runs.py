"""The README's examples run, as written, as one session.

Every ``python`` block of ``README.md`` is read out of the file and executed
in order in one namespace, in an empty working directory, against the real
engine. Nothing is retyped here, so an example that stops working fails
this file. The one substitution is ``langchain_openai``, which needs a key
and a network: its two classes are replaced by LangChain's own deterministic
fakes of the same interfaces.

A block that cannot run carries ``<!-- not run: <reason> -->`` on the line
above its fence; that set is pinned below. A block that reads an aggregate
carries ``<!-- aggregate: <reason> -->``: it runs on every binding, and on a
``velesdb`` that answers an aggregate with points the store's
``RuntimeError`` is what it must raise — no block is skipped.
"""

from __future__ import annotations

import re
import sys
import time
import types
from pathlib import Path
from typing import Any, Dict, List, NamedTuple, Optional

import pytest
from langchain_core.embeddings import DeterministicFakeEmbedding
from langchain_core.language_models import FakeListChatModel

README = Path(__file__).resolve().parents[1] / "README.md"
BLOCK = re.compile(
    r"^(?:<!-- (?P<mark>not run|aggregate): (?P<reason>[^\n]*?) -->\n)?"
    r"(?P<quote>> )?```python\n(?P<source>.*?)^(?:> )?```$",
    re.S | re.M,
)


class Block(NamedTuple):
    line: int
    source: str
    not_run: Optional[str]
    aggregate: bool = False


def _unquoted(source: str) -> str:
    """The source of a block that sits inside a Markdown blockquote."""
    return "".join(line[2:] if line.startswith("> ") else line.lstrip(">") for line in source.splitlines(True))


def readme_blocks() -> List[Block]:
    text = README.read_text(encoding="utf-8")
    return [
        Block(
            text.count("\n", 0, match.start("source")),
            _unquoted(match.group("source")) if match.group("quote") else match.group("source"),
            match.group("reason") if match.group("mark") == "not run" else None,
            match.group("mark") == "aggregate",
        )
        for match in BLOCK.finditer(text)
    ]


BLOCKS = readme_blocks()
RUN = [block for block in BLOCKS if block.not_run is None]


def _openai_stand_in() -> types.ModuleType:
    module = types.ModuleType("langchain_openai")
    module.OpenAIEmbeddings = lambda **_: DeterministicFakeEmbedding(size=32)
    module.ChatOpenAI = lambda **_: FakeListChatModel(responses=["VelesDB is a database."])
    return module


class Session(NamedTuple):
    """What the blocks left: the final names, and the names after each block."""

    names: Dict[str, Any]
    failures: Dict[int, BaseException]
    after: Dict[int, Dict[str, Any]]


@pytest.fixture(scope="module")
def session(tmp_path_factory) -> Session:
    """Run every block once, in order; keep what each one left or raised."""
    patch = pytest.MonkeyPatch()
    patch.chdir(tmp_path_factory.mktemp("readme"))
    patch.setitem(sys.modules, "langchain_openai", _openai_stand_in())
    names: Dict[str, Any] = {"__name__": "readme"}
    failures: Dict[int, BaseException] = {}
    after: Dict[int, Dict[str, Any]] = {}
    try:
        for block in RUN:
            try:
                exec(compile(block.source, f"README.md:{block.line}", "exec"), names)
            except Exception as error:  # noqa: BLE001 - reported per block below
                failures[block.line] = error
            after[block.line] = dict(names)
        yield Session(names, failures, after)
    finally:
        patch.undo()


def test_the_readme_has_examples():
    assert len(RUN) >= 10


@pytest.mark.parametrize("block", RUN, ids=lambda block: f"line-{block.line}")
def test_the_block_runs_as_written(session, block, answers_aggregates):
    error = session.failures.get(block.line)
    if block.aggregate and not answers_aggregates:
        assert isinstance(error, RuntimeError), f"README.md:{block.line} raised {error!r}"
        assert "answered the aggregate statement with points" in str(error)
        return
    assert error is None, f"README.md:{block.line} raised {error!r}\n{block.source}"


def test_the_blocks_not_run_are_the_ones_that_cannot_be():
    assert [block.not_run for block in BLOCKS if block.not_run is not None] == [
        "a signature, not a statement",
    ]


def test_the_quick_start_finds_its_texts(session):
    results = session.after[RUN[0].line]["results"]

    assert len(results) == 2
    assert {doc.page_content for doc in results} < {
        "VelesDB is a high-performance vector database",
        "Built entirely in Rust for speed and safety",
        "Perfect for RAG applications and semantic search",
    }


def test_the_rag_chain_answers(session):
    assert session.names["answer"] == "VelesDB is a database."


def _wait_for(ids: List[str], store: Any) -> List[Any]:
    """Poll until the streamed documents are readable (the channel drains late)."""
    deadline = time.monotonic() + 10
    found: List[Any] = []
    while time.monotonic() < deadline:
        found = store.get_by_ids(ids)
        if len(found) == len(ids):
            break
        time.sleep(0.05)
    return found


def test_the_streaming_block_stores_its_documents(session):
    ids = session.names["streamed_ids"]
    assert len(ids) == 2

    found = _wait_for(ids, session.names["vectorstore"])

    assert sorted(doc.page_content for doc in found) == ["delta", "gamma"]


def test_the_filtered_search_returns_only_the_category(session):
    tech_docs = session.names["tech_docs"]
    assert len(tech_docs) == 2
    assert {doc.metadata["category"] for doc in tech_docs} == {"tech"}


def test_the_match_block_returns_documents_carrying_the_projection(session):
    matched = session.names["matched"]
    assert len(matched) == 2
    assert {doc.metadata["d.category"] for doc in matched} == {"tech"}


def test_the_aggregate_block_returns_one_document_per_group(session, answers_aggregates):
    if not answers_aggregates:
        assert "docs" not in session.names, "the block raised before binding its result"
        return
    docs = session.names["docs"]
    counts = {doc.metadata["category"]: doc.metadata["count"] for doc in docs}
    assert (counts["tech"], counts["travel"]) == (2, 1)


def test_the_graph_retriever_block_returns_the_seed_documents(session):
    """The graph holds no edge yet, so the answer is the ``seed_k`` vector
    seeds, best first.

    No later block writes to the store, but the streaming block's texts
    become readable when the ingestion channel drains, as the README says:
    the seeds are the top three of the store with any of them visible."""
    graph_docs = [(d.id, d.page_content) for d in session.names["graph_docs"]]
    streamed = set(session.names["streamed_ids"])
    ranked = [
        (d.id, d.page_content)
        for d in session.names["vectorstore"].similarity_search("What is VelesDB?", k=10)
    ]
    possible = [
        [doc for doc in ranked if doc[0] not in streamed or doc[0] in visible][:3]
        for visible in _subsets(streamed)
    ]
    assert len(graph_docs) == 3
    assert graph_docs in possible, (graph_docs, possible)


def _subsets(items):
    items = sorted(items)
    return [
        {item for bit, item in enumerate(items) if mask >> bit & 1}
        for mask in range(1 << len(items))
    ]
    assert session.names["vectorstore"].client.get_graph_collection("kg") is not None


def test_the_client_is_the_database_the_store_writes(session):
    store = session.names["vectorstore"]
    assert store.client is store._get_db()
    assert "knowledge_base" in store.client.list_collections()


def test_the_engine_stable_filter_block_keeps_documents_without_the_field(session):
    """``differs(..., absent_matches=True)`` means the same on every engine."""
    not_tech = session.names["not_tech"]

    assert not_tech, "the block selected nothing"
    assert all(doc.metadata.get("category") != "tech" for doc in not_tech)
    assert any("category" not in doc.metadata for doc in not_tech)
