"""VelesDB Agent Memory integration for LlamaIndex.

Provides semantic, episodic, and procedural memory for AI agent workflows.

Each class wraps one of the three VelesDB AgentMemory subsystems and
exposes a lightweight, LlamaIndex-friendly API:

- :class:`VelesDBSemanticMemory`  — long-term knowledge facts
- :class:`VelesDBEpisodicMemory`  — timestamped event timeline
- :class:`VelesDBProceduralMemory` — learned step sequences
"""

from __future__ import annotations

import json
import logging
from typing import Any, Dict, List, Optional, Tuple, Union

import velesdb

from llamaindex_velesdb._common import make_initial_id_counter
from velesdb_common.database import open_agent_memory
from velesdb_common.memory import (
    chronological,
    format_procedural_results,
    memory_confidence,
    memory_count,
    memory_id,
    parse_event_entry,
    refuse_unkept_metadata,
    resolve_procedure_id,
    store_procedure,
)

logger = logging.getLogger(__name__)


class _VelesDBMemoryBase:
    """Internal base providing common VelesDB database + memory initialisation.

    Shared by all three LlamaIndex memory classes to avoid repeating the
    ``db_path`` validation and ``agent_memory`` setup in every ``__init__``.
    """

    def __init__(
        self,
        db_path: str,
        dimension: int = 384,
        config: Optional[velesdb.VelesConfigOptions] = None,
    ) -> None:
        if not db_path:
            raise ValueError("db_path must not be empty")
        # One agent memory, and one event clock, per database: every memory
        # on ``db_path`` reads and stamps the same episodic store.
        self._shared = open_agent_memory(db_path, dimension=dimension, config=config)
        self._db = self._shared.database
        self._dimension = dimension
        self._memory = self._shared.memory


class _EventClock:
    """The timestamps of a memory that writes episodic events.

    One clock for the chat memory and the episodic memory, which write the
    same store: Unix seconds, one second per event at least, starting at
    the newest stamp the store holds (see
    :func:`velesdb_common.next_event_timestamp`).
    """

    _shared: Any

    def _open_clock(self) -> None:
        """Start the database's clock after what the store holds."""
        self._shared.open_clock()

    def _restart_clock(self) -> None:
        """Start the database's clock again from what the store holds now."""
        self._shared.restart_clock()

    def _next_timestamp(self) -> int:
        """Return the stamp of the next event from the database's clock."""
        return self._shared.next_timestamp()


class VelesDBSemanticMemory(_VelesDBMemoryBase):
    """Semantic memory backed by VelesDB for LlamaIndex agent workflows.

    Stores named knowledge facts with embedding vectors and retrieves them
    by vector similarity.

    Args:
        db_path: Path to VelesDB database directory.
        dimension: Embedding dimension (default: 384).
        config: Optional :class:`velesdb.VelesConfigOptions` engine
            configuration, forwarded verbatim to ``velesdb.Database``.
            ``None`` (default) opens the database exactly as before.

    Example:
        >>> memory = VelesDBSemanticMemory(db_path="./data", dimension=768)
        >>> memory.add_fact(1, "Paris is the capital of France", embedding)
        >>> results = memory.query(query_embedding, top_k=3)
    """

    def add_fact(
        self,
        fact_id: int,
        text: str,
        embedding: List[float],
        metadata: Optional[Dict[str, Any]] = None,
    ) -> None:
        """Store a knowledge fact with its embedding.

        Args:
            fact_id: Unique numeric identifier for the fact.
            text: Text content of the knowledge.
            embedding: Vector representation matching the configured dimension.
            metadata: ``None`` or ``{}``. The engine keeps a fact's id, text
                and embedding and no metadata, so any other value is
                refused rather than dropped.

        Raises:
            ValueError: If ``metadata`` is given (see above), or ``text`` or
                ``embedding`` is empty, or ``fact_id`` is outside
                ``[0, 2**64 - 1]``.
            TypeError: ``fact_id`` is not a whole number (a ``bool`` is not
                one).
        """
        refuse_unkept_metadata(
            "VelesDBSemanticMemory.add_fact", "a fact's id, text and embedding", metadata
        )
        fact_id = memory_id("fact_id", fact_id)
        if not text:
            raise ValueError("text must not be empty")
        if not embedding:
            raise ValueError("embedding must not be empty")
        self._memory.semantic.store(fact_id, text, embedding)

    def query(
        self,
        embedding: List[float],
        top_k: int = 5,
    ) -> List[Dict[str, Any]]:
        """Retrieve facts by vector similarity.

        Args:
            embedding: Query vector matching the configured dimension.
            top_k: Maximum number of results to return.

        Returns:
            List of dicts with ``id``, ``content``, and ``score`` keys.

        Raises:
            ValueError: If ``top_k`` is not a whole number of at least 1
                (``min_confidence`` of procedures: not a number in
                ``[0.0, 1.0]``), or ``embedding`` is empty.
        """
        top_k = memory_count("top_k", top_k)
        if not embedding:
            raise ValueError("embedding must not be empty")
        return self._memory.semantic.query(embedding, top_k=top_k)

    def clear(self) -> None:
        """Keep the stored facts: the memory is the database's, shared.

        Nothing is deleted and nothing in the process is reset; kept for the
        memory classes' common interface.
        """


class VelesDBEpisodicMemory(_EventClock, _VelesDBMemoryBase):
    """Episodic memory backed by VelesDB for LlamaIndex agent workflows.

    Records timestamped events and retrieves them by recency or embedding
    similarity.

    An event is stamped in Unix seconds, the unit ``auto_expire`` reads.
    Each event gets its own second and none is stamped before the newest
    event of the database's episodic store, so a burst runs ahead of the
    wall clock by one second per event until the wall clock catches up.

    Args:
        db_path: Path to VelesDB database directory.
        dimension: Embedding dimension (default: 384).
        config: Optional :class:`velesdb.VelesConfigOptions` engine
            configuration, forwarded verbatim to ``velesdb.Database``.
            ``None`` (default) opens the database exactly as before.

    Example:
        >>> memory = VelesDBEpisodicMemory(db_path="./data")
        >>> memory.record_event("user_message", {"text": "Hello"}, embedding)
        >>> recent = memory.recall(query_embedding, top_k=5)
    """

    def __init__(
        self,
        db_path: str,
        dimension: int = 384,
        config: Optional[velesdb.VelesConfigOptions] = None,
    ) -> None:
        super().__init__(db_path, dimension, config)
        self._event_counter = make_initial_id_counter()
        self._open_clock()

    def record_event(
        self,
        event_type: str,
        data: Dict[str, Any],
        embedding: List[float],
        metadata: Optional[Dict[str, Any]] = None,
    ) -> int:
        """Record a new event in episodic memory.

        Args:
            event_type: Category label for the event (e.g. ``"user_message"``).
            data: Arbitrary data payload serialised into the description.
            embedding: Vector representation for similarity recall.
            metadata: Optional dict stored with the event, under
                ``"metadata"`` in its JSON description beside ``"type"``
                and ``"data"``. Omitted from the description when ``None``.

        Returns:
            Numeric event ID assigned to the stored event.

        Raises:
            ValueError: If ``event_type`` is empty, ``embedding`` is empty,
                or ``metadata`` is given and is not a dict.
        """
        if not event_type:
            raise ValueError("event_type must not be empty")
        if not embedding:
            raise ValueError("embedding must not be empty")
        entry: Dict[str, Any] = {"type": event_type, "data": data}
        if metadata is not None:
            if not isinstance(metadata, dict):
                raise ValueError(
                    f"metadata must be a dict, got {type(metadata).__name__}"
                )
            entry["metadata"] = metadata

        self._event_counter += 1
        event_id = self._event_counter
        description = json.dumps(entry)
        self._memory.episodic.record(
            event_id,
            description,
            self._next_timestamp(),
            embedding=embedding,
        )
        return event_id

    def recall(
        self,
        embedding: List[float],
        top_k: int = 5,
    ) -> List[Dict[str, Any]]:
        """Recall events similar to the given embedding.

        Args:
            embedding: Query vector.
            top_k: Maximum number of results to return.

        Returns:
            List of dicts with ``id``, ``description``, ``timestamp``,
            and ``score`` keys.

        Raises:
            ValueError: If ``top_k`` is not a whole number of at least 1
                (``min_confidence`` of procedures: not a number in
                ``[0.0, 1.0]``), or ``embedding`` is empty.
        """
        top_k = memory_count("top_k", top_k)
        if not embedding:
            raise ValueError("embedding must not be empty")
        return self._memory.episodic.recall_similar(embedding, top_k=top_k)

    def recent(self, limit: int = 20) -> List[Dict[str, Any]]:
        """Return the most recent events in chronological (oldest-first) order.

        VelesDB returns recent events newest-first; this method reverses
        them so the result reads as a forward timeline — the natural order
        for replaying a sequence of events or a conversation.

        Args:
            limit: Maximum number of events to return.

        Returns:
            List of dicts with ``id``, ``description``, and ``timestamp``
            keys, ordered oldest-first.

        Raises:
            ValueError: If ``limit`` is not a whole number of at least 1.
        """
        limit = memory_count("limit", limit)
        return chronological(self._memory.episodic.recent(limit=limit))

    def clear(self) -> None:
        """Reset the event counter.

        The underlying VelesDB collection is not deleted; only the
        in-process state is reset. The clock starts again at the newest
        stored event, so the next one still sorts after it.
        """
        self._event_counter = make_initial_id_counter()
        self._restart_clock()


def _turn_text(side: str, mapping: Dict[str, Any], keys: Tuple[str, ...]) -> Any:
    """The one value of ``mapping``, which must sit under one of ``keys``.

    A turn under another key, or with keys this memory would not read, is
    refused rather than stored empty or in part.
    """
    if len(mapping) == 1 and next(iter(mapping)) in keys:
        return next(iter(mapping.values()))
    raise ValueError(
        f"save_context: {side} must carry exactly one of "
        f"{', '.join(repr(key) for key in keys)}; got keys {sorted(mapping)}"
    )


def _role_label(role: str, human_prefix: str, ai_prefix: str) -> str:
    """Map a stored event role to its display prefix."""
    return human_prefix if role == "human" else ai_prefix


class VelesDBChatMemory(_EventClock, _VelesDBMemoryBase):
    """Chat-history memory backed by VelesDB episodic storage for LlamaIndex.

    Parity counterpart to ``langchain_velesdb.VelesDBChatMemory``: each
    conversation turn is stored as two timestamped episodic events
    (human + AI) and replayed in chronological order.

    Messages are recorded WITHOUT embeddings — conversation turns are
    retrieved by recency, not by vector similarity, so no embedding model
    is required.

    A message is stamped in Unix seconds, the unit ``auto_expire`` reads.
    Each message gets its own second and none is stamped before the newest
    event of the database's episodic store: a memory reopened or cleared
    continues after the turns already stored, and a burst runs ahead of the
    wall clock by one second per message until the wall clock catches up.
    The store is the database's, not this chat's — give each conversation
    its own ``db_path``.

    Args:
        db_path: Path to VelesDB database directory.
        dimension: Embedding dimension of the underlying store (default: 384).
        human_prefix: Prefix used for human turns in the string view.
        ai_prefix: Prefix used for AI turns in the string view.
        config: Optional :class:`velesdb.VelesConfigOptions` engine
            configuration, forwarded verbatim to ``velesdb.Database``.
            ``None`` (default) opens the database exactly as before.

    Example:
        >>> memory = VelesDBChatMemory(db_path="./chat")
        >>> memory.save_context({"input": "Hi"}, {"output": "Hello!"})
        >>> memory.load_memory_variables({})
        {'history': 'Human: Hi\\nAI: Hello!'}
    """

    def __init__(
        self,
        db_path: str,
        dimension: int = 384,
        human_prefix: str = "Human",
        ai_prefix: str = "AI",
        config: Optional[velesdb.VelesConfigOptions] = None,
    ) -> None:
        super().__init__(db_path, dimension, config)
        self._human_prefix = human_prefix
        self._ai_prefix = ai_prefix
        self._message_counter = make_initial_id_counter()
        self._open_clock()

    def _record_turn(self, role: str, content: str) -> None:
        """Record one chat message as an episodic event."""
        self._message_counter += 1
        description = json.dumps({"role": role, "content": content})
        self._memory.episodic.record(
            self._message_counter, description, self._next_timestamp()
        )

    def save_context(
        self,
        inputs: Dict[str, Any],
        outputs: Dict[str, Any],
    ) -> None:
        """Persist one human/AI conversation turn.

        Args:
            inputs: Dict carrying the user message under ``"input"`` (or
                ``"human_input"``), and nothing else.
            outputs: Dict carrying the AI reply under ``"output"`` (or
                ``"response"``), and nothing else.

        Raises:
            ValueError: If either dict does not carry exactly one of its
                keys — nothing is stored then.
        """
        human = _turn_text("inputs", inputs, ("input", "human_input"))
        ai = _turn_text("outputs", outputs, ("output", "response"))
        self._record_turn("human", human)
        self._record_turn("ai", ai)

    def load_history(self, limit: int = 20) -> List[Any]:
        """Return chat history as LlamaIndex ``ChatMessage`` objects.

        Args:
            limit: Maximum number of messages to return (oldest-first).

        Returns:
            Chronologically ordered list of ``ChatMessage`` objects.

        Raises:
            ValueError: If ``limit`` is not a whole number of at least 1.
        """
        limit = memory_count("limit", limit)
        events = chronological(self._memory.episodic.recent(limit=limit))
        return [self._event_to_message(e) for e in events]

    def load_memory_variables(self, inputs: Dict[str, Any]) -> Dict[str, str]:
        """Return chat history as a single formatted string.

        Mirrors the LangChain adapter's default (string) view.

        Args:
            inputs: Unused; accepted for interface parity.

        Returns:
            ``{"history": "<prefix>: <content>\\n..."}`` oldest-first.
        """
        events = chronological(self._memory.episodic.recent(limit=20))
        lines = [self._event_to_line(e) for e in events]
        return {"history": "\n".join(lines)}

    def _event_to_line(self, event: Dict[str, Any]) -> str:
        """Format one stored event as a ``Prefix: content`` line."""
        role, content = parse_event_entry(event["description"])
        return f"{_role_label(role, self._human_prefix, self._ai_prefix)}: {content}"

    def _event_to_message(self, event: Dict[str, Any]) -> Any:
        """Convert one stored event into a LlamaIndex ``ChatMessage``."""
        from llama_index.core.base.llms.types import ChatMessage, MessageRole

        role, content = parse_event_entry(event["description"])
        msg_role = MessageRole.USER if role == "human" else MessageRole.ASSISTANT
        return ChatMessage(role=msg_role, content=content)

    def clear(self) -> None:
        """Reset the in-process message counter.

        Only the in-process ID counter is reset; stored messages in the
        VelesDB episodic collection are NOT deleted, and the clock starts
        again at the newest of them, so the next turn still sorts last.
        """
        self._message_counter = make_initial_id_counter()
        self._restart_clock()


class VelesDBProceduralMemory(_VelesDBMemoryBase):
    """Procedural memory backed by VelesDB for LlamaIndex agent workflows.

    Stores named procedures (ordered step sequences) with confidence
    scoring.  Procedures are recalled by embedding similarity and can be
    reinforced through success/failure feedback.

    Args:
        db_path: Path to VelesDB database directory.
        dimension: Embedding dimension (default: 384).
        config: Optional :class:`velesdb.VelesConfigOptions` engine
            configuration, forwarded verbatim to ``velesdb.Database``.
            ``None`` (default) opens the database exactly as before.

    Example:
        >>> memory = VelesDBProceduralMemory(db_path="./data", dimension=384)
        >>> memory.learn("deploy_app", ["build", "test", "deploy"],
        ...              embedding=my_embedding)
        >>> results = memory.recall(query_embedding, top_k=3)
        >>> memory.reinforce("deploy_app", success=True)
    """

    def __init__(
        self,
        db_path: str,
        dimension: int = 384,
        config: Optional[velesdb.VelesConfigOptions] = None,
    ) -> None:
        super().__init__(db_path, dimension, config)
        self._name_to_id: Dict[str, int] = {}
        self._id_counter = make_initial_id_counter()

    def learn(
        self,
        name: str,
        steps: List[str],
        metadata: Optional[Dict[str, Any]] = None,
        embedding: Optional[List[float]] = None,
        confidence: float = 0.5,
    ) -> None:
        """Store a procedure under the given name.

        Args:
            name: Human-readable identifier for the procedure.
            steps: Ordered list of action steps.
            metadata: ``None`` or ``{}``. The engine keeps a procedure's
                name, steps, embedding and confidence and no metadata, so
                any other value is refused rather than dropped.
            embedding: Optional vector representation for similarity recall.
            confidence: Initial confidence in [0.0, 1.0] (default: 0.5).

        Raises:
            ValueError: If ``metadata`` is given (see above), or ``name`` or
                ``steps`` is empty.
        """
        refuse_unkept_metadata(
            "VelesDBProceduralMemory.learn",
            "a procedure's name, steps, embedding and confidence",
            metadata,
        )
        self._id_counter = store_procedure(
            self._memory.procedural,
            name,
            steps,
            self._id_counter,
            self._name_to_id,
            embedding,
            confidence,
        )

    def recall(
        self,
        embedding: List[float],
        top_k: int = 5,
        min_confidence: float = 0.0,
    ) -> List[Dict[str, Any]]:
        """Recall procedures similar to the given embedding.

        Args:
            embedding: Query vector.
            top_k: Maximum number of results to return.
            min_confidence: Minimum confidence threshold for results.

        Returns:
            List of dicts with ``id``, ``name``, ``steps``, ``confidence``,
            and ``score`` keys.  The ``id`` can be passed to
            :meth:`reinforce` to reinforce a recalled procedure that was
            not learned in the current session.

        Raises:
            ValueError: If ``top_k`` is not a whole number of at least 1
                (``min_confidence`` of procedures: not a number in
                ``[0.0, 1.0]``), or ``embedding`` is empty.
        """
        top_k = memory_count("top_k", top_k)
        min_confidence = memory_confidence("min_confidence", min_confidence)
        if not embedding:
            raise ValueError("embedding must not be empty")

        results = self._memory.procedural.recall(
            embedding,
            top_k=top_k,
            min_confidence=min_confidence,
        )
        return format_procedural_results(results)

    def reinforce(self, name_or_id: Union[str, int], success: bool = True) -> None:
        """Reinforce or weaken a stored procedure.

        Accepts either a procedure ``name`` learned in the current session
        or a numeric ``id`` taken from a :meth:`recall` result.  The numeric
        form is what lets you reinforce procedures across sessions, where the
        in-memory name→ID registry is empty.

        Args:
            name_or_id: Name (``str``) or numeric ``id`` (``int``) of the
                procedure to update.
            success: ``True`` increases confidence; ``False`` decreases it.

        Raises:
            KeyError: If a ``name`` was not learned in this session.
        """
        proc_id = resolve_procedure_id(name_or_id, self._name_to_id)
        self._memory.procedural.reinforce(proc_id, success)

    def clear(self) -> None:
        """Reset the in-session procedure registry.

        Clears the name→ID mapping so previously learned names are no
        longer tracked for reinforcement.  The underlying VelesDB data
        is not deleted.
        """
        self._name_to_id = {}
        self._id_counter = make_initial_id_counter()
