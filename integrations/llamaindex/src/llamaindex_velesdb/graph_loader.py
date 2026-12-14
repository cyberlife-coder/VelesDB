"""VelesDB Graph Loader for LlamaIndex.

Load entities and relations into VelesDB's Knowledge Graph from LlamaIndex nodes.

Example:
    >>> from llamaindex_velesdb import VelesDBVectorStore, GraphLoader
    >>> from llama_index.core.schema import TextNode
    >>>
    >>> vector_store = VelesDBVectorStore(path="./db")
    >>>
    >>> # Native mode — edges written directly to a persistent graph collection
    >>> loader = GraphLoader(vector_store, graph_collection_name="kg")
    >>>
    >>> # Add nodes and edges
    >>> loader.add_node(node_id=1, label="PERSON", metadata={"name": "John"})
    >>> loader.add_edge(edge_id=1, source=1, target=2, label="KNOWS")
    >>>
    >>> # Query edges
    >>> edges = loader.get_edges(label="KNOWS")
"""

from typing import Any, Callable, Dict, List, Optional, Set, Tuple, TYPE_CHECKING
import logging

from velesdb_common.ids import stable_hash_id
from velesdb_common.payload import merge_metadata

from velesdb import EdgeExistsError as _EdgeExistsError
from velesdb import GraphStore as _GraphStore

from llamaindex_velesdb._common import open_database as _open_database, point_id

logger = logging.getLogger(__name__)

if TYPE_CHECKING:
    from llamaindex_velesdb.vectorstore import VelesDBVectorStore


#: Suffix of the metadata collection that holds, beside the vector store's
#: collection, the graph nodes a loader without a graph collection stores
#: without a vector (see ``GraphLoader``).
NODE_COLLECTION_SUFFIX = "_graph_nodes"


def node_collection_name(collection_name: str) -> str:
    """The companion metadata collection of the vector store collection ``collection_name``."""
    return f"{collection_name}{NODE_COLLECTION_SUFFIX}"


def _generate_id(name: str, entity_type: str) -> int:
    """Generate a deterministic ID from entity name and type.

    Delegates to the canonical :func:`velesdb_common.ids.stable_hash_id` so all
    VelesDB integrations derive the same string->id mapping (no per-package hash).
    """
    return stable_hash_id(f"{entity_type}:{name}")


def _store_db_path(vector_store: Any) -> Optional[str]:
    """The database path a vector store exposes, or ``None``."""
    for attr in ("_db_path", "_path", "path", "_data_path"):
        candidate = getattr(vector_store, attr, None)
        if candidate is not None:
            return str(candidate)
    return None


def _store_database(vector_store: Any) -> Optional[Any]:
    """The ``velesdb.Database`` holding the vector store's data.

    Reuses the store's own handle (``_get_db()``) when it exposes one: core
    refuses a second ``Database`` on a path this process already holds open
    (VELES-031), so opening one here would always fail once the store has
    touched its database. ``GraphRetriever`` resolves its graph the same way.
    Otherwise the database is opened on the store's path with the store's
    ``_config`` (``velesdb.VelesConfigOptions``) when present.
    """
    get_db = getattr(vector_store, "_get_db", None)
    if callable(get_db):
        return get_db()

    db_path = _store_db_path(vector_store)
    if db_path is None:
        logger.debug(
            "Cannot open native graph collection: vector store has no "
            "_get_db() and no _db_path / _path / path attribute."
        )
        return None
    return _open_database(db_path, getattr(vector_store, "_config", None))


def _open_native_graph(vector_store: Any, collection_name: str) -> Any:
    """Open the graph collection ``collection_name`` of the vector store's database.

    The name was given by the caller, so a graph that cannot be opened is
    an error: answering ``None`` sent every edge to a process-local store,
    lost at exit, for a typo in the name.

    Args:
        vector_store: VelesDBVectorStore instance.
        collection_name: Name of the graph collection.

    Returns:
        The graph collection.

    Raises:
        ValueError: The store exposes no database, or its database holds no
            graph collection of that name (no collection at all, or one
            that is not a graph).
    """
    db = _store_database(vector_store)
    if db is None:
        raise ValueError(
            f"Vector store exposes no database; cannot open graph collection {collection_name!r}."
        )
    graph = db.get_graph_collection(collection_name)
    if graph is None:
        raise ValueError(
            f"Graph collection {collection_name!r} does not exist in the vector "
            "store's database (no collection of that name, or one that is not a "
            f"graph). Create it first — store.client.create_graph_collection({collection_name!r}) "
            "— or omit graph_collection_name to keep the edges in memory, for "
            "this process only."
        )
    return graph


def _normalise_edge(raw: Any) -> Dict[str, Any]:
    """Normalise a raw edge dict to the canonical format.

    Both the native graph and the in-memory list may return edges that are
    missing optional keys.  This function fills every key with a safe default
    so callers never have to guard against ``KeyError``.

    Args:
        raw: Edge mapping as returned by the native graph or stored in
            ``self._edges``.

    Returns:
        Dict with guaranteed keys: id, source, target, label, properties.
    """
    return {
        "id": raw.get("id", 0),
        "source": raw.get("source", 0),
        "target": raw.get("target", 0),
        "label": raw.get("label", ""),
        "properties": raw.get("properties", {}),
    }


#: The payload field ``add_node`` writes itself, and the one a native graph
#: node carries for ``MATCH (n:LABEL)``: a metadata key with either name is
#: refused (:func:`velesdb_common.payload.merge_metadata`).
_NODE_FIELD = "label"
_NATIVE_LABELS = "_labels"


def _extract_graph_metadata(node: Any) -> Dict[str, Any]:
    """The metadata ``load_from_nodes`` gives ``add_node`` for a LlamaIndex node.

    The loader's fields (``node_id``, ``text_preview``) and the node's
    metadata whole — lists, dicts and ``None`` included — under the shared
    payload rule: a metadata key the loader writes is refused.

    Raises:
        ValueError: naming a metadata key that is one of the loader's fields.
    """
    content = node.get_content() if hasattr(node, "get_content") else None
    fields = {"node_id": node.node_id, "text_preview": content[:200] if content else ""}
    return merge_metadata(
        fields, getattr(node, "metadata", None), reserved=(_NODE_FIELD, _NATIVE_LABELS)
    )


def _related_node_ids(related: Any) -> List[str]:
    """Node ids a relationship points at: one ``RelatedNodeInfo``, or a list (``CHILD``)."""
    items = related if isinstance(related, list) else [related]
    return [item.node_id for item in items]


def _relation_edge(label: str, source_id: int, target_id: int) -> Dict[str, Any]:
    """The edge for one relationship between two loaded graph nodes.

    Its id derives from the label and both endpoints, the way the LangChain
    loader derives a relation's, so reloading the same relationship always
    names the same edge.
    """
    return {
        "id": _generate_id(f"{source_id}->{target_id}", label),
        "source": source_id,
        "target": target_id,
        "label": label,
        "properties": {},
    }


def _relation_edges(
    node: Any, source_id: int, resolve: Callable[[str], Optional[int]]
) -> Tuple[List[Dict[str, Any]], int]:
    """Edges for ``node.relationships`` whose target ``resolve`` finds in the graph.

    ``resolve`` maps a LlamaIndex node id to its graph node id, or ``None``
    when the graph holds no such node. Returns the edges and the number of
    relationships skipped because their target is not in the graph (an edge
    to it would dangle).
    """
    edges: List[Dict[str, Any]] = []
    skipped = 0
    for kind, related in node.relationships.items():
        for target in _related_node_ids(related):
            target_id = resolve(target)
            if target_id is None:
                skipped += 1
                logger.debug(
                    "Skipping %s relationship %s -> %s: target not in the graph.",
                    kind.name, node.node_id, target,
                )
                continue
            edges.append(_relation_edge(kind.name, source_id, target_id))
    return edges, skipped


class GraphLoader:
    """Load entities and relations into VelesDB's Knowledge Graph.

    Provides methods to add nodes and edges to a VelesDB collection's
    graph layer, enabling Knowledge Graph construction from LlamaIndex data.

    With ``graph_collection_name``, nodes and edges are written directly to
    that persistent graph collection of the vector store's database, via the
    native Python bindings (no REST server needed); the collection must
    exist. Without it, edges go to an in-memory graph store that lives as
    long as the loader, a node
    with a vector to the vector store's collection, and a node without one —
    every node ``load_from_nodes`` loads — to the metadata collection beside
    it, ``node_collection_name(vector_store.collection_name)``, created on
    first use: a vector collection's rows are its vectors, and core refuses a
    payload without one there (``VELES-016``).

    Args:
        vector_store: VelesDBVectorStore instance.
        graph_collection_name: Name of the native graph collection to write
            nodes and edges to. ``None`` keeps the edges in an in-memory
            graph store.

    Raises:
        ValueError: If ``graph_collection_name`` names no graph collection
            of the vector store's database.

    A write the graph refuses raises, for nodes and edges alike, and a read
    answers from the graph or raises.

    Example:
        >>> loader = GraphLoader(vector_store, graph_collection_name="kg")
        >>> loader.add_node(node_id=1, label="PERSON", metadata={"name": "John"})
        >>> loader.add_edge(edge_id=1, source=1, target=2, label="KNOWS")
        >>> edges = loader.get_edges(label="KNOWS")
    """

    def __init__(
        self,
        vector_store: "VelesDBVectorStore",
        graph_collection_name: Optional[str] = None,
    ) -> None:
        """Initialize GraphLoader with a VelesDBVectorStore."""
        self._vector_store = vector_store
        self._default_dimension = 384
        # The edges the in-memory graph store accepted: what ``get_edges``
        # reads without a native graph. Empty with one — the graph is read.
        self._edges: List[Dict[str, Any]] = []
        self._node_collection: Optional[Any] = None

        self._native_graph: Optional[Any] = None
        if graph_collection_name is not None:
            self._native_graph = _open_native_graph(vector_store, graph_collection_name)

        # Without a native graph, edges live in an in-memory graph store.
        self._graph_store = None if self._native_graph is not None else _GraphStore()

    def add_node(
        self,
        node_id: int,
        label: str,
        metadata: Optional[Dict[str, Any]] = None,
        vector: Optional[List[float]] = None,
    ) -> None:
        """Add a node to the graph.

        With a native graph collection the node is upserted into it, next to
        the edges. Otherwise a node with a vector is stored in the vector
        store's collection and one without in its companion metadata
        collection (see the class docstring). A failed write raises.

        Args:
            node_id: Unique node ID.
            label: Node label (type, e.g., "PERSON", "DOCUMENT").
            metadata: Optional node properties, stored whole. A key the
                loader writes (``label``, ``_labels``) is a ``ValueError``.
            vector: Optional embedding vector for the node. An empty one is
                no vector: the node is stored as one without (core refuses
                an empty vector where it requires one, ``VELES-016``). A
                native graph collection created without embeddings stores
                the node without it.

        Example:
            >>> loader.add_node(
            ...     node_id=1,
            ...     label="PERSON",
            ...     metadata={"name": "John", "age": 30}
            ... )
        """
        payload = merge_metadata({_NODE_FIELD: label}, metadata, reserved=(_NATIVE_LABELS,))
        vector = vector or None
        if self._native_graph is not None:
            self._add_native_node(node_id, label, payload, vector)
            return

        if vector is None:
            self._nodes_without_vector().upsert_metadata([{
                "id": node_id,
                "payload": payload,
            }])
            return

        self._get_collection(dimension=len(vector)).upsert([{
            "id": node_id,
            "vector": vector,
            "payload": payload,
        }])

    def _nodes_without_vector(self) -> Any:
        """The companion metadata collection, got or created on first use.

        Raises:
            ValueError: The vector store exposes no database to hold it.
        """
        if self._node_collection is None:
            db = _store_database(self._vector_store)
            if db is None:
                raise ValueError(
                    "Vector store exposes no database; cannot store graph nodes "
                    "without a vector."
                )
            name = node_collection_name(self._vector_store.collection_name)
            # `is None`, not `or`: an empty collection is falsy (`len() == 0`).
            collection = db.get_collection(name)
            if collection is None:
                collection = db.create_metadata_collection(name)
            self._node_collection = collection
        return self._node_collection

    def _add_native_node(
        self,
        node_id: int,
        label: str,
        payload: Dict[str, Any],
        vector: Optional[List[float]],
    ) -> None:
        """Upsert a node into the native graph collection.

        Core refuses an edge whose source or target has no node in the same
        collection (``NodeNotFound``, issue #1470), so nodes go where their
        edges go: one graph collection, as the LangChain loader writes it.
        ``_labels`` is what ``MATCH (n:LABEL)`` matches on; it is set from
        ``label``, and a ``_labels`` key in the node's metadata is refused
        before this (``add_node``).
        """
        if not self._native_graph.has_embeddings:
            vector = None
        self._native_graph.upsert_node(node_id, {**payload, "_labels": [label]}, vector)

    def add_edge(
        self,
        edge_id: int,
        source: int,
        target: int,
        label: str,
        metadata: Optional[Dict[str, Any]] = None,
    ) -> None:
        """Add an edge to the graph.

        Args:
            edge_id: Unique edge ID.
            source: Source node ID.
            target: Target node ID.
            label: Edge label (relationship type, e.g., "KNOWS", "WORKS_AT").
            metadata: Optional edge properties.

        Raises:
            velesdb.EdgeExistsError: If another edge is stored under
                ``edge_id``. The identical edge added again is not an error.
            Exception: Whatever the graph raises for an edge it refuses (an
                empty label, an endpoint that is not a node of the graph
                collection, an id it cannot store); nothing is kept then.

        Example:
            >>> loader.add_edge(
            ...     edge_id=1,
            ...     source=100,
            ...     target=200,
            ...     label="KNOWS",
            ...     metadata={"since": "2024-01-01"}
            ... )
        """
        edge = {
            "id": edge_id,
            "source": source,
            "target": target,
            "label": label,
            "properties": metadata or {},
        }
        try:
            self._write_edge(edge)
        except _EdgeExistsError:
            if self._stored_edge(edge_id, label) != edge:
                raise

    def _write_edge(self, edge: Dict[str, Any]) -> None:
        """Hand ``edge`` to the graph; a refusal propagates and nothing is kept."""
        if self._native_graph is not None:
            self._native_graph.add_edge(edge)
            return
        self._graph_store.add_edge(edge)
        self._edges.append(edge)

    def _stored_edge(self, edge_id: int, label: str) -> Optional[Dict[str, Any]]:
        """The edge stored under ``edge_id`` with ``label``, or ``None``."""
        stored = self._edges
        if self._native_graph is not None:
            stored = self._native_graph.get_edges(label)
        for raw in stored:
            edge = _normalise_edge(raw)
            if edge["id"] == edge_id and edge["label"] == label:
                return edge
        return None

    def get_edges(
        self,
        label: Optional[str] = None,
    ) -> List[Dict[str, Any]]:
        """Get edges from the graph.

        With a native graph collection the edges are read from it — the
        ones this loader wrote and the ones written before it — and a read
        the graph fails raises. Without one, they are the edges this
        loader's in-memory graph store accepted.

        Args:
            label: Optional filter by edge label.  Forwarded to the native graph
                when available so filtering happens at the storage layer.

        Returns:
            List of edge dictionaries with id, source, target, label, properties.

        Example:
            >>> edges = loader.get_edges(label="KNOWS")
            >>> for edge in edges:
            ...     print(f"{edge['source']} -> {edge['target']}")
        """
        if self._native_graph is not None:
            return [_normalise_edge(e) for e in self._native_graph.get_edges(label)]
        if label is not None:
            return [_normalise_edge(e) for e in self._edges if e.get("label") == label]
        return [_normalise_edge(e) for e in self._edges]

    def load_from_nodes(
        self,
        nodes: List[Any],
        node_label: str = "DOCUMENT",
        extract_relations: bool = False,
    ) -> Dict[str, int]:
        """Load LlamaIndex nodes as graph nodes, and optionally their relationships.

        Each node becomes a graph node labelled ``node_label``. With a native
        graph collection its id is the node's VelesDB point id,
        ``point_id(node.node_id)`` — the id ``VelesDBVectorStore`` stores
        it under and ``GraphRetriever`` expands from — so the graph is
        reachable from vector search results. Without one, nodes go to the
        vector store's companion metadata collection (see the class
        docstring) under ``stable_hash_id(f"{node_label}:{node.node_id}")``.
        A node that fails to write raises: the call stops there, with the
        nodes before it written.

        With ``extract_relations=True``, every entry of a loaded node's
        ``relationships`` (``SOURCE``, ``PREVIOUS``, ``NEXT``, ``PARENT``,
        ``CHILD``) becomes an edge from that node to its target, labelled with
        the relationship kind's name (``"NEXT"``, ...), when the target is in
        the graph: loaded by the same call, or — with a native graph
        collection — already a node of it (loaded by an earlier call). Any
        other relationship is skipped, counted in ``skipped_relations``, and
        never written as a dangling edge. Edge ids are deterministic, and an
        edge already in the graph is left as it is, so loading the same nodes
        again writes nothing new and returns the same counts. An edge that
        fails to write raises, like a node: the call stops there.

        Args:
            nodes: List of LlamaIndex BaseNode objects.
            node_label: Label to assign to all nodes. Defaults to "DOCUMENT".
            extract_relations: Write the nodes' relationships as edges.
                Defaults to ``False`` (nodes only).

        Returns:
            Dictionary with counts: ``{"nodes": n, "edges": m,
            "skipped_relations": k}`` — ``edges`` is the number of distinct
            relationship edges the graph holds for this call (written now or
            by an earlier load); both are 0 when ``extract_relations`` is
            ``False``.

        Example:
            >>> from llama_index.core.schema import TextNode
            >>> nodes = [TextNode(text="Hello", id_="1")]
            >>> counts = loader.load_from_nodes(nodes, extract_relations=True)
        """
        loaded = self._load_graph_nodes(nodes, node_label)
        counts = {"nodes": len(loaded), "edges": 0, "skipped_relations": 0}
        if extract_relations:
            counts["edges"], counts["skipped_relations"] = self._load_relations(loaded)
        return counts

    def _graph_node_id(self, node_id: str, node_label: str) -> int:
        """The graph node id of the LlamaIndex node ``node_id`` (see ``load_from_nodes``)."""
        if self._native_graph is not None:
            return point_id(node_id)
        return _generate_id(node_id, node_label)

    def _load_graph_nodes(
        self, nodes: List[Any], node_label: str
    ) -> List[Tuple[Any, int]]:
        """Add each node to the graph; return ``(node, graph id)`` for each.

        Every node's payload is built first, so a metadata key the loader
        refuses raises before any node is written. A failed write raises: a
        node silently left out would leave the relationships to it skipped
        and the counts wrong.
        """
        prepared = [
            (node, self._graph_node_id(node.node_id, node_label), _extract_graph_metadata(node))
            for node in nodes
        ]
        for _, node_id, metadata in prepared:
            self.add_node(node_id=node_id, label=node_label, metadata=metadata)
        return [(node, node_id) for node, node_id, _ in prepared]

    def _resolve_target(self, target: str, graph_ids: Dict[str, int]) -> Optional[int]:
        """The graph node id of relationship target ``target``, or ``None``.

        A target loaded by this call resolves from ``graph_ids``. Otherwise a
        native graph collection is asked whether it already holds the node
        (``id in graph``: a node the graph stores and reads, with an embedding,
        a payload or both). The in-memory graph store holds no nodes, so there
        only same-call targets resolve.
        """
        if target in graph_ids:
            return graph_ids[target]
        if self._native_graph is None:
            return None
        target_id = point_id(target)
        return target_id if target_id in self._native_graph else None

    def _load_relations(self, loaded: List[Tuple[Any, int]]) -> Tuple[int, int]:
        """Write the relationships of ``loaded`` nodes as edges.

        Returns (distinct edges the graph holds, relationships skipped).
        """
        graph_ids = {node.node_id: graph_id for node, graph_id in loaded}

        def resolve(target: str) -> Optional[int]:
            return self._resolve_target(target, graph_ids)

        held: Set[int] = set()
        skipped = 0
        for node, graph_id in loaded:
            edges, node_skipped = _relation_edges(node, graph_id, resolve)
            skipped += node_skipped
            for edge in edges:
                self._ensure_edge(edge)
                held.add(edge["id"])
        if skipped:
            logger.info(
                "Skipped %d relationship(s) whose target is not in the graph.",
                skipped,
            )
        return len(held), skipped

    def _ensure_edge(self, edge: Dict[str, Any]) -> None:
        """Write the relationship ``edge`` unless the graph already holds its id.

        A relationship edge's id derives from its label and endpoints, so an
        id the graph holds is this edge: ``has_edge``, or an
        ``EdgeExistsError`` when another writer added it between the check
        and the write, means there is nothing to do. Any other failure
        propagates.
        """
        store = self._native_graph if self._native_graph is not None else self._graph_store
        if store.has_edge(edge["id"]):
            return
        try:
            self._write_edge(edge)
        except _EdgeExistsError:
            pass

    def _get_collection(self, dimension: Optional[int] = None):
        """Get or lazily initialize the underlying collection."""
        collection = getattr(self._vector_store, "_collection", None)
        if collection is not None:
            return collection

        get_collection = getattr(self._vector_store, "_get_collection", None)
        if get_collection is None:
            raise ValueError(
                "Vector store does not expose _get_collection; cannot initialize collection."
            )

        resolved_dimension = dimension or getattr(self._vector_store, "_dimension", None)
        if resolved_dimension is None:
            resolved_dimension = self._default_dimension

        collection = get_collection(int(resolved_dimension))
        if collection is None:
            raise ValueError("Failed to initialize collection from vector store")
        return collection
