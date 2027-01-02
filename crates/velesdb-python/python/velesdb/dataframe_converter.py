"""DataFrame conversion utilities for VelesDB.

Converts between VelesDB result types (list[dict]) and Pandas/Polars
DataFrames. All pandas/polars imports are deferred to first use.

.. note:: Reserved column names

   The structural columns ``id``, ``score`` (search results) and
   ``vector`` (scroll batches, and search results produced with
   ``SearchOptions(include_vectors=True)``) are always present in the output
   DataFrame. If a payload contains a field with one of these names, it is
   renamed to ``payload_<name>`` (e.g. ``payload_id``, ``payload_score``) so
   the data is preserved rather than silently overwritten. So is a field
   named ``sparse_vector`` or ``sparse_vectors`` in a scroll batch: an upsert
   reads those columns as the sparse vectors of the points. ``sparse_vectors``
   holds them by index name, and is there only when a point of the batch has
   some. A renamed field keeps its new name when the DataFrame is upserted.
"""

from __future__ import annotations

import math
from typing import Any

# The columns that hold sparse vectors, read as the keys of a point dict are.
_SPARSE_COLUMNS = ("sparse_vector", "sparse_vectors")

# The columns an upsert does not read as payload fields.
_POINT_COLUMNS = ("id", "vector", *_SPARSE_COLUMNS)


def _import_pandas() -> Any:
    """Deferred pandas import with helpful error message."""
    try:
        import pandas  # noqa: F811
        return pandas
    except ImportError:
        raise ImportError(
            "pandas is required for DataFrame support. "
            "Install it with: pip install velesdb[pandas]"
        ) from None


def _import_polars() -> Any:
    """Deferred polars import with helpful error message."""
    try:
        import polars  # noqa: F811
        return polars
    except ImportError:
        raise ImportError(
            "polars is required for DataFrame support. "
            "Install it with: pip install velesdb[polars]"
        ) from None


def _get_backend(backend: str) -> Any:
    """Return the backend module for the given name."""
    if backend == "pandas":
        return _import_pandas()
    elif backend == "polars":
        return _import_polars()
    else:
        raise ValueError(
            f"Unsupported backend '{backend}'. Use 'pandas' or 'polars'"
        )


def _resolve_safe_key(key: str, reserved: frozenset[str], payload: dict) -> str:
    """Return a column name for a payload key, avoiding reserved-column clashes.

    Keys matching a reserved structural column are prefixed with ``payload_``
    (and further ``_`` prefixes) until the name no longer collides.
    """
    if key not in reserved:
        return key
    safe_key = f"payload_{key}"
    while safe_key in payload:
        safe_key = f"_{safe_key}"
    return safe_key


def _flatten_payload(payload: dict, reserved: frozenset[str]) -> dict[str, Any]:
    """Flatten a dict payload into row columns, renaming reserved-key clashes."""
    return {
        _resolve_safe_key(k, reserved, payload): v for k, v in payload.items()
    }


def to_dataframe(results: list[dict], backend: str = "pandas") -> Any:
    """Convert search results to a DataFrame.

    Each dict should have 'id', 'score', and optional payload keys. A
    top-level 'vector' key (present when the search ran with
    ``include_vectors=True``) is kept as a 'vector' column.
    Missing payload fields are represented as None/NaN/null.

    .. note:: Payload keys named ``id`` or ``score`` are renamed to
       ``payload_id`` / ``payload_score`` to avoid collision with
       structural columns (see module-level note).

    Args:
        results: List of search result dicts.
        backend: "pandas" or "polars" (default "pandas").

    Returns:
        A pandas.DataFrame or polars.DataFrame.
    """
    lib = _get_backend(backend)

    if not results:
        if backend == "pandas":
            return lib.DataFrame(columns=["id", "score"])
        return lib.DataFrame(schema={"id": lib.Int64, "score": lib.Float64})

    reserved = frozenset({"id", "score", "vector"})
    rows = []
    for r in results:
        payload = r.get("payload")
        row: dict[str, Any] = (
            _flatten_payload(payload, reserved)
            if isinstance(payload, dict)
            else {}
        )
        row["id"] = r.get("id")
        row["score"] = r.get("score")
        if "vector" in r:
            row["vector"] = r["vector"]
        rows.append(row)

    return lib.DataFrame(rows)


def query_to_dataframe(rows: list[dict], backend: str = "pandas") -> Any:
    """Convert VelesQL query results to a DataFrame.

    One column per unique key across all dicts. Missing keys become null.

    Args:
        rows: List of result dicts from Collection.query().
        backend: "pandas" or "polars" (default "pandas").

    Returns:
        A pandas.DataFrame or polars.DataFrame.
    """
    lib = _get_backend(backend)

    if not rows:
        if backend == "pandas":
            return lib.DataFrame()
        return lib.DataFrame()

    return lib.DataFrame(rows)


def to_scroll_dataframe(batch: list[dict], backend: str = "pandas") -> Any:
    """Convert a scroll batch (list of point dicts) to a DataFrame.

    Each dict has 'id', 'vector', and 'payload' keys, and 'sparse_vectors'
    when the point has some: these are kept as a 'sparse_vectors' column,
    which an upsert of the DataFrame writes back.

    .. note:: Payload keys named ``id``, ``vector``, ``sparse_vector`` or
       ``sparse_vectors`` are renamed to ``payload_id`` and so on, to avoid
       collision with structural columns (see module-level note).

    Args:
        batch: List of point dicts from scroll.
        backend: "pandas" or "polars" (default "pandas").

    Returns:
        A pandas.DataFrame or polars.DataFrame.
    """
    lib = _get_backend(backend)

    if not batch:
        if backend == "pandas":
            return lib.DataFrame(columns=["id", "vector"])
        # Omit "payload" column: non-empty batches flatten dict payloads into
        # individual columns (no "payload" key), so the empty schema must match.
        return lib.DataFrame(
            schema={"id": lib.Int64, "vector": lib.List(lib.Float32)}
        )

    # Decide flattening strategy based on whether any point has a dict payload.
    # - If at least one point has a dict payload: flatten all dict payloads into
    #   top-level columns; non-dict payloads contribute no payload columns
    #   (missing keys become NaN/null naturally).
    # - If no point has a dict payload: store raw payload under a "payload" column.
    # This guarantees a consistent schema regardless of per-point payload type.
    has_dict_payload = any(isinstance(p.get("payload"), dict) for p in batch)
    reserved = frozenset(_POINT_COLUMNS)

    rows = [_scroll_row(p, has_dict_payload, reserved) for p in batch]
    sparse = [p.get("sparse_vectors") for p in batch]
    if not any(sparse):
        return lib.DataFrame(rows)
    if backend == "pandas":
        return lib.DataFrame(rows).assign(sparse_vectors=sparse)
    # Polars has no type for a dict keyed by term: the column holds objects.
    column = lib.Series("sparse_vectors", sparse, dtype=lib.Object)
    return lib.DataFrame(rows).with_columns(column)


def _scroll_row(
    point: dict, has_dict_payload: bool, reserved: frozenset[str]
) -> dict[str, Any]:
    """Build a single scroll-batch row, applying the chosen payload strategy."""
    payload = point.get("payload")
    if not has_dict_payload:
        row: dict[str, Any] = {"payload": payload}
    elif isinstance(payload, dict):
        row = _flatten_payload(payload, reserved)
    else:
        # Non-dict payloads in a mixed batch are silently skipped;
        # their columns will be NaN/null in the final DataFrame.
        row = {}
    row["id"] = point.get("id")
    row["vector"] = list(point.get("vector", []))
    return row


def _df_to_records(df: Any) -> list[dict]:
    """Convert a DataFrame to a list of row dicts (backend-agnostic)."""
    if "polars" in type(df).__module__:
        return df.to_dicts()
    return df.to_dict(orient="records")


def _df_columns(df: Any) -> list[str]:
    """Return column names as a list (backend-agnostic)."""
    if "polars" in type(df).__module__:
        return df.columns
    return list(df.columns)


def _nan_to_none(value: Any) -> Any:
    """Convert float NaN to None for JSON-safe serialization."""
    if isinstance(value, float) and math.isnan(value):
        return None
    return value


# The largest integer a float64 holds exactly (2^53).
_MAX_EXACT_FLOAT_ID = 2**53


def _coerce_point_id(value: Any) -> int:
    """Coerce a DataFrame id cell to an integer point id.

    Integral floats (e.g. 3.0 from a float column) are accepted. A float that
    is not a whole number, is NaN (a missing id), or lies past 2^53 is
    refused: past 2^53 a float column has already rounded the id, so
    ``int()`` would silently upsert a *different* point.
    """
    if isinstance(value, float):
        if math.isnan(value):
            raise ValueError("id is missing (NaN)")
        if not value.is_integer():
            raise ValueError(f"id must be an integer, got {value!r}")
        if abs(value) > _MAX_EXACT_FLOAT_ID:
            raise ValueError(
                f"id {value!r} came from a float column, which cannot hold ids past 2^53 "
                "exactly; store the id column as int64 or uint64"
            )
    return int(value)


def _row_to_point(row: dict) -> dict[str, Any]:
    """Convert a single row dict to a point dict for upsert.

    Note: only the first non-null vector is dimension-checked by
    validate_upsert_dataframe; subsequent mismatches surface as Rust errors.
    Pandas NaN values are converted to None for JSON compatibility.
    """
    point: dict[str, Any] = {"id": _coerce_point_id(row["id"])}
    vec = _nan_to_none(row.get("vector"))
    if vec is not None:
        point["vector"] = list(vec) if not isinstance(vec, list) else vec
    for key in _SPARSE_COLUMNS:
        sparse = _nan_to_none(row.get(key))
        if sparse is not None:
            point[key] = sparse
    payload = {
        k: _nan_to_none(v) for k, v in row.items() if k not in _POINT_COLUMNS
    }
    if payload:
        point["payload"] = payload
    return point


def dataframe_to_points(df: Any) -> list[dict]:
    """Convert a DataFrame to a list of point dicts for upsert.

    Expected columns: 'id' (required), 'vector', 'sparse_vector' and
    'sparse_vectors' (optional), plus payload columns.

    Args:
        df: A pandas.DataFrame or polars.DataFrame.

    Returns:
        List of point dicts with 'id', 'payload', and the vectors given.
    """
    return [_row_to_point(row) for row in _df_to_records(df)]


def first_vector(df: Any) -> Any:
    """Return the first non-null entry of the 'vector' column, or None when
    the DataFrame has no such column or every entry is null (None or NaN)."""
    if "vector" not in _df_columns(df):
        return None
    if "polars" in type(df).__module__:
        vectors = df["vector"].to_list()
    else:
        vectors = df["vector"].tolist()
    for vec in vectors:
        if vec is not None and not (isinstance(vec, float) and math.isnan(vec)):
            return vec
    return None


def _check_vector_dimension(df: Any, dimension: int) -> None:
    """Validate that the first non-null vector has the expected dimension.

    Note: only the first non-null vector is checked for performance. Later
    vectors with wrong dimensions surface as errors from the Rust core.
    """
    vec = first_vector(df)
    if vec is not None and len(vec) != dimension:
        raise ValueError(
            f"Vector dimension mismatch: expected {dimension}, got {len(vec)}"
        )


def validate_upsert_dataframe(
    df: Any, metadata_only: bool, dimension: int
) -> None:
    """Validate DataFrame schema before upsert.

    Args:
        df: A pandas.DataFrame or polars.DataFrame.
        metadata_only: Whether the target collection is metadata-only.
        dimension: Expected vector dimension.

    Raises:
        ValueError: If required columns are missing or dimensions mismatch.
    """
    columns = _df_columns(df)

    if "id" not in columns:
        raise ValueError("DataFrame must contain an 'id' column")

    if not metadata_only and "vector" not in columns:
        raise ValueError(
            "DataFrame must contain a 'vector' column for "
            "non-metadata-only collections"
        )

    if "vector" in columns and dimension > 0:
        _check_vector_dimension(df, dimension)
