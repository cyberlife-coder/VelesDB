# VelesDB Concurrency Model

> **EPIC-023**: Documentation du modèle de concurrence pour utilisateurs avancés et contributeurs.

> **User-facing write throughput guidance**: see
> [`docs/guides/WRITE_CONCURRENCY.md`](guides/WRITE_CONCURRENCY.md) for
> the single-writer-per-collection model, batching patterns, and the
> Community/Enterprise split. This document covers the internal lock
> ordering and concurrency primitives used across the engine.

## Overview

VelesDB utilise un modèle de concurrence basé sur:
- **Sharding**: Partitionnement des données pour réduire la contention
- **RwLock**: Lecture parallèle, écriture exclusive (parking_lot)
- **Lock-free atomics**: For compteurs, métriques, HNSW entry-point reads, and CSR snapshot swap
- **ArcSwap**: Lock-free CSR snapshot reads for graph traversal (zero contention on reads)
- **Lock ordering**: Ordre déterministe pour prévenir les deadlocks

## Inter-Process Exclusion (the outermost boundary)

Everything below this section describes concurrency *inside one process* —
because one process is all there can be. `Database::open_impl`
(`crates/velesdb-core/src/database/mod.rs`) takes an **exclusive `flock` on
`<data_dir>/velesdb.lock` at open** and holds it for the `Database`'s entire
lifetime, its drop included: the RAII `_lock_file` field is the last one
dropped, once the streams of its collections have written what they hold. On a
crash the OS releases it. A forked process has a copy of the descriptor and
holds the lock as its parent does: it lasts until both have closed the file, so
nothing unlocks it by hand. A process being started has a copy too, until it
runs its program, and an open waits a quarter of a second for that before it is
refused. A second process — another daemon, an embedded binding, a CLI pointed
at the same directory — fails at `open` with `Error::DatabaseLocked` **before
it can reach any read, write, or read-modify-write**. The daemon surfaces this
as actionable stderr guidance after a bounded retry (`velesdb-memory`'s
`daemon_startup.rs`).

This is the invariant the rest of the model leans on. Notably, the
working-context index in `velesdb-memory` needs no cross-process
compare-and-swap precisely because no second process can hold the store
(#1958 was closed on that proof). Two real-process tests pin it:

- `crates/velesdb-memory/tests/http_lock_contention.rs` — a second HTTP
  daemon on a held store exits non-zero with the lock guidance;
- `crates/velesdb-memory/tests/working_index_two_daemons_process.rs` — a
  contender fails fast mid-save-loop, and no index entry is lost across
  contention or the process handoff.

If single-writer-at-open is ever relaxed, those tests fail first, and every
"intra-process is all there is" claim in this document must be re-derived.

**Known limits**: `flock` is advisory (a process bypassing `Database::open`
is not stopped by it), and its semantics on network filesystems (NFS, some
FUSE mounts) are weaker than on local disks — the same caveat any
flock-based scheme carries. Deleting `velesdb.lock` while a holder is live
breaks the exclusion for *future* openers; nothing in-tree does this. The same
goes for the `collection.lock` of a collection that is open: whoever opens it
next takes it, and the handle that had it is refused, or, its directory renamed
too, writes beside the new one.

## Collection Names: Create, Delete, Lazy Open, Load

`Database` keeps three registries (`vector_colls`, `graph_colls`,
`metadata_colls`), each a map behind its own `RwLock`. A getter of a
registered name takes one registry's read lock and nothing else.

Four operations decide, from a look at the registries, to change which
collection a name stands for: a **lazy open** (a `get_*_collection` on a
name no registry holds, which opens it from disk and registers it), a
**create**, a **delete**, and the **load** of a collection directory
(`Database::load_collections`, which `Database::open` runs and a caller
may still run on a database in use). Each holds the **lock of the
collection's name** (`database/name_locks.rs`) from that look to its
registry update:

| Operation | Holds the name's lock from … to … |
|-----------|-----------------------------------|
| lazy open | a second look at the registries … the registry insert |
| create | the name check (registries, then disk) … the staging directory made and the collection's directory in it claimed, the collection built there, renamed onto the name under the claims' lock, and opened … the registry insert |
| delete | the registry check … the directory's life ending (the writes in it left; see "A handle kept across a delete"), the delete committed in one step, the directory renamed aside or its `config.json` to the tombstone — if both fail the life goes on and nothing has changed — the life ended, the registry entries removed and the handle they held closed, the directory's claim given back and what is left of it removed (a collection that cannot be opened: its directory moved to its quarantine name instead) |
| load | the registry check … the registry insert |

The second of two such operations on one name waits, then acts on what the
first left: a second getter takes the registered instance, a second create
is refused `CollectionExists`, a delete racing a create deletes the created
collection, a create that waited for a delete finds the name free. The
observer is told of a create or a delete, and the schema version moves,
after the name's lock is released: an observer that calls back into the
database does not find the name locked, and a getter can see a created
collection before the observer hears of it.

Names do not wait for each other, but for the look at a directory that ends
in its claim ("Accepted limits" below), and a registry's write lock is held for
the map update only — never across the write of a collection's files.

**Lock order.** A name's lock is taken before every other lock of the
database, one thread holds one name at a time, and the lock is not
reentrant. Under it:

- a create takes `creating` (the count of creates that passed the cap
  check and have not registered yet) and, under it, reads the three
  registries one at a time for the count; makes and claims its directory
  under `open_dirs`; then, to register, takes `guardrail_limits` (read),
  under it `creating`, and under that its registry's write lock — the
  create's place under `limits.max_collections` moves from `creating` to
  the registry in one step;
- a delete takes `open_dirs` (was an open of this directory tried, and did
  it fail? is it another collection's by now?), then, one at a time, the
  write locks of the three registries, `collection_stats` and
  `join_store_cache`, and `open_dirs` again to give the claim back; what
  the collection held of the caller's — the callback of its auto-reindex
  manager — is dropped after the name's lock is released;
- a lazy open and a load take `open_dirs` for the claim, then
  `guardrail_limits` (read) and under it the registry's write lock;
- every one of them reads the three registries, one at a time, for its
  name check; and a create or a delete that looks again at a directory
  whose open failed takes there what a lazy open takes.

So the order is: name → `guardrail_limits` → `creating` → one registry;
`open_dirs`, `collection_stats` and `join_store_cache` are taken with
none of the others held. Nothing that runs under a name's lock calls a
create, a delete or a getter of the same name.

**One directory, one open collection.** Two names can lead to one
directory — a link beside it, another spelling on a file system that
folds case — and each name has its own lock. A collection directory is
therefore **claimed** for the name that opens or makes it
(`database/open_dirs.rs`), by the directory's identity (device and inode
on Unix, the canonical path elsewhere). A create makes its directory and
claims it in one step under the claims' lock, so a getter of another name
never finds the directory there and unclaimed; a getter whose directory is
claimed by another name is refused — it answers `None` — and the refusal
is logged once per name. A directory nobody has claimed is claimed under its
first name only (`Database::first_name`): the one it has in the data
directory, or the first link to it by name. It is looked for with the claims
unlocked, since a link of the data directory can lead to a slow disk, and
again when the directory is claimed or replaced meanwhile. A delete asks the
same of an open name, whose path may lead to another collection by then: a
link given another target, another directory mounted there. It is refused,
unless the path is a directory moved there by hand, which the name that has it
open leads to no more. A claim is given back by the delete of the name that holds it, or by the
operation that took it when its open fails.

**Accepted limits.** A directory's identity is read once, when it is
claimed. A file system that gives a new directory the inode number of a
removed one (synthetic inodes, some network and FUSE mounts) can make a
directory made later look claimed; the getter of that name is then
refused until the holder's collection is deleted or the database is
reopened. Nothing is opened twice. The look that ends in a claim is made with
the claims locked: a getter of a link to a disk that does not answer makes the
creates, the deletes and the other opens wait. Directories moved by hand under an open
database stay open under their former names: after two are exchanged and one
is deleted, the other name answers from the files deleted, and refuses writes,
until it is deleted or the database is reopened. A directory mounted over an
open collection's is taken for one moved there by hand once the name that has
it open leads elsewhere: a delete by the name of the mount then removes what is
mounted.

**A collection that cannot be opened** is in no registry. Its failed
open — at start-up or on a getter's path, a `config.json` that cannot be
read or parsed included — is logged once per directory and reason, at
error level, and remembered for the directory. A create of the name is
refused with the reason; a delete moves the directory aside whole and
frees the name. Both open the directory again, under the name's lock,
before they answer from what was remembered.

## Architecture

### Sharding Strategy

```
┌─────────────────────────────────────────────────────────────────┐
│                    ConcurrentEdgeStore                           │
├─────────┬─────────┬─────────┬─────────┬─────────┬───────────────┤
│ Shard 0 │ Shard 1 │ Shard 2 │ Shard 3 │  ...    │ Shard N-1     │
│ RwLock  │ RwLock  │ RwLock  │ RwLock  │         │ RwLock        │
└─────────┴─────────┴─────────┴─────────┴─────────┴───────────────┘
                              │
                    Shard = hash(node_id) % num_shards
```

**Default shards**: 256 (configurable via `with_shards()` or `with_estimated_edges()`)

**Shard selection** by `with_estimated_edges(n)`: the smallest power of two that
is at least `n / 1000` (integer division), between 1 and 512:
- fewer than 2 000 edges: 1 shard
- 2 000 to 64 999 edges: 2 to 64 shards (16 000 edges give 16)
- 65 000 to 256 999 edges: 128, then 256 shards from 129 000
- 257 000 edges and more: 512 shards, the maximum

### Lock Types

| Component | Lock Type | Contention | Notes |
|-----------|-----------|------------|-------|
| EdgeStore shards | `parking_lot::RwLock` | Low | Per-shard, fine-grained |
| HNSW layers | `parking_lot::RwLock` | Medium | Global, read-heavy |
| HNSW neighbors | `parking_lot::RwLock` | Medium | Per-node |
| PropertyIndex | `parking_lot::RwLock` | Low | Per-property |
| HNSW entry point | `AtomicUsize` + promotion `Mutex` | None on reads | Lock-free reads; the first claim and each promotion write under the promotion lock |
| HNSW max layer | `AtomicUsize` + promotion `Mutex` | None on reads | Moves with the entry point, under the same lock |
| Metrics counters | `AtomicU64` | None | Lock-free |
| Edge ID registry | `RwLock<HashMap>` | Low | Global, for existence checks |
| CsrSnapshot | `ArcSwap<Arc<CsrSnapshot>>` | None | Lock-free reads via atomic swap; lazy rebuild, current while its mutation count is the store's |
| Quantizer and codes (RaBitQ/SQ8) | `parking_lot::RwLock` | Low | Read per search; write per insert, and when the codes are fitted again |
| MmapStorage (compaction) | `parking_lot::RwLock` | High (during compaction) | Exclusive write lock for full compaction duration |

## Thread Safety Guarantees

### Send + Sync Types

These types are safe to share across threads and can be moved between threads:

```rust
// Safe to share and send
Collection: Send + Sync
HnswIndex: Send + Sync
ConcurrentEdgeStore: Send + Sync
ConcurrentNodeStore: Send + Sync
Database: Send + Sync
```

### !Send Types (Single-Thread Only)

These types contain non-thread-safe internal state:

```rust
// Must stay on creation thread
GraphTraversal: !Send  // Contains references
QueryCursor: !Send     // Iterator state
BfsIterator: !Send     // Traversal state
```

### Compile-Time Verification

VelesDB uses compile-time assertions to verify thread safety:

```rust
// In ConcurrentEdgeStore
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ConcurrentEdgeStore>();
};
```

## Lock Ordering (Deadlock Prevention)

### Rule: Always Acquire Locks in Ascending Order

When multiple locks are needed, acquire them in this order:

```
0. the CSR build lock (snapshot builds only, never a writer)
1. edge_ids (global registry)
2. shards[0]
3. shards[1]
4. ...
5. shards[N-1]
```

### Global Lock Order (HNSW + Storage)

The rank ordinals below mirror the typed `LockRank` newtype defined in
`crates/velesdb-core/src/lock_rank.rs`, which derives a total ordering over its
ordinals. That newtype and its public `assert_lock_order` helper are a *typed
vocabulary* for the intended order, **not a wired runtime check**:
`assert_lock_order` has **zero production call sites** — it is exercised only by
`lock_rank_tests.rs` and `tests/concurrency_lock_order.rs`. No production
binary, debug or release, calls it, so it never fires on a real acquisition.

Enforcement in practice, by build and by tier:

- **Production (release) binaries have no runtime lock-order check at all.**
  This is zero-overhead by design — no thread-local stack and no atomic on the
  hot search path.
- **The HNSW tier** has a debug-only, *warn-only*, *partial* tracker — a
  private mechanism separate from `assert_lock_order`. The `record_lock_acquire`
  function in
  `crates/velesdb-core/src/index/hnsw/native/graph/locking.rs` is
  `#[cfg(debug_assertions)]`; on an out-of-order acquisition it increments an
  atomic violation counter and emits a `tracing::warn!` — it **never panics**.
  It is also partial: only the `GpuVectorsSnapshot`, `EntryPointPromotion`,
  `Vectors` and `Layers` ranks are ever recorded. `Neighbors` is
  `#[allow(dead_code)]` with no `record_lock_acquire` call site, so 1 of the 5
  core ranks is untracked even in debug.
- **The collection tier** — `Collection`'s own field order (`config`,
  `vector_storage`, `payload_storage`, ...; set in the "Collection-level lock
  order" section below) — is **backed by no rank assertion.** `crate::lock_audit`
  checks three of its rules in every unit test: `config` and `text_wal` are
  taken with no other collection lock held, and no rayon job takes one. This
  is the tier whose vector/payload pair actually deadlocked (2026-07); the rest
  of its lock-order correctness rests on code review plus the regression
  tests, not on any runtime mechanism.

The ordinal table below is the human-readable record of the intended order; it
is not enforced by a compiled assertion at acquisition time. Two `LockRank`
types carry it in code, with distinct roles (#2013): the **public registry**
(`crate::lock_rank::LockRank`) owns the numbers and the premium reservation,
and the **private mechanism** (`HnswLockRank`,
`index/hnsw/native/graph/locking.rs`) is what the debug tracker actually
records. Their lock-step is not a promise: the private enum's discriminants
are defined *from* the registry's constants, so any divergence is a compile
error.

For HNSW index operations that touch the GPU snapshot cache, the entry-point
promotion lock, vector storage, graph layers, and neighbor lists, the global
lock acquisition order is:

```
gpu_vectors_snapshot (rank 5) → promotion (rank 8) → vectors (rank 10)
    → layers (rank 20) → neighbors (rank 30)
```

(Rank 15 was the PDX block-columnar layout, removed with the unwired PDX
machinery — the ordinal is retired, not reassigned.)

| Lock | Rank | Registry constant (= `HnswLockRank` discriminant) | Component | Notes |
|------|------|---------------------|-----------|-------|
| `gpu_vectors_snapshot` | 5 | `LockRank::GPU_VECTORS_SNAPSHOT` | GPU flat-vector snapshot cache (`Mutex`) | Acquired before `vectors` in the GPU path (`gpu` feature); writers release `vectors` before reacquiring it to invalidate |
| `promotion` | 8 | `LockRank::ENTRY_POINT_PROMOTION` | HNSW entry-point moves (`Mutex<()>`) | Taken by the first claim, each promotion and `reorder_for_locality`'s renumbering; the anchor reparenting it guards then takes `vectors`, `layers` and list locks, one at a time |
| `vectors` | 10 | `LockRank::VECTORS` | `ContiguousVectors` (single vector store since PERF1) | Acquired first among the core HNSW locks in upsert and search paths |
| `layers` | 20 | `LockRank::LAYERS` | HNSW layer structure (`RwLock`) | Global graph topology |
| `neighbors` | 30 | `LockRank::NEIGHBORS` | Per-node neighbor lists (`RwLock`) | Fine-grained, acquired last |

The base layer's per-node reachability anchors (`AtomicU32`, #2259) are no
lock of their own: an anchor is written under the list lock of the node it
names (rank 30), with the layers write lock held (`reorder_for_locality`), or,
when a loaded graph rebuilds them, under the layers read lock and each
parent's list read lock while nothing else runs. Clearing a promoted entry
point's anchor, under the promotion lock, only unprotects an edge.

**Rule**: Never acquire a lower-rank lock while holding a higher-rank lock.
For example, acquiring `vectors` while holding `neighbors` is forbidden. The
typed `assert_lock_order(previously_held, about_to_acquire)` helper *expresses*
this rule but is **not wired into any acquisition path** (see the enforcement
note above). In debug builds the HNSW tier's `record_lock_acquire` will *warn*
(never panic) on a violation — and only among the tracked ranks
(`GpuVectorsSnapshot` / `EntryPointPromotion` / `Vectors` / `Layers`).

### The HNSW Index Guard and rayon: a liveness rule, not an ordering one

Lock *order* is not enough for `HnswIndex::inner`. Ordering rules keep two
threads from taking the same pair of locks in opposite directions; this one
keeps a single lock from deadlocking against itself through a thread pool:

> **A thread holding `HnswIndex::inner` never waits on the global rayon pool.**

`parking_lot`'s `RwLock` is deliberately not read-re-entrant under a waiting
writer: a pending `write()` blocks every *new* `read()`, so that a stream of
readers cannot starve a writer. That fairness is what closes the cycle of
\#2343 when the rule above is broken:

1. a `vacuum` asks for `inner.write()` and waits for the current readers;
2. a batch operation holds `inner.read()` and waits for its rayon jobs;
3. those jobs run on the **global** pool, where the per-query search and
   `rerank_candidates_simd` take `inner.read()` — new readers, so the pending
   writer parks them;
4. the parked workers are the ones step 2 is waiting for.

Nobody advances, and no ordering discipline would have prevented it: only one
lock is involved.

Every operation that holds the guard and joins on rayon therefore submits to
a dedicated pool, the graph pool in `crates/velesdb-core/src/pools.rs`
(`pools::on_graph_pool`): `HnswIndex::insert_batch_parallel`'s place phase,
`HnswIndex::link_placed`'s connect phase and a vacuum's settle. Their jobs
reach the graph's arena, layers and entry point and never `HnswIndex` itself,
so no job on that pool can take `inner`; rayon does not steal work across
pools, so the isolation is structural rather than a timing assumption.

That holds only for a caller that is not itself a rayon worker: a worker
waiting on another pool keeps running its own pool's jobs meanwhile
(`rayon-core`'s `Registry::in_worker_cross`), and one of them taking `inner`
behind the pending writer closes the cycle again, by stealing instead of by
starvation. `pools::on_graph_pool` therefore gives a rayon worker the
sequential form of the work, every time: the batch is placed, or linked, in
slices under `PARALLEL_BATCH_MIN`, node by node, on the worker's own thread.
It is slower there, and never refused.

Two checks hold the rule, because neither is sufficient alone:

- `crates/velesdb-core/src/index/hnsw/index/global_pool_tests.rs` parks every
  global rayon worker, then requires each guard holder to finish anyway. It is
  deterministic: an operation that joins on the global pool cannot finish,
  whatever the machine's timing. Before the fix it timed out at 60 s; after it,
  both holders finish in 0.05 s.
- `scripts/check_hnsw_rayon_pool.py` (CI job `lint`) refuses a *new* rayon
  submission in any non-test file under `index/hnsw/` that is neither inside an
  `.install(` or `pools::on_graph_pool(` closure — on any dedicated pool — nor
  listed with the reason it cannot close the cycle. It cannot decide by
  itself whether a submission runs under a held guard — the one that deadlocked
  reached `par_iter` three calls down, in another file — so it requires the
  reason to be written rather than inferred.

A wall-clock bound on a racing test would not do instead: under heavy load a
batch that is merely slow and one that is deadlocked print the same thing.
Telling them apart needs the stack, not the clock — which is why the rule is
held by a structural test and a guard, not by a timeout.

### Reserved Premium Rank Range [40, 59]

The inclusive ordinal range **`[40, 59]`** is reserved for premium-owned lock
classes (cluster state, tenant store, server-level locks). Core **never**
assigns a rank at or above `40`, leaving that band exclusively for premium so
it can order its own locks relative to core without collision. The bounds are
exposed as `LockRank::PREMIUM_MIN` (40) and `LockRank::PREMIUM_MAX` (59), and
`LockRank::premium(value)` constructs a premium rank, returning `None` for any
value outside the reserved range. Because all core ranks (5–30) sit strictly
below the premium band, the union of core and premium ranks forms one
authoritative total ordering shared across both engines: premium locks are
always acquired after the core locks whose data they wrap.

| Range | Owner | Ordinals |
|-------|-------|----------|
| Core | `velesdb-core` | 5, 8, 10, 20, 30 (15 retired) |
| Premium (reserved) | `velesdb-premium` | 40–59 inclusive |

### Cross-Shard Operations

When an edge spans two shards (source in shard A, target in shard B):

```rust
// ✅ CORRECT: Ascending order
let (first_idx, second_idx) = if source_shard < target_shard {
    (source_shard, target_shard)
} else {
    (target_shard, source_shard)
};
let mut first = shards[first_idx].write();
let mut second = shards[second_idx].write();
```

```rust
// ❌ WRONG: May cause deadlock
let mut source = shards[source_shard].write();
let mut target = shards[target_shard].write();  // DEADLOCK if another thread holds target first!
```

### Cascade Delete (remove_node_edges)

Deleting a graph node now **cascades to its edges**: the node-delete path
(`collection/core/crud_read_delete.rs`) calls
`ConcurrentEdgeStore::remove_node_edges(id)` so both outgoing and incoming
edges are removed, leaving no dangling edges pointing at a phantom node (#900).

The cascade follows the global lock order: it acquires `edge_ids` **first**,
then the affected shards in **ascending** index order, using a `BTreeSet` whose
iteration is already sorted:

```rust
let mut shards_to_clean: BTreeSet<usize> = BTreeSet::new();
// BTreeSet iteration is already sorted ascending
for &idx in &shards_to_clean {
    guards.push(shards[idx].write());
}
```

The snapshot invalidation / debounced rebuild (see below) runs **after** the
`edge_ids` write lock is released, never while holding it, to avoid deadlocking
against the downstream rebuild lock acquisition.

### Collection-level lock order

Separate from the HNSW `LockRank` total ordering above, `Collection`'s own
fields follow one ascending order, set here and nowhere else: code that
takes more than one of them takes the lower position first. The fields'
rustdoc in `crates/velesdb-core/src/collection/types.rs` names each one's
position, and a function's `LOCK ORDER:` line the path it takes. The order
is not backed by a typed `LockRank`-style assertion; `crate::lock_audit`
checks two of its rules in every unit test (`config` and `text_wal` are
taken with no other collection lock held).

| Position | Lock | Notes |
|----------|------|-------|
| before 0 | `StreamQueue::collection` (`collection/streaming/ingester.rs`) | Held for a whole write of a stream's batch, taken in no life and under no other lock. See "The end of a stream" |
| 0 | `life` (the directory gate, `index/dir_life.rs`) | Entered by every write before every other lock of the collection, and held for the whole write; reentrant on the thread that is in. See "A handle kept across a delete" |
| 0a | `config_file` | One save of `config.json` at a time: held over the read of the state it writes, which takes 1 and 2 one after the other, and over the write (`collection/core/config_file.rs`). A plain mutex: `lock_audit` does not count it, or 1 could not be taken under it |
| 0b | the index's `maintenance` lock (`HnswIndex`) | One vacuum or reorder at a time, for the whole of it. A reorder saves under it (`Collection::reorder_for_locality`), so takes 0c, 2 and 11 while holding it; a thread that holds one of those never starts either. A plain mutex |
| 0c | the index saves (`IndexRecheck::saves`) | One change of the HNSW index's files at a time, from the request that the next open compares every row to its answer. Held while the ids that still wait to be indexed are read, which takes 11 and 2, while a reorder renumbers the vectors, and while the index is written (`Collection::save_changed_hnsw`). A reorder takes 0b first, so no flush waits for a vacuum. A plain mutex |
| 1 | `config` | Taken with no other collection lock held (`lock_audit::ConfigLock`) |
| 1a | `text_wal` | BM25 WAL append and apply against the BM25 snapshot; see below |
| 1c | `node_locks` | Every row write, from its first store through its sparse vectors, and every delete. Held while taking 2, 3 and 9 (`collection/core/size.rs`) |
| 2 | `vector_storage` | |
| 3 | `payload_storage` | |
| 3b | `edge_wal_lock` | Taken under the read or write guards of 2 and 3, or with no other collection lock held; see below |
| 4 | `pq_cache` | |
| 5 | `pq_quantizer` → `pq_training_buffer` | |
| 6 | `secondary_indexes` | |
| 7 | `property_index` / `range_index` | Any order among themselves |
| 7 | `label_index` / `graph_range_indexes` | Never both held |
| 7a | `payload_mirror` | Taken by a write under the write guard of 3 before 6 and released at once, by its lazy build under the read guards of 2 and 3, and alone by a query, for as long as it walks the values: a write waits for that walk with 3 held, and a read of a payload waits behind it. Nothing is taken under it |
| 8 | (reserved) | The edge store uses its own sharded locks |
| 9 | `sparse_indexes` | |
| 9a | `sparse_wal` | The sparse WALs' append lock; only under 9 held exclusively |
| 10 | (reserved) | The collection-level delta buffer is removed |
| 11 | `deferred_indexer` / `async_index_builder` | Their internal locks |
| 12 | `stats_io_mutex` | Disk I/O only, no other lock held |

The HNSW index's other locks (`HnswIndex::publishing`, then `inner`, then the
graph's) come after `vector_storage` (2): a delete removes from the index
while holding the storage write guard, and a merge into the index
(`Collection::index_current`) inserts each chunk while holding the storage
read guard, so a writer waits for one chunk's read and insert. No path
takes `vector_storage` while holding one of them. No rayon job takes a
collection lock, and no thread holding one waits on the global pool
("Collection locks and rayon").

`text_wal` (1a) is taken shared by every BM25 change, across its WAL append
and its in-memory apply, always with no collection lock held
(`Collection::text_wal_shared` checks it in every unit test): by every row
write and by a delete before their node locks and storage guards (1c, 2, 3,
4, 7, 9), which they take under it and release before they release
`text_wal` (`Collection::write_rows_whole`). `flush_full` takes it exclusively,
holding no other collection lock, across the payload log position it records
(read under `payload_storage`, 3, released at once), the BM25 snapshot and
the WAL truncate. So a write waiting for that snapshot holds no guard a
reader or another writer waits on. Nothing else is taken while it is held
but what a row write or a delete takes after it, that read, and the BM25
index's own locks.

`edge_wal_lock` (3b) has these acquisition patterns:

- `add_edge`/`add_edges_batch` (`collection/core/graph_api.rs`) hold the
  **read** guards of `vector_storage` and `payload_storage`, taken in that
  order, from the endpoint referential-integrity check through the end of
  the edge write, and acquire `edge_wal_lock` **while those read guards are
  still held** — so the acquisition order for this path is
  `vector_storage(2) → payload_storage(3) → edge_wal_lock(3b)`.
- `remove_edge` acquires `edge_wal_lock` **alone**, with no other
  collection lock held.
- the delete-cascade path (`collection/core/crud_read_delete.rs`'s
  `remove_rows_with_edges`) acquires it **under the delete's storage
  write guards** and holds it around the removal by the delete's first
  store — the same order as `add_edge`,
  `vector_storage(2) → payload_storage(3) → edge_wal_lock(3b)`. No edge can
  be added to the deleted ids from the cascade to the end of the delete, so
  the cascade never removes an edge of a node that was stored again in
  between. The removals of every node of the delete are one append to the
  edge WAL, all of it or none of it, made before the rows are removed and
  applied to the edge store after: a cascade the edge WAL refuses, or a
  first store that refuses the rows' removal, fails the delete with nothing
  removed, in memory and after a reopen — the append is taken back off the
  WAL, and a store whose own append or sync failed takes its entries back
  off its WAL (`storage::append_log`). A stop between the append and the
  rows' removal leaves a node without edges after the next open, never an
  edge without its node.

  **Accepted limit of a delete's cascade.** The take-back of the cascade's
  append, or of a store's refused entries, is a truncation: when it fails
  too, the WAL refuses appends until it can be cut (`WalTail` for the edge
  WAL, `AppendLog` for a store's). A stop
  before either is repaired can then replay a refused delete in part. The
  window needs two I/O failures and a stop in a row; closing it would take
  a commit record spanning the edge WAL and the stores' WALs.
- a flush (`Collection::flush_edge_store`) takes it **alone** twice: to
  copy the edge store and read the length of the WAL's acknowledged
  entries, and, once the snapshot is written with it released, to drop the
  entries the snapshot holds. An open's replay of `edges.wal` takes it
  alone too.

A row write and a delete each change the sparse vectors of their ids last,
under the node locks (1c) of those ids. A row write — of a vector row, a
bulk write, a metadata row or a graph node, embedded or not — holds them
from its stores through its sparse change (`Collection::write_rows_whole`):
`text_wal(1a) → node_locks(1c) → vector_storage(2) → payload_storage(3), both
released → sparse_indexes(9) → sparse_wal(9a)`. A delete
removes the sparse vectors under them and its storage write guards
(`delete_from_sparse_indexes`): `text_wal(1a) → node_locks(1c) →
vector_storage(2) → payload_storage(3) → sparse_indexes(9) →
sparse_wal(9a)`. So any two of these operations on one id land wholly one
before the other: a delete never takes the sparse vectors of a point stored
again after it, a write never leaves sparse vectors on a row a delete
removed after it, and of two writes the row keeps the payload and the
sparse vectors of the same one, the last (`delete_cascade_tests`,
`row_sparse_span_tests`).

**Residual latency of a sparse change during a flush**: a flush compacts a
sparse index whose WAL holds a change in three steps
(`Collection::compact_sparse_index`). It copies the index's postings, and
reads the point the WAL's acknowledged entries end at, under
`sparse_indexes` (9) held exclusively and `sparse_wal` (9a); writes and
publishes the snapshot — its files' writes, fsyncs and renames — with both
released; and takes them again only to rewrite the WAL behind the snapshot:
the new generation's header and the entries appended since, written beside
the WAL, fsynced, renamed over it, the directory synced. A delete or a row
write, which takes `sparse_indexes` exclusively under its storage guards
and node locks, waits — with the readers queued behind those guards — for
the in-memory copy or for that rewrite, never for the snapshot's write. Two
flushes do not interleave their compactions: a flush claims them
(`sparse_snapshot`, a flag, not a lock — nothing waits on it), and one that
finds them claimed leaves them to the other, the WALs holding every
acknowledged change durably
(`a_delete_completes_while_a_flush_writes_a_sparse_snapshot`).

An edge endpoint is a **stored node**: an id under which the collection
stores a vector, a payload or both, whether or not its TTL has passed
(`Collection::node_is_stored`). The check reads both stores, which is why
both guards are held.

This closes a race left open by the original #1442 fix: `add_edge` used to
release `payload_storage`'s read guard immediately after checking that both
endpoints exist, then separately acquire `edge_wal_lock` to write the edge.
A concurrent `delete()` of an endpoint could land in that window — its own
write guard acquisition would not contend with anything, since the reader
had already let go — and finish removing the node (and, if the edge
happened to already exist, cascading its removal) before `add_edge` ever
wrote it. The result was a "phantom" edge: present in the edge store,
its endpoint out of `all_node_ids()`/`MATCH`, since both read the
collection's stored nodes, never the edge store.

Holding the two storage guards across `edge_wal_lock`(3b) fixes this. An
endpoint stops being stored only once neither store holds its id, and a
store gives up an id only under its **write** guard: a concurrent
`delete()` takes both (`write_both_stores`; a metadata collection's, the
payload store's alone), neither of which can be acquired while `add_edge`
holds the read guards, so the delete blocks until the edge is fully durable
(WAL + edge-store apply) — the delete of an endpoint stored with an
embedding and no payload included. By the time the delete proceeds, the
edge already exists, so its own cascade sees and removes it — no phantom,
no compensation logic, no rollback. The same guards are held once for the
whole batch in `add_edges_batch`, so "an endpoint disappears mid-batch" is
impossible by construction.

The order stays acyclic: neither `remove_edge`, the delete cascade nor a
flush ever acquires `vector_storage` or `payload_storage` while holding
`edge_wal_lock`, so there is no path back from 3b to 2 or 3.

**Residual latency of a delete**: a delete of a node that has edges waits
for `edge_wal_lock` while it holds the storage write guards, so it — and
the readers queued behind it — can wait for a flush holding that lock: for
the in-memory copy of the edge store the flush takes under it, or for the
flush's drop of the WAL entries its snapshot holds — an in-place truncate
and its fsync, or, when edges were changed while the snapshot was written,
a rewrite of the entries appended since and its fsync and directory sync.
Never for the snapshot's write and fsync, which run with the lock
released. A delete of ids without edges never takes the lock.

**Residual latency**: writers to `vector_storage` or `payload_storage`
(upserts, deletes) can
now stall behind an in-flight edge write for up to one `fsync` (the edge
WAL append) — typically 0.05–5 ms on an SSD, consistent with the
single-writer-per-collection model this section belongs under (see
[`guides/WRITE_CONCURRENCY.md`](guides/WRITE_CONCURRENCY.md#edge-writes-and-payload-contention)).
While such a writer waits, a new reader of the same store — a search on
`vector_storage`, a `get` on `payload_storage` — queues behind it: the
locks prefer a waiting writer, so the stall reaches reads for that one
`fsync` too.

#### The append lock of a length-prefixed WAL

`edge_wal_lock` is a `WalAppender` (`index/wal_appender.rs`), and so are
the lock of a collection's `bm25.wal` (inside `text_wal`) and the one of
its sparse indexes' WALs (`sparse_wal`, position **9a**, taken only under
`sparse_indexes` held exclusively). Every append to one of these files,
every cut of one and every reset goes through the guard of its appender
(`WalTail`): the length an append starts from is read, and the file cut
back to it when the append fails, with no other append in between.
There is one appender per directory and kind of WAL for the process
(`appender_for`, keyed by the directory's canonical path): a collection
at runtime, its open, and the sparse persistence functions that take only
a path all take the same one, so a file a fault left unsettled refuses
the appends of every writer of it until it is settled.
Taking the lock enters the directory gate first (`WalAppender::lock`), so a
function given only a path follows the order of a collection's write, the
gate at position 0 before the lock: a delete waits for the writes in the
directory, and one of them may wait for the append lock.

Three rules follow from it:

- **An edge the store would refuse is never logged.** `add_edge` and
  `add_edges_batch` check the edge's id under `edge_wal_lock`, which
  every change of the store's edges holds; what the WAL holds is what the
  store applied.
- **A flush drops from `edges.wal` only the entries its edge snapshot
  holds.** It copies the store and reads the length of the WAL's
  acknowledged entries under `edge_wal_lock`, writes the snapshot with the
  lock released, and takes the lock again to drop the entries before that
  length, keeping the ones appended since (`edge_wal::wal_keep_after`). An
  edge changed while the snapshot is written is acknowledged at once and
  replayed by the next open. Two flushes do not interleave: a flush claims
  the edge snapshot (`edge_snapshot`, a flag, not a lock — nothing waits on
  it) from the copy to the drop, and one that finds it claimed leaves the
  snapshot to the other, the WAL holding every acknowledged change durably
  (`an_edge_added_while_a_flush_writes_its_snapshot_is_added_at_once_and_kept`).
- **A WAL with something unsettled refuses appends.** The guard remembers,
  per file, a tail that could not be cut back after a failed append and a
  directory entry that could not be synced (a file just created, or a WAL
  replaced by a compaction whose directory sync failed). The next append
  settles it first — cuts the tail, syncs the directory — and is refused
  while it cannot. A flush or a compaction that empties or replaces the
  file settles the tail.

**Accepted limit.** The memory of an unsettled tail is the process's. When
an append failed, its rollback failed too, and the process stops before
the next append or flush could settle the file, the next open reads the
entry of a write the caller was told had failed, if it is whole. The
window needs two I/O failures and a stop in a row; closing it would take
a second durable record per append.

**Accepted limit of a batch over several sparse WALs.** A write whose
points carry vectors for several sparse indexes appends to each index's
WAL in turn, under `sparse_wal` from its first append to its last cut; when
one refuses, what the batch appended to the others is cut back, each cut
synced, before the error is returned (`BatchAppends::all_or_none`). The
files have no commit record across them: a stop after an earlier WAL
synced the batch's entry and before its cut reached the disk — or after
its cut failed — leaves that entry to the next open, which replays it into
that one index. STORAGE_FORMAT ("Sparse Index Snapshots") states the
limit; closing it would take a commit record spanning the files.

**Known limitation (accepted)**: this only protects edges written through
`Collection::add_edge`/`add_edges_batch`. Edges loaded from a pre-existing
WAL/snapshot at `Collection::open` (replay) are trusted as-is and never
re-validated — replay intentionally bypasses referential-integrity
validation so legitimate edge-only databases created before the #1442 fix
keep their data. `velesdb-cli graph doctor <collection>` audits/repairs
such legacy phantom edges as an explicit, opt-in tool (read-only report by
default, `--purge`/`--stub` to fix); see
[#1469](https://github.com/cyberlife-coder/VelesDB/issues/1469) and
`guides/GRAPH_PATTERNS.md`.

**The payload mirror.** The columns a metadata filter scans (`payload_mirror`)
follow each stored payload and each delete under the same `payload_storage` (3)
write guard as the indexes below: of two writes of a row made at once, the
mirror keeps the one storage keeps
(`a_mirror_keeps_the_last_of_two_writes_stored_at_once`). A write waits for a
build of the mirror, which reads every payload under the read guards of both
stores.

**Payload-derived indexes.** The secondary indexes (`secondary_indexes`,
position 6), `label_index` and `graph_range_indexes` (both position 7, with
no order between them: a path holds one, releases it, then takes the other)
are derived from the stored payloads. Every write and delete path updates
them — the secondary indexes first, each released before the next is taken
(`Collection::index_payload_writes`) — while still holding the
`payload_storage` (3) write guard it read the old payloads and wrote the new
ones under: `upsert`, `upsert_metadata`, both bulk paths, the node-payload
write and `delete`, a failed write included (the indexes then follow what
storage holds). So two writers to the same id cannot interleave and leave
the indexes describing a payload storage no longer holds, and a reader that
read the payload store's revision under its read guard finds every write
that revision counts in the secondary indexes — what a ranked walk's
prefilter bitmap relies on
(`the_secondary_indexes_follow_a_write_before_it_releases_its_guards`). A
`CREATE INDEX` builds the index holding `payload_storage` (3) read, and puts
it in place under `secondary_indexes` (6) write while it still holds it, so no
write lands meanwhile and no reader sees the index before it holds every row
(`a_secondary_index_is_seen_only_once_it_holds_every_row`).
A read takes the ids an index holds under `payload_storage` (3) read
(`Collection::read_indexes`, `Collection::build_prefilter_bitmap`), so it
finds nothing there of a write that is taken back
(`an_index_answers_nothing_of_a_refused_write`,
`an_index_names_every_row_of_a_key_beside_a_refused_write`). An `ORDER BY` an index serves
reads the index and the rows in one hold of the stores
(`collection/core/held_rows.rs`): the order is that of the rows it returns
(`an_order_an_index_gives_is_that_of_the_rows_returned`).
BM25 and the histograms are still updated after that guard is released.

**BM25 and its snapshot: `text_wal` (position 1a).** A BM25 change is
appended to the BM25 WAL, then applied in memory; `flush_full` serializes the
index, then truncates the WAL. A change appended before the truncate and
applied after the serialization would be in neither, and lost on the next
open, which re-indexes only the payloads stored after the log position the
coverage marker records. So every change holds
`text_wal` shared across its append and its apply
(`Collection::change_text_index`), always taken with no other collection
lock held (`Collection::text_wal_shared` checks it in every unit test): a
row write — of payloads alone too — and a delete take it first, before
their node locks and storage write guards (1c, 2, 3, 4, 7), and hold it
through their BM25 change. `flush_full` holds it
exclusively, with no other collection lock, from the serialization through
the truncate (`Collection::flush_bm25_index`): a change lands wholly before
the snapshot, which holds it, or wholly after the truncate, in the WAL.
Because a delete waits for that guard before it takes anything else, no
read or write of another id waits on a guard a delete holds while the
snapshot is serialized and synced
(`a_delete_waiting_for_a_bm25_snapshot_holds_up_no_read`).
The payload log position it records is read under that same exclusive hold
(`payload_storage`, 3, read, released at once). A write holds `text_wal`
shared from before its append to the payload log until its BM25 change is
made or, refused, until its records are off the log again, so none is
half-way there: a payload stored before the position has its change in the
snapshot, one stored after it is re-indexed on open, and no refused write
takes the log back behind the position
(`a_snapshot_waits_for_a_refused_write_to_leave_the_payload_log`). Nothing is
acquired while `text_wal` is held but what a row write or a delete takes
after it, that read, and the BM25 index's own locks.
A text or sparse search scores its candidates holding only its index's own
locks (and `sparse_indexes`, 9, for a sparse one), sets aside those a
filter's prefilter bitmap rules out under `payload_storage` (3) read and
`secondary_indexes` (6) —
having read the stores' revision under `vector_storage` (2) and
`payload_storage` (3) read just before, released — then takes
`vector_storage` (2) and `payload_storage` (3) read to admit the best of
them as rows and read them (`collection/search/ranked.rs`), one batch of
candidates per hold of the guards (`WALK_BATCH`): a writer waits for one
batch of that admission, never for the scoring nor the whole walk. What the
walk returns is the exact top `k` of the scored candidates admitted by one
state of the stores, the one its finishing hold reads.
Every store and delete records the ids it wrote in its store's change log
under the store's write guard (`storage::ChangeLog`, which keeps the last
`CAPACITY` ids in a buffer no larger), and each hold reads the ids written
since the last one — the first hold, since the revision read before the
prefilter bitmap, which describes the stores at that revision or later
(the secondary indexes follow every write under its payload guard, above):
a candidate refused for one of them, or set aside by the prefilter, is
offered again (`a_candidate_refused_before_a_write_is_offered_again`,
`a_candidate_the_prefilter_set_aside_is_offered_after_a_write`,
`a_write_after_the_prefilter_and_before_the_first_hold_is_offered`), and a
row it then admits above the rows kept displaces the worst
(`rows_a_write_admits_above_the_kept_displace_the_worst`); the rows an
earlier hold kept are judged again under the hold that finishes, for a
write since or for time
(`a_row_deleted_between_two_holds_is_judged_again_and_replaced`,
`a_kept_row_that_expires_between_two_holds_is_dropped`), and a row dropped
there is replaced under that same hold, which goes on offering what is left
of its batch. A hold's work is its batch plus the candidates written since
the last one and those they displace, so writes racing the walk never make
a writer wait for more than a batch of fresh candidates
(`a_walk_raced_by_small_writes_keeps_its_batches`). The walk is set back
when more ids were written between two holds than the logs keep — it starts
over — and when a drop under the hold that would finish it leaves it
unsettled at the end of the batch; after `RESTARTS` setbacks it runs its
next pass under one hold. So the walk always ends: past the candidates
writes put back and the rows they displace, which a hold's budget pays for
on top of its batch, every hold that does not end it offers candidates no
hold offered before, or sets it back
(`a_walk_starts_over_when_the_writes_overflow_the_change_log`,
`a_walk_raced_by_writes_without_end_still_finishes`,
`a_walk_whose_kept_rows_a_writer_keeps_toggling_ends`,
`a_walk_counts_the_finishes_a_writer_keeps_failing`).
A score reads one state of the BM25 index: a document enters or leaves its
postings, its documents and the corpus statistics (document count, total
length) and its internal id is allocated or released under one hold of the
postings' write guard, and a score reads all of them under the postings'
read guard (`index/bm25.rs`, `CorpusStats`) — so two removals of one point
release its id once (`test_concurrent_removal_recycles_the_doc_id_once`), and
a term is never counted in more documents than the corpus holds — a torn
read made every idf negative and every hit vanish
(`documents_added_while_a_score_runs_are_weighed_against_the_corpus_holding_them`,
`concurrent_writes_never_hide_a_stable_document`).
A vector read judges the index's candidates — live or dead, accepted or
not — under one hold of `vector_storage` (2) and `payload_storage` (3) read
per answer of the index, taking no guard while the index searches; an
answer short of what was asked settles the read only when it holds every
vector the read can reach — every stored one, or every member of the
bitmap or anchor set its search is restricted to — or, for a restricted
search, when no dead candidate is in it and the graph holds no tombstone
(read from the index's id mappings before the storage guards are taken):
an HNSW walk answers short past the tombstones overwrites leave, which it
filters itself
(`expired_rows_overwritten_in_the_graph_never_empty_a_read`,
`a_short_answer_without_a_dead_candidate_is_not_the_index_running_out`);
when its answers stay too few past a bound it scores every stored vector,
one chunk per hold of `vector_storage` alone, and walks them like a text
search (`collection/search/live.rs`).
A WHERE's text `MATCH` is bound to its BM25 hits before any storage guard
is taken (`collection/search/query/text_match.rs`): the text index's own
locks, then nothing.
`bm25_flush_race_tests` pauses a change between its append and its apply
while a full flush runs, and finds the change after a reopen.

**The size counter.** A collection's size (`len`, `is_empty`,
`config().point_count`) is a lock-free counter beside the storages, moved by
every write that changes which ids a store holds while that write's storage
guards are held (`collection/core/size.rs`). Every
collection's row writes follow one rule of **node locks** (position
**1c**): a row write — `upsert`, `write_back`, `upsert_bulk`,
`upsert_bulk_from_raw`, `store_node_payloads`, the streaming drain that runs
through them, and every change of a row from what it holds (below), on every
kind of collection — takes
`text_wal` (1a) shared, then the node locks of its ids, and holds both
across its stores, its sparse
vectors and its BM25 change (`Collection::write_rows_whole`); on a vector
collection a row write of payloads alone (`upsert_metadata`) checks that its
ids store vectors through the vector store's shared id index under those
locks, and changes its BM25 documents under them
(`two_payload_writes_of_a_row_leave_its_text_as_its_payload`); and a delete
takes them before its storage guards. So a delete of an id lands wholly before or
after a write of it — the row keeps its vector, its payload and its sparse
vectors or loses them all, and its BM25 document follows whichever came last
(`a_delete_racing_an_upsert_of_its_row_waits_for_both_stores`). The
histograms are changed once the node locks are released: their I/O lock (12)
is taken with no other lock held.

**A row changed from what it holds.** An `UPDATE`, a `DELETE` whose `WHERE`
names no ids, a TTL, a metadata merge (`update_metadata`), a reinforcement, a
fact stored again (it keeps what was learned of it) and the eviction of
procedures read a row, decide what becomes of it, and write it. They select
and compute with no lock held, and then write under the node locks of the rows they
selected (`collection/core/row_changes.rs`). There each row is compared with
what was read, by the version of its payload: where its record is in the
payload log, whether it has one, and how many writes of that log were taken
back (`storage::PayloadVersion`; a write taken back can leave its place to the
next one). A row no write touched is written as computed: its payload is read
once. One that changed is read, judged by the whole `WHERE` and computed again
under those locks, which nothing can change any more: one pass, whatever the
writers do. So two changes of a row made at once both stay, whichever ends
last, and a row the `WHERE` no longer keeps when the locks are taken, or
that was deleted or expired, is left alone and not counted
(`database/row_change_tests.rs`, `agent/row_change_tests.rs`). A row that
starts to match after the selection began is not written: the statement ran
before that change. The selection lists its rows, each with its version, in one
hold of the payload store's read guard, then reads their payloads 256 per hold,
at the place the version names: the log still has them whatever was written
since. They are decoded and judged with no lock. So a write waits for the list
of the rows, which is as long as the collection but reads no payload, or for 256
payloads to be read, and the rows are all seen as they were when the statement began
(`a_selection_reads_its_rows_as_they_were_when_it_began`). One exception: when a
refused write is taken back meanwhile, the payloads not read yet are read as
they are now. What needs `config` (1), the payload limits and a graph's schema, is
read before the locks.

**An event that becomes a fact** is two writes, in two collections: the fact,
then the removal of the event. `Database::event_moves` (`agent/moves.rs`) keeps
a snapshot or a restore from seeing one without the other, for every
`AgentMemory` over the database. A consolidation holds it for read around the
two writes of one event. A snapshot holds it for write while it reads the three
memories, so consolidations and other snapshots wait for that read, and nothing
else does. A restore takes it for write to say that it is under way, and lets it
go: an event does not move then, and a snapshot or another restore is refused
(`AgentMemoryError::RestoreUnderWay`). It does not wait, because a restore is
long, uses the thread pools, and tells the observer: a thread of a pool, or the
observer, could be waiting for itself. The lock is taken with no other one held,
before every lock of a write, and no code of a caller runs under it: the read
gate is asked before, and the observer told after.

A reinforcement strategy is the caller's code, which must not run under a
lock: it runs with none held, and when the row changed meanwhile nothing is
written and it is called again on the row as it is. There is no limit: each
round means that another write was made.

What a row's vector gives is written only with its vector. A change that
assigns none stores payloads alone: it takes no write guard of `vector_storage`
(2), appends nothing to the vector log and inserts nothing in the vector index.

What states a row without reading it is not concerned: `upsert` (and an
`INSERT`) replaces the row, and the last one wins. So does `write_back`, for a
caller that read the row itself: what another write stored in between is lost.

**A row is read as one write left it.** A write of rows with vectors stores
their payloads, then their vectors, in one hold of both write guards
(`RowStores::both`), and a read that returns a vector and a payload takes both
read guards for the row: it never finds the vector of one write beside the
payload of another (`whole_row_read_tests`). Such a read therefore waits for
the two logs' syncs, and so does one that returns ids and scores only. A write
of payloads alone holds no vector guard: no search waits on `vector_storage`
behind it.

**A row write is whole or not there.** The payload log, the vector log and
the sparse logs each take their part of a row write in one append, or refuse
it. Refused by one of them, the write is taken back from those that accepted
it, under the node locks it still holds, before its error returns
(`Collection::write_rows_whole`, `collection/core/row_undo.rs`): an error
means that no read finds any row of the batch, nor a later open, and `Ok`
that every search finds all of them. The records are cut off the log they
are last in; where another write's are behind them, or a consumer of the log
is registered and may have read them, what undoes them is appended. Whether
one is registered is asked, and the cut made, under the registry's own lock
(`storage::log_readers`), a leaf taken under the log's: a consumer registers
before the cut or after it. A disk that refuses that too leaves a log that owes it: the log
writes it, or makes its cut, before it accepts anything more, at a flush and
when it is closed (`storage::append_log`), and only a stop or a power cut
before that can show a part of the failed write at the next open. What is
owed is therefore before every later write of these ids. A write one of the
two stores refuses is taken back under the guards it was made under: no read
sees any of it. One that a sparse log refuses comes later: a read running
meanwhile may see its rows, as it may see those of a write not yet
acknowledged. The BM25 WAL refuses no write: the texts
are in the payload log, and an open indexes the ones the WAL does not hold.

**What a row write is after a crash.** No record spans the logs. An
acknowledged write is whole at the next open (under `DurabilityMode::Fsync`,
after a power cut too). A write the crash interrupted, which was never
acknowledged, may be there in part:

- in one log, a batch is there up to where its append was torn: the first
  rows of it, each record whole;
- payloads are written before vectors: a row the vector log does not hold is
  no row of a vector collection and a node without its new embedding on a
  graph, and a row written over keeps its old vector beside its new payload;
- sparse vectors are written last and stored nowhere else: a row can be
  there without its new sparse vectors, or with the ones it had, and no open
  can tell;
- a delete logs the removal of the node's edges, then the vector, then the
  payload, then the sparse vectors: a node can remain without its edges, or
  a graph's node without its embedding. A payload or a sparse vector left
  without its row is never read as one.

The open brings in line with the logs everything derived from them: the HNSW
index, the text index, the label, property and range indexes. Writing such a
batch again, or repeating the delete, leaves it whole.

The **node locks** (position **1c**) are 64 stripes, taken in ascending
stripe order. A write of rows with vectors, and a delete, hold both stores'
guards, so they count what they change directly. A write of payloads alone
changes the size of a graph, `|vectors ∪ payloads|`, where it stores the
payload of an id that was no node: it reads which of its ids the vector store
holds through that store's shared id index (the index's own internal lock —
no store guard), then counts the nodes among its ids before and after it
writes, under the payload store's write guard. Every write that can change an
id's membership of either store holds that id's node lock while it does, so
the membership it read stays true until the size has moved, and two writes
that can change the same part of the size never measure it at the same time.
A flush takes each store's write guard in turn to flush it.

**Pending points: async index builder, deferred indexer.** Their locks
(the async index builder's `buffer` and `placed`, and the deferred
indexer's buffer, all at position 11) are taken on the search path as well
as the write path: every vector search merges the points they hold but the
index does not yet reach with the index's results
(`collection/search/pending.rs`), so a point is found from the moment its
write returns. The ids `upsert_bulk` is placing in the graph's arena are read
with them (`AsyncIndexBuilder::placing`): a placement moves an id to a node no
walk reaches before the id is queued. A search takes each lock only to copy the ids out, with no
other lock held. It then scores each id on what vector storage holds for it
now — read under the `vector_storage` (2) read guard 256 ids at a time, the
guard released between chunks and before the merge, no position-11 lock
held — so a point overwritten or deleted since it was queued is scored on
its new vector or skipped, never on the copy its source took. The score is
the one the index gives the row once it holds it: the vector is scored in
the form the index stores it (`HnswIndex::score_as_stored`, in the form
`HnswIndex::stores_unit_norm` names — the graph's distance engine keeps a
Cosine vector unit-norm), a rule fixed when the index is built, so no lock
of the index is taken to score a pending point. An index
result whose id is pending is dropped before the merge: the index may still
hold an older vector for it, and storage is the one place a search reads a
pending point's vector from. When the dropped results leave fewer than the
search's `k`, the index is searched again for more, at least twice as many
each time and never more than `k` plus the pending count, so the next point
it ranks is not left out; that is at most `log2((k + pending) / k)` more
index searches, none when no pending id is among the results. The search's restriction (a filter's bitmap, a
graph anchor set) applies to the pending ids before they compete for its
`k`, and a search that post-filters keeps every admitted one. A batch
search scores them on its own thread, before it takes the storage guards it
resolves results under (see "Collection locks and rayon" below).

The ids are copied **before** the index search, and each source drops an id
only after indexing it — insert, then remove:

- the async index builder hands its buffered ids to the merge below and
  drops only the ids it settled, or links its placed ids and drops them
  once linked (only a flush removes from its queues, and one flush runs at
  a time);
- the deferred indexer copies its entries — an id and the number of its
  write, no vector — has the merge below index their ids, then retires only
  the copied entries of the ids it settled, so an id written again meanwhile,
  or whose insert failed, stays for the next merge.

Every point the walk can miss is therefore in the copy: if a source's drop
came before the copy, the insert came before the walk, and the walk can
reach the point; otherwise the copy holds it. Copied after the walk
instead, a source could have lost a point the walk had already missed. A
point found both ways is returned once, scored from storage.

**Rows written during a search.** The index and the stores are read one after
the other, so a row can be written in between, and a write stores a row before
it indexes it. Three things tell a search which rows that concerns, read
before the pending ids (`Collection::writes_seen`,
`collection/search/rewritten.rs`):

- the revision of the vector store's `ChangeLog`, recorded under its write
  guard;
- the revision of the index's own `ChangeLog` of the ids moved from one node
  to another (`ShardedMappings::moved`), a mutex taken under the id's shard
  lock and held across the move, so a search sees a move done or finds it in
  the log after;
- the ids of the writes and deletes running, from before their stores until
  the index follows (`StoringRows`, `collection/core/storing.rs`), a mutex.

Both mutexes are leaves: a search takes them one at a time, and no collection
lock is taken under them. Under the storage guards the search takes its rows
from, a row the index found that was stored since, or that a write was still
storing, is scored on what storage holds, and an id moved since is added,
scored the same way. A log keeps a bounded number of changes. A search during
which more rows were stored scores on storage every row it found. One during
which the index moved more rows asks it again, twice at most, then scans the
rows. A row stored by a write that has not indexed it yet is
found where the index has it, if it does: at its new place once the write
returns. An exact scan scores its rows, a chunk per hold, before it judges
them. When a row it kept was stored in between, it scores them again, then
takes the storage guards once: under them it scores the rows stored since,
ranks and judges (`Collection::rank_under_one_hold`). A log that no longer
names those rows makes it start again, twice at most, then score every row
under that one hold, which a writer waits for.

**Two writes of one row** store it one after the other under its node lock
(1c), released before they index it: they can reach the index in the other
order, and so can a write and a delete. `StoringRows` notes, as a write or a
delete begins, the ids it shares with those already running, on both sides. A
write ends by handing the ids it shared to `Collection::index_current`
(`Collection::settle_index`), so the index ends with what storage holds
whichever write reaches it last. A write that defers its rows does not: the
merge reads storage. A delete does not either: it changes the index and the
deferred buffer under the storage guards. A write that a log refuses puts the
stores back, then brings the index to them for those of its ids the index
holds, since another write or a merge may have indexed what it had stored.

**The merge into the index** (`Collection::index_current`) reads the ids'
vectors from storage and inserts them 256 at a time, holding the
`vector_storage` (2) read guard across each chunk's read **and** its index
insert. A delete or an upsert writes storage under the write guard before
it touches the index — `delete_vector_core_stores` holds that guard across
its index removal — so it lands wholly before a chunk is read, and the
merge indexes what it left, or after the chunk is inserted, and its own
index write comes last. A merge therefore never puts a deleted point back
in the graph nor overwrites a newer write with the vector it read; a writer
waits for one chunk's read and insert, measured at 529 ms on average (Criterion mean, 95% CI 511–548 ms)
for 256 distinct 768-d vectors merged back into a 10 000-point Cosine
collection, timed inside
`Collection::index_current` from taking the guard to releasing it
(`merge_chunk_hold_benchmark`'s `chunk_guard_hold_256_of_10k_768d`,
2026-10-31, 10 samples on a shared 4-vCPU cloud sandbox other jobs were
using, not the reference machine). It is a mean on that machine, not a
bound: the hold grows with the dimension and the graph, and that graph also
carried the unmapped nodes each of the run's merges left behind (256 per
merge, about 4 000 by the last). The index's own locks
(`HnswIndex::publishing`, `inner`, the graph's) rank after `vector_storage`
(2): a delete removes from the index under the storage write guard, a
merge inserts under the read guard, and no path takes `vector_storage`
while holding an index lock. An id the graph already holds as storage
does (compared in the form the graph keeps it, `stores_unit_norm`) is not
inserted again. The merge settles an id it inserted, found held already,
found deleted and took out of the index, or found holding a vector of the wrong dimension (logged and
left out of the index: no merge could insert it). One it could not read or
insert stays queued, for the next merge. A chunk the graph refuses (its
insert is all-or-nothing) is retried one id at a time, each read and
inserted under a read guard of its own, so only the refused ones stay and
the retries hold a writer for one vector's insert at a time; the merge logs
one warning counting what it kept. Kept ids are a state the next flush
retries, not a failure: a builder flush returns them in its `FlushOutcome`,
and `upsert_bulk`, `flush` and `flush_full` succeed. Only a failed link of
placed ids is an error, and then `flush` and `flush_full` skip the HNSW save
(it would persist mappings for nodes the graph has not linked) but run
every other step before returning it. A deferred merge that keeps entries
restarts the buffer's age; one that empties the buffer clears it, then
looks again and stamps an entry a racing push left unaged. The flags that
keep one flush and one deferred merge running at a time are held by guards
that clear them when dropped, so a merge that panics does not leave every
later one skipping.

The deferred indexer retires an entry by value: an id rewritten during a
merge back to the very vector the merge copied (A, then B, then A again,
with the merge reading B in between) is retired although the index then
holds B. That takes two rewrites of one id inside one merge, the last back
to the copied vector; until the id's next write, a search reaches it at B
while storage holds A. A per-entry write sequence would close it; it is
not kept.

### A handle kept across a delete: the directory gate

A collection handle — a `Collection`, each wrapper, `AnyCollection`, and
every binding object that holds one — outlives the delete of its
collection: the caller keeps it. Once the delete removed the directory it
is not the collection's any more, and a create of the name may put a new
collection there. The handle must not write to it.

Each collection directory has one **life** for the process
(`index/dir_life.rs`, the gate itself in `index/dir_life/gate.rs`). Every handle opened on the collection, and every
WAL appender of its directory, holds the one that was current when it was
opened. A write enters the life before it touches the directory — a file
it opens or creates by path, a store it writes through, a WAL it appends
to — and holds what it got until it ends: the check and the write are one
critical section. A write that calls another write method enters again,
on its thread, without waiting.

A delete, under the name's lock, ends the life around the rename that
commits it (`index::wal_appender::forget_dir_after`): it keeps new writes
out and waits until the writes in have left; renames the directory aside;
then marks the life dead and forgets it. The collection stays open and
registered through all of it: a delete that is refused closed,
unregistered, bumped and purged nothing, the life goes on, and the writes
that waited run. Windows renames no directory while a file in it is open
or mapped, so there the delete is committed inside the directory, by the
rename of its `config.json` to the tombstone (`database/dir_moves.rs`).
After the commit the delete unregisters the collection, stops its stream,
drops the handle the registry held, with no registry locked, and removes
what is left; a file Windows keeps, because another handle has it open or
mapped, is left to the next create of the name or the next open. A stream's handle is no such one: it is in
the stream's queue, which the delete empties (`StreamIngester::let_go`), and
the points that wait are refused and logged. Between the commit and the
unregistering a getter still
answers the registered handle, whose writes are refused. A write that
entered before the delete completes; every write through the handle after it is refused,
`Error::CollectionDropped` (`VELES-040`) — `BackpressureError::CollectionDropped`
for a stream insert, `false` for `remove_edge` and `drop_secondary_index` —
and touches no file. A database ends the life of a directory before it
opens the collection there (`database/persistence.rs`, `take_over`), the
same way, and gets a new one: it holds `velesdb.lock` and no handle on the
collection, so a handle that is kept was opened by the path, or is one of a
database closed since. It is refused every write (`a_handle_kept_over_a_reopen_writes_nothing`), and its
stores, when they are closed or have to flush a record to read it, ask the life
first (`DirLife::enter_to_close`): they write nothing to the files, and cut
nothing off them, once it ended
(`a_kept_handle_dropped_cuts_nothing_off_the_logs`). Closing never waits for a
delete; the delete waits for it before it ends the life. What such a handle
reads is not to be relied on: the files change under it. A directory renamed
while a handle is kept is known by its device and inode. A path is resolved
once, by the open: a link on the way that leads elsewhere since takes no write
of the handle with it (`a_handle_writes_in_the_directory_it_was_opened_in`), and
no save of the index makes the directory of a collection again. Where a link was
put in the place of a directory itself, that path leads into another one: the
next open of a database ends every life it does so for
(`a_handle_kept_where_a_link_was_put_writes_nothing`). A link put there while the
database it leads to is open, or before the collection it leads to is made, is
known to the next open only. That is said of
handles: a `Database` creates and deletes by the path it was opened by, so one
that is open while its data directory is moved and another put in its place does
so in that other one. A create ends the life
of what was under its name, in a directory removed or moved since, in the step
that puts the collection there: a handle kept on that writes by the same paths
(`a_collection_made_in_the_place_of_another_is_its_own`). `Collection::open` by path
ends no life of a collection in use: it is refused.

**One handle on a directory.** A handle writes from the offsets and the maps
it keeps of the files, so two of them opened on one directory write over each
other. Each handle and its clones share a claim on the directory
(`index/dir_life/claim.rs`), taken before anything in it is read and given
back once every store in it is closed: a flag beside the life for the handles
of the process, which knows the directory by its device and inode, and a lock
on the file `collection.lock` in the directory for the other processes. An
open or a create that finds the directory claimed fails with
`Error::CollectionInUse` (`VELES-041`), and the handle that has it goes on.
The collection is loaded, or made, with the life entered (`Claim::load`): its
stores all take the same life, and a database that ends it waits until the last
one is open (`a_directory_is_taken_over_once_its_collection_is_loaded`). When
another directory was put at the path meanwhile, some of the stores may be open
in that one: the open is refused, and what it opened closed before anyone else
goes on (`a_collection_moved_while_it_is_loaded_is_not_opened`).
Only a `Database` takes a directory over, from a handle kept in its own
process: ending the life drops the claim. The claim says from its first moment
which database it is of, and the look at it and the choice of the lives to end
are one step (`dir_life::registered`), so of two databases that open at once one
has the collection. It leaves a collection to another
process, and to another database of its process that is open, whose data
directory a link leads to: it opens without the collection, refuses what needs
it with the same error, a delete and a create of its name included, and opens it
at the first request that finds it free. A lookup answers in one step, under the
name's lock, that it is given, in use or not there (`database/lookup.rs`): asked
why a getter gave none, a database that opened the collection in between would
answer that it is not there
(`a_collection_let_go_while_many_ask_for_it_is_never_said_to_be_missing`). The
list of the names opens nothing: a collection may be on its way to the data
directory, and opened then, it would be written to under the copy
(`every_collection_of_the_directory_is_named_once_and_none_is_opened`). The lock
of another process is waited for at most 250 ms, by the first who ask, and once
for all the collections a database finds held as it opens: a process being
started keeps a copy of a lock just closed that long (`storage/dir_lock.rs`).

**The end of a stream.** The points of a stream wait in a queue
(`StreamQueue`, `collection/streaming/ingester.rs`) that owns them until the
batch they are in is written, and holds the handle they are written through,
one without a stream of its own, so that the collection and its stream do
not keep each other. Two consumers write from it: the drain task, on tokio's
blocking pool, and the thread that drops the ingester with the last handle
on the collection. Each takes the queue's `collection` mutex, takes a batch,
writes it, and lets go, so the thread that drops finds every point written
or waiting, and writes those that wait before the drop returns
(`the_last_handle_dropped_leaves_nothing_to_write`): it waits for a batch
that is being written, never for a task to run. That mutex comes before
position 0: the write enters the life and takes every lock inside, and
nobody waits for it in a life or under a collection lock
(`lock_audit::assert_outside_every_write` checks it in every unit test).
The last handle is dropped by the application, by a `Database` that is
dropped, or by a delete, each with no registry locked. The observer hears of
a batch once the mutex is let go, so it may delete the collection. The
points themselves are under a second, leaf mutex, held to add or to take
some: a producer never waits for a write.

Every `pub` method of a collection type enters the life, directly or
through a method that does, or is declared read-only with its reason:
`collection/write_gate_tests.rs` fails on a method that does neither.
`collection/stale_handle_tests.rs` runs each write through a kept handle
and checks that the new collection's files stay as they were, byte for
byte, and that a delete waits for a flush in.

**Lock order.** The life is position 0 of the collection-level order: a
write enters it before it takes any lock of the collection, so a thread
that waits at it, while a delete ends the life, holds none, and the
writes in can finish. A delete waits at it under the name's lock; no
write takes a lock of the database.

**No registry guard is held at it.** A thread that waits at the life of a
collection, or on a write in it, holds no guard of the database's
registries: every one that does something with a registered collection
takes a handle on it, releases the registry, and then acts
(`Database::handles`, `Database::handle`) — `flush_all` and `FLUSH` among
them. A guard held there closed a ring: a flush of every collection waits
at a life being ended, the delete ending it waits for the writes in, one of
those reads the registry from its observer behind a create queued for the
registry's write lock, and the create waits for the flush. A collection
deleted after its handle was taken has nothing to flush: it is skipped, and
counts as no failure.

`index/dir_life/gate_loom_tests.rs` runs the gate's own source under loom:
a write, a flush and a delete at once, in every interleaving within the
preemption bound, are each whole or refused, and none waits for ever.

### Foreign code runs with nothing held

A `DatabaseObserver` is foreign code: from any callback it may read, write,
flush or delete the very collection it hears of, create another, or wait
for a thread that does. It runs with no lock of the collection held, no
registry guard, no name's lock, and in no directory's life:

- a write that is reported gives its whole body to `Collection::run_write`,
  which enters the life, runs it, leaves, and only then tells the observer
  what the body returned that it did. No other write calls `on_upsert` or
  `on_delete` — the deprecated `Database::notify_upsert`, which writes
  nothing, calls `on_upsert` with what its caller says; the unit-test build
  asserts in `run_write` that the thread holds no lock of a collection and
  is in no life, and
  `collection/write_gate_tests.rs` fails on a method that makes a reported
  write from inside the life;
- the points a caller hands over as an iterator are collected before the
  life is entered, for the iterator is the caller's code too;
- `on_collection_created` and `on_collection_deleted` are sent once the
  name's lock is released, and the request callbacks (`on_query_request`,
  `on_ddl_request`, `on_dml_mutation_request`) and `on_query` before and
  after the work, never inside it;
- an auto-reindex event callback runs with no lock of its manager.

The one exception is the closure of `Database::update_guardrails_with`,
which edits a copy of the limits under their lock and, as its documentation
says, must not call the database.

`database/foreign_code_tests.rs` runs an observer that deletes, creates,
reads, writes and flushes in each callback, by every way that reports a
write, and the ring above, each under a timeout.

### One read per MATCH

`Collection::walk_then` takes the storage guards of a MATCH once and keeps
them until its rows are built: the walk, the scores, `ORDER BY`, `LIMIT` and
the vector and payload returned all read one state of the stores. A step
handed to it takes no storage lock and no `config` lock: the metric and the
payloads come with the guards (`MatchStorageGuards`). `VectorFirst` looks for
its seeds before, and the walk judges each seed again.

Two reads are outside that state. A text `MATCH` in the `WHERE` reads its hits
from the text index before the guards, so a node rewritten in between comes
back though its new text does not match. Edges are kept by the edge store,
which has its own locks: an edge replaced during the walk can be returned with
properties the `WHERE` did not read.

### Locks of two collections: a MATCH reading `@collection`

Every rule above orders the locks of **one** collection. A MATCH whose
pattern annotates a node with another collection (`(w:Warehouse@pricing)`)
reads that collection's properties during the walk, so it holds the
`payload_storage` read guard of `pricing` next to its target's
`vector_storage` and `payload_storage` guards — the only path that holds
two collections' locks at once.

**Rule**: those guards are taken by one function,
`match_exec::sources::MatchReads::acquire`, in a total order over
(collection instance, rank): instances by the address of their
`payload_storage`, and within the target `vector_storage` (2) before
`payload_storage` (3). Two MATCH queries annotating each other's collections
therefore take the shared locks in the same order, and with a writer queued
on each the fair `RwLock` cannot park either behind the other. Ordering by
*name* would not do: two racing opens of one name can briefly yield two
instances.

Two corollaries:

- **Resolve first.** The annotated handles are resolved
  (`Database::match_sources`) before any guard is taken: resolving a name
  can take the database's collection registry lock, which precedes every
  collection lock.
- **Lock once.** An instance is locked once however many annotations name
  it, and never when it is the target itself (`parking_lot`'s `RwLock` is
  not re-entrant).

`sources_tests::cross_annotating_matches_never_deadlock_against_queued_writers`
pins the rule: it deadlocks within seconds under any other order.

### Collection locks and rayon

The collection's own locks — every `RwLock` and `Mutex` field of
`Collection` (positions 1–12 above) and the async index builder's and
deferred indexer's queues (11) — follow one rule with respect to rayon:

> **No job on one of core's rayon pools takes a collection lock, and no
> thread holding one waits on a pool — except a thread that is no rayon
> worker, waiting on one of core's dedicated pools.**

Breaking it closes the cycle of #2343 one lock lower. A thread holds, say,
the `vector_storage` (2) read guard and waits for jobs on a pool; a writer
queues behind the guard; `parking_lot` then parks every new reader, so a job
that takes the guard parks too, and the holder waits for it forever. Two
shapes reach that wait:

- **Joining the pool one belongs to.** A thread waiting on a join executes
  that pool's other jobs meanwhile — the global pool's, or an application's,
  whose own jobs may call into a collection.
- **A rayon worker waiting on another pool.** `install` from a worker keeps
  running the worker's own pool's jobs while it waits (`rayon-core`'s
  `Registry::in_worker_cross`), so even a dedicated pool whose jobs take no
  lock does not protect a caller that is itself a worker: an application
  that merges, flushes or bulk-loads from its own rayon job would park its
  worker under the merge's guard.

The directory gate closes the same cycle with no lock at all: a delete
waits at it until the writes in have left, so a thread in the gate that
waits on the application's pool can be handed the delete, and waits for
itself. `Alive` therefore holds a `pools::Awaited`, and a parallel helper
called while the thread has one runs on `pools::on_guarded_pool`'s pool,
or, on a rayon worker, in sequence on that worker (`rayon_caller_tests`
trains a collection on one pool with its delete).

`crates/velesdb-core/src/pools.rs` is the only module that names rayon, and
every submission in core goes through it:

- **Its parallel helpers** (`pools::map` and the others) run on the calling
  thread's pool — the global pool from any other thread — and each one first
  asserts that the thread holds no collection guard. Legs that each take
  collection locks therefore run one after the other on the calling thread:
  the dense and sparse legs of a hybrid search, and `upsert_bulk`'s vector
  and payload stores.
- **Its dedicated pools** run parallel work their caller holds a guard
  across: `pools::on_guarded_pool` for a batch search's resolve and an
  aggregation's chunked scan under the storage guards and the lazy PQ
  training under the quantizer guards, and `pools::on_graph_pool` for the
  HNSW place, link and settle phases a merge into the index reaches under
  `vector_storage`'s read guard. Their jobs read through the guards their
  caller holds and take none, so a caller holding a guard always gets its
  workers back. A caller that is a rayon worker gets the sequential form of
  the work on its own thread instead — the graph pool places in slices under
  `PARALLEL_BATCH_MIN`, node by node — every time: no caller chooses. The
  same form answers a dedicated pool that cannot be built (the failure is
  logged): the work still makes progress on the calling thread.

`crate::lock_audit` checks the rule in every unit test. The collection's
locks are its `RwLock` and `Mutex` wrappers, so every accessor goes through
them: under `cfg(test)` an acquisition on a rayon worker panics — except on
a test's stand-in for an application's pool, whose jobs may call into a
collection — and each guard counts itself in a thread-local while it lives,
which the helpers' assert reads. `no_module_but_pools_names_rayon` refuses
any other module that names rayon, a thread pool, a parallel iterator or a
pool's `install`; its fixtures pin each way around it found so far. The
same rule holds one level down, where no pool is needed for the cycle:
`no_unjustified_thread_fanout` refuses every `std::thread` fan-out —
`thread::spawn`, `thread::scope`, a `JoinHandle`'s `join` — unless the site
carries `no collection lock`, the marker naming why it cannot close a cycle
(`scripts/check_hnsw_rayon_pool.py` holds `index/hnsw/` to the same rule,
keyed by ALLOWED reason instead of a marker).
`rayon_caller_tests` merges 256 ids from a one-worker application pool while
that pool's other job reads the collection behind a queued writer, and
requires the merge to finish.

Outside `cfg(test)` the wrappers are the `parking_lot` types with nothing
added, and an application calling a collection from its own rayon jobs is
served: from a worker, every write, the merge and the flush run without
waiting on a pool. A job that waits at the gate, or for a lock, keeps its
worker meanwhile, as any blocking call does: a pool whose every worker
waits so runs nothing else, and still ends, since what they wait for needs
none of them. What the audit cannot see: a path no unit test reaches,
and integration tests, which link the library built without `cfg(test)`.
Locks nested inside a field's value — `Bm25Index`'s, `PayloadMirror`'s,
`SecondaryIndex::BTree`'s, `QueryCache`'s and the edge store's shards — are
their types' own and outside the audit; no path holds one across a wait on
a pool.

## Quantized-Precision Backend Interior Mutability (RaBitQ, SQ8)

### Lock Layout

The codec-generic `QuantizedPrecisionHnsw<D, C>` (`RaBitQPrecisionHnsw` and
`Sq8PrecisionHnsw` are aliases over it) holds its quantizer and the code of every
row behind interior mutability. `quantized_precision.rs` and `quantized_fit.rs`
write the contract below once for every codec:

| Field | Type | Access Pattern |
|-------|------|---------------|
| `codes` | `RwLock<Option<Encoded<C>>>`: the quantizer and the codes by it | Read across a search; write across an insertion, and to put new codes in use |
| `install_gate` | `RwLock<()>` | Read across an insertion; write by what codes every row |
| `next_look` | `AtomicUsize` | The size of the graph at which to hold the quantizer against its rows, read by each insertion |
| `least_widths` | atomics | How wide a search must be to go by the codes; written by a fit, read by each search, several times by a filtered one. No search takes `codes` to know whether there are any |

### Lock Order

```
install_gate → codes → the locks of the graph
```

The quantizer and its codes are under one lock, so no search reads the codes of
one by another. The codes are positional, entry N for node N. An insertion
therefore holds `codes` for writing from the graph insertion to the push of the
code: two insertions cannot push in another order than their nodes', and no search
meets a node without its code.

### Fitting the Codes

An insertion trains the quantizer once the graph holds 1,000 rows, whatever was
loaded before, on 1,000 rows drawn over the whole graph, and codes every row by it.
After that, an insertion draws 1,000 rows again each time the graph has grown by a
quarter, and a quantizer that no longer suits them is replaced
(`TraversalCodec::retrained`: `sq8` only).

The gate is held for writing across the whole of it: the insertions running are
over, so every row is in the graph with its code, and the next ones wait. The new
codes are computed beside those in use, for which `codes` is not held; it is taken
only to swap them. Searches go on meanwhile, by the codes in use, and both sets are in
memory until the swap.

`install_trained_quantizer()` (a quantizer restored at open, `TRAIN QUANTIZER`)
codes every row under the same gate, and searches go on in the same way. It holds the
quantizer against the rows first, when they are 1,000 or more.
`reorder_for_locality()` also holds `codes` for writing, from before the first
node is renumbered until the new codes are there: searches wait for it.

### Contention

| Pattern | Impact |
|---------|--------|
| `codes.write()` across an insertion | Insertions run one at a time, and each walk of a search by the codes waits for the one running |
| A new quantizer | Insertions wait for one encoding of every row. Rows that stay alike cost one for the life of the graph. Rows that always change cost one per quarter of growth: a row is then coded five times on average, the first ones once for each |
| `reorder_for_locality()` | Searches and insertions wait for one encoding of every row |

## HNSW Entry-Point Promotion

### Entry-Point Updates

Readers load the entry point and the max layer, `AtomicUsize` fields of
`NativeHnsw`, without a lock:

```rust
entry_point: AtomicUsize,  // NO_ENTRY_POINT (usize::MAX) when empty
max_layer: AtomicUsize,    // Current maximum layer
```

Writers take the promotion lock (`promotion: Mutex<()>`, rank 8): the two
cases below, and the renumbering `reorder_for_locality` applies.

1. **Empty index**: `claim_first_entry_point` CASes `entry_point` from
   `NO_ENTRY_POINT` to the new node ID and sets `max_layer`, under the lock;
   only one thread wins. A graph that already has an entry point returns
   before taking the lock. A single insert that saw an empty graph but loses
   the claim connects through the winner, and a batch consumes its first node
   only when that node won (#2259).
2. **Layer promotion**: `promote_entry_point` returns before taking the lock
   when the node's layer does not exceed `max_layer`, the common case. Under
   the lock it checks again, stores the new `max_layer`, swaps in the new
   entry point (`swap`, `AcqRel`) and calls `reparent_entry_point`, which,
   under the vectors and layers read locks, clears the new root's anchor and
   links the previous entry point into the tree below it: into its list, or
   one below it when that list is full of protected entries. Two promotions
   that overlapped without the lock could reparent in the wrong order, the
   later one's clearing the anchor the earlier one had just given its node,
   and strand the tree below it (#2259).

**Transient inconsistency window**: Between the `max_layer` store and the
swap, a concurrent reader may see the new `max_layer` with the old
`entry_point`. This is safe: the walk down finds no neighbour of the old EP
at a layer where it has no edges, and enters the next one by it.

Entry-point promotion is rare (O(log_M(N)) times per index lifetime), so
the lock is almost never contended.

## CsrSnapshot Invalidation Pattern

### Graph Edge CSR Read Snapshot

`EdgeStore` and `ConcurrentEdgeStore` maintain an optional `CsrSnapshot` --
a Compressed Sparse Row representation of outgoing edges for zero-copy
neighbor access during BFS/DFS traversal.

**Lifecycle**:

1. **Build**: `build_read_snapshot()` materializes edges into contiguous
   arrays (`targets: Vec<u64>`, `edge_ids: Vec<u64>`) with a
   `FxHashMap<u64, (offset, len)>` index. Auto-built after loading from
   disk and after `flush()`.
2. **Read**: `csr_snapshot().neighbors(source_id)` returns `&[u64]` -- a
   zero-copy slice into the contiguous target array.
3. **Outdate**: a write (`add_edge`, `remove_edge`, `remove_node_edges`)
   drops the snapshot of an `EdgeStore`. On a `ConcurrentEdgeStore` it raises
   the store's mutation count, which makes the published snapshot outdated.
   Traversals read the shards until the snapshot is rebuilt.

**Debounced rebuild** (#905): the actual O(N+E) CSR rebuild (which clones every
edge into a fresh `EdgeStore`) is **debounced** rather than run on the first
read after any write. A traversal rebuilds only once
`CSR_REBUILD_WRITE_THRESHOLD` (64) mutations have been counted since the last
build; a batch counts every edge it inserted. Below that, it reads the shards:
debouncing trades a slightly slower read for avoiding a full rebuild on every
interleaved read/write.

**Freshness** (`ConcurrentEdgeStore`, `edge_concurrent/csr_state.rs`): the
snapshot is not stored under the shard `RwLock`s. It lives in an
`ArcSwap<CsrSnapshot>`, read with one atomic load, beside one `AtomicU64` that
counts the edge mutations. There is one rule, and one place that decides it:

- a writer changes its shards, releases its locks, raises the count, and
  returns;
- a build reads the count **before** it reads the first shard, and the
  snapshot carries that count, so both are published in one store;
- the snapshot is **current** when its count is the store's, and a rebuild is
  **due** when the store's is ahead by the threshold.

A write is counted after its shard change, so a build that read the count of a
write reads the shards after it; a write the build did not count leaves the
store's count ahead. No flag is cleared and nothing is subtracted when a build
publishes, so a write that lands during a build cannot be forgotten.

**One builder at a time**: builds hold a mutex (`CsrState::build`) and read the
count under it, so an older build never replaces a newer one. A traversal has
the shards to fall back on and only *tries* the lock: while another thread
builds, it reads the shards. A caller without a fallback (`get_csr_snapshot`,
`traverse_bfs_csr`, `traverse_bfs_filtered`, `build_read_snapshot`) waits for
the lock, then asks again whether the snapshot is current, since the build it
waited for may have begun before its own last write.
`label_count`, which plans a `MATCH`, is one of them only while no published
snapshot holds a label; after that it reads the last one published.

The neighbor-id index `build_read_snapshot()` also publishes is copied from the
CSR snapshot, under the same lock and with the same count, and read by the same
rule. A write drops it to free its memory, not to keep readers from it.

A delete's edge cascade decides on no snapshot: it reads which nodes have edges
from the shards (`has_stored_edges`), under `edge_wal_lock`.

**Lock order**: the build lock comes first, then one shard **read** lock at a
time; a build does not take `edge_ids`. A writer never takes the build lock, so
no cycle can form. The caller of a build must hold neither `edge_ids` nor a
shard lock.

### HNSW Base-Layer CSR Snapshot

The HNSW base layer publishes a flat CSR copy of its per-node neighbour lists
(`index/hnsw/native/csr_adjacency.rs`) in an `ArcSwapOption`. Unlike the edge
store, whose snapshot is current or not as a whole, freshness is judged per
node.

- **Write**: every mutation of a node's list stamps the node with the current
  epoch (`AtomicU32` per live node, allocated by chunk on first write)
  *while holding that list's write lock*. A write that leaves the list as it
  was stamps and dirties nothing (`Layer::with_neighbors_mut` takes the
  writer's report of whether it changed the list), and only a non-empty list
  makes its node live.
- **Build**: takes the non-blocking build lock, opens a fresh epoch — every
  attempt, published or abandoned, opens its own — **before** reading any list,
  copies the live nodes' lists with `try_read` (any contention abandons the
  build, so it never waits on a neighbour lock while the caller holds
  `Layers`), and publishes the snapshot tagged with that epoch. Nothing is
  cleared at publish time.
- **Read**: a node is read from the snapshot only when its stamp is older
  than the snapshot's epoch (`CsrState::serve`, the single owner of that
  decision); otherwise, and for nodes appended after the build, the reader
  takes the node's read lock, which stays authoritative. A write the build
  missed acquired its list lock after the build released it, so it observed
  the new epoch: no completed write is ever served stale.
- **Who rebuilds**: never a write. A search at entry, and the end of a batch
  insert, rebuild once the nodes written since the last build reach an eighth
  of the live nodes, and never fewer than 64; each asks again once it holds
  the build lock, so of two that found the same rebuild due only one copies
  the graph. A contended build backs off, a build that cannot succeed stops.
  `remap_ids` resets the snapshot, epochs and stamps under the `Layers` write
  guard and rebuilds; graph load resets the same state over the nodes its
  lists hold, then builds once. A snapshot is only read under the `Layers`
  guard it was loaded under, which is what makes that reset sound. The
  decision and its sources:
  [`hnsw-csr-amortized-rebuild.md`](decisions/hnsw-csr-amortized-rebuild.md).

## Performance vs Safety Tradeoffs

### Read-Heavy Workloads

- `RwLock` allows multiple concurrent readers
- Sharding distributes reads across independent locks
- **Recommendation**: Default 256 shards optimal for most workloads

### Write-Heavy Workloads

- Writers block readers on same shard
- Cross-shard writes require 2 locks
- **Recommendation**: 
  - Use batch inserts to amortize lock overhead
  - Consider `with_estimated_edges()` to optimize shard count

### Graph Traversal

- Uses "Read-Copy-Drop" pattern to minimize lock duration:

```rust
// ✅ CORRECT: Copy data, drop lock immediately
let neighbors: Vec<u64> = {
    let guard = shard.read();
    guard.get_outgoing(node).iter().map(|e| e.target()).collect()
}; // Guard dropped here

for neighbor in neighbors {
    // Process without holding lock
}
```

- **CsrSnapshot fast-path**: When a CSR read snapshot is available (built
  after load or after `build_read_snapshot()`), BFS/DFS reads neighbors via
  a contiguous `&[u64]` slice instead of per-shard edge lookup. Falls back
  to the shard-based path when writes have outdated the snapshot.

- **Parent-pointer path reconstruction**: BFS traversal uses a
  `FxHashMap<u64, (u64, u64)>` parent-pointer map instead of cloning path
  vectors at every edge expansion. Paths are reconstructed on-demand via
  `reconstruct_path()` only when a result is emitted, avoiding O(depth)
  allocations per expansion step.

## Known Limitations

1. **Cross-shard operations hold multiple locks**: 
   - Edge spanning 2 shards requires 2 locks + edge_ids lock
   - Mitigation: Lock ordering prevents deadlocks

2. **Large traversals can block writers**:
   - BFS/DFS with many nodes may hold locks longer
   - Mitigation: Read-Copy-Drop pattern releases locks quickly

3. **An HNSW vacuum holds the index write lock for its swap** (#2262):
   - The rebuild runs beside searches and writes, which carry on against the
     old graph. The writes made meanwhile are then copied into the new graph
     without the write lock, in at most four rounds, each taking the writes
     made during the one before, until 64 or fewer are left or four have run
   - Under the write lock, searches and writes wait while the swap copies,
     one insert at a time, every id mapped but not yet carried when the lock
     is granted, rebuilds the mapping of every live id and drops the old
     graph. The rounds and their threshold say when the catch-up stops
     trying, not how much is left: a write in flight — a whole batch —
     maps its ids after the last round looked and before the lock is
     granted, so what the swap copies has no upper bound. #2335 tracks
     bounding it
   - Nothing runs on rayon under that write lock: rayon workers running batch
     searches park on the index lock, so a parallel insert waiting for them
     there never finishes. The swap once did, and the vacuum hung with every
     search
   - `reorder_for_locality` and a running vacuum wait for each other: one
     maintenance lock, which writers and saves never take, serializes the two.
     A save made during the rebuild saves the old graph; the swap waits for its
     dump like for any read guard
   - Saves of one index wait for each other on a lock of their own, never on
     the maintenance lock: two saves into one directory rewrote the same
     files under one generation. In a collection, a flush also waits for a
     reorder that renumbers and saves (position 0c), never for a vacuum
   - The swap holds the index write lock for the mapping rebuild only, never
     for a copy: a **publishing** lock, taken shared by every mapping
     publication and exclusively by the vacuum for its last catch-up, freezes
     the remainder so it is settled outside the graph guard. Taken before the
     index lock, always, so the orders cannot cross; searches never take it.
     Unsealed, a write landing between the last catch-up round and the grant
     of the write guard was copied under that guard with no upper bound —
     measured at a whole 8 000-id working set in one swap (#2335)
   - The rebuild uses the index's own M, `ef_construction` and alpha, read
     from its graph, not the defaults for its dimension
   - A save holds the graph's vector read lock across its vectors file and its
     graph file, so an insert waits for both to be written: released between
     the two, a node pushed in between and linked into saved nodes left a
     save the next load refused
   - Mitigation: vacuum while writes are light; incremental updates remain
     preferred over a full rebuild

4. **No transactional semantics**:
   - Operations are atomic per-operation, not per-batch
   - Mitigation: Use flush() for durability checkpoints

5. **Enlarged crash recovery window during batch upsert**:
   - The 3-phase upsert pipeline (`batch_store_all` -> `per_point_updates` -> `bulk_index_or_defer`) writes vectors and payloads to storage before inserting into the HNSW graph. A crash between Phase 1 and Phase 3 leaves vectors in storage but missing from the HNSW index.
   - Mitigation: On `Collection::open()`, gap detection compares `storage.ids()` against `index.mappings` and re-indexes any missing vectors. See [HNSW Crash Recovery](#hnsw-crash-recovery) for the full recovery architecture and [SOUNDNESS.md](SOUNDNESS.md#hnsw-slot-allocation) for the slot allocation invariants.

## Best Practices

### For Users

1. **Dimension shards appropriately**:
   ```rust
   // For 100K edges
   let store = ConcurrentEdgeStore::with_estimated_edges(100_000);
   ```

2. **Prefer batch operations**:
   ```rust
   // ✅ Better: One lock acquisition
   collection.upsert(vec![point1, point2, point3])?;
   
   // ❌ Worse: Three lock acquisitions
   collection.upsert(vec![point1])?;
   collection.upsert(vec![point2])?;
   collection.upsert(vec![point3])?;
   ```

3. **Limit traversal depth**:
   ```rust
   // Always specify max_depth to prevent runaway traversals
   let nodes = store.traverse_bfs(start, 5);  // Max 5 hops
   ```

### For Contributors

1. **Follow lock ordering strictly**:
   - Document lock order in new concurrent structures
   - Use BTreeSet/BTreeMap for automatic ordering

2. **Use Read-Copy-Drop pattern**:
   - Never hold locks while processing data
   - Copy what you need, release lock, then process

3. **Add compile-time Send+Sync checks**:
   ```rust
   const _: () = {
       const fn assert_send_sync<T: Send + Sync>() {}
       assert_send_sync::<YourNewConcurrentType>();
   };
   ```

4. **Write Loom tests for new concurrent code**:
   ```rust
   #[cfg(loom)]
   #[test]
   fn test_your_concurrent_operation() {
       loom::model(|| {
           // Test concurrent access patterns
       });
   }
   ```

## HNSW Crash Recovery

### Problem Statement

HNSW graph persistence is intentionally deferred: `Collection::flush()` only
saves the HNSW graph to disk when `inserts_since_last_hnsw_save` exceeds
`HNSW_SAVE_THRESHOLD` (10 000 inserts). This amortizes the cost of
serializing the full HNSW graph (metadata, mappings, vectors, and graph
structure) across many write operations instead of paying it on every flush.

The trade-off is an enlarged crash recovery window: if the process crashes
between a vector storage write and the next HNSW save, the HNSW index on
disk will be missing those vectors. Two complementary recovery layers
ensure no data is lost.

### Recovery Architecture

```
┌────────────────────────────────────────────────────────────────────────┐
│                        Collection::open()                              │
│                                                                        │
│  0. load_config() — config.json                                        │
│                                                                        │
│  1. MmapStorage::new()                                                 │
│     ├─ Load vectors.idx (ID → offset mapping)                          │
│     ├─ Replay vectors.wal → restore writes since last flush_index()    │
│     ├─ Record the ids it names, or every id when a comparison of all   │
│     │  is asked for (index.recheck); used by step 7, pass 3            │
│     └─ Truncate WAL after successful replay                            │
│                                                                        │
│  2. LogPayloadStorage::new()                                           │
│     └─ Load payloads.snapshot, replay payloads.log past it             │
│                                                                        │
│  3. load_or_create_hnsw()                                              │
│     ├─ sweep_stale_arenas(): drop orphan arena files, before any load  │
│     ├─ Gate: native_meta.bin present? (commit point, written LAST)     │
│     ├─ Load native_hnsw.graph/.vectors/.gen + native_mappings.bin —    │
│     │  all generation-stamped (#617); a legacy native_vectors.bin      │
│     │  is generation-checked then discarded (PERF1)                    │
│     └─ Load failure or config mismatch → empty index (rebuild below)   │
│                                                                        │
│  4. load_bm25_index()                                                  │
│     └─ bm25.snapshot, then the ids bm25.wal names from the payloads;   │
│        payload rebuild if no snapshot                                  │
│        (loaded only where bm25.coverage vouches for it, then caught up │
│        on the payloads stored since; else rebuilt and vouched for)     │
│                                                                        │
│  5. Property index, label index + graph range indexes (both rebuilt    │
│     from the payloads in one scan), range index, edge_store.bin,       │
│     named sparse indexes                                               │
│     └─ each sparse snapshot, then its WAL replayed over it             │
│                                                                        │
│  6. reconcile_point_count()                                            │
│     └─ Count the size from storage (a graph: |vectors ∪ payloads|);    │
│        every write then moves it by what it changed (size.rs)          │
│                                                                        │
│  7. recover_index_state() — reconciliation passes                      │
│     ├─ Pass 1 (gap): recover_hnsw_gap                                  │
│     │  ├─ find_gap_ids: storage.ids() \ index.mappings                 │
│     │  ├─ retrieve_valid_vectors: load from mmap, validate dimension   │
│     │  └─ reindex_vectors: insert_batch_parallel into HNSW             │
│     ├─ Pass 2 (orphans): ids in index.mappings \ storage → remove      │
│     ├─ Pass 3 (stale): recorded ids on both sides — re-upsert when     │
│     │  the indexed vector ≠ storage (storage is the source of truth)   │
│     ├─ Pass 4 (unlinked): mapped ids whose node has no layer-0 link    │
│     │  (entry point exempt) — re-upsert onto a fresh, linked node      │
│     └─ Any pass mutated the index → index.save() before open returns   │
│        and index.recheck is removed                                    │
│                                                                        │
│  8. restore_auto_reindex_from_config(),                                │
│     restore_secondary_indexes_from_config()                            │
│                                                                        │
│  9. run_post_open_hooks()                                              │
│     ├─ replay edges.wal over edge_store.bin                            │
│     └─ restore_persisted_quantizers(): trained quantizer artifacts     │
└────────────────────────────────────────────────────────────────────────┘
```

### Layer 1: Vector Storage WAL Replay

**Module**: `crates/velesdb-core/src/storage/mmap/wal_replay.rs`

Every `MmapStorage::store()` and `store_batch()` call writes a CRC32-framed
entry to `vectors.wal` before updating the mmap and in-memory index; one the
WAL refuses updates neither and leaves nothing in the WAL
(`storage::append_log`). The WAL format uses a single-byte opcode prefix:

| Op | Name | Frame Layout |
|----|------|-------------|
| `0x01` | Store | `[op:1B][id:8B LE][len:4B LE][data:N B][crc32:4B LE]` |
| `0x02` | Delete | `[op:1B][id:8B LE][crc32:4B LE]` |

On `MmapStorage::new()`, the constructor calls `replay_wal_to_index()` which:

1. Opens `vectors.wal` and validates it uses the CRC32-framed format
   (legacy pre-#317 WAL files without CRC are detected, skipped and emptied).
2. Reads entries sequentially, verifying each CRC32 checksum. A CRC
   mismatch or truncated entry indicates a crash mid-write; replay stops
   at the corruption boundary (all prior valid entries are applied).
3. For store entries: writes the vector data into the mmap at the correct
   offset and updates the sharded index.
4. For delete entries: removes the ID from the sharded index.
5. Truncates the WAL file to zero after successful replay, preventing
   double-replay on the next startup.

This layer recovers vectors that were written to the WAL but not yet
persisted to `vectors.idx` (the index file is only written by
`flush_index()` or `flush_full()`, not by the fast `flush()` path).

### Layer 2: HNSW Reconciliation Passes

**Module**: `crates/velesdb-core/src/collection/core/recovery.rs`

After storage is fully reconstructed (Layer 1) and the persisted HNSW
index is loaded (or an empty one built when the load fails),
`Collection::open()` calls `run_crash_recovery()`, which runs the passes
below against the storage state, in order:

**Pass 1 — gap** (`recover_hnsw_gap`):

1. **Gap ID detection** (`find_gap_ids`): Iterates all IDs in
   `storage.ids()` and filters those not present in
   `index.mappings.contains(id)`. This is O(storage_count) with O(1)
   per-ID lookup in the sharded mappings.

2. **Vector retrieval** (`retrieve_valid_vectors`): Loads each gap
   vector from mmap storage, skipping entries with mismatched dimension
   (corruption) or missing data (concurrent deletion between `ids()` and
   `retrieve()` calls).

3. **Re-indexing** (`reindex_vectors`): Batch-inserts all valid gap
   vectors into the HNSW graph via `insert_batch_parallel`. The re-index
   uses the same parallel rayon-based insertion as normal upserts.

**Pass 2 — orphans** (`remove_orphan_ids`): ids present in
`index.mappings` but absent from storage (a delete reached the vector
WAL but not the next HNSW save) are soft-deleted from the index so the
tombstone cannot resurface in search results.

**Pass 3 — stale** (`reindex_stale_ids`): for every id to verify that is
present on both sides, the indexed sidecar vector is compared against the
storage bytes; on mismatch the storage value is re-upserted. The ids to
verify are those the Layer-1 replay read in the vector log (an upsert
landed there after the last HNSW save), or every stored id when the log
may not name them all (see "When every row is compared", below). An index
loaded without sidecar vector storage cannot be compared — when ids to
verify overlap its mappings it is replaced by an empty index and fully
rebuilt by pass 1 (`rebuild_if_unverifiable`).

**Pass 4 — unlinked** (`relink_unlinked_ids`): a mapping is not proof of
graph membership. `upsert_bulk`'s V2 path places each vector, maps its id
to the slot it got, and leaves linking that slot to the `AsyncIndexBuilder`, so
a save that races it persists mappings for nodes nothing links to (#2246).
Every mapped id whose node has an empty layer-0 list — the entry point
excepted, since a graph's first node has nothing to link to — is
re-upserted onto a fresh, linked node, and its old slot is left behind as
a tombstone.

When any pass mutated the index, `Collection::open()` re-saves it before
returning.

### When every row is compared

Pass 3 repairs the rows the vector log names. A row the log does not name
must therefore be in the saved index as it is stored. Four things break
that:

- the log is emptied, by a replay or a compaction, before the index that
  follows it is saved;
- the index is saved while a row is being written. It may hold the vector of
  a write then refused, whose record leaves the log, or the older of two
  writes of the row;
- the index's files are changed one after the other, by a save, or by a
  reorder, which renumbers the vectors in the file the graph reads: until the
  last one is written, they do not go together;
- records of the log cannot be read: the rows they were of are not known.

The first three ask for a comparison of every row at the next open, before
they happen: `storage::index_recheck` writes the empty file `index.recheck`
durably. One change of the index's files runs at a time, from that request to
its answer (`IndexRecheck::begin_save`, position 0c): beside another, the
first to end would remove the file while the other still writes. The file goes
once the index is saved with no write running beside the save, no row in a
queue, and no request made since the save started. An open removes it once its
passes are done and saved. If the process stops in between, the next open
finds the file and pass 3 verifies every id. In the last case the open that
reads the damaged log compares every row itself.

A clean shutdown leaves no file, so the comparison costs an open nothing
then. After a crash that left one, it reads every stored vector once.

### Gap Sources

Two distinct write paths can leave vectors in storage but absent from HNSW:

| Gap Source | Mechanism | Typical Window |
|-----------|-----------|---------------|
| **Normal insert gap** | `batch_store_all` writes vectors before `bulk_index_or_defer` inserts into HNSW. Crash between Phase 1 and Phase 3 of the 3-phase upsert pipeline. | Duration of Phase 2 (histograms, quantization) |
| **Deferred indexer gap** | `DeferredIndexer` buffers vectors in memory (up to `merge_threshold`, default 1 024) before batch-merging into HNSW. Crash before merge loses the buffer. | Up to `merge_threshold` vectors (memory-only, not WAL-protected) |

Both gaps are recovered by the same `recover_hnsw_gap` mechanism
because the recovery compares the final storage state against the HNSW
mappings, regardless of how the gap originated.

### Known Limitation: Delete-Insert Ambiguity

If a crash occurs between an HNSW delete and the corresponding storage
delete being persisted, a previously deleted vector may appear in storage
but not in HNSW. This is indistinguishable from an insert gap. Recovery
will re-index the deleted vector, effectively "resurrecting" it. This is
an intentional trade-off: resurrecting a deleted vector is preferable to
silently losing an inserted one. The window for this scenario is very
small (within a single `delete()` call).

### Startup Latency Impact

Recovery latency grows with the number of gap vectors. No run measures it;
what dominates at each size:

| Gap Size | Dominant Cost |
|----------|---------------|
| 0 (no gap) | One lookup per stored id |
| 1–100 vectors | Storage retrieval + HNSW insert |
| 100–1 000 vectors | Parallel HNSW batch insert |
| 1 000–10 000 vectors | Parallel HNSW batch insert (rayon) |
| > 10 000 vectors | Proportional to gap size; mitigated by `HNSW_SAVE_THRESHOLD` |

The `HNSW_SAVE_THRESHOLD` (10 000) bounds the maximum gap size in practice:
`flush()` forces an HNSW save after 10 000 inserts, so the worst-case
recovery inserts at most ~10 000 vectors into the graph. A graceful
shutdown via `flush_full()` saves the HNSW graph unconditionally, reducing
the gap to zero for planned restarts.

### Configuration Knobs

| Parameter | Default | Location | Effect |
|-----------|---------|----------|--------|
| `HNSW_SAVE_THRESHOLD` | 10 000 | `Collection::flush()` in `flush.rs` | Maximum inserts before `flush()` forces an HNSW save. Lower values reduce worst-case recovery time but increase flush latency. |
| `DurabilityMode` | `Fsync` | `MmapStorage` | Controls WAL write behavior. `Fsync`: full durability. `FlushOnly`: user-space flush only (faster, risk of OS-crash data loss). `None`: no WAL writes (for bulk import; no WAL replay possible). |
| `DeferredIndexerConfig.merge_threshold` | 1 024 | `collection.streaming.deferred` | Number of buffered vectors before deferred merge into HNSW. Larger values increase the deferred indexer gap window. |
| `DeferredIndexerConfig.max_buffer_age_ms` | 5 000 | `collection.streaming.deferred` | Maximum age of buffered vectors before a time-based merge. Provides a time bound on the deferred gap. |

### Flush Variants

| Method | WAL fsync | mmap flush | vectors.idx | HNSW save | Use Case |
|--------|-----------|-----------|-------------|-----------|----------|
| `Collection::flush()` | Yes | Yes | No | Only if > 10K inserts | Normal operation, periodic durability |
| `Collection::flush_full()` | Yes | Yes | Yes | Always | Graceful shutdown, before compaction |
| `MmapStorage::flush()` | Yes | Yes | No | N/A | Storage-level fast barrier |
| `MmapStorage::flush_full()` | Yes | Yes | Yes | N/A | Storage-level complete barrier |

### Persistence Format

HNSW index persistence uses atomic write-tmp-fsync-rename for crash safety.
Each save writes six files, every one stamped with the same monotonic
`generation: u64` (#617) so a crash between two renames is detected on
load. `native_meta.bin` is written LAST — its generation is the
authoritative commit point that `load_sidecars` checks the other
artefacts against, and its presence is the gate `load_or_create_hnsw`
uses to attempt a load at all.

| File | Contents | Format |
|------|----------|--------|
| `native_hnsw.vectors` | Vector data in `NodeId` order | Custom binary via `file_dump` |
| `native_hnsw.graph` | Graph structure (layers, neighbors) + params incl. `alpha` (header v3) | Custom binary via `file_dump` |
| `native_hnsw.gen` | Graph generation marker | postcard-serialized `u64` |
| `native_mappings.bin` | `id_to_idx`, `idx_to_id`, `next_idx`, generation | postcard-serialized HashMaps |
| `native_vectors.bin` (legacy, pre-PERF1) | `Vec<(internal_idx, Vec<f32>)>`, generation | Read for the generation check only, payload discarded; deleted on the next save |
| `native_meta.bin` | Dimension, metric, vector storage flag, storage mode, generation | postcard-serialized tuple |

### HNSW Delta WAL — Removed from Core (Disposition)

> **Decision**: the standalone `hnsw_delta_wal` module has been **removed
> from `velesdb-core`**. O(delta) fast / warm-standby recovery becomes a
> premium concern, built by consuming the `WalCursor` seam
> (`crates/velesdb-core/src/storage/wal_cursor.rs`) rather than a
> core-owned delta-WAL. This disposition is recorded here, alongside the
> WAL shippability contract, because both concern the WAL/recovery
> boundary.

Core previously carried a standalone `storage/hnsw_delta_wal.rs` module
that logged incremental graph mutations (edge add/remove, entry-point
changes) with the intent of enabling O(delta) graph recovery instead of a
full O(N*M) rebuild. It was **never wired** into the open / flush /
recovery path — `Collection::open()` and the recovery flow described above
never read or wrote it.

**Why it was not wired, and was removed instead of activated:**

- **Dead-in-core infrastructure.** Core recovery correctness is already
  fully provided by the reconciliation passes
  (`collection/core/recovery.rs`) against **storage as the single source of
  truth**. The delta WAL added nothing to correctness; the persisted graph
  load plus reconciliation is sufficient.
- **No speculative infrastructure.** An unexercised WAL format that must be
  kept byte-compatible with a graph format it never observes is exactly the
  silent-drift hazard the disposition set out to eliminate. Wiring it would
  make the HNSW graph a partial source of truth alongside storage,
  re-opening soundness invariants for a performance gain that only matters
  at cluster scale.
- **The O(delta) benefit is an enterprise concern.** Fast failover and
  warm-standby recovery belong to premium's clustering/replication story,
  not the local-first core. Premium can build it by **consuming the
  `WalCursor` seam** — the clean, supported extension point — which unifies
  "shippable WAL" and "delta recovery" behind one open seam rather than two
  half-built mechanisms. Core never depends on premium; premium consumes
  the cursor.

**On-disk / migration impact:** none. Current versions never wrote a
delta-WAL file, so the removal is a pure source deletion with no on-disk
artifact to migrate and no format-compatibility work required.

### Test Coverage

Recovery behavior is validated by the following test suite:

| Test | File | Scenario |
|------|------|----------|
| `test_no_gap_returns_zero` | `recovery_tests.rs` | No gap: storage and HNSW counts match |
| `test_empty_collection_no_recovery` | `recovery_tests.rs` | Empty collection: early exit |
| `test_crash_gap_detected_and_recovered` | `recovery_tests.rs` | Simulated gap: 2 vectors in storage but not HNSW |
| `test_gap_recovery_on_collection_reopen` | `recovery_tests.rs` | End-to-end: create, gap, flush, drop, reopen, verify search |
| `test_metadata_only_skips_recovery` | `recovery_tests.rs` | Metadata-only collections skip recovery |
| WAL replay tests | `wal_recovery_tests.rs` | CRC validation, legacy format detection, truncation |

## Storage Compaction Concurrency

### Exclusive Lock Scope

Storage compaction holds the `MmapStorage` write lock for the entire
duration of the operation. This is enforced at two levels:

1. **Synchronous path** (`MmapStorage::compact(&mut self)`): The method
   takes `&mut self`, so the caller must already hold an exclusive
   reference. No concurrent reads or writes are possible while compaction
   runs.

2. **Asynchronous path** (`compact_async(storage: Arc<RwLock<MmapStorage>>)`):
   Acquires `storage.write()` inside a `spawn_blocking` task and holds
   the write guard for the full compaction cycle. All readers and writers
   on the same `RwLock` are blocked until the guard is dropped.

```
compact_async()
├─ spawn_blocking
│  ├─ storage.write()          ← exclusive lock acquired
│  ├─ MmapStorage::compact()   ← rewrite active vectors to .tmp
│  │   ├─ build temp file
│  │   ├─ copy active vectors
│  │   ├─ atomic_replace(.tmp → .dat)
│  │   └─ rebuild index + flush
│  └─ drop(guard)              ← exclusive lock released
```

### Latency Impact

On large collections (>1M vectors), compaction rewrites the entire active
vector set to a new file and atomically replaces the original. This can
block all reads and writes for seconds, depending on disk throughput and
vector dimensionality. This is an intentional correctness-over-performance
trade-off: holding the exclusive lock prevents readers from observing a
partially rewritten file and writers from appending to a file that is about
to be replaced.

### Crash Recovery

`recover_compaction_artifacts()` runs automatically during
`MmapStorage::new()` to repair any interrupted compaction. The recovery
logic inspects leftover intermediate files:

| State on Disk | Interpretation | Recovery Action |
|---------------|---------------|-----------------|
| `.bak` exists, original missing | Crash after rename-to-backup, before new file swap | Restore `.bak` as original |
| `.bak` exists, original exists | Compaction completed, backup not yet cleaned up | Remove `.bak` |
| `.tmp` exists | Incomplete compaction (temp file never swapped in) | Remove `.tmp` |

This ensures the storage directory is always in a consistent state before
the mmap file is opened, regardless of when the previous process crashed.

**Module**: `crates/velesdb-core/src/storage/compaction.rs`
(`recover_compaction_artifacts`, `atomic_replace`)

### Future Roadmap

Copy-on-write compaction that allows concurrent reads during the rewrite
phase is planned for the enterprise edition. The current exclusive-lock
design is the baseline for correctness validation.

## Testing Concurrency

### Running Loom Tests

These validate **hand-written loom models** of the lock ordering
(`tests/loom_tests.rs`, `src/storage/loom_tests.rs`), not the production
`parking_lot`/`dashmap` types directly. The tests gate on `cfg(loom)`; the
crate's `build.rs` bridges the `loom` Cargo feature to that cfg, so the feature
flag alone activates them — `RUSTFLAGS="--cfg loom"` is **not** required locally
(CI still sets it explicitly, which is harmless — the cfg is idempotent). A bare
`cargo test --features loom` (without the bridge) would compile loom but run
zero tests, which is the trap the build.rs removes.

These are the commands CI runs (`quality-deep.yml`), with the preemption bound
it uses; the `RUSTFLAGS` is redundant locally and harmless.

```bash
# Integration models (tests/loom_tests.rs)
LOOM_MAX_PREEMPTIONS=3 RUSTFLAGS="--cfg loom" cargo test -p velesdb-core --features loom,persistence --test loom_tests -- --test-threads=1

# Storage models (src/storage/loom_tests.rs, a unit-test target)
LOOM_MAX_PREEMPTIONS=3 RUSTFLAGS="--cfg loom" cargo test -p velesdb-core --features loom,persistence storage::loom -- --test-threads=1
```

### Stress Testing

```bash
# Run stress tests with multiple threads
cargo test --test stress_concurrency_tests -- --test-threads=1
```

### HNSW Slot Allocation

For how an insert gets its slot — one allocator, the arena, with the mapping
following it under the index read guard — see
[SOUNDNESS.md: HNSW Slot Allocation](SOUNDNESS.md#hnsw-slot-allocation).

## References

- [Rust Atomics and Locks (Mara Bos)](https://marabos.nl/atomics/)
- [The Rustonomicon - Concurrency](https://doc.rust-lang.org/nomicon/concurrency.html)
- [parking_lot documentation](https://docs.rs/parking_lot/)
- [Loom crate](https://github.com/tokio-rs/loom)

---

*Last updated: 2026-08-09 · Applies to: velesdb-core 8.2.0 (this revision: corrected the lock-order enforcement section — `assert_lock_order` is unwired in production, the HNSW tracker is debug-only, warn-only and partial, the collection tier is convention-only — and the CSR snapshot thread-safety section to describe the lock-free `ArcSwap` + dirty-flag protocol; previous revision noted: HNSW persisted-graph reload at open; storage compaction concurrency)*
