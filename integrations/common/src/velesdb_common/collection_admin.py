"""Collection administration mixin shared across VelesDB Python integrations.

Owns how a store reaches its collection without creating it
(``_open_existing_collection``) and the check that the store and the
collection agree on the metric (``check_persisted_metric``), and provides
``create_metadata_collection``, ``is_metadata_only`` and ``train_pq`` —
logic that is identical in the LangChain, LlamaIndex and Haystack adapters.

Host classes must expose:
    - ``self._get_db()`` returning a ``velesdb.Database`` instance.
    - ``self._collection`` — the bound collection or ``None``.
    - ``self.collection_name`` — the current collection name string.
    - ``self._configured_metric()`` — the canonical metric the store was
      built with.
"""

from __future__ import annotations

from typing import Any, Dict, Optional


def check_persisted_metric(collection: Any, metric: str, name: str) -> None:
    """Refuse a store whose metric is not the one its collection is stored with.

    A store uses its ``metric`` to decide which way a score points. Built
    with another metric than the collection's, it would read a distance as a
    similarity (or the reverse) and rank relevance backwards, silently.

    A collection that stores no vector — metadata-only, or a graph without
    embeddings — reports dimension 0 and has no metric to differ from.

    Args:
        collection: The stored collection.
        metric: The canonical metric the store was built with
            (``validate_metric`` output, so any alias has been resolved).
        name: The collection's name, for the message.

    Raises:
        ValueError: naming both metrics and the argument that fixes it.
    """
    info = collection.info()
    if not info.get("dimension"):
        return
    stored = info["metric"]
    if stored != metric:
        raise ValueError(
            f"Collection '{name}' is stored with metric '{stored}', but this store "
            f"was built with metric '{metric}': its scores would be read the wrong "
            f"way round. Build the store with metric='{stored}', or use another "
            "collection name."
        )


class CollectionAdminMixin:
    """Mixin providing collection-level admin operations for VelesDB adapters.

    Expects the host class to provide:
        - ``self._get_db()`` — returns or creates the active database.
        - ``self._collection`` — the bound ``VectorCollection`` or ``None``.
        - ``self.collection_name`` — the name of the active collection.
        - ``self._configured_metric()`` — the store's canonical metric.
        - ``self._streaming`` — ``None`` until :meth:`enable_streaming` is
          called (the stores that have streaming inserts declare it).
    """

    def _configured_metric(self) -> str:
        """The canonical metric the store was built with."""
        raise NotImplementedError

    def _open_existing_collection(self) -> Any:
        """The store's collection if it is stored, ``None`` otherwise.

        The one way a read reaches the collection: it binds the stored
        collection on first use — so a store opened on an existing database
        reads it without having written — and never creates one. Only a
        write creates a collection.

        Raises:
            ValueError: when the stored collection's metric is not the
                store's (:func:`check_persisted_metric`).
        """
        if self._collection is None:
            stored = self._get_db().get_collection(self.collection_name)
            if stored is not None:
                check_persisted_metric(stored, self._configured_metric(), self.collection_name)
                self._collection = stored
        return self._collection

    def enable_streaming(self, config: Any = None) -> None:
        """Enable streaming ingestion: the prerequisite of the streaming inserts.

        The engine's streaming channel refuses a collection it was not
        enabled on (``RuntimeError``, "streaming is not configured on this
        collection"), so call this once before the store's streaming
        inserts. On a store whose collection does not exist yet nothing is
        created: the request is kept and applied to the collection the
        first streaming insert creates. Streaming is a property of the open
        collection, not of the stored one — a new process enables it again.

        A streamed item is merged asynchronously: it becomes readable
        shortly after the insert returns, not before.

        Args:
            config: Optional ``velesdb.StreamingIngestConfig`` (buffer size,
                batch size, flush interval). ``None`` uses the engine's
                defaults. Calling again replaces the configuration.
        """
        self._streaming = {"config": config, "applied": False}
        collection = self._open_existing_collection()
        if collection is not None:
            self._with_streaming(collection)

    def _with_streaming(self, collection: Any) -> Any:
        """``collection``, with the streaming :meth:`enable_streaming` asked for.

        Every streaming insert passes its collection through here, so a
        request made before the collection existed is applied to it. Without
        a request nothing is enabled, and the engine's refusal propagates.
        """
        request = self._streaming
        if request is not None and not request["applied"]:
            collection.enable_streaming(request["config"])
            request["applied"] = True
        return collection

    def create_metadata_collection(self, name: str) -> None:
        """Create a metadata-only collection (no vectors).

        Useful for storing reference data that can be JOINed with
        vector collections (VelesDB Premium feature).

        Args:
            name: Collection name.
        """
        db = self._get_db()
        db.create_metadata_collection(name)

    def is_metadata_only(self) -> bool:
        """Check if the current collection is metadata-only.

        Returns:
            True if metadata-only, False if vector collection.
        """
        collection = self._open_existing_collection()
        return collection is not None and collection.is_metadata_only()

    def train_pq(self, m: int = 8, k: int = 256, opq: bool = False) -> Any:
        """Train Product Quantization on the collection.

        PQ training is a Database-level operation (not Collection-level)
        because TRAIN QUANTIZER requires Database-level VelesQL execution.

        Args:
            m: Number of subspaces. Defaults to 8.
            k: Number of centroids per subspace. Defaults to 256.
            opq: Enable Optimized PQ pre-rotation. Defaults to False.

        Returns:
            Training result message.
        """
        return self._get_db().train_pq(self.collection_name, m=m, k=k, opq=opq)

    def analyze_collection(self) -> dict:
        """Analyze the collection, computing and persisting statistics.

        Delegates to ``Database.analyze_collection(name)`` which computes
        per-column stats including histogram metadata.

        Returns:
            Dict with keys: ``total_points``, ``row_count``, ``deleted_count``,
            ``avg_row_size_bytes``, ``payload_size_bytes``, ``column_stats``
            (dict mapping column names to per-column stat dicts with optional
            ``histogram_buckets`` and ``histogram_stale`` fields).
        """
        return self._get_db().analyze_collection(self.collection_name)

    def get_collection_stats(self) -> Optional[Dict[str, Any]]:
        """Get cached collection statistics, or None if never analyzed.

        Delegates to ``Database.get_collection_stats(name)``.

        Returns:
            Dict with same structure as ``analyze_collection()`` return value,
            or None if the collection has never been analyzed.
        """
        return self._get_db().get_collection_stats(self.collection_name)
