# LlamaIndex VelesDB Integration

[![PyPI](https://img.shields.io/pypi/v/llama-index-vector-stores-velesdb)](https://pypi.org/project/llama-index-vector-stores-velesdb/)
[![License](https://img.shields.io/badge/license-MIT-blue)](./LICENSE)

VelesDB vector store integration for [LlamaIndex](https://www.llamaindex.ai/) — the vector-recall face of **VelesDB, the explainable, local-first memory engine for AI agents.** For the connected `why()` recall trail across typed links, see [velesdb-memory](../../crates/velesdb-memory/README.md) and the [LangGraph integration](../langgraph/README.md).

## Features

- 🚀 **Sub-millisecond search** — SIMD-optimized vector retrieval
- 📦 **Self-contained** — Single VelesDB binary, no external services required
- 🔒 **Local-first** — All data stays on your machine
- 🧠 **RAG-ready** — Built for Retrieval-Augmented Generation
- 🔀 **Multi-Query Fusion** — Native MQG support with RRF/Weighted strategies
- 🌊 **Streaming inserts** — Backpressure-aware streaming ingestion through VelesDB's bounded-channel API

## Installation

```bash
pip install llama-index-vector-stores-velesdb
```

## Quick Start

```python
from llama_index.core import SimpleDirectoryReader, StorageContext, VectorStoreIndex
from llamaindex_velesdb import VelesDBVectorStore

# Create vector store
vector_store = VelesDBVectorStore(
    path="./velesdb_data",
    collection_name="my_docs",
    metric="cosine",
)

# Wrap it in a StorageContext. This step is required: from_documents()
# ignores a bare vector_store= keyword and would silently index into an
# in-memory store, leaving the VelesDB collection empty.
storage_context = StorageContext.from_defaults(vector_store=vector_store)

# Load and index documents — chunks are written to VelesDB
documents = SimpleDirectoryReader("./data").load_data()
index = VectorStoreIndex.from_documents(
    documents,
    storage_context=storage_context,
)

# Query
query_engine = index.as_query_engine()
response = query_engine.query("What is VelesDB?")
print(response)
```

## Usage with Existing Index

```python
from llama_index.core import VectorStoreIndex

# A store whose collection already holds nodes needs no documents. In a later
# process, open it the same way first:
#     vector_store = VelesDBVectorStore(path="./velesdb_data", collection_name="my_docs")
index = VectorStoreIndex.from_vector_store(vector_store)

# Query
query_engine = index.as_query_engine()
response = query_engine.query("Summarize the key points")
```

The embedding model and the LLM are LlamaIndex's own settings
(`Settings.embed_model`, `Settings.llm`); the store brings neither. The
examples below continue this session — `vector_store` and `index` are the
ones created above — and embed with `Settings.embed_model`.

## API Reference

### VelesDBVectorStore

<!-- not run: a signature, not a statement -->
```python
VelesDBVectorStore(
    path: str = "./velesdb_data",      # Database directory
    collection_name: str = "llamaindex", # Collection name
    metric: str = "cosine",             # Distance metric
    storage_mode: str = None,           # Storage / quantization mode (None: the stored one)
    search_quality: str = None,         # Quality preset (see below)
)
```

**Parameters:**

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `path` | `str` | `"./velesdb_data"` | Path to database directory |
| `collection_name` | `str` | `"llamaindex"` | Name of the collection |
| `metric` | `str` | `"cosine"` | Distance metric: `cosine`, `euclidean`, `dot` (aliases: `dotproduct`, `inner`, `ip`), `hamming`, `jaccard` |
| `storage_mode` | `str \| None` | `None` | `None` asks for no mode: the stored collection's is used, and a new collection is `full`. Storage mode: `full`/`f32`, `sq8`/`int8` (4× compression), `binary`/`bit` (32× compression), `pq` (2× dim/m compression), `rabitq` (32× compression with scalar correction) |
| `search_quality` | `str \| None` | `None` | Quality preset: `fast`, `balanced`, `accurate`, `perfect`, `autotune`, `custom:N`, `adaptive:MIN:MAX` |

`metric` and `storage_mode` create the collection. On a collection that
already exists they must be its own (any alias of it is accepted): a store
built with another value raises a `ValueError` on first use, naming the
stored value and the argument to pass. A vector of another dimension than
the stored collection's is refused the same way. `storage_mode=None` (the
default) is not compared: the store opens a stored collection whatever its
mode.

**Methods:**

| Method | Description |
|--------|-------------|
| **Core Operations** | |
| `add(nodes, sparse_vectors=None)` | Add nodes with embeddings, and one sparse vector per node when given |
| `add_bulk(nodes)` | Bulk insert (faster for large batches); dense vectors and payloads only |
| `enable_streaming(config=None)` | Enable the streaming channel `stream_insert` and `add_streaming` need; call it once before them (it creates no collection). Takes an optional `velesdb.StreamingIngestConfig`. A streamed node becomes readable shortly after the insert returns, not before |
| `add_streaming(nodes, batch_size=100, sparse_vectors=None)` | Stream-insert embedded nodes in batches via the ingestion channel; returns node IDs |
| `stream_insert(nodes, sparse_vectors=None)` | Send embedded nodes through `Collection.stream_insert` in one call (append-only) |
| `delete(ref_doc_id)` | Delete the nodes of a document: every node whose source document is `ref_doc_id`, and no other, as `SimpleVectorStore` does. A node whose id is `ref_doc_id` stays, and so does a node without a source document (it belongs to no document): `delete_nodes([node_id])` removes it |
| `delete_nodes(node_ids=None, filters=None)` | Delete nodes by their IDs, by metadata filters, or by both. A call that designates every node is refused — that is `clear()` |
| `clear()` | Delete every node; the collection stays, with its dimension, metric and storage mode |
| `delete_collection()` | Drop the collection itself, by name (a store built with other settings than the stored collection's drops it too); every store on this path in this process sees the drop, and the next `add` creates it again with the store's settings. Returns whether a collection was dropped |
| `get_nodes(node_ids=None, filters=None)` | Retrieve nodes by their IDs, by metadata filters, or by both |
| `get_nodes_by_int_ids(int_ids)` | Retrieve nodes by VelesDB internal point IDs |
| `flush()` | Flush pending changes to disk |
| **Search** | |
| `query(query)` | Run a `VectorStoreQuery` — dense, hybrid or text, see [Query modes](#query-modes) |
| `query_with_score_threshold(query, score_threshold=0.0)` | Query keeping only results with similarity ≥ threshold (every threshold is applied, `0.0` and negative ones included) |
| `batch_query(queries)` | Run several dense queries in one engine call; each keeps its own top-k, filters and `doc_ids` (`node_ids` restricts nothing, as in `query`) |
| `multi_query_search(query_embeddings, ...)` | **Multi-query fusion search** ⭐ NEW |
| `hybrid_query(query_str, query_embedding, ...)` | Hybrid vector+BM25 search |
| `text_query(query_str, ...)` | Full-text BM25 search |
| `contains_text_search(collection, column, keyword, k=10)` | VelesQL `CONTAINS_TEXT` substring search on a column |
| `velesql(query_str, params)` | Execute VelesQL query |
| `match_query(query_str, params)` | Execute a VelesQL `MATCH` query; returns `VectorStoreQueryResult` |
| **Utilities** | |
| `get_collection_info()` | Get collection metadata |
| `is_empty()` | Check if collection is empty |
| `scroll(cursor=None, batch_size=None)` | Read all points in stable batches without a query vector; without a `batch_size`, a batch is 100 points, or the database's `search.max_results` when that is lower |

A method reads the keyword arguments named above and refuses any other with a `TypeError` — a misspelt `sparse_vector=` does not write the nodes without their sparse vectors, and `VelesDBVectorStore(dimension=...)` is refused: the dimension is the one of the first vectors written.

A node's metadata is stored whole next to its text, in one flat payload: lists, nested dicts and `None` included. Beside it the store keeps the node as LlamaIndex serialises it (`node_to_metadata_dict`, under `_node_content` and `_node_type`), and reads it back with `metadata_dict_to_node`: a node comes back as the class it was written as (`IndexNode` with its `index_id`), with its relationships (source, previous, next, parent, child), character offsets, templates and `excluded_*_metadata_keys`. The store writes `text`, `node_id`, `ref_doc_id`, `_node_content` and `_node_type` itself, so a metadata key with one of those names is refused with a `ValueError`; `ref_doc_id` comes back as the node's source relationship, not as metadata. A point written by an earlier version, without `_node_content`, still reads, as a `TextNode` rebuilt from its text, id, source document and metadata. Every node of a write must carry an embedding.

**One database directory, one process.** Within a process, every store, graph loader, graph retriever and memory
on the same `path` shares one database handle (`velesdb_common.database`):
`VelesDBVectorStore.from_dict(store.to_dict())` beside the first store, or one store per collection, work side by side. The same engine `config`, by value, may be given to each; another one is
refused. The LangGraph memory tools (`make_memory_tools`) need a directory of their own: a
store on theirs, or they on a store's, raises a `ValueError` that says so. Across processes the engine's lock
remains — a second process that opens the directory gets
`[VELES-031] Database is already opened by another process`; serve several
processes from one `velesdb-server` instead.

## Advanced Features

### Multi-Query Fusion (MQG)
Search with multiple query embeddings and fuse results using various strategies.
Perfect for RAG pipelines using Multiple Query Generation (MQG).

```python
from llama_index.core import Settings

# One embedding per reformulation of the question
emb1, emb2, emb3 = Settings.embed_model.get_text_embedding_batch(
    ["travel to Greece", "Greek vacation", "Athens trip"]
)

# Basic usage with RRF (Reciprocal Rank Fusion)
results = vector_store.multi_query_search(
    query_embeddings=[emb1, emb2, emb3],  # Multiple query reformulations
    similarity_top_k=10,
    fusion="rrf",
    fusion_params={"k": 60}
)

# With weighted fusion (like SearchXP's scoring)
results = vector_store.multi_query_search(
    query_embeddings=[emb1, emb2],
    similarity_top_k=10,
    fusion="weighted",
    fusion_params={
        "avg_weight": 0.6,   # Average score weight
        "max_weight": 0.3,   # Maximum score weight  
        "hit_weight": 0.1,   # Hit ratio weight
    }
)

for node in results.nodes:
    print(f"{node.metadata}: {node.text[:50]}...")
```

**Fusion Strategies:**
- `"rrf"` - Reciprocal Rank Fusion (default, robust to score scale differences)
- `"average"` - Mean score across all queries
- `"maximum"` - Maximum score from any query
- `"weighted"` - Custom combination of avg, max, and hit ratio
- `"relative_score"` - Linear blend of dense and sparse scores

`fusion_params` holds only the keys the named strategy reads — `k` for `rrf`;
`weights` and `k` for `weighted_rrf`; none for `average` and `maximum`;
`avg_weight`, `max_weight`, `hit_weight` for `weighted`; `dense_weight`,
`sparse_weight` for `relative_score`. Any other key is refused with a
`ValueError` naming it, where the engine would ignore it and build the
strategy's defaults.

```python
# Relative Score Fusion
results = vector_store.multi_query_search(
    query_embeddings=[emb1, emb2],
    similarity_top_k=10,
    fusion="relative_score",
    fusion_params={"dense_weight": 0.7, "sparse_weight": 0.3}
)
```

**Similarities are higher-is-closer on every search path.** A raw score of a
distance metric (`euclidean`, `hamming`) becomes `1 / (1 + d)`; cosine, dot and
Jaccard scores pass through. Fused and text scores keep the direction core
gives them: `rrf` and `relative_score` fusion, `hybrid_query` (RRF of vector and
BM25 ranks), `text_query` (BM25) and dense + sparse `query(..., sparse_vector=...)`
scores are already higher-is-better and pass through unchanged, while
`average`, `maximum` and `weighted` fusion keep the metric's units and are
mapped like a raw score on a distance metric. `velesql()` reads its scores in
the metric's direction, the direction of a `NEAR` score.

### Advanced Search

#### `search_quality` — Quality Presets

Control the recall/latency trade-off of the dense searches with a single
parameter set at construction time or overridden per-call via `query()` kwargs.

```python
from llama_index.core.vector_stores.types import VectorStoreQuery

# Set once on the store — applies to every dense query() and to query_ids()
tuned = VelesDBVectorStore(
    path="./tuned_data",
    search_quality="accurate",   # higher recall at the cost of latency
)

embedding = Settings.embed_model.get_query_embedding("machine learning")
q = VectorStoreQuery(query_embedding=embedding, similarity_top_k=10)
results = tuned.query(q)

# Override per-call via kwargs
results = tuned.query(q, search_quality="fast")
```

Accepted values:

| Value | Description |
|-------|-------------|
| `"fast"` | Lowest latency, reduced recall |
| `"balanced"` | Balanced latency/recall |
| `"accurate"` | Higher recall, higher latency |
| `"perfect"` | Exhaustive search, maximum recall |
| `"autotune"` | Runtime-adaptive quality |
| `"custom:N"` | Explicit ef_search (e.g. `"custom:256"`) |
| `"adaptive:MIN:MAX"` | Adaptive ef range (e.g. `"adaptive:32:512"`) |

The preset applies next to a filter too. It applies where the engine tunes a
search with one: `query()` in the default mode (and the retrievers and
`query_with_score_threshold`, which run through it) and `query_ids()`. The
engine takes no preset for the others, and the store's default is not
applied to them: `batch_query()` (one engine batch), `multi_query_search()`
(fused queries), `query_with_ef()` (its `ef_search` is the setting), the
`TEXT_SEARCH` and `HYBRID` modes, `hybrid_query()` and `text_query()` (BM25),
and a dense + sparse search (`sparse_vector=...`), where a `search_quality`
passed in the same call is refused with a `ValueError`.

#### Dense + sparse search

```python
from llama_index.core.schema import TextNode

nodes = [
    TextNode(id_="alpha", text="alpha", metadata={"category": "ai", "tags": ["ai", "search"]}),
    TextNode(id_="beta", text="beta", metadata={"category": "draft", "tags": ["ai"]}),
]
for node in nodes:
    node.embedding = Settings.embed_model.get_text_embedding(node.text)

vector_store.add(nodes, sparse_vectors=[{4: 1.0}, {7: 0.5}])

sparse_result = vector_store.query(
    VectorStoreQuery(query_embedding=embedding, similarity_top_k=2, filters=None),
    sparse_vector={4: 1.0},
)
```

The two rankings are fused by the engine (the scores are fused scores, higher
is better under every metric), and `filters` restricts both. A search that cannot run
— the collection holds no sparse vectors, `sparse_index_name` names an index
that does not exist — raises the engine's error (`ValueError`, `VELES-009`):
the dense results are not returned in its place. `sparse_index_name` without
`sparse_vector` is refused.

#### `query_with_ef(query_embedding, ef_search, top_k)`

Search with an explicit HNSW `ef_search` parameter to trade query latency for recall.

```python
# Higher ef_search = better recall, slower query
results = vector_store.query_with_ef(
    query_embedding=embedding,
    ef_search=256,
    top_k=10
)
```

#### `query_ids(query_embedding, top_k)`

Search returning only node ids: the ids `query()` returns and `get_nodes()`
takes, closest first.

```python
ids = vector_store.query_ids(query_embedding=embedding, top_k=50)
# ["alpha", "beta", ...]
found = vector_store.get_nodes(ids)
```

### Query modes

`query()` reads every field of the `VectorStoreQuery` LlamaIndex hands it, or
refuses the query — so a retriever option is never silently dropped:

| Field | What the store does with it |
|-------|-----------------------------|
| `mode` | `DEFAULT` runs a dense search, `HYBRID` a dense + BM25 search on `query_str`, `TEXT_SEARCH` a BM25 search on `query_str`. Any other mode (`SPARSE`, `MMR`, `SEMANTIC_HYBRID`, ...) is a `ValueError` naming it |
| `query_embedding` | Required in `DEFAULT` and `HYBRID`; a query without one is a `ValueError`, not an empty result |
| `query_str` | Required in `HYBRID` and `TEXT_SEARCH` |
| `similarity_top_k` | Number of results; below 1 is refused |
| `filters`, `doc_ids` | Restrict the query together, in every mode. An empty id list restricts nothing |
| `node_ids` | Restricts nothing. Some LlamaIndex stores restrict a query to it; this one cannot tell the list `VectorStoreIndex.as_retriever()` fills in from a restriction the caller asked for. The retriever fills it from the index's `nodes_dict`, which for a store that keeps the text holds only the nodes LlamaIndex keeps itself (an `IndexNode`, an `ImageNode`), so restricting to it would hide every text node. The trade-off: a `node_ids` the caller sets is not honoured either. To restrict a query to given nodes, filter on the `node_id` key: `MetadataFilter(key="node_id", operator=FilterOperator.IN, value=[...])`. A point written without this store (no `node_id` in its payload) is read as the node whose id is the decimal of its point id; such a filter does not select it, and `get_nodes(ids)` and `delete_nodes(ids)` alone reach it — `node_ids` with a filter there is refused with a `ValueError` instead of answering "nothing" |
| `alpha` | `HYBRID`: weight of the vector ranking (0.0–1.0, default 0.5). Refused in the other modes |
| `hybrid_top_k` | `HYBRID`: number of results, in place of `similarity_top_k`. Refused in the other modes |
| `sparse_top_k`, `mmr_threshold`, `output_fields`, `embedding_field` | Refused when set: the store has nothing to do with them |

The same applies through a retriever:

```python
retriever = index.as_retriever(
    vector_store_query_mode="hybrid",
    alpha=0.7,
    similarity_top_k=5,
    doc_ids=["report-2026"],
)
retrieved = retriever.retrieve("vector database recall")

# Keyword arguments of query() go through vector_store_kwargs.
retriever = index.as_retriever(vector_store_kwargs={"search_quality": "accurate"})
```

In the default mode `query()` reads `sparse_vector`, `sparse_index_name` and
`search_quality` from its keyword arguments; the text modes read none. Any
other keyword is a `TypeError`. `batch_query` runs dense queries only.

### Metadata Filters

`VectorStoreQuery.filters` takes a LlamaIndex `MetadataFilters`, nested ones
included:

```python
from llama_index.core.vector_stores.types import (
    FilterCondition, FilterOperator, MetadataFilter, MetadataFilters, VectorStoreQuery,
)

filters = MetadataFilters(
    filters=[
        MetadataFilter(key="category", operator=FilterOperator.NE, value="draft"),
        MetadataFilters(
            filters=[
                MetadataFilter(key="tags", operator=FilterOperator.CONTAINS, value="ai"),
                MetadataFilter(key="title", operator=FilterOperator.TEXT_MATCH, value="vector"),
            ],
            condition=FilterCondition.OR,
        ),
    ],
)
filtered = vector_store.query(
    VectorStoreQuery(query_embedding=embedding, similarity_top_k=5, filters=filters)
)
# "alpha": not a draft, and tagged "ai"
```

A filter selects the nodes LlamaIndex's own reference
(`llama_index.core.vector_stores.utils.build_metadata_filter_fn`) selects: a
node without the key is selected by `!=`, `NIN` and `IS_EMPTY` and by no
other operator, and
`FilterCondition.NOT` selects the nodes none of its filters selects. That
holds on every `velesdb` the package admits — the translation does not lean on
the engine's own reading of an absent field, which is not the same from one
release to the next; the tests compare generated filters with the reference on
the floor wheel and on the current engine.

| Operator | Meaning |
|----------|---------|
| `EQ`, `NE`, `GT`, `GTE`, `LT`, `LTE` | Comparison with the metadata value |
| `IN` / `NIN` | The metadata value is / is not one of the list (`NIN` selects a node without the key) |
| `CONTAINS` | The metadata value is a **list** that has the value as a member, or a **string** that has it as a substring |
| `ANY` / `ALL` | The metadata value holds one / every value of the list, each as `CONTAINS` reads it; `ALL` of an empty list selects every node with the key |
| `TEXT_MATCH` | The metadata value is a **string** that has the value as a substring |
| `TEXT_MATCH_INSENSITIVE` | The same, case ignored; `%`, `_` and `\` in the value are matched as themselves |
| `IS_EMPTY` | The node has no value for the key, or `""`, or `[]` |

What differs from the reference:

- A boolean is not a number: Python has `True == 1`, the engine keeps them
  apart, so `flag == 1` does not select a node whose `flag` is `True`.
  `MetadataFilter` takes no boolean value; a filter object of another type
  that orders a field against a boolean is refused, because the releases the
  package admits do not order booleans the same way.
- An ordering against a metadata value of another type (a list, a string
  against a number), and a `CONTAINS`, `ANY`, `ALL` or `TEXT_MATCH*` on a
  number, select nothing where the reference raises `TypeError`.
- `TEXT_MATCH_INSENSITIVE` folds case as the installed engine does. On a few
  characters outside ASCII (a final `ς`, a dotted `İ`) that can differ from
  Python's `str.lower()`, and the releases the package admits do not fold
  them alike.
- An ordering of a list against a list (`tags < ["y"]`) selects nothing; the
  reference compares the two lists as Python does, item by item.
- `CONTAINS` on a dict value selects nothing; the reference tests whether the
  value is one of the dict's keys.
- A key with a dot is a path into nested metadata: `a.b` reads `b` inside a
  `{"a": {...}}` value, where the reference reads a key named `"a.b"`. A key
  that holds a dot cannot be filtered on.
- `ANY`, `ALL` and `CONTAINS` refuse `None` as a value to look for, with a
  `ValueError`.

A plain `{key: value}` dict is one equality per key. A dict with a
`"condition"` key is an engine filter and is passed through as it is, for
what `MetadataFilters` cannot say (`{"condition": {"type": "ilike", "field":
"title", "pattern": "vec%"}}`) — its meaning is then the installed engine's.

### Streaming inserts

The streaming inserts go through the engine's bounded ingestion channel, which
has to be enabled on the store first — once per open store, before the first
streaming insert, including on a store that has no collection yet:

```python
streamed_nodes = [TextNode(id_="gamma", text="gamma"), TextNode(id_="delta", text="delta")]
for node in streamed_nodes:
    node.embedding = Settings.embed_model.get_text_embedding(node.text)

vector_store.enable_streaming()
streamed_ids = vector_store.add_streaming(streamed_nodes)
```

`add_streaming` returns the node ids as soon as the nodes are queued. The
channel drains in the background, so a streamed node becomes readable shortly
after the call returns, not before; use `add` when the next line reads what
was written. Without `enable_streaming()` the insert raises
`RuntimeError` ("streaming is not configured …"): on a store with no
collection yet before anything is created, on a stored collection the
engine's own (its streaming may have been enabled without this store).

A write that is refused leaves the database as it was: `batch_size` and the
streaming check come before anything is stored, a vector whose length is
not the others' is refused with `velesdb.DimensionMismatchError` before
anything is sent (one of another length than the stored collection's with a
`ValueError`, as before), and when the engine refuses the first write of a
collection the call created (a value that is not finite), the collection is
dropped again.

### Hybrid Search (Vector + BM25)

```python
# Hybrid search combining semantic and keyword matching
results = vector_store.hybrid_query(
    query_str="machine learning optimization",
    query_embedding=Settings.embed_model.get_query_embedding("machine learning optimization"),
    similarity_top_k=10,
    vector_weight=0.7  # 70% vector, 30% BM25
)
for node in results.nodes:
    print(node.text)
```

### Full-Text Search (BM25)

```python
# Pure keyword-based search without embeddings
results = vector_store.text_query(
    query_str="VelesDB performance",
    similarity_top_k=5
)
```

### Cross-Collection MATCH

The `velesql()` method runs single-collection VelesQL/MATCH queries against the
vector store's own collection:

```python
matched = vector_store.velesql(
    "MATCH (d) WHERE d.category = 'ai' RETURN d.category LIMIT 20"
)
for node in matched.nodes:
    print(node.get_content(), node.metadata["d.category"])
```

The result is a `VectorStoreQueryResult`, like `query()`'s: each match is a
node, and a projected column is in the node's metadata under the name it was
returned as (`d.category`).

`velesql()` returns nodes with similarities, which an aggregate's rows are
not: an aggregate (`COUNT`, `SUM`, `AVG`, `MIN`, `MAX` or `GROUP BY`) raises
`ValueError` there. `aggregate()` returns its rows:

<!-- aggregate: needs a velesdb that returns an aggregate's rows -->
```python
rows = vector_store.aggregate(
    "SELECT category, COUNT(*) FROM my_docs GROUP BY category"
)
# [{"category": "ai", "count": 1}, ...]
```

The published `velesdb` 8.2.0 wheel answers an aggregate with the
collection's points, and one without `GROUP BY` that matches no point with
no row at all: on it `aggregate()` raises a `RuntimeError` that says so,
because neither is the answer (such an aggregate always has exactly one
row).

Every statement method runs on the store's own collection: `velesql()` and
`explain()` run `SELECT` and `MATCH` statements, `match_query()` `MATCH`
statements only, and `aggregate()` `SELECT` statements that aggregate only.
A statement is parsed by the engine's grammar first. Which collections it reads is then decided one of two ways:

- where the installed `velesdb`'s parse names them
  (`ParsedStatement.read_collections()`), that list is the one verdict:
  every collection it names, and the statement's `FROM`, must be the
  store's own. An answer that is not a list of non-empty names (or a
  `read_collections` that is not a method, or raises) is refused by name.
  No rule of the fallback below applies then: a comment, a `--` in a
  literal or a `MATCH (a)<--(b)` the engine reads as the store's is
  admitted;
- on a `velesdb` without it, such as the published 8.2.0 wheel, a
  fail-closed fallback reads the statement token by token (a word inside a
  `'literal'`, or a `"quoted"` or backtick-quoted name, is never taken for
  a clause; comments are not read at all) and refuses every construct whose
  collections the parse does not name, as listed below.

Refused with a `ValueError` before anything runs (the third to sixth items
are the fallback's; with `read_collections()` they are replaced
by "a collection the parse names that is not the store's"):

- a statement that writes or changes the schema (`INSERT`, `UPDATE`,
  `DELETE`, `DROP COLLECTION`, ...) and one that is neither (`SHOW`,
  `FLUSH`, ...) — DDL and DML go through `velesdb.Database.execute_query`,
  which a read method's refusal names. `explain()` and `explain_query()`
  plan reads only and name no remedy for one ("explain() plans reads only:
  a write is refused, not run"): following a remedy would run what was
  handed in to be planned, so nothing is run and nothing is written;
- `SELECT EDGES`, which reads edges, not points: it is not supported here;
- a `FROM`, or a `MATCH` node annotation (`(a@name)`), naming another
  collection — the store's own name is admitted;
- every construct whose collections the parse does not name, whatever they
  name, the store's own included: a `JOIN` (in the text, or reported by
  the parse's `has_joins()` / `join_count`), a `UNION`, `INTERSECT` or
  `EXCEPT`, and a subquery (any `SELECT` past the statement's own) — the
  refusal says what to do (below);
- a bare word that holds `SELECT`, `UNION`, `INTERSECT`, `EXCEPT` or `JOIN`
  anywhere inside it (`UNIONSELECT`, `DESCUNION`, `LEFTJOIN`, `selected`,
  `intersection_count`, `a.joined_at`, a `:Selection` label, a `:JOINED`
  relationship type): the grammar matches its keywords without a word
  boundary, so the word may be one of those constructs. The refusal names
  the one change its place calls for: a space where keywords are run
  together (`SELECTCOUNT(*)`: put a space after `SELECT`), backticks for a
  column, property or `AS` alias name (`` `selected` ``), and a rename for
  a label, a relationship type, a node alias, an `@collection` or a
  `similarity()` field, which have no quoted form;
- a `--` or a `/*` outside a `'literal'` and a quoted name — a comment, or
  an edge arrow such as `<--` in a `MATCH`: the fallback does not read
  comments, so it refuses them where they stand. Inside a literal or a
  quoted name they are text, as the grammar reads them, and are admitted.
  The refusal says what to do (below);
- a `_collection` parameter.

What the fallback's refusals tell you to do depends on the method and on
the statement. For a `SELECT` of points, `Database.execute_query` returns
the rows `velesql()` returns, so a refusal of `velesql()` names it there
(an edge arrow excepted: its refusal names the rewrite). It is never named
for an aggregate (on 8.2.0 it answers one with points) or a
`MATCH` (it refuses one without a target collection), nor by
`match_query()`, `aggregate()`, `explain()` or `explain_query()`. Those
refusals say what to change in the statement: remove the `--` comment,
write an edge arrow `<--` as `<-[]-` (in a `MATCH` and in a `WHERE MATCH`
alike; a `<--` after a call or a parenthesised value, as in
`HAVING COUNT(*)<-- c`, is a comment), run each `SELECT` of a `UNION`, `INTERSECT` or `EXCEPT` through the
method on its own, drop the `JOIN`, replace the subquery with the value it
selects, put a space, quote or rename the name — and name the method that runs the changed
statement when it is another one: `aggregate()` for an aggregate handed to
`velesql()`, `velesql()` for points handed to `aggregate()`. Applied as written,
each remedy gives the method's answer; on 8.2.0 an aggregate's is refused
by name, since the wheel answers it with points. Every change a remedy names
is worded from one table (`velesdb_common.statements.CHANGES`): it is one
change, with no alternative after it, that works on every released
`velesdb`, and the package's tests follow each one as written, from every
read method.

A statement is admitted before the store's collection is looked up: on a
store with no collection yet, a statement the method never runs is refused
as such, and only one it would run raises "Collection '<name>' does not
exist".

Every read method takes one admission, given the statement kinds it runs.
A read of another kind is refused by name before the engine, naming the
method that runs it (`match_query()` sends a `SELECT` to `velesql()`, `aggregate()` a
statement that returns points to `velesql()`), and every refusal opens with
the method and its own kinds (`match_query() runs MATCH statements only,
and this one ...`).

An aggregate is told from a search by the engine's own verdict where the
installed `velesdb`'s parse gives one (`ParsedStatement.is_aggregation()`).
Otherwise the engine's rule is applied with the parse's predicates: a
`GROUP BY` on a vector search (`NEAR`, `NEAR_FUSED`, `SPARSE_NEAR`) groups
the search's scored points, one per group, so it is a search and runs
through `velesql()`; any other `GROUP BY` aggregates; and a column the parser
names like an aggregate (`COUNT(*)` and a column `Count` alike) is read
from the statement's text. On a `velesdb` whose parse has
`read_collections()` but not `is_aggregation()`, a statement that selects
such a column and holds a `--` cannot be classified: `velesql()` and
`aggregate()` refuse it before it runs and ask for it without the comment. An `EXPLAIN` is refused by
name as well — `explain()` adds its own, so it takes the statement without
one.

> **Cross-collection `@collection` MATCH is not available through the LlamaIndex
> integration.** `velesql()` delegates to a single `velesdb.Collection`,
> and an annotation naming another collection is refused. For cross-collection
> MATCH, use the core `velesdb.Database` API or the [REST server](https://github.com/cyberlife-coder/VelesDB)
> directly. (Tracked in `docs/reference/ECOSYSTEM_PARITY.md`, action item #7.)

## Graph Retrieval

Three graph helpers ship with the package: `GraphLoader` (build a knowledge
graph over stored nodes), `GraphRetriever` (vector seed + graph expansion)
and `GraphQARetriever` (adds depth-based re-ranking). Native mode talks to
the VelesDB graph layer directly — no server required. Create the graph
collection once with the core API; the loader then writes nodes and edges
into it. Core refuses an edge whose source or target is not a node of that
graph collection, so add both endpoints first. For `GraphRetriever` to
expand from a stored LlamaIndex node, its graph node id must be that node's
**VelesDB point ID**, `velesdb_common.ids.point_id(node.node_id)`: the
integer a canonical decimal node id names (`"42"` is point 42), the SHA-256
hash of any other node id. It is the rule of every VelesDB Python
integration, so a node is the same point whichever package wrote it:

```python
from llamaindex_velesdb import GraphLoader
from velesdb_common.ids import point_id

vector_store.client.create_graph_collection("kg")  # once

loader = GraphLoader(vector_store, graph_collection_name="kg")
source_id, target_id = point_id("alpha"), point_id("beta")
loader.add_node(node_id=source_id, label="DOCUMENT")
loader.add_node(node_id=target_id, label="DOCUMENT")
loader.add_edge(edge_id=1, source=source_id, target=target_id, label="RELATES_TO")
edges = loader.get_edges(label="RELATES_TO")
```

The loader does not turn a failure into nothing. A `graph_collection_name`
that names no graph collection of the store's database — a typo, the name of
a vector collection — is a `ValueError` when the loader is built, not a
silent switch to the in-memory store. An edge the graph refuses (an empty
label, an endpoint that is not a node, an id in use by another edge) raises
what the engine raised and is not kept; the identical edge added again is
not an error. `get_edges` reads the graph collection, or raises if it cannot;
`get_edges("")` selects the edges labelled `""` — none — in both modes, and
`get_edges()` all of them.

A node's payload follows the vector store's rule: `add_node(metadata=...)` is
stored whole (lists, dicts and `None` included), and a key the loader writes
itself — `label`, `_labels` — is a `ValueError`. `load_from_nodes` adds
`node_id` and `text_preview` to a node's metadata the same way, refusing
those keys too, and checks every node before it writes the first.

`load_from_nodes` loads LlamaIndex nodes as graph nodes in one call, labelled
`node_label` (stored in `_labels`, so `MATCH (n:DOCUMENT)` finds them). In
native mode each graph node's id is the node's VelesDB point ID,
`point_id(node.node_id)`, so `GraphRetriever` expands from a vector hit
straight into the loaded graph. With `extract_relations=True` it also writes
each node's `relationships` as edges, labelled with the relationship kind:
`SOURCE`, `PREVIOUS`, `NEXT`, `PARENT`, `CHILD` (one edge per child):

```python
# `nodes` are in the vector store already: that side is what GraphRetriever seeds from
counts = loader.load_from_nodes(nodes, extract_relations=True)
# e.g. {"nodes": 2, "edges": 0, "skipped_relations": 0}
```

- A relationship is linked when its target is in the graph: loaded by the same
  call or, in native mode, by an earlier one. Any other target (typically
  `SOURCE`, when the source document is never loaded) is counted in
  `skipped_relations` and not written: no dangling edge.
- Edge ids are deterministic, so loading the same nodes again writes nothing
  new and returns the same counts. `edges` counts the distinct relationship
  edges the graph holds for the call, written now or by an earlier load. A
  node or an edge that fails to write raises, and the call stops there.
- With `extract_relations=False` (the default) no edge is written and both
  `edges` and `skipped_relations` are 0.
- Without `graph_collection_name`, edges go to an in-memory graph store
  that lives as long as the loader, and nodes
  to a metadata collection beside the vector store's, named
  `f"{collection_name}_graph_nodes"` and created on first use: the vector
  store's collection holds vectors, and core refuses a payload without one
  there (`VELES-016`). A node given a vector (`add_node(..., vector=...)`)
  goes to the vector store's collection. The id stays
  `stable_hash_id(f"{node_label}:{node.node_id}")`, and only same-call
  targets are linked.

> **Upgrading from 7.1.0:** with a graph collection, the 7.1.0 loader wrote
> its nodes into the vector store's collection, as metadata-only points at
> `stable_hash_id(f"{node_label}:{node.node_id}")` (or at the id given to
> `add_node`). 8.0.0 writes them into the graph collection and no longer reads
> those points: they are no rows of the vector collection, so search, `get`,
> `len` and scans never see them, but they stay on disk until a delete of
> their ids removes them. Delete them with the nodes you loaded and the
> `node_label` you passed:
>
> ```python
> from velesdb_common.ids import stable_hash_id
>
> node_label = "DOCUMENT"  # the node_label passed to load_from_nodes
> collection = vector_store.client.get_collection(vector_store.collection_name)
> collection.delete([stable_hash_id(f"{node_label}:{n.node_id}") for n in nodes])
> ```
>
> Without `graph_collection_name`, those points were the loader's nodes, and
> this version can neither read nor write them there: load the nodes again
> (they go to the `_graph_nodes` collection), then run the same cleanup.

`GraphRetriever` finds seed nodes by vector search, then expands the context
through the graph:

```python
from llamaindex_velesdb import GraphRetriever

graph_retriever = GraphRetriever(
    index=index,
    mode="native",
    graph_collection_name="kg",
    seed_k=3,        # initial vector hits
    expand_k=10,     # max nodes after expansion
    max_depth=2,     # BFS traversal depth
)
expanded = graph_retriever.retrieve("What is VelesDB?")
```

The result holds the `seed_k` vector hits first, best score first, then the
nodes the graph reaches from them, seed by seed in traversal order, until
`expand_k` nodes in all. A node already returned, or one the vector store
cannot return, is skipped and takes no slot. Seeds carry `graph_depth=0`;
a neighbour carries its hops from the nearest seed as `graph_depth`, and
`score=None`: it was reached through the graph, not scored, so a score
threshold downstream should let `None` through or drop it deliberately.

`expansion_strategy` is `"breadth_first"` (default) or `"depth_first"`: the
traversal the engine runs from each seed; any other name is refused.

A failure is not an empty result: a traversal the engine or the server fails
raises, and so does a neighbour the vector store fails to return — only a
neighbour that is not in the vector store is skipped. The one declared
exception is a traversal timeout with `fallback_on_timeout=True` (the
default), which returns the seeds labelled `retrieval_mode="vector_fallback"`.

`mode="rest"` traverses through a running `velesdb-server` and needs the
`requests` package: `pip install 'velesdb-common[rest]'`. A response other
than 200 raises `RuntimeError` with the status, and so does a 200 that is not
a traversal: a body that is not JSON (a proxy's HTML page), no `results` list,
or an item whose `target_id` is not a `u64` (an integer or a string of digits;
never a bool or a float) or whose `depth` is not a non-negative integer.

Each mode reads its own arguments: `db_path` and `graph_collection_name` are
native mode's, `server_url`, `timeout_ms` and `collection_name` REST mode's.
One of the other mode's, set to anything but its default, raises
`ValueError` naming it instead of being ignored.

The numeric arguments are read at construction and refused under their own
name: `seed_k` and `expand_k` (whole numbers from 1), `max_depth` (a whole
number from 0 to `2**32 - 1`) and `timeout_ms` (a whole number of
milliseconds from 1 to 30000). `True` or `2.0` is not a whole number.

`GraphQARetriever` re-ranks results by graph depth (seeds first) for Q&A:

```python
from llamaindex_velesdb import GraphQARetriever

qa_retriever = GraphQARetriever(
    index=index,
    mode="native",
    graph_collection_name="kg",
    rerank_by_depth=True,
)
related = qa_retriever.retrieve("How are these concepts related?")
```

Pass `low_latency=True` to either retriever to skip graph expansion and
return vector-only seeds (no graph collection required).

## Performance

Measured on CI runners (ubuntu-latest, 2-core). Local hardware will be faster.
Source: `benchmarks/baseline.json` — not committed; the figures carry that run's recorded values.

| Operation | Latency | Notes |
|-----------|---------|-------|
| Search (10K / 128D, k=10) | ~0.34 ms | HNSW + SIMD cosine |
| Hybrid (vector + filter) | ~0.27 ms | Filtered vector search |
| Batch insert (10K / 128D) | ~9 s total | Sequential HNSW build |

## Agent Memory

`llama-index-vector-stores-velesdb` re-exports four agent-memory wrappers around VelesDB's
native memory subsystems. They need nothing beyond the package's own
dependencies.

```python
from llamaindex_velesdb import (
    VelesDBSemanticMemory,       # long-term knowledge store
    VelesDBEpisodicMemory,       # time-sequenced event recall
    VelesDBChatMemory,           # conversational turn buffer (save/load context)
    VelesDBProceduralMemory,     # learned procedures with reinforcement
)
```

`VelesDBChatMemory.save_context(inputs, outputs)` reads the user message
from `inputs` under `input` or `human_input` and the reply from `outputs`
under `output` or `response`; each dict carries exactly one of its keys,
else `ValueError` and nothing is stored.

`VelesDBEpisodicMemory.record_event(metadata=...)` stores the dict with the
event. `VelesDBSemanticMemory.add_fact` and `VelesDBProceduralMemory.learn`
take a `metadata` argument too, but the engine keeps a fact's id, text and
embedding, and a procedure's name, steps, embedding and confidence, and no
metadata: a metadata other than `None` or `{}` raises `ValueError` before
anything is stored, instead of being dropped.

Numbers are read under their own name before anything is stored: `top_k`
and `limit` are whole numbers from 1, `confidence` and `min_confidence`
finite numbers in `[0.0, 1.0]`, and `dimension` a whole number from 1 to
65536. A `fact_id` or a numeric `reinforce` id is a whole number from 0 to
`2**64 - 1`. `True` or `2.0` is not a whole number.

See `llamaindex_velesdb/memory.py` for the full per-class API. The
companion `GraphLoader`, `GraphRetriever`, and `GraphQARetriever` exports
(top of the public namespace) are documented in the Graph Retrieval
section above.

### Event timestamps

`VelesDBChatMemory` and `VelesDBEpisodicMemory` stamp what they record in
Unix seconds, the unit the engine's `auto_expire` reads when it consolidates
old episodes, on one clock:

- **One second per event.** Each message or event gets its own second, so a
  burst runs ahead of the wall clock by one second per event until the wall
  clock catches up. The stamps order the timeline; they are not a precise
  time of day.
- **The clock is the database's.** It starts at the newest event of the
  database's episodic store, which the engine cannot scope to one
  conversation. A memory reopened or cleared therefore continues after what
  is already stored — and an event stamped in the future by anything else
  writing that store moves the clock there. Every memory on one `db_path`
  in a process shares one agent memory and one clock
  (`velesdb_common.open_agent_memory`): two chat memories there read one
  conversation, stamped in one sequence. Give each conversation its own
  `db_path`.
- **A store stamped in milliseconds stays in milliseconds.** Opening one
  (written by another client) emits a `UserWarning`; new events continue its
  series so the order is kept, but none is ever old enough for `auto_expire`
  to consolidate.

## Comparison with Other Stores

| Feature | VelesDB | Chroma | Pinecone |
|---------|---------|--------|----------|
| **Deployment** | Local binary | Docker | Cloud |
| **Cost** | Free | Free | $$$  |
| **Offline** | ✅ | ✅ | ❌ |

## License

MIT License (this integration)

VelesDB Core and Server are licensed under VelesDB Core License 1.0 (source-available). See the [root LICENSE](../../LICENSE) for details.
