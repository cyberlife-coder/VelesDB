# Concurrency & Locking Guide

This guide explains how VelesDB handles concurrent access, file locking,
and thread safety. It covers single-process multi-threading, multi-process
protection, and best practices for production deployments.

> **Looking for write throughput tuning?** See
> [Write Concurrency Model](WRITE_CONCURRENCY.md) for the single-writer-per-collection
> model, batching patterns, and Enterprise tier options.

## Table of Contents

- [Quick Start](#quick-start)
- [File-Level Locking (Multi-Process)](#file-level-locking-multi-process)
- [Thread Safety (Multi-Thread)](#thread-safety-multi-thread)
- [Read vs Write Concurrency](#read-vs-write-concurrency)
- [Graph Edge Sharding](#graph-edge-sharding)
- [Storage Durability Modes](#storage-durability-modes)
- [Error Codes](#error-codes)
- [Best Practices](#best-practices)
- [FAQ](#faq)

---

## Quick Start

VelesDB is designed for **single-process, multi-threaded** access:

```rust
use std::sync::Arc;
use velesdb_core::Database;

// Open the database (acquires exclusive file lock)
let db = Arc::new(Database::open("./my_data")?);

// Share across threads safely — Database is Send + Sync
let db_clone = Arc::clone(&db);
std::thread::spawn(move || {
    let results = db_clone.search("documents", &query_vec, 10).unwrap();
});
```

**Key rules:**
- One process per database directory (enforced by OS-level file lock)
- Multiple threads can read and write concurrently within that process
- Reads scale linearly with thread count
- Batch writes for best throughput

---

## File-Level Locking (Multi-Process)

### How It Works

When you call `Database::open("./data")`, VelesDB creates a lock file
at `./data/velesdb.lock` and acquires an **exclusive OS-level lock**
using the `fs2` crate. This prevents any other process from opening the
same database directory.

```
./data/
  velesdb.lock      <-- Exclusive lock held by the process
  my_collection/
    config.json
    vectors.bin
    ...
```

### What Happens on Conflict

If a second process tries to open the same directory:

```rust
let db2 = Database::open("./data");
// Returns: Err([VELES-031] Database is already opened by another process: ./data)
```

The open does not wait for the other process to finish: it fails after a
quarter of a second. That short wait is for a program that closes a database
while it starts another process, which has a copy of the lock file until it
runs its own program.

A process forked while the database is open holds the lock too. The directory
can be opened again once both have closed it.

### Lock Release

The lock is released automatically when the `Database` instance is dropped:

```rust
{
    let db = Database::open("./data")?;
    // ... use db ...
} // Lock released here (RAII)

// Another process can now open ./data
let db2 = Database::open("./data")?; // OK
```

If the process crashes, the OS automatically releases the file lock.
No stale lock files are left behind.

### Multi-Process Alternatives

If you need multiple processes to access VelesDB data:

| Approach | Use Case |
|----------|----------|
| **velesdb-server** (REST API) | Multiple clients via HTTP |
| **Separate directories** | Each process owns its own data |
| **Process coordination** | Open/close sequentially with external lock |

---

## Thread Safety (Multi-Thread)

### All Types Are `Send + Sync`

`Database`, `VectorCollection`, `GraphCollection`, and `MetadataCollection`
all implement `Send + Sync`. You can safely share them across threads
using `Arc<Database>`.

### Lock Hierarchy

VelesDB uses `parking_lot::RwLock` (not `std::sync::RwLock`) throughout.
Benefits:
- **No poisoning** — a panicking thread does not corrupt locks
- **Multiple concurrent readers** — reads never block each other
- **Fast** — optimized for read-heavy workloads

Internally, each collection maintains independent locks for different
subsystems:

```
Database
  |-- collections registry (RwLock)     -- short-lived, metadata only
  |-- vector_colls registry (RwLock)
  |-- graph_colls registry (RwLock)
  |-- schema_version (AtomicU64)        -- lock-free
  |
  +-- Collection "docs"
        |-- config (RwLock)             -- rarely written
        |-- vector_storage (RwLock)     -- mmap-backed vectors
        |-- payload_storage (RwLock)    -- append-only WAL
        |-- hnsw_index (internal RwLock) -- read-heavy search
        |-- edge_store (sharded RwLocks) -- graph edges
        |-- query_cache (lock-free)     -- parsed query cache
        +-- write_generation (AtomicU64) -- lock-free counter
```

**Lock ordering** is strictly enforced to prevent deadlocks. The full
ordering is documented in the source code and `docs/CONCURRENCY_MODEL.md`.

---

## Read vs Write Concurrency

### Reads (Search, Query, Traverse)

- Multiple threads can search **simultaneously** with zero contention
- The HNSW index uses a `RwLock` that allows unlimited concurrent readers
- ID-to-index mappings use `DashMap` (lock-free concurrent hash map)
- Parsed query plans are cached lock-free

**Scalability:** Search throughput grows with thread count, but not
linearly: 8 concurrent searches reached ~5× the throughput of one on an
Apple M5 Pro (100K × 768-d, issue #967), limited by DRAM latency, not by
locks.

### Writes (Upsert, Delete)

- Writes acquire a **write lock** on the affected subsystems
- A write blocks other writes to the same collection, but only briefly
- Writes do **not** stop searches of the HNSW index: an insert takes the
  index's lock shared, as a search does, and a write the deferred indexer
  or the async index builder holds back is scored exactly by every search
  until it is indexed
- Payload writes are append-only (WAL), minimizing lock duration

### Mixed Workloads

VelesDB is optimized for **read-heavy, write-light** workloads typical
of AI/RAG applications:

| Operation | Lock Type | Duration | Blocks Reads? |
|-----------|-----------|----------|---------------|
| Vector search | Read | Microseconds | No |
| Graph traversal | Read (per-shard) | Microseconds | No |
| Payload lookup | Read | Microseconds | No |
| Single upsert | Write | Not measured | Briefly |
| Batch upsert (1000) | Write | Not measured | Briefly |
| Collection create | Write (registry) | Not measured | No (different lock) |
| HNSW vacuum: snapshot | Read (index) | Copies every live vector | No |
| HNSW vacuum: rebuild | None while inserting (at most two brief reads: the storage mode, and a quantized index's quantizer) | Inserts every live vector into a new graph, built with the index's own M, `ef_construction` and alpha: the bulk of a vacuum, seconds on a large index | No: searches and writes run on the old graph |
| HNSW vacuum: catch-up | Read (index) while listing the writes made during the rebuild and copying their vectors out; none while inserting them | Copies those writes into the new graph, in at most four rounds, each taking the writes made during the one before, until a round sees 64 or fewer, or four have run | No: searches and writes run on the old graph |
| HNSW vacuum: sealed settle | Publishing lock (exclusive); read (index) while it lists the remaining writes and copies their vectors out; none while inserting them, and never on the global rayon pool | The writes made since the last catch-up round, copied into the new graph. Sealed, that set cannot grow — no write can publish a mapping — so this is what used to have no bound, now bounded and paid **outside** the graph guard (#2335) | No: searches run throughout; writers wait to publish |
| HNSW vacuum: swap | Write (index) | Rebuilds the mapping of every live id and drops the old graph. No insert: the sealed settle left nothing to copy. Measured, 8 vacuums against a writer upserting 2 000-id batches over an 8 000-id window: **60 000 ids settled under the seal, 0 under the write guard**, against 60 000 under the guard with a peak of 8 000 in one swap before | Yes |
| HNSW `reorder_for_locality` | Write (index) | The whole pass: renumbers every node and moves every vector | Yes |
| HNSW save | Save lock (per index) for the whole save; read (index) while it copies the mappings and writes the graph files | The graph files, then the mappings and meta files under the save lock only | No (see below) |

`vacuum` and `reorder_for_locality` also hold a maintenance lock for their
whole run, so each waits for the other; searches, writes and saves never take
it. `vacuum` additionally seals a **publishing** lock for its last catch-up
and its swap: every mapping publication — `insert`, `insert_batch_parallel`
and the direct writer — holds it shared, and takes it **before** the index
lock, never the other way round, so the two orders cannot cross. Searches
never take it. It is what turns the swap's remainder from unbounded into
empty: `new` is the vacuum's own graph, invisible until the swap, so
inserting into it never needed the index write guard — only the mappings had
to hold still, and this is what holds them. Saves of one index hold a save
lock of their own for their whole run, so two saves wait for each other and
never for a vacuum. In a collection, a reorder and its save count as one save:
a flush waits for them, not for the vacuum the reorder may wait for. `HnswIndex` and
`NativeHnswIndex` each hold one: they are two wrappers over the same files,
and a lock on only one of them leaves the other pair of saves reading one
generation and stamping it twice. A save made during a vacuum's rebuild saves the old graph, and the swap
waits for its dump like for any read. A save holds the graph's vector read
lock from the start of its vectors file to the end of its graph file, so an
insert waits for both files, and since `parking_lot` locks are task-fair, a
search arriving after that insert waits too.

---

## Graph Edge Sharding

For graph-heavy workloads, `ConcurrentEdgeStore` distributes edges across
**multiple independent shards**, each with its own lock:

```
ConcurrentEdgeStore
  |-- shard[0]  (RwLock<EdgeStore>)  -- nodes 0, 256, 512, ...
  |-- shard[1]  (RwLock<EdgeStore>)  -- nodes 1, 257, 513, ...
  |-- ...
  +-- shard[255] (RwLock<EdgeStore>) -- nodes 255, 511, 767, ...
```

Shard assignment: `shard_index = node_id % num_shards`

### Automatic Shard Sizing

VelesDB automatically sizes the number of shards based on estimated
edge count:

| Estimated Edges | Shards | Rationale |
|----------------|--------|-----------|
| < 1,000 | 1 | No contention at small scale |
| 1K - 64K | 16-64 | Moderate parallelism |
| 64K - 1M | 64-128 | High parallelism |
| > 1M | 256 | Maximum distribution |

### Cross-Shard Operations

Adding an edge between nodes in different shards requires locking both
shards. VelesDB always acquires shard locks in **ascending order** to
prevent deadlocks:

```
Edge: node 5 --> node 300
  shard(5)   = 5 % 256 = 5
  shard(300) = 300 % 256 = 44

  Lock order: shard[5] first, then shard[44]  (5 < 44)
```

---

## Storage Durability Modes

The payload WAL (Write-Ahead Log) supports three durability modes,
each with different locking characteristics:

| Mode | Safety | Performance | Use Case |
|------|--------|-------------|----------|
| `Fsync` (default) | Full durability | Slower writes | Production data |
| `FlushOnly` | Survives crashes, not power loss | Faster | Non-critical data |
| `None` | Best-effort | Maximum throughput | Re-derivable data (embeddings) |

In `Fsync` mode, each write batch issues an `fsync()` call that
forces data to disk. This holds the write lock slightly longer but
guarantees no data loss on crash or power failure.

### Mmap Epoch Protection

Vector storage uses memory-mapped files with an **epoch counter**
(`AtomicU64`). When the mmap is resized (e.g., after a large batch
insert), the epoch increments. Any outstanding read guards from the
previous epoch are invalidated:

```
Thread A: guard = storage.read()     // epoch = 5
Thread B: storage.upsert(big_batch)  // triggers remap, epoch = 6
Thread A: guard.access_vector(42)    // ERROR: EpochMismatch (VELES-026)
Thread A: guard = storage.read()     // re-acquire, epoch = 6, OK
```

This prevents use-after-free on resized memory maps without
requiring exclusive locks during reads.

---

## Error Codes

| Code | Error | Cause | Recovery |
|------|-------|-------|----------|
| `VELES-026` | `EpochMismatch` | Read guard invalidated by mmap resize | Re-acquire the guard and retry |
| `VELES-031` | `DatabaseLocked` | Another process holds the lock file | Close the other process, or use a different data directory |

---

## Best Practices

### 1. Share One Database Instance

```rust
// GOOD: One instance shared via Arc
let db = Arc::new(Database::open("./data")?);
// Pass Arc::clone(&db) to each thread

// BAD: Multiple instances of the same directory
let db1 = Database::open("./data")?;
let db2 = Database::open("./data")?; // ERROR: VELES-031
```

### 2. Batch Your Writes

Each write acquires and releases locks. Batching amortizes this cost:

```rust
// GOOD: One lock acquisition for 1000 points
collection.upsert(points_batch_of_1000)?;

// BAD: 1000 separate lock acquisitions
for point in &points {
    collection.upsert(vec![point.clone()])?;
}
```

**Rule of thumb:** batch 100-10,000 points per upsert call.

### 3. Prefer Read-Heavy Architectures

VelesDB excels when reads far outnumber writes. Typical AI/RAG patterns
fit naturally:

- **Ingest phase:** bulk load embeddings (write-heavy, but one-time)
- **Query phase:** many concurrent similarity searches (read-heavy)

### 4. Batch Writes Instead of Lowering Durability

A collection's storage is opened with `DurabilityMode::Fsync`: no collection
or `VelesConfig` setting lowers it. Every write call syncs its WAL before it
returns, once per storage per call (each named sparse index has its own WAL), so the cost is per call, not per point:
`upsert_bulk` and `upsert_bulk_from_raw` write a whole batch for the price of
one sync.

```rust
// One WAL sync per storage for the whole batch, instead of one per point
collection.upsert_bulk(&points)?;
```

The lower-level `velesdb_core::storage::MmapStorage::new_with_durability`
and `LogPayloadStorage::new_with_durability` take a `DurabilityMode` for code
that builds directly on the storage layer.

### 5. Size Graph Shards Appropriately

If you know the approximate edge count upfront:

```rust
// Pre-size for 500K edges
let edge_store = ConcurrentEdgeStore::with_estimated_edges(500_000);
// Automatically selects 128 shards
```

### 6. Avoid Long-Held References

Do not hold collection references across `await` points in async code.
Acquire, use, and drop:

```rust
// GOOD: Short-lived borrow
let results = db.search("docs", &query, 10)?;
// Lock released, process results freely

// BAD: Holding a collection guard across async boundaries
let coll = db.get_vector_collection("docs").expect("collection exists");
tokio::time::sleep(Duration::from_secs(1)).await; // Lock held!
let results = coll.search(&query, 10)?;
```

---

## FAQ

### Can I use VelesDB from multiple threads?

Yes. All VelesDB types are `Send + Sync`. Wrap the `Database` in an
`Arc` and clone it for each thread. Reads scale linearly.

### Can I use VelesDB from multiple processes?

No, not on the same data directory. VelesDB enforces single-process
access via OS-level file locking (`velesdb.lock`). For multi-process
access, use `velesdb-server` which exposes a REST API.

### What happens if my process crashes while writing?

The WAL (Write-Ahead Log) ensures durability in `Fsync` mode. On next
`Database::open()`, the WAL is replayed to recover uncommitted writes.
The OS automatically releases the file lock on crash.

Additionally, HNSW gap detection runs on open: if vectors were written
to storage but not yet indexed in the HNSW graph (e.g., due to a crash
during the batch upsert pipeline), they are automatically re-indexed.
See [Crash Recovery Testing](../contributing/CRASH_RECOVERY_TESTING.md)
for details.

### Can reads and writes happen at the same time?

Yes. VelesDB uses `RwLock` which allows multiple concurrent readers.
A write briefly blocks other writers on the same collection, but reads
continue on the HNSW index (a write held back for indexing is scored
exactly by every search until it is indexed).

### How do I avoid deadlocks?

You don't need to worry about this — VelesDB enforces strict lock
ordering internally. All internal locks follow a numbered hierarchy
(config < vector_storage < payload_storage < ... < edge_store).
Cross-shard graph operations always lock in ascending shard order.

### Is there a lock-free mode?

The HNSW ID mappings (`DashMap`), query cache, schema version, and
write generation counter are already lock-free. The core data structures
(vectors, payloads, graph edges) require locks for consistency, but
lock duration is minimized through batching and sharding.

---

## Further Reading

- [Concurrency Model (internal)](../CONCURRENCY_MODEL.md) — Full lock
  ordering specification and deadlock prevention proofs
- [Soundness Audit](../SOUNDNESS.md) — Unsafe code audit with
  concurrency invariants
- [Tuning Guide](TUNING_GUIDE.md) — HNSW parameter tuning for
  recall/performance tradeoffs
- [Server Security](SERVER_SECURITY.md) — TLS, authentication, and
  rate limiting for `velesdb-server`
