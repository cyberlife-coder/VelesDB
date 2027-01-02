# VelesDB API Reference

Complete REST API documentation for VelesDB.

> **Last updated**: 2026-10-31 (VelesDB v8.2.0). The machine-readable source of
> truth is [`docs/openapi.yaml`](../openapi.yaml), regenerated from the server's
> annotated handlers and drift-checked in CI; this page is the human-readable
> companion.

## Base URL

```
http://localhost:8080
```

### API Versioning

All routes are available under two prefixes:

| Prefix | Status | Example |
|--------|--------|---------|
| `/v1/` | **Canonical** (recommended) | `POST /v1/collections` |
| `/` (no prefix) | **Legacy** (deprecated) | `POST /collections` |

Legacy (unversioned) routes return deprecation headers in every response:

| Header | Value |
|--------|-------|
| `deprecation` | `true` |
| `x-api-deprecated` | `Use /v1/ prefix` |

New integrations should use the `/v1/` prefix exclusively. Legacy routes will be removed in a future major version.

### Rate Limiting

Per-IP rate limiting is enabled by default (100 requests/second per IP). When a client exceeds the limit, the server responds with `429 Too Many Requests`. Behind a reverse proxy every client has the proxy's address, and shares one limit, until the proxy is listed in `trusted_proxies`.

**Rate-limit response headers** (present on every response when rate limiting is enabled):

| Header | Type | Description |
|--------|------|-------------|
| `x-ratelimit-limit` | integer | Maximum requests allowed per second |
| `x-ratelimit-remaining` | integer | Remaining requests in the current window |
| `x-ratelimit-after` | integer | Seconds until the bucket refills |
| `retry-after` | integer | Seconds to wait before retrying (only on 429 responses) |

**Configuration**: See [CONFIGURATION.md](../guides/CONFIGURATION.md#rate-limiting) for CLI, environment variable, and TOML options.

### Browser origins and hosts (CORS, the origin guard, the Host check)

Every request whose `Host` is not `localhost`, a `127.0.0.0/8` address,
`[::1]`, the bind host (unless `0.0.0.0`/`::`) or an entry of
`[server] allowed_hosts` is refused with `421 Misdirected Request`, whatever
its method; `/health` and `/ready` are exempt, and `X-Forwarded-Host` is never
read. The `421` carries no CORS header.

On every route, a request whose method is not `GET`, `HEAD` or `OPTIONS` and
that carries an `Origin` header is refused with `403` unless that origin is
the server's own (its host and port equal the request's `Host`, the scheme's
default port — 80 for `http`, 443 for `https` — filled in where either side
leaves it out) or allowed by
`[server] cors_origins` (`["*"]`: any). Requests without `Origin` — curl, the
SDKs, other servers — are not affected. No CORS header is sent unless
`cors_origins` is configured. This `403` is not repeated in each operation of
`openapi.yaml`, nor is the `421`. See [SERVER_SECURITY.md](../guides/SERVER_SECURITY.md#6-cors-origins-and-hosts).

---

## Health Check

### GET /health

Check server health status.

**Response:**
```json
{
  "status": "ok",
  "version": "8.2.0"
}
```

### GET /ready

Readiness probe. Returns `200` once the database is fully loaded, `503` before
that. Use `/health` for liveness and `/ready` for load-balancer readiness gates.

---

## Collections

### GET /collections

List all collections: in `collections`, those the server has open, and in
`not_open`, the others of its data directory. A request for one of these opens it,
or answers `503` (`VELES-041`) while another process has it open, and `404` when
its files cannot be opened, which the log explains. To bring a
collection into the data directory of a running server, copy it next to that
directory and move it in whole: a request that names it opens the files it finds.

**Response:**
```json
{
  "collections": ["documents", "products", "images"],
  "not_open": []
}
```

### POST /collections

Create a new collection, with all its settings in one step. A name already
taken is refused with `409` and `VELES-001` (`CollectionExists`), one whose
directory cannot be opened as a collection with `409` and `VELES-039`
([ERROR_CODES.md](ERROR_CODES.md#veles-039-collectionunopenable)); nothing is
replaced.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| name | string | Yes | Unique collection name |
| dimension | integer | Yes (vector) | Vector dimension (e.g., 768). For `graph`, optional: gives the nodes embeddings of this dimension (searchable through `POST /collections/{name}/graph/search` and VelesQL `NEAR`); omit it for a graph without embeddings. Omit for `metadata_only` |
| metric | string | No | Distance metric (see table below) — of the vectors, or of a graph's node embeddings when `dimension` is set |
| storage_mode | string | No | `full` (default), `sq8`, or `binary` quantization |
| collection_type | string | No | `vector` (default), `metadata_only`, or `graph` (see [CollectionType](#collectiontype-descriptor)) |
| hnsw_m | integer | No | Tuned HNSW: bi-directional links per node |
| hnsw_ef_construction | integer | No | Tuned HNSW: candidate list size during build |
| hnsw_alpha | float | No | Factor that widens the choice of a node's links: 1.0 (the default), or more to keep more links |
| hnsw_max_elements | integer | No | Initial HNSW capacity (pre-size for bulk import) |
| pq_rescore_oversampling | integer | No | Rescore oversampling factor of a quantized storage mode |
| deferred_indexing | object | No | `enabled` (boolean), `merge_threshold` and `max_buffer_age_ms` (integers), each optional |
| async_index_builder | object | No | `merge_threshold` and `segment_count` (integers), each optional |
| graph_schema | object | No | The node and edge types of a `graph` collection (see the [REST tour](../guides/SERVER_REST_TOUR.md)); schemaless when left out |

A field of the wrong type, those inside the three objects included, answers
`422` with a plain-text body that names it, whatever the `collection_type`, and
nothing is created.

`storage_mode`, the `hnsw_*` fields and the advanced overrides apply to
`vector` collections. A `graph` collection with `dimension` takes its node
index parameters from the `[hnsw]` config section and the dimension-based
defaults; besides `name`, `collection_type` and `graph_schema`, `metric` is
the only field it reads.

**Distance Metrics:**

| Metric | Aliases | Description | Best For |
|--------|---------|-------------|----------|
| `cosine` | | Cosine similarity (default) | Text embeddings, semantic search |
| `euclidean` | | L2 distance | Spatial data, image features |
| `dotproduct` | `dot`, `inner`, `ip` | Inner product (MIPS) | Recommendations, ranking |
| `hamming` | | Bit difference count | Binary embeddings, fingerprints |
| `jaccard` | | Set intersection/union | Tags, preferences, document similarity |

**Example (standard embeddings):**
```json
{
  "name": "documents",
  "dimension": 768,
  "metric": "cosine"
}
```

**Example (binary vectors with Hamming):**
```json
{
  "name": "image_hashes",
  "dimension": 64,
  "metric": "hamming"
}
```

**Example (set similarity with Jaccard):**
```json
{
  "name": "user_preferences",
  "dimension": 100,
  "metric": "jaccard"
}
```

**Example (tuned HNSW for higher recall):**

Any of `hnsw_m`, `hnsw_ef_construction`, `hnsw_alpha`, or `hnsw_max_elements`
present switches collection creation onto the tuned-parameters path; omitted
fields keep the engine defaults (auto-derived from `dimension`). Larger `hnsw_m`
and `hnsw_ef_construction` raise recall and index size at a build-time cost;
`hnsw_max_elements` only pre-sizes capacity for bulk imports (the index still
grows automatically if exceeded). Out-of-range tunables (e.g. `hnsw_alpha < 1.0`
or non-finite) are rejected with `400`.

```json
{
  "name": "documents",
  "dimension": 768,
  "metric": "cosine",
  "hnsw_m": 48,
  "hnsw_ef_construction": 600,
  "hnsw_alpha": 1.2
}
```

**Example (metadata-only collection):**

A `metadata_only` collection stores payload rows with no vectors and no HNSW
index. Its rows are written and read through VelesQL (`POST /query`: `INSERT`,
`UPDATE`, `DELETE`, `SELECT`); the `/points` routes serve vector collections
and answer `404` on it, and it has no vector search. `dimension` is ignored
and may be omitted.

```json
{
  "name": "catalog",
  "collection_type": "metadata_only"
}
```

#### CollectionType descriptor

The `collection_type` field selects the runtime descriptor for the collection:

| `collection_type` | Vectors / HNSW | Use case |
|-------------------|----------------|----------|
| `vector` (default) | Yes — HNSW index over `dimension`-d vectors | Semantic search, RAG, recommendations |
| `metadata_only` | No | Reference tables, catalogs, payload-only stores; rows written and read through VelesQL, no vector search |
| `graph` | Optional node embeddings (`dimension` may be null) + typed edges | Knowledge graphs, agentic memory, entity-relationship storage. Supply `graph_schema` for a strict schema; absent means schemaless |

**Response (201 Created):**
```json
{
  "message": "Collection created",
  "name": "documents"
}
```

### GET /collections/:name

Get collection details.

**Response:**
```json
{
  "name": "documents",
  "dimension": 768,
  "metric": "cosine",
  "point_count": 1000
}
```

**Field notes:**

| Field | Description |
|-------|-------------|
| `point_count` | Number of points in storage. During batch upsert or deferred indexing, this may temporarily exceed the HNSW-indexed count. All stored points are searchable once indexing completes. |

### DELETE /collections/:name

Delete a collection and all its data, whether the server has it open or only
finds it in its data directory. One whose files cannot be opened is moved aside
whole, and one another process has open is refused with `503` (`VELES-041`).

**Response:**
```json
{
  "message": "Collection deleted",
  "name": "documents"
}
```

### GET /collections/:name/config

Get detailed collection configuration: HNSW parameters, storage mode, schema,
deferred-indexing and async-index-builder settings. Returns a
`CollectionConfigResponse` (`name`, `dimension`, `metric`, `storage_mode`,
`point_count`, `metadata_only`, optional `embedding_dimension`,
`deferred_indexing`, `async_index_builder`).

### Collection health diagnostics

Four read-only endpoints surface collection health for onboarding and
troubleshooting, ordered cheapest to richest: `GET …/empty` (single boolean),
`GET …/sanity` (live readiness + hints, no `ANALYZE` required),
`GET …/diagnostics` (index-health verdict), and `GET …/stats` (cached
statistics from the last `ANALYZE`).

### GET /collections/:name/empty

Check whether a collection contains no points. Returns `200` with an empty/has-points
status object, `404` when the collection does not exist.

### GET /collections/:name/sanity

Quick onboarding/troubleshooting check, computed live (no `ANALYZE` needed):
reports point count, whether the index is search-ready, and actionable hints.
Returns a status object (`200`) or `404`.

**Response (200):**
```json
{
  "collection": "documents",
  "dimension": 768,
  "metric": "cosine",
  "point_count": 1000,
  "is_empty": false,
  "checks": {
    "has_vectors": true,
    "search_ready": true,
    "dimension_configured": true
  },
  "diagnostics": {
    "search_requests_total": 42,
    "dimension_mismatch_total": 0,
    "empty_search_results_total": 1,
    "filter_parse_errors_total": 0
  },
  "hints": [
    "Run a search without strict filters first, then tighten filters progressively."
  ]
}
```

### GET /collections/:name/stats

Get **cached** collection statistics computed by the last `ANALYZE`. Returns `404`
if the collection does not exist (`VELES-002`), or was never analyzed: run
`POST /collections/:name/analyze` first.

**Response** (`CollectionStatsResponse`):
```json
{
  "total_points": 50000,
  "total_size_bytes": 104857600,
  "row_count": 49500,
  "deleted_count": 500,
  "avg_row_size_bytes": 2048,
  "payload_size_bytes": 5120000,
  "column_stats": {},
  "index_stats": {},
  "last_analyzed_epoch_ms": 1765500000000
}
```

### GET /collections/:name/diagnostics

Health diagnostics for a collection — index readiness and point count —
returned as a `CollectionDiagnosticsResponse`. Returns `404` when the
collection does not exist.

**Response (200):**
```json
{
  "has_vectors": true,
  "search_ready": true,
  "dimension_configured": true,
  "point_count": 50000,
  "index_health": "healthy"
}
```

`index_health` is `healthy`, `empty`, or `needs_rebuild`; when it is
`needs_rebuild` an `index_health_detail` message is also returned.

### POST /collections/:name/analyze

Analyze a collection: computes, persists, and returns the statistics served by
`GET /collections/:name/stats` (same `CollectionStatsResponse` shape).

### POST /collections/:name/flush

Flush pending changes (WAL, payload log, index) to disk. Returns `200` on
success, `404`/`500` on error.

---

## Points

### POST /collections/:name/points

Insert or update points (upsert).

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| points | array | Yes | Array of points to upsert |
| points[].id | integer | Yes | Unique point ID |
| points[].vector | array[float] | Yes | Vector embedding |
| points[].payload | object | No | JSON metadata |

**Example:**
```json
{
  "points": [
    {
      "id": 1,
      "vector": [0.1, 0.2, 0.3, ...],
      "payload": {"title": "Hello World", "category": "greeting"}
    }
  ]
}
```

**Response:**
```json
{
  "message": "Points upserted",
  "count": 1
}
```

**Metadata-only collections:**

This route serves vector collections. On a `metadata_only` collection it
answers `404` (`VELES-002`, "Collection not found") to a point sent with an
empty `vector`, and a point with no `vector` field is refused before that
(`422`). A row of such a collection is written with VelesQL:

```bash
curl -X POST http://localhost:8080/v1/query \
  -H "Content-Type: application/json" \
  -d @- <<'EOF'
{"query": "INSERT INTO catalog (id, sku, category, in_stock) VALUES (1, 'A-100', 'books', true)"}
EOF
```

`UPDATE catalog SET ... WHERE id = 1` and `DELETE FROM catalog WHERE id = 1`
go through the same route.

### POST /collections/:name/points/raw

Bulk-upsert points via a compact binary wire format (`application/octet-stream`;
any other `Content-Type` is refused with `415`) for zero-copy, high-throughput ingestion. This avoids the per-point JSON
overhead of `POST /collections/:name/points`. **Payloads are not carried on this
path** — use the JSON endpoint when you need them.

**Wire format (`VRB1`, little-endian).** All multi-byte integers and `f32`s are
little-endian:

| Offset | Size | Field |
|--------|------|-------|
| 0 | 4 | magic `b"VRB1"` (Veles Raw Bulk v1) |
| 4 | 4 | `count` : u32 (number of points) |
| 8 | 4 | `dim` : u32 (vector dimension) |
| 12 | 1 | `id_width` : u8 (must be `8` → u64) |
| 13 | 3 | reserved (must be `0`) |
| 16 | `count * 8` | `ids` : packed `[u64; count]` |
| 16 + `count*8` | `count * dim * 4` | `vectors` : packed `[f32; count*dim]` (row-major) |

The body length must be **exactly** `16 + count*8 + count*dim*4` bytes; any
mismatch, a bad magic, an unsupported `id_width`, or a `dim` that differs from
the collection returns `400 Bad Request`. The encoding is deterministic: a
given batch always serialises to the same bytes.

**Response:**
```json
{
  "message": "Points upserted",
  "count": 1000
}
```

The TypeScript SDK encodes this format for you via
`client.upsertBatchRaw(collection, docs)`.

### GET /collections/:name/points/:id

Get a single point by ID.

**Response:**
```json
{
  "id": "1",
  "vector": [0.1, 0.2, 0.3, ...],
  "payload": {"title": "Hello World"}
}
```

A point that stores sparse vectors has them in `sparse_vectors`, by index name
(`""` for the default index), each as `{"indices": [...], "values": [...]}`.

### DELETE /collections/:name/points/:id

Delete a point by ID.

**Response:**
```json
{
  "message": "Point deleted",
  "id": "1"
}
```

When no point is stored under the id, the answer is the same `404` as
`GET`'s, with code `VELES-003`; a missing collection is `404` `VELES-002`. A
point outside the rows the access policy shows the caller is answered as one
that is not stored, and stays.

### POST /collections/:name/points/delete

Bulk-delete points by ID in a single call (idempotent: missing IDs are skipped,
`{"ids": []}` is a successful no-op). Batches above 10 000 IDs return `400`.

**Request Body:**
```json
{
  "ids": [1, 2, 3]
}
```

**Response:** `200` with `deleted_count`, the number of points the delete
removed — a missing ID is not counted, a repeated one counts once. A point
outside the rows the access policy shows the caller is a missing one, and stays.

### POST /collections/:name/points/scroll

Cursor-based pagination over all points of a collection (ascending ID order).

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| batch_size | integer | No | Points per batch: at least 1, at most the database's `search.max_results` (a larger page is refused with `VELES-027`, naming the ceiling); omitted: 100, or `search.max_results` when that is lower |
| cursor | string \| integer \| null | No | Resume **after** this point ID (exclusive); echo back the `next_cursor` string. Omit or send `null` to start from the beginning. The integer form is also accepted |
| filter | object | No | Optional canonical filter expression |

**Response:**
```json
{
  "points": [
    {"id": "1", "vector": [0.1, 0.2, ...], "payload": {"title": "Doc 1"}}
  ],
  "next_cursor": "1"
}
```

A point that stores sparse vectors has them in `sparse_vectors`, by index name
(`""` for the default index), each as `{"indices": [...], "values": [...]}`: the
form an upsert takes. `next_cursor` is `null` once iteration is complete. Point IDs (including the
cursor) are serialized as strings (see the Point ID encoding note in
[Search](#search)).

### POST /collections/:name/points/stream

Stream-upsert points as NDJSON (`application/x-ndjson`, one JSON point per line).
Any other `Content-Type` is refused with `415`.
Points are accumulated into micro-batches and flushed via bulk upsert. The
response includes a `network_errors` count: a non-zero value means the HTTP body
stream was truncated and fewer points than sent may have been received.

### POST /collections/:name/stream/enable

Enable the bounded streaming-ingestion channel on a collection. Call this once
before `POST /collections/:name/stream/insert`. Every field is optional; omitted
fields fall back to the server defaults.

**Request Body:**

| Field | Type | Required | Default | Description |
|-------|------|----------|---------|-------------|
| buffer_size | integer | No | 10000 | Bounded ingestion channel capacity, at least 1 |
| batch_size | integer | No | 128 | Points flushed to the index per batch |
| flush_interval_ms | integer | No | 50 | Max milliseconds before a partial batch is flushed, at least 1 |

```json
{ "buffer_size": 4096, "batch_size": 64, "flush_interval_ms": 25 }
```

**Status codes:** `200` enabled (response `{ "message", "collection" }`); `400`
(`VELES-009`) a `buffer_size` of 0 or past the channel's limit, or a
`flush_interval_ms` of 0, with the current ingester left running; `404`
collection not found.

TypeScript SDK: `await db.enableStreaming('docs', { bufferSize: 4096 })` (REST
backend; the WASM backend throws `NOT_SUPPORTED`).

### POST /collections/:name/stream/insert

Insert a **single** point through the bounded streaming-ingestion channel.

**Request Body:**
```json
{
  "id": 1,
  "vector": [0.1, 0.2, 0.3],
  "payload": {"title": "Doc 1"}
}
```

`sparse_vector` and `sparse_vectors` are read as an upsert reads them, and
stored with the point.

**Status codes:** `202` accepted into the buffer; `400` the point is refused, as
an upsert refuses it; `404` collection not found;
`409` streaming not configured for the collection; `429` buffer full (with
`Retry-After: 1`); `503` drain task has exited.

### PATCH /collections/:name/points/:id/ttl

Set (or refresh) the **durable TTL** of a point. The expiry is persisted as the
reserved `_veles_expires_at` payload field (epoch seconds), so it survives a
restart.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| ttl_seconds | integer | Yes | Seconds from now until expiry; `0` expires the point immediately |

**Response:** `204 No Content` on success; `400` (`VELES-017`) when the point's
payload is not a JSON object; `403` (`VELES-037`) when the access policy refuses
writes to the collection, whether or not it exists; `404` when the collection or
point does not exist, or when the point is outside the rows the policy shows the
caller.

Nothing else of the point changes: a field that another request writes at the
same time is kept, and the vector is not written again.

**TTL semantics:** expired points are excluded from **all** read surfaces
(search, get, scroll, VelesQL query, and `MATCH`); refreshing an already-expired
point returns `404`; storage is reclaimed lazily (expired entries are swept
later, e.g. by the agent-memory `auto_expire` sweep), not at expiry time.

---

## Search

> **Point ID encoding.** Search, `search/ids`, `scroll` and `GET .../points/:id`
> responses serialize
> point IDs as JSON **strings** (`"id": "1"`). A `u64` ID above
> `Number.MAX_SAFE_INTEGER` (2^53 − 1) would silently lose precision when parsed
> as a JavaScript number, so these payload-bearing result sets quote the ID.
> The projected rows of VelesQL `POST /query` return the ID in its native
> **integer** form. Both string and number are accepted on input.

### POST /collections/:name/search

Search for similar vectors.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| vector | array[float] | Yes, for a dense or hybrid search | Query vector |
| top_k | integer | No | Number of results (default: 10) |
| filter | object | No | Optional metadata filter (see shape below) |
| mode | string | No | Search quality, in any letter case: `fast`, `balanced`, `accurate`, `perfect`, `autotune` (aliases `auto_tune`, `auto`), `custom:<ef>` or `adaptive:<min_ef>:<max_ef>` (`min_ef` ≤ `max_ef`, each ef in `[16, 4096]`). Any other value gets a `400` naming the accepted forms (#2267, #2275). Applied only to a dense search with neither `filter` nor `ef_search` |
| ef_search | integer | No | HNSW `ef_search`, in `[16, 4096]`; outside it, a `400` naming the value (#2274). Wins over `mode` for an unfiltered dense search; a filtered search applies neither |
| timeout_ms | integer | No | Time budget in milliseconds for the access gate's answer and the search together. It can only shorten the server's limit (`timeout_ms` of `/guardrails`, 30,000 by default); left out or `0`, the search has that limit |
| sparse_vector | object | No | Sparse query vector, `{"indices": [...], "values": [...]}` or `{"<term id>": weight}`. Alone: a sparse search; with `vector`: a hybrid search |
| sparse_vectors | object | No | Named sparse query vectors, `{"<index name>": <sparse vector>}`. One is searched with: the one `sparse_index` names, or the only one, in the index of its name. Not together with `sparse_vector` (`400`) |
| sparse_index | string | No | The sparse index to search, for `sparse_vector` or one of `sparse_vectors` (default: the unnamed index). Refused with a `400` when the request holds no sparse vector for it |
| fusion | object | No | Hybrid fusion: `{"strategy": "rrf" \| "rsf" \| ..., ...}`; schema in [`openapi.yaml`](../openapi.yaml) (`FusionRequest`) |

**Example:**
```json
{
  "vector": [0.15, 0.25, 0.35, ...],
  "top_k": 5
}
```

**Example at an explicit quality:**
```json
{
  "vector": [0.15, 0.25, 0.35, ...],
  "top_k": 5,
  "mode": "accurate"
}
```

`{"mode": "custom:256"}` and `{"ef_search": 256}` request the same traversal;
if both are given, `ef_search` wins. The same grammar is accepted by VelesQL's
`WITH (mode = ...)` and by the embedded SDKs, all parsed by
`velesdb_core::api_types::parse_search_mode` — see
[Search modes](../guides/SEARCH_MODES.md#when-the-two-phases-run).

**Example with a metadata filter:**

The `filter` uses the canonical VelesDB filter shape:
`{"condition": {"type": <op>, "field": ..., "value"/"values"/"pattern"/"conditions": ...}}`.
Operators: `eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `in`, `contains`, `like`, `ilike`,
`is_null`, `is_not_null`, `array_contains`, `array_contains_any`, `array_contains_all`,
`geo_distance`, `geo_bbox`, and `and`/`or`/`not` for composition. A malformed filter
returns `400`. Numbers compare by exact value, an integer and a float
included (`3` equals `3.0`, `-0.0` equals `0`), with no tolerance: to match a
computed float, combine `gte` and `lte` under `and`.

A `field` is a payload path: `"field": "id"` reads a payload field named `id`,
never the point id (VelesQL's `id` is the point id; filter on it with a VelesQL
`WHERE id = ...` through `/query`). The name `@velesql.point_id` is reserved
for VelesQL and refused with `400`.

```json
{
  "vector": [0.1, 0.2, 0.3],
  "top_k": 5,
  "filter": {"condition": {"type": "eq", "field": "category", "value": "tech"}}
}
```

**Response:**
```json
{
  "results": [
    {
      "id": "1",
      "score": 0.98,
      "payload": {"title": "Hello World"}
    }
  ]
}
```

### POST /collections/:name/search/text

BM25 full-text search across document payloads.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| query | string | Yes | Text search query |
| top_k | integer | No | Number of results (default: 10) |
| filter | object | No | Metadata filter, as for `/search` |
| timeout_ms | integer | No | Time budget, as for `/search` |

**Example:**
```json
{
  "query": "rust programming language",
  "top_k": 10
}
```

**Response:**
```json
{
  "results": [
    {
      "id": "1",
      "score": 2.45,
      "payload": {"content": "Learn Rust programming"}
    }
  ]
}
```

### POST /collections/:name/search/hybrid

Hybrid search combining vector similarity and BM25 text relevance using Reciprocal Rank Fusion (RRF).

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| vector | array[float] | Yes | Query vector |
| query | string | Yes | Text search query |
| top_k | integer | No | Number of results (default: 10) |
| vector_weight | float | No | Weight for vector results (0.0-1.0, default: 0.5) |
| rrf_k | integer | No | Constant of the rank fusion (default: 60) |
| filter | object | No | Metadata filter, as for `/search` |
| timeout_ms | integer | No | Time budget, as for `/search` |

**Example:**
```json
{
  "vector": [0.1, 0.2, 0.3, ...],
  "query": "rust programming",
  "top_k": 10,
  "vector_weight": 0.7
}
```

**Response:**
```json
{
  "results": [
    {
      "id": "1",
      "score": 0.0312,
      "payload": {"content": "Rust programming guide"}
    }
  ]
}
```

### POST /collections/:name/search/ids

Lightweight search returning only IDs and scores — no payload hydration.
Accepts the same request body as `POST /collections/:name/search`, for a
dense, sparse or hybrid search. `mode` is checked on every shape but applied
only to a dense search with neither a `filter` nor `ef_search`: `ef_search`
wins over it, and a filtered search applies neither (#457).

**Response:**
```json
{
  "results": [
    {"id": "1", "score": 0.98}
  ]
}
```

---

## Error Responses

All errors return a JSON object with an `error` field and an optional `code` field
containing the structured VELES-XXX error code (when applicable):

```json
{
  "error": "Vector dimension mismatch: expected 768, got 384",
  "code": "VELES-004"
}
```

The `code` field is omitted when no structured error code applies (e.g., generic
validation errors). See [ERROR_CODES.md](ERROR_CODES.md) for the full list of codes.

For VelesQL semantic/runtime errors (`/query`, `/aggregate`, `/query/explain`), payload is standardized. A statement that fails during execution answers `422` when the failure is the client's, and the engine's own status otherwise (`500` for a storage, I/O or internal fault, `503` for a timeout under the server's limit, an open circuit breaker or a locked database or collection). A `WITH (timeout_ms = N)` tighter than the server's limit that runs out is the client's own budget: `422` with `VELESQL_EXECUTION_ERROR` (`VELES-027` in `details.engine_code`), not `408`.

The search endpoints (`/search`, `/search/ids`, `/search/text`, `/search/hybrid`, `/search/batch`, `/search/multi`, `/search/multi/ids`) answer a failed search, and a read the access gate denied, with the error's canonical status: `4xx` for the client's errors, `5xx` for the engine's. A search's `timeout_ms` can shorten the server's `timeout_ms`, never lengthen it, and `0` keeps the server's limit (the same resolution as VelesQL `WITH (timeout_ms = N)`); a search sent without one has the server's limit. A batch has one budget and one limit for all its entries: split one that runs past it. The server's limit is the search's alone; the request's budget also pays for the access gate's answer. A search that ran as long as the server's limit answers `503`. One stopped sooner answers `408`, as does a gate that did not answer within the budget. The time a search waits for a free thread of the server counts in its limit, and a search that waited all of it answers the same way, without opening the circuit breaker.

The graph endpoints answer a core error, and a read the access gate denied, the same way: the error's canonical status and its `VELES-NNN` code. A scope narrowing that batch search, multi-query search or a graph read cannot apply answers `400` `VELES-009`.

Every read endpoint asks the access gate before it looks the collection up. A caller the gate refuses gets the same answer for a collection that exists, one that does not, and a query of the wrong dimension. `GET /collections` and `SHOW COLLECTIONS` answer the same to everyone: the gate decides on one collection at a time and is not asked about the list.

#### What a write asks

Every write endpoint asks the access policy for the operation its VelesQL statement asks for, once per request. A refused caller gets `403` `VELES-037`, the same whether the collection exists or not, and nothing is written. The order is: a request that does not read, the policy, the collection (`404`, `409`), then what the body asks for (`400`). A request does not read when its body is no JSON (`400`), is not of the shape the endpoint takes (`422`), is of the wrong `Content-Type` (`415`) or is too large (`413`), or when an ID of its path is no number (`400`).

| Endpoint | Operation |
|----------|-----------|
| `POST /collections` | `CREATE` |
| `DELETE /collections/:name` | `DROP` |
| `POST .../points`, `.../points/raw`, `.../points/stream`, `.../stream/insert` | `UPSERT` |
| `DELETE .../points/:id`, `POST .../points/delete` | `DELETE`, then which rows the caller may choose |
| `PATCH .../points/:id/ttl` | `UPDATE`, then which rows the caller may choose |
| `POST .../relations`, `.../graph/edges`, `.../graph/edges/batch` | `INSERT_EDGE` |
| `DELETE .../relations/:edge_id`, `.../graph/edges/:edge_id` | `DELETE_EDGE`, then a read of the graph |
| `PUT .../graph/nodes/:id/payload` | `INSERT_NODE` |
| `POST .../indexes` | `CREATE_INDEX` |
| `DELETE .../indexes/:label/:property` | `DROP_INDEX` |
| `POST .../analyze` | `ANALYZE`, then a read of the rows |
| `POST .../index/rebuild`, `.../vacuum` | `ALTER`, then whether the caller may read every row |
| `POST .../compact`, `.../locality/reorder`, `.../stream/enable` | `ALTER` |

`POST .../points/stream` asks before it reads its body. Where the policy shows a caller only some rows, a delete or a TTL treats the others as absent: they stay, and are not counted. They answer `400` `VELES-009` to a scope that a filter of rows cannot express, such as a text `MATCH`. The removal of an edge, and an analysis, cannot apply such a scope and answer `400` `VELES-009`. A write that states its rows (`UPSERT`) is not bounded by it, as in VelesQL.

`POST .../flush` and `PUT /guardrails` ask nothing: a flush changes no stored row, like `FLUSH`, and the guard-rails belong to no collection.

```json
{
  "error": {
    "code": "VELESQL_COLLECTION_NOT_FOUND",
    "message": "Collection 'documents' not found",
    "hint": "Create the collection first or correct the collection name",
    "details": {"collection": "documents", "engine_code": "VELES-002"}
  }
}
```

### HTTP Status Codes

| Code | Description |
|------|-------------|
| 200 | Success |
| 201 | Created |
| 400 | Bad Request (invalid input) |
| 403 | Forbidden (the access policy or the origin guard refuses the request) |
| 404 | Not Found |
| 408 | Request Timeout (the request's own `timeout_ms` ran out) |
| 409 | Conflict (what is created exists: a collection, `VELES-001` or `VELES-039`, or an edge, `VELES-019`; the collection of a write was deleted meanwhile, `VELES-040`; a stream insert into a collection where streaming is not enabled; or a graph request on a collection that is not a graph) |
| 422 | Unprocessable Entity (a VelesQL statement the client got wrong, or a JSON body with a missing field or one of the wrong type; the latter answers in plain text) |
| 429 | Too Many Requests (rate limit exceeded or streaming backpressure) |
| 500 | Internal Server Error |
| 503 | Service Unavailable (circuit breaker open, a timeout under the server's limit, a database or a collection another process holds) |

---

## Batch Search

### POST /collections/:name/search/batch

Execute multiple searches in a single request.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| searches | array | Yes | Array of search requests, each shaped like a `POST /collections/:name/search` body |
| searches[].vector | array[float] | Yes | Query vector |
| searches[].top_k | integer | No | Results per query (default: 10) |
| searches[].filter | object | No | Per-entry metadata filter (same shape as `/search`) |
| timeout_ms | integer | No | Time budget of the whole batch, as for `/search` |

An entry with another field of `/search` (`mode`, `ef_search`, `timeout_ms`,
`fusion`, `sparse_vector`, `sparse_vectors`, `sparse_index`) refuses the batch
with a `400` naming it: a batch runs every entry at the collection's default
quality.

**Example:**
```json
{
  "searches": [
    {"vector": [0.1, 0.2, 0.3, ...], "top_k": 5},
    {"vector": [0.4, 0.5, 0.6, ...], "top_k": 5}
  ]
}
```

**Response:**
```json
{
  "results": [
    {"results": [{"id": "1", "score": 0.98, "payload": {...}}]},
    {"results": [{"id": "2", "score": 0.95, "payload": {...}}]}
  ],
  "timing_ms": 2.34
}
```

### POST /collections/:name/search/multi

Execute 1 to 10 vector queries and fuse their results.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| vectors | array | Yes | Query vectors |
| top_k | integer | No | Number of results (default: 10) |
| strategy | string | No | `rrf` (default), `weighted_rrf`, `average`, `maximum`, `weighted` or `relative_score`, in any letter case |
| rrf_k | integer | No | Constant of `rrf` and `weighted_rrf` (default: 60) |
| branch_weights | array[float] | For `weighted_rrf` | One weight per query vector; `relative_score` takes them too |
| avg_weight, max_weight, hit_weight | float | No | Weights of `weighted` (defaults: 0.6, 0.3, 0.1) |
| dense_weight, sparse_weight | float | No | Weights of `relative_score` over two vectors (defaults: 0.5, 0.5) |
| filter | object | No | Metadata filter, as for `/search` |
| timeout_ms | integer | No | Time budget, as for `/search` |

**Example:**
```json
{
  "vectors": [
    [0.1, 0.2, 0.3, ...],
    [0.4, 0.5, 0.6, ...]
  ],
  "top_k": 10
}
```

**Response:**
```json
{
  "results": [
    {"id": "1", "score": 0.0312, "payload": {...}},
    {"id": "2", "score": 0.0298, "payload": {...}}
  ]
}
```

**Use Cases:**
- Multi-modal search (text + image embeddings)
- Query expansion with multiple query variants
- Ensemble retrieval with different embedding models

---

### POST /collections/:name/search/multi/ids

Same fusion as `/search/multi`, but returns only ids and scores (no payloads).
Lighter on the server (skips payload hydration). Metadata filters are **not**
supported on this endpoint — use `/search/multi` for filtered fusion.

**Request Body:** identical to `/search/multi` (`vectors`, `top_k`, `strategy`,
and the fusion params), minus `filter`.

**Response:**
```json
{
  "results": [
    {"id": "1", "score": 0.0312},
    {"id": "2", "score": 0.0298}
  ]
}
```

SDK: `client.multiQuerySearchIds(collection, vectors, options)` (TypeScript).

---

## VelesQL Query

### POST /query

Execute a VelesQL query.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| query | string | Yes | VelesQL query string |
| params | object | No | Bound parameters (e.g., vectors) |
| collection | string | Conditional | Collection a statement without `FROM` (a top-level `MATCH ...`) runs on: passed as `params._collection` unless `params` already sets `_collection`, which wins |

**Example:**
```json
{
  "query": "SELECT * FROM documents WHERE vector NEAR $v AND category = 'tech' LIMIT 10",
  "params": {"v": [0.1, 0.2, 0.3, ...]}
}
```

**Response:**
```json
{
  "results": [
    {"id": 1, "score": 0.98, "payload": {"title": "AI Guide", "category": "tech"}}
  ],
  "timing_ms": 1.56,
  "took_ms": 2,
  "rows_returned": 1,
  "meta": {
    "velesql_contract_version": "3.0.0",
    "count": 1
  }
}
```

**Contract note:** a top-level `MATCH` on `/query` names its collection with
`collection` in the request body or `_collection` in `params`; when both are
set, `_collection` wins. With neither, the request is refused with
`VELESQL_MISSING_COLLECTION`. A statement with a `FROM` reads its `FROM`.  
**Default LIMIT:** a SELECT without an explicit `LIMIT` clause returns at most
10 rows (engine default). `MATCH ... RETURN` and compound queries
(UNION/INTERSECT/EXCEPT) have no implicit limit: one that would return more
than `search.max_results` rows (1,000 by default) is refused with
`VELES-027`, as is a `LIMIT` above it. Specify `LIMIT` explicitly for
predictable result sizes.  
Canonical reference: [`VELESQL_CONTRACT.md`](./VELESQL_CONTRACT.md)

### POST /aggregate

Execute aggregation-only VelesQL queries.

`/aggregate` accepts GROUP BY/HAVING/aggregate workloads and rejects row/search/graph queries.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| query | string | Yes | Aggregation VelesQL query string |
| params | object | No | Named parameters |
| collection | string | No | Not read: an aggregate runs on its `FROM`, which the grammar requires of every `SELECT` |

**Example:**

```json
{
  "query": "SELECT category, COUNT(*) FROM documents GROUP BY category",
  "params": {}
}
```

### VelesQL Syntax Reference

The query language itself is documented once, not per surface. For the full
syntax — DDL, DML, `vector NEAR`, sparse and hybrid search, `MATCH`
traversals, `WHERE` operators, scalar subqueries, pagination — see the
[VelesQL cheat sheet](./VELESQL_CHEATSHEET.md) (every example there is
parsed and validated in CI) and, normatively, [`VELESQL_SPEC.md`](../VELESQL_SPEC.md).

### VelesQL v2.0 Features

Aggregation (`GROUP BY` / `HAVING`), multi-column `ORDER BY`,
`ORDER BY similarity(...)`, JOINs (including `LEFT`/`RIGHT`/`FULL` and
single-column `USING`), set operations (`UNION` / `INTERSECT` / `EXCEPT`),
`USING FUSION(...)` and `WITH (...)` options are likewise covered by the
[cheat sheet](./VELESQL_CHEATSHEET.md) and specified in
[`VELESQL_SPEC.md`](../VELESQL_SPEC.md).

### POST /collections/:name/match

Execute collection-scoped graph `MATCH` queries.

A metadata-only collection holds no graph node: the answer is an empty `200`, as on `/query`, or `400` `VELES-015` with a `vector`. A text that is not one `MATCH` this route can run is refused with `400` before the collection is looked up. A `$name` left without a value is refused when the statement runs, so `404` comes first.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| query | string | Yes | VelesQL `MATCH ... RETURN ...` query |
| params | object | No | Named query params |
| vector | array[float] | No | Optional vector for similarity scoring |
| threshold | float | No | Score threshold for `vector`, in the collection metric's direction: a row is kept when its score is at least this under `cosine`, `dot` or `jaccard`, at most this under `euclidean` or `hamming`. Any finite number, sent with `vector` (a threshold without one is refused with `VELES-010`, since no row is scored); omitted, every scored row is kept |

**Response:**
```json
{
  "results": [
    {
      "bindings": {"doc": "123", "author": "456"},
      "score": 0.95,
      "depth": 1,
      "projected": {"author.name": "John Doe"}
    }
  ],
  "took_ms": 15,
  "count": 1,
  "meta": {"velesql_contract_version": "3.0.0"}
}
```

---

## EXPLAIN (Query Plan)

### POST /query/explain

Analyze query execution plan without running the query.

**Request Body:**
```json
{
  "query": "SELECT * FROM docs WHERE vector NEAR $v LIMIT 10",
  "params": {"v": [0.1, 0.2, 0.3]}
}
```

**Response:** the plan is a flat, ordered list of steps, single-sourced from
the engine's query plan (the same plan the CLI `.explain` renders):
```json
{
  "query": "SELECT * FROM docs WHERE vector NEAR $v LIMIT 10",
  "query_type": "SELECT",
  "collection": "docs",
  "plan": [
    {
      "step": 1,
      "operation": "VectorSearch",
      "description": "ANN search using HNSW index with NEAR clause",
      "estimated_rows": null
    },
    {
      "step": 2,
      "operation": "Limit",
      "description": "Apply LIMIT 10 OFFSET 0",
      "estimated_rows": 10
    }
  ],
  "estimated_cost": {
    "uses_index": true,
    "index_name": "HNSW",
    "selectivity": 0.01,
    "complexity": "O(log n)"
  },
  "features": { "has_vector_search": true, "has_filter": false }
}
```

A non-vector `WHERE` predicate (e.g. `... vector NEAR $v AND price > 100 ...`)
adds a `Filter` step between `VectorSearch` and `Limit`, carrying
`estimated_rows` and `estimation_method` (`"histogram"`/`"cardinality"`) when
collection statistics are available.

Set `"analyze": true` to execute the query and add `actual_time_ms`,
`actual_stats`, and per-node `node_stats` to the response.

**`operation` values:**
- `FullScan` - full collection scan (no index)
- `VectorSearch` - HNSW approximate nearest neighbor
- `IndexLookup` - property index lookup
- `Filter` - metadata filtering
- `{Type}Join` - cross-store join (`InnerJoin`, `LeftJoin`, `RightJoin`, `FullJoin`)
- `GroupBy` - GROUP BY grouping
- `Aggregate` - aggregate computation (COUNT, SUM, ...)
- `Sort` - ORDER BY sort
- `Limit` - result limiting (folds OFFSET into its description)
- `MatchTraversal` - MATCH graph traversal

---

## Graph API

Every operation below runs on a graph collection (one created with
`collection_type = "graph"`). A missing collection answers `404` with
`VELES-002`; a collection of that name that is not a graph collection answers
`409`. The two operations that add edges answer `409` for an edge id already
stored as well (`VELES-019`, `EdgeExists`). The OpenAPI document declares
both once, as the shared responses `NotAGraphCollection` and
`GraphEdgeConflict`, and its base path is `/v1`.

### GET /collections/:name/graph/nodes

List node IDs present in a graph collection.

**Response:**
```json
{
  "node_ids": [1, 2, 3],
  "count": 3
}
```

### GET /collections/:name/graph/nodes/:id/payload

Get the JSON payload attached to a graph node.

### PUT /collections/:name/graph/nodes/:id/payload

Create or replace the JSON payload attached to a graph node. Returns `204` on success.

**Request Body:**
```json
{
  "payload": {"_labels": ["Document"], "title": "AI Guide"}
}
```

### GET /collections/:name/graph/edges

List edges filtered by label (`?label=KNOWS`). Returns an `EdgesResponse`
(`edges` array of `{id, source, target, label, properties}` plus `count`).

### POST /collections/:name/graph/edges

Add edges between nodes.

**Request Body:**
```json
{
  "id": 100,
  "source": 1,
  "target": 2,
  "label": "AUTHORED_BY",
  "properties": {"year": 2026}
}
```

`id`, `source`, and `target` accept either JSON numbers or strings. Responses serialize graph IDs as strings to preserve full `u64` precision in JavaScript clients.

### POST /collections/:name/graph/edges/batch

Insert a batch of edges in one call. Accepts `{"edges": [...]}` where each
element has the same shape as `POST .../graph/edges` (`id`, `source`,
`target`, `label`, optional `properties`).

**Response (201)** (`AddEdgesBatchResponse`):
```json
{
  "added": 128
}
```

`added` may be less than the number submitted when some edges are skipped.

### DELETE /collections/:name/graph/edges/:edge_id

Remove an edge by ID. Returns `204` on success, `404` when the edge or
collection does not exist, `400` (`VELES-009`) when the access policy shows the
caller only some rows.

### GET /collections/:name/graph/edges/count

Get the total number of edges in the graph.

**Response:**
```json
{
  "count": 42
}
```

### GET /collections/:name/graph/nodes/:id/edges

List the edges of a specific node, with optional `?direction=in|out|both` and
`?label=...` query filters. Returns the same `EdgesResponse` shape as
`GET .../graph/edges`.

### POST /collections/:name/graph/traverse

Traverse the graph using BFS or DFS.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| source | integer/string | Yes | Starting node ID |
| strategy | string | No | `bfs` or `dfs` (default: `bfs`) |
| max_depth | integer | No | Maximum traversal depth (default: 3) |
| limit | integer | No | Maximum number of results (default: 100) |
| rel_types | array[string] | No | Filter by relationship labels |

**Example:**
```json
{
  "source": 1,
  "strategy": "bfs",
  "max_depth": 2,
  "rel_types": ["AUTHORED_BY"]
}
```

**Response:**
```json
{
  "results": [
    {"target_id": "2", "depth": 1, "path": ["100"]}
  ],
  "has_more": false,
  "stats": {"visited": 1, "depth_reached": 1}
}
```

**Limits:** a traversal is bounded by the guard-rails, as `MATCH` is. One that
reaches a node deeper than `max_depth`, or more nodes than `max_cardinality`, is
refused with `400`, and one that runs past `timeout_ms` with `503`, all with the
code `VELES-027`. The two other traversal routes answer alike. `dfs` reaches
every node within `max_depth` before its first result, whatever `limit`.

### GET /collections/:name/graph/nodes/:id/degree

Get node degree (in/out edge counts).

**Response:**
```json
{
  "node_id": "doc1",
  "in_degree": 5,
  "out_degree": 3,
  "total_degree": 8
}
```

### POST /collections/:name/graph/traverse/parallel

BFS traversal from several nodes at once. Same response shape as
`POST .../graph/traverse`; the request takes a `sources` array instead of a
single `source`. The nearest nodes come first, whatever their source, and
`limit` is that of the whole call. A node near two sources is a result for each.

### GET /collections/:name/graph/traverse/stream

Stream traversal results as Server-Sent Events (SSE). Query parameters:
`start_node` (required), `algorithm` (`bfs`/`dfs`), `max_depth`, `limit`,
`relationship_types` (comma-separated). Emits `node`, periodic `stats`, `done`,
and `error` events; `error` is sent alone when the traversal worker fails.
The traversal ends before the stream opens, so a refusal is answered as by
`POST .../graph/traverse`: 404 for a missing collection, 409 for a non-graph
one, 400 for an unknown `algorithm`, and the limits above.

### POST /collections/:name/graph/search

Search graph nodes by embedding similarity.

**Request Body:**
```json
{
  "vector": [0.1, 0.2, 0.3],
  "top_k": 10
}
```

**Response:**
```json
{
  "results": [
    {"id": "1", "score": 0.97, "payload": {"_labels": ["Document"]}}
  ]
}
```

---

## Relations and Durable TTL

Relation endpoints work on **any** collection type (vector, graph, or metadata):
edges live on the collection's embedded edge store, independently of the
payload/vector layer. They back the agent-memory `relate()`/`unrelate()` SDK
surface.

### POST /collections/:name/relations

Create a relation edge between two points. The edge ID is auto-assigned.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| source | integer/string | Yes | Source point ID (string form for u64 > 2^53−1) |
| target | integer/string | Yes | Target point ID |
| rel_type | string | Yes | Relationship type label (e.g. `"KNOWS"`) |
| properties | object | No | Optional edge properties |

**Response (201 Created):**
```json
{
  "edge_id": "7"
}
```

### DELETE /collections/:name/relations/:edge_id

Remove a relation edge by ID. Returns `204` on success, `404` when the edge or
collection does not exist, `400` (`VELES-009`) when the access policy shows the
caller only some rows.

### GET /collections/:name/points/:id/relations

List the outgoing relation edges of a point.

**Response:**
```json
{
  "edges": [
    {"id": "7", "source": "1", "target": "2", "rel_type": "KNOWS", "properties": null}
  ],
  "count": 1
}
```

For the durable-TTL endpoint, see
[`PATCH /collections/:name/points/:id/ttl`](#patch-collectionsnamepointsidttl)
in the Points section.

---

## Property Indexes

The three `/indexes` routes serve vector collections only. On a graph or a
metadata-only collection they answer `404` (`VELES-002`), as they do on a name
no collection has.

### GET /collections/:name/indexes

List every index on a collection: secondary payload indexes (`label`
`secondary`, `index_type` `btree`), graph property indexes (`hash`) and graph
range indexes (`range`). Each entry reports `cardinality`, the number of
distinct values indexed, and `memory_bytes`, an estimate of its heap size
(key bytes plus each value's serialized id bitmap).

### POST /collections/:name/indexes

Create a property index on a vector collection.

**Request Body:**

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| label | string | Yes | Node label to index (e.g. `Person`) |
| property | string | Yes | Property name to index (e.g. `email`) |
| index_type | string | No | `hash` (equality, O(1)) or `range` (range queries, O(log n)) |

**Response (201 Created):** index descriptor (`label`, `property`, `index_type`,
`cardinality`, `memory_bytes`).

### DELETE /collections/:name/indexes/:label/:property

Delete a property index. Returns `200` on success, `404` when the index or
collection does not exist, or the collection is not a vector collection.

---

## Maintenance

### POST /collections/:name/index/rebuild

Rebuild the HNSW index of a vector collection: reclaims memory held by
tombstoned entries and produces a fresh graph from the current vector storage.
Blocking — may take several seconds on large collections. `compacted_entries` is
how many vectors the new index holds, `null` when the access policy does not let
the caller read every row.

### POST /collections/:name/vacuum

Semantically equivalent to `POST .../index/rebuild`, exposed under a
maintenance-oriented name. Blocking.

### POST /collections/:name/compact

Compact the vector storage: rewrites active vectors into a contiguous layout
and reclaims disk space from deleted entries. Blocking; may involve significant
I/O on large, fragmented collections.

### POST /collections/:name/locality/reorder

Reorder the HNSW adjacency lists and vector storage of a vector collection for
cache locality, so nodes traversed together during search sit close in memory.
No-op for collections with fewer than 1 000 points. Blocking.

**Response (200):**
```json
{
  "message": "Locality reordered",
  "collection": "documents"
}
```

---

## Guardrails

### GET /guardrails

Get the current query guard-rails configuration.

**Response:**
```json
{
  "max_depth": 10,
  "max_cardinality": 100000,
  "timeout_ms": 30000,
  "rate_limit_qps": 100000,
  "circuit_failure_threshold": 5,
  "circuit_recovery_seconds": 30
}
```

The values above are the defaults a server starts with
(`velesdb_core::QueryLimits::default()`): depth 10, 100 000 intermediate
results, 100 MiB per query, 30 s, a rate limit of 100 000 queries per second
per client, and a circuit breaker that opens after 5 consecutive failures for
30 s. Only engine failures count — storage, I/O and internal errors, a
timeout under this `timeout_ms`; an error answered with a
`4xx` (the client's own, its request's own `timeout_ms` included) never
does, nor does a read the access gate denied. A `timeout_ms` of `0` disables
the timeout.

### PUT /guardrails

Partially update the guard-rails configuration. Accepts any subset of the
fields above; returns the updated configuration.

What an update reaches (`Database::update_guardrails_with`, which applies the
named fields and propagates the result in one step, so two concurrent partial
updates both land):

- `max_depth`, `max_cardinality` and `timeout_ms` apply to the next query or
  graph traversal on every collection.
- `rate_limit_qps` reconfigures every collection's rate limiter in place: the
  next refill uses the new rate and caps the tokens a client has banked at
  the new limit, so lowering it takes hold at once.
- `circuit_failure_threshold` and `circuit_recovery_seconds` reconfigure every
  circuit breaker in place: failures already counted count toward the new
  threshold, and an open breaker measures its time open against the new
  recovery time. Neither buckets nor breaker state are reset.
- A collection created, or opened from disk, after the call starts from the
  updated limits. Nothing is persisted: a restart returns to the defaults.

A body that would leave `rate_limit_qps` or `circuit_failure_threshold` at
`0` — every query rejected, or the breaker opening on the first failure — is
refused with `400` (`VELES-009`, core's `QueryLimits::validate`) and changes
no field.

`GET /guardrails` reads the limits in force from the database
(`Database::guardrail_limits`).

---

## Monitoring

### GET /metrics

Prometheus exposition-format metrics (`text/plain; version=0.0.4`). Served by
default in released binaries (the server's `prometheus` cargo feature is a
default feature). Unlike `/health` and `/ready`, `/metrics` **requires
authentication** when API keys are configured.

```bash
curl -s -H "Authorization: Bearer $KEY" http://localhost:8080/metrics \
  | grep -E '^velesdb_(graph|match)_'
```

The families, in the order they are written:

| Family | Type | Labels | Fed by |
|--------|------|--------|--------|
| `velesdb_info` | gauge | `version` | constant `1` |
| `velesdb_up` | gauge | — | constant `1` |
| `velesdb_plan_cache_hits_total`, `velesdb_plan_cache_misses_total` | counter | — | VelesQL plan cache |
| `velesdb_plan_cache_size` | gauge | — | cached plans (L1 + L2) |
| `velesdb_plan_cache_hit_rate` | gauge | — | hits / (hits + misses) |
| `velesdb_queries_total` | counter | `status` = `success` \| `error` \| `rate_limited` | every query of the search routes, of `/graph/traverse`, `/graph/traverse/parallel` and `/graph/traverse/stream`, of `/match`, `/query` and `/aggregate`, once, when it has ended; a batch is one query. `rate_limited` is a `429`; `error` any other refusal or failure, an open circuit breaker and a client that left before the answer included. A body that cannot be read is not counted |
| `velesdb_queries_by_type` | counter | `type` = `vector` \| `graph` \| `hybrid` | the same queries but those of `/search/text`, `/query` and `/aggregate`, by what they are |
| `velesdb_documents_total` | gauge | — | points across every collection, read from the database at each scrape |
| `velesdb_index_size_bytes` | gauge | — | estimated heap of every secondary, graph property and range index (`indexes_memory_usage` summed), read at each scrape; the HNSW graph and BM25 are not counted |
| `velesdb_active_connections` | gauge | — | open client connections, HTTP and HTTPS, from accept to close |
| `velesdb_limits_exceeded_total` | counter | `limit_type` = `timeout` \| `depth` \| `cardinality` | every guard-rail limit a query exceeds while running |
| `velesdb_rate_limit_requests_total` | counter | `decision` = `allowed` \| `rejected` | every per-collection rate-limiter decision (REST search handlers, VelesQL, `MATCH`) |
| `velesdb_like_guardrail_rejected_total` | counter | — | `LIKE`/`ILIKE` patterns refused by the guard-rail |
| `velesdb_parser_depth_limit_rejected_total` | counter | — | VelesQL statements refused for nesting depth |
| `velesdb_invalid_offset_read_errors_total` | counter | — | storage reads at an invalid offset |
| `velesdb_cache_collision_fallback_total` | counter | — | VelesQL query-cache inserts a hash collision sent to an occupied bucket |
| `velesdb_wal_replay_corrupt_entries_total` | counter | — | corrupt WAL entries skipped during replay |
| `velesdb_graph_edges_total` | gauge | `collection` | current edge count of each graph collection |
| `velesdb_graph_edge_inserts_total`, `velesdb_graph_edge_deletes_total` | counter | `collection` | edge writes |
| `velesdb_graph_traversals_total`, `velesdb_graph_traversal_nodes_visited_total` | counter | `collection` | BFS / DFS traversals: `/graph/traverse`, `/graph/traverse/stream`, the embedded `traverse_bfs` / `traverse_dfs` (`/graph/traverse/parallel` and `traverse_bfs_parallel` are not counted) |
| `velesdb_graph_edge_insert_duration_seconds` | histogram | `collection`, `le` | batch edge inserts only (a single-edge insert is counted, not timed) |
| `velesdb_graph_traversal_duration_seconds` | histogram | `collection`, `le` | BFS / DFS traversals |
| `velesdb_match_queries_total`, `velesdb_match_queries_success_total`, `velesdb_match_queries_failed_total` | counter | — | every VelesQL `MATCH` query, process-wide |
| `velesdb_match_latency_seconds` | histogram | `le` | `MATCH` latency, process-wide |
| `velesdb_match_results_total` | counter | — | rows returned by `MATCH` |
| `velesdb_match_guardrail_hits_total` | counter | — | `MATCH` queries a guard rail stopped while running (depth, cardinality, memory, timeout) |
| `velesdb_match_similarity_queries_total` | counter | — | `MATCH` queries with a `similarity()` condition |
| `velesdb_query_duration_seconds` | histogram | `le` | REST search, batch search, `/query` and `/aggregate` duration |

The `velesdb_graph_*` families are declared once and carry one sample per
graph collection (`collection="<name>"`, sorted by name); they are absent
while the database holds no graph collection, and vector or metadata
collections never appear in them. Their histogram buckets are 1 ms, 5 ms,
10 ms, 50 ms, 100 ms, 500 ms, 1 s, 5 s and 10 s. The `velesdb_match_*`
families are not per collection: every `MATCH` records into one process-wide
collector. `velesdb_match_latency_seconds` buckets run from 1 ms to 5 s, with
`_sum` (seconds) and `_count`. The process-wide `velesdb_traversal_*` families
of earlier releases were never fed and are no longer written, and core's
`TraversalMetrics`, the type that wrote them, is removed in 8.0.0;
per-collection traversal counts are the `velesdb_graph_traversal*` families
above.
`velesdb_query_duration_seconds` buckets are 1 ms, 5 ms, 10 ms, 50 ms, 100 ms,
500 ms, 1 s and 5 s, with `_sum` and `_count`.

An embedding application renders the same graph and `MATCH` text with
`Database::graph_metrics_prometheus()` and `Database::match_metrics_prometheus()`;
see [Core: operations API](../guides/CORE_OPERATIONS_API.md#observability).

---

## Python API

The embedded Python binding has its own reference and is not duplicated here.

### Installation

Covered in [`crates/velesdb-python/README.md`](../../crates/velesdb-python/README.md):
`pip install velesdb` from PyPI, or `maturin develop --release` from a source
checkout.

### Quick Reference

The full embedded surface — `Database`, `Collection`, `SearchOptions`, typed
HNSW options, fusion strategies, sparse vectors, storage modes, bulk loading —
is documented in the
[Python API reference](../guides/PYTHON_API_REFERENCE.md).
