# VelesDB Server — REST Tour (curl cookbook)

A hands-on, copy-pasteable tour of the `velesdb-server` HTTP API. Every block
below runs against a server started with:

```bash
velesdb-server --port 8080 --data-dir ./velesdb_data
```

The page is a program: its commands run in order, top to bottom, on an empty
data directory, and each one answers a `2xx` status unless the line above it
says `# expects HTTP <status>`. CI replays it that way against the server it
builds ([`scripts/replay-doc-commands.py`](../../scripts/replay-doc-commands.py)),
so a recipe that stops working fails the build. Pasted out of order, a recipe
may meet a collection that does not exist yet, or one that already does (`409`).
The responses shown were copied from such a run; timings differ from one run
to the next.

> **Scope.** This is a *cookbook*: short recipes you can paste into a terminal.
> For the exhaustive endpoint specification (every field, every status code),
> use [`docs/reference/api-reference.md`](../reference/api-reference.md) or the
> machine-readable [`docs/openapi.yaml`](../openapi.yaml).

## Route prefixes

All routes are served twice:

| Prefix | Status | Example |
|--------|--------|---------|
| `/v1/` | **Canonical** — use this | `POST /v1/collections` |
| `/` | Legacy, still functional; responses carry `deprecation: true` and `x-api-deprecated: Use /v1/ prefix` | `POST /collections` |

The recipes below use the canonical `/v1/` prefix.

---

## 1. Collections

```bash
# Create a vector collection (default: full precision, cosine)
curl -X POST http://localhost:8080/v1/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "documents", "dimension": 768, "metric": "cosine"}'
```

Response (`201 Created`):

```json
{"message":"Collection created","name":"documents","type":"vector","warnings":["Collection dimension and metric are immutable after creation. If your embedding model changes, create a new collection and reindex data.","For first queries, start without strict filters/thresholds, then tighten progressively."]}
```

```bash
# SQ8 collection: on a Cosine or Euclidean collection the index is traversed
# on 1-byte codes and the top-k is re-ranked on the f32 vectors, which are
# kept. Aliases: "sq8", "int8"
curl -X POST http://localhost:8080/v1/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "compressed", "dimension": 768, "metric": "cosine", "storage_mode": "sq8"}'

# Hamming collection. `storage_mode: "binary"` is accepted and persisted, and
# stores f32 like "full" today. Aliases: "binary", "bit"
curl -X POST http://localhost:8080/v1/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "fingerprints", "dimension": 256, "metric": "hamming", "storage_mode": "binary"}'

# List collections
curl http://localhost:8080/v1/collections

# Collection details (name, dimension, metric, point_count, storage_mode)
curl http://localhost:8080/v1/collections/documents

# Delete a collection
curl -X DELETE http://localhost:8080/v1/collections/documents
```

`documents` is gone from here on: the next sections work on `demo`, which
section 2 creates.

### Collection types

`collection_type` accepts `"vector"` (the default), `"metadata_only"`, or
`"graph"`.

```bash
# Metadata-only collection (no vectors) — reference data, lookups
curl -X POST http://localhost:8080/v1/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "entities", "collection_type": "metadata_only"}'

# Graph collection. Omit `graph_schema` entirely for a schemaless graph
# that accepts any node/edge type:
curl -X POST http://localhost:8080/v1/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "kg", "collection_type": "graph"}'

# Graph collection whose nodes may carry an embedding: add `dimension`
# (and `metric`). Only such a graph answers `/graph/search` (section 5).
curl -X POST http://localhost:8080/v1/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "kg_embedded", "collection_type": "graph", "dimension": 4, "metric": "cosine"}'
```

For a strict schema, pass the full `graph_schema` object. `schemaless` is
required; `node_types` / `edge_types` are typed objects (not bare strings), and
each `properties` map declares the allowed property types (omit it, or pass
`{}`, for none), and `{"schemaless": true}` alone is a complete schemaless
schema. A strict one:

```bash
curl -X POST http://localhost:8080/v1/collections \
  -H "Content-Type: application/json" \
  -d '{
        "name": "kg_strict",
        "collection_type": "graph",
        "graph_schema": {
          "schemaless": false,
          "node_types": [
            {"name": "Person",  "properties": {"name": "string"}},
            {"name": "Company", "properties": {}}
          ],
          "edge_types": [
            {"name": "WORKS_AT", "from_type": "Person", "to_type": "Company", "properties": {}},
            {"name": "KNOWS",    "from_type": "Person", "to_type": "Person",  "properties": {}}
          ]
        }
      }'
```

### Optional HNSW tuning parameters

For vector collections, four optional fields override the auto-tuned index
parameters. Omit them to let VelesDB derive values from the vector dimension:

| Field | Meaning | Default (auto-tuned) |
|-------|---------|----------------------|
| `hnsw_m` | Max neighbor connections per node | 24 (≤256 dim) / 32 (>256 dim) |
| `hnsw_ef_construction` | Build-time search breadth | 300 (≤256 dim) / 400 (>256 dim) |
| `hnsw_alpha` | Factor that widens the choice of a node's links; above 1.0, more are kept | 1.0 |
| `hnsw_max_elements` | Initial capacity hint (pre-sizing for bulk import) | 100000 |

```bash
curl -X POST http://localhost:8080/v1/collections \
  -H "Content-Type: application/json" \
  -d '{
        "name": "tuned",
        "dimension": 768,
        "metric": "cosine",
        "hnsw_m": 48,
        "hnsw_ef_construction": 800,
        "hnsw_max_elements": 500000
      }'
```

See [TUNING_GUIDE.md](TUNING_GUIDE.md) for how to choose these values.

---

## 2. Points

The examples below use a 4-dimensional collection so they can be pasted as-is:

```bash
curl -X POST http://localhost:8080/v1/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "demo", "dimension": 4, "metric": "cosine"}'

# Upsert points (insert or replace by ID)
curl -X POST http://localhost:8080/v1/collections/demo/points \
  -H "Content-Type: application/json" \
  -d '{
        "points": [
          {"id": 1, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"title": "Rust Programming Guide", "content": "A guide to rust programming", "category": "tech"}},
          {"id": 2, "vector": [0.9, 0.4, 0.0, 0.0], "payload": {"title": "Systems Programming in Rust", "content": "Systems programming with rust", "category": "tech"}},
          {"id": 9, "vector": [0.0, 0.0, 0.0, 1.0], "payload": {"title": "Scratch", "category": "misc"}}
        ]
      }'
```

Response: `{"count":3,"message":"Points upserted"}`

```bash
# Get a point by ID
curl http://localhost:8080/v1/collections/demo/points/1

# Delete a point by ID (the scratch one: points 1 and 2 are searched below)
curl -X DELETE http://localhost:8080/v1/collections/demo/points/9
```

Bulk ingestion with backpressure uses
`POST /v1/collections/{name}/stream/insert`; see the
[API reference](../reference/api-reference.md#post-collectionsnamestreaminsert).

---

## 3. Search

```bash
# Vector similarity search, with a metadata filter
curl -X POST http://localhost:8080/v1/collections/demo/search \
  -H "Content-Type: application/json" \
  -d '{
        "vector": [1.0, 0.0, 0.0, 0.0],
        "top_k": 5,
        "filter": {"condition": {"type": "eq", "field": "category", "value": "tech"}}
      }'
```

Response (point IDs are serialized as strings in payload-bearing result sets):

```json
{"results":[{"id":"1","score":1.0,"payload":{"category":"tech","content":"A guide to rust programming","title":"Rust Programming Guide"}},{"id":"2","score":0.91381156,"payload":{"category":"tech","content":"Systems programming with rust","title":"Systems Programming in Rust"}}]}
```

### The `mode` parameter

```bash
# Named quality mode
curl -X POST http://localhost:8080/v1/collections/demo/search \
  -H "Content-Type: application/json" \
  -d '{"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 10, "mode": "accurate"}'

# Fixed ef_search
curl -X POST http://localhost:8080/v1/collections/demo/search \
  -H "Content-Type: application/json" \
  -d '{"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 10, "mode": "custom:256"}'

# Two-phase adaptive ef_search (auto-escalation for hard queries)
curl -X POST http://localhost:8080/v1/collections/demo/search \
  -H "Content-Type: application/json" \
  -d '{"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 10, "mode": "adaptive:32:512"}'
```

| Value | Description |
|-------|-------------|
| `fast` | Low latency: 97.4% recall@10* |
| `balanced` | Default: 99.8% recall@10* |
| `accurate` | High precision: 100% recall@10*; 0.98 on SIFT1M's 1M |
| `perfect` | Exhaustive scan — the exact top-k |
| `autotune` (aliases `auto`, `auto_tune`) | ef computed from collection size |
| `custom:<ef>` | Fixed `ef_search` in 16–4096, e.g. `custom:256` |
| `adaptive:<min>:<max>` | Two-phase adaptive, both bounds in 16–4096, e.g. `adaptive:32:512` |

\* Recall@10 in `recall_benchmark` (10K random 128-D vectors, an index built with `HnswParams::max_recall`, 100 queries), measured 2026-09-10 on 6.0.0; see [BENCHMARKS.md](../BENCHMARKS.md#hnsw-recall-profiles-10k128d).

[SEARCH_MODES.md](SEARCH_MODES.md) explains the latency/recall trade-off in
detail. A `mode` the server cannot parse (a typo, or `adaptive` with `min`
above `max`) is a `400` naming the accepted forms on `/search` and
`/search/ids`, whatever the request's shape (dense, sparse, or both), and on
each `/search/batch` entry, even where the mode is not applied. The search
endpoints with no `mode` field (`/search/hybrid`, `/search/text`,
`/search/multi`, `/search/multi/ids`, `/graph/search`) ignore it, as they
ignore any field they do not know.

### Full-text (BM25)

```bash
curl -X POST http://localhost:8080/v1/collections/demo/search/text \
  -H "Content-Type: application/json" \
  -d '{"query": "rust programming", "top_k": 10}'
```

```json
{"results":[{"id":"1","score":0.50981885,"payload":{"category":"tech","content":"A guide to rust programming","title":"Rust Programming Guide"}},{"id":"2","score":0.49322444,"payload":{"category":"tech","content":"Systems programming with rust","title":"Systems Programming in Rust"}}]}
```

### Sparse vectors (learned sparse / SPLADE-style)

A sparse index exists once an upsert has written to it. A point carries its
sparse vector beside the dense one: in `sparse_vector` (the default index), in
`sparse_vectors` (a map of named indexes), or in both. Each accepts the
parallel-array form shown here or the Qdrant-compatible dict form
`{"42": 0.5, "1337": 1.2}`. `GET .../points/{id}` and `.../points/scroll`
return them in `sparse_vectors`, the default index under `""`.

```bash
# Write the default sparse index and one named `splade`
curl -X POST http://localhost:8080/v1/collections/demo/points \
  -H "Content-Type: application/json" \
  -d '{
        "points": [
          {
            "id": 3,
            "vector": [0.0, 1.0, 0.0, 0.0],
            "sparse_vector": {"indices": [42, 1337], "values": [0.5, 1.2]},
            "sparse_vectors": {"splade": {"indices": [42], "values": [0.9]}}
          }
        ]
      }'

# Query the default index
curl -X POST http://localhost:8080/v1/collections/demo/search \
  -H "Content-Type: application/json" \
  -d '{"sparse_vector": {"indices": [42, 1337], "values": [0.5, 1.2]}, "top_k": 10}'

# Query a named index: send `sparse_vectors` (a map) plus `sparse_index`,
# which says which index to search.
curl -X POST http://localhost:8080/v1/collections/demo/search \
  -H "Content-Type: application/json" \
  -d '{
        "sparse_vectors": {"splade": {"indices": [42], "values": [0.9]}},
        "sparse_index": "splade",
        "top_k": 10
      }'
```

A sparse query on an index no upsert has written is a `400` with code
`VELES-009` (the default index is shown as `<default>` in the message):

```bash
# expects HTTP 400
curl -X POST http://localhost:8080/v1/collections/demo/search \
  -H "Content-Type: application/json" \
  -d '{
        "sparse_vectors": {"bm42": {"indices": [42], "values": [0.9]}},
        "sparse_index": "bm42",
        "top_k": 10
      }'
```

```json
{"error":"[VELES-009] Configuration error: Sparse index 'bm42' not found","code":"VELES-009"}
```

### Hybrid, batch, multi-query fusion

```bash
# Hybrid search (dense vector + BM25 text)
curl -X POST http://localhost:8080/v1/collections/demo/search/hybrid \
  -H "Content-Type: application/json" \
  -d '{
        "vector": [1.0, 0.0, 0.0, 0.0],
        "query": "rust programming",
        "top_k": 10,
        "vector_weight": 0.7
      }'

# Batch search (several queries evaluated in parallel)
curl -X POST http://localhost:8080/v1/collections/demo/search/batch \
  -H "Content-Type: application/json" \
  -d '{
        "searches": [
          {"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 5},
          {"vector": [0.0, 1.0, 0.0, 0.0], "top_k": 5}
        ]
      }'

# Multi-query fusion (multi-query generation for RAG), RRF strategy
curl -X POST http://localhost:8080/v1/collections/demo/search/multi \
  -H "Content-Type: application/json" \
  -d '{
        "vectors": [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
        "top_k": 10,
        "strategy": "rrf",
        "rrf_k": 60
      }'

# Multi-query fusion, weighted strategy
curl -X POST http://localhost:8080/v1/collections/demo/search/multi \
  -H "Content-Type: application/json" \
  -d '{
        "vectors": [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]],
        "top_k": 10,
        "strategy": "weighted",
        "avg_weight": 0.6,
        "max_weight": 0.3,
        "hit_weight": 0.1
      }'
```

### Distance metrics

| Metric | API value | Aliases | Use case |
|--------|-----------|---------|----------|
| Cosine | `cosine` | | Text embeddings |
| Euclidean | `euclidean` | | Spatial data |
| Dot product | `dot` | `dotproduct`, `inner`, `ip` | Pre-normalized vectors |
| Hamming | `hamming` | | Binary vectors |
| Jaccard | `jaccard` | | Set similarity |

---

## 4. VelesQL

```bash
# SELECT with vector search
curl -X POST http://localhost:8080/v1/query \
  -H "Content-Type: application/json" \
  -d '{
        "query": "SELECT * FROM demo WHERE VECTOR NEAR $v LIMIT 5",
        "params": {"v": [1.0, 0.0, 0.0, 0.0]}
      }'
```

```json
{
  "results": [
    {"category": "tech", "content": "A guide to rust programming", "id": 1, "title": "Rust Programming Guide"},
    {"category": "tech", "content": "Systems programming with rust", "id": 2, "title": "Systems Programming in Rust"},
    {"id": 3}
  ],
  "timing_ms": 2.27532,
  "took_ms": 2,
  "rows_returned": 3,
  "meta": {"velesql_contract_version": "3.0.0", "count": 3}
}
```

A row is the point's payload with its `id`; point 3, stored without a payload
in the sparse recipe above, is its `id` alone.

```bash
# Full-text MATCH predicate
curl -X POST http://localhost:8080/v1/query \
  -H "Content-Type: application/json" \
  -d '{
        "query": "SELECT * FROM demo WHERE content MATCH '\''rust'\'' LIMIT 10",
        "params": {}
      }'

# Aggregation-only endpoint
curl -X POST http://localhost:8080/v1/aggregate \
  -H "Content-Type: application/json" \
  -d '{
        "query": "SELECT category, COUNT(*) FROM demo GROUP BY category",
        "params": {}
      }'
```

```json
{"result":[{"category":"tech","count":2},{"category":null,"count":1}],"timing_ms":1.325093,"meta":{"velesql_contract_version":"3.0.0","count":2}}
```

```bash
# Query plan
curl -X POST http://localhost:8080/v1/query/explain \
  -H "Content-Type: application/json" \
  -d '{
        "query": "SELECT * FROM demo WHERE VECTOR NEAR $v LIMIT 5",
        "params": {"v": [1.0, 0.0, 0.0, 0.0]}
      }'
```

```json
{
  "query": "SELECT * FROM demo WHERE VECTOR NEAR $v LIMIT 5",
  "query_type": "SELECT",
  "collection": "demo",
  "plan": [
    {"step": 1, "operation": "VectorSearch", "description": "ANN search using HNSW index with NEAR clause", "estimated_rows": null},
    {"step": 2, "operation": "Limit", "description": "Apply LIMIT 5 OFFSET 0", "estimated_rows": 5}
  ],
  "estimated_cost": {
    "uses_index": true,
    "index_name": "HNSW",
    "selectivity": 0.01,
    "complexity": "O(log n)"
  },
  "features": {
    "has_vector_search": true,
    "has_filter": false,
    "has_order_by": false,
    "has_group_by": false,
    "has_aggregation": false,
    "has_join": false,
    "has_fusion": false,
    "limit": 5,
    "offset": null
  },
  "cache_hit": true,
  "plan_reuse_count": 1
}
```

`cache_hit` is `true` here because the first recipe of this section already
ran the same statement; on a statement the server has not seen it is `false`,
with a `plan_reuse_count` of 0.

Language reference: [VELESQL_SPEC.md](../VELESQL_SPEC.md) and the
[VelesQL cheatsheet](../reference/VELESQL_CHEATSHEET.md).

---

## 5. Graph API

The `/graph/...` routes work on a graph collection (`kg`, created in section
1). A node exists once it stores a payload, and an edge is refused (`404`,
`VELES-022`) until both of its ends exist, so the nodes come first. `_labels`
is what a `MATCH` pattern such as `(a:Person)` reads.

```bash
# Store three nodes
curl -X PUT http://localhost:8080/v1/collections/kg/graph/nodes/1/payload \
  -H "Content-Type: application/json" \
  -d '{"payload": {"name": "Alice", "role": "engineer", "_labels": ["Person"]}}'
curl -X PUT http://localhost:8080/v1/collections/kg/graph/nodes/2/payload \
  -H "Content-Type: application/json" \
  -d '{"payload": {"name": "Bob", "_labels": ["Person"]}}'
curl -X PUT http://localhost:8080/v1/collections/kg/graph/nodes/3/payload \
  -H "Content-Type: application/json" \
  -d '{"payload": {"name": "Acme", "_labels": ["Company"]}}'

# Read a node payload
curl http://localhost:8080/v1/collections/kg/graph/nodes/1/payload

# Add edges (id, source, target, label are required)
curl -X POST http://localhost:8080/v1/collections/kg/graph/edges \
  -H "Content-Type: application/json" \
  -d '{"id": 1, "source": 1, "target": 2, "label": "KNOWS"}'
curl -X POST http://localhost:8080/v1/collections/kg/graph/edges \
  -H "Content-Type: application/json" \
  -d '{"id": 2, "source": 2, "target": 3, "label": "WORKS_AT"}'

# List edges filtered by label (label is required)
curl "http://localhost:8080/v1/collections/kg/graph/edges?label=KNOWS"

# Total edge count
curl http://localhost:8080/v1/collections/kg/graph/edges/count

# List all node IDs
curl http://localhost:8080/v1/collections/kg/graph/nodes

# Edges of one node (direction: in, out, both)
curl "http://localhost:8080/v1/collections/kg/graph/nodes/1/edges?direction=out"

# Node degree (in + out)
curl http://localhost:8080/v1/collections/kg/graph/nodes/1/degree

# Traversal from one node (BFS or DFS)
curl -X POST http://localhost:8080/v1/collections/kg/graph/traverse \
  -H "Content-Type: application/json" \
  -d '{"source": 1, "strategy": "bfs", "max_depth": 3, "limit": 100}'
```

```json
{"results":[{"target_id":"2","depth":1,"path":["1"]},{"target_id":"3","depth":2,"path":["1","2"]}],"has_more":false,"stats":{"visited":2,"depth_reached":2}}
```

```bash
# Parallel multi-source BFS
curl -X POST http://localhost:8080/v1/collections/kg/graph/traverse/parallel \
  -H "Content-Type: application/json" \
  -d '{"sources": [1, 2], "max_depth": 3, "limit": 100}'

# Streaming traversal (Server-Sent Events)
curl "http://localhost:8080/v1/collections/kg/graph/traverse/stream?start_node=1"
```

`/graph/search` ranks the nodes of a graph by the similarity of their
embedding to a vector. It needs a graph created with `dimension`
(`kg_embedded`, section 1); on `kg` it answers `400`. No REST route stores a
node embedding today: they are written through the embedded API
(`GraphCollection::upsert_node`), so on a graph filled over REST the list is
empty.

```bash
# Nearest graph nodes by embedding similarity
curl -X POST http://localhost:8080/v1/collections/kg_embedded/graph/search \
  -H "Content-Type: application/json" \
  -d '{"vector": [1.0, 0.0, 0.0, 0.0], "top_k": 10}'
```

Response: `{"results":[]}`

### MATCH (Cypher-style pattern matching)

```bash
curl -X POST http://localhost:8080/v1/collections/kg/match \
  -H "Content-Type: application/json" \
  -d '{"query": "MATCH (a:Person)-[:KNOWS]->(b:Person) RETURN a.name, b.name LIMIT 10"}'
```

```json
{"results":[{"bindings":{"a":"1","b":"2"},"depth":1,"projected":{"a.name":"Alice","b.name":"Bob"}}],"took_ms":1,"count":1,"meta":{"velesql_contract_version":"3.0.0"}}
```

`bindings` maps each alias of the pattern to the id of the node it matched,
and `projected` holds each `RETURN` item under the name the query gave it.

A vector collection takes `MATCH` too, and there a row can be scored against
a vector. Its points are the nodes, labelled by `_labels` like any other; its
edges are *relations*, created through `/relations` (the edge id is
assigned).

```bash
# Two labelled points and a relation between them
curl -X POST http://localhost:8080/v1/collections/demo/points \
  -H "Content-Type: application/json" \
  -d '{
        "points": [
          {"id": 20, "vector": [1.0, 0.0, 0.0, 0.0], "payload": {"name": "Alice", "_labels": ["Person"]}},
          {"id": 21, "vector": [0.9, 0.4, 0.0, 0.0], "payload": {"name": "Bob", "_labels": ["Person"]}}
        ]
      }'
curl -X POST http://localhost:8080/v1/collections/demo/relations \
  -H "Content-Type: application/json" \
  -d '{"source": 20, "target": 21, "rel_type": "KNOWS"}'

# MATCH combined with vector similarity scoring: a row is kept when its
# score against `vector` is at least `threshold` (cosine)
curl -X POST http://localhost:8080/v1/collections/demo/match \
  -H "Content-Type: application/json" \
  -d '{
        "query": "MATCH (a:Person)-[:KNOWS]->(b:Person) RETURN a.name, b.name LIMIT 10",
        "vector": [1.0, 0.0, 0.0, 0.0],
        "threshold": 0.5
      }'
```

```json
{"results":[{"bindings":{"a":"20","b":"21"},"score":0.91381156,"depth":1,"projected":{"a.name":"Alice","b.name":"Bob"}}],"took_ms":1,"count":1,"meta":{"velesql_contract_version":"3.0.0"}}
```

Removing an edge comes last in this section: a traversal or a `MATCH` sent
after this call no longer sees it.

```bash
# Remove an edge by ID
curl -X DELETE http://localhost:8080/v1/collections/kg/graph/edges/1
```

More patterns: [GRAPH_PATTERNS.md](GRAPH_PATTERNS.md).

---

## 6. Property indexes

A property index belongs to a vector collection and is keyed by a node label
and one of its properties. The calls below declare one on `name` for the label
`Person` in `demo`, list the indexes of the collection, and drop the index.

```bash
# Create an index
curl -X POST http://localhost:8080/v1/collections/demo/indexes \
  -H "Content-Type: application/json" \
  -d '{"label": "Person", "property": "name"}'

# List indexes on a collection: the one above is listed
curl http://localhost:8080/v1/collections/demo/indexes

# Delete an index
curl -X DELETE http://localhost:8080/v1/collections/demo/indexes/Person/name
```

---

## 7. Health, metrics and OpenAPI

```bash
# Liveness
curl http://localhost:8080/v1/health

# Readiness (503 while collections are still loading)
curl http://localhost:8080/v1/ready

# Prometheus metrics (feature `prometheus`, enabled by default)
curl http://localhost:8080/v1/metrics
```

The OpenAPI document and Swagger UI are served only by a server built with
`--features swagger-ui`, which is not a default feature: a default build, the
release binaries included, answers `404` on both routes. The same document is
in the repository as [`docs/openapi.json`](../openapi.json).

```bash
# OpenAPI document: 200 from a build with --features swagger-ui, which also
# serves http://localhost:8080/swagger-ui in a browser
# expects HTTP 404
curl http://localhost:8080/api-docs/openapi.json
```

Both probes are also served unprefixed (`/health`, `/ready`), and both stay
public when API keys are configured.

`/v1/health` always answers `200` while the process is up:

```json
{"status": "ok", "version": "8.2.0"}
```

`/v1/ready` answers `200` once every collection is loaded from disk:

```json
{"status": "ready", "version": "8.2.0"}
```

…and `503` until then, which is what makes it usable as a Kubernetes
readiness probe:

```json
{"status": "not_ready", "version": "8.2.0"}
```

---

## 8. Errors

Every error response carries an `error` field with a human-readable message.
When the failure maps to a structured VelesDB error, the body also carries the
`code` field:

```bash
# A collection that does not exist
# expects HTTP 404
curl http://localhost:8080/v1/collections/nope
```

```json
{"error":"[VELES-002] Collection 'nope' not found","code":"VELES-002"}
```

```bash
# A vector of the wrong dimension
# expects HTTP 400
curl -X POST http://localhost:8080/v1/collections/demo/search \
  -H "Content-Type: application/json" \
  -d '{"vector": [1.0, 0.0], "top_k": 5}'
```

```json
{"error":"Vector dimension mismatch for collection 'demo': expected 4, got 2. Hint: use embeddings with the same dimension as the collection or create a new collection with the target dimension.","code":"VELES-004"}
```

Use `code` for programmatic handling (retry, user hint); the full list lives in
[ERROR_CODES.md](../reference/ERROR_CODES.md).

---

## 9. Performance reference

Numbers match the canonical contract in
[`docs/reference/promise-contract.json`](../reference/promise-contract.json),
each on the machine named with it:

- **Cosine similarity**: ~33 ns per operation (768D; i9-14900KF, AVX2, in a run of 2026-03-24)
- **Dot product**: ~21.7 ns per operation (768D; same machine, in a run of 2026-03-27)
- **HNSW search (index only)**: ~55 µs (10K vectors, 768D, Balanced mode, k=10), measured 2026-03-27 on the i9-14900KF; a quiet re-run on an Apple M5 Pro measured 53.2 µs (2026-07-20)
- **End-to-end search p50**: ~450 µs (10K/384D, WAL on, recall ≥ 96%), measured 2026-03-27 on 1.7.2 (i9-14900KF, Balanced then at ef 128) by [`velesdb_benchmark.py`](../../benchmarks/velesdb_benchmark.py) — [report](../../benchmarks/report_1.7.2_2026-03-27.json)

---

## See also

- [velesdb-server README](../../crates/velesdb-server/README.md) — install and 60-second start
- [Server deployment](SERVER_DEPLOYMENT.md) — Docker, Kubernetes probes, rate limiting, CORS
- [Server security](SERVER_SECURITY.md) — API keys, TLS, graceful shutdown
- [Configuration](CONFIGURATION.md) — every option, env var, and TOML key
- [API reference](../reference/api-reference.md) — exhaustive endpoint specification

---

Last updated: 2026-09-10 · Applies to: velesdb-core 8.2.0
