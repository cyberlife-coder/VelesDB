"""Memory result helpers shared across VelesDB Python integrations."""

from __future__ import annotations

import json
import time
import warnings
from collections.abc import Mapping
from typing import Any, Dict, List, Optional, Tuple, Union

from velesdb_common.arguments import require_count
from velesdb_common.ids import U64_MAX
from velesdb_common.numeric import integer
from velesdb_common.security import SecurityError, validate_weight

#: A Unix second stays below this for three thousand years; a stored stamp
#: at or above it was written in milliseconds.
MILLISECOND_STAMPS_FROM = 10**11


def memory_count(name: str, value: Any) -> int:
    """A memory's result count (``top_k``, ``k``, ``limit``, ``window``), read.

    The one reading of every count a memory method takes: a whole number
    (a ``bool`` or a ``float`` is not one) in ``[1, 2**64 - 1]``, the
    engine's ``usize``, which answers up to what the memory holds. A search's
    ``k`` cap (``validate_k``, 10 000) is not a memory's.

    Raises:
        velesdb_common.security.SecurityError: naming the argument.
    """
    return integer(
        name, value, minimum=1, maximum=U64_MAX, wrong_type=SecurityError, wrong_value=SecurityError
    )


def memory_confidence(name: str, value: Any) -> float:
    """A confidence (``confidence``, ``min_confidence``), read.

    A finite real number in ``[0.0, 1.0]`` (a ``bool`` is not one; numpy's
    are): the engine's confidence scale.

    Raises:
        velesdb_common.security.SecurityError: naming the argument.
    """
    return validate_weight(value, name)


def memory_id(name: str, value: Any) -> int:
    """A fact's or a procedure's numeric id (``fact_id``, ``name_or_id``), read.

    The engine keeps a memory id as a ``u64``: a whole number (a ``bool`` or
    a ``float`` is not one) in ``[0, 2**64 - 1]``. Read here so ``True`` is
    not stored as id 1, and ``-1`` is refused by name rather than by the
    engine's unnamed ``OverflowError``.

    Raises:
        TypeError: ``value`` is not of an integral type.
        ValueError: outside ``[0, 2**64 - 1]``; names the argument.
    """
    return require_count(name, value, minimum=0, maximum=U64_MAX)


def refuse_unkept_metadata(method: str, kept: str, metadata: Any) -> None:
    """Refuse a ``metadata`` argument the engine has no room to keep.

    ``velesdb``'s semantic and procedural memories store a fixed record (a
    fact's id, text and embedding; a procedure's id, name, steps, embedding
    and confidence). A method that takes ``metadata`` for interface parity
    calls this first, so a metadata that would be dropped is refused before
    anything is stored; ``None`` and ``{}`` drop nothing and pass.

    Args:
        method: The refusing method, as the message names it.
        kept: What the engine keeps, as the message names it.
        metadata: The caller's argument.

    Raises:
        ValueError: ``metadata`` is neither ``None`` nor an empty mapping;
            the message says which: a mapping with entries would be
            dropped, anything else is no metadata at all.
    """
    if metadata is None or (isinstance(metadata, Mapping) and not metadata):
        return
    if not isinstance(metadata, Mapping):
        raise ValueError(
            f"{method}(metadata=...) takes None or a dict, got "
            f"{type(metadata).__name__}; velesdb keeps {kept} and no metadata, "
            "so leave metadata out."
        )
    raise ValueError(
        f"{method}(metadata=...) is refused: velesdb keeps {kept} and no "
        "metadata, so it would be dropped. Leave metadata out, or keep it "
        "yourself under the id."
    )


def store_procedure(
    procedural: Any,
    name: str,
    steps: List[str],
    id_counter: int,
    name_to_id: Dict[str, int],
    embedding: Optional[List[float]],
    confidence: float,
) -> int:
    """Validate and store a named procedure in the procedural memory store.

    Centralises the validation + ID-counter logic shared by the LangChain and
    LlamaIndex ``VelesDBProceduralMemory.learn`` implementations.

    Args:
        procedural: The VelesDB procedural memory object (exposes ``.learn()``).
        name: Human-readable identifier for the procedure.
        steps: Ordered list of action steps.
        id_counter: Current counter value; incremented to derive the new ID.
        name_to_id: Mutable mapping updated with ``{name: new_proc_id}``.
        embedding: Optional vector representation.
        confidence: Initial confidence score in [0.0, 1.0].

    Returns:
        The new ``id_counter`` value (caller should save it back to ``self``).

    Raises:
        ValueError: If ``name`` or ``steps`` is empty, or ``confidence`` is
            not a number in ``[0.0, 1.0]`` (:func:`memory_confidence`).
    """
    confidence = memory_confidence("confidence", confidence)
    if not name:
        raise ValueError("Procedure name must not be empty")
    if not steps:
        raise ValueError("Procedure steps must not be empty")

    id_counter += 1
    proc_id = id_counter
    name_to_id[name] = proc_id
    procedural.learn(proc_id, name, steps, embedding=embedding, confidence=confidence)
    return id_counter


def format_procedural_results(results: List[Any]) -> List[Dict[str, Any]]:
    """Normalise raw procedural-recall results into a consistent dict format.

    Both the LangChain and LlamaIndex procedural memory classes receive the
    same raw result list from VelesDB and project it to the same five keys.
    This function is the single canonical implementation of that projection.

    The ``id`` is preserved so that callers can later
    :func:`reinforce <resolve_procedure_id>` a procedure by its stable
    numeric ID — the in-memory ``name → id`` map only knows procedures
    learned in the current session, so dropping the ID made reinforcement
    of recalled-but-not-locally-learned procedures impossible.

    Args:
        results: Raw result list returned by
            ``procedural.recall(embedding, top_k=..., min_confidence=...)``.
            Each element must expose ``"id"``, ``"name"``, ``"steps"``,
            ``"confidence"``, and ``"score"`` keys.

    Returns:
        List of dicts with exactly the keys ``id``, ``name``, ``steps``,
        ``confidence``, and ``score``.
    """
    return [
        {
            "id": r["id"],
            "name": r["name"],
            "steps": r["steps"],
            "confidence": r["confidence"],
            "score": r["score"],
        }
        for r in results
    ]


def resolve_procedure_id(
    name_or_id: Union[str, int],
    name_to_id: Dict[str, int],
) -> int:
    """Resolve a ``reinforce()`` argument to a numeric procedure ID.

    Accepts either a procedure name learned in the current session
    (looked up in ``name_to_id``) or a raw numeric ID — typically an
    ``"id"`` taken straight from a :func:`format_procedural_results`
    entry.  The numeric path is what makes reinforcement work across
    sessions, where the in-memory ``name_to_id`` map is empty.

    Args:
        name_or_id: Procedure name (``str``) or numeric ID (``int``).
        name_to_id: Session-local ``name → id`` mapping.

    Returns:
        The numeric procedure ID to pass to ``procedural.reinforce()``.

    Raises:
        KeyError: If ``name_or_id`` is a name that was not learned in this
            session.
        ValueError: A numeric id outside ``[0, 2**64 - 1]``
            (:func:`memory_id`).
    """
    if isinstance(name_or_id, int) and not isinstance(name_or_id, bool):
        return memory_id("name_or_id", name_or_id)
    if name_or_id not in name_to_id:
        raise KeyError(
            f"Unknown procedure '{name_or_id}'. Call learn() first, or pass "
            "the numeric 'id' from a recall() result."
        )
    return name_to_id[name_or_id]


def parse_event_entry(description: str) -> Tuple[str, str]:
    """Parse a JSON-encoded episodic event description into (role, content).

    Episodic events recorded by the chat adapters store their payload as a
    JSON object ``{"role": ..., "content": ...}``.  This is the single
    canonical parser used to project those events back into chat messages.

    Args:
        description: Raw description string stored in episodic memory.

    Returns:
        A ``(role, content)`` tuple.  ``role`` defaults to ``"human"`` when
        absent or when the description is not valid JSON; ``content`` falls
        back to the raw ``description``.
    """
    try:
        data = json.loads(description)
    except (json.JSONDecodeError, TypeError):
        return "human", description
    if not isinstance(data, dict):
        return "human", description
    return data.get("role", "human"), data.get("content", description)


def newest_event_timestamp(episodic: Any) -> int:
    """Return the newest timestamp an episodic store holds, ``0`` when empty.

    This is the value to hand to :func:`next_event_timestamp` for the first
    event written after reading the store, so that it sorts after
    everything already there.

    The store is the database's: ``episodic.recent`` cannot be scoped to
    one writer's events, so every chat or episodic memory opened on a
    database shares this clock, and an event another writer stamped in the
    future moves it there.

    Args:
        episodic: The ``episodic`` store of a ``velesdb`` agent memory.
    """
    newest = episodic.recent(limit=1)
    return newest[0]["timestamp"] if newest else 0


def open_event_clock(episodic: Any) -> int:
    """Return where the event clock of a store being opened starts.

    That is :func:`newest_event_timestamp`. A store whose newest stamp is in
    milliseconds (written by
    ``langchain-velesdb`` before its chat memory stamped in seconds) is
    reported with one ``UserWarning``: it keeps its order, since the clock
    continues its series, but its events are never old enough for
    ``AgentMemory.auto_expire`` to consolidate.

    Args:
        episodic: The ``episodic`` store of a ``velesdb`` agent memory.
    """
    last = newest_event_timestamp(episodic)
    if last >= MILLISECOND_STAMPS_FROM:
        warnings.warn(
            "This episodic store is stamped in milliseconds; new events "
            "continue its series to keep their order, and none of them is "
            "consolidated by auto_expire, which reads Unix seconds. Start a "
            "new store to get timestamps in seconds.",
            UserWarning,
            stacklevel=3,
        )
    return last


def next_event_timestamp(last: int) -> int:
    """Return the timestamp of the next episodic event, in Unix seconds.

    ``AgentMemory.auto_expire`` compares an event's timestamp with the
    current Unix second to decide which episodes are old enough to
    consolidate, so that is the unit an event is stamped in.

    The stamp is the wall clock, unless ``last`` — the previous stamp, or
    :func:`newest_event_timestamp` for the first event — has already reached it:
    then it is ``last + 1``. Each event has its own second and none sorts
    before an earlier one, at the price of a burst running ahead of the
    wall clock by one second per event until the wall clock catches up.
    """
    return max(int(time.time()), last + 1)


def chronological(events: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    """Return episodic events in chronological (oldest-first) order.

    VelesDB's ``episodic.recent()`` returns events newest-first, but when
    several events share the same one-second ``timestamp`` bucket the order
    *within* that bucket is by descending ID — a blind reverse would then
    scramble turns recorded in the same second.  Sorting explicitly on
    ``(timestamp, id)`` ascending yields a stable oldest-first timeline
    regardless of how the events were bucketed, since IDs are monotonically
    increasing in insertion order.

    Args:
        events: Events as returned by ``episodic.recent()``; each dict must
            expose ``"timestamp"`` and ``"id"`` keys.

    Returns:
        A new list ordered oldest-first by ``(timestamp, id)``.
    """
    return sorted(events, key=lambda e: (e["timestamp"], e["id"]))
