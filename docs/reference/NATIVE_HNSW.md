# Native HNSW Implementation

`VelesDB` includes a **custom native HNSW implementation** — VelesDB's single native HNSW implementation (no pluggable backends) since v1.0.

> **🎉 v1.0**: `hnsw_rs` dependency **completely removed**. Native HNSW is now the only implementation.

## Performance

*A historical comparison against `hnsw_rs`, recorded on 2026-01-08 while it was still an optional backend and published in the 1.0.0 changelog, the release that removed it. The machine is not recorded, and the comparison can no longer be re-run; current figures are in [BENCHMARKS.md](../BENCHMARKS.md#5-hnsw-vector-search).*

| Operation | Native HNSW | `hnsw_rs` | Improvement |
|-----------|-------------|-----------|-------------|
| **Search (100 queries, 5K vectors)** | 26.9 ms | 32.4 ms | **1.2x faster** ✅ |
| **Parallel Insert (5K vectors)** | 1.47 s | 1.57 s | **1.07x faster** ✅ |
| **Recall** | ~99% | baseline | Parity ✓ |

> **Key insight**: Native HNSW excels at **search operations** — the most critical path for production workloads.

## Usage (v1.0+)

No feature flags needed. Native HNSW is the only implementation:

```toml
[dependencies]
velesdb-core = "8.2.0"
```

## API

When enabled, `NativeHnswIndex` is exported alongside the standard `HnswIndex`:

```rust
use velesdb_core::index::hnsw::NativeHnswIndex;
use velesdb_core::DistanceMetric;

// Create index
let index = NativeHnswIndex::new(768, DistanceMetric::Cosine);

// Insert vectors
index.insert(1, &vec![0.1; 768]);
index.insert_batch(&[(2, vec![0.2; 768]), (3, vec![0.3; 768])]);

// Search
let results = index.search(&query, 10);

// Persistence
index.save("./my_index")?;
let loaded = NativeHnswIndex::load("./my_index", 768, DistanceMetric::Cosine)?;
```

## Architecture

```
┌─────────────────────────────────────────────────────────────────┐
│                     NativeHnswIndex                             │
├─────────────────────────────────────────────────────────────────┤
│  inner: NativeHnswInner      (HNSW graph + SIMD distances)      │
│  mappings: ShardedMappings   (lock-free ID <-> index mapping)   │
└─────────────────────────────────────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────────┐
│                     NativeHnsw<D>                               │
├─────────────────────────────────────────────────────────────────┤
│  distance: SimdDistance      (AVX2/SSE/NEON optimized)          │
│  vectors: RwLock<ContiguousVectors>  (64-byte aligned storage)  │
│  layers: RwLock<Vec<Layer>>  (hierarchical graph)               │
│  entry_point: AtomicUsize    (lock-free reads, locked moves)    │
│  max_layer: AtomicUsize      (lock-free reads, locked moves)    │
└─────────────────────────────────────────────────────────────────┘
```

## Available Methods

### Construction

| Method | Params | Recall | Speed | Description |
|--------|--------|--------|-------|-------------|
| `new(dim, metric)` | `auto(dim)`: M=24, ef_construction=300 up to 256 dims; M=32, 400 above | ≥95% target¹ | Baseline | Production workloads |
| `with_params(dim, metric, params)` | Custom | Custom | Custom | Full control |
| `new_turbo(dim, metric)` | M=12, ef=100 | Lower (not measured) | 4.9x faster ² | Bulk import, dev, benchmarks |
| `new_fast_insert(dim, metric)` | as `new` | as `new` | as `new` | `new` with exact-distance features off: `brute_force_search_parallel` returns nothing; `Perfect` still scans every stored vector |

¹ The collection default path (`auto()` parameters) measured 97.6% recall@10 end to end (10K × 384D clustered set, Balanced then at ef 128; 2026-03-27 on 1.7.2).

² Sequential inserts against `new`, measured on `HnswIndex` with the same parameters (1K × 768D, 2026-03-23 on 1.6.0): [BENCHMARKS.md](../BENCHMARKS.md#index-constructor-insert-speed).

### Operations

| Method | Description |
|--------|-------------|
| `insert(id, vector)` | Insert single vector |
| `insert_batch(&[(id, vec)])` | Batch insert |
| `insert_batch_parallel(items)` | Parallel batch insert |
| `search(query, k)` | Standard search (Balanced mode) |
| `search_with_quality(query, k, quality)` | Search with quality preset (Fast/Balanced/Accurate/Perfect/Adaptive/AutoTune). On this type every preset walks the graph: `Perfect` at its large ef, `Adaptive` at `max(min_ef, k)` without escalating, `AutoTune` at Balanced's ef — each scaled up to 2x its ef above 10K vectors by `ef_search_for_scale`, `Adaptive` within its `max_ef`; `Custom` walks with the ef given; `brute_force_search_parallel` is the exhaustive path |
| `search_batch_parallel(queries, k, quality)` | Batch parallel search, each query as `search_with_quality` |
| `brute_force_search_parallel(query, k)` | Exact search: the exact top-k under the index's distance; nothing on an index built with `new_fast_insert` or loaded from one |
| `remove(id)` | Remove vector |

### Persistence

| Method | Description |
|--------|-------------|
| `save(path)` | Save index to disk |
| `load(path, dim, metric)` | Load index from disk |

#### `.vectors` on-disk layout

| bytes | field |
|---|---|
| 0..4 | format version, `u32` LE |
| 4..12 | vector count, `u64` LE |
| 12..16 | dimension, `u32` LE |
| 16 | flags (v2 only): bit 0 set = every vector is unit-norm cosine, written by a pre-normalized engine, so a load skips the norm check; 0 in files written before the flag (#2246) |
| 17..*data_offset* | reserved, zero-filled (v2 only) |
| *data_offset*.. | `count * dimension` values, `f32` LE |

`data_offset` is **16 in v1** and **4096 in v2**. Both versions are read; only
v2 is written.

The v2 gap is not padding for its own sake. The graph's f32 arena hands out
`&[f32]` built with `slice::from_raw_parts`, whose contract requires proper
alignment, so a payload starting at byte 16 could never be mapped as one. v2
moves it to a page boundary, which is the precondition for retiring the
duplicate arena copy entirely (#2173). Until a later version claims part of the
gap for header fields, it is zero-filled so that version can tell an unset field
from a set one.

The payload is explicitly little-endian on every target — `.vectors` is
portable, unlike the native-endian arena file beside it, and anything that later
maps it directly inherits that constraint and must gate on `target_endian`.

**Downgrading works, and that was measured rather than reasoned about.** A
current binary reads v1 and v2, and a binary from before v2 opens a v2 database
too. Its reader refuses a v2 header with `Unsupported version: 2`, and the open
path treats that like any unreadable `.vectors`: a warning, then the index is
rebuilt from `vectors.dat` / the WAL, because `.vectors` is a derived artifact.
Checked against a real `v6.0.0` build; the rebuild is pinned by
`a_corrupt_vectors_file_does_not_prevent_opening`, the warning by
`reopening_with_unusable_vectors_file_warns` (#2245).
This page said the opposite until #2246; the CHANGELOG had been corrected first.

#### The file may be the arena

Since #2173 a v2 `.vectors` is mapped directly as the graph's f32 arena instead
of being read into a second buffer, when three conditions hold:

1. the file is v2, so its payload starts page-aligned;
2. the target is little-endian, matching the payload's declared byte order;
3. the store holds at least `ContiguousVectors::MIN_ARENA_CAPACITY` vectors.

The third is not a performance threshold. Below it an arena is sized up to that
floor and the file grows to match, so adoption would *write* — and **opening a
collection must never write to it**, because `velesdb-memory`'s migration resume
proves a source store unchanged by hashing these files.

Anything outside those conditions falls back to a disposable arena and the copy
path, with a warning. A mapped arena is an optimisation, never a requirement: a
filesystem that refuses the mapping costs the optimisation and nothing else.

Two consequences worth knowing when reading this code:

- A graph that adopted `.vectors` holds **no `ArenaHome`**. `ArenaHome::drop`
  removes its file unconditionally, so the durable store is protected by the
  absence of a home rather than by a flag telling it not to delete.
- `save()` does not truncate an adopted file. It flushes the mapped pages, then
  rewrites the header in place — pages before header, so a reader never sees a
  header claiming more vectors than the file holds.

#### Load-time validation (untrusted file safety)

A persisted index is treated as **untrusted input**. `load` validates the
`.graph` file against the trusted vector `count` (read from the `.vectors` file)
**before** any node ID can reach the search hot path, which uses `get_unchecked`
on the contiguous vector buffer. All of the following are checked once at load
and a violation is rejected with `InvalidData`:

- Graph header `count_check` must equal the vector `count` (mismatched
  `.graph` / `.vectors` files are rejected).
- `entry_point < count` (when `count > 0`).
- Every neighbor ID is `< count`.
- `num_neighbors` per node is capped (`MAX_NEIGHBORS_PER_NODE`), and node
  iteration is bounded by the **remaining file length** (each node serializes at
  least a 4-byte length), not a static ceiling — so a corrupt length field
  cannot drive an unbounded allocation.
- The `.vectors` header `(count, dimension)` is validated to fit within the
  actual file size before any pointer cast.

Because these invariants are established at load, the release-mode
`get_unchecked` reads during search are provably in-bounds (closing the
out-of-bounds-read class for a tampered index). See
[SOUNDNESS.md](../SOUNDNESS.md#hnsw-graph-unsafe-operations) and
[STORAGE_FORMAT.md](../STORAGE_FORMAT.md#load-time-validation-of-persisted-artifacts).

## Batch Insert Internals

### Two-Phase Allocation

`allocate_batch()` uses two separate lock scopes to minimize write-lock
contention on vector storage:

1. **`reserve_vector_capacity()`** (cold path): Acquires a write lock,
   initializes storage if needed, and pre-reserves capacity for the entire
   batch. This may trigger a buffer resize (reallocation), but it happens
   at most once per batch.
2. **`bulk_push_vectors()`** (hot path): Acquires a write lock and performs
   a bulk `push_batch()` into the pre-reserved space. No reallocation
   occurs, so the lock is held only for fast memcpy operations.

### Graduated ef_construction

For batches >= 1000 vectors, `BatchEfSchedule` applies a 3-phase VAMANA/
DiskANN-inspired schedule that reduces total construction work while
preserving graph quality:

- **Scaffold** (first 10%): Full `ef_construction` -- builds a high-quality
  backbone that guides subsequent insertions.
- **Bulk** (middle 80%): 0.5x `ef_construction` -- leverages the existing
  scaffold for efficient navigation with reduced candidate evaluation.
- **Finalize** (last 10%): 0.75x `ef_construction` -- restores edge quality
  at the graph periphery.

All reduced ef values are floored at `2 * M` to ensure the candidate pool
is never smaller than the number of neighbors to select.

### Lock-Free Entry-Point Promotion

Entry-point updates use atomic CAS (`compare_exchange`) instead of a mutex.
Two CAS operations handle the two cases:

1. **Empty index**: CAS on `entry_point` from `NO_ENTRY_POINT` to the
   inserting node's ID.
2. **Layer promotion**: CAS on `max_layer` to claim the new maximum,
   then store the new `entry_point`.

This eliminates a serialization point during concurrent batch insert.
Entry-point promotion is rare (O(log_M(N)) times per index lifetime).

## Dual-Precision Search

For even higher performance, VelesDB includes a **dual-precision HNSW** implementation:

```rust
use velesdb_core::index::hnsw::native::DualPrecisionHnsw;

// `new` returns `Result` — propagation with `?` is mandatory.
let mut hnsw = DualPrecisionHnsw::new(distance, 768, 32, 200, 100_000)?;

// Insert vectors (quantizer trains automatically after 1000 vectors).
// `insert` returns `Result<NodeId>`.
for (_id, vec) in vectors {
    let _node_id = hnsw.insert(&vec)?;
}

// Search with dual-precision (graph traversal + exact rerank).
// `search` returns `Vec<(NodeId, f32)>` — no `Result`.
let results = hnsw.search(&query, 10, 128);
```

### How It Works

1. **Graph Traversal**: Uses SIMD-accelerated float32 distances
2. **Re-ranking**: Computes exact float32 distances for final results
3. **Result**: Fast exploration + accurate final ranking

## RaBitQ Backend

VelesDB supports an optional **RaBitQ backend** that uses binary graph traversal for 32x memory bandwidth reduction during search, with exact float32 re-ranking for final results.

### `HnswBackend` Enum

`NativeHnswInner` selects the backend at construction time via the `HnswBackend` enum:

```rust
enum HnswBackend {
    /// Standard f32 distance backend (NativeHnsw<CachedSimdDistance>).
    Standard(NativeHnsw<CachedSimdDistance>),
    /// RaBitQ binary traversal + f32 re-ranking backend (boxed to avoid
    /// inflating the Standard variant's cache-line footprint).
    RaBitQ(Box<RaBitQPrecisionHnsw<CachedSimdDistance>>),
}
```

- **`Standard`**: Full f32 distances for both traversal and results. Default for `StorageMode::Full`.
- **`RaBitQ`**: Distances estimated from one bit a coordinate for graph traversal, f32 re-ranking for final results. Activated by `StorageMode::RaBitQ`.

### Enabling RaBitQ

Set `StorageMode::RaBitQ` when creating a collection:

```rust
use velesdb_core::{Database, DistanceMetric, StorageMode};

let db = Database::open("./data")?;
db.create_collection_with_options(
    "documents",
    768,
    DistanceMetric::Cosine,
    StorageMode::RaBitQ,
)?;
```

**CLI**:

```bash
velesdb-cli collection create ./data documents \
  --dimension 768 \
  --metric cosine \
  --storage rabitq
```

**REST API**:

```json
POST /collections
{
  "name": "documents",
  "dimension": 768,
  "metric": "cosine",
  "storage_mode": "rabitq"
}
```

### Architecture

```
┌──────────────────────────────────────────────────────────────┐
│               RaBitQPrecisionHnsw<D>                         │
├──────────────────────────────────────────────────────────────┤
│  inner: NativeHnsw<D>          (graph structure + float32)   │
│  codes: quantizer (rotation matrix + centroid)               │
│         and store (bits + three terms a row)                 │
└──────────────────────────────────────────────────────────────┘
```

`RaBitQPrecisionHnsw<D>` wraps `NativeHnsw<D>` and adds a RaBitQ quantizer and binary vector store. The inner graph is a standard HNSW graph: a search goes down its upper layers by the float32 vectors, and only the base layer is traversed by the codes.

### Search Flow

1. **Query preparation**: Rotate the query vector using the learned orthogonal rotation matrix. Cost: one matrix-vector product, amortized over the hundreds of distance evaluations of a search (not benchmarked on its own).
2. **Binary traversal**: Traverse the HNSW graph with the estimate of [arXiv:2405.12497](https://arxiv.org/abs/2405.12497), section 3.3: a row is one bit a coordinate, the query four. A row at a small angle to the query is ranked by the share of signs that differ, which is closer there. It ranks by inner product under `DotProduct` and by L2 distance otherwise, which is the order of Cosine (unit rows) and of Hamming over 0/1 rows, and near that of Jaccard. The next step makes up for the estimate's error. Cost: four XOR and popcount passes over a row's code per candidate (not benchmarked on its own).
3. **Float32 re-ranking**: Compute exact f32 distances for the rows the traversal kept, `ef_search * 3` of them and `k * 6` at least, and return the top-k. The estimate needs that width to find what a float32 search of the same `ef_search` does. SQ8 walks `ef_search` wide, as the float32 search, and `k * 2` at least. Its codes bound the distance they stand for, but for a row in a thousand or so: past the first `k` rows, it reads only those that can still enter the top-k. When a row just past the walk could enter it too, the codes may have hidden a nearer one, and the search starts again by the vectors. Each time the quantizer is held against the graph, the codes are tried on 32 of its rows, to measure how wide a search must be for no more than a quarter of these to start again, for a page of 10 and for one of 50. That width grows with the graph until the next trials. A search narrower than its page needs goes by the vectors at once.

If the quantizer is not yet trained, search falls back transparently to standard f32 distances.

### Training

Training is **lazy**: once the graph holds 1,000 rows, the insertion that reaches them trains the quantizer on 1,000 rows drawn over the graph and encodes every row, those loaded from a file included. Until then, all operations use standard f32 distances.

```rust
// Quantizer trains automatically after 1000 inserts
for (id, vec) in vectors {
    collection.upsert(id, &vec, None)?;
}

// Or force training early with fewer vectors
rabitq_hnsw.force_train_quantizer()?;
```

### Interior Mutability

`RaBitQPrecisionHnsw` uses interior mutability for thread-safe concurrent access:

| Field | Type | Purpose |
|-------|------|---------|
| `codes` | `RwLock<Option<Encoded<C>>>` | The quantizer and the code of every row by it, replaced together |
| `install_gate` | `RwLock<()>` | Keeps insertions out while every row is encoded |

The order of the locks is in [CONCURRENCY_MODEL.md](../CONCURRENCY_MODEL.md#quantized-precision-backend-interior-mutability-rabitq-sq8).

### Performance

| Metric | Standard (f32) | RaBitQ | Ratio |
|--------|---------------|--------|-------|
| Memory bandwidth per candidate | 1x | 1/32x | **32x reduction** |
| Distance computation | f32 SIMD | Four XOR + popcount passes | Not benchmarked on its own |
| Query preparation | 0 | One query rotation (not benchmarked) | One-time per query |
| Minimum index size | N/A | 5000 vectors | Below threshold: f32 fallback |

## Cosine: Pre-Normalized Dot-Product Kernel

For the cosine metric, production engines are constructed pre-normalized
(`CachedSimdDistance::new_prenormalized`): vectors are normalized in place at
insert (under the vectors write lock) and at legacy-file load, and queries are
normalized once per search in `prepare_query`. Every distance in the hot loop
is then a single dot-product chain (`1 - dot`) instead of the full cosine
formula's three accumulator chains plus a sqrt and a divide.

Two contracts follow from the unit-norm invariant:

- **Recovery pass 3** normalizes the WAL storage copy with the same SIMD
  kernel before its byte comparison, so surviving vectors still compare
  bit-identical.
- **`file_load`** re-establishes the invariant for pre-invariant files behind
  an epsilon gate that leaves already-normalized files bitwise untouched, so
  save/load roundtrips stay bit-identical.

(An experimental PDX block-columnar layout used to be documented here; it was
never wired into any search path and doubled vector memory when the optimize
endpoint ran, so it was removed in the Tier-S perf wave — see git history if
the design is revisited.)

## Software Pipelining

VelesDB implements **software-pipelined HNSW search** that overlaps prefetch of the next candidate's neighbor vectors with distance computation of the current batch, hiding main-memory latency behind useful ALU work.

### Activation Conditions

The pipelined path activates when **both** conditions are met:

1. **`should_prefetch()` returns `true`**: the vector spans at least 2 cache lines (dimension >= 32 for 4-byte f32, i.e., >= 128 bytes).
2. **`vectors.len() >= 10_000`**: the dataset exceeds ~30 MB at 768-dim (3 KB/vec), ensuring data is not fully L3-resident. Below this threshold, vectors are likely cache-hot and prefetch overhead exceeds the benefit.

```rust
// Activation logic in search_layer:
let use_prefetch = should_prefetch(vectors.dimension());
let use_pipeline = use_prefetch && vectors.len() >= 10_000;
```

### Pipeline Strategy

The pipeline uses **peek-based speculative prefetch** (not pop-ahead), which preserves identical heap exploration order and recall:

```
1. Pop current candidate from min-heap
2. Gather current candidate's unvisited neighbors
3. Peek (without popping) at the NEXT candidate in the min-heap
4. Prefetch next candidate's neighbor vectors into CPU cache
5. Compute distances for current batch (DRAM latency hidden by step 4)
6. Process results into search state
7. Repeat
```

Because the next candidate is only peeked — never consumed before the current batch is fully processed — the heap exploration order is identical to the non-pipelined loop.

### Correctness Guarantee

The pipelined path produces **identical results** to the non-pipelined path. Only memory access order differs. If the current batch adds a closer candidate that displaces the peeked one, the speculative prefetch is wasted but harmless (only occupies a few cache lines).

### Key Source Files

| File | Purpose |
|------|---------|
| `native/graph/search_pipeline.rs` | Pipelined search loop implementation |
| `native/graph/search.rs` | `should_prefetch()` threshold, activation logic |

## AutoTune Search

On an `HnswIndex` and on a collection, `SearchQuality::AutoTune` computes an `ef_search` range from collection statistics, then delegates to the adaptive two-phase search algorithm; some search paths run it in one pass, scan exactly or ignore the mode instead (see [Search Modes — When the two phases run](../guides/SEARCH_MODES.md#when-the-two-phases-run)). `NativeHnswIndex::search_with_quality` does not: it walks the graph once at Balanced's ef (see Operations). No recorded run measures its latency or recall (#2266).

### How It Works

1. **`auto_ef_range(count, dimension, k)`** computes `(min_ef, max_ef)`:
   - **Base ef** scales in discrete tiers by collection size:
     - 0--1K vectors: `k * 2`
     - 1K--10K vectors: `k * 4`
     - 10K--100K vectors: `k * 8`
     - more than 100K vectors: `k * 12`
   - **Dimension factor**: high-dimensional spaces (>512) multiply the base ef by 1.5 for sparser neighborhoods.
   - **`min_ef`** is clamped to at least `k` (never fewer candidates than requested results).
   - **`max_ef`** is set to `4 * min_ef`, a cap the second phase stays under: it doubles `min_ef` once.

2. **Adaptive two-phase search**: searches at `min_ef` and, if the query is hard, searches once more at `2 * min_ef`, capped at `max_ef` (same algorithm as `SearchQuality::Adaptive`).

### Usage

**Rust**:

```rust
use velesdb_core::SearchQuality;

// `index` is an `HnswIndex`.
let results = index.search_with_quality(&query, 10, SearchQuality::AutoTune);
```

**Python**:

```python
results = collection.search_with_quality(
    vector=query,
    quality="autotune",
    top_k=10,
)
```

**REST API**:

```json
POST /collections/documents/search
{
  "vector": [0.1, 0.2, ...],
  "top_k": 10,
  "mode": "autotune"
}
```

### When to Use AutoTune

| Scenario | Recommended Quality |
|----------|-------------------|
| Fixed workload, known recall target | `Balanced` or `Accurate` with explicit `ef_search` |
| Variable collection sizes, no tuning budget | **`AutoTune`** |
| Latency-critical, a small recall loss acceptable | `Fast` |
| Needs the exact top-k | `Perfect` on a collection or an `HnswIndex` (an exhaustive scan, exact-distance features on or off); `brute_force_search_parallel` on a `NativeHnswIndex` not built with `new_fast_insert` (nor loaded from one) |

## Benchmarks

Run the HNSW benchmark:

```bash
cargo bench -p velesdb-core --bench hnsw_benchmark --features "persistence,internal-bench" -- --noplot
```

## Future Optimizations

- **int8 graph traversal**: Use quantized vectors for graph exploration
- **PCA dimension reduction**: Reduce dimensions during traversal
- **GPU acceleration**: CUDA/Vulkan compute shaders for batch operations

> **ANN State of the Art:** [ANN_SOTA_AUDIT.md](../ANN_SOTA_AUDIT.md)
