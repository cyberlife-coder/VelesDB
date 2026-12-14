"""The README's examples run, as written, against the real engine.

Every ``python`` block of ``README.md`` is read out of the file and executed
in order in one namespace, in an empty working directory. Nothing is retyped
here, so an example that stops working fails this file. A block that cannot
run carries ``<!-- not run: <reason> -->`` on the line above its fence; that
set is pinned below.
"""

from __future__ import annotations

import re
from pathlib import Path
from typing import Any, Dict, List, NamedTuple, Optional

import pytest

pytest.importorskip("haystack.components", reason="needs the real haystack-ai")

README = Path(__file__).resolve().parents[1] / "README.md"
BLOCK = re.compile(
    r"^(?:<!-- not run: (?P<reason>[^\n]*?) -->\n)?```python\n(?P<source>.*?)^```$",
    re.S | re.M,
)


class Block(NamedTuple):
    line: int
    source: str
    not_run: Optional[str]


def readme_blocks() -> List[Block]:
    text = README.read_text(encoding="utf-8")
    return [
        Block(
            text.count("\n", 0, match.start("source")),
            match.group("source"),
            match.group("reason"),
        )
        for match in BLOCK.finditer(text)
    ]


BLOCKS = readme_blocks()
RUN = [block for block in BLOCKS if block.not_run is None]


class Session(NamedTuple):
    names: Dict[str, Any]
    failures: Dict[int, BaseException]


@pytest.fixture(scope="module")
def session(tmp_path_factory) -> Session:
    """Run every block once, in order; keep what each one left or raised."""
    patch = pytest.MonkeyPatch()
    patch.chdir(tmp_path_factory.mktemp("readme"))
    names: Dict[str, Any] = {"__name__": "readme"}
    failures: Dict[int, BaseException] = {}
    try:
        for block in RUN:
            try:
                exec(compile(block.source, f"README.md:{block.line}", "exec"), names)
            except Exception as error:  # noqa: BLE001 - reported per block below
                failures[block.line] = error
        yield Session(names, failures)
    finally:
        patch.undo()


def test_the_readme_has_examples():
    assert len(RUN) >= 2


@pytest.mark.parametrize("block", RUN, ids=lambda block: f"line-{block.line}")
def test_the_block_runs_as_written(session, block):
    error = session.failures.get(block.line)
    assert error is None, f"README.md:{block.line} raised {error!r}\n{block.source}"


def test_the_blocks_not_run_are_the_ones_that_cannot_be():
    assert [block.not_run for block in BLOCKS if block.not_run is not None] == [
        "needs a PDF file and a sentence-transformers model",
    ]


def test_the_quick_start_retrieves_what_it_wrote(session):
    results = session.names["results"]

    assert [doc.id for doc in results] == ["doc1", "doc2"]
    assert results[0].score >= results[1].score
    assert session.names["store"].count_documents() == 2


def test_the_retriever_pipeline_returns_the_closest_document(session):
    documents = session.names["result"]["retriever"]["documents"]

    assert [doc.id for doc in documents] == ["doc1"]


def test_the_loaded_pipeline_holds_the_retriever_on_the_saved_store(session):
    from haystack_velesdb import VelesDBEmbeddingRetriever

    retriever = session.names["loaded"].get_component("retriever")

    assert isinstance(retriever, VelesDBEmbeddingRetriever)
    assert retriever.to_dict() == session.names["saved"].get_component("retriever").to_dict()


def test_the_sparse_and_the_hybrid_retrievers_find_the_matching_document(session):
    assert [doc.id for doc in session.names["sparse_hits"]] == ["rust"]
    assert [doc.id for doc in session.names["hybrid_hits"]] == ["rust"]
