# langchain-velesdb

LangChain `VectorStore` for [VelesDB](https://github.com/cyberlife-coder/VelesDB) — **the explainable, local-first memory engine for AI agents.** Vector recall here; for the connected `why()` recall trail across typed links, see [velesdb-memory](../../crates/velesdb-memory/README.md) and the [LangGraph integration](../langgraph/README.md).

## Installation

```bash
pip install langchain-velesdb
```

## Quick Start

```python
from langchain_velesdb import VelesDBVectorStore
from langchain_openai import OpenAIEmbeddings

# Initialize vector store
vectorstore = VelesDBVectorStore(
    path="./my_vectors",
    collection_name="documents",
    embedding=OpenAIEmbeddings()
)

# Add documents
vectorstore.add_texts([
    "VelesDB is a high-performance vector database",
    "Built entirely in Rust for speed and safety",
    "Perfect for RAG applications and semantic search"
])

# Search
results = vectorstore.similarity_search("fast database", k=2)
for doc in results:
    print(doc.page_content)
```

## Usage with RAG

```python
from langchain_core.output_parsers import StrOutputParser
from langchain_core.prompts import ChatPromptTemplate
from langchain_core.runnables import RunnablePassthrough
from langchain_openai import ChatOpenAI, OpenAIEmbeddings
from langchain_velesdb import VelesDBVectorStore

# Create vector store with documents
vectorstore = VelesDBVectorStore.from_texts(
    texts=[
        "VelesDB is a vector database written in Rust",
        "HNSW is a graph index for nearest-neighbour search",
        "Athens is the capital of Greece",
    ],
    metadatas=[{"category": "tech"}, {"category": "tech"}, {"category": "travel"}],
    embedding=OpenAIEmbeddings(),
    path="./rag_data",
    collection_name="knowledge_base",
)

# Create RAG chain
retriever = vectorstore.as_retriever(search_kwargs={"k": 3})
prompt = ChatPromptTemplate.from_template(
    "Answer from this context only:\n{context}\n\nQuestion: {question}"
)
chain = (
    {
        "context": retriever | (lambda docs: "\n".join(doc.page_content for doc in docs)),
        "question": RunnablePassthrough(),
    }
    | prompt
    | ChatOpenAI()
    | StrOutputParser()
)

# Ask questions
answer = chain.invoke("What is VelesDB?")
print(answer)
```

The examples below continue this session: `vectorstore` is the knowledge base
created here.

## API Reference

### VelesDBVectorStore

<!-- not run: a signature, not a statement -->
```python
VelesDBVectorStore(
    embedding: Embeddings,
    path: str = "./velesdb_data",
    collection_name: str = "langchain",
    metric: str = "cosine",         # "cosine", "euclidean", "dot" (aliases: "dotproduct", "inner", "ip"), "hamming", "jaccard"
    storage_mode: str = None,       # None: the stored one, "full" for a new collection; "full"/"f32", "sq8"/"int8" (4× compression), "binary"/"bit" (32× compression), "pq" (2 × dim / m compression), "rabitq" (32× with scalar correction)
    search_quality: str = None,     # "fast", "balanced", "accurate", "perfect", "autotune", "custom:N", "adaptive:MIN:MAX"
)
```

`metric` and `storage_mode` create the collection. On a collection that
already exists they must be its own (any alias of it is accepted): a store
built with another value raises a `ValueError` on first use, naming the
stored value and the argument to pass. `storage_mode=None` (the default)
asks for no mode: the store opens a stored collection whatever its mode
(`sq8`, `pq`, …) and creates a new one in `"full"`.

#### Methods

**Core Operations:**
- `add_texts(texts, metadatas=None, ids=None)` - Add texts to the store
- `add_texts_bulk(texts, metadatas=None, ids=None)` - Bulk insert (faster for large batches)
- `enable_streaming(config=None)` - Enable the streaming channel `stream_insert` and `add_texts_streaming` need; call it once before them (it creates no collection). Takes an optional `velesdb.StreamingIngestConfig`. A streamed text becomes readable shortly after the insert returns, not before
- `add_texts_streaming(texts, metadatas=None, ids=None, ...)` - Stream-insert via the bounded-channel ingestion pipeline (returns the list of inserted IDs)
- `stream_insert(texts, metadatas=None, sparse_vectors=None, ids=None)` - Embed and send all texts through `Collection.stream_insert` in one call (append-only)
- `delete(ids)` - Delete documents by ID
- `delete_collection()` - Drop the collection and every document in it, by name (a store built with other settings than the stored collection's drops it too); every store on this path in this process sees the drop, and the next write creates it again with the store's settings. `delete()` without ids is refused and names this call
- `get_by_ids(ids)` - Retrieve documents by their IDs, in the order asked, each with its `id`
- `flush()` - Flush pending changes to disk

Metadata is stored whole next to the document's text, in one flat payload: lists, nested dicts and `None` included. The store writes two fields itself — `text`, and `_doc_id`, the id the document was written under — so a metadata key with one of those names is refused with a `ValueError`.

Every document a search, `get_by_ids` or `scroll` returns carries that id as `Document.id`, and only its own metadata: a document read from the store can be written back, or re-added under another id. A point written before the store kept document ids (or by another client) has no `_doc_id`: a search returns it under the decimal of its point id, which every method accepts back as the same point, and `get_by_ids` returns it under the id it was asked for.

**Search:**
- `similarity_search(query, k=4, filter=None)` - Search for similar documents; `filter` is the VelesDB filter dict, the one `as_retriever(search_kwargs={"filter": ...})` passes
- `similarity_search_with_score(query, k=4, filter=None)` - Search with raw scores (cosine scores normalized to [0, 1]; a raw distance, lower is closer, under `euclidean` and `hamming`)
- `similarity_search_with_relevance_scores(query, k=4, score_threshold=None, filter=None)` - Search with relevance scores, higher-is-closer under every metric: a `euclidean`/`hamming` distance `d` becomes `1 / (1 + d)`, so `score_threshold` (and `as_retriever(search_type="similarity_score_threshold")`) keeps the closest documents
- `similarity_search_by_vector(embedding, k=4, filter=None)` - Search with a pre-computed query vector
- `max_marginal_relevance_search(query, k=4, fetch_k=20, lambda_mult=0.5, filter=None)` - MMR search balancing relevance and diversity
  (relevance and redundancy are both the collection's metric, read
  higher-is-closer, so `lambda_mult` weighs two terms on one scale whatever
  the metric)
- `max_marginal_relevance_search_by_vector(embedding, k=4, fetch_k=20, lambda_mult=0.5, filter=None)` - MMR search with a pre-computed query vector
- `similarity_search_with_filter(query, k=4, filter=None)` - Search with metadata filtering
- `batch_search(queries, k=4, filter=None)` - Batch search multiple queries in parallel; `filter` applies to every query
- `batch_search_with_score(queries, k=4, filter=None)` - Batch search with scores
- `multi_query_search(queries, k=4, fusion="rrf", ...)` - **Multi-query fusion search**
- `multi_query_search_with_score(queries, k=4, ...)` - Multi-query search with fused scores
- `hybrid_search(query, k=4, vector_weight=0.5, filter=None)` - Hybrid vector+BM25 search
- `text_search(query, k=4, filter=None)` - Full-text BM25 search
- `contains_text_search(collection, column, keyword, k=10)` - VelesQL `CONTAINS_TEXT` substring search on a column
- `similarity_search_ids(query, k=4, filter=None)` - Vector search returning only `{id, score}` pairs (core parity surface)
- `query(query_str, params=None)` - Execute VelesQL query
- `match_query(query_str, params=None)` - Execute a VelesQL `MATCH` query, results converted to LangChain `Document`s

A keyword argument a method does not read is a `TypeError`, not a silent no-op: a misspelt `filter=` cannot return an unfiltered answer. `metadatas`, `ids` and `sparse_vectors` take exactly one entry per text.

**Utilities:**
- `as_retriever(**kwargs)` - Convert to LangChain retriever
- `from_texts(texts, embedding, ...)` - Create store from texts (class method)
- `client` - The `velesdb.Database` the store reads and writes (property), for what the store does not wrap: creating a graph collection, listing collections
- `get_collection_info()` - Get collection metadata (name, dimension, point_count)
- `is_empty()` - Check if collection is empty
- `scroll(cursor=None, batch_size=None, filter=None)` - Read all points in stable batches without a query vector; without a `batch_size`, a batch is 100 points, or the database's `search.max_results` when that is lower

**One database directory, one process.** Within a process, every store, graph retriever and memory
on the same `path` shares one database handle (`velesdb_common.database`):
one store per collection, or a memory beside a store, work side by side. The same engine `config`, by value, may be given to each; another one is
refused. The LangGraph memory tools (`make_memory_tools`) need a directory of their own: a
store on theirs, or they on a store's, raises a `ValueError` that says so. Across processes the engine's lock
remains — a second process that opens the directory gets
`[VELES-031] Database is already opened by another process`; serve several
processes from one `velesdb-server` instead.

## Advanced Features

### Multi-Query Fusion (MQG)
Search with multiple query reformulations and fuse results using various strategies.
Perfect for RAG pipelines using Multiple Query Generation (MQG).

```python
# Basic usage with RRF (Reciprocal Rank Fusion)
results = vectorstore.multi_query_search(
    queries=["travel to Greece", "Greek vacation", "Athens trip"],
    k=10,
)

# With weighted fusion (like SearchXP's scoring)
results = vectorstore.multi_query_search(
    queries=["travel Greece", "vacation Mediterranean"],
    k=10,
    fusion="weighted",
    fusion_params={
        "avg_weight": 0.6,   # Average score weight
        "max_weight": 0.3,   # Maximum score weight  
        "hit_weight": 0.1,   # Hit ratio weight
    }
)

# Get fused scores
results_with_scores = vectorstore.multi_query_search_with_score(
    queries=["query1", "query2", "query3"],
    k=5,
    fusion="rrf",
    fusion_params={"k": 60}  # RRF parameter
)
for doc, score in results_with_scores:
    print(f"{score:.3f}: {doc.page_content}")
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
# Relative Score Fusion — explicit control over dense vs sparse weight
results = vectorstore.multi_query_search(
    queries=["semantic search", "keyword retrieval"],
    k=10,
    fusion="relative_score",
    fusion_params={"dense_weight": 0.7, "sparse_weight": 0.3}
)
```

### Advanced Search

#### `search_quality` — Quality Presets

Control the recall/latency trade-off for all similarity searches with a single
parameter set at construction time or overridden per-call.

```python
# Set once on the store — applies to every similarity_search call
tuned = VelesDBVectorStore(
    embedding=OpenAIEmbeddings(),
    path="./tuned_data",
    search_quality="accurate",   # higher recall at the cost of latency
)
tuned.add_texts(["Gradient descent trains a machine learning model"])

results = tuned.similarity_search("machine learning", k=10)

# Override per-call via kwargs
results = tuned.similarity_search_with_score(
    "machine learning", k=10, search_quality="fast",
)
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

The preset applies next to a filter too. A dense + sparse search
(`sparse_vector=...`) takes no preset: the store's default is not applied to
it, and a `search_quality` passed in the same call is refused with a
`ValueError`.

#### Dense + sparse search

```python
vectorstore.add_texts(["alpha", "beta"], sparse_vectors=[{4: 1.0}, {7: 0.5}])

results = vectorstore.similarity_search(
    "alpha", k=2, sparse_vector={4: 1.0}, filter=None,
)
```

The two rankings are fused by the engine (the scores are fused scores, higher
is better under every metric), and `filter` restricts both. A search that cannot run
— the collection holds no sparse vectors, `sparse_index_name` names an index
that does not exist — raises the engine's error (`ValueError`, `VELES-009`):
the dense results are not returned in its place. `sparse_index_name` without
`sparse_vector` is refused.

#### `similarity_search_with_ef(query, ef_search, k)`

Search with an explicit HNSW `ef_search` parameter to trade query latency for recall.
Higher `ef_search` increases recall at the cost of slower search.

```python
# Use a high ef_search for maximum recall at query time
results = vectorstore.similarity_search_with_ef(
    query="machine learning",
    ef_search=256,
    k=10
)
```

`ef_search` combines with `filter` through the binding's
`search_with_quality_and_filter` entry point ([#2302](https://github.com/cyberlife-coder/VelesDB/issues/2302)):

```python
flt = {"condition": {"type": "eq", "field": "category", "value": "tech"}}
results = vectorstore.similarity_search_with_ef("machine learning", ef_search=256, filter=flt)
# Filtered search tuned at ef_search=256.
```

### Hybrid Search (Vector + BM25)

```python
# Combine vector similarity with keyword matching
results = vectorstore.hybrid_search(
    query="machine learning performance",
    k=5,
    vector_weight=0.7  # 70% vector, 30% BM25
)
for doc, score in results:
    print(f"{score:.3f}: {doc.page_content}")
```

### Full-Text Search (BM25)

```python
# Pure keyword-based search
results = vectorstore.text_search("VelesDB Rust", k=5)
for doc, score in results:
    print(f"{score:.3f}: {doc.page_content}")
```

### Metadata Filtering

```python
# Search with filters
tech_docs = vectorstore.similarity_search_with_filter(
    query="database",
    k=5,
    filter={"condition": {"type": "eq", "field": "category", "value": "tech"}}
)
```

`filter=` is the engine's own filter JSON, passed to `velesdb` unchanged: the
store neither translates nor checks its conditions, so their meaning is the
installed engine's. One case differs between the engines the package admits:
a `neq`, or a `not` around a comparison, on a field a document does not have.
The `velesdb` 8.2.0 wheel selects that document; later engines select it
neither under the comparison nor under its negation. For a filter whose
meaning does not depend on the engine, build the conditions with
`velesdb_common.filters`: `differs(field, value, absent_matches=...)` says
on which side a document without the field falls, and a comparison built
with `compare(..., exact=True)` can go under `negate(...)`.

```python
from velesdb_common.filters import as_filter, differs

not_tech = vectorstore.similarity_search(
    "database", k=5,
    filter=as_filter(differs("category", "tech", absent_matches=True)),
)
```

### Streaming inserts

The streaming inserts go through the engine's bounded ingestion channel, which
has to be enabled on the store first — once per open store, before the first
streaming insert, including on a store that has no collection yet:

```python
vectorstore.enable_streaming()
streamed_ids = vectorstore.add_texts_streaming(["gamma", "delta"])
```

`add_texts_streaming` returns the ids as soon as the texts are queued. The
channel drains in the background, so a streamed text becomes readable shortly
after the call returns, not before; use `add_texts` when the next line reads
what was written. Without `enable_streaming()` the insert raises
`RuntimeError` ("streaming is not configured …"): on a store with no
collection yet before anything is created, on a stored collection the
engine's own (its streaming may have been enabled without this store).

A write that is refused leaves the database as it was: `batch_size` and the
streaming check come before anything is embedded or stored, a vector whose
length is not the others' (or the stored collection's) is refused with
`velesdb.DimensionMismatchError` before anything is sent, and when the
engine refuses the first write of a collection the call created (a value
that is not finite), the collection is dropped again.

### Cross-Collection MATCH

The `query()` method runs single-collection VelesQL/MATCH queries against the
vector store's own collection:

```python
matched = vectorstore.query(
    "MATCH (d) WHERE d.category = 'tech' RETURN d.category LIMIT 20"
)
for doc in matched:
    print(doc.page_content, doc.metadata["d.category"])
```

Each match is a `Document`, and a projected column is in its metadata under
the name it was returned as (`d.category`).

An aggregate (`COUNT`, `SUM`, `AVG`, `MIN`, `MAX` or `GROUP BY`) returns one
`Document` per row of values — one without `GROUP BY`, one per group with
it — whose `metadata` is the row and whose `page_content` lists it as
`column: value` lines:

<!-- aggregate: needs a velesdb that returns an aggregate's rows -->
```python
docs = vectorstore.query(
    "SELECT category, COUNT(*) FROM knowledge_base GROUP BY category"
)
for doc in docs:
    print(doc.page_content)   # category: tech / count: 2
```

Each group's values are in `doc.metadata` (`doc.metadata["category"]`,
`doc.metadata["count"]`); `vectorstore.aggregate(...)` returns the rows
themselves, as dicts. The published `velesdb` 8.2.0 wheel answers an
aggregate with the collection's points, and one without `GROUP BY` that
matches no point with no row at all: on it `query()` and `aggregate()` raise
a `RuntimeError` that says so, because neither is the answer (such an
aggregate always has exactly one row).

Every statement method runs on the store's own collection: `query()` and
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
the rows `query()` returns, so a refusal of `query()` names it there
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
`query()`, `query()` for points handed to `aggregate()`. Applied as written,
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
method that runs it (`match_query()` sends a `SELECT` to `query()`, `aggregate()` a
statement that returns points to `query()`), and every refusal opens with
the method and its own kinds (`match_query() runs MATCH statements only,
and this one ...`).

An aggregate is told from a search by the engine's own verdict where the
installed `velesdb`'s parse gives one (`ParsedStatement.is_aggregation()`).
Otherwise the engine's rule is applied with the parse's predicates: a
`GROUP BY` on a vector search (`NEAR`, `NEAR_FUSED`, `SPARSE_NEAR`) groups
the search's scored points, one per group, so it is a search and runs
through `query()`; any other `GROUP BY` aggregates; and a column the parser
names like an aggregate (`COUNT(*)` and a column `Count` alike) is read
from the statement's text. On a `velesdb` whose parse has
`read_collections()` but not `is_aggregation()`, a statement that selects
such a column and holds a `--` cannot be classified: `query()` and
`aggregate()` refuse it before it runs and ask for it without the comment. An `EXPLAIN` is refused by
name as well — `explain()` adds its own, so it takes the statement without
one.

> **Cross-collection `@collection` MATCH is not available through the LangChain
> integration.** `vectorstore.query()` delegates to a single `velesdb.Collection`,
> and an annotation naming another collection is refused. For cross-collection
> MATCH, use the core `velesdb.Database` API or the [REST server](https://github.com/cyberlife-coder/VelesDB)
> directly. (Tracked in `docs/reference/ECOSYSTEM_PARITY.md`, action item #7.)

## Graph Retrieval

`GraphRetriever` finds seed documents by vector search, then expands the
context through a VelesDB graph collection whose node ids are the points the
documents are stored under: `velesdb_common.ids.point_id(doc.id)`. Native mode reuses the vector
store's database, so create the graph collection there first:

```python
from langchain_velesdb import GraphRetriever

vectorstore.client.create_graph_collection("kg")  # once, then add nodes and edges
graph_retriever = GraphRetriever(
    vector_store=vectorstore,
    mode="native",
    graph_collection_name="kg",
    seed_k=3,      # vector hits the graph is expanded from
    expand_k=10,   # max documents returned, seeds included
    max_depth=2,   # BFS traversal depth
)
graph_docs = graph_retriever.invoke("What is VelesDB?")
```

The result holds the `seed_k` vector hits first, best score first, then the
documents the graph reaches from them, seed by seed in traversal order, until
`expand_k` documents in all. A document already returned, or one the vector
store cannot return, is skipped and takes no slot. Seeds carry
`graph_depth=0`; a neighbour carries its hops from the nearest seed as
`graph_depth`, and no `relevance_score`: it was reached through the graph,
not scored. `low_latency=True` returns the seeds only.

`score_threshold` keeps only the seeds whose relevance score — the one
`similarity_search_with_relevance_scores` returns, higher-is-closer under
every metric — reaches it. Its default is `None`: no threshold, every seed is
kept. Under `dot` the relevance is the raw product, which can be negative.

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
native mode's, `server_url` and `timeout_ms` REST mode's. One of the other
mode's, set to anything but its default, raises `ValueError` naming it
instead of being ignored.

The numeric arguments are read at construction, before pydantic coerces
them, and refused under their own name: `seed_k` and `expand_k` (whole
numbers from 1), `max_depth` (a whole number from 0 to `2**32 - 1`),
`score_threshold` (a finite number or `None`) and `timeout_ms` (a whole
number of milliseconds from 1 to 30000). `True` or `2.0` is not a whole
number.

`GraphQARetriever` (also exported) extends `GraphRetriever` for Q&A: it adds
content-hash deduplication (`deduplicate=True`) and re-ranks results seeds
first then by `graph_depth`.

## Features

- **High Performance**: VelesDB's Rust backend delivers sub-millisecond latencies
- **SIMD Optimized**: Hardware-accelerated vector operations  
- **Multi-Query Fusion**: Native support for MQG pipelines with RRF/Weighted fusion
- **Hybrid Search**: Combine vector similarity with BM25 text matching
- **Full-Text Search**: BM25 ranking for keyword queries
- **Metadata Filtering**: Filter results by document attributes
- **Simple Setup**: Self-contained single binary, no external services required
- **LangChain VectorStore API**: implements `add_texts`, `add_documents`,
  `similarity_search`, `similarity_search_with_score`,
  `similarity_search_with_relevance_scores`, `similarity_search_by_vector`,
  `max_marginal_relevance_search` (+ `_by_vector`), `get_by_ids`, `delete`,
  `from_texts`, and `as_retriever` (including `search_type="mmr"`), so it
  plugs into standard retriever-based chains and agents. Async (`a*`)
  methods fall back to LangChain's default thread-pool wrappers.

## Agent Memory (optional)

`langchain-velesdb` also re-exports three agent-memory wrappers around VelesDB's
native memory subsystems. They are imported lazily — if the underlying
`langchain` extras aren't installed, the import becomes a no-op and the
symbols are exposed as `None`.

```python
from langchain_velesdb import (
    VelesDBChatMemory,           # short-term conversational buffer
    VelesDBSemanticMemory,       # long-term knowledge store
    VelesDBProceduralMemory,     # learned action patterns with reinforcement
)
```

See `langchain_velesdb/memory.py` for the full per-class API (chat history
buffer with optional embedding, semantic recall with score, procedural
reinforcement). Tests under `integrations/langchain/tests/` exercise each.

`VelesDBChatMemory.save_context` reads a turn as LangChain's own chat
memories do: the input under `input_key` (unset: the one input that is not a
memory variable or `stop`), the output under `output_key` (unset: the only
output, else `output`). A turn it cannot resolve raises `ValueError` and
nothing is stored.

`VelesDBProceduralMemory.learn` takes a `metadata` argument, but the engine
keeps a procedure's name, steps, embedding and confidence and no metadata: a
metadata other than `None` or `{}` raises `ValueError` before the name is
embedded or anything is stored, instead of being dropped.

Numbers are read under their own name before anything is embedded or
stored: `window`, `k` and `top_k` are whole numbers from 1, `confidence` and
`min_confidence` finite numbers in `[0.0, 1.0]`, and `dimension` a whole
number from 1 to 65536. A `fact_id` or a numeric `reinforce` id is a whole
number from 0 to `2**64 - 1`. `True` or `2.0` is not a whole number.

### Chat memory timestamps

`VelesDBChatMemory` stamps each message in Unix seconds, the unit the
engine's `auto_expire` reads when it consolidates old episodes. Three things
follow from how the clock works:

- **One second per message.** Each message gets its own second, so a burst
  runs ahead of the wall clock by one second per message until the wall clock
  catches up. The stamps order the conversation; they are not a precise time
  of day.
- **The clock is the database's.** It starts at the newest event of the
  database's episodic store, which the engine cannot scope to one
  conversation. A reopened memory therefore continues after the turns already
  stored — and an event stamped in the future by anything else writing that
  store moves the clock there. Every memory on one `path` in a process
  shares one agent memory and one clock (`velesdb_common.open_agent_memory`):
  two chat memories there read one conversation, stamped in one sequence.
  Give each conversation its own `path`.
- **A store written in milliseconds stays in milliseconds.** Stores created
  before this version stamped in milliseconds. Opening one emits a
  `UserWarning`; new turns continue its series (newest + 1, + 2, …) so the
  order is kept, but none of its events is ever old enough for `auto_expire`
  to consolidate. Start a new store to get timestamps in seconds.

## License

MIT License (this integration). See [LICENSE](https://github.com/cyberlife-coder/VelesDB/blob/main/integrations/langchain/LICENSE) for details.

VelesDB Core itself is licensed under the [VelesDB Core License 1.0](https://github.com/cyberlife-coder/VelesDB/blob/main/LICENSE) (based on ELv2).
