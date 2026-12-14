"""Security utilities shared across all VelesDB Python integrations.

Provides input validation, sanitisation, and security constants used by both
the ``langchain_velesdb`` and ``llamaindex_velesdb`` packages.

All public names are re-exported from ``velesdb_common`` for convenience.
"""

from __future__ import annotations

import os
import re
from typing import Any, Optional

from velesdb_common._binding import binding_names
from velesdb_common.numeric import integer, real

# ---------------------------------------------------------------------------
# Security constants
# ---------------------------------------------------------------------------

MAX_QUERY_LENGTH = 10_000        # Max characters for VelesQL queries
MAX_TEXT_LENGTH = 1_000_000      # Max characters per document (1 MB)
MAX_BATCH_SIZE = 10_000          # Max documents per batch operation
MAX_K_VALUE = 10_000             # Max top_k for search
MAX_DIMENSION = 65_536           # Max vector dimension (reasonable for any model)
MIN_DIMENSION = 1
MAX_PATH_LENGTH = 4096           # Max path length

# Canonical metric / storage-mode / filter condition names, and the search
# quality grammar: velesdb-core's, read through the binding
# (``DISTANCE_METRICS`` / ``STORAGE_MODES`` / ``CONDITION_TYPES`` /
# ``validate_search_quality``). This package keeps no copy of any of them.
(
    _DISTANCE_METRICS,
    _STORAGE_MODES,
    _CONDITION_TYPES,
    _core_validate_search_quality,
    _core_metric_normalize,
) = binding_names(
    "DISTANCE_METRICS",
    "STORAGE_MODES",
    "CONDITION_TYPES",
    "validate_search_quality",
    "metric_normalize",
)
ALLOWED_METRICS = frozenset(_DISTANCE_METRICS)
ALLOWED_STORAGE_MODES = frozenset(_STORAGE_MODES)
ALLOWED_CONDITION_TYPES = frozenset(_CONDITION_TYPES)
# Aliases accepted by the Rust core via ``from_str_with_aliases()``.
# Maps alias → canonical name (same set of aliases as Rust).
STORAGE_MODE_ALIASES: dict[str, str] = {
    "f32": "full",
    "int8": "sq8",
    "bit": "binary",
    "product_quantization": "pq",
    "product-quantization": "pq",
}
MAX_SPARSE_VECTOR_SIZE = 100_000  # Max entries in a sparse vector
DEFAULT_TIMEOUT_MS = 30_000      # 30 seconds maximum timeout


class SecurityError(ValueError):
    """Raised when a security validation fails."""


# ---------------------------------------------------------------------------
# Path validation
# ---------------------------------------------------------------------------

def validate_path(path: str) -> str:
    """Validate and normalise a filesystem path.

    Prevents path traversal attacks and validates path safety.

    Args:
        path: The path to validate.

    Returns:
        Normalised absolute path.

    Raises:
        SecurityError: If path is invalid or potentially malicious.
    """
    if not path:
        raise SecurityError("Path cannot be empty")

    if len(path) > MAX_PATH_LENGTH:
        raise SecurityError(f"Path exceeds maximum length of {MAX_PATH_LENGTH}")

    # Check for null bytes (path injection) before normalising
    if "\x00" in path:
        raise SecurityError("Path contains null bytes")

    # Check for suspicious patterns
    suspicious_patterns = [
        r"\.\.[/\\]",  # Parent directory traversal
        r"^[/\\]{2}",  # UNC paths (network shares)
    ]
    for pattern in suspicious_patterns:
        if re.search(pattern, path):
            raise SecurityError("Suspicious path pattern detected")

    # Normalise the path
    try:
        normalized = os.path.normpath(path)
        abs_path = os.path.abspath(normalized)
    except (ValueError, OSError) as exc:
        raise SecurityError(f"Invalid path: {exc}") from exc

    return abs_path


# ---------------------------------------------------------------------------
# Numeric / range validators
# ---------------------------------------------------------------------------

def validate_dimension(dimension: int, name: str = "Dimension") -> int:
    """Validate vector dimension.

    Args:
        dimension: Vector dimension to validate.
        name: The argument's name, for the message (a store's
            ``embedding_dim``, a memory's ``dimension``).

    Returns:
        Validated dimension.

    Raises:
        SecurityError: If dimension is out of valid range.
    """
    dimension = integer(name, dimension, wrong_type=SecurityError)
    if dimension < MIN_DIMENSION:
        raise SecurityError(f"{name} must be at least {MIN_DIMENSION}, got {dimension}")
    if dimension > MAX_DIMENSION:
        raise SecurityError(f"{name} exceeds maximum of {MAX_DIMENSION}, got {dimension}")
    return dimension


def validate_k(k: int, param_name: str = "k") -> int:
    """Validate top-k parameter.

    Args:
        k: Number of results to return.
        param_name: Parameter name for error messages.

    Returns:
        Validated k value.

    Raises:
        SecurityError: If k is invalid.
    """
    k = integer(param_name, k, wrong_type=SecurityError)
    if k < 1:
        raise SecurityError(f"{param_name} must be at least 1")
    if k > MAX_K_VALUE:
        raise SecurityError(f"{param_name} exceeds maximum of {MAX_K_VALUE}")
    return k


def validate_batch_size(size: int) -> int:
    """Validate batch operation size.

    Args:
        size: Number of items in batch.

    Returns:
        Validated size.

    Raises:
        SecurityError: If size is negative or exceeds limit.
    """
    size = integer("Batch size", size, wrong_type=SecurityError)
    if size < 0:
        raise SecurityError(f"Batch size must be non-negative, got {size}")
    if size > MAX_BATCH_SIZE:
        raise SecurityError(
            f"Batch size {size} exceeds maximum of {MAX_BATCH_SIZE}. "
            f"Process in smaller batches."
        )
    return size


def validate_weight(weight: float, name: str = "weight") -> float:
    """Validate a weight parameter (0.0 to 1.0).

    Args:
        weight: Weight value.
        name: Parameter name for error messages.

    Returns:
        Validated weight.

    Raises:
        SecurityError: If weight is not a real number (a bool is not one;
            numpy's are), is not finite, or is out of range.
    """
    weight = real(name, weight, wrong_type=SecurityError, wrong_value=SecurityError)
    if not 0.0 <= weight <= 1.0:
        raise SecurityError(f"{name} must be between 0.0 and 1.0, got {weight}")
    return weight


def validate_timeout(timeout_ms: int, name: str = "timeout_ms") -> int:
    """Validate timeout in milliseconds.

    Args:
        timeout_ms: Timeout value in milliseconds.
        name: The argument's name, for the message.

    Returns:
        Validated timeout.

    Raises:
        SecurityError: If timeout is not an integer (a bool is not one),
            below 1 ms or above 30 s.
    """
    timeout_ms = integer(name, timeout_ms, wrong_type=SecurityError)
    if timeout_ms < 1:
        raise SecurityError(f"{name} must be at least 1 ms, got {timeout_ms}")
    if timeout_ms > DEFAULT_TIMEOUT_MS:
        raise SecurityError(
            f"{name} exceeds the maximum of {DEFAULT_TIMEOUT_MS} ms (30 s), got {timeout_ms}"
        )
    return timeout_ms


# ---------------------------------------------------------------------------
# String / enum validators
# ---------------------------------------------------------------------------

def validate_text(text: str, max_length: int = MAX_TEXT_LENGTH) -> str:
    """Validate text content.

    Args:
        text: Text to validate.
        max_length: Maximum allowed length.

    Returns:
        Validated text.

    Raises:
        SecurityError: If text is invalid.
    """
    if not isinstance(text, str):
        raise SecurityError(f"Text must be a string, got {type(text).__name__}")
    if not text.strip():
        raise SecurityError("Text cannot be empty or whitespace-only")
    if len(text) > max_length:
        raise SecurityError(f"Text exceeds maximum length of {max_length}")
    return text


def validate_query(query: str) -> str:
    """Validate a VelesQL query string.

    Args:
        query: VelesQL query to validate.

    Returns:
        Validated query.

    Raises:
        SecurityError: If query is invalid or potentially dangerous.
    """
    if not isinstance(query, str):
        raise SecurityError(f"Query must be a string, got {type(query).__name__}")
    if len(query) > MAX_QUERY_LENGTH:
        raise SecurityError(f"Query exceeds maximum length of {MAX_QUERY_LENGTH}")
    # Null bytes could cause truncation issues
    if "\x00" in query:
        raise SecurityError("Query contains null bytes")
    return query


def validate_metric(metric: str) -> str:
    """Validate a distance metric name and return its canonical form.

    The name is read by velesdb-core's alias table, through
    ``velesdb.metric_normalize``: every spelling the engine accepts when it
    creates a collection is accepted here (``"l2"`` is ``"euclidean"``,
    ``"ip"`` and ``"inner"`` are ``"dot"``), and an alias core learns is
    accepted with the next wheel. This package lists none of them.

    Args:
        metric: Distance metric name, canonical or an alias.

    Returns:
        The canonical metric name (one of ``ALLOWED_METRICS``).

    Raises:
        SecurityError: If metric is not a string or not a name core knows.
    """
    if not isinstance(metric, str):
        raise SecurityError(f"Metric must be a string, got {type(metric).__name__}")
    canonical = _core_metric_normalize(metric)
    if canonical not in ALLOWED_METRICS:
        raise SecurityError(
            f"Invalid metric '{metric}'. Allowed: {', '.join(sorted(ALLOWED_METRICS))} "
            "and the aliases velesdb-core reads for them"
        )
    return canonical


#: The storage mode of a collection a store creates when it was built
#: without one (``storage_mode=None``).
DEFAULT_STORAGE_MODE = "full"


def validate_optional_storage_mode(mode: Optional[str]) -> Optional[str]:
    """``None``, or :func:`validate_storage_mode` of ``mode``.

    A store built without a storage mode asks for none: it opens a stored
    collection whatever its mode, and creates a new one in
    :data:`DEFAULT_STORAGE_MODE`. Only a mode asked by name is compared
    with the stored collection's.
    """
    return None if mode is None else validate_storage_mode(mode)


def validate_storage_mode(mode: str) -> str:
    """Validate vector storage mode and resolve aliases to canonical names.

    Accepts both canonical names and the aliases that the VelesDB Rust core
    recognises via ``from_str_with_aliases()``:

    * ``"f32"`` → ``"full"``
    * ``"int8"`` → ``"sq8"``
    * ``"bit"`` → ``"binary"``
    * ``"product_quantization"`` / ``"product-quantization"`` → ``"pq"``

    Args:
        mode: Storage mode name (canonical or alias). No implicit whitespace
            stripping is performed; leading/trailing spaces are rejected.

    Returns:
        Canonical storage mode string (lowercase), e.g. ``"full"``, ``"sq8"``.

    Raises:
        SecurityError: If ``mode`` is not a string, or is not a recognised
            canonical name or alias.
    """
    if not isinstance(mode, str):
        raise SecurityError(
            f"Storage mode must be a string, got {type(mode).__name__}"
        )
    mode_lower = mode.lower()
    # Resolve alias first so the canonical name goes through the allow-list check.
    canonical = STORAGE_MODE_ALIASES.get(mode_lower, mode_lower)
    if canonical not in ALLOWED_STORAGE_MODES:
        raise SecurityError(
            f"Invalid storage mode '{mode}'. "
            f"Allowed: {', '.join(sorted(ALLOWED_STORAGE_MODES))} "
            f"(aliases: {', '.join(sorted(STORAGE_MODE_ALIASES))})"
        )
    return canonical


# Reserved Windows device names — same list as
# velesdb-core::is_windows_reserved (CON..COM9, LPT1..LPT9).
_WINDOWS_RESERVED_NAMES = frozenset(
    ["CON", "PRN", "AUX", "NUL"]
    + [f"COM{i}" for i in range(1, 10)]
    + [f"LPT{i}" for i in range(1, 10)]
)


def validate_collection_name(name: str) -> str:
    """Validate collection name.

    Args:
        name: Collection name.

    Returns:
        Validated name.

    Raises:
        SecurityError: If name is invalid.
    """
    if not isinstance(name, str):
        raise SecurityError(
            f"Collection name must be a string, got {type(name).__name__}"
        )
    if not name:
        raise SecurityError("Collection name cannot be empty")
    # Mirrors velesdb-core::validate_collection_name: 128 chars, no leading
    # hyphen, no Windows reserved device name — the engine rejects all three
    # at write time, so a client must not admit them either.
    if len(name) > 128:
        raise SecurityError("Collection name exceeds maximum length of 128")
    if not re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_-]*", name):
        raise SecurityError(
            "Collection name can only contain alphanumeric characters, "
            "underscores, and hyphens, and cannot start with a hyphen"
        )
    if name.upper() in _WINDOWS_RESERVED_NAMES:
        raise SecurityError(
            f"Collection name {name!r} is a Windows reserved device name"
        )
    return name


def validate_column_name(name: str) -> str:
    """Validate column name.

    Args:
        name: Column name (may include dots for nested payload fields).

    Returns:
        Validated name.

    Raises:
        SecurityError: If name is invalid.
    """
    if not isinstance(name, str):
        raise SecurityError(
            f"Column name must be a string, got {type(name).__name__}"
        )
    if not name:
        raise SecurityError("Column name cannot be empty")
    if len(name) > 256:
        raise SecurityError("Column name exceeds maximum length of 256")
    # Allow alphanumeric, underscore, dot; must start with letter or underscore
    if not re.fullmatch(r"[a-zA-Z_][a-zA-Z0-9_.]*", name):
        raise SecurityError(
            "Column name must start with a letter or underscore and can only "
            "contain alphanumeric characters, underscores, and dots"
        )
    return name


def validate_url(url: str) -> str:
    """Validate server URL.

    Args:
        url: Server URL.

    Returns:
        Validated URL.

    Raises:
        SecurityError: If URL is invalid or potentially dangerous.
    """
    if not isinstance(url, str):
        raise SecurityError(f"URL must be a string, got {type(url).__name__}")
    if not url:
        raise SecurityError("URL cannot be empty")
    # Only allow http/https
    if not url.startswith(("http://", "https://")):
        raise SecurityError("URL must start with http:// or https://")
    # Check for common injection patterns
    if any(c in url for c in ("\n", "\r", "\x00")):
        raise SecurityError("URL contains invalid characters")
    return url


# ---------------------------------------------------------------------------
# Sparse vector validators
# ---------------------------------------------------------------------------

def _sparse_entry(key: Any, value: Any) -> "tuple[int, float]":
    """A sparse vector entry as ``(term id, weight)``, read as every number is."""
    try:
        term = integer("Sparse vector keys (term IDs)", key, wrong_type=SecurityError)
    except SecurityError as error:
        raise SecurityError(f"Sparse vector keys must be int (term IDs): {error}, for key {key!r}") from None
    try:
        weight = real("Sparse vector weights", value, wrong_type=SecurityError, wrong_value=SecurityError)
    except SecurityError as error:
        raise SecurityError(f"{error}, for key {key}") from None
    return term, weight


def validate_search_quality(quality: str) -> str:
    """Validate a search quality string with velesdb-core's own parser.

    The accepted forms are core's, through ``velesdb.validate_search_quality``:
    the presets (``'fast'``, ``'balanced'``, ``'accurate'``, ``'perfect'``,
    ``'autotune'``), ``'custom:N'`` and ``'adaptive:MIN:MAX'``, each ef in the
    ``ef_search`` range (16-4096) and ``MIN <= MAX``. A mode refused here is one
    every search would refuse, with the same message.

    Args:
        quality: Search quality preset or custom/adaptive string.

    Returns:
        Validated quality string (lowercased).

    Raises:
        SecurityError: If quality is not a string or not a mode core accepts.
    """
    if not isinstance(quality, str):
        raise SecurityError(
            f"search_quality must be a string, got {type(quality).__name__}"
        )
    try:
        _core_validate_search_quality(quality)
    except ValueError as exc:
        raise SecurityError(f"Invalid search_quality: {exc}") from exc
    return quality.lower()


def validate_sparse_vector(sparse_vector: Any) -> dict:
    """Validate a sparse vector dict.

    Sparse vectors map integer term IDs to float weights.

    Args:
        sparse_vector: Dict mapping int keys to int/float values.

    Returns:
        The sparse vector as ``{int: float}``: a numpy term id or weight is
        read as every number is (:mod:`velesdb_common.numeric`).

    Raises:
        SecurityError: If sparse vector is invalid (a ``bool`` is neither a
            term id nor a weight; a weight must be finite).
    """
    if not isinstance(sparse_vector, dict):
        raise SecurityError(
            f"Sparse vector must be a dict, got {type(sparse_vector).__name__}"
        )
    if len(sparse_vector) > MAX_SPARSE_VECTOR_SIZE:
        raise SecurityError(
            f"Sparse vector has {len(sparse_vector)} entries, "
            f"exceeds maximum of {MAX_SPARSE_VECTOR_SIZE}"
        )
    return dict(_sparse_entry(key, value) for key, value in sparse_vector.items())


def _is_named_sparse_mapping(sparse_vector: dict) -> bool:
    """Return True when *sparse_vector* maps names to inner sparse dicts.

    A named mapping has the shape ``dict[str, dict[int, float]]`` (one entry
    per named sparse index). An empty dict is treated as flat, since it has
    no string keys to distinguish it.
    """
    return all(isinstance(k, str) for k in sparse_vector) and bool(sparse_vector)


def validate_named_sparse_vector(sparse_vector: Any) -> dict:
    """Validate a flat or named sparse vector.

    Accepts both shapes used when upserting points:

    - Flat: ``dict[int, float]`` — the default (unnamed) sparse index.
    - Named: ``dict[str, dict[int, float]]`` — each key names a sparse index
      (e.g. ``{"bge_m3": {0: 1.5}}``), letting callers create and query
      multiple named sparse indexes on the same collection.

    Args:
        sparse_vector: Flat or named sparse vector dict.

    Returns:
        The validated sparse vector, its entries as ``{int: float}``.

    Raises:
        SecurityError: If the structure or any entry is invalid.
    """
    if not isinstance(sparse_vector, dict):
        raise SecurityError(
            f"Sparse vector must be a dict, got {type(sparse_vector).__name__}"
        )
    if not _is_named_sparse_mapping(sparse_vector):
        return validate_sparse_vector(sparse_vector)
    for name, inner in sparse_vector.items():
        if not isinstance(inner, dict):
            raise SecurityError(
                f"Named sparse vector '{name}' must map to a dict[int, float], "
                f"got {type(inner).__name__}"
            )
    return {name: validate_sparse_vector(inner) for name, inner in sparse_vector.items()}


# Public API surface — re-exported verbatim by the framework shim modules
# (langchain_velesdb.security / llamaindex_velesdb.security) via
# ``from velesdb_common.security import *``.
__all__ = [
    "ALLOWED_CONDITION_TYPES",
    "ALLOWED_STORAGE_MODES",
    "STORAGE_MODE_ALIASES",
    "DEFAULT_STORAGE_MODE",
    "DEFAULT_TIMEOUT_MS",
    "MAX_BATCH_SIZE",
    "MAX_DIMENSION",
    "MAX_K_VALUE",
    "MAX_PATH_LENGTH",
    "MAX_QUERY_LENGTH",
    "MAX_SPARSE_VECTOR_SIZE",
    "MAX_TEXT_LENGTH",
    "MIN_DIMENSION",
    "SecurityError",
    "validate_batch_size",
    "validate_collection_name",
    "validate_column_name",
    "validate_dimension",
    "validate_k",
    "validate_metric",
    "validate_named_sparse_vector",
    "validate_path",
    "validate_query",
    "validate_search_quality",
    "validate_sparse_vector",
    "validate_optional_storage_mode",
    "validate_storage_mode",
    "validate_text",
    "validate_timeout",
    "validate_url",
    "validate_weight",
]
