"""Graph traversal helpers shared across VelesDB Python integrations."""

from __future__ import annotations

import re
from typing import Any, Callable, Dict, List, Mapping, Optional, Tuple
from urllib.parse import quote

from velesdb_common.arguments import require_count, validate_score_threshold
from velesdb_common.numeric import U32_MAX
from velesdb_common.database import keep_database_for, open_database
from velesdb_common.security import validate_collection_name, validate_k, validate_timeout

# The retrievers' ``expansion_strategy`` names, and the traversal each one
# asks the engine for (``traverse_bfs`` / ``traverse_dfs`` natively, the
# ``strategy`` field of the REST request).
_STRATEGIES = {"breadth_first": "bfs", "depth_first": "dfs"}


def traversal_strategy(expansion_strategy: Any) -> str:
    """The engine traversal (``"bfs"`` or ``"dfs"``) an expansion strategy names.

    Raises:
        ValueError: for any other name — an option that is accepted is
            honoured, so an unknown one cannot fall back to breadth-first.
    """
    try:
        return _STRATEGIES[expansion_strategy]
    except (KeyError, TypeError):
        raise ValueError(
            f"expansion_strategy must be 'breadth_first' or 'depth_first', "
            f"got {expansion_strategy!r}"
        ) from None


#: The retrievers' arguments that one traversal mode reads and the other
#: does not, each with its default (the value that asks for nothing).
MODE_ARGUMENTS: Dict[str, Dict[str, Any]] = {
    "native": {"db_path": None, "graph_collection_name": None},
    "rest": {"server_url": "http://localhost:8080", "timeout_ms": 1000, "collection_name": None},
}


def refuse_other_mode_arguments(owner: str, mode: str, values: Mapping[str, Any]) -> None:
    """Refuse an argument of the traversal mode ``owner`` does not run.

    ``values`` holds the retriever's arguments by name; one that only the
    other mode reads, set to anything but its default, would be ignored.

    Raises:
        ValueError: naming each such argument and the mode that reads it.
    """
    other = "rest" if mode == "native" else "native"
    given = sorted(
        name
        for name, default in MODE_ARGUMENTS[other].items()
        if name in values and values[name] != default
    )
    if given:
        raise ValueError(
            f"{owner}(mode={mode!r}) does not read {', '.join(given)}: only "
            f"mode={other!r} does. Drop {'them' if len(given) > 1 else 'it'}, "
            f"or build the retriever with mode={other!r}."
        )


#: How each numeric argument of the graph retrievers is read, by name.
_RETRIEVER_NUMBERS: Dict[str, Callable[[Any], Any]] = {
    "seed_k": lambda value: validate_k(value, "seed_k"),
    "expand_k": lambda value: validate_k(value, "expand_k"),
    "max_depth": lambda value: require_count("max_depth", value, minimum=0, maximum=U32_MAX),
    "score_threshold": validate_score_threshold,
    "timeout_ms": lambda value: validate_timeout(value, "timeout_ms"),
}


def read_retriever_numbers(arguments: Mapping[str, Any]) -> Dict[str, Any]:
    """``arguments`` with each numeric argument of a graph retriever read.

    The one reading of ``seed_k``, ``expand_k``, ``max_depth``,
    ``score_threshold`` and ``timeout_ms`` for both adapters' retrievers,
    on what the caller passed — before a model coerces it, so ``True``,
    ``2.0`` and ``NaN`` are refused, not read as ``1``, ``2`` and kept.
    Every other argument is returned as it is.

    Raises:
        TypeError: a number of the wrong type, naming the argument.
        ValueError: a number out of its bounds, naming the argument
            (``velesdb_common.security.SecurityError`` for the counts and
            ``timeout_ms``).
    """
    return {
        name: _RETRIEVER_NUMBERS[name](value) if name in _RETRIEVER_NUMBERS else value
        for name, value in arguments.items()
    }


def validate_expansion(seed_k: Any, expand_k: Any, max_depth: Any) -> None:
    """Refuse the bounds of a graph expansion that mean nothing.

    The one check of both graph retrievers, at construction: ``seed_k`` and
    ``expand_k`` are result counts, ``max_depth`` a number of hops (``0``
    reaches no neighbour).

    Raises:
        ValueError: naming the argument (a negative ``max_depth``, or one
            above the engine's ``u32``, used to surface as the engine's
            ``OverflowError`` at the first retrieval).
        TypeError: ``max_depth`` is not a whole number.
    """
    read_retriever_numbers({"seed_k": seed_k, "expand_k": expand_k, "max_depth": max_depth})


def traverse_graph_native(  # pylint: disable=too-many-arguments
    graph: Any,
    source_id: int,
    *,
    max_depth: int,
    expand_k: int,
    rel_types: Optional[List[str]] = None,
    strategy: str = "bfs",
) -> List[Tuple[int, int]]:
    """Traverse a native graph collection from ``source_id``.

    The one native traversal of the LangChain and LlamaIndex graph
    retrievers; it asks for what :func:`traverse_graph_rest` asks the server.

    Args:
        graph: A ``velesdb`` graph collection.
        source_id: Starting node id.
        max_depth: Maximum traversal depth.
        expand_k: Maximum neighbours wanted (the engine is asked for twice that).
        rel_types: Relationship types to follow; none means all.
        strategy: ``"bfs"`` or ``"dfs"`` (:func:`traversal_strategy`).

    Returns:
        ``(node_id, depth)`` pairs in the engine's order.
    """
    traverse = graph.traverse_dfs if strategy == "dfs" else graph.traverse_bfs
    results = traverse(
        source_id, max_depth=max_depth, limit=expand_k * 2, rel_types=rel_types or []
    )
    return [(result["target_id"], result["depth"]) for result in results]


def parse_graph_traverse_results(response: Any) -> List[Tuple[int, int]]:
    """Parse a VelesDB REST graph traversal response into ``(target_id, depth)`` pairs.

    The body is the server's ``TraverseResponse``: ``results`` items carry
    ``target_id`` (a ``u64`` serialised as a string, so JavaScript clients do
    not lose precision), ``depth`` (hops from the source) and ``path``.
    Pairs keep the server's order.

    Args:
        response: The ``requests.Response`` object returned by the
            ``/graph/traverse`` endpoint.

    Returns:
        ``(target_id, depth)`` integer pairs from a successful response.

    Raises:
        RuntimeError: when the server answers anything but 200 — a
            traversal it refused or failed is not a node without
            neighbours — or a 200 whose body is not a traversal: not JSON
            (a proxy's HTML page), no ``results`` list, or an item whose
            ``target_id`` is not a ``u64`` (an integer, or a string of ASCII
            digits, in ``[0, 2**64)``; never a bool or a float) or whose
            ``depth`` is not a non-negative integer. The message carries the
            status and the start of the body.
    """
    if response.status_code != 200:
        body = str(getattr(response, "text", "") or "")[:200]
        raise RuntimeError(
            f"Graph traversal failed: the server answered HTTP "
            f"{response.status_code}: {body}"
        )
    try:
        body = response.json()
    except ValueError as error:  # requests' JSONDecodeError is a ValueError
        raise RuntimeError(_not_a_traversal(getattr(response, "text", ""))) from error
    results = body.get("results") if isinstance(body, dict) else None
    if not isinstance(results, list):
        raise RuntimeError(_not_a_traversal(body))
    try:
        return [(_u64(r["target_id"]), _hops(r["depth"])) for r in results]
    except (KeyError, TypeError, ValueError) as error:
        raise RuntimeError(_not_a_traversal(body)) from error


_DIGITS = re.compile(r"[0-9]+")
_U64_END = 2**64


def _u64(value: Any) -> int:
    """A node id as the server sends it: a ``u64``, as an integer or digits."""
    if isinstance(value, str) and _DIGITS.fullmatch(value):
        value = int(value)
    if type(value) is not int or not 0 <= value < _U64_END:  # bool is not an id
        raise ValueError(f"not a node id: {value!r}")
    return value


def _hops(value: Any) -> int:
    """A traversal depth: a non-negative integer, never a bool or a float."""
    if type(value) is not int or value < 0:
        raise ValueError(f"not a depth: {value!r}")
    return value


def _not_a_traversal(body: Any) -> str:
    """The message of a 200 answer that holds no traversal."""
    return (
        "Graph traversal failed: the server answered HTTP 200 with a body that is "
        f"not a traversal response (a 'results' list of target_id/depth): {str(body)[:200]}"
    )


def parse_graph_traverse_response(response: Any) -> List[int]:
    """Parse a VelesDB REST graph traversal HTTP response into neighbour IDs.

    The ids of :func:`parse_graph_traverse_results`, without their depth.

    Args:
        response: The ``requests.Response`` object returned by the
            ``/graph/traverse`` endpoint.

    Returns:
        List of integer ``target_id`` values from a successful response.

    Raises:
        RuntimeError: as :func:`parse_graph_traverse_results` does.
    """
    return [target_id for target_id, _depth in parse_graph_traverse_results(response)]


def build_graph_rest_payload(
    source_id: int,
    max_depth: int,
    expand_k: int,
    rel_types: List[str],
    strategy: str = "bfs",
) -> dict:
    """Build the JSON payload for a VelesDB REST graph traversal request.

    Shared by both the LangChain and LlamaIndex graph retrievers.

    Args:
        source_id: Starting node ID for the traversal.
        max_depth: Maximum traversal depth.
        expand_k: Maximum neighbours to request (limit = expand_k * 2).
        rel_types: Relationship type filters (empty list means all types).
        strategy: ``"bfs"`` or ``"dfs"``, as the server reads it.

    Returns:
        Dict suitable for ``requests.post(..., json=payload)``.
    """
    return {
        "source": source_id,
        "strategy": strategy,
        "max_depth": max_depth,
        "limit": expand_k * 2,
        "rel_types": rel_types,
    }


def _requests() -> Any:
    """The ``requests`` module, which only REST traversal needs."""
    try:
        import requests
    except ImportError as exc:
        raise ImportError(
            "Graph traversal over REST needs the 'requests' package: "
            "pip install 'velesdb-common[rest]'"
        ) from exc
    return requests


def traverse_graph_rest(  # pylint: disable=too-many-arguments
    server_url: str,
    collection_name: str,
    source_id: int,
    *,
    max_depth: int,
    expand_k: int,
    rel_types: Optional[List[str]] = None,
    timeout_ms: int = 1000,
    strategy: str = "bfs",
) -> List[Tuple[int, int]]:
    """Traverse a collection's graph through velesdb-server.

    The one REST traversal of the LangChain and LlamaIndex graph retrievers.

    Args:
        server_url: Base URL of the server.
        collection_name: The collection whose graph is traversed. Validated,
            then quoted as one path segment: it cannot reach another route.
        source_id: Starting node id.
        max_depth: Maximum traversal depth.
        expand_k: Maximum neighbours wanted (the request asks for twice that).
        rel_types: Relationship types to follow; none means all.
        timeout_ms: Request timeout in milliseconds.
        strategy: ``"bfs"`` or ``"dfs"``.

    Returns:
        ``(node_id, depth)`` pairs in the server's order.

    Raises:
        SecurityError: If ``collection_name`` is not a collection name.
        ImportError: If ``requests`` is not installed; names the extra.
        RuntimeError: If the server answers anything but 200, or a 200
            that is not a traversal (see :func:`parse_graph_traverse_results`).
        requests.exceptions.RequestException: Network failures, timeouts.
    """
    segment = quote(validate_collection_name(collection_name), safe="")
    payload = build_graph_rest_payload(
        source_id, max_depth, expand_k, rel_types or [], strategy=strategy
    )
    response = _requests().post(
        f"{server_url}/collections/{segment}/graph/traverse",
        json=payload,
        timeout=timeout_ms / 1000.0,
    )
    return parse_graph_traverse_results(response)


def is_timeout_exception(exc: Exception) -> bool:
    """Return True if *exc* represents a network or operation timeout.

    Checks for ``requests.exceptions.Timeout`` (when *requests* is
    installed) and the stdlib ``TimeoutError``.

    Args:
        exc: The exception to inspect.

    Returns:
        True if the exception is a timeout, False otherwise.
    """
    try:
        import requests

        if isinstance(exc, requests.exceptions.Timeout):
            return True
    except ImportError:
        # requests is an optional dependency
        pass
    return isinstance(exc, TimeoutError)


def open_native_graph(
    db_path: str, collection_name: str, config: Any = None
) -> Any:
    """Open a native VelesDB graph collection.

    Shared implementation for both integrations.

    Note:
        The database is opened through :func:`velesdb_common.database.open_database`:
        a store already open on ``db_path`` in this process shares its
        handle, and the handle stays open for as long as the returned
        collection is reachable. Callers do not need to retain a separate
        ``Database`` handle.

    Args:
        db_path: Filesystem path to the VelesDB database directory.
        collection_name: Name of the graph collection to open.
        config: Optional ``velesdb.VelesConfigOptions`` engine
            configuration, forwarded verbatim to ``velesdb.Database`` at
            open time.  ``None`` (default) opens the database exactly as
            before.

    Returns:
        PyGraphCollection instance.

    Raises:
        ImportError: If the *velesdb* package is not installed; a binding
            that is installed and fails to load raises its own error.
        ValueError: If the graph collection cannot be found.
    """
    db = open_database(db_path, config)
    graph = db.get_graph_collection(collection_name)
    if graph is None:
        raise ValueError(
            f"Graph collection '{collection_name}' not found in database "
            f"at '{db_path}'"
        )
    return keep_database_for(graph, db)
