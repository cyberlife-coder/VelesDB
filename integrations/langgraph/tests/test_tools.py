"""Offline tests for the LangGraph memory tools — no LLM, deterministic."""

import tempfile

import pytest

from langgraph_velesdb import make_memory_tools


def _tools_by_name():
    return {t.name: t for t in make_memory_tools(tempfile.mkdtemp())}


def test_exposes_the_full_memory_tool_set():
    assert set(_tools_by_name()) == {
        "remember",
        "recall",
        "recall_where",
        "recall_fused",
        "relate",
        "forget",
        "feedback",
        "why",
        "save_working_context",
        "load_working_context",
    }


def test_why_reaches_connected_context_that_recall_misses():
    tools = _tools_by_name()

    # The booking is the only fact that shares words with the question, so it is
    # recall's clear top hit; the reason shares none and stays out of the top-1.
    reason = tools["remember"].invoke(
        {"fact": "He is recovering from knee surgery and needs to stretch his leg"}
    )
    booking = tools["remember"].invoke(
        {"fact": "Booked the aisle seat on Robert's flight"}
    )
    tools["relate"].invoke({"from_id": booking, "to_id": reason, "relation": "because"})

    question = "why the aisle seat on Robert's flight?"
    recalled = {hit["content"] for hit in tools["recall"].invoke({"query": question, "k": 1})}
    assert not any("knee surgery" in c for c in recalled)

    reached = {node["content"] for node in tools["why"].invoke({"question": question})["nodes"]}
    assert any("knee surgery" in c for c in reached)


def test_requires_path_or_service():
    try:
        make_memory_tools()
    except ValueError:
        return
    raise AssertionError("expected ValueError when neither path nor service is given")


def test_forget_removes_a_memory_and_reports_whether_it_existed():
    tools = _tools_by_name()

    fid = tools["remember"].invoke({"fact": "The deploy key rotates every 90 days"})

    assert tools["forget"].invoke({"memory_id": fid}) is True
    # Second delete of the same id is a no-op, not an error.
    assert tools["forget"].invoke({"memory_id": fid}) is False


def test_feedback_moves_confidence_after_use():
    tools = _tools_by_name()

    fid = tools["remember"].invoke({"fact": "Staging uses the blue database"})

    reinforced = tools["feedback"].invoke({"memory_id": fid, "success": True})
    weakened = tools["feedback"].invoke({"memory_id": fid, "success": False})

    assert 0.0 <= weakened < reinforced <= 1.0


def test_remember_accepts_metadata_links_and_ttl_without_changing_defaults():
    tools = _tools_by_name()

    # Bare call keeps working exactly as before (defaults unchanged).
    plain_id = tools["remember"].invoke({"fact": "The mascot is a red panda"})
    assert isinstance(plain_id, int)

    pr = tools["remember"].invoke({"fact": "PR #42 swaps the mutex for parking_lot"})
    decision = tools["remember"].invoke(
        {
            "fact": "We chose parking_lot to avoid lock poisoning",
            "links": [[pr, "decided_in"]],
            "metadata": {"topic": "concurrency"},
            "ttl_seconds": 3600,
        }
    )

    hits = tools["recall_where"].invoke(
        {"query": "parking_lot", "filters": [["topic", "eq", "concurrency"]]}
    )
    assert any(h["id"] == decision for h in hits)


def test_recall_where_surfaces_metadata_including_the_auto_date_stamp():
    tools = _tools_by_name()

    tools["remember"].invoke({"fact": "Rotated the signing key"})

    hits = tools["recall_where"].invoke({"query": "signing key", "filters": []})

    assert hits
    assert "_veles_date" in hits[0]["metadata"]


def test_recall_fused_with_date_field_returns_a_dated_timeline():
    tools = _tools_by_name()

    tools["remember"].invoke({"fact": "Rotated the signing key today"})

    result = tools["recall_fused"].invoke(
        {"query": "signing key", "date_field": "_veles_date"}
    )

    assert "dated_context" in result
    assert "memories" in result


def test_recall_fused_without_date_field_returns_a_plain_list():
    tools = _tools_by_name()

    tools["remember"].invoke({"fact": "Rotated the signing key today"})

    result = tools["recall_fused"].invoke({"query": "signing key"})

    assert isinstance(result, list)


def test_save_and_load_working_context_round_trips():
    tools = _tools_by_name()

    working = {"goal": "ship issue 1546", "pending_actions": ["open the PR"]}
    tools["save_working_context"].invoke(
        {"project": "veles", "session": "session-1", "working": working}
    )

    loaded = tools["load_working_context"].invoke(
        {"project": "veles", "session": "session-1"}
    )
    assert loaded["found"] is True
    assert loaded["working"]["goal"] == "ship issue 1546"


def test_load_working_context_reports_found_false_when_nothing_was_saved():
    tools = _tools_by_name()

    loaded = tools["load_working_context"].invoke(
        {"project": "veles", "session": "no-such-session"}
    )
    assert loaded["found"] is False
    assert loaded["working"] is None


def test_load_working_context_surfaces_the_sibling_sessions_a_typo_missed():
    """The reason the tool returns an envelope and not a bare state: told only
    "nothing saved", the agent starts fresh on top of work that exists under a
    neighbouring session id."""
    tools = _tools_by_name()
    tools["save_working_context"].invoke(
        {"project": "veles", "session": "task-1234", "working": {"goal": "the real one"}}
    )

    typo = tools["load_working_context"].invoke(
        {"project": "veles", "session": "task-1235"}
    )

    assert typo["found"] is False
    assert typo["other_sessions"] == ["task-1234"]


class _ServiceWithoutFeedback:
    """A ``MemoryService`` stand-in that lacks a method every release from
    the declared floor up provides."""

    def save_working_context(self, project, session, working):  # noqa: ARG002
        return 1


def test_a_service_older_than_the_floor_is_not_answered_around():
    """No degraded mode: the tools used to turn a missing ``feedback`` /
    ``save_working_context`` / ``load_working_context`` into an
    ``{"error": "... requires velesdb > 3.12.0"}`` payload, and to inspect
    what ``load_working_context`` returned for a pre-envelope shape. The
    floor every package here declares excludes those wheels, so the nets
    were dead code describing releases that cannot be installed."""
    tools = {t.name: t for t in make_memory_tools(service=_ServiceWithoutFeedback())}

    with pytest.raises(AttributeError, match="feedback"):
        tools["feedback"].invoke({"memory_id": 1, "success": True})
    with pytest.raises(AttributeError, match="load_working_context"):
        tools["load_working_context"].invoke({"project": "veles", "session": "s1"})


def test_load_working_context_relays_what_the_binding_returns():
    tools = _tools_by_name()
    tools["save_working_context"].invoke(
        {"project": "veles", "session": "s1", "working": {"goal": "x"}}
    )

    loaded = tools["load_working_context"].invoke({"project": "veles", "session": "s1"})

    assert loaded["found"] is True
    assert loaded["working"]["goal"] == "x"
    assert loaded["other_sessions"] == []


def test_the_toolkit_carries_no_version_detection():
    from langgraph_velesdb import tools as module

    assert not hasattr(module, "_unsupported")
    assert not hasattr(module, "_shape_drift")


def test_recall_returns_each_memory_metadata_and_says_so():
    """The description is what the model reads: it said a ``recall`` hit's
    ``metadata`` is always ``None`` and sent the model to ``recall_where``
    for it, while every hit carries its metadata."""
    tools = _tools_by_name()
    tools["remember"].invoke({"fact": "Rotated the signing key", "metadata": {"team": "infra"}})

    hits = tools["recall"].invoke({"query": "signing key"})

    assert hits[0]["metadata"]["team"] == "infra"
    assert "_veles_date" in hits[0]["metadata"]
    description = " ".join(tools["recall"].description.split())
    assert "always ``None``" not in description
    assert "``metadata``" in description
    assert "Unlike plain ``recall``" not in " ".join(tools["recall_where"].description.split())


def test_two_tool_sets_on_one_path_share_one_memory():
    """Before: the second ``make_memory_tools(path)`` in a process raised
    ``[VELES-031] Database is already opened by another process``."""
    path = tempfile.mkdtemp()
    first = {t.name: t for t in make_memory_tools(path)}
    second = {t.name: t for t in make_memory_tools(path)}

    first["remember"].invoke({"fact": "the deploy key rotates every Monday"})
    hits = second["recall"].invoke({"query": "the deploy key rotates every Monday", "k": 1})

    assert [hit["content"] for hit in hits] == ["the deploy key rotates every Monday"]


def test_a_store_on_the_memory_tools_path_is_refused_by_name():
    """Before: a store opening the memory tools' directory failed in the
    engine with ``[VELES-031] ... another process`` (review r2 L5)."""
    from velesdb_common.database import open_database

    path = tempfile.mkdtemp()
    tools = make_memory_tools(path)

    with pytest.raises(ValueError, match="velesdb.MemoryService"):
        open_database(path)
    assert tools[0] is not None
