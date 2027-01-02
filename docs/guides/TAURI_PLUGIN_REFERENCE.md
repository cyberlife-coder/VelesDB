# Tauri plugin — command, event and permission reference

*Last updated: 2026-07-25 · Applies to: velesdb-core 8.2.0*

Complete surface of [`tauri-plugin-velesdb`](../../crates/tauri-plugin-velesdb/README.md):
every IPC command, every event, the permission model, and the storage/metric
tables. For runnable snippets see the
[recipes guide](./TAURI_PLUGIN_RECIPES.md).

Every command is invoked as `plugin:velesdb|<command>` and takes a single
`request` argument, except:

- `name` (a collection name): `delete_collection`, `get_collection`,
  `is_empty`, `flush`, `compact_storage`, `get_guardrails`;
- `limits` (the full `GuardrailLimits`): `update_guardrails`;
- `data` (snapshot bytes as a number array): `semantic_deserialize`,
  `episodic_deserialize`, `procedural_deserialize`;
- no argument: `list_collections`, `semantic_dimension`, `semantic_serialize`,
  `episodic_serialize`, `procedural_serialize`, `procedural_list_all`,
  `memory_auto_expire`, `memory_snapshot`, `memory_load_latest_snapshot`,
  `memory_list_snapshot_versions`.

All request and response fields are **camelCase** on the JavaScript side; the
Rust DTOs use `#[serde(rename_all = "camelCase")]`. The typed wrapper
[`guest-js/index.ts`](../../crates/tauri-plugin-velesdb/guest-js/index.ts)
exports one function per command (`compact_storage` → `compactStorage`).

The authoritative list lives in `crates/tauri-plugin-velesdb/build.rs`
(`COMMANDS`), and tests in `src/commands_tests.rs` fail the build if
`build.rs`, the `invoke_handler` registration in `src/lib.rs`,
`permissions/default.toml` and the `guest-js/index.ts` bindings ever drift
apart.

---

## Collections and points

| Command | Description |
|---------|-------------|
| `create_collection` | Create a vector collection |
| `create_metadata_collection` | Create a metadata-only collection (no vectors) |
| `create_graph_collection` | Create a graph collection (schema or schemaless) |
| `delete_collection` | Delete a collection and all its data |
| `list_collections` | List all collections with metadata |
| `get_collection` | Get info about a specific collection |
| `is_empty` | Check whether a collection has no points |
| `flush` | Flush pending writes to disk |
| `compact_storage` | Compact on-disk storage |
| `update_guardrails` | Update runtime guardrail limits |
| `get_guardrails` | Read the current guardrail limits |
| `scroll_collection` | Paginate through a collection |
| `upsert` | Insert or update vectors with payloads |
| `upsert_metadata` | Insert or update metadata-only points; on a graph collection, write node payloads (a node keeps the embedding it has, unless the graph stores embeddings and the point carries a `vector`, which replaces it); on a vector collection, replace the payloads of stored points (an id without a vector is refused, `VELES-016`; a point sent with a `vector` is refused, `VELES-014`) |
| `get_points` | Retrieve points by IDs |
| `delete_points` | Delete points by IDs |

Point ids follow REST too. Every point id a command returns — a search hit's
`id`, `IdScoreOutput.id`, `PointOutput.id`, `HybridResult.nodeId`,
`scroll_collection`'s `nextCursor`, and the `id` of every agent-memory result
— is a decimal string, exact past 2^53 where a JavaScript number rounds. Every
point id a command takes (`upsert` / `upsert_metadata` / `sparse_upsert`
points, `get_points` / `delete_points` `ids`, the `scroll_collection`
`cursor`, the agent-memory `id` / `eventId` / `procedureId`) is a decimal
string or a number.

A point to write takes its sparse vectors under `sparseVector` (the default
index) or `sparseVectors` (by index name). `get_points` and
`scroll_collection` return them under `sparseVectors`, so a point that was
read can be upserted as it is. `upsert` replaces the whole point: the sparse
vectors it does not carry are removed. `upsert_metadata` on a vector
collection writes payloads only, and refuses them (`VELES-014`).

## Search

| Command | Description |
|---------|-------------|
| `search` | Vector similarity search |
| `search_ids` | Vector search returning IDs + scores only (no payload hydration) |
| `batch_search` | Parallel batch vector search (multiple queries) |
| `text_search` | BM25 full-text search |
| `hybrid_search` | Combined vector + text search with RRF fusion |
| `multi_query_search` | Multi-query fusion search (RRF / weighted / average / maximum / relative score) |
| `query` | Execute any VelesQL statement, DDL and DML included |
| `read_query` | Execute a VelesQL statement that changes nothing (SELECT, MATCH, SELECT EDGES, SHOW, DESCRIBE, EXPLAIN); any other is refused with VELES-010 before it runs |
| `sparse_search` | Sparse-only search (inverted index) |
| `hybrid_sparse_search` | Hybrid dense + sparse search |
| `sparse_upsert` | Another name of `upsert`, which stores the sparse vectors of its points too |
| `train_pq` | Train product quantization on a collection |

## Knowledge graph

| Command | Description |
|---------|-------------|
| `add_edge` | Add one directed edge |
| `add_edges_batch` | Add several edges in one call |
| `get_edges` | Query edges by label / source / target |
| `traverse_graph` | BFS or DFS traversal from one node |
| `traverse_graph_parallel` | BFS from several sources, nearest nodes first |
| `get_node_degree` | In-degree and out-degree of a node |

Graph ids follow REST's graph endpoints. Every node or edge id a command
returns (`EdgeOutput.id` / `source` / `target`, `TraversalOutput.targetId` and
`path`, `NodeDegreeOutput.nodeId`) is a decimal string, because a derived edge id is
routinely above 2^53 and a JavaScript number would round it. Every id a
command takes is a decimal string or a number, so an id read back from a result
can be passed in as is.

## Secondary indexes

| Command | Description |
|---------|-------------|
| `create_index` | Create a secondary metadata index for faster filtered search |
| `drop_index` | Drop a secondary metadata index (returns `true` if one was removed) |
| `list_indexes` | List indexes on a collection |

## Agent memory

Semantic, episodic and procedural memory, plus TTL, eviction and snapshot
versioning. See the [Agent Memory guide](./AGENT_MEMORY.md) for the concepts.

| Family | Commands |
|--------|----------|
| Semantic | `semantic_store`, `semantic_store_with_ttl`, `semantic_query`, `semantic_delete`, `semantic_dimension`, `semantic_serialize`, `semantic_deserialize` |
| Episodic | `episodic_record`, `episodic_recent`, `episodic_recall_similar`, `episodic_older_than`, `episodic_delete`, `episodic_serialize`, `episodic_deserialize` |
| Procedural | `procedural_learn`, `procedural_recall`, `procedural_reinforce`, `procedural_list_all`, `procedural_delete`, `procedural_serialize`, `procedural_deserialize` |
| Lifecycle | `memory_set_ttl`, `memory_auto_expire`, `memory_evict_low_confidence`, `memory_snapshot`, `memory_load_latest_snapshot`, `memory_load_snapshot_version`, `memory_list_snapshot_versions` |
| VelesQL parity | `memory_query_semantic`, `memory_query_episodic`, `memory_query_procedural` |

## Persistence-only commands

Registered only when the `persistence` feature is on — it is part of the
crate's `default` feature set, so these are available unless you opted out with
`default-features = false`.

| Command | Description |
|---------|-------------|
| `stream_insert` | Streaming bulk insert |
| `enable_streaming` | Enable the streaming insert path on a collection |

---

## Events

The plugin installs a `DatabaseObserver` when the database opens, so
create/delete events fire wherever the change originates — a direct command or
VelesQL DDL routed through `query`.

| Event | Payload | Emitted by |
|-------|---------|------------|
| `velesdb://collection-created` | `{ collection, operation: "created" }` | any collection creation, via the observer |
| `velesdb://collection-deleted` | `{ collection, operation: "deleted" }` | any collection deletion, via the observer |
| `velesdb://collection-updated` | `{ collection, operation, count }` | every write and delete, via the observer (commands, `VelesQL` DML through `query`, the streaming drain, agent memory); `enable_streaming` |
| `velesdb://operation-progress` | `{ operationId, progress, total, processed, message? }` | **nothing yet** — see below |
| `velesdb://operation-complete` | `{ operationId, success, error?, durationMs? }` | **nothing yet** — see below |

`operation` on `collection-updated` is `"upsert"` for any completed write and
`"delete"` for any completed delete — core reports both, whatever surface made
them, so `count` is the number of points the write or delete carried —, or
`"enable_streaming"` (count 0) when streaming is switched on. A streamed point
is reported when the drain stores it, not when `stream_insert` queues it.

> The progress and complete payload types and their emit helpers exist in
> `src/events.rs`, but no command calls `emit_progress` / `emit_complete`
> today. Listening for those two events is harmless and currently silent — do
> not build a progress bar on them yet.

---

## Permissions

Tauri 2 denies every plugin command unless a capability grants it. Grant the
whole plugin:

```json
{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "velesdb",
  "description": "Lets the frontend call VelesDB plugin commands",
  "windows": ["main"],
  "permissions": ["velesdb:default"]
}
```

A window that must only read gets one of the two bundled read sets, which a
test keeps free of any command that writes:

- `velesdb:read-only` — listing, point reads, every search, graph reads, and
  VelesQL through `read_query` (`readQuery` in guest-js). It does **not**
  grant `query`, which runs DDL and DML. Its memory reads (`semantic_query`,
  `episodic_recent`, `procedural_recall`) create nothing: on a database that
  holds no agent memory yet they return an empty list.
- `velesdb:search-only` — dense, ids, text and hybrid search.

```json
{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "velesdb-readonly",
  "description": "Reads and searches, no writes",
  "windows": ["viewer"],
  "permissions": ["velesdb:read-only"]
}
```

Or grant commands one by one — every command has an `allow-<command>` (and a
matching `deny-<command>`) permission, generated at build time by `build.rs`:

```json
{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "velesdb-search",
  "description": "Search one collection kind, no writes",
  "windows": ["main"],
  "permissions": ["velesdb:allow-search", "velesdb:allow-read-query"]
}
```

The generated permission set is documented in
`crates/tauri-plugin-velesdb/permissions/autogenerated/reference.md`, and the
default bundle is declared in
`crates/tauri-plugin-velesdb/permissions/default.toml`.

---

## Storage modes

Passed as `storageMode` on `create_collection`.

| Mode | Compression | Best for |
|------|-------------|----------|
| `full` | 1x (f32) | Maximum accuracy (default) |
| `sq8` | 4x | Good accuracy / memory balance |
| `binary` | 32x (1 bit per dimension) | Edge / IoT, massive scale |
| `pq` | Variable | Product quantization, ultra-compact |
| `rabitq` | Variable | RaBitQ binary quantization with rescoring |

See the [quantization guide](./QUANTIZATION.md) for the trade-offs.

## Distance metrics

Passed as `metric` on `create_collection`.

| Metric | Score semantics | Best for |
|--------|-----------------|----------|
| `cosine` | Higher is more similar (1.0 = identical) | Text embeddings (default) |
| `euclidean` | Lower is more similar | Spatial / geographic data |
| `dot` | Higher is more similar | Pre-normalized vectors, max inner product |
| `hamming` | Bit distance | Binary vectors |
| `jaccard` | Set similarity | Set / token overlap |

## Search quality

`search` and `search_ids` accept an optional `quality` string: `fast`,
`balanced`, `accurate`, `perfect`, `auto`, `custom:<ef>` or
`adaptive:<min_ef>:<max_ef>`, each ef in 16–4096 (#2275); any other value is
refused, as the server refuses it. It is honoured
only on the persistence path, where it applies together with a `filter` too
(core's `search_dense` runs a filtered search at the requested quality). See the
[search modes guide](./SEARCH_MODES.md).

`semantic_query` takes the same optional `quality` string, parsed by the same
core parser, and runs that one agent-memory query at it
(`SemanticMemory::query_with_quality`); an unusable mode is refused as
`VELES-009` and an absent one keeps the memory collection's own quality.

---

## Engine configuration

`Builder::with_config` takes a `velesdb_core::config::VelesConfig` value;
`Builder::with_config_path` loads one from a TOML file and fails fast — a
missing, unparsable or invalid file raises `Error::ConfigLoad`, never a silent
fallback to defaults.

Only the engine sections are read (`[search]`, `[hnsw]`, `[storage]`,
`[limits]`, `[quantization]`); any other top-level table — for
instance a `[server]` section owned by `velesdb-server` in a shared config file
— is ignored rather than rejected. `VELESDB_*` environment variables still
layer on top of the filtered file. Field-by-field reference: the
[configuration guide](./CONFIGURATION.md).

---

## Latency

No benchmark in this repository measures the plugin, so this page states no
latency for it; the figures its README used to carry were never reproduced
here. The engine's measured numbers, each with its machine and date, live in
[BENCHMARKS.md](../BENCHMARKS.md) and the [tuning guide](./TUNING_GUIDE.md); a
plugin call adds Tauri's IPC to them.

---

## Error codes

Commands reject with `{ message, code, recoverable }`. `code` is velesdb-core's
`VELES-###` taxonomy, whether core or the plugin detected the condition, and
`recoverable` is core's `Error::is_recoverable` for it, so a retry policy needs no
string matching.

| Code | Raised by |
|------|-----------|
| `VELES-001` | Collection already exists |
| `VELES-002` | Collection not found |
| `VELES-003` | Agent-memory entry not found |
| `VELES-004` | Embedding or vector dimension differs from the stored dimension |
| `VELES-009` | Bad quality mode, bad metric or fusion, config load failure |
| `VELES-010` | VelesQL parse error; a `MATCH` with no `collection` |
| `VELES-011` | I/O error |
| `VELES-012` | Payload could not be (de)serialized |
| `VELES-014` | A vector written where none is stored: to a metadata collection, to a graph created without `dimension`, or with `upsert_metadata` to a vector collection |
| `VELES-015` | A vector search on a collection that stores no vectors |
| `VELES-016` | A new point without a vector on a vector collection |
| `VELES-018` | A graph command aimed at a vector or metadata collection |
| `VELES-038` | A VelesQL `$name` parameter unbound in `params`, or bound to a value its position cannot take |
| `TASK_JOIN` | The plugin's blocking task panicked or was cancelled (`recoverable: false`); the one code core has no equivalent for |

Every other `VELES-###` code is forwarded verbatim from velesdb-core.

---

[Back to the guides index](./README.md) ·
[Plugin README](../../crates/tauri-plugin-velesdb/README.md) ·
[Recipes](./TAURI_PLUGIN_RECIPES.md)
