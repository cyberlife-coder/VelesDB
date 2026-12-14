# velesdb-common

Shared utilities for [VelesDB](https://github.com/cyberlife-coder/VelesDB) Python integrations.

> **This package is not a public API.** End users should install and import from
> [`langchain-velesdb`](https://pypi.org/project/langchain-velesdb/),
> [`llama-index-vector-stores-velesdb`](https://pypi.org/project/llama-index-vector-stores-velesdb/),
> or [`haystack-velesdb`](https://pypi.org/project/haystack-velesdb/)
> directly.

## What it provides

`velesdb-common` centralizes code shared by all three Python RAG framework integration packages:

- **Security validators** — input sanitization for collection names, dimensions, queries, URLs
- **ID generation** — deterministic hashing and sequential ID counters
- **Score direction** — whether a metric's score is a similarity or a distance, from core
- **Filter conditions** — comparison conditions that select the same points on every `velesdb` the floor admits
- **Graph helpers** — REST payload builders and native graph bindings
- **Memory formatting** — procedural memory result formatting

## Public Exports

The following symbols form the stable internal API consumed by `langchain-velesdb`,
`llama-index-vector-stores-velesdb`, and `haystack-velesdb`. They are not intended for
direct use by end users.

**Fusion**

| Export | Type | Description |
|--------|------|-------------|
| `build_fusion_strategy` | function | Converts a strategy name + params dict into the native `FusionStrategy` object |

**Shared mixins / bases**

| Export | Type | Description |
|--------|------|-------------|
| `CollectionAdminMixin` | class | Mixin providing shared admin operations (`enable_streaming`, `create_metadata_collection`, `is_metadata_only`, `train_pq`, `analyze_collection`, `get_collection_stats`) |
| `GraphOpsBase` | class | Base class for graph query helpers used by both integrations |

**ID helpers**

| Export | Type | Description |
|--------|------|-------------|
| `point_id` | function | The VelesDB point id a document id is stored under, the one rule of every integration: an integer `u64` or the canonical decimal string of one (`"42"`) is that point; any other string (`"007"`, `" 7 "`, `"+7"`, `"doc-a"`) is `stable_hash_id` of it; `bool`, `float`, `bytes` are refused |
| `stable_hash_id` | function | Deterministic 64-bit hash of an input string (used as collection-stable ID). SHA-256 by default; pass `algorithm="fnv1a"` to get VelesDB core's/`velesdb-migrate`'s FNV-1a IDs, which calls `velesdb.hash_id` — see [KNOWN_LIMITATIONS #12](../../docs/reference/KNOWN_LIMITATIONS.md#12-string--u64-point-id-hashing-differs-across-components) before switching |
| `make_initial_id_counter` | function | Builds a thread-safe sequential ID counter seeded from existing collection state |

**Score helpers**

| Export | Type | Description |
|--------|------|-------------|
| `metric_higher_is_better` | function | Whether a higher score is a closer match under a metric (cosine, dot, jaccard: yes; euclidean, hamming: no), read from `velesdb.metric_higher_is_better` |
| `score_to_similarity` | function | A raw single-metric score as a higher-is-closer similarity: similarities pass through, a distance `d` becomes `1 / (1 + d)` |
| `fused_higher_is_better` | function | Whether a `multi_query_search` score fused by a strategy is higher-is-closer under a metric (RRF, relative score: always; average, maximum, weighted: only under a similarity metric), read from `FusionStrategy.fused_higher_is_better` |
| `to_similarity` | function | A score of known direction as a higher-is-closer similarity: a higher-is-better score passes through, a lower-is-better `d` becomes `1 / (1 + d)` |

**Memory helpers**

| Export | Type | Description |
|--------|------|-------------|
| `chronological` | function | Sorts episodic events oldest-first on `(timestamp, id)` |
| `next_event_timestamp` | function | The timestamp of the next episodic event, in Unix seconds (the unit `auto_expire` reads): the wall clock, or one second after the previous stamp when that has already reached it |
| `newest_event_timestamp` | function | The newest timestamp an episodic store holds, `0` when empty: where the clock of the next event starts. The store is the database's, so the clock is too |
| `open_event_clock` | function | `newest_event_timestamp` for a store being opened, with one `UserWarning` when that stamp is in milliseconds |
| `format_procedural_results` | function | Normalizes raw procedural-memory recall output into a stable result list |
| `parse_event_entry` | function | Parses a JSON event description into `(role, content)` |
| `resolve_procedure_id` | function | Resolves a procedure name or numeric ID for `reinforce()` |
| `store_procedure` | function | Inserts a procedural-memory entry with the canonical schema used by both integrations |

**Security: validators**

| Export | Type | Description |
|--------|------|-------------|
| `SecurityError` | exception | Raised by every `validate_*` on rejected input |
| `validate_url` | function | Validates a server URL string |
| `validate_text` | function | Sanitizes free-text query strings against injection patterns |
| `validate_query` | function | Validates VelesQL query strings against length / character limits |
| `validate_collection_name` | function | Alphanumeric + underscore, ≤ 64 chars |
| `validate_column_name` | function | Column identifier charset (alphanumeric, `_`, `.` for nested paths) |
| `validate_dimension` | function | Within `MIN_DIMENSION`..=`MAX_DIMENSION` |
| `validate_metric` | function | A metric name read by velesdb-core's alias table (`velesdb.metric_normalize`): returns the canonical name (`"l2"` → `"euclidean"`, `"ip"` → `"dot"`), refuses a name core does not know |
| `validate_storage_mode` | function | Against `ALLOWED_STORAGE_MODES` / `STORAGE_MODE_ALIASES` |
| `validate_path` | function | Filesystem path bounds + character rules |
| `validate_k` | function | k value in `[1, MAX_K_VALUE]` |
| `validate_batch_size` | function | Batch size in `[1, MAX_BATCH_SIZE]` |
| `validate_timeout` | function | Timeout ms within sane bounds |
| `validate_weight` | function | Fusion weight in `[0.0, 1.0]` |
| `validate_sparse_vector` | function | Sparse pair list bounds |
| `validate_named_sparse_vector` | function | Named sparse-index mapping (`{"bge_m3": {0: 1.5}}`) — index names and pair bounds |
| `validate_search_quality` | function | A search quality mode, checked by velesdb-core's parser through `velesdb.validate_search_quality` |

**Security: constants**

| Export | Type | Description |
|--------|------|-------------|
| `ALLOWED_METRICS` | set | Canonical metric strings (cosine, euclidean, dot, …); single-sourced from `velesdb.DISTANCE_METRICS` |
| `ALLOWED_STORAGE_MODES` | set | Canonical storage modes (full, sq8, binary, pq, rabitq); single-sourced from `velesdb.STORAGE_MODES` |
| `ALLOWED_CONDITION_TYPES` | set | Canonical procedural condition types; single-sourced from `velesdb.CONDITION_TYPES` |
| `STORAGE_MODE_ALIASES` | dict | Alias → canonical mapping (e.g. `int8` → `sq8`) |
| `DEFAULT_TIMEOUT_MS` | int | Default timeout used when callers don't specify one |
| `MIN_DIMENSION` / `MAX_DIMENSION` | int | Vector dimension bounds |
| `MAX_BATCH_SIZE` | int | Hard cap on per-call batch operations |
| `MAX_K_VALUE` | int | Hard cap on retrieval `k` |
| `MAX_PATH_LENGTH` | int | Filesystem path length cap |
| `MAX_QUERY_LENGTH` | int | VelesQL query length cap |
| `MAX_SPARSE_VECTOR_SIZE` | int | Sparse vector non-zero entry cap |
| `MAX_TEXT_LENGTH` | int | Free-text query length cap |

**Filter conditions** (`velesdb_common.filters`)

The `velesdb` releases the packages admit do not read a comparison with an
absent (or null) field the same way: 8.2.0 answers false (true for `neq`) and a
`not` turns that into true; later engines answer SQL's *unknown*, which a `not`
leaves unknown. The adapters build every comparison here, so a framework
filter selects the same points whatever engine is installed. `None` stands
for "no value". The module is exercised against a real collection on the floor
wheel and on the tree binding.

| Export | Type | Description |
|--------|------|-------------|
| `compare` | function | `eq` / `neq` / `gt` / `gte` / `lt` / `lte` / `contains` (substring) / `array_contains` (list member) of a field with a value. False on an absent field, `neq` included. `exact=True` guards the comparison with `is_not_null` so that it can go under `negate`; `exact=False` is the engine's own condition, for use outside a negation. Refuses an ordering against a boolean (the admitted engines do not order booleans alike) |
| `differs` | function | The field does not hold the value; `absent_matches` says on which side a point without the field falls. Always guarded: the bare `neq` is the one comparison the engines already disagree on outside a negation |
| `member` | function | The field holds one of a list of values; a `None` in the list selects the points without the field |
| `is_null` / `is_not_null` | function | The field is absent or null / holds a value |
| `never` / `always` | function | A condition no point / every point holds |
| `all_of` / `any_of` / `negate` | function | `and` / `or` / `not`; what goes under `negate` is built with `exact=True` |
| `as_filter` | function | Wraps a condition as the filter object the binding takes; `None` stays "no filter" |

**Search dispatch** (`velesdb_common.search`)

| Export | Type | Description |
|--------|------|-------------|
| `vector_search` | function | Runs the engine search a set of options asks for (`filter`, `ef_search`, `search_quality`, `sparse_vector`, `sparse_index_name`) and says whether the scores are fused. An engine error propagates; `search_quality` / `ef_search` next to `sparse_vector`, and `sparse_index_name` without one, are refused |
| `resolve_search_quality` | function | The preset of one search: the one asked for in the call, else the store's default — which a dense + sparse search does not take |

**Graph helpers**

| Export | Type | Description |
|--------|------|-------------|
| `build_graph_rest_payload` | function | Constructs the JSON body for REST-backed graph traversal calls |
| `parse_graph_traverse_response` | function | Decodes a graph traversal REST response into the integer ids it reached; raises `RuntimeError` on any status but 200 |
| `parse_graph_traverse_results` | function | Decodes a graph traversal REST response into `(target_id, depth)` pairs, in the server's order |
| `traverse_graph_rest` | function | The REST traversal of the graph retrievers: validates and quotes the collection name, posts, raises on any status but 200. Needs `requests` (`pip install 'velesdb-common[rest]'`) |
| `traversal_strategy` | function | Maps a retriever's `expansion_strategy` (`"breadth_first"` / `"depth_first"`) to the engine's `"bfs"` / `"dfs"`; refuses any other name |
| `open_native_graph` | function | Opens (or attaches to) a native-backend graph collection |
| `is_timeout_exception` | function | Cross-backend timeout-error predicate |

## License

MIT License (this integration). See [LICENSE](https://github.com/cyberlife-coder/VelesDB/blob/main/integrations/common/LICENSE) for details.

VelesDB Core itself is licensed under the [VelesDB Core License 1.0](https://github.com/cyberlife-coder/VelesDB/blob/main/LICENSE) (based on ELv2).
