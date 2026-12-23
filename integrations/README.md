# VelesDB integrations

First-party connectors that drop VelesDB into the Python RAG ecosystem with a
single dependency change. Three of these — LangChain, LlamaIndex, and
Haystack — are the major frameworks the Python RAG community settled on; the
goal of this directory is to make swapping the vector backend a one-line
exercise rather than a porting project.

## Python RAG framework parity

| Framework | Connector | API surface | Package |
|-----------|-----------|-------------|---------|
| **LangChain** | [`langchain-velesdb`](langchain) | `VectorStore` (`add_texts`, `similarity_search`, `similarity_search_with_score`, `delete`) | `pip install langchain-velesdb` |
| **LlamaIndex** | [`llama-index-vector-stores-velesdb`](llamaindex) | `VectorStore` (`add`, `query`, `delete`) | `pip install llama-index-vector-stores-velesdb` |
| **Haystack 2.x** | [`haystack-velesdb`](haystack) | `DocumentStore` (`write_documents`, `filter_documents`, `embedding_retrieval`, `count_documents`, `delete_documents`) | `pip install haystack-velesdb` |
| **LangGraph** | [`langgraph-velesdb`](langgraph) | `make_memory_tools` — agent memory tools (`remember`, `recall`, `recall_where`, `recall_fused`, `relate`, `forget`, `feedback`, `why`, `save_working_context`, `load_working_context`) | `pip install langgraph-velesdb` |

The three RAG connectors share the same VelesDB persistence layer
(`velesdb` Python wheel, PyO3 bindings), but each one stores documents under
its **own payload schema** — a collection populated through one framework is
**not** transparently readable by the other two:

| Connector | Text key | ID key(s) in payload | Metadata |
|-----------|----------|----------------------|----------|
| LangChain | `text` | `_doc_id` | stored whole beside them; `text` and `_doc_id` are the store's and refused as metadata keys |
| LlamaIndex | `text` | `node_id`, `ref_doc_id` (a node with a source document) | stored whole beside them; `text`, `node_id` and `ref_doc_id` are the store's and refused as metadata keys |
| Haystack | `content` | `_doc_id` (and `_blob`, a document's `blob`) | stored whole beside them; `_doc_id`, `content` and `_blob` are the store's and refused as `meta` keys |

For example, a Haystack-written collection opened from LangChain yields
documents with empty `page_content` (LangChain reads the `text` key, Haystack
writes `content`). To move data across frameworks, re-index it through the
target connector or re-map the payload keys with the raw `velesdb` API.

### Supported Python versions

| Python | LangChain | LlamaIndex | Haystack |
|--------|-----------|------------|----------|
| 3.10 | ✅ | ✅ | ✅ |
| 3.11 (CI) | ✅ | ✅ | ✅ |
| 3.12 | ✅ | ✅ | ✅ |

### Lowest supported framework versions

Each adapter declares the lowest version of its framework that its whole
suite passes on, and CI runs the suite at exactly those versions (the
"lowest declared versions" legs of the propagation guard,
`scripts/run-integration-suite.py --lowest`):

| Package | Framework floor |
|---------|-----------------|
| `langchain-velesdb` | `langchain-core>=0.2.30` (the first whose `add_documents` passes `Document.id` on); `langchain>=0.2.0` for the chat memory |
| `llama-index-vector-stores-velesdb` | `llama-index-core>=0.14.23` (the first whose in-memory filter treats `!=` on a missing key as the store does) |
| `haystack-velesdb` | `haystack-ai>=2.0.1` (the first whose `Document` has the `sparse_embedding` the store writes) |
| `langgraph-velesdb` | `langchain-core>=0.3.0`; `langgraph>=0.2.17` (the first that installs beside that `langchain-core`) |

Python 3.9 is **not supported** since v1.14.4 — the underlying core packages
(`langchain-core`, `llama-index-core`, `haystack-ai`) all require ≥3.10 in
their current major versions, and the integration CI only exercises 3.11.
On Python 3.9 the previous floor would have silently resolved to a stale
core package that lacked the API surface the connectors call into.

## Shared building blocks

- [`common/`](common) — `velesdb-common` Python package: the rules the
  connectors share and none of them restates — point ids, the filter
  vocabulary, score direction, payload merging, argument contracts, what a
  VelesQL statement may do, the one database handle per path per process
  (which the LangGraph tools use too), security helpers (`validate_path`,
  `validate_collection_name`, `validate_metric`).
  Published as `velesdb-common` on PyPI.

## Cross-framework parity matrix

| Feature | LangChain | LlamaIndex | Haystack |
|---------|-----------|------------|----------|
| Add documents (with embedding) | ✅ | ✅ | ✅ |
| Vector similarity search | ✅ | ✅ | ✅ |
| Metadata filtering | ✅ | ✅ | ✅ |
| Scores, higher is closer | ✅ `similarity_search_with_relevance_scores` (`similarity_search_with_score` returns the store's own score: see below) | ✅ `similarities` on every search path | ✅ `scale_score=True` (default) |
| Hybrid search (vector + BM25) | ✅ `hybrid_search` | ✅ `hybrid_query` | ❌ vector + BM25 not surfaced; vector + sparse is: `hybrid_retrieval` / `VelesDBHybridRetriever`, and sparse alone `sparse_embedding_retrieval` / `VelesDBSparseEmbeddingRetriever` |
| Delete | ✅ by document ID | ✅ by `ref_doc_id` (removes all chunks), `delete_nodes` (ids and/or filters), `clear` | ✅ by document ID |
| `DuplicatePolicy.FAIL` enforcement | N/A | N/A | ✅ |
| Pipeline serialisation (`to_dict`/`from_dict`) | ❌ no such protocol in LangChain | ✅ | ✅ |
| Persistence path support | ✅ | ✅ | ✅ |
| MMR search | ✅ `max_marginal_relevance_search` | ❌ | ❌ |

**What the returned number is**, per metric (probed on the `velesdb` floor
wheel and on the current engine; `sim` is the engine's similarity, `d` its
distance):

| Metric | LangChain `similarity_search_with_score` | LangChain `similarity_search_with_relevance_scores` | LlamaIndex `similarities` | Haystack `scale_score=True` | Haystack `scale_score=False` |
|--------|------|------|------|------|------|
| `cosine` | `(sim + 1) / 2`, in [0,1] | `(sim + 1) / 2`, in [0,1] | `sim`, in [-1,1] | `(sim + 1) / 2`, in [0,1] | `sim`, in [-1,1] |
| `dot` | `sim`, unbounded | `sim`, unbounded | `sim`, unbounded | `expit(sim / 100)`, in [0,1] | `sim`, unbounded |
| `euclidean`, `hamming` | `d` — a distance, **lower is closer** | `1 / (1 + d)`, in (0,1] | `1 / (1 + d)`, in (0,1] | `1 / (1 + d)`, in (0,1] | `d` — lower is closer |
| `jaccard` | `sim`, in [0,1] | `sim`, in [0,1] | `sim`, in [0,1] | `sim`, in [0,1] | `sim`, in [0,1] |

Higher is closer in every cell but the two marked. A fused score (multi-query
or hybrid fusion) is the engine's fused score, made higher-is-closer and not
rescaled to [0,1] by any of the three.

**Pass-through limitation** (applies to all three integrations):
`@collection` cross-collection MATCH is not surfaced in the connector APIs —
a store is bound to one collection. Drop down to the raw `velesdb` Python
wrapper for it. Named sparse indexes and RSF / Weighted fusion *are*
surfaced: see each connector's README, and
[`docs/reference/ECOSYSTEM_PARITY.md`](../docs/reference/ECOSYSTEM_PARITY.md)
for the full feature matrix.

Before writing integration code, read the
[Python security guidelines](../docs/contributing/PYTHON_SECURITY.md) —
notably: never derive persisted IDs from Python's `hash()`.

## Quick start

```python
# LangChain — requires an Embeddings implementation
from langchain_core.embeddings import DeterministicFakeEmbedding  # demo only
from langchain_velesdb import VelesDBVectorStore
store = VelesDBVectorStore(
    embedding=DeterministicFakeEmbedding(size=384),  # swap for OpenAIEmbeddings() etc.
    path="./data",
    collection_name="rag",
)

# LlamaIndex
from llamaindex_velesdb import VelesDBVectorStore
store = VelesDBVectorStore(path="./data", collection_name="rag")

# Haystack 2.x
from haystack_velesdb import VelesDBDocumentStore
store = VelesDBDocumentStore(path="./data", collection_name="rag")
```

Each connector persists into the same kind of `./data` directory, but use
one framework per collection — payload schemas differ across connectors
(see the table above).

## Agent hooks (Claude Code, Codex, Devin, Windsurf)

[`agent-hooks/`](agent-hooks) is a different kind of integration: not a
vector-store connector, but the wiring that makes a coding agent actually
*use* `velesdb-memory` continuously (load context on session start, save it
before stopping/compacting) instead of only on request. See
[`agent-hooks/README.md`](agent-hooks/README.md) for the mono-process
constraint that shapes its design and the install steps.

## License

Everything under `integrations/` is MIT: the five Python packages and the
agent hooks each carry their own `LICENSE`. None of them contains the engine.
The `velesdb` wheel the connectors import and the `velesdb-memory` server the
hooks point an agent at are under the VelesDB Core License 1.0;
[`docs/LICENSING.md`](../docs/LICENSING.md) is the authoritative map.

## Reporting issues

Please file framework-specific issues against the corresponding sub-directory
(`integrations/<framework>/README.md` lists known limitations). Bugs in the
shared `velesdb-common` helpers should be filed against
[`integrations/common/`](common).
