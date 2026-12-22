"""One dispatch from search options to the engine call that honours them.

The binding spreads a vector search over several methods — plain, filtered,
with a quality preset, with an explicit ``ef_search``, dense+sparse. Which
one a set of options needs is a rule of the binding, not of a framework, so
it lives here and the vector stores call it. Nothing is answered in place of
what was asked: an engine error propagates, and a combination the floor's
binding cannot honour is refused before the engine is called.
"""

from __future__ import annotations

from typing import Any, List, Optional, Tuple

from velesdb import SearchOptions

from velesdb_common.security import validate_search_quality

__all__ = ["resolve_search_quality", "vector_search"]


def resolve_search_quality(
    asked: Optional[str], default: Optional[str], sparse_vector: Optional[dict]
) -> Optional[str]:
    """The quality preset of one search.

    A preset asked for in the call wins. The store's default is a default
    for dense searches: a dense+sparse search does not take one, so the
    default does not apply to it — while a preset asked for next to a sparse
    vector is kept, for :func:`vector_search` to refuse.

    Raises:
        SecurityError: If the preset is not one velesdb-core knows.
    """
    if asked is not None:
        return validate_search_quality(asked)
    if default is None or sparse_vector is not None:
        return None
    return validate_search_quality(default)


def _sparse_search(
    collection: Any,
    vector: List[float],
    k: int,
    sparse_vector: dict,
    sparse_index_name: Optional[str],
    metadata_filter: Optional[dict],
) -> List[dict]:
    options: dict = {"vector": vector, "sparse_vector": sparse_vector, "k": k}
    if sparse_index_name is not None:
        options["sparse_index_name"] = sparse_index_name
    if metadata_filter is not None:
        options["filter"] = metadata_filter
    return collection.search_request(SearchOptions(**options))


def _dense_search(
    collection: Any,
    vector: List[float],
    k: int,
    metadata_filter: Optional[dict],
    ef_search: Optional[int],
    search_quality: Optional[str],
) -> List[dict]:
    tuned = search_quality is not None or ef_search is not None
    if tuned and metadata_filter is not None:
        # The filtered leaf honours both, and resolves an explicit ef_search
        # over a preset as the unfiltered calls below do.
        return collection.search_with_quality_and_filter(
            vector, top_k=k, filter=metadata_filter, ef_search=ef_search, quality=search_quality
        )
    if ef_search is not None:
        return collection.search_with_ef(vector, top_k=k, ef_search=ef_search)
    if search_quality is not None:
        return collection.search_with_quality(vector, quality=search_quality, top_k=k)
    if metadata_filter is not None:
        return collection.search_with_filter(vector, top_k=k, filter=metadata_filter)
    return collection.search_request(SearchOptions(vector=vector, k=k))


def _refuse_what_a_sparse_search_cannot_take(
    sparse_vector: Optional[dict],
    sparse_index_name: Optional[str],
    ef_search: Optional[int],
    search_quality: Optional[str],
) -> None:
    if sparse_vector is None:
        if sparse_index_name is not None:
            raise ValueError(
                "sparse_index_name names the index a sparse_vector is searched "
                "in: pass sparse_vector with it"
            )
        return
    for name, value in (("search_quality", search_quality), ("ef_search", ef_search)):
        if value is not None:
            raise ValueError(
                f"{name} cannot be combined with sparse_vector: the dense+sparse "
                "search of the velesdb releases this package admits does not "
                f"take one. Drop {name}, or search without the sparse vector."
            )


def vector_search(
    collection: Any,
    vector: List[float],
    k: int,
    *,
    metadata_filter: Optional[dict] = None,
    ef_search: Optional[int] = None,
    search_quality: Optional[str] = None,
    sparse_vector: Optional[dict] = None,
    sparse_index_name: Optional[str] = None,
) -> Tuple[List[dict], bool]:
    """Run the engine search these options ask for.

    Returns:
        The result dicts, and whether their scores are fused dense+sparse
        scores — higher-is-better under every metric — rather than the
        metric's own.

    Raises:
        ValueError: For ``search_quality`` or ``ef_search`` next to
            ``sparse_vector``, for ``sparse_index_name`` without one, and
            whatever the engine raises — a sparse search on a collection
            that has no such sparse index included. No dense-only answer is
            given in its place.
    """
    _refuse_what_a_sparse_search_cannot_take(
        sparse_vector, sparse_index_name, ef_search, search_quality
    )
    if sparse_vector is not None:
        results = _sparse_search(
            collection, vector, k, sparse_vector, sparse_index_name, metadata_filter
        )
        return results, True
    return _dense_search(collection, vector, k, metadata_filter, ef_search, search_quality), False
