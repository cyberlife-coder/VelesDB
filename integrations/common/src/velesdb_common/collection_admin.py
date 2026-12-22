"""Collection administration mixin shared across VelesDB Python integrations.

Owns how a store reaches its collection without creating it
(``_open_existing_collection``) and the check that the store and the
collection agree on the metric, the storage mode and the dimension
(``check_persisted_config``), and provides ``delete_collection``,
``create_metadata_collection``, ``is_metadata_only`` and ``train_pq`` —
logic that is identical in the LangChain, LlamaIndex and Haystack adapters.

Host classes must expose:
    - ``self._get_db()`` returning a ``velesdb.Database`` instance.
    - ``self._collection`` — the bound collection or ``None``.
    - ``self.collection_name`` — the current collection name string.
    - ``self._persisted_settings()`` — the settings the store was built
      with, as :data:`Setting` tuples.
"""

from __future__ import annotations

from typing import Any, Callable, Dict, Iterable, List, Optional, Sequence, Sized, Tuple, TypeVar

from velesdb_common._binding import binding_names
from velesdb_common.database import collection_drops, drop_collection

T = TypeVar("T")


#: Why each setting a store keeps must be its collection's.
_WHY = {
    "metric": "its scores would be read the wrong way round",
    "storage_mode": "it would claim a storage mode the collection does not have",
    "dimension": "its vectors would not fit the collection",
}

#: One setting a store was built with: the ``info()`` field it is stored
#: under, the constructor argument that sets it, and the value asked for.
Setting = Tuple[str, str, Any]


def check_persisted_config(collection: Any, name: str, settings: Iterable[Setting]) -> None:
    """Refuse a store whose settings are not the ones its collection is stored with.

    A store keeps the metric (which way a score points), the storage mode
    and, where its constructor takes one, the dimension it was built with.
    Built with another value than the stored collection's, it would read a
    distance as a similarity, or report and write as if its own setting
    held — silently. Every differing setting is named at once.

    A collection that stores no vector — metadata-only, or a graph without
    embeddings — reports dimension 0 and has no setting to differ from.

    Args:
        collection: The stored collection.
        name: The collection's name, for the message.
        settings: ``(field, argument, value)`` for each setting the store
            keeps; values are canonical (``validate_metric`` /
            ``validate_storage_mode`` output, so any alias is resolved). A
            ``None`` value asks for nothing and is not compared.

    Raises:
        ValueError: naming, for each differing setting, both values and the
            argument that fixes it.
    """
    info = collection.info()
    if not info.get("dimension"):
        return
    differences = [
        (field, argument, info[field], asked)
        for field, argument, asked in settings
        if asked is not None and info[field] != asked
    ]
    if differences:
        raise ValueError(_mismatch_message(name, differences))


def _mismatch_message(name: str, differences: List[Tuple[str, str, Any, Any]]) -> str:
    """One sentence per differing setting, then the way out."""
    sentences = [
        f"Collection '{name}' is stored with {field} {stored!r}, but this store was "
        f"built with {field} {asked!r}: {_WHY[field]}."
        for field, _argument, stored, asked in differences
    ]
    arguments = ", ".join(f"{argument}={stored!r}" for _field, argument, stored, _asked in differences)
    return " ".join(sentences) + f" Build the store with {arguments}, or use another collection name."


def require_dimension(vectors: Sequence[Sized], dimension: int, owner: str) -> None:
    """Refuse a vector whose length is not ``dimension`` (``owner``'s)."""
    for index, vector in enumerate(vectors):
        if len(vector) != dimension:
            (mismatch,) = binding_names("DimensionMismatchError")
            raise mismatch(
                f"Expected {dimension} dimensions ({owner}), got {len(vector)} "
                f"for vector {index} of the write: nothing was written"
            )


class CollectionAdminMixin:
    """Mixin providing collection-level admin operations for VelesDB adapters.

    Expects the host class to provide:
        - ``self._get_db()`` — returns or creates the active database.
        - ``self._db`` — the database once ``_get_db()`` has opened it,
          ``None`` before.
        - ``self._collection`` — the bound ``VectorCollection`` or ``None``.
        - ``self.collection_name`` — the name of the active collection.
        - ``self._persisted_settings()`` — the settings the store keeps.
        - ``self._streaming`` — ``None`` until :meth:`enable_streaming` is
          called (the stores that have streaming inserts declare it).
    """

    def _persisted_settings(self) -> List[Setting]:
        """The settings the store was built with, compared on first use."""
        raise NotImplementedError

    def _open_existing_collection(self) -> Any:
        """The store's collection if it is stored, ``None`` otherwise.

        The one way a read reaches the collection: it binds the stored
        collection on first use — so a store opened on an existing database
        reads it without having written — and never creates one. Only a
        write creates a collection. A handle bound before the collection
        was last dropped through a store on this database — this one or
        another (:func:`velesdb_common.database.drop_collection`) — is not
        returned: the collection is looked up again.

        Raises:
            ValueError: when a stored setting is not the store's
                (:func:`check_persisted_config`).
        """
        if self._collection is not None and self._bound_at() != self._drops():
            self._forget_collection()
        if self._collection is None:
            stored = self._get_db().get_collection(self.collection_name)
            if stored is not None:
                check_persisted_config(stored, self.collection_name, self._persisted_settings())
                self._bind(stored)
        return self._collection

    def _drops(self) -> int:
        """The collection's drop count, read from the store's open database.

        Never opens one: a store that holds a handle has opened its
        database (``self._db``) to get it.
        """
        database = getattr(self, "_db", None)
        return 0 if database is None else collection_drops(database, self.collection_name)

    def _bound_at(self) -> int:
        return getattr(self, "_bound_at_drops", 0)

    def _bind(self, collection: Any) -> Any:
        """Hold ``collection`` as the store's, until it is next dropped."""
        self._collection = collection
        self._bound_at_drops = self._drops()
        return collection

    def _forget_collection(self) -> None:
        """Let go of the handle; a streaming request is applied again."""
        self._collection = None
        if getattr(self, "_streaming", None) is not None:
            self._streaming["applied"] = False

    def delete_collection(self) -> bool:
        """Drop the store's collection, for every store on this database.

        Every document goes with it. The collection is dropped by name:
        what it was created with is not compared with the store's
        settings. Every store on this path in this process sees the drop
        (:func:`velesdb_common.database.drop_collection`) and stays usable:
        its next write creates the collection again, with its own settings
        (metric, storage mode), and a streaming request made with
        :meth:`enable_streaming` is applied to the new collection. Dropping
        the collection through the database instead
        (``Database.delete_collection``) leaves the stores bound to the
        dropped one.

        Returns:
            ``True`` if a collection was dropped, ``False`` if none was stored.
        """
        self._forget_collection()
        return drop_collection(self._get_db(), self.collection_name)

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

    def _write_points(self, vectors: Sequence[Sized], write: Callable[[Any], T]) -> T:
        """Run ``write`` on the collection a write goes to; undo a creation it fails.

        The one way the stores' writes reach their collection. Every vector
        must have the length of the first, and of the stored collection's
        vectors: checked here, before anything is created or sent, because
        a streamed vector of another length is accepted by ``velesdb``
        8.2.0 and never stored. What only the engine checks (a value that
        is not finite) is refused once a collection exists; when this call
        created it and ``write`` raises, the collection is dropped again
        (:meth:`delete_collection`), so a refused first write leaves the
        database as it was. A stored collection is kept, with what it held.

        Raises:
            velesdb.DimensionMismatchError: a vector of another length.
        """
        dimension = len(vectors[0])
        require_dimension(vectors, dimension, "the write's first vector")
        created = self._open_existing_collection() is None
        collection = self._get_collection(dimension)
        stored = getattr(collection, "dimension", 0)
        if stored and stored != dimension:
            require_dimension(vectors, stored, f"collection '{self.collection_name}'")
        try:
            return write(collection)
        except BaseException:
            if created:
                self.delete_collection()
            raise

    def _refuse_unconfigured_streaming(self) -> None:
        """Refuse a streaming insert the engine would refuse after creating.

        A collection this store would create has no streaming unless
        :meth:`enable_streaming` asked for it, and the engine refuses the
        insert only once the collection exists. Without a request and
        without a stored collection the insert is refused here, before
        anything is created. A stored collection is the engine's to judge:
        its streaming may have been enabled without this store.

        Raises:
            RuntimeError: no streaming request and no stored collection.
        """
        if self._streaming is None and self._open_existing_collection() is None:
            raise RuntimeError(
                "Stream insert refused: streaming is not configured on collection "
                f"'{self.collection_name}', which does not exist yet. Call "
                "enable_streaming() before the first streaming insert; nothing "
                "was created."
            )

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
