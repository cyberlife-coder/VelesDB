# Python Performance Guide

A practical, actionable guide to getting the most throughput out of the VelesDB Python
bindings. Every recommendation here maps directly to a real method in the API —
nothing is hypothetical.

**Measured:** batched `upsert` calls (5 000 points each, with a payload, WAL on)
inserted 10K × 384D vectors at 18,595 vec/s from Python (i9-14900KF, 1.7.2,
2026-03-27 — [report](../../benchmarks/report_1.7.2_2026-03-27.json)). No recorded
run compares a naive per-point loop or the bulk methods below, so this guide ranks
them by the copies each makes, not by a measured rate.

---

## 1. Quick Wins (30 seconds to implement)

These three changes alone close most of the gap.

### Use `numpy` float32 instead of Python lists

VelesDB's core engine works with `f32` (32-bit float) internally. When you pass a
Python list of floats, PyO3 must convert each element from a Python `float` (which is
a C `double`, 64-bit) to `f32`. A `numpy` array with `dtype=float32` skips that
conversion entirely.

```python
import numpy as np

# Slow: Python list of floats (double -> f32 conversion for every element)
vector = [0.1, 0.2, 0.3, ...]

# Fast: numpy float32 (zero-element-wise conversion)
vector = np.array([0.1, 0.2, 0.3, ...], dtype=np.float32)
```

For 768-dimensional vectors this is a 768-element type conversion avoided per search
call — it compounds quickly when you issue thousands of queries per second.

### Use `upsert_bulk_numpy()` for batch inserts

`upsert_bulk_numpy()` reads the flat `f32` buffer from the numpy array in place
(no per-row conversion), then makes **one** contiguous copy of it so the GIL can
be released while the core engine inserts. This replaces 100 000 small per-row
`Vec<f32>` allocations with a single bulk copy — far fewer allocator round-trips
and Python-object conversions, though the transient copy itself still costs
`n × dimension × 4` bytes (~293 MB for 100 000 × 768D) until the call returns.

```python
import numpy as np
import velesdb

db = velesdb.Database("./my_db")
collection = db.create_collection("docs", dimension=384, metric="cosine")

# Generate or load your vectors as float32
vectors = np.random.randn(10_000, 384).astype(np.float32)
ids = np.arange(10_000, dtype=np.uint64)

# One call — no Python loop, GIL released during the core engine work
count = collection.upsert_bulk_numpy(vectors, ids)
print(f"Inserted {count} vectors")
```

The GIL is released during the actual insertion, so other Python threads can run
while VelesDB is writing to the HNSW index.

### Use optimal batch sizes: 1 000–5 000 points

VelesDB's batch insert path uses chunked phase-B HNSW construction that is most
efficient between 1 000 and 5 000 vectors per call. Smaller batches add per-call
overhead; larger batches do not improve throughput and increase peak memory usage.

```python
BATCH_SIZE = 2_000  # Sweet spot for most workloads

total = len(all_vectors)
ids = np.arange(total, dtype=np.uint64)

for start in range(0, total, BATCH_SIZE):
    end = min(start + BATCH_SIZE, total)
    collection.upsert_bulk_numpy(all_vectors[start:end], ids[start:end].tolist())
```

### Choose the right insert method

VelesDB exposes three insert paths with different trade-offs. Pick based on how
your data is shaped, not by intuition.

| Method | Input format | Per-vector copy | When to use |
|--------|-------------|-----------------|-------------|
| `upsert([{...}, ...])` | List of point dicts | List + dict + Vec | Small ad-hoc inserts, payload-heavy data, < 100 points |
| `upsert_bulk([{...}, ...])` | List of point dicts | Vec only (no per-row PyDict→struct) | Medium batches without numpy already in memory |
| `upsert_bulk_numpy(arr, ids)` | numpy `(n, dim)` float32 + ids | **One flat-buffer copy** (no per-row copies) | Large numpy-native pipelines (embeddings, model output) |

**Memory overhead by method** (no recorded run compares their throughput):

| Method | Peak memory overhead per 100K @ 768D |
|--------|--------------------------------------|
| `upsert` (list of dicts) | +~600 MB (list + dict + Vec copies) |
| `upsert_bulk` (list of dicts) | +~300 MB (Vec copies only) |
| `upsert_bulk_numpy` | + one transient flat-buffer copy (`n × dim × 4` bytes, ~293 MB per 100K @ 768D, freed when the call returns) |

Compared to the list-of-dicts paths, `upsert_bulk_numpy` eliminates all
per-row Python-object conversions and `Vec` allocations; the remaining cost is
a single bulk copy of the flat buffer (made so the GIL can be released during
the insert). Chunking (below) bounds that transient copy.

**Memory tuning when batches are very large (> 50 000):** chunk into 5 000-row
sub-batches. Peak RSS then stays bounded by `~5 000 × dimension × 4 bytes`
rather than the full batch; no recorded run measures what chunking does to throughput.

```python
import numpy as np

# Suppose you have 1M vectors already in a numpy array
all_vectors: np.ndarray  # shape (1_000_000, 768), dtype float32
all_ids: np.ndarray       # shape (1_000_000,), dtype uint64

CHUNK = 5_000  # bounds peak RSS to ~15 MB instead of ~3 GB
for start in range(0, len(all_vectors), CHUNK):
    end = start + CHUNK
    collection.upsert_bulk_numpy(all_vectors[start:end], all_ids[start:end])
```

**When `upsert_bulk_numpy` does NOT help:**
- Vectors are already individually scattered as Python lists — the numpy
  conversion eats the gain. Use `upsert_bulk` instead.
- Payloads are large and arrive as Python dicts — payload conversion dominates.
  Consider `upsert_bulk_from_json` (pre-serialized payloads) or batch payload-free
  inserts followed by a separate payload update step.
- The collection is a graph: its rows are written by the graph rule (an
  embedding checked against the graph, labels against a strict schema, a row
  without a vector kept out of the vector store), which takes points, so core
  copies each row out of the flat buffer.

---

## 2. Search Optimization

### Choose the right `SearchQuality` profile

`search_with_quality()` selects the HNSW `ef_search` parameter, except for
`perfect`, which scores every vector instead. The default
(`balanced`) is conservative. For latency-sensitive serving, `fast` is often
sufficient. Use `accurate` or `perfect` only for offline evaluation.

| Profile | ef_search (top-10) | Recall | Typical latency |
|---------|-------------------|--------|-----------------|
| `"fast"` | 96 | 97.4%* | Lowest |
| `"balanced"` | 160 | 99.8%* | Default |
| `"accurate"` | 512 | 100%*; 0.98 on SIFT1M's 1M in v3.3.0 | ~2x slower than balanced in BENCHMARKS.md's native index-level p50s (130 vs 57 µs, March 2026, Balanced then at ef 128) |
| `"perfect"` | — (exhaustive scan) | exact top-k | Exhaustive — evaluation only; refused above `max_perfect_mode_vectors` |
| `"autotune"` | Adaptive | — (no run measures it) | Scales with collection size |

\* Recall@10 in `recall_benchmark` (10K random 128-D vectors, an index built with `HnswParams::max_recall`, 100 queries), measured 2026-09-10 on 6.0.0; see [BENCHMARKS.md](../BENCHMARKS.md#hnsw-recall-profiles-10k128d).

```python
# For production serving where sub-millisecond latency matters
results = collection.search_with_quality(query_vector, "fast", top_k=10)

# For analytics or evaluation where recall is critical
results = collection.search_with_quality(query_vector, "accurate", top_k=10)

# For new collections where you don't know the right ef yet
results = collection.search_with_quality(query_vector, "autotune", top_k=10)
```

`autotune` adapts `ef_search` based on the collection's current size and dimension.
It is the recommended default when you cannot benchmark your specific workload first.

### Use `batch_search()` for multiple simultaneous queries

When you need results for several query vectors (e.g., expanding a user query into
multiple embeddings, or processing a queue), `batch_search()` is significantly more
efficient than calling `search()` in a loop: parsing overhead is paid once, and the
GIL is released for the entire batch.

```python
# Slow: one GIL release + one HNSW traversal per query
results = []
for query in query_vectors:
    results.append(collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10)))

# Fast: one GIL release, queries dispatched together
searches = [{"vector": q.tolist(), "top_k": 10} for q in query_vectors]
results = collection.batch_search(searches)
# results[i] corresponds to query_vectors[i]
```

Each search dict supports `"vector"`, `"top_k"` (also accepted as `"topK"`), and
`"filter"`. Queries with different `top_k` values are automatically partitioned and
dispatched in separate groups.

### Pre-allocate numpy arrays for search batches

If you are building search batches in a tight loop, avoid constructing Python lists
that get immediately converted back to arrays inside VelesDB. Pre-allocate a numpy
buffer and slice into it:

```python
import numpy as np

BATCH = 32
DIM = 384

# Allocate once, reuse every iteration
query_buf = np.empty((BATCH, DIM), dtype=np.float32)

for batch_queries in incoming_stream:
    # Fill the pre-allocated buffer
    for i, q in enumerate(batch_queries):
        query_buf[i] = q

    searches = [{"vector": query_buf[i].tolist(), "top_k": 10} for i in range(len(batch_queries))]
    results = collection.batch_search(searches)
    process(results)
```

---

## 3. Threading

### When the GIL is released

VelesDB releases the GIL during all CPU-intensive operations. The GIL is held only
while PyO3 parses Python arguments (list/dict extraction) and while converting results
back to Python objects.

| Method | GIL held | GIL released |
|--------|----------|--------------|
| `upsert_bulk_numpy()` | Payload dict parsing | HNSW insert + storage write |
| `search()` | Vector extraction | HNSW traversal |
| `batch_search()` | All query parsing | All HNSW traversals |
| `search_with_quality()` | Vector extraction | HNSW traversal |
| `flush()` | Never | Entire fsync call |

This means `ThreadPoolExecutor` gives real parallelism for search-heavy workloads.

### `ThreadPoolExecutor` pattern for parallel search

```python
from concurrent.futures import ThreadPoolExecutor, as_completed
import numpy as np

collection = db.get_collection("docs")

def search_one(query_vector: np.ndarray) -> list:
    return collection.search_request(velesdb.SearchOptions(vector=query_vector.tolist(), k=10))

query_vectors = np.random.randn(100, 384).astype(np.float32)

# GIL is released during each HNSW traversal, so threads genuinely run in parallel
with ThreadPoolExecutor(max_workers=4) as pool:
    futures = [pool.submit(search_one, q) for q in query_vectors]
    all_results = [f.result() for f in as_completed(futures)]
```

Limit `max_workers` to your CPU core count. More threads than cores adds context-switch
overhead without improving throughput.

For very high query rates, prefer `batch_search()` over many small `search()` calls
in a thread pool — a single batch call amortizes the argument-parsing overhead across
all queries while still releasing the GIL for the traversal.

---

## 4. Benchmarking Correctly

Getting accurate numbers requires a few disciplines.

### Warm-up runs

The first few calls to VelesDB after process start are slower: the HNSW graph may be
paged in from disk, Rust's allocator is cold, and the CPU branch predictor has not
learned the search path. Always discard the first 3–5 iterations:

```python
import time

# Warm up — results discarded
for _ in range(5):
    collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10))

# Measure
times = []
for _ in range(100):
    t0 = time.perf_counter_ns()
    collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10))
    times.append(time.perf_counter_ns() - t0)

median_us = sorted(times)[len(times) // 2] / 1_000
print(f"Median search latency: {median_us:.1f} µs")
```

### Exclude vector generation from timing

`np.random.randn()` and `.astype(np.float32)` are not free. Pre-generate all vectors
before starting the timer:

```python
import numpy as np
import time

N = 10_000
DIM = 384

# Generate vectors BEFORE starting the clock
vectors = np.random.randn(N, DIM).astype(np.float32)
ids = np.arange(N, dtype=np.uint64)

# Time only the insert
t0 = time.perf_counter()
collection.upsert_bulk_numpy(vectors, ids.tolist())
elapsed = time.perf_counter() - t0

print(f"Throughput: {N / elapsed:,.0f} vec/s")
```

### Use `time.perf_counter_ns()` for sub-millisecond measurements

`time.time()` has millisecond resolution on some platforms. `time.perf_counter_ns()`
returns nanoseconds and has the highest resolution available on the OS:

```python
import time

t0 = time.perf_counter_ns()
results = collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10))
elapsed_ns = time.perf_counter_ns() - t0
elapsed_us = elapsed_ns / 1_000

print(f"Search latency: {elapsed_us:.1f} µs")
```

### What to report

A single number is not meaningful. Report at minimum:

- `p50` (median): typical user experience
- `p95`: worst case for 19 out of 20 requests
- `p99`: near-worst case (1 request in 100 is slower)
- Throughput: total vectors / total wall time (not per-batch time)

```python
import numpy as np

latencies_ns = []
for _ in range(200):
    t0 = time.perf_counter_ns()
    collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10))
    latencies_ns.append(time.perf_counter_ns() - t0)

arr = np.array(latencies_ns) / 1_000  # convert to µs
print(f"p50: {np.percentile(arr, 50):.1f} µs")
print(f"p95: {np.percentile(arr, 95):.1f} µs")
print(f"p99: {np.percentile(arr, 99):.1f} µs")
```

---

## 5. Common Antipatterns

### Antipattern 1 — Python `list` vectors instead of `numpy`

```python
# Slow: per-element Python float -> f32 conversion at the FFI boundary
query = [0.1, 0.2, 0.3, ...]  # list of Python floats
results = collection.search_request(velesdb.SearchOptions(vector=query, k=10))

# Fast: float32 array, no per-element conversion
query = np.array([0.1, 0.2, 0.3, ...], dtype=np.float32)
results = collection.search_request(velesdb.SearchOptions(vector=query, k=10))  # accepts numpy arrays directly
```

### Antipattern 2 — `upsert()` or `upsert_bulk()` loop instead of `upsert_bulk_numpy()`

```python
# Slow: Python dict construction + per-element parsing for every point
for i, vec in enumerate(vectors):
    collection.upsert([{"id": i, "vector": vec.tolist()}])

# Also slow: upsert_bulk with dict conversion
points = [{"id": i, "vector": vectors[i].tolist()} for i in range(N)]
collection.upsert_bulk(points)

# Fast: no per-row copies (single flat-buffer copy), GIL released for the insert
ids = list(range(N))
collection.upsert_bulk_numpy(vectors, ids)
```

`upsert_bulk_numpy()` avoids:
1. The Python list comprehension constructing N dicts
2. Per-row `Vec<f32>` allocation inside Rust
3. The flat buffer copy that `upsert_bulk()` must perform

### Antipattern 3 — Repeated `search()` instead of `batch_search()`

```python
# Slow: N separate GIL release/acquire cycles, N separate Python calls
results = []
for query in query_batch:
    results.append(collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10)))

# Fast: one GIL release, all traversals dispatched together
searches = [{"vector": q.tolist(), "top_k": 10} for q in query_batch]
results = collection.batch_search(searches)
```

The overhead difference grows linearly with batch size. For 32 queries, `batch_search`
eliminates 31 redundant GIL release/acquire and argument-parsing cycles.

### Antipattern 4 — Timing with `time.time()` for µs-level measurements

```python
# Unreliable: time.time() may have only millisecond resolution
import time
t0 = time.time()
collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10))
print(f"Latency: {(time.time() - t0) * 1e6:.1f} µs")  # a coarse clock may print 0.0

# Correct: perf_counter_ns() has nanosecond resolution
t0 = time.perf_counter_ns()
collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10))
print(f"Latency: {(time.perf_counter_ns() - t0) / 1_000:.1f} µs")
```

### Antipattern 5 — Measuring only the first call

```python
# Unreliable: first call includes cold-start overhead (page faults, branch predictor)
t0 = time.perf_counter_ns()
results = collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10))
print(f"{(time.perf_counter_ns() - t0) / 1_000:.1f} µs")  # slower than the steady state
```

Correct: warm up, then measure over many iterations:

```python
for _ in range(5):  # warm up
    collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10))

times = []
for _ in range(100):  # measure
    t0 = time.perf_counter_ns()
    collection.search_request(velesdb.SearchOptions(vector=query.tolist(), k=10))
    times.append(time.perf_counter_ns() - t0)
```

---

## Summary Table

| Change | Effort | Expected gain |
|--------|--------|---------------|
| `dtype=np.float32` on all vectors | 1 line | Lower search latency (not measured here) |
| `upsert_bulk_numpy()` instead of dict loop | 3 lines | Higher insert throughput (not measured here) |
| Batch size 1 000–5 000 | 1 constant | Eliminates per-call overhead |
| `search_with_quality("fast")` vs default | 1 argument | Lower latency at 97.4% recall@10 in `recall_benchmark` |
| `batch_search()` for multiple queries | Refactor | Eliminates N-1 GIL cycles per batch |
| `ThreadPoolExecutor` for parallel search | ~10 lines | Near-linear scaling up to core count |

See also: [TUNING_GUIDE.md](TUNING_GUIDE.md) for HNSW parameter tuning and
[SEARCH_MODES.md](SEARCH_MODES.md) for the full `SearchQuality` reference.

---

Last updated: 2026-12-04 · Applies to: velesdb-core 9.0.0
