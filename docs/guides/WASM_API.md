# VelesDB WASM — JavaScript API guide

Companion to [`crates/velesdb-wasm/README.md`](../../crates/velesdb-wasm/README.md).
This guide covers the full JavaScript surface exposed by `@wiscale/velesdb-wasm`:
`VectorStore`, `GraphStore`, `MemoryService`, `SemanticMemory`, `SparseIndex`,
and `WasmDatabase`.

The authoritative, always-current signature list is the TypeScript declaration
file shipped inside the package itself:
`node_modules/@wiscale/velesdb-wasm/velesdb_wasm.d.ts`. This guide explains
behaviour and marshalling rules, it does not duplicate every signature.

## Loading the module

The npm package is a `wasm-pack --target web` build: an ES module with a
**default export** that must be awaited before any class is constructed.

```javascript
import init, { VectorStore } from '@wiscale/velesdb-wasm';

await init();               // fetches velesdb_wasm_bg.wasm next to the JS file
const store = new VectorStore(3, 'cosine');
```

In a non-browser runtime (Node, a test harness) there is no `fetch` for
`file://` URLs, so pass the bytes explicitly:

```javascript
import fs from 'node:fs';
import init, { VectorStore } from '@wiscale/velesdb-wasm';

await init({
  module_or_path: fs.readFileSync(
    './node_modules/@wiscale/velesdb-wasm/velesdb_wasm_bg.wasm',
  ),
});
```

## Type marshalling: BigInt in, decimal string out

This asymmetry is the single most common source of confusion, and it is a
consequence of two different boundaries:

| Direction | Representation | Why |
|---|---|---|
| Ids **passed in** (`insert`, `get`, `remove`, `GraphNode`, …) | `BigInt` (`1n`) | `wasm-bindgen` maps a Rust `u64` parameter to a JS `BigInt`. |
| **Point** ids **returned** by a search or a read: `search`, `search_with_quality`, `similarity_search`, `multi_query_search`, `batch_search` (`[[id, score], …]`), `search_with_filter`, `hybrid_search`, `text_search` and `get` (`id`), `search_sparse`, `sparse_search`, `SparseIndex.search` and `hybrid_search_fuse` (`doc_id`), `query` (`nodeId`), `SemanticMemory.query` (`id`), `GraphStore.bfs_traverse` / `dfs_traverse` (`[[nodeId, depth], …]`), `WasmDatabase.executeMatch` `bindings` | decimal **string** | As REST sends them (`SearchResultResponse.id`, `/match` `bindings`). Those results go through `serde-wasm-bindgen`'s `Serializer::json_compatible()`, which emits a bare `u64` as a JS number and throws on one above `Number.MAX_SAFE_INTEGER`; a JSON number past it is rounded by `JSON.parse`. Scores, depths and counts stay numbers. `hybrid_search_fuse` takes the ids back as strings, safe-integer numbers or `BigInt`s. |
| Point ids in **VelesQL rows** (`executeQuery` `rowsJson` / `dataJson`, a MATCH alias object, `executeMatch` `projected` `alias.id`, `SELECT EDGES` `source` / `target`) | plain `number` | Core's VelesQL row contract, shared with REST `/query` and the conformance fixture. |
| Ids returned by a **direct getter** (`ParsedQuery.limit`, `GraphStore.get_neighbors`, `GraphNode.id`) | `BigInt` / `BigUint64Array` | Direct `wasm-bindgen` return, no serde in between. |
| Memory-wedge ids (`MemoryService`) | decimal **string** | Chosen so ids survive `JSON.stringify` without precision loss. |
| **Edge** ids in JSON (`WasmDatabase.getEdges` — `id`, `source` and `target`, as REST's `EdgeResponse` —, `addEdge`'s return, `removeEdge`'s argument, `SELECT EDGES` `edge_id`, MATCH `r.id` / `_edge_bindings` / `_edge_paths`) | decimal **string** | A derived edge id is hashed and routinely above 2^53, which a JSON number would round. `addEdge` still takes `id`, `source` and `target` as numbers too. |
| Every id in `GraphNode.to_json` / `GraphEdge.to_json` and in `GraphPersistence` rows (`id`, `source`, `target`) | decimal **string** | The JSON form of those classes' `BigInt` ids; a JSON number made `to_json` and `save` throw above 2^53. Rows saved with numeric ids still load. |

```javascript
store.insert(1n, new Float32Array([1, 0, 0]));   // BigInt in
store.search(new Float32Array([1, 0, 0]), 2);    // => [["1", 1], ["3", 0.9938837289810181]]
                                                 //      ^ typeof "string"
store.insert(9007199254740993n, new Float32Array([0, 1, 0]));
store.get(9007199254740993n).id;                 // => "9007199254740993", exactly
```

`BigInt(id)` turns a returned id back into the form the inputs take. Before
this release a search returned point ids as plain numbers and threw on one
above `Number.MAX_SAFE_INTEGER` (2^53 − 1).

Every record returned as data (search results, `get`, `query`,
`GraphNode.to_json`, …) is a **plain object**, the shape `JSON.parse` would
give: payloads and properties read by property access and survive
`JSON.stringify`, and an absent value (a point stored without a payload) is
`null`. Before velesdb-wasm 8.0.0 the records carrying a payload or property
map were ES2015 `Map`s, on which `record.id` is `undefined` (#2332).

## VectorStore

### Construction

| Constructor | Purpose |
|---|---|
| `new VectorStore(dimension, metric)` | Default, full-precision store. |
| `VectorStore.new_with_mode(dimension, metric, mode)` | Store with a declared storage mode — `'full'`, `'sq8'`, `'binary'`, `'pq'` or `'rabitq'` (see [storage modes](#storage-modes-and-memory)). |
| `VectorStore.with_capacity(dimension, metric, capacity)` | Pre-allocates, avoids repeated reallocation during bulk load. |
| `VectorStore.new_metadata_only()` | Payload-only store, no vectors. |
| `VectorStore.validate_search_quality(quality)` | Checks a `quality` preset with the parser `search_with_quality` runs, without a store: throws its refusal, returns nothing otherwise. A metadata-only store refuses every vector search, so it cannot serve as a probe. |

`metric` is one of `cosine`, `euclidean` (alias `l2`), `dot`, `hamming`,
`jaccard`. An unknown metric throws immediately.

Read-only **properties** (not methods): `store.len`, `store.is_empty`,
`store.dimension`, `store.storage_mode`, `store.is_metadata_only`.
Everything else is a method call.

### Distance metrics

| Metric | Direction | Best for |
|---|---|---|
| `cosine` | higher is better | Text embeddings (BERT, GPT, sentence-transformers) |
| `euclidean` (`l2`) | lower is better | Image features, spatial data |
| `dot` | higher is better | Pre-normalized vectors |
| `hamming` | lower is better | Binary vectors, fingerprints |
| `jaccard` | higher is better | Set similarity, sparse vectors |

Sorting direction comes from `DistanceMetric::higher_is_better()` in
`velesdb-core` (`crates/velesdb-core/src/distance.rs`), so browser ranking is
identical to server ranking for the same metric.

### Insert paths

```javascript
// One vector at a time.
store.insert(1n, new Float32Array([0.1, 0.2, 0.3]));

// One vector plus a JSON payload (needed for filters and text search).
store.insert_with_payload(2n, new Float32Array([0.3, 0.4, 0.5]), {
  category: 'tech',
  title: 'Vector search in the browser',
});

// Batch of [id, vector] pairs — one boundary crossing instead of N.
store.insert_batch([
  [3n, [0.5, 0.6, 0.7]],
  [4n, [0.8, 0.9, 1.0]],
]);

// Flat raw-bulk: contiguous ids + row-major vectors, the cheapest path.
store.insertBatchRaw(
  new BigUint64Array([5n, 6n]),
  new Float32Array([0.1, 0.2, 0.3, 0.4, 0.5, 0.6]),
  3,
);

// Reserve ahead of a known load.
store.reserve(50000);
```

Inserting an id that already exists replaces the previous entry — `insert` and
`insert_batch` are upserts, not duplicates.

### Search family

| Method | Returns | Notes |
|---|---|---|
| `search(query, k)` | `[[id, score], …]` | Brute-force k-NN over every vector. |
| `search_with_quality(query, k, quality)` | `[[id, score], …]` | Accepts the Python/Server quality strings (`fast`, `balanced`, `accurate`, `perfect`, `autotune`, `custom:<ef>`, `adaptive:<min>:<max>`). **All modes return identical results in WASM** — there is no HNSW graph; the parameter exists for API parity, and is checked as the server checks it: each ef in 16–4096, or it throws (#2275). |
| `search_with_filter(query, k, filter)` | `[{id, score, payload}, …]` | Metadata-filtered search. |
| `text_search(query, k, field?)` | `[{id, score: null, payload}, …]` | Case-insensitive substring match over payload fields, in insertion order. It selects without ranking, so `score` is always `null`. |
| `hybrid_search(vector, textQuery, k, vectorWeight?)` | `[{id, score, payload}, …]` | Dense + text fusion: `vectorWeight × vector score + (1 − vectorWeight) × text match` (0 or 1), best first. `vectorWeight` defaults to 0.5 and is clamped to `0..1`; a `NaN` or infinite one throws `VELES-009`, as core's hybrid search does. Under a distance metric (`euclidean`, `hamming`) the vector score is the negated distance, so the blend stays higher-is-better and every row is kept; under a similarity metric a row whose blend is not above 0 is dropped. |
| `multi_query_search(vectors, numVectors, k, strategy, rrfK?, weights?)` | `[[id, score], …]` | Multi-query fusion (MQG). |
| `batch_search(vectors, numVectors, k)` | `[[[id, score], …], …]` | One result list per query vector. |
| `similarity_search(query, threshold, operator, k)` | `[[id, score], …]` | Threshold-based selection. |
| `search_sparse(indices, values, k)` | `[{doc_id, score}, …]` | Throws when no sparse index has been built (parity with core). |
| `sparse_search(indices, values, k)` | `[{doc_id, score}, …]` | Same kernel, but returns `[]` instead of throwing when empty. |
| `query(vector, k)` | `[{nodeId, vectorScore, graphScore, fusedScore, bindings, columnData}, …]` | Multi-model result shape. |

Before any scoring, as core does for a collection, a vector search throws when
the store is metadata-only (`VELES-015`), when the query's length differs from
`store.dimension` (`VELES-004`, naming both lengths), or when a component is
`NaN` or infinite (`VELES-005`). Every insert refuses a non-finite component
too.

### Filter format

`search_with_filter` takes a plain object with a single `condition` key:

```javascript
// Equality
store.search_with_filter(query, 5, {
  condition: { type: 'eq', field: 'category', value: 'tech' },
});

// Comparison — also: gte, lt, lte, neq
store.search_with_filter(query, 5, {
  condition: { type: 'gt', field: 'price', value: 100 },
});

// Logical composition — also: or, not
store.search_with_filter(query, 5, {
  condition: {
    type: 'and',
    conditions: [
      { type: 'eq', field: 'category', value: 'tech' },
      { type: 'gt', field: 'views', value: 1000 },
    ],
  },
});
```

The filter is velesdb-core's `Filter`, parsed and evaluated by core, so it
selects what REST selects for the same JSON, with every condition kind:
`eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `in`, `contains`, `is_null`,
`is_not_null`, `and`, `or`, `not`, `like`, `ilike`, `array_contains`,
`array_contains_any`, `array_contains_all`, `geo_distance`, `geo_bbox`. A
filter core cannot parse throws with core's message; that includes `null` and
a filter with no `condition` key, such as a flat `{ category: 'tech' }`
(`Invalid filter: missing field \`condition\``), which used to match every
point.

### Storage modes and memory

```javascript
const full = new VectorStore(768, 'cosine');                     // default
const sq8  = VectorStore.new_with_mode(768, 'cosine', 'sq8');

console.log(sq8.storage_mode);   // "sq8"
console.log(sq8.memory_usage()); // 3080 for one 768-D vector, as for "full"
```

Every storage mode — `full`, `sq8`, `binary`, `pq`, `rabitq` — returns the
same top-k, with the same scores, as a `velesdb-core` collection created with
that mode on the same data. Core keeps the f32 vectors in every mode and its
quantized paths re-rank their final top-k with exact f32 distances (its
`binary` behaves as `full`), so the browser store keeps the f32 vectors too and
scores them exactly; `get()` returns the inserted vector. The store searches by
brute force over every vector, so quantized codes would have no candidate set
to narrow, and it keeps none.

**Memory cost:** the mode is accepted, persisted and reported, but saves no
memory in the browser. `memory_usage()` is 8 bytes per id plus 4 bytes per
dimension in every mode — 3080 bytes for one 768-dimension vector. Earlier
builds (binary format v2) had `sq8`/`pq`/`rabitq` hold a per-vector
SQ8 encoding (784 bytes per 768-D vector) and `binary` packed sign bits (104
bytes), at the price of scoring a lossy reconstruction: different scores and
orderings than core under the same mode name, and `binary` scoring vectors of
`0`/`1`. Size the store for the f32 figure (the practical ceiling is about
100 K vectors; see the README's known limits).

`search_with_quality()` and `batch_search()` work in every mode.

## GraphStore — in-memory knowledge graph

```javascript
import init, { GraphStore, GraphNode, GraphEdge } from '@wiscale/velesdb-wasm';

await init();
const graph = new GraphStore();

const alice = new GraphNode(1n, 'Person');
alice.set_string_property('name', 'Alice');
const bob = new GraphNode(2n, 'Person');
bob.set_string_property('name', 'Bob');

graph.add_node(alice);
graph.add_node(bob);
graph.add_edge(new GraphEdge(1n, 1n, 2n, 'KNOWS')); // (edgeId, source, target, label)

console.log(graph.get_neighbors(1n));   // BigUint64Array(1) [ 2n ]
console.log(graph.node_count(), graph.edge_count()); // 2 1
```

Traversal and inspection: `get_outgoing`, `get_incoming`,
`get_outgoing_by_label`, `bfs_traverse(sourceId, maxDepth, limit)` and
`dfs_traverse(sourceId, maxDepth, limit)` (each `[[nodeId, depth], …]`, the
node id a decimal string, the depth a number), `get_nodes_by_label`,
`get_edges_by_label`, `get_all_node_ids`, `get_all_edge_ids`, `has_node`,
`has_edge`, `out_degree`, `in_degree`, `remove_node`, `remove_edge`, `clear`.

Node properties are typed at write time: `set_string_property`,
`set_number_property`, `set_bool_property`, and `set_vector` for an embedding.

## MemoryService — the agent-memory wedge

`MemoryService` is the browser build of the
[`velesdb-memory`](../../crates/velesdb-memory/README.md) wedge: a semantic
store plus a typed-link graph, so a fact reachable only through a relation
(not through vector similarity) still surfaces — that is what makes `why()`
able to return the evidence path behind a recall. It is **in-memory only**
under WASM: there is no filesystem, so nothing survives a page reload unless
you persist it yourself.

```javascript
import init, { MemoryService } from '@wiscale/velesdb-wasm';

await init();
const memory = new MemoryService(384);   // embedding dimension

const { id: pr, similar } = memory.remember('PR #42 swaps the mutex for parking_lot', [], null);
const { id: decision, similar: near } = memory.remember(
  'we chose parking_lot to avoid lock poisoning',
  [{ target: pr, relation: 'decided_in' }],
  null,
);
// remember resolves {id, similar} — similar lists the at-most-5 nearest
// pre-existing memories ({id, score} each); check it before wiring links.

memory.recall('lock poisoning', 5, null);
// => [ { id: "7771…", score: 0.5345…, content: "we chose parking_lot to avoid lock poisoning" },
//      { id: "5225…", score: 0,       content: "PR #42 swaps the mutex for parking_lot" } ]

const { nodes, edges, truncated } = memory.why('parking_lot', 2, null);
```

Historical surface, as enumerated from `MemoryService.prototype` in the
published 4.0.0 package:

| Group | Methods |
|---|---|
| Write | `remember(fact, links, metadata, ttlSeconds?)`, `relate(from, to, relation)`, `unrelate(from, to, relation)`, `forget(id)`, `rememberExtracted(text, metadata?, extractor?)` |
| Read | `recall(query, k?, filter)`, `recallWhere`, `recallFused`, `recallFusedDated`, `why(query, depth, filter)`, `entity(name)` |
| Context compiler | `compileContext`, `compileTranscript`, `contextSavings`, `explainCompilation`, `suggestBudget`, `retrieveContextSource` |
| Working context | `saveWorkingContext`, `loadWorkingContext`, `listWorkingContexts` |

Contract details:

- `entity(name)` answers a question ABOUT a named thing — a person, a place,
  an organisation — rather than about the sentences mentioning it. It returns
  `{found, id, name, attributes, relations, relationsIn, relationsTruncated,
  relationsInTruncated}`, each edge
  `{predicate, targetId, target}`. `relations` LEAVE the entity;
  `relationsIn` point AT it, and there `targetId`/`target` name the far end
  the edge comes FROM. Reading only the first makes the graph look half
  empty: it holds `camille --sister of--> theo`, so Theo's own outgoing edges
  never mention Camille. Each direction is budget-bounded, and its
  `*Truncated` flag says when the list is a PARTIAL view — a list holding
  exactly the cap is otherwise indistinguishable from a cut one.
- `rememberExtracted(text, metadata?, extractor?)` returns
  `{ids, skippedOverCap}` and is the WRITE side of `entity` — entity hubs are
  born only of extraction. `extractor` defaults to `"outline"`, the
  deterministic, network-free backend: it reads the structure the passage
  STATES, one directive per line (`edge: subject | predicate | object`,
  `attr: entity | key | json`, `fact: text | topic, topic`). It is the ONLY
  backend this bundle carries — a generative one would put a network call in
  the very bundle this binding exists to avoid — and any other name is
  refused by name rather than silently substituted. `skippedOverCap` counts
  facts dropped for exceeding the embeddable cap; a shorter `ids` on its own
  could not tell you that happened.
- `unrelate(from, to, relation)` removes a typed edge and returns
  `{found, removed}`. Idempotent: an edge that was not there reports
  `found: false` rather than throwing, so a cleanup can be replayed. Not to
  be confused with `WasmDatabase`'s graph `unrelate` — a different store.
- `loadWorkingContext` resolves `{found, working, other_sessions}` — the same
  envelope the MCP tool serves. **Breaking (`velesdb-memory` 0.12.0, relayed
  by the next `@wiscale/velesdb-wasm` release — the package is on the 4.x
  line and has no 0.12.0)**: it used to resolve the
  bare working context or `null`; read `.working` for that value, and
  `.other_sessions` (filled in on a hit too) to tell a genuine fresh start
  from a typo in `session` that missed a session which does exist.
- Ids are **decimal strings**.
- Every method is **synchronous** — no `Promise` to await.
- Failures throw a JS `Error` carrying a `.code` field: `INVALID_INPUT`,
  `NOT_FOUND`, or `INTERNAL`.
- `ttlSeconds` makes a fact expire; omit it for a permanent memory. `0` is
  refused (`INVALID_INPUT`): it reads as "expire now", not "never".
- Every count — `k`, `maxHops`, `ttlSeconds`, `fragmentIndex`,
  `reserveTokens`, and `recallFused`'s `hops` / `pool` — is a whole JS number
  in `0..=4294967295`, checked by the same validator as the Node binding; a
  fraction, a negative, `NaN` or `Infinity` throws `INVALID_INPUT` instead of
  being wrapped. `ttlSeconds` and `reserveTokens` also accept a `BigInt`, the
  type their earlier `u64` signature required.
- `metadata` marshals as a **plain JS object**, not an ES2015 `Map` — this is
  pinned by a regression test (`tests/memory_wedge_web.rs`).
- A fact larger than `velesdb_memory::limits::MAX_FACT_BYTES` is rejected with
  `INVALID_INPUT` before it reaches the store.

Most applications should prefer the higher-level `MemoryService` re-exported
from [`@wiscale/velesdb-sdk`](../../sdks/typescript), which wraps this class
with Promise-returning methods and the SDK's typed error hierarchy.

## SemanticMemory — legacy

`SemanticMemory` predates `MemoryService` and stores `(id, content, embedding)`
triples: `store`, `query`, `len`, `dimension`, `delete`, `remove` and `clear`.
`query(embedding, topK)` returns the `topK` nearest facts, best first, as
plain objects `{ id, score, content }` under cosine similarity, `id` a
decimal string.

```javascript
const sm = new SemanticMemory(4);
sm.store(1n, 'Paris is the capital of France', new Float32Array([1, 0, 0, 0]));
sm.query(new Float32Array([1, 0, 0, 0]), 2);
// [{ id: '1', score: 1, content: 'Paris is the capital of France' }]
```

Releases from 4.0.0 until this fix threw `Invalid search results` on every
`query()` call (it re-read the JavaScript search result as a JSON string).
New code should prefer `MemoryService` (above): it links facts, explains its
answers and expires them.

## SparseIndex and RRF fusion

```javascript
import init, { SparseIndex, hybrid_search_fuse } from '@wiscale/velesdb-wasm';

await init();
const index = new SparseIndex();

index.insert(1n, new Uint32Array([10, 20, 30]), new Float32Array([1.0, 0.5, 0.3]));
index.insert(2n, new Uint32Array([10, 40]),     new Float32Array([0.8, 1.2]));

index.search(new Uint32Array([10, 20]), new Float32Array([1.0, 1.0]), 5);
// => [ { doc_id: '1', score: 1.5 }, { doc_id: '2', score: 0.800000011920929 } ]

index.remove(1n);
// => true — doc 1's postings are deleted and it stops matching;
// re-inserting a doc_id replaces its vector rather than accumulating.

// Ids in: decimal strings (what every search returns), safe numbers or BigInts.
hybrid_search_fuse([['1', 0.9], ['2', 0.5]], [['2', 0.8], ['3', 0.4]], 60, 3);
// => [ { doc_id: '2', score: 0.0325… }, { doc_id: '1', score: 0.0163… }, { doc_id: '3', score: 0.0161… } ]
```

`hybrid_search_fuse(denseResults, sparseResults, rrfK, k)` delegates to
`velesdb_core::FusionStrategy::RRF`, so browser fusion reproduces core's
ranking exactly rather than re-deriving the formula.

## WasmDatabase — multi-collection handle

`WasmDatabase` groups several stores under names and is the only entry point
that runs VelesQL (`executeQuery`). See
[WASM_VELESQL.md](WASM_VELESQL.md) for the query surface.

| Method | Purpose |
|---|---|
| `create_collection(name, dimension, metric)` | Adds a vector collection. |
| `createMetadataCollection(name)` | Adds a payload-only collection (no `vector` column required). |
| `get_collection(name)` | Returns a `WasmCollectionHandle` (`insert`, `insertBatchRaw`, `search`, `remove`, and the `len` / `is_empty` / `dimension` properties). Each read — `search` and the three properties — asks a registered read-path observer first, and throws `VELES-037` when it denies. |
| `list_collections()` / `collection_count` | Introspection — `collection_count` is a property, not a call. |
| `delete_collection(name)` | Removes a collection. |
| `executeQuery(sql, paramsJson?)` | Runs VelesQL against a single collection. `paramsJson` is a **JSON string**, not an object; the result is a `QueryResult` with `kind`, `rowCount` and `rowsJson`. |

## Related

- [VelesDB WASM persistence and binary format](WASM_PERSISTENCE.md)
- [VelesQL in the browser](WASM_VELESQL.md)
- [Bundle size optimization](../wasm/bundle-optimization.md)
- Runnable examples: [`examples/wasm-browser-demo`](../../examples/wasm-browser-demo),
  [`examples/react-wasm-search`](../../examples/react-wasm-search)

---

Last updated: 2026-08-13 · Applies to: velesdb-core 8.2.0
