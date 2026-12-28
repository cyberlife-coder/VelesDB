# Known Limitations

This document lists the **internal technical limitations** of VelesDB Core. These are distinct from the product-level scope boundaries in the [README "Known Limitations" section](../../README.md#known-limitations) (single-writer, no distributed replication, WASM hop-limit, etc.). Each entry below is either:

- Tracked by a GitHub issue and scheduled for resolution, OR
- An explicit design approximation whose trade-off is documented in the source and covered by regression tests.

None of the items below is a correctness bug. They are transparency notes so operators, integrators, and code reviewers understand the bounds of the current implementation.

---

## Query planner / Cost-Based Optimizer

### 1. Cost magnitude shift after `ANALYZE`

**Status**: documented trade-off. Source: `crates/velesdb-core/src/velesql/explain/node_stats.rs` (`COST_UNIT_TO_MS = 0.001`, with `TODO` noting empirical calibration).

Once a collection has been analyzed, `EXPLAIN.estimated_cost_ms` is derived from the calibrated `CostEstimator` (real histogram-based selectivity + I/O / CPU weights). Before `ANALYZE`, the same query uses the legacy heuristic (fixed coefficients).

These two code paths produce values in different magnitude ranges:

| Example (10 K rows, VectorSearch `ef=100`, `k=10`) | `estimated_cost_ms` reported |
|---|---|
| Before `ANALYZE` (heuristic) | ≈ 0.1 |
| After `ANALYZE` (calibrated, `COST_UNIT_TO_MS = 0.001`) | ≈ 2.2 |

The jump between the two estimates is **not** a regression; it reflects that the calibrated path counts more operations per unit (probe visits, comparisons, I/O page reads) whereas the heuristic uses rule-of-thumb constants directly. Users comparing `EXPLAIN` output across an `ANALYZE` boundary should expect this jump.

**Resolution path**: pin `COST_UNIT_TO_MS` empirically via a micro-benchmark that times a known plan shape on reference hardware, then rescale the constant so pre/post-`ANALYZE` costs align at the same operating point. Not blocker for correctness — both paths rank the same plan shape consistently within their own range.

### 2. Multi-candidate `PlanGenerator` enumeration not wired into `execute_query`

**Status**: partial integration (scope-reduced). Tracked by [issue #467](https://github.com/cyberlife-coder/VelesDB/issues/467). Source: `crates/velesdb-core/src/collection/query_cost/plan_generator.rs` (`PlanGenerator::CandidatePlan`).

`compute_cbo_strategy` in `collection/search/query/select_dispatch.rs` now routes SELECT queries through two calibrated planner entry points:

- `QueryPlanner::choose_hybrid_strategy` for queries carrying `ORDER BY similarity()` — forces `VectorFirst` to preserve HNSW natural ordering regardless of cost estimates.
- `QueryPlanner::choose_strategy_with_cbo_and_overfetch` for all other SELECT queries — calibrated I/O / CPU cost comparison between `VectorFirst` and `GraphFirst`.

Both branches feed into the same `dispatch_vector_query` executor through the `(ExecutionStrategy, over_fetch: usize)` tuple.

**What remains open**: the deeper `PlanGenerator::CandidatePlan` enumeration (SeqScan, IndexScan, VectorSearch, GraphTraversal, hybrid combinations) is still not consumed by `execute_query`. The current two-path routing covers the operationally common cases — full multi-candidate enumeration would only change the decision when the cost landscape is non-trivially multimodal.

**Strategy realization on SELECT (audit F-2.15 — RESOLVED, #1390)**: on the NEAR + metadata-filter SELECT path (`execution_paths.rs`, `dispatch_vector_with_strategy`), the `ExecutionStrategy` the planner selects is executed as two **physically distinct** plans:

- `VectorFirst` — filtered HNSW search (`search_with_filter_and_opts`).
- `GraphFirst` — a full metadata scan scored by vector similarity (`scan_and_score_by_vector`), physically distinct from the HNSW path.
There is no plan running both, on SELECT or on `MATCH`: GraphFirst's scan is exact over every row the filter admits, so the VectorFirst rows a union would add are rows it already returns, and such a plan would cost both. The other SELECT arms (similarity() threshold, pure NEAR, metadata-only, SELECT *) each have a single sensible physical plan and deliberately ignore the strategy — see the `dispatch_vector_query` match arms for the per-arm rationale. SELECT graph predicates still use their own anchored pre-filter (`graph_prefilter.rs`) independently of `ExecutionStrategy`. Covered by the forced-`GraphFirst`/`VectorFirst` dispatch tests and `test_two_strategies_yield_distinct_result_sets`.

**User impact**: `MATCH` queries use the full CBO via `MatchQueryPlanner::plan`. SELECT queries (including ORDER BY similarity + filter) now use calibrated strategy and over-fetch selection. Covered by `test_cbo_forces_vector_first_for_order_by_similarity_with_selective_filter` + `test_cbo_calibrated_path_still_works_without_order_by_similarity` + `test_filter_strategy_switches_on_selectivity`.

### 3. Filter-strategy fallback threshold is runtime-tunable (default 0.1)

**Status**: resolved (configurable). Source: `crates/velesdb-core/src/velesql/explain/filter_strategy.rs` (`DEFAULT_FALLBACK_SELECTIVITY_THRESHOLD = 0.1`, `AtomicU64` runtime state).

When no calibrated `CollectionStats` is available (collection never analyzed, SDK path without collection handle), `resolve_filter_strategy` falls back to `selectivity > threshold → PostFilter`. The threshold defaults to `0.1` to keep the ~50 pre-existing `EXPLAIN` tests green (backward-compat anchor), but is tunable at runtime via `velesdb_core::velesql::set_fallback_selectivity_threshold(value)` (lock-free `AtomicU64`, validates `[0.0, 1.0]`). Once stats are present, the cost-based comparison (pre-filter vs post-filter with recall guardrail at `selectivity >= 0.5`) takes over.

**User impact**: for unanalyzed collections, operators can tune the fallback threshold for workloads where the calibrated pathway is unavailable without recompiling. Running `ANALYZE` on the collection still switches the decision to the calibrated pathway documented by BDD tests `test_filter_strategy_switches_on_selectivity` and `test_filter_strategy_respects_ef_search`.

### Indexed metadata `Eq` query falls back to full scan above 50× the limit (audit F-4.7)

**Status**: documented heuristic. Source: `crates/velesdb-core/src/collection/search/query/metadata_query.rs` (`execute_indexed_metadata_query`).

For a metadata query whose `WHERE` reduces to an indexed `Eq`, the executor uses the secondary index directly. If the index reports more than `max(execution_limit × 50, 1000)` matching ids, it abandons the index and does a full filtered scan instead. The `50×` factor (with a 1000-id floor) is an intentional but **arbitrary** cutoff: past that fan-out, materializing and post-filtering the id list from the index is empirically slower than a straight scan, but the exact break-even point is workload-dependent and has not been calibrated per collection.

**User impact**: none on correctness (results are identical either way). On a low-selectivity `Eq` over a very large collection, the query may take the scan path even when a different constant would have kept the index path. The factor is a compile-time constant today; making it cost-model-driven (like the filter-strategy threshold above) is a possible follow-up.

---

## Workspace scope

### 4. `velesdb-migrate` (10 connectors) — to be reworked

**Status**: open, rework decision still pending. Source: `crates/velesdb-migrate/` (workspace member).

The `velesdb-migrate` sub-crate ships a migration toolkit covering 10 source connectors (Supabase, Qdrant, Pinecone, Weaviate, Milvus, ChromaDB, JSON, CSV, Elasticsearch, Redis — `crates/velesdb-migrate/src/connectors/`). It is currently bundled in the workspace but is identified for **rework or extraction in a future release**: the current scope inflates the workspace surface (10 connector surfaces, most against third-party APIs) without a measured user base, and the connectors evolve at different cadences than the core engine.

**Decision criteria** (set during the v1.15.0 cycle; the horizon has since been re-baselined — see ROADMAP.md "Next"):

- crates.io download counts for `velesdb-migrate` over the last 90 days
- GitHub stars / watchers attributable to migration tooling
- Open issues count specifically scoped to migration connectors

**User impact**: until the rework decision lands, the crate is maintained on a best-effort basis. No migration tooling will be removed or moved without a documented sunset window — this is purely a forward-looking transparency note.

**Resolution path**: the candidate outcomes are (a) keep + invest, (b) extract to separate `velesdb-migrate` repository under the same org, or (c) archive with documented sunset window. The decision will be made in a separate planning issue once the criteria above are measurable.

### 5. macOS Intel (x86_64) wheel — served via `universal2` (resolved)

**Status**: resolved. Source: `.github/workflows/release.yml` `publish-pypi-wheels` matrix.

A dedicated `macos-13` (Intel x86_64) matrix entry was added briefly in v1.14.4 (PR #738) but the GitHub-hosted `macos-13` runner availability proved unreliable: one v1.14.4 publish attempt left the wheel-build job queued for over 9 hours without a runner being assigned, blocking the rest of the release pipeline. The entry was removed in v1.14.5 to keep the release pipeline reliable.

**Current state**: the PyPI matrix builds a single `universal2` macOS wheel on `macos-latest` (arm64 + x86_64 slices in one artifact — the `macos-14` label was retired by GitHub on 2026-11-02), so Intel Macs are covered without the unreliable `macos-13` runner. Building from source (`pip install velesdb --no-binary :all:` with a Rust toolchain) also remains available for native x86_64 builds.

---

## Hardening limits (security / OOM / DoS guard-rails)

These are **intentional hard limits** introduced by the core hardening effort to
bound resource use against corrupt files and adversarial queries. They are not
bugs; they are the documented ceilings of the current implementation.

### 6. VelesQL query length and nesting depth

**Status**: resolved (hard limit). Source: `crates/velesdb-core/src/velesql/parser/prescan.rs` (`MAX_NESTING_DEPTH = 64`).

Before a query reaches the `pest` parser, a single O(n) pre-scan rejects any
query that:

- exceeds the configured `max_query_length`, or
- has an effective parse-recursion depth (open `()`/`[]` brackets plus a leading
  `NOT NOT …` run) greater than **64**.

The pre-scan exists because `pest` builds the full recursive parse tree before
any Rust-level guard runs, so a deeply nested query (~thousands of levels) would
otherwise overflow the native stack and abort the process. Quoted strings,
backtick/double-quoted identifiers, and `--` comments are skipped so the guard
never false-positives on literal bracket content.

**User impact**: legitimate hand-written queries nest a handful of levels and
are unaffected; programmatically generated queries must keep bracket/NOT nesting
at or below 64.

### 7. GROUP BY group-count ceiling

**Status**: resolved (server-side hard ceiling). Source: `crates/velesdb-core/src/collection/search/query/aggregation/having.rs` (`DEFAULT_MAX_GROUPS = 10_000`, `SERVER_MAX_GROUPS_CEILING = 1_000_000`).

A GROUP BY query retains at most `DEFAULT_MAX_GROUPS` (10,000) groups by default.
A query may use `WITH (max_groups = N)` (or `group_limit`) to **lower** its group
budget, but `N` is always **clamped down** to the server-side ceiling of
**1,000,000** — a query can never raise the memory ceiling. Exceeding the
effective limit returns a "Too many groups" error rather than growing unbounded.

### 8. `NOT similarity()` scan cap

**Status**: resolved (hard limit). Source: `crates/velesdb-core/src/collection/search/query/similarity_filter.rs` (`NOT_SIMILARITY_MAX_SCAN = 5_000_000`).

A `NOT similarity(...)` predicate has no index acceleration and must full-scan
the collection. It is now a hard guard-rail (not just a warning): if the
collection holds more than **5,000,000** vectors the query is **rejected** with
guidance to add a selective metadata filter or use a positive `similarity()`
predicate (which is index-accelerated).

### GraphFirst full-scan cap (`SCAN_CAP = 100_000`) — truncation is now warned

**Status**: intentional guard-rail, observable since WO-D2. Source:
`crates/velesdb-core/src/collection/search/query/similarity_filter.rs`
(`scan_and_score_by_vector`, `SCAN_CAP = 100_000`, #901).

When the planner picks the `GraphFirst` strategy for a filtered vector query
(highly selective metadata filter), the executor full-scans the metadata
matches and rescores them by exact vector similarity. To bound the work of a
pathological query, at most **100,000** metadata matches are scored per query.

**When it bites**: the metadata filter matches more than 100,000 points (or the
scan reaches 100,000 matches while unvisited points remain). Matches beyond the
cap are never scored.

**Symptom**: silently degraded recall — the returned top-k is the best of the
first 100,000 scanned matches, not of all matches. Results stay correctly
ordered and deduplicated; they may just miss better matches that live past the
cap. Since WO-D2 the truncation is no longer silent: one structured
`tracing::warn!` is emitted **per affected query** (never per candidate) with
the collection name, the cap, the number of matches scored, and an upper bound
on the unvisited remainder (`unscanned_points`).

**Workaround**: narrow the metadata filter so it matches fewer points —
ideally on a field with a secondary index (`create_index`), which lets the
executor scan only the indexed candidate set — or split the query into more
selective partitions at the application level. A broad filter with low
selectivity is better served by the `VectorFirst` (ANN) strategy, which the
cost-based optimizer picks automatically when statistics are available
(`ANALYZE`).

### 9. Bounded query-result materialization

**Status**: final row materialization is bounded. Candidate storage and read
ceilings depend on the operator. Source: `crates/velesdb-core/src/collection/search/query/`
(set_operations, parallel_traversal, similarity_filter, ordered_scan), `database/query_engine.rs`, `database/query_join.rs`.

Result materialization for top-k scans, JOIN, parallel graph traversal, and
set operations (UNION/INTERSECT) is bounded by the effective LIMIT via bounded
top-k. Intermediate operators that can drop rows can use the server-side
candidate ceiling described below.

An `ORDER BY ... LIMIT k` ranks every row the statement admits before it
truncates (`collection/search/query/fetch_window.rs`):

- A search can fetch a prefix for a descending `similarity()` key when a
  `NEAR`, an index-bounded `similarity(vector, $v) > t` / `>= t` threshold,
  or a standalone `SPARSE_NEAR` already ranks by that score. An unfiltered
  native `NEAR` can also apply secondary keys to the prefix when retrieval is
  exhaustive and the collection fits below the fetch ceiling.
  An explicit similarity on the same vector can also use this shortcut when
  the fetch uses the same scoring calculation. PQ or OPQ codes, the
  index's cosine or Jaccard rounding and device reductions can change the
  order. In those cases
  an explicit similarity key and a similarity threshold read the original
  vectors across the admitted rows. Bare `similarity()` keeps the score of
  its NEAR search. Vector searches
  read past equal scores at the cut. The sparse ranking already orders equal
  scores by ascending id. The HNSW candidate search remains approximate.
  A dense `NEAR` whose metadata filter no secondary index answers judges the
  walk's candidates and reads deeper until its page is full, so a filter few
  rows match reads most of the collection
  (`collection/search/live.rs`, `Judged::settles`). An index on the field
  names those rows, and few of them are scored one by one.
  Both the bounded fetch and a vector search's extension for ties stop at
  100,000 candidates, including when the requested offset reaches that ceiling.
- Every other order over rows a scan can score — a metadata-filtered scan, a
  scan without WHERE, a graph's nodes, a `NEAR` or threshold read in another
  order, the exact `similarity()` scan (under `OR` / `NOT`, a named vector, a
  `<` / `<=` bound) — takes the ordered scan. It stores O(candidate count)
  IDs and buffers O(`OFFSET + LIMIT` + batch size) hydrated rows as it ranks
  every admitted row. When a GPU graph traversal supplies native scores,
  the scan also stores an ID and score for each hit that traversal returned.
  Additional admitted rows use the CPU graph scoring path.
  The exact `similarity()` scan retains its server limit
  on candidate count. On stable data the window equals a full sort. The scan
  takes separate read locks per batch, so concurrent writes can affect which
  row values it observes. (A premature fetch limit was fixed on 2026-06-14
  for scalar keys and on 2026-11-20 for `similarity()`. The ordered scan
  extended the ranking past the fetch ceiling on 2026-11-21.)
- A fusion (`NEAR` + text `MATCH`, `NEAR` + `SPARSE_NEAR`, `NEAR_FUSED`), a
  BM25 or sparse score read in another order, `DISTINCT`, a vector
  `GROUP BY` and a window function read at most `MAX_LIMIT` rows before the
  window. A later graph filter can discard candidates already counted toward
  that ceiling. The engine warns when a fetch reaches the ceiling because
  candidates beyond it may qualify for the result.

The cardinality guard-rail counts the rows a statement returns, not the rows
its window was selected from.

An ordered index avoids visiting every candidate for a scalar `ORDER BY`
(EPIC-081, `docs/planning/CORE_PARITY_REMEDIATION.md`).
When the single `ORDER BY` field has a fully-covering secondary index and the
query has no WHERE/JOIN/graph/similarity, the engine serves the top-k from the
index in O(log n + k) (`create_index(field)` to opt in) — ~89 ms → ~0.013 ms for
that 50k-row query — with identical results to the exhaustive path. Queries
without a covering index keep the ordered scan above.
The `create_index(field)` opt-in is persisted (recorded in `config.json` and
rebuilt from the stored payloads on open), so the fast path keeps firing after a
process restart instead of silently reverting to the exhaustive scan.

### 10. Configuration range caps

**Status**: resolved (validated in every loader and on open; the `limits.*`
fields are additionally enforced at runtime since 2026-06-14). Source:
`crates/velesdb-core/src/config_validation.rs` (range checks, called from
`Config` loaders and `Database::open_with_config`);
`crates/velesdb-core/src/collection/{types,payload_size,core/crud,core/bulk_import,core/graph_api,search/vector,search/vector_filter}.rs`
and `database/collection_ops.rs` (runtime enforcement).

`VelesConfig::validate()` now runs in every config loader (`load`,
`load_from_path`, `from_toml`) **and** on `open_with_config`. Each capacity/limit
field is range-checked against a hard ceiling:

| Field | `0` means | Hard ceiling |
|-------|-----------|--------------|
| `limits.max_vectors_per_collection` | rejected | 10,000,000,000 |
| `limits.max_collections` | rejected | 1,000,000 |
| `limits.max_payload_size` | rejected | 1 GiB (1,073,741,824) |
| `search.query_timeout_ms` | disabled | 24 h (86,400,000 ms) |
| `hnsw.max_layers` | auto | 64 |
| `server.workers` | auto (CPU count) | 4,096 |

An out-of-range value fails the loader/open with `ConfigError::InvalidValue`
rather than being silently accepted (which previously allowed `0` = DoS or
absurdly large = unbounded). The per-client `RateLimiter` map is also bounded
with sampled eviction so a client cycling `client_id` values cannot OOM the
limiter.

Beyond range validation, all five `limits.*` fields are now **enforced at
runtime** (2026-06-14): `max_dimensions` / `max_collections` at collection
creation, and `max_vectors_per_collection` / `max_payload_size` /
`max_perfect_mode_vectors` at the cold ingest/search boundary inside the
`Collection` (off the hot path), covering the Point upsert, zero-copy raw
bulk, graph node-write, and filtered/unfiltered search paths. An operation
that would exceed a cap is rejected with `Error::GuardRail` (`VELES-027`)
naming the actual value and the `limits.<field>` to raise; the engine never
silently clamps. Two intentional scoping notes: (1) `max_vectors_per_collection`
is a conservative O(1) pre-count (`stored + batch`) that treats every incoming
point as net-new, so a collection exactly at the cap may reject a pure in-place
update batch — raise the cap to update at the limit; (2) vector-less graph node
writes do not increment the vector count, so `max_vectors_per_collection` does
not apply to pure-graph node ingest (only `max_payload_size` does there).

### 11. `AllocGuard` per-allocation ceiling

**Status**: resolved (backstop). Source: `crates/velesdb-core/src/alloc_guard.rs` (`DEFAULT_ALLOC_BYTE_LIMIT = 1 TiB`).

Every raw aligned allocation is capped at a process-wide per-allocation ceiling
of **1 TiB**, configurable at runtime via `set_alloc_byte_limit`. This is a
deliberately high *backstop* against arithmetic-wrapped or pathological sizes; it
is far above any single contiguous buffer VelesDB legitimately allocates, so it
never rejects a real index. Primary defense against untrusted sizes is the
per-artifact load-time validation (file-length-bounded counts).

---

## Hybrid search / fusion

### `FUSION(maximum)` / `FUSION(average)` mix raw score scales (BM25 dominates)

**Status**: documented design choice (not a bug). Sources: `crates/velesdb-core/src/fusion/strategy.rs` (`fuse_maximum`, `fuse_average` — no normalization; `fuse_rsf` → `min_max_normalize`), `crates/velesdb-core/src/collection/search/text_fusion.rs` (routes `maximum`/`average`/`rsf` to score-level fusion of the raw vector-similarity and BM25 streams).

**Symptom**: in a hybrid query fusing a vector branch with a text branch — e.g.
`WHERE vector NEAR $v AND content MATCH '...' USING FUSION(strategy = 'maximum')`
(or `'average'`) — the fused ranking is dominated by the text (BM25) results,
and the vector branch has little or no visible influence.

**Why**: `maximum` and `average` operate on the **raw** per-branch scores with
no normalization. Vector similarity is bounded (cosine ∈ [-1, 1]) while BM25 is
unbounded (routinely > 1, often 5–20 on longer queries), so under `maximum` the
BM25 score almost always wins, and under `average` it dwarfs the vector
contribution. These strategies are designed for branches whose scores share a
scale (e.g. two dense-vector branches over the same metric); the engine
deliberately does not second-guess the caller by normalizing behind their back.

**Recommendation**: for mixed-scale hybrids (vector + BM25), use
`FUSION(strategy = 'rrf')` — rank-based, therefore insensitive to score scale —
or `FUSION(strategy = 'rsf', dense_weight = ..., sparse_weight = ...)`, which
min-max normalizes each branch to [0, 1] before the weighted sum. Reserve
`maximum`/`average` for branches with commensurable scores. See the
scale-mixing caveat in [`VELESQL_SPEC.md` → USING FUSION](../VELESQL_SPEC.md#using-fusion----hybrid-search-v20).

---

## Ecosystem / interop

### 12. String → u64 point-ID hashing differs across components

**Status**: documented trade-off (intentional; re-audited for issue #1542,
2026-07-23). Sources: `crates/velesdb-core/src/wire/stable_hash.rs`
(`hash_id`/`hash_id_bytes`, the canonical FNV-1a derivation — "the single
authoritative source for VelesDB's stable string→u64 derivation");
`crates/velesdb-memory/src/id.rs` (`stable_id`/`stable_id_bytes`, delegates to
core); `crates/velesdb-migrate/src/pipeline.rs` (`fnv1a64`, delegates to core)
and `crates/velesdb-migrate/src/pipeline_points.rs` (`stable_point_id`);
`integrations/common/src/velesdb_common/ids.py` (`stable_hash_id`, the single
source shared by LangChain, LlamaIndex, **and** Haystack since 2026-06-14);
`integrations/haystack/src/haystack_velesdb/document_store.py` (imports
`stable_hash_id` — no forked copy).

VelesDB point IDs are `u64`. Components that ingest documents keyed by an
arbitrary string derive the numeric ID with **three intentionally different**
semantics:

| Component | Function | Strategy |
|-----------|----------|----------|
| Core / `velesdb-memory` / `velesdb-migrate`'s non-numeric fallback | `velesdb_core::hash_id` (canonical); `velesdb-memory::id::stable_id`, `velesdb-migrate::pipeline::fnv1a64` delegate to it | FNV-1a 64-bit over the UTF-8 (or raw) bytes — full unsigned 64-bit output |
| `velesdb-migrate` (`stable_point_id`) | numeric-preserve fast-path over the FNV-1a fallback above | numeric strings (`"12345"`) parsed **directly** to `u64`; only non-numeric strings fall through to FNV-1a |
| LangChain / LlamaIndex / Haystack | `velesdb_common.ids.stable_hash_id` (shared, default) | SHA-256 of the UTF-8 string, top 8 bytes, sign bit cleared → positive 63-bit ID |

**Since issue #1542**, `velesdb-memory` and `velesdb-migrate` no longer
re-declare their own FNV-1a constants: both delegate to the single exported
`velesdb_core::hash_id_bytes` fold, so core/memory/migrate's FNV-1a output is
now provably one implementation, not three independently-maintained copies
that could silently drift from each other. This changed **nothing** about
the derived `u64` values (see the golden-vector regression tests added
alongside the delegation in each crate) — it only removed the duplication
risk. It did **not** change the ecosystem-level divergence described below.

`velesdb-migrate`'s numeric-preserve fast-path is a deliberate **third**
semantics layered on top of FNV-1a, not a bug: it parses numeric IDs
verbatim so a source row keyed `"12345"` maps to point `12345`, and its
FNV-1a fallback for non-numeric IDs is frozen for **checkpoint-resumable**
migrations (changing either would re-key already-inserted points and corrupt
a resumed run — see the stability notes in `pipeline_points.rs`).

The Python integrations' SHA-256 default is a **separate divergence**,
distinct from the FNV-1a-vs-numeric-fast-path split above: it does not agree
with core's FNV-1a for the same string, by design — see the rationale below.
Callers who need a Python-derived ID to agree with core/`velesdb-migrate`'s
FNV-1a output for the same string can opt in with
`stable_hash_id(value, algorithm="fnv1a")` (added in #1542;
`velesdb_common.ids` module docstring has the full contract). Since the
binding exposes `velesdb.hash_id` (velesdb 8.0.0), that path *is*
`velesdb_core::hash_id`, called through the binding: the MIT package no
longer carries its own FNV-1a, and raises `ImportError` with an older wheel
rather than derive the id another way. This is
**opt-in only** — the SHA-256 default is unchanged and MUST stay unchanged:
aligning the default to FNV-1a would change the `u64` derived from every
string ID already stored through these integrations, silently orphaning
existing LangChain/LlamaIndex/Haystack collections. `algorithm="fnv1a"` does
not change point-ID collisions with `velesdb-migrate`'s numeric fast-path
either — it only aligns with FNV-1a for non-numeric-looking strings.

**User impact**: the *same* logical document can land under **different point
IDs** depending on the ingestion path. A corpus loaded via `velesdb-migrate`
and the same corpus loaded via the LangChain/LlamaIndex/Haystack vector store
(with the SHA-256 default) will not share point IDs, so cross-referencing or
de-duplicating across the two paths by point ID is not reliable. Pick a
single ingestion path per collection, use `algorithm="fnv1a"` on the Python
side when the interop case calls for it (understanding it changes the IDs
the integration derives), or map on a payload field (e.g. a stored
`source_id`) rather than on the numeric point ID.

**Possible future alignment path** (not implemented, tracked as a follow-up
in issue #1542's discussion): a major-version release of the Python
integrations could flip `stable_hash_id`'s default to `"fnv1a"` behind an
explicit migration story — e.g. a one-time re-key utility that re-derives
every stored point's ID from its original string under the new algorithm and
rewrites the collection, shipped alongside a deprecation window where both
algorithms' old-ID lookups are supported. This is a breaking, opt-in,
explicitly-versioned change for users with existing data — never a silent
default flip — so it is deliberately out of scope for this fix.

---

## Tooling / test coverage

### 13. VelesQL executor conformance (core, WASM, CLI)

**Status**: resolved (2026-06-20). Sources: `crates/velesdb-core/tests/velesql_executor_conformance.rs`, `crates/velesdb-cli/tests/velesql_executor_conformance.rs`, `crates/velesdb-wasm/src/velesql_executor_conformance_tests.rs` + the shared `conformance/velesql_executor_cases.json`; parser layer `crates/velesdb-{wasm,cli}/tests/velesql_parser_conformance.rs`; server REST-contract layer `crates/velesdb-server/tests/velesql_conformance_tests.rs`.

The shared VelesQL conformance fixtures come in layers. The
`velesql_parser_cases.json` layer (does this query parse?) is checked across
**core, WASM, and CLI**. The `velesql_contract_cases.json` layer (does this
query *execute* and return the contracted result/error shape over REST?) is
exercised at the **server** runtime. The `velesql_executor_cases.json` layer
(does this query produce the exact result **rows / counts / ordering**?) is now
run by all three executors — **core, CLI, and WASM** — with goldens derived from
`velesdb-core` as the source of truth.

**Architecture note**: the three executors are *not* the same code path. The CLI
delegates SELECT execution to `velesdb-core` (`Database::execute_query`), so it
inherits core behaviour directly. WASM runs its **own** independent SELECT/ORDER
BY pipeline (`velesql_select` / `velesql_orderby`), sharing only the AST/parser
with core — which is exactly why a per-runtime executor golden has real value:
it pins the WASM result set against core rather than assuming shared-executor
equivalence.

**Coverage** (`conformance/velesql_executor_cases.json`, cases X001–X010 plus
the B001 regression lock): scalar string-equality and integer-range WHERE
filters, conjunctive (AND) filters, single- and multi-column ORDER BY in mixed
directions, the deterministic ascending-id tie-break, and bounded top-k
(`ORDER BY ... LIMIT k`, both ASC and DESC). A result-shape divergence specific
to the WASM or CLI surface now fails CI rather than going unnoticed.

**Extended coverage (issue #1544, fixture v2.0.0)**: the original 10 cases were
all scalar WHERE + ORDER BY + LIMIT — a thin slice next to the 134
parser-conformance cases. The fixture now also carries, checked against
**core and WASM** (the CLI layer is unchanged — it only reads `dataset` /
`cases` / `known_bugs`, so it keeps validating the original cases plus the new
scalar-expression ones below, which use the same single-collection dataset):

- `cases` X011–X014: WHERE-expression evaluation (`BETWEEN`, parenthesized
  `AND`/`OR`, `NOT`, `IN`) — safe for CLI's strict-order comparison, so these
  run on all three executors.
- `join_cases` J001–J018: `JOIN ... ON` (both condition-side orders on both
  engines — J005 locks the joined-table-first order, issue #1555) and
  `JOIN ... USING (col)`; J006–J010 window, order and filter the joined rows;
  J011–J018 join on a column no index covers and run RIGHT and FULL joins,
  `id = id`, a LIMIT, a base WHERE and a later join included (D014).
- `aggregate_cases` G001–G005: `GROUP BY` / `HAVING` / `COUNT` / `SUM` /
  `LIMIT`, checked via `Database::execute_aggregate` on core (not
  `execute_query`, which only groups when combined with vector `NEAR`
  search) and via the default SELECT pipeline on WASM. G005 (issue #1556)
  locks `LIMIT` truncation on grouped results — formerly D006 below, now
  resolved on both engines. G006–G007 lock `ORDER BY COUNT(*)` /
  `ORDER BY AVG(col)` when the SELECT stores that aggregate under an `AS`
  alias, G008 a `HAVING` on an aggregate the SELECT does not list, G009
  an ORDER BY name resolving to a SELECT alias before a payload field, and
  G010 the default names of unaliased aggregates, the same in both engines;
  G011 `COUNT(column)` over a string column, G012 a selected column outside
  `GROUP BY` (not output), G013 `GROUP BY id` (the point id), G014–G015 the
  `NULL` group last under `ASC` and first under `DESC`, G016 `FIRST(col)` in
  a SQL `GROUP BY` (the row with the smallest point id), G017 an aggregate
  named `score` in a SQL `GROUP BY`, G018 groups an ORDER BY ties ordered by
  `GROUP BY` key, G019 the default order (`GROUP BY` key ascending), G020
  HAVING's `AND` binding tighter than `OR` and G021 an aggregate whose WHERE
  reads `id` as the point id.
- `setops_cases` S001–S008: `UNION` / `INTERSECT` / `EXCEPT`, ids in order:
  the compound's window, the last operand's own clauses, value identity and
  score ranking in the metric's direction (D003, resolved).
- `match_cases` M001–M002: 1- and 2-hop `MATCH`, with per-executor query text
  (see D004 below).

**Fixture v2.1.0 (2026-10-29)** adds the statement families the WASM executor
implements on its own modules (`velesql_similarity`, `velesql_fused`,
`velesql_update`, `velesql_delete`, DISTINCT), again checked against **core and
WASM**, plus more scalar cases the CLI runs too:

- `cases` X015–X020: `LIKE` (`%` and `_`), `ILIKE`, and `OFFSET` with and
  without `LIMIT`, including an offset past the end.
- `cases` X021–X022: `vector NEAR` under `OR`, alone and inside an `AND`. The
  NEAR leaf is TRUE in a boolean context and its ranking orders the rows, on
  all three executors.
- `near_cases` N001–N012: `NEAR` ranking with `LIMIT`/`OFFSET`, hybrid
  `NEAR` + metadata, `ORDER BY similarity()` or a column over `NEAR` hits, and
  `similarity()` thresholds with and without `NEAR`. Each case also asserts the
  rows' scores (`expect_scores`, within 1e-5); the vectors are bound from the
  fixture's `query_params` and chosen so no two points tie.
- `fusion_cases` F001–F006: `NEAR_FUSED` with the default, `rrf` (with an
  explicit `k`), `average` and `maximum` strategies, with a metadata filter,
  and with a trailing `USING FUSION` clause; ids and fused scores.
- `rejected_cases` R001–R016: queries both engines must refuse, each with the
  `expected_code` both must report — `NEAR_FUSED` with
  `weighted`/`weighted_rrf`/`rsf` and `USING FUSION` over a single `NEAR`
  (V012), a MATCH `ORDER BY` of an
  aggregate or a bare name (R005–R009, V015), a `GROUP BY` ordered by an
  aggregate the SELECT does not list (R010, V016), output columns sharing
  a name, an aggregate named `score` in a vector `GROUP BY` included
  (R011–R013, V017), a HAVING with a non-numeric threshold or without
  `GROUP BY` (R014–R015, V018), and an aggregation as an operand of a
  compound (R032, V019).
- `null_order_cases` O001–O003: a plain SELECT whose ORDER BY key is missing
  on a row, which sorts last under `ASC` and first under `DESC` (O001–O002),
  and WHERE / ORDER BY `id` reading the point id over the `tickets`
  collection, whose payloads carry an `id` of their own (O003).
- `vector_group_cases` V001–V010: a vector `GROUP BY` (`NEAR` + `GROUP BY`)
  ordered by `similarity()` (each group's best score) and by a SELECT
  aggregate, every aggregate per group with each group's id and score
  (V004), `HAVING` (V005), the default order (V006), and a Euclidean
  collection (`docs_l2`, V007–V008) whose nearest group comes first and whose
  rows without the `GROUP BY` field form the `NULL` group, ordered last
  ascending and first descending (V009–V010).
- `dml_cases` W001–W008: `UPDATE` / `DELETE` statements run on a fresh copy of
  the dataset, then a SELECT (or a `NEAR`) is asserted.
- `projection_cases` P001–P005: `SELECT DISTINCT` with `ORDER BY`, `LIMIT`, a
  filter and `NEAR`, and a named-column projection, compared as projected rows
  (core's `project_results` on core, the row JSON on WASM).

`documented_divergences` (informational entries in the same JSON file, not
pass/fail cases) record real, currently-existing core↔WASM behavioural gaps
discovered while building this coverage, so they're visible instead of
silently relied upon:

- ~~D001~~ — **fixed in 8.0.0**: WASM names an unaliased aggregate as core
  does (`"count"`, `"sum_year"`, through `AggregateFunction::result_key`)
  instead of `"count(*)"` / `"sum(year)"`. Locked by `aggregate_cases` G010.
- ~~D002~~ — **fixed 2026-07-24** (issue #1555): WASM's `equality_keys` now
  orients the `ON` condition by which side names the joined table (alias or
  raw table name), mirroring core's `normalize_join_condition` — both
  condition-side orders resolve identically. Locked by `join_cases` J005
  above and the parity test
  (`test_wasm_join_condition_side_order_parity_1555` in
  `crates/velesdb-wasm/src/velesql_executor_conformance_tests.rs`).
- ~~D003~~ — **fixed 2026-11-15**: both engines run
  `velesql::execute_compound`, which defines the row order (the window's
  `ORDER BY`, else score in the metric's direction, ties in the order met).
  `setops_cases` assert ids in order.
- **D004** — core treats vector-collection points as graph nodes (MATCH is
  `SELECT ... FROM <coll> WHERE MATCH (...)`); WASM keeps a separate
  in-memory graph store addressed via `@collection` annotations and the
  standalone `MATCH ... RETURN` form. An accepted architectural difference,
  not a bug.
- ~~D005~~ — **fixed 2026-11-16**: multi-query `relative_score` / `rsf`
  fusion ranks the same in every engine. Core's `RelativeScore` dropped every
  branch past the second (one per query vector of `multi_query_search`), and
  WASM averaged each document over the branches it appeared in. Core now
  fuses every branch — its dense and sparse weights for two, `1/N` each
  beyond, unequal weights over 3+ branches refused — and WASM runs it.
- ~~D006~~ — **fixed 2026-07-24** (issue #1556):
  `Collection::build_grouped_results` now applies `OFFSET`/`LIMIT` to grouped
  results after `ORDER BY`, matching the WASM aggregate pipeline (no default
  cap — a LIMIT-less `GROUP BY` still returns every group). Locked by
  `aggregate_cases` G005 above and
  `crates/velesdb-core/tests/velesql_group_by_limit.rs`.
- ~~D007~~ — **fixed 2026-11-16**: `DELETE` removes the rows any metadata
  `WHERE` selects on both engines (core accepted only `id` predicates).
  Locked by `dml_cases` W010.
- ~~D008~~ — **fixed 2026-11-16**: `UPDATE ... SET vector = ...` replaces the
  embedding on both engines. Locked by `dml_cases` W009.
- ~~D009~~ — **fixed 2026-11-15**: a row no vector ranked scores
  `velesql::METADATA_MATCH_SCORE` (1.0) on both engines. Locked by
  `near_cases` N023.
- ~~D010~~ — **fixed 2026-10-29**: the WASM executor now runs core's
  `QueryValidator`, so it refuses `USING FUSION` over a single `NEAR` and
  `NEAR_FUSED` with `weighted`/`rsf` (V012) instead of answering them. Locked
  by `rejected_cases` R001–R004 (plus R016 for `weighted_rrf`, which #2369
  added to the same rejection).
- ~~D011~~ — **fixed 2026-10-29**: a WASM `similarity()` threshold without
  `NEAR` ranks the rows by that similarity and carries it as their score
  (`near_cases` N009–N012).
- ~~D012~~ — **fixed 2026-10-29**: WASM `SELECT DISTINCT` goes through core's
  `velesql::distinct_evaluator::apply_distinct` in the plain SELECT pipeline,
  so `ORDER BY` and the default `LIMIT` apply (`projection_cases` P001–P004).
- ~~D014~~ — **fixed 2026-11-16**: both engines run one JOIN algorithm,
  `velesql::hash_join`, on any column, indexed or not, for INNER, LEFT, RIGHT
  and FULL joins. Core refused a non-primary-key column no index covered,
  and RIGHT/FULL on anything but the primary key; WASM refused RIGHT and
  FULL. Locked by `join_cases` J011–J018.

### Large production files vs the NLOC/complexity gate (audit F-5.13)

**Status**: documented (governance clarification). Sources: [`QUALITY_BAR.md`](../../QUALITY_BAR.md) Gates 5–6, [`.codacy.yml`](../../.codacy.yml) `engines.lizard.exclude_paths`.

The enforced Codacy metric is **per-function**: cyclomatic complexity ≤ 8 and function NLOC ≤ 50. There is no hard file-length gate — a file can be large yet fully compliant if it is a set of small functions or is comment-dense. So raw line count is not, by itself, a violation.

Several production files exceed ~900 raw lines (e.g. `tauri-plugin-velesdb/src/{types,commands}.rs`; `velesdb-python/src/{agent.rs, collection/search.rs}`; `velesql/.../match_dispatch.rs`; `velesdb-server/src/config.rs`). They fall into two buckets:

- **Covered by an exclusion**: the tauri-plugin files via the `crates/tauri-plugin-velesdb/src/**` lizard glob.
- **Compliant without an exclusion**: the rest — their individual functions stay within CC ≤ 8 / NLOC ≤ 50, which is why `main` ships Codacy-green. They are intentionally **not** added to `.codacy.yml`, because a blanket file exclusion would suppress genuine future per-function findings in them.

The rule of thumb when adding a large file: only list it under `engines.lizard.exclude_paths` (with a rationale) if a **specific function** legitimately exceeds the per-function budget; never to silence file size alone.

---

## Bindings / SDK architecture

### 14. `MobileGraphStore` delegates to core's graph collection (resolved)

**Status**: resolved. Source: `crates/velesdb-mobile/src/graph.rs` (`MobileGraphStore`, a handle on `velesdb_core::GraphCollection`) and `crates/velesdb-mobile/src/graph_payload.rs` (record ↔ node payload mapping, legacy snapshot import).

The mobile SDK's `MobileGraphStore` used to be a self-contained in-memory graph
engine (node/edge maps, its own BFS/DFS, a JSON `save`/`load`), kept apart from
core on the grounds that mobile needed a graph with no filesystem path. That
reasoning did not hold: every mobile app already opens a `VelesDatabase` at a
path, and the fork's semantics drifted from core's (multi-source BFS
deduplicated by node instead of by path; edges to unknown nodes were accepted).
The store is now obtained with `VelesDatabase::get_graph_store(name)` and is the
graph of a core graph collection: storage, BFS, DFS and multi-source BFS are
core's, nodes are stored as payloads carrying core's `_labels` so VelesQL
`MATCH` sees them, and every read passes the observer read gate.

**User impact**: a breaking change for Swift/Kotlin callers, listed in the
CHANGELOG with its migration path; a graph saved by the old `save(path)` is
loaded once with `importSnapshot(path)`. The record types stay pinned to core
through the `From<velesdb_core::GraphNode / GraphEdge / TraversalResult>`
conversions in `graph.rs`.

---

## Reading this document

Each entry states:

- **Status**: open / partial / documented / resolved / pre-existing.
- **Source**: the file or line referenced in code.
- **User impact**: what an operator or integrator actually sees.
- **Resolution path or workaround** where applicable.

For product-level scope boundaries (single-writer, no replication, RBAC scope, WASM hop-limit, benchmark infrastructure), see the [README "Known Limitations" section](../../README.md#known-limitations).
