# @wiscale/velesdb-sdk

Official TypeScript SDK for [VelesDB](https://github.com/cyberlife-coder/VelesDB) -- the local-first vector database for AI and RAG. Sub-millisecond semantic search in Browser and Node.js.

> The TypeScript engine behind **VelesDB — the explainable, local-first memory engine for AI agents.** It ships the `MemoryService` memory wedge (`remember`/`recall`/`recallFused`/`recallFusedDated`/`relate`/`unrelate`/`forget`/`entity`/`rememberExtracted`/[`why()`](../../crates/velesdb-memory/README.md)) in the browser or Node.js — `why()` returns the evidence path behind every recall. The deterministic context compiler (`compileContext`) runs here too — fully in the browser (WASM), media fragments included, with `retrieveContextSource` for externalized-source retrieval — and in the native Node binding, [`@wiscale/velesdb-memory-node`](../../crates/velesdb-node/README.md).

**v8.2.0** | Node.js >= 22 | Browser (WASM) | VelesDB Core License 1.0

## What's New in v8.0.0

- **Agent memory works over REST.** `searchSemanticMemory`, `recallEpisodicEvents`, `matchProceduralPatterns`, `recallRecent` and `recallOlderThan` sent a flat `{ _memory_type: ... }` filter that velesdb-server refuses with a `400`; they now send core's `{ condition: ... }` shape, and `recallRecent`/`recallOlderThan` let the server apply the timestamp window. `recallRecent(since)` is now exclusive (`timestamp > since`), as core's `episodic.recent()` is.
- **A filter must be core-shaped on both backends.** A flat field map such as `{ category: 'tech' }` is refused with `VALIDATION_ERROR` before it leaves the SDK. REST used to answer it with a `400`; WASM read it as "no filter" and returned unfiltered results. Build filters with `f.*` (see [Filters](#filters)).
- **No option the server drops.** Removed: `SearchOptions.includeVectors` and `SearchResult.vector` (no search returns vectors; read one with `get()`), `query()`'s `options` argument and `QueryOptions` (`/query` takes no per-query timeout or stream; the server's timeout is its guard-rails `timeoutMs`), the `includeVectors` and `queryOptions` capabilities, `CollectionConfig.description` (core has no collection description), `HnswParams.storageMode` (use `CollectionConfig.storageMode`), and the traversal `cursor` / `nextCursor` (core has no traversal cursor). `createGraphCollection`'s `schemaMode` now reaches the server, as core's `graph_schema`, with new `nodeTypes`/`edgeTypes`; its `dimension` and `metric` take effect since velesdb-server 8.0.0 — earlier servers ignore them for `collection_type: 'graph'`.
- **`textSearch` returns `TextSearchResult[]` with `score: number | null`.** The WASM backend's match is an unranked substring match, so its `score` is `null` (in 7.1.0 the call threw on any match); REST still returns the BM25 score. Handle `null` before sorting on it.
- **The WASM backend creates `pq` and `rabitq` collections**, returning core's results for every storage mode.
- **Node.js 22 or later** (`engines.node`): the version CI builds and tests on. Node 18 and 20 are end-of-life.

### What a fragment carries, and the one field that is daemon-only

`CompileContextFragment` accepts `id`, `content`, `kind`, `priority`,
`metadata` and `media`. **`priority` is the knob that decides what survives a
tight budget** — relevance ordering anchors on the query, and a higher
`priority` packs a fragment ahead of it.

The MCP wire also accepts a **`path`** field, reading a fragment's content from
a file instead of sending it inline. **No SDK declares it, and that is
deliberate**: resolving a path is a server-side I/O pre-pass gated on
`VELESDB_MEMORY_INGEST_ROOTS`, an operator-configured allowlist of directories.
This SDK runs on the WASM binding, which has neither a filesystem nor that
setting — and neither `@wiscale/velesdb-memory-node` nor the Python binding
resolves paths either. Path ingestion is a capability of the `velesdb-memory`
**daemon**, reachable over MCP; from an SDK, read the file yourself and pass
its text as `content`.

## Earlier releases

The full release-by-release history lives in the root [CHANGELOG.md](../../CHANGELOG.md).

## Installation

```bash
npm install @wiscale/velesdb-sdk
```

### Supported Node.js versions

| Node.js | TS SDK | Browser (WASM) | Notes |
|---------|--------|----------------|-------|
| 22 LTS  | ✅ (CI) | ✅              | minimum supported; CI builds and tests the SDK on it |
| 24 LTS  | ✅      | ✅              | not run by CI |
| 18, 20  | ❌      | ❌              | end-of-life; not tested (the test toolchain itself needs 22.12+) |

On Node.js the WASM backend's `init()` reads `velesdb_wasm_bg.wasm` from disk with `fs.readFile` (the `fetch('file://')` URL it used before v1.13.7 does not work on Node). Browsers were never affected.

## Quick Start

### WASM Backend (Browser / Node.js)

The WASM backend runs entirely in-process -- no server required. Ideal for browser apps, prototyping, and edge deployments.

> **Binding version:** the WASM backend reads its results from `@wiscale/velesdb-wasm` since 8.0.0, the floor this SDK release pins (`^8.0.0` in `package.json`). velesdb-wasm 6.x and 7.x return `textSearch`, `hybridSearch`, filtered `search` and `get` records as ES2015 `Map`s, which the SDK cannot read: those calls throw on any row (#2332, fixed in velesdb-wasm 8.0.0).

The package published to npm depends on the `@wiscale/velesdb-wasm` of its own release, and needs it. That binding returns point ids as decimal strings: earlier ones throw inside a search, `get` or `query` over a point id past `Number.MAX_SAFE_INTEGER`. Its VelesQL executor also runs `SPARSE_NEAR` over the sparse vectors the SDK keeps in each collection's store, which earlier ones cannot.

```typescript
import { VelesDB } from '@wiscale/velesdb-sdk';

// 1. Create a client with WASM backend
const db = new VelesDB({ backend: 'wasm' });
await db.init();

// 2. Create a collection (768 dimensions for BERT, 1536 for OpenAI, etc.)
await db.createCollection('documents', {
  dimension: 768,
  metric: 'cosine'
});

// 3. Upsert vectors with metadata
await db.upsert('documents', {
  id: 1,
  vector: new Float32Array(768).fill(0.1),
  payload: { title: 'Hello World', category: 'greeting' }
});

// 4. Batch upsert for better throughput
await db.upsertBatch('documents', [
  { id: 2, vector: new Float32Array(768).fill(0.2), payload: { title: 'Second doc' } },
  { id: 3, vector: new Float32Array(768).fill(0.3), payload: { title: 'Third doc' } },
]);

// 5. Search for similar vectors
const queryVector = new Float32Array(768).fill(0.1);
const results = await db.search('documents', queryVector, { k: 5 });
console.log(results);
// [{ id: '1', score: 0.95, payload: { title: 'Hello World', ... } }, ...]

// 6. Cleanup
await db.close();
```

### REST Backend (Server)

The REST backend connects to a running VelesDB server. Use this for production deployments, multi-client access, and persistent storage.

```typescript
import { VelesDB } from '@wiscale/velesdb-sdk';

const db = new VelesDB({
  backend: 'rest',
  url: 'http://localhost:8080',
  apiKey: 'your-api-key'  // optional
});

await db.init();

// Same API as WASM backend
await db.createCollection('products', { dimension: 1536 });
await db.upsert('products', { id: 1, vector: embedding });
const queryVector = new Float32Array(1536).fill(0.1);
const results = await db.search('products', queryVector, { k: 10 });
```

> **Ids:** a point, node, edge or relation id is a non-negative `u64` integer, on
> both backends. Pass a JS number in the range `0..Number.MAX_SAFE_INTEGER`, or a
> string of decimal digits for the full `u64` range — a string id above 2^53-1 (up
> to `18446744073709551615`) is kept exact, so the ids returned by
> `recordEvent`/`learnProcedure` and the edge ids `getEdges` lists round-trip
> through `get`/`delete`/`removeEdge` without precision loss. One gate
> (`parsePointId`) reads every id before a request is sent or the store is
> touched, and refuses anything else with a `ValidationError`
> (`error.code === 'VALIDATION_ERROR'`): a non-numeric string, a sign (`'+7'`),
> whitespace (`' 7 '`), an exponent, a fraction, a negative number, a number past
> `Number.MAX_SAFE_INTEGER` (it no longer names one integer). The gate is stricter
> than the server, which also reads `'+7'` and a JSON integer above 2^53.
> It reads the edge ids of `addEdge`, `addEdgesBatch` and `removeEdge`, the ids of
> `relate`, `unrelate` and `getRelations`, the sources of `traverseGraph`,
> `traverseParallel` and `streamTraverse`, the node id of `getNodeDegree`,
> `getNodeEdges`, `getNodePayload` and `upsertNodePayload` (the ids `listNodes`
> returns, decimal strings included), the point id of `setTtlDurable`, the
> ids of `streamInsert`, `streamUpsertPoints` and `storeSemanticFact`, and
> the `cursor` of `scroll` (the id of the point to resume after).
> On the WASM backend `relate`, `unrelate`, `getRelations`, `traverseGraph`,
> `traverseParallel`, `setTtlDurable` and the four node-keyed methods are not
> available: the client still refuses a bad id first, and a call with a valid
> one answers `NOT_SUPPORTED`. Exception to the range: the NDJSON bulk
> endpoint (`streamUpsertPoints`) only accepts safe-range numeric ids.

> **Versioned routes:** The REST backend uses `/v1/` as the canonical route prefix
> (e.g. `POST /v1/collections/{name}/search`). Legacy routes without the prefix
> are accepted for backward compatibility but are deprecated and will be removed
> in a future major version. Always target `/v1/` in custom HTTP clients.

> **This is the full-engine path.** If you came from
> [`@wiscale/velesdb-memory-node`](https://www.npmjs.com/package/@wiscale/velesdb-memory-node)
> (the in-process agent-memory wedge — `remember`/`recall`/`relate`/`forget`/`why`/`compileContext`
> only, by license design) and need raw VelesQL, multi-hop `MATCH`, or collection
> administration, this REST backend against a running
> [`velesdb-server`](https://github.com/cyberlife-coder/VelesDB/blob/develop/crates/velesdb-server/README.md)
> is the way to reach it from Node/TypeScript — see `db.query()` under
> [VelesQL Queries](#velesql-queries) below.

## Embedding helper

The SDK ships an optional `OpenAIEmbedder` so you can turn text into vectors without
writing the HTTP call yourself. It targets any OpenAI-compatible `/embeddings`
endpoint (OpenAI, Azure OpenAI, vLLM, …) using the global `fetch` API, so it adds
**no extra runtime dependency** and runs in Node.js 22+, browsers, and Deno.

```typescript
import { VelesDB, OpenAIEmbedder } from '@wiscale/velesdb-sdk';

const embedder = new OpenAIEmbedder({
  apiKey: process.env.OPENAI_API_KEY!,
  model: 'text-embedding-3-small', // default; pass `dimensions` to truncate
});

const db = new VelesDB({ backend: 'wasm' });
await db.init();

// Embed first so the collection dimension matches the model output.
const vectors = await embedder.embed(['hello world', 'vector search']);
await db.createCollection('docs', { dimension: embedder.dimension, metric: 'cosine' });
await db.upsertBatch('docs', vectors.map((vector, i) => ({ id: i, vector })));

const [query] = await embedder.embed(['greeting']);
const results = await db.search('docs', query, { k: 5 });
```

`embedder.dimension` is `0` until the first `embed()` call (or until you pass
`dimensions` to the constructor), at which point it is inferred from the model's
output. To use a different provider, set `baseUrl`. Implement the `Embedder`
interface (`{ dimension: number; embed(texts: string[]): Promise<number[][]> }`)
to plug in any other embedding source.

## Memory Wedge (Agent Memory)

Local-first **agent memory** — the same wedge as `@wiscale/velesdb-memory-node`
and the Python binding, running entirely in-process via WebAssembly (browser
or Node.js, no server). `remember` / `recall` / `recallWhere` / `recallFused`
/ `relate` / `forget` / `why`. The differentiator is **`why()`**: it answers a
question with the best-matching memory *plus its connected subgraph* —
related facts a plain vector recall is blind to.

```typescript
import { MemoryService } from '@wiscale/velesdb-sdk';

const memory = new MemoryService({ dimension: 384 });
await memory.init();

const pr = await memory.remember('PR #42 swaps the mutex for parking_lot');
const decision = await memory.remember(
  'we chose parking_lot to avoid lock poisoning',
  // links take the target's decimal-string id, not the RememberOutcome
  { links: [{ target: pr.id, relation: 'decided_in' }] }
);

// recall: vector similarity.
const hits = await memory.recall('lock poisoning', 5);

// recallFused: also walks the graph from the top vector hit and promotes
// any fact it reaches — the tri-engine ranking measured on HotpotQA/TimeQA/LoCoMo.
const fused = await memory.recallFused('lock poisoning', 5);

// recallWhere: fused vector + structured filters (ranges/comparisons).
const recent = await memory.recallWhere('release notes', [
  { field: 'ts', op: 'ge', value: 20260101 },
]);

// why: the wedge — seed memory + its reachable subgraph.
const { nodes, edges } = await memory.why('why parking_lot');
```

Every method returns a `Promise`. Memory ids cross the WASM boundary as
**decimal strings** (a JS `number` loses precision above 2^53). Errors thrown
across the boundary are translated into the SDK's typed hierarchy —
`NotFoundError`, `ValidationError`, or the base `VelesDBError` — so you can
`catch (e) { if (e instanceof NotFoundError) ... }` the same way regardless
of which backend raised it.

> **In-memory only in this release.** Unlike the Node/Python bindings, the
> WASM store has no filesystem access, so `MemoryService` does not persist to
> disk — memory is lost when the page/process ends. `rememberExtracted` IS
> available: it runs the deterministic `outline` extractor in-process, and
> generative extractor names are refused rather than trigger a network call.
> `feedback` (RL re-ranking) stays absent on purpose — it needs the
> `persistence` feature the WASM build does not enable. Track
> `@wiscale/velesdb-memory-node` or the Python binding if you need a
> persistent store today.

## API Reference

### Client

#### `new VelesDB(config)`

Create a new VelesDB client.

| Option | Type | Required | Description |
|--------|------|----------|-------------|
| `backend` | `'wasm' \| 'rest'` | Yes | Backend type |
| `url` | `string` | REST only | Server URL |
| `apiKey` | `string` | No | API key for authentication |
| `timeout` | `number` | No | Request timeout in ms (default: 30000) |

#### `db.init()`

Initialize the client. **Must be called before any operations.** For the REST backend, this verifies connectivity to the server.

#### `db.close()`

Close the client and release resources.

---

### Collection Management

#### `db.createCollection(name, config)`

Create a vector collection.

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `dimension` | `number` | Required | Vector dimension |
| `metric` | `'cosine' \| 'euclidean' \| 'dot' \| 'hamming' \| 'jaccard'` | `'cosine'` | Distance metric (aliases: `'ip'`/`'inner'`/`'dotproduct'` for dot) |
| `storageMode` | `'full' \| 'sq8' \| 'binary' \| 'pq' \| 'rabitq'` | `'full'` | Quantization mode (aliases: `'f32'` for full, `'int8'` for sq8, `'bit'` for binary) |
| `hnsw` | `{ m?: number, efConstruction?: number, alpha?: number, maxElements?: number }` | - | HNSW index tuning |

> **WASM backend:** `storageMode` takes `full`, `sq8`, `binary`, `pq` or `rabitq`, by those names. Each returns the same results as the same mode in velesdb-core, and none saves memory: velesdb-wasm keeps f32 vectors in every mode (3 KB per 768-D vector; the table below does not apply to it), so `pq` needs no training there. Any `collectionType` other than `vector` is refused with `NOT_SUPPORTED`. `hnsw`, `pqRescoreOversampling`, `deferredIndexing` and `asyncIndexBuilder` are refused too: WASM builds no HNSW graph and scans every stored vector, so they have nowhere to go. `db.capabilities()` lists what applies (`storageModes`, `collectionTypes`, `collectionConfig`).

##### Storage Modes

| Mode | Memory (768D) | Compression | Use Case |
|------|---------------|-------------|----------|
| `full` | 3 KB/vector | 1x | Default, max precision |
| `sq8` | 776 B/vector | **4x** | Production scale, RAM-constrained |
| `binary` | 96 B/vector | **32x** (1 bit per dimension) | Edge devices, IoT |

```typescript
await db.createCollection('embeddings', {
  dimension: 768,
  metric: 'cosine',
  storageMode: 'sq8',
  hnsw: { m: 16, efConstruction: 200 }
});
```

#### `db.createGraphCollection(name, config?)`

Create a dedicated graph collection for knowledge graph workloads.

```typescript
await db.createGraphCollection('social', {
  dimension: 384,       // optional: embed nodes for vector+graph queries
  metric: 'cosine',
  schemaMode: 'schemaless'  // or 'strict'
});
```

`schemaMode`, `nodeTypes` and `edgeTypes` are sent as core's `graph_schema`
(`GraphSchema`). In a `'strict'` graph core checks every label in a node
payload's `_labels` against the declared node types (a node without `_labels`
is not checked), and accepts an edge only when both endpoints exist and carry
a label and the edge's label and endpoint types (each endpoint's first
`_labels` entry) match a declared edge type:

```typescript
await db.createGraphCollection('org', {
  schemaMode: 'strict',
  nodeTypes: [
    { name: 'Person', properties: { name: 'string', age: 'integer' } },
    { name: 'Company' },
  ],
  edgeTypes: [{ name: 'WORKS_AT', fromType: 'Person', toType: 'Company' }],
});
```

Property types are core's `ValueType`: `'string'`, `'integer'`, `'float'`,
`'boolean'`, `'vector'`. Declaring types on a schemaless graph is refused with
`VALIDATION_ERROR`, since core would ignore them. The WASM backend has no graph
collections and refuses `createGraphCollection` with `NOT_SUPPORTED`. Over
REST, `dimension` and `metric` give the graph's nodes embeddings; they take
effect since velesdb-server 8.0.0 (earlier servers
ignore them for `collection_type: 'graph'`).

#### `db.createMetadataCollection(name)`

Create a metadata-only collection (no vectors). Useful for reference tables that can be JOINed with vector collections via VelesQL.

```typescript
await db.createMetadataCollection('products');
```

#### `db.deleteCollection(name)`

Delete a collection and all its data.

#### `db.getCollection(name)`

Get collection info. Returns `null` if not found.

#### `db.listCollections()`

List all collections. Returns an array of `Collection` objects. The wire
carries names only (`string[]`); the SDK hydrates each name into a rich
`Collection` via `GET /collections/{name}` (same shape as `getCollection`).
An entry that is not a name (nor an object with a `name`) is refused with a
`VelesDBError` coded `INVALID_RESPONSE`, not dropped; a collection deleted
between the two calls is left out, and so is one
that the server does not have open, because another process has it, for example.

---

### Upsert and Retrieve

#### `db.upsert(collection, document)`

Upsert (insert or replace) a single vector document.

```typescript
await db.upsert('docs', {
  id: 42,                      // a u64: a safe integer or a decimal string
  vector: [0.1, 0.2, 0.3],    // number[] or Float32Array
  payload: { key: 'value' },   // optional metadata
  sparseVector: { 42: 0.8, 99: 0.3 },  // optional sparse vector (default index)
  // named sparse vectors, one per sparse index (REST only; refused with
  // NOT_SUPPORTED on WASM, which has a single default sparse index):
  sparseVectors: { keywords: { 7: 0.9, 42: 0.4 } }
});
```

> **WASM backend:** a `sparseVector` is indexed with the point, so sparse search finds it. An upsert replaces the whole point, as core does: a later `sparseVector` for the same id replaces it, an upsert without one drops it — and its payload too when it carries none — and a deleted point never comes back in sparse results. A sparse vector the binding refuses (a non-finite weight) fails the upsert before the point is written, and so does a key that is not a `u32` term id (decimal digits up to 4294967295, as REST parses it), refused with `BAD_REQUEST` on upsert and on a sparse or hybrid search alike, never coerced into another term. The sparse vector lives in the collection's own store, under the point's id, so VelesQL `SPARSE_NEAR` in `query()` ranks the same points as sparse search.

#### `db.upsertBatch(collection, documents)`

Upsert multiple vectors in a single call. More efficient than repeated `upsert()`.

```typescript
await db.upsertBatch('docs', [
  { id: 1, vector: vecA, payload: { title: 'First' } },
  { id: 2, vector: vecB, payload: { title: 'Second' } },
]);
```

#### `db.enableStreaming(collection, config?)`

Enable the bounded streaming-ingestion channel on a collection. Call this once before `streamInsert()`. The optional `config` is camelCase; every field is optional and omitted fields fall back to the server defaults (REST only; the WASM backend throws `NOT_SUPPORTED`).

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `bufferSize` | `number` | `10000` | Bounded ingestion channel capacity |
| `batchSize` | `number` | `128` | Points flushed to the index per batch |
| `flushIntervalMs` | `number` | `50` | Max milliseconds before a partial batch is flushed |

```typescript
await db.enableStreaming('docs', { bufferSize: 4096, batchSize: 64 });
await db.streamInsert('docs', largeDocumentArray);
```

#### `db.streamInsert(collection, documents)`

Insert documents with server backpressure support. Sends documents sequentially, respecting 429 rate limits. Throws `BackpressureError` if the server pushes back. Sparse vectors are stored with the document, as `upsert()` stores them.

```typescript
await db.streamInsert('docs', largeDocumentArray);
```

#### `db.get(collection, id)`

Get a document by ID. Returns `null` if not found. A missing collection throws on both backends (`CollectionNotFoundError` on REST). A document with sparse vectors has the one of the default index under `sparseVector` and the named ones under `sparseVectors`, the keys `upsert()` reads; `scroll()` returns them the same way.

#### `db.delete(collection, id)`

Delete a document by ID. Returns `true` if deleted, `false` if not found. A missing collection throws on both backends (`CollectionNotFoundError` on REST). Over REST, `false` needs a server that answers a delete of an absent point with `404 VELES-003`, which it does since the release after 8.2.0; an older server answers `200`, read as `true`.

---

### Search

#### `db.search(collection, query, options?)`

Vector similarity search.

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `k` | `number` | `10` | Number of results |
| `filter` | `Filter` | - | Payload filter, core-shaped (`{ condition: ... }`); see [Filters](#filters) |
| `sparseVector` | `Record<number, number>` | - | Sparse vector for hybrid sparse+dense search (default sparse index) |
| `sparseIndexName` | `string` | - | Named sparse index to combine with the dense query (REST only) |
| `sparseVectors` | `Record<string, SparseVector>` | - | Sparse vectors by index name (REST only). One is searched: the one `sparseIndexName` names, or the only one. The server refuses several without a name, and `sparseVector` beside them |
| `quality` | `SearchQuality` | - | Search quality mode (e.g., `'fast'`, `'balanced'`, `'custom:256'`, `'adaptive:32:512'`) |
| `efSearch` | `number` | - | HNSW `ef_search` in `[16, 4096]`; wins over `quality` for a dense unfiltered search (REST only) |
| `timeoutMs` | `number` | - | Per-request server timeout budget in ms; can only shorten the server's limit; left out or `0`, the search has that limit (REST only). `textSearch`, `hybridSearch`, `multiQuerySearch`, `multiQuerySearchIds` take it too, and `searchBatch` in its third argument, for the whole batch |
| `fusion` | `SearchFusionOptions` | - | Fusion config sent as `fusion` on `/search`: `{ strategy, k, avgWeight, maxWeight, hitWeight, denseWeight, sparseWeight }` (REST only) |

> **WASM backend:** `filter` applies to dense search only (filtered results need the fix shipped in velesdb-wasm 8.0.0, see [Binding version](#wasm-backend-browser--nodejs)). Combined with `sparseVector` it is refused with `NOT_SUPPORTED`, and so is `sparseIndexName`; neither is silently ignored. `quality` goes to velesdb-wasm's own parser, so a preset it cannot read (`fast`, `balanced`, `accurate`, `perfect`, `autotune`, `custom:<ef>`, `adaptive:<min_ef>:<max_ef>`) is refused with `BAD_REQUEST` instead of being accepted and dropped — and `searchBatch` refuses in its pre-loop, before any entry searches. A preset it can read has nothing to tune, since WASM search scans every stored vector; as core states of the same field on REST, it "applies only to a dense search with neither a `filter` nor `ef_search`", so a filtered or sparse-only search validates the preset without applying it. `k` must be an integer from 0 to 2^32 - 1: non-negative as core's is, and at most 2^32 - 1 because velesdb-wasm's `usize` is 32-bit (`BAD_REQUEST` otherwise, a value that is not a number included); 0 returns nothing. `db.capabilities()` reports each case (`filteredSearch`, `namedSparseIndexes`).

```typescript
const results = await db.search('docs', queryVector, {
  k: 10,
  filter: { condition: { type: 'eq', field: 'category', value: 'tech' } },
});
// Returns: SearchResult[] = [{ id, score, payload? }, ...]
```

#### Filters

A filter is `velesdb_core::filter::Filter`: an object with one root
`condition`, whose `type` names one of core's 20 operators. The `f` builder
produces exactly that shape, typed:

```typescript
import { f } from '@wiscale/velesdb-sdk';

const filter = f.and([f.eq('category', 'tech'), f.gte('price', 100)]);
// { condition: { type: 'and', conditions: [
//     { type: 'eq', field: 'category', value: 'tech' },
//     { type: 'gte', field: 'price', value: 100 } ] } }
```

Raw JSON in that shape is accepted too and sent verbatim. A flat field map
such as `{ category: 'tech' }` is not a filter: every backend refuses it with
`VALIDATION_ERROR` before it leaves the SDK (`normalizeFilter`), where
velesdb-server would have answered `400` and velesdb-wasm would have read it
as "no filter".

#### `db.searchBatch(collection, searches, options?)`

Execute multiple dense search queries in parallel. A batch applies each
entry's `vector`, `k` and `filter`; an entry with another field (`quality`,
`efSearch`, `timeoutMs`, `sparseVector`, `sparseVectors`, `sparseIndexName`,
`fusion`) is refused with `NOT_SUPPORTED`. Use `search()` for entries that need
them. The server's time limit is the whole batch's, and so is
`options.timeoutMs` (REST only): split a batch that runs past the limit.

```typescript
const batchResults = await db.searchBatch('docs', [
  { vector: queryA, k: 5 },
  { vector: queryB, k: 10, filter: { condition: { type: 'eq', field: 'type', value: 'article' } } },
]);
// Returns: SearchResult[][] (one result array per query)
```

#### `db.searchIds(collection, query, options?)`

Lightweight search returning only IDs and scores (no payloads).

```typescript
const hits = await db.searchIds('docs', queryVector, { k: 100 });
// Returns: SearchIdResult[] — Array<{ id: string | number, score: number }>; REST sends the id as a decimal string
```

#### `db.scroll(collection, request)`

Iterate over all points in a collection in stable, paginated batches without a
query vector. Useful for export pipelines, re-embedding, and full-collection
inspection. Pagination is cursor-based — pass the `nextCursor` from each
`ScrollResponse` until it is `null`.

```typescript
import { ScrollRequest, ScrollResponse } from '@wiscale/velesdb-sdk';

let cursor: string | number | null = null;
let hasMore = true;
while (hasMore) {
  const req: ScrollRequest = { batchSize: 100 };
  if (cursor !== null) {
    req.cursor = cursor;
  }

  const page: ScrollResponse = await db.scroll('docs', req);

  for (const point of page.points) {
    console.log(point.id, point.payload);
  }
  cursor = page.nextCursor;
  hasMore = cursor !== null;
}
```

| Field (`ScrollRequest`) | Type | Default | Description |
|-------------------------|------|---------|-------------|
| `cursor` | `string \| number` | - | Cursor from previous `ScrollResponse.nextCursor`: the id of the point to resume after, read by the id gate (the **Ids** note under [REST Backend](#rest-backend-server)) (anything that is not a u64 is a `ValidationError`; omit the field to start from the beginning) |
| `batchSize` | `number` | `100` | Points per page |
| `filter` | `object` | - | Optional payload filter expression |

#### `db.textSearch(collection, query, options?)`

Full-text search using BM25 scoring.

```typescript
const results = await db.textSearch('docs', 'machine learning', { k: 10 });
```

> **WASM backend:** the WASM build has no BM25 index. A `filter` is refused with `NOT_SUPPORTED` rather than return rows the filter excludes (`db.capabilities().filteredSearch` does not list `'textSearch'`). It matches substrings case-insensitively and ranks nothing, so each result's `score` is `null` (`TextSearchResult.score` is `number | null`) and rows come in insertion order. Needs the fix shipped in velesdb-wasm 8.0.0 (#2332).

#### `db.hybridSearch(collection, vector, textQuery, options?)`

Combined vector similarity + BM25 text search with RRF fusion.

```typescript
const results = await db.hybridSearch(
  'docs',
  queryVector,
  'machine learning',
  { k: 10, vectorWeight: 0.7, rrfK: 60 }  // 70% vector, 30% text; RRF k (REST only)
);
```

> **WASM backend:** a `filter` is refused with `NOT_SUPPORTED`, and a `vectorWeight` that is not a finite number with `BAD_REQUEST`, as REST refuses it. Needs the fix shipped in velesdb-wasm 8.0.0 (#2332).

#### `db.multiQuerySearch(collection, vectors, options?)`

Multi-query fusion search for RAG pipelines using Multiple Query Generation (MQG). Combines results from several query vectors into a single ranked list.

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `k` | `number` | `10` | Number of results |
| `fusion` | `'rrf' \| 'weighted_rrf' \| 'average' \| 'maximum' \| 'weighted' \| 'relative_score'` | `'rrf'` | Fusion strategy |
| `fusionParams` | `object` | `{ k: 60 }` | Strategy-specific parameters |
| `filter` | `object` | - | Payload filter expression |

```typescript
// RRF fusion (default) -- best for most RAG use cases
const results = await db.multiQuerySearch('docs', [emb1, emb2, emb3], {
  k: 10,
  fusion: 'rrf',
  fusionParams: { k: 60 }
});

// Weighted fusion
const results = await db.multiQuerySearch('docs', [emb1, emb2], {
  k: 10,
  fusion: 'weighted',
  fusionParams: { avgWeight: 0.6, maxWeight: 0.3, hitWeight: 0.1 }
});

// Relative Score Fusion — linear blend of dense and sparse scores
const results = await db.multiQuerySearch('docs', [emb1, emb2], {
  k: 10,
  fusion: 'relative_score',
  fusionParams: { denseWeight: 0.7, sparseWeight: 0.3 }
});

// Weighted RRF — rank fusion with one weight per query vector
const results = await db.multiQuerySearch('docs', [emb1, emb2], {
  k: 10,
  fusion: 'weighted_rrf',
  fusionParams: { branchWeights: [0.7, 0.3], k: 60 }
});
```

> **WASM backend:** all six strategies run. `weighted_rrf` takes `branchWeights`, one weight per query vector — the one fusion parameter with no default: absent or a count that does not match the vector list is refused (`BAD_REQUEST`), as REST refuses it. `weighted` takes `avgWeight`, `maxWeight` and `hitWeight` together: pass all three, or none for core's defaults. A partial set is refused, because the binding cannot fill in the rest, and so is a set core would reject (a negative or non-finite weight, or a sum more than 0.001 from 1.0, computed in f32 as core computes it), with `BAD_REQUEST`. A field the chosen strategy never reads is ignored, as core ignores it, except `k`, which must be an integer from 0 to 2^32 - 1 under every strategy, as REST's `u32` `rrf_k` must (`BAD_REQUEST` otherwise). Every weight given, `avgWeight`, `maxWeight`, `hitWeight`, `denseWeight` or `sparseWeight`, must be a finite number under every strategy too, as REST's `f32` fields must (`BAD_REQUEST` otherwise); a weight passed as `null` is refused as well, since the REST backend sends it as JSON `null`. TypeScript callers pass the canonical names of `FusionStrategy`; from untyped (JavaScript) callers, the runtime reads a name as core does, in any case and with the aliases `avg`, `max` and `rsf`. `null` or absent means `rrf`, and an unknown name, or any other value that is not a string, is refused with `BAD_REQUEST`. A vector list outside core's 1-to-10 range is refused with `BAD_REQUEST` — by the client, or by either backend on a direct call. WASM `relative_score` averages the query branches with equal weight, so under `relative_score` `denseWeight` and `sparseWeight` are refused with `NOT_SUPPORTED`, and so is a `filter`. Every query vector must have the collection's dimension: a short one is refused with `DimensionMismatchError` (core's `VELES-004`, as the REST backend relays it), never padded. `db.capabilities().multiQueryFusionParams` lists the `fusionParams` fields a backend applies.

#### Named sparse indexes — `sparseIndexName` vs `sparseSearchNamed()`

A collection can carry multiple sparse indexes (e.g. `splade_v2`, `bm25_titles`). The TypeScript SDK exposes two distinct APIs depending on whether you want a dense + sparse hybrid query or a pure sparse query against a named index.

| API | Shape | Use when |
|---|---|---|
| `db.search(coll, denseVec, { sparseVector, sparseIndexName })` | dense + sparse hybrid against the named sparse index | You already have a dense embedding and want to combine it with a specific named sparse index in a single search call. The dense vector drives the primary candidate set; the named sparse index re-ranks. |
| `db.sparseSearchNamed(coll, sparseVec, indexName, options?)` | pure sparse against a named index | You have only a sparse vector (e.g. SPLADE expansion, lexical query) and want to query a specific named sparse index directly. No dense component. |

```typescript
// Hybrid: dense + sparse via the splade_v2 named index
const hybrid = await db.search('docs', denseEmbedding, {
  k: 10,
  sparseVector: { 42: 0.8, 99: 0.3 },
  sparseIndexName: 'splade_v2',
});

// Pure sparse against the same named index
const sparseOnly = await db.sparseSearchNamed(
  'docs',
  { 42: 0.8, 99: 0.3 },
  'splade_v2',
  { k: 10 },
);
```

When the collection has only one (default) sparse index, omit `sparseIndexName` on `db.search()`; the server picks the default. For named indexes, both APIs require the explicit name.

> **Note:** Both APIs are REST-only when a named index is required.
> The WASM backend has no concept of named sparse indexes: `sparseIndexName` on `db.search()` and `db.sparseSearchNamed()` both throw `NOT_SUPPORTED` (`db.capabilities().namedSparseIndexes` is `false`).

---

### Collection Utilities

#### `db.isEmpty(collection)`

Returns `true` if the collection contains no vectors.

#### `db.flush(collection)`

Flush pending changes to disk. **REST backend only** -- the WASM backend runs in-memory and this is a no-op.

#### `db.analyzeCollection(collection)`

Compute and return collection statistics.

```typescript
const stats = await db.analyzeCollection('docs');
console.log(stats.totalPoints, stats.totalSizeBytes);
// stats.indexStats: per-index { name, indexType, entryCount, depth, sizeBytes }
// stats.lastAnalyzedEpochMs: epoch ms of the last ANALYZE, or null
```

#### `db.getCollectionStats(collection)`

Get previously computed statistics (same `CollectionStatsResponse` shape,
including `indexStats` and `lastAnalyzedEpochMs`). Returns `null` if the collection has not been analyzed yet.

#### `db.getCollectionConfig(collection)`

Get detailed collection configuration (dimension, metric, storage mode, point count, schema).

---

### Maintenance & Operations

Housekeeping routes, all **REST only** — on any other backend these throw a
typed `NOT_SUPPORTED` error.

```typescript
// Reclaim space from deleted points
await db.vacuumCollection('docs');        // => VacuumResult (compactedEntries: null when you may not read every row)

// Compact the storage segments
await db.compactCollection('docs');         // => CompactResult

// Reorder points on disk for locality (faster cold reads)
await db.reorderForLocality('docs');        // => ReorderResult

// Diagnostics snapshot of one collection
await db.collectionDiagnostics('docs');     // => CollectionDiagnostics

// Process-level health probes
await db.healthCheck();                     // => HealthStatus (GET /health)
await db.readyCheck();                      // => HealthStatus (GET /ready)
```

---

### VelesQL Queries

#### `db.query(collection, queryString, params?)`

Execute a VelesQL query. Supports SELECT, WHERE, vector NEAR, GROUP BY, HAVING, ORDER BY, JOIN, UNION/INTERSECT/EXCEPT, and USING FUSION.

> **Backend support:** full VelesQL execution requires the **REST backend** (`velesdb-server`).
> On the WASM backend, `query()` executes:
> - pure top-k vector queries, `SELECT * FROM <collection> WHERE vector NEAR $param [LIMIT n]`
>   (`vector` is the grammar keyword, not a column name), on every binding;
> - with a velesdb-wasm binding that has `WasmDatabase.attachStore`,
>   any other read-only `SELECT` — `WHERE` predicates, `vector SPARSE_NEAR` alone or fused with
>   `NEAR` (RRF, or the `USING FUSION` strategy core maps), `ORDER BY`, and the rest of what
>   velesdb-wasm's executor evaluates — over the points the SDK wrote, in REST's `/query` shape.
>   A `SPARSE_NEAR` on a collection that was never given a sparse vector, or naming an index
>   (`USING '<name>'`: WASM keeps only the default one), is refused as core refuses a missing index.
>
> A pure `NEAR` returns core's `SELECT *` rows on every binding, as REST does and as the same
> statement with a `WHERE` does: the point `id` and its payload fields.
>
> Aggregations (`GROUP BY`, `COUNT`, …), `MATCH`, DDL and mutations through `query()`, and
> every non-`NEAR` statement on a binding shipped before `attachStore`, throw `NOT_SUPPORTED`
> instead of silently ignoring clauses. Accordingly, `db.capabilities().velesqlQuery` is `false` on WASM.

```typescript
// Vector similarity search
const result = await db.query(
  'documents',
  'SELECT * FROM documents WHERE VECTOR NEAR $query LIMIT 5',
  { query: [0.1, 0.2, 0.3] }
);

// Aggregation
const agg = await db.query(
  'products',
  `SELECT category, COUNT(*), AVG(price)
   FROM products
   GROUP BY category
   HAVING COUNT(*) > 5`
);

// Hybrid vector + text
const hybrid = await db.query(
  'docs',
  "SELECT * FROM docs WHERE VECTOR NEAR $v AND content MATCH 'rust' LIMIT 10",
  { v: queryVector }
);

// Cross-collection JOIN
const joined = await db.query(
  'orders',
  `SELECT * FROM orders
   JOIN customers AS c ON orders.customer_id = c.id
   WHERE status = $status`,
  { status: 'active' }
);

// Set operations
const combined = await db.query('users',
  'SELECT * FROM active_users UNION SELECT * FROM archived_users'
);

// Fusion strategy: USING FUSION needs at least two branches to fuse
// (here vector NEAR + MATCH), or a NEAR_FUSED predicate
const fused = await db.query('docs',
  "SELECT * FROM docs WHERE VECTOR NEAR $v AND content MATCH 'rust' LIMIT 20 USING FUSION(strategy = 'rrf', k = 60)",
  { v: queryVector }
);
```

`query()` answers a `QueryApiResponse`, one of two shapes: a statement's rows (`QueryResponse`:
`results`, `stats.scannedNodes`, `tookMs`, `meta`) or an aggregation's answer
(`AggregationQueryResponse`: `result` — one row's object, or a list of groups — `stats` without a
scanned-node count, and `meta`, whose `count` is the number of rows). Narrow the answer with
`isAggregationResponse` before reading a field only one of them has:

```typescript
import { isAggregationResponse } from '@wiscale/velesdb-sdk';

const answer = await db.query('documents', 'SELECT * FROM documents LIMIT 5');
if (isAggregationResponse(answer)) {
  console.log(answer.result, answer.meta?.count);
} else {
  console.log(answer.results, answer.stats.scannedNodes);
}
```

`query()` takes no options: core's `QueryRequest` is `query`, `params` and `collection`. The server's query timeout is its guard-rails `timeoutMs` (`db.updateGuardRails`).

> **WASM backend:** The number of rows is the statement's `LIMIT`, or core's default of 10: `params.k` is not read, as on REST. A `LIMIT` above core's ceiling of 100,000 is refused by the binding's VelesQL executor, whose `QueryError` (`VELES-010`, `[V024]` in the message) the SDK relays, never cut to the ceiling; the SDK keeps no copy of that rule. On a binding that predates the executor, a pure `NEAR` statement hands its `LIMIT` to the binding as its `k`, at most 2^32 - 1. A `LIMIT` value core's u64 parser refuses — `LIMIT -1`, `LIMIT +5`, `LIMIT 1e3`, or one too large for a u64 — is refused with `BAD_REQUEST`, as core's parser refuses it; clauses the backend does not evaluate stay `NOT_SUPPORTED`. An executor error core defines keeps core's code as its typed error, on `query()` and `matchQuery()` alike — the binding throws it with the code of core's error, which the SDK reads from `error.code`, never from the message: a `$name` the statement references but `params` does not bind, or binds to a value its position cannot take, is a `QueryParameterError` (`VELES-038`), as REST's `VELESQL_PARAMETER_ERROR` is; a statement core's validator refuses a `QueryError` (`VELES-010`, its `[Vnnn]` code in the message), as are the `INSERT`/`UPDATE` refusals core words the same way; any query vector (`NEAR`, `NEAR_FUSED`, `similarity()`, `matchQuery()`'s vector) on a metadata-only collection a `SearchNotSupportedError` (`VELES-015`); a query vector of another dimension a `DimensionMismatchError` (`VELES-004`) — both checked before any row is read, whatever the operator, the `NOT`/`OR` around the leaf or the rows that would match, as core checks them; a `matchQuery()` whose `_collection` names no collection a `CollectionNotFoundError` (`VELES-002`), and one that is not a non-empty string a `QueryParameterError`; a refusal of the binding's own — a statement core runs and the binding does not — stays `BAD_REQUEST`.

#### `db.queryExplain(queryString, params?, options?)`

Get the execution plan for a VelesQL query without running it. Returns plan steps, estimated cost, index usage, and detected features. With `options.analyze: true` the server also executes the query and reports actual timings.

```typescript
const plan = await db.queryExplain(
  'SELECT * FROM docs WHERE VECTOR NEAR $v LIMIT 10',
  { v: queryVector },
  { analyze: true }
);
console.log(plan.plan);            // step-by-step execution plan
console.log(plan.estimatedCost);   // { usesIndex, selectivity, complexity }
console.log(plan.features);        // { hasVectorSearch, hasFilter, hasJoin, ... }
console.log(plan.cacheHit);        // served from the compiled plan cache?
console.log(plan.planReuseCount);  // cached-plan reuse counter
console.log(plan.estimatedCostMs); // estimate, for comparison with actual
console.log(plan.actualTimeMs);    // actual ms, only with analyze: true
console.log(plan.actualStats);     // { actualRows, nodesVisited, edgesTraversed, traversalCountersApproximate?, executedFilterStrategy? }
console.log(plan.nodeStats);       // per-node actuals, only with analyze: true
```

#### `db.collectionSanity(collection)`

Run diagnostic checks on a collection (dimensions, search readiness, error counts, hints).

```typescript
const report = await db.collectionSanity('docs');
console.log(report.checks);       // { hasVectors, searchReady, dimensionConfigured }
console.log(report.diagnostics);   // { searchRequestsTotal, dimensionMismatchTotal, ... }
console.log(report.hints);         // actionable suggestions
```

---

### VelesQL Query Builder

Build type-safe VelesQL queries with a fluent API instead of raw strings.

```typescript
import { velesql } from '@wiscale/velesdb-sdk';

// Vector similarity with filters — use SELECT mode via from()
const builder = velesql()
  .from('documents', 'd')
  .nearVector('$queryVector', queryVector)
  .andWhere('d.category = $cat', { cat: 'tech' })
  .orderBy('similarity()', 'DESC')
  .limit(10);

const queryString = builder.toVelesQL();
// => "SELECT * FROM documents AS d WHERE vector NEAR $queryVector AND d.category = $cat ORDER BY similarity() DESC LIMIT 10"
const params = builder.getParams();
const results = await db.query('documents', queryString, params);

// Graph traversal with relationships (MATCH mode — RETURN is mandatory
// and precedes ORDER BY / LIMIT)
const graphQuery = velesql()
  .match('p', 'Person')
  .rel('KNOWS')
  .to('f', 'Person')
  .where('p.age > 25')
  .return(['p.name', 'f.name'])
  .toVelesQL();
// => "MATCH (p:Person)-[:KNOWS]->(f:Person) WHERE p.age > 25 RETURN p.name, f.name"

// Hybrid (vector NEAR + text MATCH) with a real USING FUSION clause
const hybrid = velesql()
  .from('docs')
  .nearVector('$q', queryVector)
  .andWhere("content MATCH 'invoice'")
  .limit(10)
  .fusion('weighted', { vectorWeight: 0.7, graphWeight: 0.3 })
  .toVelesQL();
// => "SELECT * FROM docs WHERE vector NEAR $q AND content MATCH 'invoice' LIMIT 10 USING FUSION(strategy='weighted', vector_weight=0.7, graph_weight=0.3)"

// Multi-vector fused search — strategy is typed to rrf | average | maximum
const fused = velesql()
  .from('docs')
  .nearFused(['$a', '$b'], [vectorA, vectorB], { strategy: 'average' })
  .limit(10)
  .toVelesQL();
// => "SELECT * FROM docs WHERE vector NEAR_FUSED [$a, $b] USING FUSION 'average' LIMIT 10"
```

> **Mode matters.** Call `from(collection)` for vector / hybrid / fused
> SELECT queries; call `match(alias, label)` for graph patterns. `from(col, alias)`
> emits `FROM col AS alias`. MATCH mode always emits a `RETURN` (defaulting to
> `RETURN *`) and supports no `OFFSET`, `FUSION`, or `select()` — calling those on
> a MATCH-mode builder throws at `toVelesQL()` instead of emitting a query the
> engine would misread. `orderBy()` accumulates: repeated calls emit a multi-key
> `ORDER BY`. `nearVector({ topK })` maps to `LIMIT` (VelesQL has no `TOP`
> keyword). `nearFused()` only accepts `rrf` / `average` / `maximum` —
> `weighted` / `relative_score` are a compile error because the engine
> would silently degrade them to RRF.

Builder methods: `match()`, `from()`, `select()`, `rel()`, `to()`, `where()`, `andWhere()`, `orWhere()`, `nearVector()`, `nearFused()`, `limit()`, `offset()`, `orderBy()`, `return()`, `returnAll()`, `fusion()`.

#### Collection settings — `db.setAutoReindex()` / `db.alterCollection()`

Toggle a collection's mutable settings at runtime via typed helpers that
emit `ALTER COLLECTION ... SET(...)`:

```typescript
await db.setAutoReindex('docs', true);             // auto_reindex=true
await db.alterCollection('docs', { autoReindex: false });
```

---

### Knowledge Graph API

> **WASM backend:** with a velesdb-wasm binding that has the `WasmDatabase` edge API and
> `executeMatch`, `addEdge`, `getEdges`, `removeEdge`, `getEdgeCount` and `matchQuery` run in
> the browser with REST's shapes. A collection's points are its nodes, labelled by their
> `_labels` payload key, so an edge's `source` and `target` must be stored points, as on the
> server: an endpoint that is no node is core's `NodeNotFoundError` (`VELES-022`), and an edge id
> already taken core's `EdgeExistsError` (`VELES-019`), the binding throwing core's code. Every id crosses to the binding as its exact decimal string: `getEdges` lists an
> edge's `id`, `source` and `target` as strings, as REST does (a derived edge id is routinely
> past `Number.MAX_SAFE_INTEGER`), which `removeEdge` takes back as is; an id that is not a
> non-negative integer is refused with a `ValidationError` (`VALIDATION_ERROR`), as on REST, never hashed into another id. `delete` and
> `bulkDelete` remove a point's edges with it, as the server does. A decimal point id past
> `Number.MAX_SAFE_INTEGER` (up to `u64::MAX`) is addressed exactly, as on REST: the binding
> returns every point id as its decimal string, so `search`, `get` and the other reads give it
> back as it went in; one past `u64::MAX` is refused with a `ValidationError` (`VALIDATION_ERROR`), and so are a numeric
> point id that is not a non-negative integer up to `Number.MAX_SAFE_INTEGER` (`-1`, `1.5`,
> `2 ** 64`), which would otherwise reach the binding wrapped into another id, and a string
> that is not a run of decimal digits (`'doc-a'`, `' 7 '`): no id is stored under a hash. `matchQuery` names the
> collection for the MATCH and returns REST's `{ bindings, depth, projected, score? }` rows,
> each binding's node id a decimal string as on REST: the points' vectors score `similarity()` as on the server,
> and `options.vector` / `threshold` behave as on REST `/match`. Traversal (`traverseGraph`, `traverseParallel`)
> and `getNodeDegree` stay server-only, so `capabilities().graphTraversal` is `false`. An older
> binding refuses every graph method with `NOT_SUPPORTED`.

#### `db.addEdge(collection, edge)`

Add a directed edge between two nodes.

```typescript
await db.addEdge('social', {
  id: 1,
  source: 100,
  target: 200,
  label: 'FOLLOWS',
  properties: { since: '2024-01-01' }
});
```

#### `db.addEdgesBatch(collection, edges)`

Add many edges in one call (`POST .../graph/edges/batch`). Returns
`AddEdgesBatchResponse`: `{ added: number }` — `added` may be less than the
number submitted, because edges whose ID already exists (in the request or
in the graph) are skipped. **REST backend only**.

```typescript
const { added } = await db.addEdgesBatch('social', [
  { id: 2, source: 100, target: 300, label: 'FOLLOWS' },
  { id: 3, source: 200, target: 300, label: 'KNOWS' },
]);
```

#### `db.getEdges(collection, options?)`

Query edges, optionally filtered by label.

```typescript
const edges = await db.getEdges('social', { label: 'FOLLOWS' });
```

#### `db.removeEdge(collection, edgeId)`

Remove an edge by id; `true` if it was removed, `false` if it did not exist.
`edgeId` is a `GraphNodeId` (`number | string`): pass back the `id` an edge
read returned as is. A derived edge id is hashed and routinely above
`Number.MAX_SAFE_INTEGER`, so it arrives as a decimal string — converting it to
a `number` would round it to another id.

```typescript
const [edge] = await db.getEdges('social', { label: 'FOLLOWS' });
const removed = await db.removeEdge('social', edge.id); // e.g. '9007199254740993'
```

#### `db.traverseGraph(collection, request)`

Traverse the graph using BFS or DFS from a source node.

```typescript
const result = await db.traverseGraph('social', {
  source: 100,
  strategy: 'bfs',
  maxDepth: 3,
  limit: 100,
  relTypes: ['FOLLOWS', 'KNOWS']
});

for (const node of result.results) {
  console.log(`Node ${node.targetId} at depth ${node.depth}`);
}
```

A traversal has no cursor: `result.hasMore` is `true` when it stopped at
`limit`, and a larger `limit` reaches further.

#### `db.getNodeDegree(collection, nodeId)`

Get the in-degree and out-degree of a node. `nodeId` is a number or the
decimal string `listNodes` returns, so a node above 2^53-1 keeps its exact id.
A node with no edge reads `0`/`0`; an answer that carries no count is a
`VelesDBError` with code `INVALID_RESPONSE`, never a silent `0`/`0`.

```typescript
const degree = await db.getNodeDegree('social', 100);
console.log(`In: ${degree.inDegree}, Out: ${degree.outDegree}`);
```

#### `db.traverseParallel(collection, request)`

BFS traversal from several source nodes at once: the nearest nodes first, whatever
their source. A node near two sources is a result for each.

```typescript
const result = await db.traverseParallel('social', {
  sources: [100, 200, 300],
  maxDepth: 3,
  limit: 50,
  relTypes: ['FOLLOWS']
});

for (const node of result.results) {
  console.log(`Node ${node.targetId} at depth ${node.depth}`);
}
```

A traversal that goes past a guard-rail of the server (depth, nodes reached,
time) is refused with `VELES-027`.

A traversal has no cursor: `result.hasMore` is `true` when it stopped at
`limit`, and a larger `limit` reaches further.

#### `db.streamTraverse(collection, request)`

Stream a graph traversal over SSE (`GET .../graph/traverse/stream`) as an
async iterable of `TraverseStreamEvent` — `node` (one per visited node, with
`depth` and `path`), `stats` (progress), `done` (totals), and `error`.
**REST backend only** (the WASM backend throws `NOT_SUPPORTED`). The client
`timeout` bounds the wait for the response, then each wait for the next
event, not the length of the stream; a stream silent for longer fails with
`ConnectionError('Request timeout')`. The server ends every stream with a
`done` event, or `error` when the traversal fails: a stream that ends without
either (a proxy's page, an empty body, a cut connection) throws
`INVALID_RESPONSE` after the events it did carry.

```typescript
for await (const event of db.streamTraverse('social', {
  startNode: 100,
  algorithm: 'bfs',
  maxDepth: 3,
  limit: 100,
  relationshipTypes: ['FOLLOWS'],
})) {
  if (event.type === 'node') console.log(event.id, 'at depth', event.depth);
  if (event.type === 'done') console.log('visited', event.totalNodes);
}
```

#### `db.relate(collection, request)`

Create a typed relation edge between two existing points. Returns the
allocated edge ID (`RelateResponse = { edgeId: number | string }`). Point and
edge IDs are `number | string` — IDs above `Number.MAX_SAFE_INTEGER` travel as
decimal strings to avoid u64 precision loss. **REST backend only** (the WASM
backend throws `NOT_SUPPORTED`).

```typescript
const { edgeId } = await db.relate('social', {
  source: 100,
  target: 200,
  relType: 'FOLLOWS',
  properties: { since: '2024-01-01' }  // optional, defaults to {}
});
```

#### `db.unrelate(collection, edgeId)`

Remove a relation edge by its ID. Returns `true` if the edge was removed,
`false` if it did not exist. **REST backend only.**

```typescript
const removed = await db.unrelate('social', edgeId);
```

#### `db.getRelations(collection, pointId)`

List the outgoing relation edges of a point. Returns
`RelationsResponse = { edges: RelationEdge[]; count: number }` where each edge
carries `{ id, source, target, relType, properties? }`. **REST backend only.**

```typescript
const { edges, count } = await db.getRelations('social', 100);
for (const edge of edges) {
  console.log(`${edge.source} -[${edge.relType}]-> ${edge.target}`);
}
```

#### `db.setTtlDurable(collection, pointId, ttlSeconds)`

Durably set (or refresh) the time-to-live of a point, in **seconds**. The
expiry is persisted server-side (reserved `_veles_expires_at` payload field),
so it survives a restart. `ttlSeconds` must be a non-negative number.
**REST backend only.**

```typescript
await db.setTtlDurable('social', 100, 3600); // expire point 100 in 1 hour
```

---

### Property Indexes

Create secondary indexes for fast lookups on payload fields.

#### `db.createIndex(collection, options)`

```typescript
// Hash index for O(1) equality lookups
await db.createIndex('users', { label: 'Person', property: 'email' });

// Range index for O(log n) range queries
await db.createIndex('events', {
  label: 'Event',
  property: 'timestamp',
  indexType: 'range'
});
```

#### `db.listIndexes(collection)`

```typescript
const indexes = await db.listIndexes('users');
// [{ label, property, indexType, cardinality, memoryBytes }, ...]
```

#### `db.hasIndex(collection, label, property)`

Returns `true` if the specified index exists.

#### `db.dropIndex(collection, label, property)`

Drop an index. Returns `true` if the index existed and was removed — the
server answers `{ message, label, property }` and that answer is read — and
`false` if no such index exists; a missing collection throws
`CollectionNotFoundError`, and a success without that answer throws
`INVALID_RESPONSE`.

---

### Product Quantization

#### `db.trainPq(collection, options?)`

Train Product Quantization on a collection for further memory compression beyond SQ8. **REST backend only** -- delegates to velesdb-server; not available in the WASM backend.
Returns the `status` the server answers the `TRAIN QUANTIZER` statement with
(`'trained'`).

```typescript
const status = await db.trainPq('embeddings', {
  m: 8,       // number of subquantizers
  k: 256,     // centroids per subquantizer
  opq: true   // enable Optimized PQ
}); // 'trained'
```

---

### Agent Memory API

The Agent Memory API provides three memory types for AI agents, built on top of
VelesDB's vector storage. In the TypeScript/JavaScript SDK it is accessed **over
REST** against a running `velesdb-server` (the Python and Rust bindings use the
embedded engine instead).

> **You must create the collection first.** The TS facade does **not**
> auto-create a collection for you. Create it with the dimension that matches
> your embedding model and the metric you want (`'cosine'` is the usual choice
> for normalized text embeddings), then call `storeFact` / `recordEvent` /
> `learnProcedure` against that same collection name.

> **Embeddings are caller-supplied.** There is no auto-embedding: every
> `embedding` you pass must come from your own embedding model (see
> [Embedding helper](#embedding-helper)) and its length must equal the
> collection dimension.

```typescript
import { VelesDB } from '@wiscale/velesdb-sdk';

const db = new VelesDB({ backend: 'rest', url: 'http://localhost:8080' });
await db.init();

// 1. Create the backing collection FIRST (nothing auto-creates it).
//    The dimension must match your embedding model; cosine is typical.
await db.createCollection('knowledge', { dimension: 384, metric: 'cosine' });

// 2. Open the agent-memory facade.
const memory = db.agentMemory({ dimension: 384 });

// 3. Store and recall (embedding is your own model's output, length 384).
await memory.storeFact('knowledge', {
  id: 1,
  text: 'VelesDB uses HNSW for vector indexing',
  embedding: factEmbedding,
});
const facts = await memory.searchFacts('knowledge', queryEmbedding, 5);
```

Each similarity-recall method (`searchFacts`, `recallEvents`,
`recallProcedures`) returns `SearchResult[]`:

```typescript
// SearchResult = { id: number; score: number; payload?: Record<string, unknown> }
```

The temporal-recall methods (`recallRecent`, `recallOlderThan`) return
`EpisodicRecord[]` instead — see [Episodic Memory](#episodic-memory-events-and-experiences).

Every recall selects its memory type on the server with a core filter on the
reserved `_memory_type` key (`f.eq('_memory_type', 'semantic')`, and so on);
`recallRecent` / `recallOlderThan` add the timestamp bound to that filter
(`timestamp > since`, `timestamp < before`: both exclusive, as in core), so
the server returns only the window asked for.

- `score` is the cosine similarity in `[0, 1]` (for a `cosine` collection);
  higher means more similar.
- `payload` carries the stored fields (`content` for semantic text,
  `event_type` / `timestamp` for episodic, `name` / `steps` for procedural,
  plus your metadata). The reserved payload keys `_memory_type` / `content` /
  `event_type` / `timestamp` / `name` / `steps` always take precedence over
  caller `metadata`/`data` of the same name, so they cannot be clobbered.
  Note: the `SemanticEntry.text` input field is stored as `content` in the
  payload — `result.payload?.content` is the fact text on recall.

#### Semantic Memory (facts and knowledge)

```typescript
// Store a fact (id is caller-assigned; reusing an id upserts)
await memory.storeFact('knowledge', {
  id: 1,
  text: 'VelesDB uses HNSW for vector indexing',
  embedding: factEmbedding,
  metadata: { source: 'docs', confidence: 0.95 }
});

// Recall similar facts
const facts = await memory.searchFacts('knowledge', queryEmbedding, 5);
```

#### Episodic Memory (events and experiences)

```typescript
// Record an event — returns the generated point id
const eventId = await memory.recordEvent('events', {
  eventType: 'user_query',
  data: { query: 'How does HNSW work?', response: '...' },
  embedding: eventEmbedding,
});

// Recall similar events
const events = await memory.recallEvents('events', queryEmbedding, 5);

// Temporal recall — no embedding needed, most-recent-first.
// recallRecent(collection, since?): events with timestamp > since
// (exclusive, unix-seconds, as core's episodic.recent);
// recallOlderThan(collection, before): strictly older.
const nowSecs = Math.floor(Date.now() / 1000);
const allRecent = await memory.recallRecent('events');
const lastHour = await memory.recallRecent('events', nowSecs - 3600);
const stale = await memory.recallOlderThan('events', nowSecs - 86_400);

// Both return EpisodicRecord[]:
// { id: string; timestamp: number; payload: Record<string, unknown> }
```

#### Procedural Memory (learned patterns)

```typescript
// Store a procedure — embedding is required so the pattern is recallable,
// and the generated point id is returned
const procId = await memory.learnProcedure('procedures', {
  name: 'deploy-to-prod',
  steps: ['Run tests', 'Build artifacts', 'Push to registry', 'Deploy'],
  embedding: procedureEmbedding,
  metadata: { lastUsed: Date.now() }
});

// Find matching procedures
const procs = await memory.recallProcedures('procedures', queryEmbedding, 3);
```

#### Deleting memories

```typescript
// Works for facts, events, and procedures — returns true if a point was removed
await memory.deleteMemory('procedures', procId);
```

> **`dimension` is advisory.** `db.agentMemory({ dimension })` records a hint you
> can read back via `memory.dimension`, but it does **not** create or size any
> collection — the collection's own dimension (set at `createCollection`)
> governs storage and search, and your embeddings must match it.

> **TTL & snapshots.** Durable per-point TTL (in **seconds**) **is** available
> from this SDK: memory entries are regular points, so
> [`db.setTtlDurable(collection, pointId, ttlSeconds)`](#dbsetttldurablecollection-pointid-ttlseconds)
> expires a fact/event/procedure durably over REST. The subsystem-namespaced
> TTL helpers (`set_semantic_ttl`, `store_with_ttl`, `auto_expire`) and
> versioned snapshots remain embedded-only (Rust **and** Python bindings) and
> are not exposed over REST. See the API-availability table in the
> [Agent Memory guide](../../docs/guides/AGENT_MEMORY.md#api-availability-by-binding).

---

## Error Handling

All error classes extend `VelesDBError` and include a `code` property for programmatic handling.

```typescript
import {
  VelesDBError,
  ValidationError,
  ConnectionError,
  NotFoundError,
  BackpressureError
} from '@wiscale/velesdb-sdk';

try {
  await db.search('nonexistent', queryVector);
} catch (error) {
  if (error instanceof NotFoundError) {
    console.log('Collection not found');
  } else if (error instanceof ValidationError) {
    console.log('Invalid input:', error.message);
  } else if (error instanceof ConnectionError) {
    console.log('Server unreachable:', error.message);
  } else if (error instanceof BackpressureError) {
    console.log('Server overloaded, retry later');
  }
}
```

An error core defines carries its `VELES-XXX` code and has a class of its own,
exported from the package root. Three of them say that the collection is not
where the call expects it, or is held, the first two with `409` over REST and
the third with `503`:

- `CollectionUnopenableError` (`VELES-039`): a create or a delete is refused,
  because what is on disk under the name cannot be opened, is no collection, or
  is another collection's.
  The message names the directory and what to do. Repeating the call without
  doing it gives the same error.
- `CollectionDroppedError` (`VELES-040`): the collection was deleted while the
  write was on its way, and nothing was written. If it was created again under
  the name, a new call writes to that one.
- `CollectionInUseError` (`VELES-041`): the collection's directory is open in
  another process. The call succeeds once that process closes it.

```typescript
import { CollectionDroppedError, CollectionUnopenableError } from '@wiscale/velesdb-sdk';

try {
  await db.createCollection('documents', { dimension: 3, metric: 'cosine' });
  await db.upsert('documents', { id: 1, vector: [0.1, 0.2, 0.3] });
} catch (error) {
  if (error instanceof CollectionUnopenableError) {
    console.error('Not created:', error.message);
  } else if (error instanceof CollectionDroppedError) {
    console.error('Deleted by another client before the write');
  } else {
    throw error;
  }
}
```

**An answer that is not one** (REST backend): every method that returns what
the server answered reads each field it returns (every field its return type
declares required, nested ones included) with the type it has on the wire.
When the body lacks one — the `results` of a search or a query, the `edges`
of a graph read, a count, `is_empty`, a field of a stats, configuration,
diagnostics or maintenance answer, a `streamTraverse` event, the `done`
event that ends the stream — the call throws a `VelesDBError` with
`error.code === 'INVALID_RESPONSE'` naming the field. An empty body, a proxy's
error page or a renamed field is never read as `0`, `[]`, "empty" or "done";
`init()` does not take such a body for a VelesDB server (`ConnectionError`).
Optional fields, and the items of a returned list, are passed as the server
wrote them. Methods that return nothing read from a body (`void`, a boolean
read from the status such as `delete`, or the id the SDK chose for the point
it wrote) need none.

## Exports

Everything is importable from the package root:

```typescript
import {
  // Client
  VelesDB,
  AgentMemoryClient,

  // Embedding helper
  OpenAIEmbedder,
  type Embedder,
  type OpenAIEmbedderOptions,

  // Backends (advanced: use VelesDB client instead)
  WasmBackend,
  RestBackend,

  // Query builder
  VelesQLBuilder,
  velesql,
  type RelDirection,
  type RelOptions,
  type NearVectorOptions,
  type FusionOptions,

  // Error classes
  VelesDBError,
  ValidationError,
  ConnectionError,
  NotFoundError,
  BackpressureError,

  // Types (selected)
  type VelesDBConfig,
  type CollectionConfig,
  type VectorDocument,
  type SearchOptions,
  type SearchQuality,
  type SearchFusionOptions,
  type BatchSearchItem,
  type HybridSearchOptions,
  type SearchResult,
  type TextSearchResult,
  type SparseVector,
  type MultiQuerySearchOptions,
  type GraphEdge,
  type AddEdgeRequest,
  type AddEdgesBatchResponse,
  type TraverseRequest,
  type TraverseResponse,
  type StreamTraverseRequest,
  type TraverseStreamEvent,
  type RelateRequest,
  type RelateResponse,
  type RelationsResponse,
  type QueryApiResponse,
  type QueryResponseMeta,
  type ExplainResponse,
  type CollectionStatsResponse,
  type IndexStatsDetail,
  type HealthStatus,
  type VacuumResult,
  type CompactResult,
  type ReorderResult,
  type CollectionDiagnostics,
  type IVelesDBMaintenanceBackend,
  type AgentMemoryConfig,
  type SemanticEntry,
  type EpisodicEvent,
  type EpisodicRecord,
  type ProceduralPattern,
} from '@wiscale/velesdb-sdk';
```

## Performance Tips

1. **Use `upsertBatch()`** instead of repeated `upsert()` calls
2. **Reuse `Float32Array`** buffers for query vectors when possible
3. **Use WASM backend** for browser apps (zero network latency)
4. **Use `searchIds()`** when you only need IDs and scores (skips payload transfer)
5. **Use `streamInsert()`** for high-throughput ingestion with backpressure handling
6. **Pre-initialize** the client at app startup (`await db.init()`)
7. **Tune HNSW** with `hnsw: { m: 16, efConstruction: 200 }` for higher recall (REST backend; WASM builds no HNSW graph)

## License

Licensed under the [VelesDB Core License 1.0](./LICENSE) (source-available). The SDK bundles the VelesDB WASM engine and is governed by the Core License.

VelesDB Core and Server are licensed under VelesDB Core License 1.0 (source-available).
