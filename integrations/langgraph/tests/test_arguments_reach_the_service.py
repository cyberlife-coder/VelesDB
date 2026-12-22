"""Every argument a tool takes changes what the memory service does.

Dropping ``recall_where``'s filters, ``recall_fused``'s ``metadata_filter``,
or ``remember``'s ``ttl_seconds`` or ``links`` left the whole suite green:
the tests passed them and checked only that something came back.
"""

import tempfile
import time

import pytest

from langgraph_velesdb import make_memory_tools


@pytest.fixture
def tools(monkeypatch):
    monkeypatch.setenv("VELESDB_MEMORY_QUIET", "1")
    return {t.name: t for t in make_memory_tools(tempfile.mkdtemp(prefix="velesdb_lg_args_"))}


@pytest.fixture
def two_teams(tools):
    core = tools["remember"].invoke(
        {"fact": "the release train leaves on friday", "metadata": {"team": "core"}}
    )
    web = tools["remember"].invoke(
        {"fact": "the release train leaves on monday", "metadata": {"team": "web"}}
    )
    return core, web


def _ids(hits):
    return sorted(hit["id"] for hit in hits)


def test_recall_where_keeps_only_what_the_filters_select(tools, two_teams):
    core, web = two_teams

    unfiltered = tools["recall_where"].invoke({"query": "release train", "filters": []})
    hits = tools["recall_where"].invoke(
        {"query": "release train", "filters": [["team", "eq", "core"]]}
    )

    assert _ids(unfiltered) == sorted([core, web])
    assert _ids(hits) == [core]


def test_recall_fused_keeps_only_what_the_metadata_filter_selects(tools, two_teams):
    core, web = two_teams

    unfiltered = tools["recall_fused"].invoke({"query": "release train"})
    hits = tools["recall_fused"].invoke(
        {"query": "release train", "metadata_filter": {"team": "web"}}
    )

    assert _ids(unfiltered) == sorted([core, web])
    assert _ids(hits) == [web]


def test_remember_wires_the_links_it_is_given(tools, two_teams):
    core, _ = two_teams
    late = tools["remember"].invoke(
        {"fact": "the release train is late", "links": [[core, "about"]]}
    )

    reached = tools["why"].invoke({"question": "the release train is late"})

    assert {"from": late, "to": core, "relation": "about"} in reached["edges"]


def test_remember_without_links_wires_nothing(tools, two_teams):
    tools["remember"].invoke({"fact": "the release train is late"})

    assert tools["why"].invoke({"question": "the release train is late"})["edges"] == []


def test_remember_with_a_ttl_stops_being_recalled_after_it(tools):
    keep = tools["remember"].invoke({"fact": "the release train leaves on friday"})
    gone = tools["remember"].invoke(
        {"fact": "the release train leaves on monday", "ttl_seconds": 1}
    )
    assert _ids(tools["recall"].invoke({"query": "release train", "k": 5})) == sorted([keep, gone])

    time.sleep(2.2)

    assert _ids(tools["recall"].invoke({"query": "release train", "k": 5})) == [keep]
