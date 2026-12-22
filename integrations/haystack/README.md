# haystack-velesdb

A Haystack 2.x `DocumentStore` backed by [VelesDB](https://github.com/cyberlife-coder/VelesDB) —
**the explainable, local-first memory engine for AI agents** (microsecond vector
search is the proof, not the pitch). For the connected `why()` recall trail
across typed links, see [velesdb-memory](../../crates/velesdb-memory/README.md).

This integration joins the existing [LangChain](../langchain/) and [LlamaIndex](../llamaindex/)
connectors, completing the trio of major Python RAG frameworks supported by VelesDB.

## Installation

```bash
pip install haystack-velesdb
```

For development:

```bash
pip install -e "integrations/haystack[dev]"
```

## Quick start

```python
from haystack_velesdb import VelesDBDocumentStore
from haystack.dataclasses import Document

store = VelesDBDocumentStore(
    path="./my_docs",
    collection_name="knowledge_base",
    embedding_dim=4,     # the dimension of your embedding model
    metric="cosine",
)

# Write pre-embedded documents (four dimensions keep the example readable)
documents = [
    Document(id="doc1", content="VelesDB is fast.", embedding=[0.1, 0.2, 0.3, 0.4]),
    Document(id="doc2", content="Local-first AI memory.", embedding=[0.4, 0.3, 0.2, 0.1]),
]
store.write_documents(documents)

# Retrieve by vector
results = store.embedding_retrieval(query_embedding=[0.1, 0.2, 0.3, 0.4], top_k=5)
for doc in results:
    print(doc.content, doc.score)
```

In a pipeline the store is read through the shipped `VelesDBEmbeddingRetriever`
(`InMemoryEmbeddingRetriever` is bound to `InMemoryDocumentStore` and does not
work against another store):

```python
from haystack import Pipeline
from haystack_velesdb import VelesDBEmbeddingRetriever

pipeline = Pipeline()
pipeline.add_component("retriever", VelesDBEmbeddingRetriever(document_store=store, top_k=1))
result = pipeline.run({"retriever": {"query_embedding": [0.1, 0.2, 0.3, 0.4]}})
print(result["retriever"]["documents"])
```

## Full RAG pipeline

See [`examples/rag_pipeline.py`](examples/rag_pipeline.py) for a complete PDF ingestion
and semantic search example using `SentenceTransformersDocumentEmbedder`.

<!-- not run: needs a PDF file and a sentence-transformers model -->
```python
from haystack import Pipeline
from haystack.components.converters import PyPDFToDocument
# haystack-ai 2.x path; on haystack-ai 3.x the SentenceTransformers embedders
# moved to the `sentence-transformers-haystack` package:
#   from haystack_integrations.components.embedders.sentence_transformers import (...)
from haystack.components.embedders import (
    SentenceTransformersDocumentEmbedder,
    SentenceTransformersTextEmbedder,
)
from haystack.components.preprocessors import DocumentSplitter
from haystack.components.writers import DocumentWriter
from haystack_velesdb import VelesDBDocumentStore

store = VelesDBDocumentStore(path="./rag_store", embedding_dim=384)

# Indexing pipeline
indexer = Pipeline()
indexer.add_component("converter", PyPDFToDocument())
indexer.add_component("splitter", DocumentSplitter(split_by="sentence", split_length=3))
indexer.add_component("embedder", SentenceTransformersDocumentEmbedder(model="all-MiniLM-L6-v2"))
indexer.add_component("writer", DocumentWriter(document_store=store))
indexer.connect("converter", "splitter")
indexer.connect("splitter", "embedder")
indexer.connect("embedder", "writer")
indexer.run({"converter": {"sources": ["paper.pdf"]}})

# Query pipeline, through the shipped `VelesDBEmbeddingRetriever` (like
# `QdrantEmbeddingRetriever` in the Qdrant integration, no hand-rolled
# `@component` wrapper needed). Full working example in
# `integrations/haystack/examples/rag_pipeline.py`.
from haystack_velesdb import VelesDBEmbeddingRetriever

querier = Pipeline()
querier.add_component("embedder", SentenceTransformersTextEmbedder(model="all-MiniLM-L6-v2"))
querier.add_component("retriever", VelesDBEmbeddingRetriever(document_store=store))
querier.connect("embedder.embedding", "retriever.query_embedding")
result = querier.run({"embedder": {"text": "What is VelesDB?"}})
print(result["retriever"]["documents"])
```

## Saving and loading a pipeline

A pipeline that holds the store or the retriever serialises with
`Pipeline.dumps()` and loads back with `Pipeline.loads()`. haystack-ai 3.x
imports only the modules it is told to trust, so loading names the two
modules of this package in `allowed_modules`; haystack-ai 2.x takes no such
argument. Loading opens the store on its `path` again, sharing the database
handle with a store already open on that path in the process.

```python
import inspect

from haystack import Pipeline
from haystack_velesdb import VelesDBDocumentStore, VelesDBEmbeddingRetriever

saved = Pipeline()
saved.add_component(
    "retriever",
    VelesDBEmbeddingRetriever(document_store=VelesDBDocumentStore(path="./saved_store", embedding_dim=4)),
)
text = saved.dumps()

VELESDB_MODULES = ["haystack_velesdb.retriever", "haystack_velesdb.document_store"]
if "allowed_modules" in inspect.signature(Pipeline.loads).parameters:  # haystack-ai 3.x
    loaded = Pipeline.loads(text, allowed_modules=VELESDB_MODULES)
else:  # haystack-ai 2.x
    loaded = Pipeline.loads(text)
```

## Sparse and hybrid retrieval

A document's `sparse_embedding` (from a sparse embedder such as
`FastembedSparseDocumentEmbedder`) is written to the collection's sparse
index (it is not read back: see `write_documents` below). `VelesDBSparseEmbeddingRetriever` reads that index alone, and
`VelesDBHybridRetriever` ranks by the dense and the sparse query at once,
the engine fusing the two rankings by reciprocal rank fusion (RRF, k = 60,
the engine's default): a document close by both comes first. The engine can
fuse a dense and a sparse ranking by another strategy, but this store does
not expose the choice: the hybrid retriever and `hybrid_retrieval` take no
fusion parameter and always use that RRF (the `fusion` of
`embedding_retrieval` applies to a dense query alone). Sparse vectors are given here by hand so the
example runs without a model.

```python
from haystack import Pipeline
from haystack.dataclasses import Document, SparseEmbedding
from haystack_velesdb import (
    VelesDBDocumentStore,
    VelesDBHybridRetriever,
    VelesDBSparseEmbeddingRetriever,
)

hybrid_store = VelesDBDocumentStore(path="./hybrid_docs", embedding_dim=4)
hybrid_store.write_documents([
    Document(id="rust", content="VelesDB is written in Rust.", embedding=[1.0, 0.0, 0.0, 0.0],
             sparse_embedding=SparseEmbedding(indices=[11, 42], values=[1.0, 0.5])),
    Document(id="local", content="It runs locally.", embedding=[0.0, 1.0, 0.0, 0.0],
             sparse_embedding=SparseEmbedding(indices=[7], values=[1.0])),
])
query_sparse = SparseEmbedding(indices=[42], values=[1.0])

sparse_hits = VelesDBSparseEmbeddingRetriever(document_store=hybrid_store).run(
    query_sparse_embedding=query_sparse
)["documents"]

hybrid = Pipeline()
hybrid.add_component("retriever", VelesDBHybridRetriever(document_store=hybrid_store, top_k=1))
hybrid_hits = hybrid.run(
    {"retriever": {"query_embedding": [0.9, 0.1, 0.0, 0.0], "query_sparse_embedding": query_sparse}}
)["retriever"]["documents"]
print([doc.id for doc in sparse_hits], [doc.id for doc in hybrid_hits])
```

Both read the default sparse index, or a named one (`sparse_index_name`,
the name a `sparse_vectors={"name": {...}}` write created). Filters restrict
a hybrid search; a sparse-only search with filters needs a `velesdb` binding
that filters one (8.2.0 refuses it with a `ValueError`). A collection with
no sparse vector at all has no sparse index, and a sparse or hybrid search
on it is refused by the engine (`VELES-009`).

## API reference

### `VelesDBDocumentStore`

| Parameter | Default | Description |
|-----------|---------|-------------|
| `path` | `"./velesdb_haystack"` | Directory where VelesDB persists data |
| `collection_name` | `"haystack_documents"` | VelesDB collection name |
| `embedding_dim` | `768` | Embedding vector dimension |
| `metric` | `"cosine"` | Distance metric: `"cosine"`, `"euclidean"`, `"dot"`, `"hamming"`, or `"jaccard"` |
| `scroll_limit` | `None` | Optional cap on `filter_documents()`. `None` is no cap: every matching document is returned. A filter that matches more documents than the cap raises a `RuntimeError` naming it |

`embedding_dim` is a whole number from 1 to 65536, and `scroll_limit` one
from 1; each is read at construction and refused under its name (`True` or
`2.0` is not a whole number). So is a retriever's `top_k`, from 0.

`embedding_dim` and `metric` create the collection. On a collection that
already exists they must be its own (any alias of the metric is accepted):
a store built with another value raises a `ValueError` on first use, naming
the stored value and the argument to pass.

**One database directory, one process.** Within a process, every store
on the same `path` shares one database handle (`velesdb_common.database`):
an indexing pipeline and a query pipeline that each load their own store, or one store per collection, work side by side. The same engine `config`, by value, may be given to each; another one is
refused. The LangGraph memory tools (`make_memory_tools`) need a directory of their own: a
store on theirs, or they on a store's, raises a `ValueError` that says so. Across processes the engine's lock
remains — a second process that opens the directory gets
`[VELES-031] Database is already opened by another process`; serve several
processes from one `velesdb-server` instead.

### Methods

| Method | Description |
|--------|-------------|
| `write_documents(documents, policy, sparse_vectors=None)` | Upsert documents; returns the number of documents stored. `policy` is a `DuplicatePolicy` (anything else is a `ValueError`) and applies inside the batch too: an id given twice is refused under `FAIL`, its first document kept under `SKIP`, its last under `OVERWRITE` and `NONE`. `sparse_vectors` is an optional list with one entry per document (another length is a `ValueError`, in the three write methods) — each entry a flat `dict[int, float]` or a named `dict[str, dict[int, float]]` mapping (e.g. `{"bge_m3": {0: 1.5}}`); a named mapping creates that sparse index for later hybrid retrieval. A document's `sparse_embedding` is written to the default sparse index the same way; a `sparse_embedding` and a `sparse_vectors` entry for one document is a `ValueError`. A document's `blob` is stored too (under the payload key `_blob`, refused as a `meta` key), and a `dataframe` (Haystack 2.x) or `multivector_embedding` (3.x), which the store cannot keep, is refused by name. A `sparse_embedding` is written and searched but **not read back**: no `velesdb` binding returns a sparse vector from `get`, `scroll` or a search yet, so `filter_documents` and the retrievals return it as `None` (the store reads it from a binding that returns it) |
| `stream_insert(documents, sparse_vectors=None)` | Insert documents through VelesDB's streaming ingestion channel in one call (append-only, no `DuplicatePolicy` check); returns count inserted. See "Note on streaming ingestion" below |
| `write_documents_streaming(documents, policy, sparse_vectors=None, batch_size=100)` | Same `DuplicatePolicy` semantics as `write_documents`, but sent through the streaming channel in `batch_size`-sized chunks — better throughput for large bulk loads. See "Note on streaming ingestion" below |
| `enable_streaming(config=None)` | Enable the streaming channel the two streaming writes need. See "Note on streaming ingestion" below |
| `flush()` | Flush pending changes to disk. See "Note on streaming ingestion" below |
| `filter_documents(filters)` | Every document a Haystack filter selects, each with its `embedding` and `blob`; with a `scroll_limit`, more matches than it raise a `RuntimeError` naming the cap. See "Note on filters" below |
| `embedding_retrieval(query_embedding, top_k, filters, scale_score, fusion=None, fusion_params=None, return_embedding=False)` | Vector similarity search; `return_embedding=True` returns each document with its `embedding` (off by default, as in Haystack's own stores; `VelesDBEmbeddingRetriever` takes it too). `fusion` selects a `velesdb.FusionStrategy` (`"average"`, `"maximum"`, `"rrf"`, `"weighted_rrf"`, `"weighted"`, `"relative_score"` / `"rsf"`) applied via `Collection.multi_query_search`, changing the ranking; `fusion_params` configures it (e.g. `{"dense_weight": 0.7, "sparse_weight": 0.3}` for `"rsf"`, `{"weights": [...]}` for `"weighted_rrf"`). `filters` restrict a fused search as they do a dense one. A `fusion_params` key the strategy does not read, or `fusion_params` without `fusion`, is refused with a `ValueError` |
| `sparse_embedding_retrieval(query_sparse_embedding, top_k=10, filters=None, scale_score=False, return_embedding=False, sparse_index_name=None)` | Sparse search: the score is the sparse inner product, `scale_score=True` maps it to `[0, 1]` (`expit(sim / 100)`). See "Sparse and hybrid retrieval" above |
| `hybrid_retrieval(query_embedding, query_sparse_embedding, top_k=10, filters=None, return_embedding=False, sparse_index_name=None)` | Dense and sparse search in one, fused by the engine by reciprocal rank fusion with k = 60 (the engine's default; it has other strategies, which this store does not expose: no fusion parameter); the score is the fused one, higher for a closer document |
| `count_documents()` | Total document count |
| `delete_documents(document_ids)` | Delete by Haystack string IDs |
| `delete_collection()` | Drop the collection and every document in it, by name (a store built with other settings than the stored collection's drops it too); every store on this path in this process sees the drop, and the next write creates it again with the store's settings. Returns whether a collection was dropped |
| `train_pq(m=8, k=256, opq=False)` | Train Product Quantization on the collection |
| `analyze_collection()` | Compute and persist collection statistics (point/row counts, column stats) |
| `get_collection_stats()` | Return cached statistics from the last `analyze_collection()` call, or `None` |
| `is_metadata_only()` | Whether the current collection holds no vectors |
| `create_metadata_collection(name)` | Create a metadata-only collection (no vectors), joinable with vector collections. A store aimed at it writes documents without vectors; a document with an `embedding` or a sparse vector is refused with a `ValueError` naming it, and nothing is written |
| `to_dict()` / `from_dict()` | Haystack pipeline serialisation |

**Note on `DuplicatePolicy`:** `NONE` and `OVERWRITE` use VelesDB upsert semantics
and always overwrite on collision. `SKIP` drops incoming documents whose ID
already exists and writes only the new subset. `FAIL` is fully enforced: a
pre-scan is performed before writing and `DuplicateDocumentError` is raised if
any document already exists (prefer `OVERWRITE` or `NONE` for bulk loads to
skip the scan cost).

**Note on id collisions:** a document id is stored under a point id — a
canonical decimal id (`"42"`) under that integer, any other id under a 63-bit
SHA-256 hash of it — so two ids meet on one point when a decimal id names the
integer another id hashes to (or, far less likely, when two hashes meet). Two such ids in one batch are refused with a `ValueError`
under every policy, and nothing is written. Across writes only `FAIL` detects
it (`ValueError` naming both documents); `SKIP` keeps the stored document and
writes nothing for the incoming one, as for the same id; `NONE` and
`OVERWRITE` replace the stored document with the incoming one. Use `FAIL` to
be told, or keep to one id scheme (all decimal, or none).

**Note on refused writes:** a refused write leaves the database as it was,
in the three write methods. What can be checked is checked before the
collection is created or written to: a document without an embedding (for a
collection the write creates), an embedding that is not of the collection's
length (`velesdb.DimensionMismatchError`, also on velesdb 8.2.0's streaming
channel, which answered "streaming is not configured"), a `batch_size` below
1. On a stored collection the `DuplicatePolicy` picks the documents first,
and only those it writes are checked: under `SKIP` a stored document given
again with an embedding of another length is skipped, and `FAIL` names the
duplicate. When the engine refuses the first write into a collection the call created
(a value that is not finite, for instance), that collection is dropped again;
a stored collection is never dropped.

**Note on filters:** `filters` is a standard Haystack filter (comparison
leaves on `id`, `content` and `meta.<key>`, combined with `AND` / `OR` /
`NOT`; `None` or `{}` for no filter). It selects the documents Haystack's own
reference, `haystack.utils.filters.document_matches_filter`, selects — a
document without the field holds `None` there, so `!=` and `not in` select it,
`== None` and a `None` inside an `in` list select it, an ordering against
`None` selects nothing, and `NOT` is the plain negation of its conditions
(all of them together when there are several). That holds on every `velesdb`
the package admits: the translation does not lean on the engine's own reading
of an absent field, which is not the same from one release to the next. The
tests compare generated filters with the reference on the floor wheel and on
the current engine, with the oldest haystack-ai the package admits and with
the current one. The store's reading does not change with the installed
haystack-ai; the reference's did, twice, so two of the differences that
remain depend on the haystack-ai you run:

- **Booleans are not numbers.** `meta.flag == 1` does not select a document
  whose flag is `True`, `meta.n == True` does not select one whose `n` is
  `1`, and an ordering of a boolean field against a number selects nothing.
  haystack-ai 3.6.0 and later read these the same way. Before 3.6.0 the
  reference followed Python's `True == 1` and selected them: there it is a
  difference.
- **An ordering against a boolean value is refused** (`meta.flag > False`
  raises `FilterError`): the releases the package admits do not order booleans
  the same way. Compare with `==` / `!=`.
- **Strings are compared as text.** For `==`, `!=`, `in` and `not in`,
  haystack-ai 3.1.0 and later parse ISO dates on both sides, so two
  spellings of one instant (`"2024-01-01"` and `"2024-01-01T00:00:00"`) are
  equal for the reference and different here; before 3.1.0 the reference
  compared the text too. For `>` / `<` the reference parses dates on every
  release (and reads a partial date such as `"2024"` differently from one
  release to the next); here they follow text order — date order when every
  value has the same spelling. The reference refuses to order strings that
  are not dates; the store orders them as text.
- **What the reference refuses for the data it meets** (ordering a number
  against a stored string, for instance) selects nothing here instead. Refused
  like the reference, with a `FilterError`: a comparison without a `value`, an
  ordering against a list, `in` / `not in` without a list, a node without an
  `operator`. Refused here only: an empty `conditions` list, and the
  `Document` attributes that are not `meta` or `content` (`embedding`,
  `sparse_embedding`, `score`, `blob`).

Every filter the store refuses raises Haystack's `FilterError`: an
`InvalidFilterError` (also a `ValueError`, the type raised before) or, for an
operator Haystack does not define, an `UnsupportedFilterError` (also a
`NotImplementedError`), both in `haystack_velesdb.filters`. The package's
tests run Haystack's own conformance suite (`DocumentStoreBaseTests`); the
tests of it that fail are the differences above, each listed with its reason
in `tests/test_real_haystack_conformance.py`.

**Note on document IDs:** a Haystack string ID is stored under the point id
`velesdb_common.ids.point_id` gives it, the rule of every VelesDB Python
integration. An ID that is the canonical decimal of a `u64` (`"42"` — digits
only, no sign, no leading zero) is that point, the one a REST client or the
binding calls 42. Any other ID (`"doc-a"`, `"007"`) is mapped to a 63-bit
integer by the first 8 bytes of its SHA-256; two IDs meeting on one point is
improbable but possible, and a `ValueError` is raised at write time when it
is detected, in the batch or against a stored document. A point written
without this store (no `_doc_id` in its payload) is read back as the
document whose ID is the decimal of its point id, and `delete_documents`
reaches it by that ID. A filter on `id` cannot select it — the engine's
filter reads payload fields and has no point-id field — so on a collection
that holds such a point a filter on `id` is refused with a `FilterError`
(an `InvalidFilterError`) instead of answering wrong.

**Note on `meta`:** A document's `meta` is stored whole next to its content,
flat in the point's payload. The store writes `_doc_id` and `content` itself,
so a `meta` key with one of those names is refused with a `ValueError` at
write time, before anything is written — the same rule as the LangChain and
LlamaIndex stores (`velesdb_common.payload.merge_metadata`).

**Note on `scale_score`:** When `True` (default), a score is in `[0, 1]` and
higher-is-closer, as Haystack defines the option and as its `DocumentJoiner`
and rankers expect (`sim` is the raw score):

| Metric | Raw score (`scale_score=False`) | Scaled score |
|--------|---------------------------------|--------------|
| `cosine` | similarity in `[-1, 1]` | `(sim + 1) / 2` |
| `dot` | inner product, unbounded | `expit(sim / 100)`, the scaling of Haystack's own stores |
| `euclidean`, `hamming` | distance `d`, lower is closer | `1 / (1 + d)` |
| `jaccard` | similarity in `[0, 1]` | unchanged |

A fused score (`fusion=...`) is the engine's fused score and is **not**
scaled to `[0, 1]`, whatever `scale_score` says; it is always
higher-is-closer: one that is still a distance (`average`, `maximum` or
`weighted` over a distance metric) is mapped to `1 / (1 + d)`. The direction
of each metric and strategy comes from velesdb-core, through
`velesdb_common.scores`.

**Note on streaming ingestion:** `stream_insert()` and `write_documents_streaming()`
forward to the engine's streaming channel, which refuses a collection it was
not enabled on (`RuntimeError`, "streaming is not configured on this
collection"). Call `document_store.enable_streaming()` once first — on a fresh
store too: it creates nothing, and the request is applied when the first
streaming write creates the collection. It takes an optional
`velesdb.StreamingIngestConfig` (buffer size, batch size, flush interval), and
is the same call on the LangChain and LlamaIndex stores. Streaming belongs to
the open collection, so a new process enables it again. The channel batches asynchronously on
its own background interval (engine default ~50ms), so a point may not be
immediately visible to reads right after either call returns; `flush()`
flushes pending changes to disk but does **not** guarantee streaming-channel
visibility.

## Running tests

```bash
cd integrations/haystack
pip install -e ".[dev]"
pytest tests/ -v
```

No running server is required. `tests/test_document_store.py` and
`tests/test_filters.py` are unit tests on fake VelesDB objects; every
`tests/test_real_haystack_*.py` runs the store against the installed
`velesdb` engine and the real `haystack-ai`, the README's own examples
included (`tests/test_real_haystack_readme.py`).
