"""The README's examples run, as written, as one session.

Every ``python`` block of ``README.md`` is read out of the file and executed
in order in one namespace, in a working directory holding one text file
under ``./data``, against the real engine. Nothing is retyped here, so an
example that stops working fails this file. The embedding model and the LLM
come from ``Settings`` as in any LlamaIndex program: the session sets
LlamaIndex's own mocks there, where a reader has their provider.

A block that cannot run carries ``<!-- not run: <reason> -->`` on the line
above its fence; that set is pinned below. A block that reads an aggregate
carries ``<!-- aggregate: <reason> -->``: it runs on every binding, and on a
``velesdb`` that answers an aggregate with points the store's
``RuntimeError`` is what it must raise — no block is skipped.
"""

from __future__ import annotations

import re
import time
from pathlib import Path
from typing import Any, Dict, List, NamedTuple, Optional

import pytest
from llama_index.core import Settings
from llama_index.core.embeddings.mock_embed_model import MockEmbedding
from llama_index.core.llms import MockLLM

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


class Session(NamedTuple):
    """What the blocks left: the final names, and the names after each block."""

    names: Dict[str, Any]
    failures: Dict[int, BaseException]
    after: Dict[int, Dict[str, Any]]


@pytest.fixture(scope="module")
def session(tmp_path_factory) -> Session:
    """Run every block once, in order; keep what each one left or raised."""
    root = tmp_path_factory.mktemp("readme")
    (root / "data").mkdir()
    (root / "data" / "about.txt").write_text(
        "VelesDB is a local-first database unifying vector, graph and column "
        "storage under a single query language called VelesQL.",
        encoding="utf-8",
    )
    patch = pytest.MonkeyPatch()
    patch.chdir(root)
    patch.setattr(Settings, "_embed_model", MockEmbedding(embed_dim=8))
    patch.setattr(Settings, "_llm", MockLLM())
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
    assert len(RUN) >= 15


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


def test_the_quick_start_writes_its_chunks_to_velesdb(session):
    store = session.after[RUN[0].line]["vector_store"]

    assert "my_docs" in store.client.list_collections()
    assert not store.is_empty()
    assert str(session.after[RUN[0].line]["response"])


def _wait_for(ids: List[str], store: Any) -> List[Any]:
    """Poll until the streamed nodes are readable (the channel drains late)."""
    deadline = time.monotonic() + 10
    found: List[Any] = []
    while time.monotonic() < deadline:
        found = store.get_nodes(ids)
        if len(found) == len(ids):
            break
        time.sleep(0.05)
    return found


def test_the_streaming_block_stores_its_nodes(session):
    ids = session.names["streamed_ids"]
    assert ids == ["gamma", "delta"]

    found = _wait_for(ids, session.names["vector_store"])

    assert sorted(node.get_content() for node in found) == ["delta", "gamma"]


def test_the_dense_and_sparse_block_finds_its_nodes(session):
    assert "alpha" in session.names["sparse_result"].ids


def test_the_filter_block_keeps_only_matching_nodes(session):
    assert session.names["filtered"].ids == ["alpha"]


def test_the_id_block_reads_back_the_nodes_it_found(session):
    ids = session.names["ids"]
    assert ids
    assert sorted(node.node_id for node in session.names["found"]) == sorted(ids)


def test_the_match_block_returns_nodes_carrying_the_projection(session):
    matched = session.names["matched"]
    assert matched.ids == ["alpha"]
    assert matched.nodes[0].metadata["d.category"] == "ai"


def test_the_aggregate_block_returns_rows(session, answers_aggregates):
    if not answers_aggregates:
        assert "rows" not in session.names, "the block raised before binding its result"
        return
    rows = session.names["rows"]
    assert rows
    assert sum(row["count"] for row in rows) >= 2


def test_the_graph_blocks_load_and_expand(session):
    assert session.names["edges"]
    assert session.names["counts"]["nodes"] == 2
    assert session.names["vector_store"].client.get_graph_collection("kg") is not None
    assert session.names["expanded"]
    assert isinstance(session.names["related"], list)
