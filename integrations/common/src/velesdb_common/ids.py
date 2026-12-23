"""ID generation utilities shared across VelesDB Python integrations.

.. note::
   **Interop boundary (VelesDB issue #1542).** :func:`stable_hash_id`'s
   default algorithm (SHA-256) does **not** produce the same ``u64`` as
   ``velesdb_core::hash_id`` — VelesDB core's canonical, documented as
   "the single authoritative source" string→u64 hash (FNV-1a) — or as
   ``velesdb-migrate``'s FNV-1a fallback for non-numeric IDs. The same
   logical string therefore maps to a *different* point ID depending on
   whether it entered VelesDB through this package (LangChain, LlamaIndex,
   Haystack) or through core / ``velesdb-migrate``. This is intentional and
   preserved as the default: changing the default here to FNV-1a would
   change the ``u64`` derived from every existing string ID, silently
   orphaning any data already stored through these integrations. Callers
   who need interop with core/``velesdb-migrate``'s IDs for the *same*
   string can opt in with ``stable_hash_id(value, algorithm="fnv1a")`` — see
   that function's docstring for what changes. Full details, including the
   third numeric-preserving semantics used by ``velesdb-migrate``, are in
   ``docs/reference/KNOWN_LIMITATIONS.md`` #12 in the VelesDB repository.
"""

from __future__ import annotations

import hashlib
import re
import secrets
import time
from typing import Any, Mapping, Union

from velesdb_common._binding import binding_names

# velesdb-core's canonical string -> u64 derivation, through the binding.
# This package keeps no copy of it.
(_core_hash_id,) = binding_names("hash_id")


#: Largest point id VelesDB stores (``u64::MAX``).
U64_MAX = 2**64 - 1

# The one spelling of an integer: ASCII digits, no sign, no padding.
_CANONICAL_DECIMAL = re.compile(r"0|[1-9][0-9]*")


def point_id(external_id: Union[str, int]) -> int:
    """The VelesDB point id a caller's document id is stored under.

    The one rule of every integration: a store inserts, reads and deletes a
    document under it, and a graph loader or retriever names a node by it,
    so the same id is the same point whichever package wrote it.

    - An integer that is a ``u64`` is that point.
    - A string that is the *canonical* decimal of a ``u64`` — ASCII digits,
      no sign, no leading zero, no whitespace — is the integer it writes:
      ``"42"`` is point 42, the point a REST client or the binding calls 42.
    - Any other string is hashed (:func:`stable_hash_id`, SHA-256):
      ``"007"``, ``" 7 "``, ``"+7"``, ``"-1"``, a non-ASCII digit, one past
      ``u64::MAX``. Two spellings are two documents; none is read as
      another's integer.

    A hashed id can equal the integer a canonical string names; that is the
    collision every hashed 63-bit id space has, not one this rule adds.

    Raises:
        TypeError: for a value that is neither a string nor an integer —
            ``bool``, ``float`` and ``bytes`` included.
        ValueError: for an integer that is not a ``u64``.
    """
    if isinstance(external_id, bool) or not isinstance(external_id, (str, int)):
        raise TypeError(
            "A point id is a string or an integer, got "
            f"{type(external_id).__name__}: {external_id!r}"
        )
    if isinstance(external_id, int):
        if 0 <= external_id <= U64_MAX:
            return external_id
        raise ValueError(f"An integer point id must be a u64 (0..{U64_MAX}), got {external_id}")
    if _CANONICAL_DECIMAL.fullmatch(external_id) and int(external_id) <= U64_MAX:
        return int(external_id)
    return stable_hash_id(external_id)


def make_initial_id_counter() -> int:
    """Generate an initial counter value for ID generation.

    Uses the current millisecond timestamp plus a cryptographically secure
    random offset to prevent collisions between concurrent instances or
    process restarts.

    Returns:
        A positive integer suitable as an ID counter seed.
    """
    return int(time.time() * 1000) + secrets.randbelow(9_000_000) + 1_000_000


def stable_hash_id(value: str, *, algorithm: str = "sha256") -> int:
    """Generate a stable numeric ID from a string.

    Python's ``hash()`` is non-deterministic across processes, so this
    function uses an explicit, versioned algorithm for consistent IDs
    across runs.

    Args:
        value: String to hash.
        algorithm: Which hash to use — ``"sha256"`` (default, unchanged) or
            ``"fnv1a"`` (opt-in). See the "Interop boundary" note in this
            module's docstring before switching: the two algorithms produce
            *different* IDs for the same string, so changing the algorithm
            for a store with pre-existing data orphans it (the old IDs are
            no longer derivable from the source strings).

            - ``"sha256"``: SHA-256 of the UTF-8 string, top 8 bytes with
              the sign bit cleared. Positive 63-bit integer ID. This is the
              historical default every VelesDB Python integration has always
              used; existing stores depend on it staying the default.
            - ``"fnv1a"``: ``velesdb.hash_id``, which *is*
              ``velesdb_core::hash_id`` (FNV-1a 64-bit over the UTF-8 bytes,
              also ``velesdb-migrate``'s non-numeric fallback). Full unsigned
              64-bit integer ID (bit 63 may be set). Use this when a string ID
              must agree with the ID core or ``velesdb-migrate`` would derive
              for the same string — e.g. correlating a document ingested via
              LangChain/LlamaIndex/Haystack with the same document migrated
              via ``velesdb-migrate``.

    Returns:
        A deterministic non-negative integer ID; see `algorithm` above for
        the exact range per algorithm.

    Raises:
        ValueError: if `algorithm` is not ``"sha256"`` or ``"fnv1a"``.
    """
    if algorithm == "sha256":
        hash_bytes = hashlib.sha256(value.encode("utf-8")).digest()
        # Use 8 bytes (64 bits) and clear the sign bit to stay in positive i64 range.
        return int.from_bytes(hash_bytes[:8], byteorder="big") & 0x7FFFFFFFFFFFFFFF
    if algorithm == "fnv1a":
        return _core_hash_id(value)
    raise ValueError(f"Unknown stable_hash_id algorithm: {algorithm!r} (expected 'sha256' or 'fnv1a')")


def stored_id(point: Mapping[str, Any], field: str) -> str:
    """The document or node id a stored point stands for.

    The one rule of every read: the payload's ``field`` (``node_id``,
    ``_doc_id``), which every point a store writes carries; else the decimal
    of the point id — a point written by another path (the binding's
    ``upsert``, a REST client, a migration) — the string :func:`point_id`
    reads back as that same point, so a delete or a rewrite by that id
    reaches it.
    """
    payload = point.get("payload") or {}
    found = payload.get(field)
    return str(point["id"]) if found is None else str(found)


def refuse_filtered_ids_without_field(collection: Any, field: str) -> None:
    """Refuse a filter that selects by id where a point carries no ``field``.

    :func:`stored_id` reads such a point under its point id, and a lookup or
    a delete by ids reaches it through :func:`point_id`. A filter cannot:
    the engine's filter reads payload fields and has no point-id field, so a
    filter on ``field`` would answer "nothing" for that id, or select it
    under "differs". The selection is refused rather than answered wrong.

    Args:
        collection: The stored collection (``scroll_batch`` is read).
        field: The payload field the store keeps its ids in.

    Raises:
        ValueError: The collection holds a point without ``field``.
    """
    missing = {"condition": {"type": "is_null", "field": field}}
    points, _cursor = collection.scroll_batch(None, 1, missing)
    if points:
        raise ValueError(
            f"Point {points[0]['id']} of this collection carries no '{field}' field "
            "(it was written outside the store): it is read under its point id, "
            f"and a filter on '{field}' cannot select it — the engine's filter has "
            "no point-id field. Select such points by id alone, or rewrite them "
            "through the store."
        )
