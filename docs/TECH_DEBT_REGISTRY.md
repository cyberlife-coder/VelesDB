# Tech-debt registry

This document tracks architectural decisions that are deliberately
deferred and known tech-debt items that the codebase is aware of but
has not yet resolved. Each entry links the related audit finding, the
mitigation currently in place, and the post-seed remediation plan.

> Looking for the architecture itself? See [`ARCHITECTURE.md`](../ARCHITECTURE.md)
> at the repo root (15-minute narrative gateway) and
> [`docs/reference/ARCHITECTURE.md`](reference/ARCHITECTURE.md) (comprehensive
> deep dive with diagrams). This file lived at `docs/ARCHITECTURE.md` until
> 2026-08; it is a registry of intentional open items, not an overview.

---

## F2.2 — `AnyCollection` variant-access API & unchecked cross-cast

**Audit finding**: F2.2 of the pre-seed audit (internal report, not kept in this repository).

**Summary**: the `AnyCollection` enum exposes a method that consumes
the enum and returns a `VectorCollection` newtype regardless of the
actual variant. For `AnyCollection::Vector(c)` this is a genuine move
of the inner `VectorCollection`. For `AnyCollection::Graph(c)` and
`AnyCollection::Metadata(c)` the method re-wraps the inner
`Arc<Collection>` in a `VectorCollection { inner }` newtype without
any runtime check. Downstream code that then invokes a vector-specific
method (`search`, `upsert`, `search_with_quality`, etc.) on the
result observes either empty results or state that was not intended
for public consumption. The operation is not memory-unsafe, but it is
logically unsound.

**Why this shape exists**: the three downstream SDK bindings (Python,
Mobile, Tauri) expose a single `Collection` type to end users. Having
separate `VectorCollection`, `GraphCollection`, and `MetadataCollection`
types at the binding surface would triple the number of exported
classes and require a discriminator enum in the public API. The
unchecked cast was introduced as a short-term convenience so those
bindings could share a single type.

**v1.13.0 resolution** (shipped):

The API was redesigned to match the std `Result` / `Option` / `Any`
idiom for enum-variant access:

1. **Safe borrows** — `as_vector(&self) -> Option<&VectorCollection>`,
   `as_vector_mut(&mut self)`, plus `as_graph*` and `as_metadata*`
   counterparts. Zero-cost: match + reference, no allocation.
2. **Safe consuming** — `into_vector(self) -> Result<VectorCollection, Self>`,
   plus `into_graph` and `into_metadata`. Wrong variant returns
   `Err(self)` so the caller recovers ownership.
3. **Variant discriminants** — `is_vector`, `is_graph`, `is_metadata`
   round out the matrix.
4. **Facade escape hatch (removed, R1.4)** — the previous
   `as_vector_collection_unchecked` / `into_vector_collection` became
   `into_vector_unchecked`, then (audit **P0**, PR #1383) the **safe**
   `into_vector_facade(self) -> VectorCollection`. That untyped facade — which
   coerced *any* variant into a `VectorCollection` — has now been removed
   (R1.4). The Python binding's two call-sites (`get_collection`,
   `create_metadata_collection`) share one wrapping helper that discriminates
   the real variant with a flat match (`match any_coll { AnyCollection::Vector(v) => …,
   AnyCollection::Graph(g) => g.into_vector_view(), AnyCollection::Metadata(m)
   => m.into_vector_view(), _ => /* fail-closed error */ }`), so the
   captured `CollectionKind` is derived from the actual variant and can no
   longer diverge from it (the `_` arm is the fail-closed path required by
   `#[non_exhaustive]` for any future variant). The structural re-wrap of a
   graph/metadata store into the `VectorCollection` newtype that the single
   Python `Collection` type holds now lives on the concrete newtypes as
   `GraphCollection::into_vector_view` / `MetadataCollection::into_vector_view`
   — an ordinary value move over the shared `inner: Collection`, honestly
   scoped and *not* asserting vector kind. Vector-only ops remain gated by the
   captured kind via `Collection::ensure_vector`.
5. The velesdb-mobile and tauri-plugin-velesdb bindings migrated to
   the safe `into_vector()` API — the Rust error path already
   existed in both bindings, so the variant check became free.

**Post-seed resolution** (tracked as the F2.2 EPIC — [issue #1384](https://github.com/cyberlife-coder/VelesDB/issues/1384)):

The correct long-term fix is to split the `Collection` god-object
into three genuinely distinct types with distinct public APIs. Note the three
newtypes (`VectorCollection`/`GraphCollection`/`MetadataCollection`) already
exist as distinct wrappers; the remaining debt is that they still share **one
38-field `Collection` backing store**, so the EPIC is to separate that store:

1. `VectorCollection` retains the vector search surface.
2. `GraphCollection` exposes only graph operations (traversal, edge
   CRUD, node CRUD, BFS/DFS, graph schema).
3. `MetadataCollection` exposes only payload CRUD and VelesQL query
   execution, with no vector or graph surface.

The SDK bindings would then expose a sum type (enum) or union
interface that forces callers to discriminate the kind before
invoking any operation. This is estimated at 2-4 weeks of core
refactoring and is deliberately out of scope for the pre-seed
remediation cycle. The untyped `into_vector_facade` coercion is already gone
(R1.4 — see point 4 above for the full account); the remaining EPIC work is to
have the binding hold a kind-discriminated collection directly instead of a
`VectorCollection` newtype at all.

**When to revisit**: post-seed, within the first 4 weeks of the
architecture cleanup milestone. Concrete plan, blast radius, and incremental
sequencing are captured in [issue #1384](https://github.com/cyberlife-coder/VelesDB/issues/1384).

**EPIC #1384 resolution (final)** — *organized to the maximum structurally
sound point; per-kind exclusive ownership is infeasible and this is by design,
not incomplete work.*

The god-object was **organized**, not decomposed, and that is the correct
end state. Shipped increments:

- **R1.1** — the ~38 shared fields were grouped into six named concern
  sub-structs (`StorageState`, `GraphStore`, `QueryState`,
  `GenerationCounters`, `StreamingState`, `RuntimeGuards`) with the lock
  ordering preserved verbatim (`collection/types.rs`).
- **R1.2a** — `order_by_advisor` was reclassified out of the graph cluster
  into `QueryState`: it is a generic `ORDER BY` scan concern reached on any
  kind, not graph state (`collection/types.rs:364`).
- **R1.2b** — the graph cluster became a shared `Arc<GraphStore>` handle on
  `Collection` so graph state can be shared without an exclusive move
  (`collection/types.rs:283`, `:536`).
- **R1.2c** — **cancelled (no-op).** Investigation proved the `AnyCollection`
  edge ops (`add_edge` / `remove_edge` / `get_outgoing_edges` / `max_edge_id` /
  `edge_exists`) are legitimately shared: edges live on the base
  `Collection`'s edge store and work on every kind. Gating the graph would
  break shipped features — agent-memory relations on a `VectorCollection`
  (`velesdb-memory/src/service.rs`), the REST `/relations` endpoint on any
  kind (`velesdb-server/src/handlers/points/relations.rs`), and
  `VectorCollection::{add_edge,remove_edge,get_outgoing_edges}`
  (`collection/vector_collection/crud.rs:155`).
- **R1.4** — the untyped `into_vector_facade` coercion was removed (point 4
  above).

**Why exclusive per-kind stores are infeasible.** A true decomposition would
require each kind to *own* a disjoint slice of state. The state is not
disjoint — three clusters are cross-cutting and reached through generic
`&Collection` methods that serve all three kinds:

1. **Edge / graph state (`Arc<GraphStore>`)** — `self.graph.*` is read and
   written from kind-agnostic paths: label-index maintenance on *every*
   upsert (`collection/core/crud.rs:318,414,436`,
   `core/crud_bulk.rs:309`, `core/bulk_import.rs:342`), graph-property index
   wiring, MATCH execution (`search/query/match_exec/mod.rs:281`,
   `.../where_eval.rs:308,386`), and the whole `core/graph_api.rs` surface.
   Edges are a first-class feature on `VectorCollection` and via REST on any
   kind, so `graph` cannot be removed from `Collection` or moved exclusively
   into `GraphCollection`.
2. **`label_index`** — updated on every upsert regardless of kind
   (`core/crud.rs`, `core/crud_bulk.rs`, `core/bulk_import.rs`); a shared
   index, not graph-exclusive.
3. **Query-execution state (`QueryState`)** — `secondary_indexes`,
   `query_planner`, `query_cache`, `cached_stats`, `stats_io_mutex`,
   `sparse_indexes` are the shared query engine. `secondary_indexes` is
   maintained by generic CRUD indexing and consulted by both metadata filters
   and vector-collection filtered search; `query_planner` / `query_cache`
   back `execute_query` for all three kinds; `sparse_indexes` is read
   directly by `VectorCollection` search (`vector_collection/search.rs:284`).
   None is metadata-only.

**R1.2d (GraphCollection ownership of graph state) — no-op, documented.**
`GraphCollection` is a pure newtype (`inner: Collection`) that reaches all
graph state through `Collection`'s graph API methods and never touches
`inner.graph` directly (`collection/graph_collection.rs`,
`graph_collection_query.rs`). It therefore *already* holds the shared graph
handle transitively via R1.2b. Adding an explicit `graph_store()` accessor
would be unused (dead-code) and change no behavior. The shared-`Arc` ownership
R1.2b established is exactly the "shared, not exclusive" ownership the plan
anticipated as acceptable — there is nothing further to move.

**R1.3 (MetadataCollection ownership of query/metadata state) — no-op,
documented.** `MetadataCollection` is likewise a pure newtype delegating every
operation via `inner.<method>`, with no fields of its own and no direct
`inner.query` access (`collection/metadata_collection.rs`). Every `QueryState`
field is shared query-execution machinery reached by `Collection`'s generic
core/search paths (and, for `sparse_indexes`, by `VectorCollection` search).
No genuinely metadata-only slice exists to relocate.

**Status: RESOLVED.** The `Collection` internals are organized to the maximum
structurally sound point (six named concern sub-structs, shared graph state
behind an `Arc`, generic advisor state reclassified, the untyped facade
removed). Full per-kind exclusive decomposition is **structurally infeasible**
because edge/graph state, `label_index`, and the query engine
(`secondary_indexes` / `query_planner` / `query_cache`) are legitimately shared
across all three kinds. The distinct public surfaces (`VectorCollection` /
`GraphCollection` / `MetadataCollection`) already provide kind-scoped APIs; the
shared backing store is a deliberate, honest design choice, not residual debt.

## A score variable reads a score it does not name

**Finding.** VelesQL has five score variables (`vector_score`, `bm25_score`,
`sparse_score`, `graph_score`, `fused_score`). The engine records a component
on a row in two cases only, `vector_score` for a dense search and `bm25_score`
for a text `MATCH`, and `ScoreContext::resolve_variable`
(`crates/velesdb-core/src/velesql/score_context.rs`) gives the row's primary
score to every component variable of a row that carries no record. Three kinds
of rows are in that case and answer a name with another score:

| Rows | What every component variable reads | Where the record is lost |
|------|-------------------------------------|--------------------------|
| Fused from `NEAR` and `SPARSE_NEAR` | the fused score, `vector_score` and `sparse_score` included | the fusion builds untagged results (`collection/search/query/hybrid_sparse.rs`) |
| `NEAR_FUSED` | the fused score | `fused_dispatch.rs` routes to `multi_query_search`, which returns untagged results |
| Ordered by a graph `MATCH` (arithmetic `ORDER BY`) | the `similarity()` score, or `0` when the statement has none; `graph_score` and `bm25_score` included | `match_exec/order_by.rs` builds its context with `ScoreContext::new`, which carries no component |

On a `SPARSE_NEAR` row the same fallback makes `sparse_score` read the sparse
score, which is the one case where it gives the expected value; `vector_score`
and `bm25_score` read it too.

**Mitigation in place.** `docs/VELESQL_SPEC.md` (Score Variables) prints what
each variable reads for each kind of statement, and
`crates/velesdb-core/tests/score_variable_doc_table.rs` holds that table to the
engine, so a change of behaviour and the page move together.

**Remediation.** A core change, outside the documentation branch that
registered this entry: tag fused rows with the components that went into the
fusion (`vector_score`, and a recorded `sparse_score`), give the graph `MATCH`
ordering the row's real components, and decide what a variable with no
component on the row is: `0` everywhere, or a refusal at validation, as the
bare form already is in a graph `MATCH` (`V015`). The table of the spec and
its test then change in the same pull request.

**Status: OPEN.**

---

## Contract rules held by review — six rules no CI job checks

**Finding.** `AGENTS.md` lists six rules under "Held by review": a pull
request that breaks one still gets a green `CI Success`, the one required
check of `develop` and `main`.

| Rule | What reports on it today | What does not |
|------|--------------------------|---------------|
| Cyclomatic complexity ≤ 8 | Codacy Cloud, on each pull request | its verdict is not an input of `CI Success` |
| Function NLOC ≤ 50 | Codacy Cloud, on each pull request | same |
| Code duplication < 2% | Codacy Cloud; jscpd in `scripts/local-ci.ps1` | no job runs jscpd |
| File NLOC ≤ 500 | nothing (the measure below was taken by hand) | the `lint` job holds a 1000-line budget (`scripts/check-file-budgets.py`), not this one |
| No std clock in wasm-reachable code | the wasm-bindgen suites of `wasm-check`, on the paths they execute | a call on a path no suite runs |
| Locks: `parking_lot` only in production code | nothing | no job greps for `std::sync` locks |

**Mitigation in place.** The rules are stated apart from the CI-enforced list,
so that list is what its title says, and
`scripts/tests/test_local_command_contract.py` refuses a rule in the enforced
list that names no job `CI Success` needs.

**Remediation.** A rule leaves this entry when a job that `CI Success` reads
fails on a breach of it — a lizard pass for the three size and complexity
rules, a duplication pass, a source check for the clock and for the lock
crate — and its bullet in `AGENTS.md` then moves to the enforced list with the
name of that job. Until then the entry stays open: these are rules a merge can
break unseen.

**Status: OPEN.**

---

## Production files over 500 NLOC

**Finding.** The contract's target is 500 NLOC per production file, and no
job measures it. Measured on 2026-12-14 with lizard 1.26.1 over the 924 Rust
files tracked under `crates/*/src` that are not test files (`*_tests.rs`,
`*_test.rs`, `tests.rs`, a `tests/` directory, `test_*.rs`): 19 files are over
the target. Eight of them sit under an exclusion of
[`.codacy.yml`](../.codacy.yml) — the global `exclude_paths`, or the list of
its Lizard engine — and eleven under none.

| File | NLOC | Exclusion in `.codacy.yml` |
|------|------|----------------------------|
| `crates/tauri-plugin-velesdb/src/commands.rs` | 669 | Lizard list: `crates/tauri-plugin-velesdb/src/**` |
| `crates/velesdb-core/src/index/hnsw/native/graph_io.rs` | 605 | Lizard list, by path |
| `crates/velesdb-core/src/collection/core/lifecycle.rs` | 586 | — |
| `crates/velesdb-core/src/agent/memory_helpers.rs` | 584 | — |
| `crates/velesdb-node/src/lib.rs` | 567 | — |
| `crates/velesdb-core/src/simd_native/x86_avx512.rs` | 563 | global list: `crates/velesdb-core/src/simd_native/**` |
| `crates/velesdb-memory/src/context/memory_bridge_compile.rs` | 555 | — |
| `crates/velesdb-python/src/collection/search.rs` | 554 | global list: `crates/velesdb-python/**` |
| `crates/velesdb-memory/src/context/segment.rs` | 551 | — |
| `crates/velesdb-python/src/agent.rs` | 549 | global list: `crates/velesdb-python/**` |
| `crates/velesdb-core/src/agent/semantic_memory.rs` | 537 | — |
| `crates/velesdb-memory/src/service_graph_wiring.rs` | 528 | — |
| `crates/velesdb-memory/src/mcp.rs` | 520 | — |
| `crates/velesdb-wasm/src/velesql_match.rs` | 518 | global list: `crates/velesdb-wasm/**` |
| `crates/velesdb-memory/src/service.rs` | 517 | — |
| `crates/velesdb-migrate/src/connectors/redis.rs` | 513 | Lizard list: `crates/velesdb-migrate/src/**` |
| `crates/velesdb-cli/src/repl_collection_cmds.rs` | 511 | Lizard list: `crates/velesdb-cli/src/**` |
| `crates/velesdb-memory/src/storage.rs` | 503 | — |
| `crates/velesdb-core/src/velesql/validation.rs` | 501 | — |

**Mitigation in place.** `scripts/check-file-budgets.py`, in the `lint` job,
refuses a production file that crosses 1000 lines and any growth of one
already over. That budget is twice the target and counts lines, not NLOC:
it says nothing of a file between the two, which is how the list reached
nineteen unseen.

**Remediation.** Split by concern when a file of the list is next changed for
another reason; two files once on it (`velesdb-server/src/config.rs`,
`velesdb-migrate/src/pipeline.rs`) are under the target today (393 and 477
NLOC by the same measure). The list is a measure, not a gate: re-measure it
with lizard before quoting it.

**Status: OPEN.**

---

## NEAR-GPU — one `NEAR` row, two scorers in a `gpu` build

**Finding**: review of the stored-score rule of `NEAR` (2026-12), not an
audit item.

**Summary**: a `NEAR` row carries the score of the vector the index stores
for it, at any depth. In a default build one scorer computes that score, on
the host, so the same row and query give the same bits on every read. A
build with the `gpu` feature has a second one: rows rescored together are
scored by the device once their number times the dimension passes the
device rerank threshold (`GpuAccelerator::should_rerank_gpu`). The reads of
one statement family do not rescore the same number of rows: a bounded read
(`ORDER BY similarity() DESC LIMIT n`) picks its device from the pool it
rescores (its oversampled pool, or the rows its walk read), a read of the
whole ranking (a compound sort key) from the whole index. A search restricted
to a bitmap (an indexed filter's rows, graph anchors) is not concerned: it is
always rescored on the host. On an index large enough
for the second to pass the threshold and the first not to, the same row can
carry a host score on a short page and a device score in the ordered scan;
a device reduction can differ from the host's in its last bits. Hamming and
Jaccard have no device scorer and are not concerned.

**Mitigation in place**: the choice is made once, in one function
(`HnswIndex::row_scores`, through `HnswIndex::rescores_on_device`), for the
pool the search rescores; the search passes the device down to the
rescoring, which makes no decision of its own, and every reader of a
search's rows asks the same function, so a reader never assumes a scorer or
a device the search did not run. An explicit rerank (`search_with_rerank`)
names its own pool and decides its device once for it, by the same
function. `docs/VELESQL_SPEC.md` ("Order by Similarity") states the guarantee as
it is: the same bits in a default build, and in a `gpu` build while both
reads pick the same scorer. No test covers the device path of this rule:
the test suite runs without a device.

**Post-seed resolution**: make the scorer of a statement a property of the
statement, not of the number of rows one of its reads rescored — either
the host for every rescoring a `NEAR` returns scores from, or the device
for every read once the whole-index read would pick it — and pin it with a
test that runs where a device is available.

**When to revisit**: before the `gpu` feature is documented as a supported
production configuration for `ORDER BY similarity()` pagination.

---

## A write spans several logs, with no commit record across them

**Finding.** A write appends to `vectors.wal`, then `payloads.log`, then the
logs of the indexes its points touch (`sparse[-name].wal`, `bm25.wal`). Each
append is whole or taken back in its own file. A process stopped between two
of them leaves the first for the next open, for a write no caller was told
had succeeded: a row's new vector beside its old payload, or a row without
the sparse vectors it came with, which nothing on disk tells from a row that
has none.

**Mitigation in place.** An acknowledged write is in every log, and a write
that is refused while the process runs is taken back from each
(`write_rows_whole` in `collection/core/row_undo.rs`,
`BatchAppends::all_or_none`). A crash between two appends, or a take-back the
disk refuses, is the only case left, and is documented in
[`CONCURRENCY_MODEL.md`](CONCURRENCY_MODEL.md) and
[`STORAGE_FORMAT.md`](STORAGE_FORMAT.md).

**Remediation.** One commit record per write — its number, and the length of
each log behind it — written last, which the open cuts every log back to. It
is a change of the on-disk format, and of the count of `fsync`s of a write:
decide it with the next format version, not in a fix.

**Status: OPEN.**

---

## Two owners of "append, or take it back"

**Finding.** `AppendLog` (`storage/append_log.rs`) appends to `vectors.wal`
and `payloads.log`, and `WalTail` (`index/wal_framing.rs`) to the index logs.
Both read where an append starts, cut the file back when it fails, and refuse
the next append until a cut that failed is done. The rule is written twice,
and a fix of one has to be looked for in the other.

**Mitigation in place.** Each has its fault tests
(`storage/append_log_tests.rs`, `collection/core/wal_fault_tests.rs`), and
one power-cut recording follows both (`storage/power_cut_hooks.rs`).

**Remediation.** One owner of the file's tail — its length, its cut, its
unsettled state, its directory sync — under both, which keep only their
framing. A move of 250 to 300 lines with no change of behaviour, in a change
of its own.

**Status: OPEN.**

---
Last updated: 2026-07-25 · Applies to: velesdb-core 8.2.0

---

## MATCH `vector NEAR` — ranked scan, not served by the vector index

**Audit finding**: H7 of the code-contract audit and its round-2 review item
r1-2 (internal reports, not kept in this repository).

**Summary**: `MATCH (d:Doc) WHERE vector NEAR $q RETURN d LIMIT k` ranks the
nodes the pattern matches by scoring **every** one of them against `$q`
(`Collection::match_rows_ranked`, `match_exec/near.rs`; the WASM walk does
the same). The HNSW index is not consulted, so the cost follows the pattern's
match count rather than `k`.

**Why this shape exists**: before the audit fix the predicate read TRUE and
the query returned unranked rows; making it rank, with the walk the
`similarity()`-scored MATCH already used, closed the silent no-op without a
second execution path. Serving it from the index needs a filtered top-k
search whose filter is the pattern (label, inline properties, the rest of
the `WHERE`) and a fallback when the filter is selective enough that the
index returns fewer than `k` matching nodes.

**Mitigation in place**: the walk is bounded by the `max_cardinality`
guard-rail and refuses the first row past it with `VELES-027`
(`Cardinality exceeded`) instead of ranking a truncated set; the
specification, the multi-model guide and the CHANGELOG state that the
predicate is a scan and point large collections at
`SELECT ... WHERE vector NEAR $q`.

**Remediation plan**: add an index-served strategy to the MATCH planner for
the one-node `NEAR` shape — seed from the index nearest-first and grow the
seed set until `LIMIT` rows pass the pattern and the `WHERE`, as the
`VectorFirst` strategy does for a `similarity()` threshold — keeping the scan
as the fallback; the conformance cases (`match_near_cases`) fix the rows both
paths must return.
