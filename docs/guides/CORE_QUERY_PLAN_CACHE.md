# Core: query plan cache

`velesdb-core` keeps the plans of the SELECTs it has run in a two-tier cache
(L1 lock-free `DashMap` + L2 LRU), so `EXPLAIN` can say whether the plan of a
read is already there (`cache_hit`) and how often it was found
(`plan_reuse_count`), and the cache's hit and miss counters can be read.
Execution does not read the cache: every run plans its statement when it
runs, and a cached plan saves no parsing and no planning.

Moved out of `crates/velesdb-core/README.md` to keep that file under the
400-line documentation budget.

---

## How it works

- **Filled by execution.** A SELECT run through `Database::execute_query`
  (EXPLAIN ANALYZE of a SELECT runs one too) stores the plan of the statement
  it ran when its key holds none. A MATCH, an aggregation, a write and a
  plan-only `EXPLAIN` store nothing, and neither does a statement holding a
  scalar subquery, as written or as its resolution rewrites it: its plan
  depends on values its run resolves, so `EXPLAIN` of it is always a miss.
- **Read by `EXPLAIN`.** `Database::explain_query` and
  `explain_query_with_params` (REST `POST /query/explain`, Python
  `Database.explain`) look the plan up under its key: found, they return the
  cached plan with `cache_hit: true`; not found, they plan the statement and
  return that plan with `cache_hit: false`, without caching it.
- **Always on.** Every `Database` instance has a cache: 1,000 entries in L1
  and 10,000 in L2. No configuration.
- **Generation-keyed.** Each collection carries a monotonic write generation,
  which its inserts, updates and deletes (points and edges) increment, an
  index generation, which `CREATE INDEX` and `DROP INDEX` increment (through
  VelesQL or the collection's API: `create_index`, `create_property_index`,
  `create_range_index`, `drop_secondary_index`, `drop_index`), and an
  analyze generation, which `ANALYZE` increments; the database carries a
  schema version, which creating or dropping a collection increments. They
  are part of the key, so after a write the old entry is never found again
  (it stays until the LRU evicts it): there is no invalidation call to make.
  A plan is stored only under a key that held while it was built: a write or
  an index change in between leaves nothing cached, and the next run caches
  its own.
- **One read, one plan.** A plan is keyed by what it depends on: the
  statement as the planner reads it, the schema version, and the generations
  of the collections it reads — the index set among them, so the plan after
  an index is created or dropped reads the indexes the collection has. Parameters are not part of it (a plan binds
  none), except the `_collection` that names the collection a `MATCH` reads,
  which is planned on that collection's statistics. The name a collection
  handle keeps for the `FROM` it scoped onto its collection is not part of
  it either, so a handle's read and the database's read of the same
  statement share one plan.
- **LRU eviction.** Capacity is bounded; least-recently-used plans are evicted
  when the cache is full.

## Inspecting cache behaviour with `EXPLAIN`

Every surface's plan carries the two fields: core's `QueryPlan`
(`cache_hit`, `plan_reuse_count`), REST `POST /query/explain` (its full
response is in the [REST tour](./SERVER_REST_TOUR.md)), Python
`Database.explain`. After a SELECT has run, `EXPLAIN` of the same read
finds its plan:

```sql
SELECT * FROM docs WHERE vector NEAR $v LIMIT 10;
EXPLAIN SELECT * FROM docs WHERE vector NEAR $v LIMIT 10;
```

```json
{
  "cache_hit": true,
  "plan_reuse_count": 1
}
```

- `cache_hit: true` — a run of this read cached its plan, and the plan
  returned is that one.
- `cache_hit: false` — no plan is cached under this key; the plan returned
  was made for this `EXPLAIN` and was not cached.
- `plan_reuse_count` — how many `EXPLAIN` lookups have found this cached plan,
  this one included (`0` on a miss). Runs of the statement do not count.

## Cache metrics

```rust,ignore
let metrics = db.plan_cache().metrics();
println!("Hit rate: {:.1}%", metrics.hit_rate() * 100.0);
println!("Hits: {}, Misses: {}", metrics.hits(), metrics.misses());
```

A hit or a miss is an `EXPLAIN` lookup: running a statement checks the cache
without counting, so the hit rate is that of `EXPLAIN`. The server exports
the same counters (`velesdb_plan_cache_hits_total`,
`velesdb_plan_cache_misses_total`).

## The parse cache is another cache

Each collection also keeps a parse cache of 256 entries (`velesql::QueryCache`,
CLOCK eviction): its `execute_query_str` takes a VelesQL string, and a string
it parsed before is not parsed again — a hit needs the same text.
`AgentMemory`'s `query_semantic`, `query_episodic` and `query_procedural` run
their VelesQL through it. The `Database` query entry points and the bindings'
collection and database query methods take a parsed statement or parse the
text themselves, so they do not go through it.

## Types and methods

| Type | Path | Description |
|------|------|-------------|
| `CompiledPlanCache` | `velesdb_core::cache` | Two-tier cache (L1 lock-free `DashMap` + L2 LRU). Default: 1K L1 / 10K L2 entries |
| `PlanKey` | `velesdb_core::cache` | Cache key: `query_text: Arc<str>` (the canonical statement, which decides equality), `query_hash: u64`, `schema_version: u64`, `collection_generations` and `analyze_generations: SmallVec<[u64; 4]>` |
| `CompiledPlan` | `velesdb_core::cache` | Cached plan: `plan: QueryPlan`, `referenced_collections: Vec<String>`, `compiled_at: Instant`, `reuse_count: AtomicU64` |
| `PlanCacheMetrics` | `velesdb_core::cache` | `hits()`, `misses()`, `hit_rate() -> f64` (ratio 0.0–1.0) |

| Method | On | Description |
|--------|----|-------------|
| `plan_cache()` | `Database` | Returns `&CompiledPlanCache` |
| `plan_cache().metrics()` | `CompiledPlanCache` | Returns `&PlanCacheMetrics` |
| `plan_cache().stats()` | `CompiledPlanCache` | Returns `LockFreeCacheStats` (L1/L2 sizes, hit counts) |

Full signatures live on [docs.rs](https://docs.rs/velesdb-core).

## See also

- [velesdb-core README](../../crates/velesdb-core/README.md)
- [Core VelesQL reference](./CORE_VELESQL_REFERENCE.md)
- [Core performance](./CORE_PERFORMANCE.md) — the VelesQL parse-cache
  micro-benchmark

---

Last updated: 2026-07-25 · Applies to: velesdb-core 8.2.0
