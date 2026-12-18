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
- **Memory helpers** — procedural memory result formatting, and the clock episodic events are stamped with
- **Argument contracts** — a method refuses the keyword arguments it does not read, and per-item lists of the wrong length
- **Payloads** — one rule for merging caller metadata with the fields a store writes itself

## Public Exports

The following symbols form the stable internal API consumed by `langchain-velesdb`,
`llama-index-vector-stores-velesdb`, and `haystack-velesdb`. They are not intended for
direct use by end users.

**Fusion**

| Export | Type | Description |
|--------|------|-------------|
| `build_fusion_strategy` | function | Converts a strategy name + params dict into the native `FusionStrategy` object. A key the named strategy does not read (the signature of the binding's constructor of that strategy) is refused by name, as are `relative_score` weights given both as `weights` and as `dense_weight` / `sparse_weight`. Each value is read by `numeric`: `k` an integer within the engine's `u32`, a weight a finite real number |
| `optional_fusion_strategy` | function | The same for a method where fusion is optional: `None` without a strategy name, and `fusion_params` without one is refused |

**Shared mixins / bases**

| Export | Type | Description |
|--------|------|-------------|
| `CollectionAdminMixin` | class | Mixin providing shared admin operations (`enable_streaming`, `create_metadata_collection`, `is_metadata_only`, `train_pq`, `analyze_collection`, `get_collection_stats`). Its reads bind the stored collection without creating one, and on that first use compare it with the store's settings (`check_persisted_config`); a handle bound before the collection was last dropped through any store on the database is looked up again. `delete_collection` drops by name, through `drop_collection` |
| `require_dimension` | function | Refuses, with the binding's `DimensionMismatchError` and before anything is sent, a write whose vectors are not all of the given length (the collection's); the one dimension check of the write paths (`CollectionAdminMixin._write_points`, Haystack's `refuse_before_writing`) |
| `Setting` | type | One setting a store keeps, as `(info field, constructor argument, value)`: what a host's `_persisted_settings()` returns |
| `check_persisted_config` | function | Refuses a store whose metric, storage mode or dimension is not its stored collection's, naming each differing setting, both values and the argument that fixes it; a collection that stores no vector has nothing to differ from |
| `GraphOpsBase` | class | Base class for graph query helpers used by both integrations. Owns the rule for a store with no collection: a VelesQL statement (`query`, `match_query`, `explain`) raises a `ValueError` naming the collection, and refuses a keyword it does not read |
| `MATCH_OPTIONS` | tuple | The keyword arguments an adapter's `match_query` forwards to the engine (`vector`, `threshold`); any other is refused |

**Database handles** (`velesdb_common.database`)

| Export | Type | Description |
|--------|------|-------------|
| `open_database` | function | The process's one `velesdb.Database` on a path, opened on first use and shared by every store, memory and graph helper that asks for it; released when its last user goes. A second `config` with other values for an open database is refused (compared by value; a `VelesConfigOptions` that sets nothing is no configuration, as `None` is), and so is a path a `MemoryService` holds |
| `open_memory_service` | function | The same for `velesdb.MemoryService` (the LangGraph tools); a path a `velesdb.Database` holds is refused by name — one owner per directory |
| `open_agent_memory` | function | The one agent memory of a database (`SharedAgentMemory`: `memory`, `database`, and the event clock every chat and episodic memory on that database stamps from). The engine gives each `Database.agent_memory()` call its own view of the episodic store, so every memory adapter takes it from here. `dimension` is read by `validate_dimension` first; another `dimension` for an open one is refused |
| `keep_database_for` | function | Holds a database handle for as long as one of its collections lives |
| `drop_collection` | function | Drops a collection by name for every store on the database: counts the drop, so each store's handle bound before it is looked up again (`collection_drops`) |
| `collection_drops` | function | How many times a collection of a database was dropped through `drop_collection`; a store's handle is current while this count is the one it was bound at |
| `database_key` | function | The registry's key for a path: resolved, so two spellings are one database |

**VelesQL statements** (`velesdb_common.statements`)

| Export | Type | Description |
|--------|------|-------------|
| `classify` | function | Parses a statement with the engine's grammar and returns a `Statement`: its `kind` (`READ`, `AGGREGATE`, `WRITE`, `DDL`, `OTHER`), the collection it names, and `grouped` (whether it has a `GROUP BY`; an aggregate without one has exactly one row). An aggregate is told from a read by the binding's `is_aggregation()` where it has one (`engine_is_aggregation`), and the statement is not lexed for it. Otherwise the engine's rule is applied with the parse's predicates: a `GROUP BY` on a vector search (`group_by` with `has_vector_search()`) is a read — the engine groups the search's scored points — any other `GROUP BY` aggregates, and a column the parser names like an aggregate (`COUNT(*)` and a column `Count` are both `Count`) is read from the statement's tokens. A statement that selects such a column and whose select list the tokens cannot tell is a `ValueError` naming the reason and its fix, never guessed at: a `--` outside a literal ("cannot be classified: write it without the '--' comment"; an edge arrow: "write the edge arrow '<--' as '<-[]-'"), or a `SELECT` run together with the word after it ("its SELECT is run together with the word after it ('SELECTCOUNT') ...: put a space after SELECT (`SELECT COUNT`)") |
| `admit_read_statement` | function | Classifies a statement for a method that returns documents or rows, given the kinds that method runs (`runs`, required) and the store's method that runs a `SELECT` (`selects_with`: `query` or `velesql`), and refuses a statement that does not parse, a write, a schema change, a statement that is not one of those kinds (a read of the other kind is named with the method that runs it: `match_query()` refuses a `SELECT` before the engine), a `SELECT EDGES` (not supported here), an `EXPLAIN` (named), and any statement that may read another collection than the store's (`admit_collections`) or carries a `_collection` parameter. Every refusal opens with the method and its own kinds: `match_query() runs MATCH statements only, and this one ...`. With `classifies=False` (`explain()` only: it plans a statement and never reads its rows), a `SELECT` this binding cannot classify is `UNCLASSIFIED` instead of refused |
| `SELECT_AND_MATCH`, `MATCH_ONLY`, `SELECT_ONLY` | constants | The kinds a read method runs, passed as `runs`: `query()` / `velesql()` and `explain()` run `SELECT_AND_MATCH`, `match_query()` `MATCH_ONLY`, `aggregate()` `SELECT_ONLY` (and of those, the ones that aggregate) |
| `admit_collections` | function | Refuses a statement that reads another collection than the store's. Where the binding's parse names the collections (`engine_read_collections`), every one must be the store's; otherwise it fails closed: a `--` or `/*` outside a literal or a quoted name (a comment, or an edge arrow such as `<--`) is refused before the statement is lexed — inside one it is text, as the grammar reads it — and then, on its tokens (`lex`), its `FROM` and every `MATCH` node annotation (`@name`) must name the store's collection, and a `JOIN` (in the tokens, or reported by the parse's `has_joins()` / `join_count`), a `UNION` / `INTERSECT` / `EXCEPT` and a subquery (any `SELECT` past the statement's own), whose collections the parse does not name on any binding, are refused whatever they name — each refusal says what to do instead. A bare word that holds one of those keywords (`UNIONSELECT`, `DESCUNION`, `LEFTJOIN`, `selected`) is refused too, because the grammar matches keywords without a word boundary. The message names the one change its place calls for: a space between keywords run together at a keyword's place (`SELECTCOUNT(*)`), the backtick escape for a column, property or `AS` alias name, and a rename for a label, a relationship type, a node alias, an `@collection` or a `similarity()` field, which have no quoted form. One owner words every such refusal, from one table (`CHANGES`), keyed by the method, the kind of the statement and what was refused: `Database.execute_query` (`ENGINE_REMEDY`) is named only for a `SELECT` of points handed to `query()` or `velesql()`, whose rows it returns — never for an aggregate (on 8.2.0 it answers one with points) or a `MATCH` (it refuses one without a target collection). Every other refusal names the change to the statement — remove the `--` comment, write an edge arrow `<--` as `<-[]-` (read from the tokens: the `(` matching the `)` before it opens a node pattern, in a `MATCH` and a `WHERE MATCH` alike; after a call or a parenthesised value the `--` is a comment), run each `SELECT` of the compound query through the method on its own, drop the `JOIN`, replace the subquery, put a space, quote or rename the name — and the method that runs the changed statement when it is another one (`aggregate()` for an aggregate handed to `query()`, `query()` for points handed to `aggregate()`). Each remedy is that one change, with no alternative after it; a change to the statement or the method works on every released `velesdb`, and only a binding whose own `read_collections()` answers wrongly (no released one has it) is told to reinstall one that answers a list of names, or, for a `SELECT` of points handed to `query()` / `velesql()`, to run it through `Database.execute_query`. `explain()` and `explain_query()` refuse a write, a schema change or another statement that is no read by name with no remedy (`NO_PLAN`: "explain() plans reads only: a write is refused, not run"), since following one would run it |
| `CHANGES` | constant | The one table every change a statement refusal names is worded from, by what was refused (`comment`, `arrow`, `set operation`, `join`, `subquery`, `keywords run together`, `name`, `name without a quoted form`, `unclassified`, `explain`, `explained elsewhere`, `another kind`, `not a read`, `engine`); `{method}` is the method that runs the changed statement. The adapters word their own refusals of another kind from it (`velesql()` handed an aggregate, `aggregate()` handed points), and the test suites read remedies back by it (`testing_remedies`) |
| `NO_PLAN` | constant | How `explain()` and `explain_query()`, which plan reads only, refuse a write, a schema change or another statement that is no read: "{method}() plans reads only: {what} is refused, not run". It names no remedy, since following one would run the statement |
| `engine_read_collections` | function | The collections a parsed statement reads, from the binding's `ParsedStatement.read_collections()`; `None` on a binding without it (published 8.2.0). Its answer must be a list or tuple of non-empty `str` names: anything else, a `read_collections` that is an attribute rather than a method, and an exception from it are a `ValueError` naming what is wrong. Where it answers, `admit_collections` takes that list as its one verdict, with the statement's `FROM` as a floor: no rule of the fallback applies |
| `engine_is_aggregation` | function | Whether a parsed `SELECT` aggregates, from the binding's `ParsedStatement.is_aggregation()` (core's `Query::is_aggregation`, the WASM `isAggregation` getter); `None` on a binding without it (published 8.2.0). Its answer must be `True` or `False`: anything else, an `is_aggregation` that is an attribute rather than a method, and an exception from it are a `ValueError` naming what is wrong. Where it answers, it is the one classification of an aggregate (`classify`) |
| `lex` | function | Splits a statement into VelesQL tokens (`Token`: word, quoted name, literal, parameter, number, symbol); whitespace is skipped (`velesdb_common.statement_lexer`). It reads no comment: the grammar reads `--` as a comment in one place and as part of an edge arrow (`<--`) inside a graph pattern in another, which no scan of the text tells apart, so a `--` or `/*` outside a literal or a quoted name is a `ValueError` naming its offset, as is an unterminated literal or quoted name; inside one it is text. Every own-collection check of the fallback reads these tokens, never the text, and the fallback refuses such a mark by name before it lexes; classification lexes only on a binding without `is_aggregation()` |
| `refuse_collection_param` | function | Refuses a `_collection` query parameter: a store's statement reads the store's own collection, whatever its kind, and `_collection` never changes it. The one change that keeps what was asked is chosen by the name it holds: another collection's, open a store on that one and run the statement there with it as its collection; the store's own (or no name), drop the parameter |
| `run_read_statement` | function | `admit_read_statement` (with the method's `runs` and `selects_with`), then `run_admitted_statement` |
| `run_admitted_statement` | function | The one path of the adapters' `query()` / `velesql()` / `aggregate()` to the engine, taken once the statement is admitted (the adapters admit before they look up the store's collection): runs it, and raises a `RuntimeError` when the wheel answers an aggregate with points, or an aggregate without `GROUP BY` with no row (it always has exactly one) |
| `require_own_collection` | function | Refuses a collection name — a statement's `FROM`, a `collection=` argument — that is not the store's own |
| `quote_identifier` | function | Renders a collection or field name as one VelesQL identifier — double-quoted, its quotes doubled — so a name the engine admits and the grammar does not admit bare (`my-docs`, a leading digit, a VelesQL word) works in a statement an adapter writes |
| `quote_column` | function | Renders a payload path (`meta.lang`) as a VelesQL column, each key quoted |
| `AGGREGATE` | constant | The kind of a `SELECT` with `COUNT`, `SUM`, `AVG`, `MIN`, `MAX` or a `GROUP BY` that is not on a vector search |
| `UNCLASSIFIED` | constant | The kind of a `SELECT` this binding cannot tell an aggregate from a read, admitted only for a method that reads what the engine answers (`classifies=False`) |

**Numbers** (`velesdb_common.numeric`) — the one reading of a numeric argument, under every validator below

| Export | Type | Description |
|--------|------|-------------|
| `integer` | function | An `int` from an integral type (`int`, a numpy integer), never a `bool` or a float; optional bounds; `TypeError` / `ValueError` naming the argument (a validator may name its own exception class) |
| `real` | function | A finite `float` from any real number (numpy's `float32` included), never a `bool`; a number too large for a float, NaN or an infinity is a `ValueError` naming the argument; optional bounds |
| `U32_MAX` | constant | The largest value of the engine's `u32` arguments (a traversal depth, a fusion `k`) |

**Argument contracts** (`velesdb_common.arguments`)

| Export | Type | Description |
|--------|------|-------------|
| `refuse_unknown_kwargs` | function | Raises a `TypeError` naming every keyword argument a method received and does not read, and the ones it does read |
| `require_one_per_item` | function | Raises a `ValueError` when a per-item list (`metadatas`, `ids`, `sparse_vectors`) is not as long as the items written; `None` — not given — is not counted |
| `validate_score_threshold` | function | A threshold a score can be compared with: a real number (`numeric.real`), not a `bool`, not NaN or an infinity; `None` means no threshold |
| `require_count` | function | A whole number of at least `minimum`, and at most `maximum` when given (`batch_size`, `top_k`, `max_depth`): `TypeError` for anything but an integral type (`numeric.integer`), `ValueError` naming the argument and the value out of bounds |
| `refuse_vectors_on_metadata_only` | function | Raises a `ValueError` naming a metadata-only collection and the items written to it that carry a vector, dense or sparse, which it cannot store (the 8.2.0 binding dropped the vector without a word) |
| `in_batches` | function | Cuts a list into batches of `batch_size`, checked with `require_count` before the first batch: the one batching loop of the streaming writes |

**Payloads and rows**

| Export | Type | Description |
|--------|------|-------------|
| `merge_metadata` | function | The payload of a point: the fields the store writes itself plus the caller's metadata, stored whole. A metadata key that is one of the store's fields, or a non-string key, is refused |
| `is_aggregate_row` | function | Whether a row `Collection.query` returned is an aggregate's row of values and not a point |
| `scroll_one_batch` | function | One batch of a collection by cursor, through `Collection.scroll_batch`, with an optional filter |

**ID helpers**

| Export | Type | Description |
|--------|------|-------------|
| `point_id` | function | The VelesDB point id a document id is stored under, the one rule of every integration: an integer `u64` or the canonical decimal string of one (`"42"`) is that point; any other string (`"007"`, `" 7 "`, `"+7"`, `"doc-a"`) is `stable_hash_id` of it; `bool`, `float`, `bytes` are refused |
| `stored_id` | function | The document or node id a stored point stands for, the one rule of every read: the payload's id field (`node_id`, `_doc_id`), else the decimal of the point id — a point written outside the store, which `point_id` of that string reaches again |
| `refuse_filtered_ids_without_field` | function | Refuses a filter that selects by id on a collection holding a point without the id field: the engine's filter has no point-id field, so it would answer "nothing" for that id, or select it under "differs" |
| `stable_hash_id` | function | Deterministic 64-bit hash of an input string (used as collection-stable ID). SHA-256 by default; pass `algorithm="fnv1a"` to get VelesDB core's/`velesdb-migrate`'s FNV-1a IDs, which calls `velesdb.hash_id` — see [KNOWN_LIMITATIONS #12](../../docs/reference/KNOWN_LIMITATIONS.md#12-string--u64-point-id-hashing-differs-across-components) before switching |
| `make_initial_id_counter` | function | Builds a thread-safe sequential ID counter seeded from existing collection state |

**Score helpers**

| Export | Type | Description |
|--------|------|-------------|
| `metric_higher_is_better` | function | Whether a higher score is a closer match under a metric (cosine, dot, jaccard: yes; euclidean, hamming: no), read from `velesdb.metric_higher_is_better` |
| `score_to_similarity` | function | A raw single-metric score as a higher-is-closer similarity: similarities pass through, a distance `d` becomes `1 / (1 + d)` |
| `fused_higher_is_better` | function | Whether a `multi_query_search` score fused by a strategy is higher-is-closer under a metric (RRF, relative score: always; average, maximum, weighted: only under a similarity metric), read from `FusionStrategy.fused_higher_is_better` |
| `to_similarity` | function | A score of known direction as a higher-is-closer similarity: a higher-is-better score passes through, a lower-is-better `d` becomes `1 / (1 + d)` |
| `pair_score` | function | The score a search under a metric gives one stored vector for another (cosine, dot, euclidean, hamming, jaccard), with core's formula; tests pin each against a real collection's score. Raises `ValueError` for another metric |
| `pair_similarity` | function | `pair_score` read higher-is-closer through `score_to_similarity`: the redundancy MMR weighs on the same scale as a search score |

**Memory helpers**

| Export | Type | Description |
|--------|------|-------------|
| `chronological` | function | Sorts episodic events oldest-first on `(timestamp, id)` |
| `next_event_timestamp` | function | The timestamp of the next episodic event, in Unix seconds (the unit `auto_expire` reads): the wall clock, or one second after the previous stamp when that has already reached it |
| `newest_event_timestamp` | function | The newest timestamp an episodic store holds, `0` when empty: where the clock of the next event starts. The store is the database's, so the clock is too |
| `open_event_clock` | function | `newest_event_timestamp` for a store being opened, with one `UserWarning` when that stamp is in milliseconds |
| `format_procedural_results` | function | Normalizes raw procedural-memory recall output into a stable result list |
| `parse_event_entry` | function | Parses a JSON event description into `(role, content)` |
| `refuse_unkept_metadata` | function | Refuses a `metadata` argument the engine's semantic or procedural memory has no room for (anything but `None` or an empty mapping), naming the method and what the engine keeps, so it is refused before anything is stored instead of dropped; a value that is no mapping is refused as such, naming its type |
| `resolve_procedure_id` | function | Resolves a procedure name or numeric ID for `reinforce()`; a numeric ID goes through `memory_id` |
| `store_procedure` | function | Inserts a procedural-memory entry with the canonical schema used by both integrations; reads `confidence` through `memory_confidence` first |
| `memory_count` | function | A memory method's count argument (`k`, `top_k`, `window`, `limit`) read under its own name: a whole number in `[1, 2**64 - 1]` (the engine's `usize`; not the 10 000 search cap of `validate_k`), never a `bool` or `2.0` |
| `memory_id` | function | A fact's `fact_id` or a procedure's numeric `name_or_id` read as a `u64` under its own name: a whole number in `[0, 2**64 - 1]`, never a `bool` (which the engine stored as id 1) or `2.0` |
| `memory_confidence` | function | A memory method's `confidence` or `min_confidence` read by `validate_weight` under its own name: a finite real number in `[0.0, 1.0]`, never a `bool` |

**Security: validators**

| Export | Type | Description |
|--------|------|-------------|
| `SecurityError` | exception | Raised by every `validate_*` on rejected input |
| `validate_url` | function | Validates a server URL string |
| `validate_text` | function | Sanitizes free-text query strings against injection patterns |
| `validate_query` | function | Validates VelesQL query strings against length / character limits |
| `validate_collection_name` | function | Alphanumeric + underscore, ≤ 64 chars |
| `validate_column_name` | function | Column identifier charset (alphanumeric, `_`, `.` for nested paths) |
| `validate_dimension` | function | A whole number within `MIN_DIMENSION`..=`MAX_DIMENSION` (never a `bool` or `2.0`), refused under `name` (a store's `embedding_dim`, a memory's `dimension`) |
| `validate_metric` | function | A metric name read by velesdb-core's alias table (`velesdb.metric_normalize`): returns the canonical name (`"l2"` → `"euclidean"`, `"ip"` → `"dot"`), refuses a name core does not know |
| `validate_storage_mode` | function | Against `ALLOWED_STORAGE_MODES` / `STORAGE_MODE_ALIASES` |
| `validate_optional_storage_mode` | function | `None` (no mode asked: a store opens a stored collection whatever its mode, and creates `DEFAULT_STORAGE_MODE`), else `validate_storage_mode` |
| `validate_path` | function | Filesystem path bounds + character rules |
| `validate_k` | function | k value in `[1, MAX_K_VALUE]`, of an integral type (`numeric.integer`: never a `bool`); returns an `int` |
| `validate_batch_size` | function | Batch size in `[1, MAX_BATCH_SIZE]` |
| `validate_timeout` | function | A whole number of milliseconds in `[1, 30000]`, never a `bool` or `2.0`, refused under `name` (default `timeout_ms`) |
| `validate_weight` | function | Fusion weight in `[0.0, 1.0]`, a finite real number (`numeric.real`: numpy's included, never a `bool`); returns a `float` |
| `validate_sparse_vector` | function | Sparse pair list bounds; returns the vector as `{int: float}` (term ids and weights read by `numeric`) |
| `validate_named_sparse_vector` | function | Named sparse-index mapping (`{"bge_m3": {0: 1.5}}`) — index names and pair bounds |
| `validate_search_quality` | function | A search quality mode, checked by velesdb-core's parser through `velesdb.validate_search_quality` |

**Security: constants**

| Export | Type | Description |
|--------|------|-------------|
| `ALLOWED_METRICS` | set | Canonical metric strings (cosine, euclidean, dot, …); single-sourced from `velesdb.DISTANCE_METRICS` |
| `ALLOWED_STORAGE_MODES` | set | Canonical storage modes (full, sq8, binary, pq, rabitq); single-sourced from `velesdb.STORAGE_MODES` |
| `ALLOWED_CONDITION_TYPES` | set | Canonical procedural condition types; single-sourced from `velesdb.CONDITION_TYPES` |
| `STORAGE_MODE_ALIASES` | dict | Alias → canonical mapping (e.g. `int8` → `sq8`) |
| `DEFAULT_STORAGE_MODE` | str | The storage mode (`"full"`) of a collection a store creates when it was built with `storage_mode=None` |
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
| `holds` | function | The field holds the value the way Python's `value in field` reads it: a list field as a member, a string field (for a string value) as a substring. False on an absent field; `exact` as in `compare` |
| `contains_text_ignoring_case` | function | The field is a string that has the text as a substring, case folded by the engine; `%`, `_` and `\` are matched as themselves. False on an absent field; `exact` as in `compare` |
| `member` | function | The field holds one of a list of values; a `None` in the list selects the points without the field |
| `fields_read` | function | Every payload field an engine filter reads |
| `given_filter` | function | A caller's engine filter, or `None` for "no filter" (an `is not None` test, never truthiness): `{}` or a non-dict is refused with one `ValueError`, whether or not the store has a collection yet |
| `is_null` / `is_not_null` | function | The field is absent or null / holds a value |
| `never` / `always` | function | A condition no point / every point holds |
| `all_of` / `any_of` / `negate` | function | `and` / `or` / `not`; what goes under `negate` is built with `exact=True` |
| `ORDERINGS` | tuple | The ordering comparisons (`gt`, `gte`, `lt`, `lte`), which `compare` refuses against a `bool` value |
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
| `traverse_graph_native` | function | The native traversal of the graph retrievers: `traverse_bfs` or `traverse_dfs` with the depth, the relationship types and twice `expand_k` as the limit |
| `read_retriever_numbers` | function | Both adapters' graph retrievers read their numeric arguments through it at construction, before a model coerces them: `seed_k` and `expand_k` by `validate_k`, `max_depth` a whole number in `[0, U32_MAX]`, `score_threshold` by `validate_score_threshold`, `timeout_ms` by `validate_timeout`; returns the arguments with those read, the others as given |
| `validate_expansion` | function | `read_retriever_numbers` on `seed_k`, `expand_k` and `max_depth` alone |
| `refuse_other_mode_arguments` | function | Refuses a graph retriever argument only the other traversal mode reads (`db_path`, `graph_collection_name` for native; `server_url`, `timeout_ms`, `collection_name` for REST) set to anything but its default, naming it and the mode that reads it |
| `traversal_strategy` | function | Maps a retriever's `expansion_strategy` (`"breadth_first"` / `"depth_first"`) to the engine's `"bfs"` / `"dfs"`; refuses any other name |
| `open_native_graph` | function | Opens (or attaches to) a native-backend graph collection |
| `is_timeout_exception` | function | Cross-backend timeout-error predicate |
| `testing.require_extra` | function | For the integration test suites only: imports a module an extra brings; where the suite runner declares that extra (`VELESDB_SUITE_EXTRAS`) a failed import is a `pytest.UsageError`, elsewhere it skips like `pytest.importorskip` (pytest is imported when it is called, never by the adapters) |
| `testing.require_installed` | function | For the integration test suites only, called by every package's `conftest.py` in `pytest_sessionstart`: imports every distribution the package's `pyproject.toml` requires, transitively from the installed metadata (extras left out, markers evaluated; a project of this repository run from source is read from its `pyproject.toml`), each top-level package it installs, and raises a `pytest.UsageError` naming every one that is missing or does not import, with what requires it, before any test is collected |
| `testing_remedies` | module | For the integration test suites only: reads a refusal's remedy back by `CHANGES` (exactly one key, or it fails), makes the change each key asks for (`FOLLOW`), and follows a store's refusals step after step to the answers they give (`Follower`; a refusal with no remedy, a parse error or `NO_PLAN`, ends the trail), over the statement shapes of `SHAPES`, on the installed binding and on a double that lists the collections read (`ListsOnly`); `problems` says where an answer is not what the method promised. Never imported by the adapters |

## License

MIT License (this integration). See [LICENSE](https://github.com/cyberlife-coder/VelesDB/blob/main/integrations/common/LICENSE) for details.

VelesDB Core itself is licensed under the [VelesDB Core License 1.0](https://github.com/cyberlife-coder/VelesDB/blob/main/LICENSE) (based on ELv2).
