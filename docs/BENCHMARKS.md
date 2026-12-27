# VelesDB Performance Benchmarks

*Last updated: 2026-09-13 · Applies to: velesdb-core 8.2.0. Figures are re-validated at each release only when re-measured — each section carries its own measurement date and machine; this stamp tracks the document revision, not a fresh measurement.*

---

## Test Environment

| Parameter | Value |
|-----------|-------|
| **CPU** | Intel Core i9-14900KF (24 cores, 32 threads, AVX2) |
| **RAM** | 64 GB DDR5 |
| **OS** | Microsoft Windows 11 Professionnel |
| **Rust** | rustc 1.92.0 (ded5c06cf 2025-12-08) |
| **Build** | `--release`, `target-cpu=native`, LTO thin, codegen-units=1 |
| **Framework** | Criterion.rs with `--noplot` |

Hardware configuration captured in `benchmarks/machine-config.json`.

---

## 1. Dense Search Baseline (SIMD Kernels)

SIMD kernels use AVX2 multi-accumulator pipelines with runtime feature detection via `simd_dispatch`. Measured April 3, 2026 on Intel Core i9-14900KF (24C/32T, AVX2+FMA), 64GB DDR5, Rust 1.94.1, Windows 11 Pro, sequential run on idle machine.

### SIMD Kernel Latency

| Operation | 128D | 384D | 768D | 1536D | 3072D |
|-----------|------|------|------|-------|-------|
| **Dot Product** | 5.4 ns | 10.7 ns | 21.8 ns | 61.6 ns | 94.8 ns |
| **Euclidean** | 5.3 ns | 11.0 ns | 26.0 ns | 50.5 ns | 118.2 ns |
| **Cosine** | 12.5 ns | 21.4 ns | 32.4 ns | 60.9 ns | 123.5 ns |
| **Hamming** | 7.4 ns | 19.1 ns | 35.2 ns | 65.5 ns | 129.4 ns |
| **Jaccard** | 6.8 ns | 17.6 ns | 27.3 ns | 52.3 ns | 113.1 ns |

*Run `cargo bench -p velesdb-core --bench simd_benchmark -- --noplot` to regenerate.*

### Cosine Engine Dispatch Overhead (March 19, 2026)

| Dimension | Native Kernel | Engine Dispatch | Overhead |
|-----------|---------------|-----------------|----------|
| 384D | 21.1 ns | 28.0 ns | 33% |
| 768D | 36.3 ns | 33.9 ns | −6.6% (dispatch optimized) |
| 1536D | 64.3 ns | 74.7 ns | 16.1% |

Engine dispatch overhead is negligible at typical embedding dimensions (768D+).

### Throughput

| Dimension | Dot Product | Throughput |
|-----------|-------------|------------|
| 768D | 21.8 ns | 35.2 Gelem/s |
| 1536D | 61.6 ns | 24.9 Gelem/s |
| 3072D | 94.8 ns | 32.4 Gelem/s |

### Batch Distance Computation

| Benchmark | Latency | Per-Vector |
|-----------|---------|------------|
| Native 1000x768D | 42.1 µs | 42.1 ns |
| Engine 1000x768D | 42.9 µs | 42.9 ns |

---

## 2. PQ Recall and Latency

Product Quantization (PQ) trades recall for memory compression and faster approximate search. Benchmarked with Criterion.

### PQ Recall (pq_recall_benchmark)

**Setup:** 5,000 vectors, 128D, L2 distance, uniform-random data, 50 queries, k=10.

| Mode | Recall@10 | Search Latency (50 queries) | Per-Query |
|------|-----------|----------------------------|-----------|
| **Full Precision** | 98.4% | 19.1 ms ² | 382 us ² |
| **PQ (m=8, k=256, rescore)** | (needs re-measure; PQ-07 contract asserts recall>=0.92) | 30.6 ms ² | 612 us ² |

Notes:
- Full-precision recall@10 is 98.4% on this uniform-random setup (not 100%, because HNSW is approximate search), from the run recorded by commit e35d9612 on 2026-03-08, which moved the benchmark to uniform-random data and restored its >= 0.95 assert. The figure this row showed before came from the clustered data the benchmark generated until the day before (7f05d0f0).
- ² The latencies come from that earlier clustered-data run (2026-03-07, commit 7f05d0f0, when the PQ row let the benchmark choose m and k automatically) and have not been re-measured on the current setup.
- The PQ recall@10 cell needs re-measurement; the PQ-07 contract asserts recall>=0.92, so the prior 30.6% figure was an obsolete artifact rather than a representative result.
- Rescore oversampling (default 4x) is applied.

### PQ vs SQ8 vs Full HNSW Latency (pq_hnsw_benchmark)

**Setup:** 2,000 vectors, 64D, L2 distance, top-20 search. Recorded by commit 7f05d0f0 (2026-03-07), which added this table together with the Test Environment above.

| Storage Mode | Search Latency | Recall@50 | Compression |
|--------------|---------------|-----------|-------------|
| **Full Precision** | 24.9 us | baseline | 1x |
| **SQ8** | 25.2 us | 100% | 4x |
| **PQ** | 257.6 us | 68.0% | 16x (64D, m = 8) |

Key findings:
- **SQ8 is the best general-purpose mode**: zero recall loss with 4x compression and identical latency.
- PQ search is slower due to ADC (Asymmetric Distance Computation) table lookups, but delivers 16x compression at 64D (m = 8) for memory-constrained deployments.
- PQ recall improves significantly with higher dimensionality (256D+) and OPQ rotation.

*Run `cargo bench -p velesdb-core --bench pq_recall_benchmark -- --noplot` to regenerate recall numbers.*
*Run `cargo bench -p velesdb-core --bench pq_hnsw_benchmark -- --noplot` to regenerate latency comparison.*

---

## 3. Sparse Search Latency

Sparse vector search uses an inverted index with MaxScore optimization for early termination.

### Sparse Search (sparse_benchmark)

**Setup:** 10,000 documents, BM25-style sparse vectors, Criterion. Corpus is
synthetic SPLADE-like data generated by `generate_splade_corpus()` in
`crates/velesdb-core/benches/sparse_benchmark.rs` — not a real-world
ingested corpus. Numbers below reflect the v1.13.0 sparse-search
remediation (PR #621 / Phase 4.2 pre-seed): linear-scan-dense path for
corpora ≤ 100K and k-way merge deduplication, ~16× speedup vs v1.12.

| Benchmark | Criterion function | Latency (estimate) | Notes |
|-----------|--------------------|--------------------|-------|
| **Insert 10K sequential** | `sequential_10k` | 93 ms | 9.3 µs/doc |
| **Insert 10K parallel (4x2500)** | `parallel_10k_manual_4x2500_doc_granular` | 155 ms | Manual 4-thread partitioning |
| **Search top-10, 10K corpus** | `top10_10k_corpus` | **57.6 µs** | Linear-scan-dense + k-way merge (v1.13.0, PR #621) |
| **Search top-100, 10K corpus** | `top100_10k_corpus` | **75.1 µs** | Same path as top-10, slightly larger heap |
| **Concurrent 16-thread (8 insert + 8 search)** | `16_threads_8_insert_8_search` | 171 ms | Mixed read/write workload |

Latency percentiles are not separately measured by Criterion (which reports confidence intervals). The estimates above represent the mean of the sampling distribution.

| Metric | Value |
|--------|-------|
| **MaxScore threshold** | 30% coverage (total postings > 0.3 * doc_count * query_nnz) |
| **Accumulator strategy** | Dense array up to 1M doc IDs (MAX_DENSE_ACCUMULATOR = 1_000_000), FxHashMap above |
| **Linear scan fallback** | When coverage exceeds threshold |

*Run `cargo bench -p velesdb-core --bench sparse_benchmark -- --noplot` to regenerate.*

---

## 4. Hybrid Search

Hybrid search combines dense vector similarity with sparse keyword matching using Reciprocal Rank Fusion (RRF, k=60) or Relative Score Fusion (RSF).

No dedicated hybrid benchmark suite exists yet. Performance can be estimated from the individual components:

| Component | Latency (10K corpus) | Source |
|-----------|---------------------|--------|
| Dense HNSW search (k=10, 768D) | ~47 µs | hnsw_benchmark |
| Sparse search (top-10, 10K) | ~57.6 µs | sparse_benchmark::top10_10k_corpus |
| RRF fusion overhead | negligible (score merging) | -- |

End-to-end hybrid latency has **not been measured**: there is no hybrid
benchmark target in `crates/velesdb-core/benches/`, so no end-to-end number
is claimed. The component micro-benchmarks above suggest the total is
dominated by the sparse branch.

The RRF fusion step is a simple score merge with no distance computation, so hybrid latency is dominated by the sparse search branch. For workloads where sparse search is the bottleneck, the MaxScore optimization provides early termination on high-selectivity queries.

---

## 5. HNSW Vector Search

| Operation | Latency | Throughput |
|-----------|---------|------------|
| **Search k=10** (10K/768D) | 47.0 µs | 21.3K QPS |
| **Search k=50** | 63.5 µs | -- |
| **Search k=100** | 151.5 µs | -- |
| **Insert 1K x 768D** (sequential) | 299.79 ms | 3.3K vec/s |
| **Parallel Insert 1K x 768D** | 25.01 ms | 40.0K vec/s |
| **Parallel Insert 10K x 768D** | 281.23 ms | 35.6K vec/s |

*The Search k=10 row and its QPS were measured March 27, 2026 on the reference machine (commit 126d5a9a). The k=50 and k=100 rows come from the v1.6.0 release run (commit 92cc35bd, March 20, 2026, idle i9-14900KF). The three insert rows are the "Current" column (commit 4eb1c1f0, after PR #363 and #365) of [`benchmarks/results/pr363_365_comparison.md`](../benchmarks/results/pr363_365_comparison.md) §1–2, measured March 23, 2026 on the i9-14900KF, quiet machine (`hnsw_insert` and `hnsw_insert_parallel`). They replace the v1.6.0 insert rows, which measured the parallel path before #363's batch-insert pipeline. Commit fc1e3fe1 (#2271) has since slowed parallel builds; no run re-measures these rows.*

### HNSW Recall Profiles (10K/128D)

| Profile | ef_search | Recall@10 |
|---------|-----------|-----------|
| Fast | 96 | 97.4% |
| Balanced | 160 | 99.8% |
| Accurate | 512 | 100.0% |
| Perfect | exhaustive | 100.0% |
| Adaptive | 32, then 64 if hard | — |

*Recall values from `recall_benchmark`'s recall report (10K random 128-D vectors, Cosine, an index built with `HnswParams::max_recall`: M=32, ef_construction=500; 100 queries, k=10), re-measured 2026-09-10 on 6.0.0 (Apple M5 Pro) at the current presets; two runs gave the same figures. Neither that report nor the March run records the Adaptive row, so it carries no figure (#2266). No recorded run measures latency at these presets, so the table shows none: the latency column it carried was attributed to the March 19, 2026 run, but its figures were already in this file when commit 92cc35bd recorded that run, which left them unchanged, and they date from ef values no row uses today (Fast 64, Balanced 128, Accurate 256, Perfect as HNSW at ef 2048). ef_search values are base values (scaled with k).*

Recall@10 >= 95% is the design target for Balanced mode and above: the 10K table above measures Balanced at 99.8%, and at 1M §11.3 measures Accurate at 0.98 — a measured target, not a hard guarantee, since HNSW is an approximate index. The **Adaptive** mode starts with a low ef and escalates only for hard queries; its median-latency gain has no recorded measurement here. Use `HnswParams::for_dataset_size()` for automatic parameter tuning.

### Search Optimization Notes (v1.7.2)

- **Partial sort** — `search_layer` now uses `select_nth_unstable_by` to avoid full-sorting all `ef` candidates when only the top-k are needed. Complexity drops from O(ef log ef) to O(ef + k log k). Benefit is proportional to the ef/k ratio (e.g., ef=128 with k=10 avoids sorting ~92% of candidates).
- **Batch insert fast-path** — Pure-insert workloads (all new IDs) skip the `DashMap::entry()` write lock overhead introduced by v1.7.0 upsert semantics. Read-lock `contains_key()` pre-check routes new IDs to the cheaper `register()` path.

### Upsert Path Optimization (v1.7.2)

Three changes eliminated lock contention in `Collection::upsert()`:

1. **Write-to-read lock** — `HnswIndex::insert` (in `trait_impl.rs`) now acquires `self.inner.read()` instead of `self.inner.write()`. `NativeHnswInner::insert` takes `&self` and manages its own internal synchronization (per-node locks, atomic entry point). The previous write lock serialized all inserts and blocked concurrent searches.
2. **3-phase pipeline** — `upsert_storage_and_index()` (in `crud.rs`) restructured into: (a) batch storage with 1 fsync per store, (b) per-point secondary updates without holding storage locks, (c) batch HNSW insert via `bulk_index_or_defer()`. This replaces per-point `insert_or_defer()` which acquired and released the HNSW lock N times.
3. **Batch I/O** — Vectors and payloads are written via `store_batch()` (1 WAL write + 1 flush each) instead of N individual `store()` calls with N fsyncs.

Local measurement (i9-14900KF, 10K vectors, 384D): upsert throughput ~808 vec/s before, ~16,151 vec/s after. The upsert/bulk ratio dropped from ~19x to ~1x.

### Index Constructor Insert Speed

*Measured 2026-03-23 on the 1.6.0 tree (commit 4eb1c1f0), Intel Core i9-14900KF, 64 GB, Windows 11 Pro, quiet machine: `hnsw_benchmark`'s `hnsw_insert_fast` group, 1K × 768D sequential inserts, Criterion. Source: [`benchmarks/results/pr363_365_comparison.md`](../benchmarks/results/pr363_365_comparison.md) §1.*

| Constructor | Parameters at 768D | Insert 1K × 768D | vs `new` |
|-------------|--------------------|------------------|----------|
| `HnswIndex::new` | `auto()`: M=32, ef_construction=400 | 275.08 ms | baseline |
| `HnswIndex::new_fast_insert` | `fast_indexing()`: M=16, ef_construction=200 | 99.60 ms | 2.8x faster |
| `HnswIndex::new_turbo` | `turbo()`: M=12, ef_construction=100 | 55.68 ms | 4.9x faster |

The three parameter formulas are unchanged since that run. No run measures these constructors' recall.

---

## 6. ColumnStore Filtering

Micro-benchmarks of the ColumnStore filtering API (`column_filter_benchmark`).
This API serves `SELECT ... WHERE` metadata filtering through the adaptive
per-collection payload mirror (`collection/payload_mirror`) and backs JOIN
execution.

#### String Equality Filter (`filter_eq_string`, measured 2026-03-19)

| Scale | ColumnStore | JSON Scan | Speedup |
|-------|-------------|-----------|---------|
| 1K rows | 0.609 µs | 13.7 µs | 22x |
| 10K rows | 4.06 µs | 138.0 µs | 34x |
| 100K rows | 46.5 µs | 3.50 ms | 75x |

#### Integer Equality Filter (`filter_eq_int`, measured 2026-03-19)

| Scale | ColumnStore | JSON Scan | Speedup |
|-------|-------------|-----------|---------|
| 1K rows | 0.336 µs | 16.2 µs | 48x |
| 10K rows | 2.95 µs | 162.7 µs | 55x |
| 100K rows | 29.5 µs | 3.84 ms | 130x |

---

## 7. VelesQL Parser

| Mode | Latency | Throughput |
|------|---------|------------|
| Simple Parse | 1.26 µs | 794K QPS |
| Vector Query | 1.77 µs | 565K QPS |
| Complex Query | 7.47 µs | 134K QPS |
| **Cache Hit** | **1.08 µs** | **926K QPS** |
| EXPLAIN Plan (simple) | 65.4 ns | 15.3M QPS |

*Measured March 19, 2026, sequential run on idle machine; the Cache Hit row was re-measured March 24, 2026 (commit dd0d2457).*

---

## 8. Graph (EdgeStore)

*Recorded by commit 69638b38 (2026-03-11, 1.5.1), whose run re-measured every benchmark on the i9-14900KF with Rust 1.92.0.*

| Operation | Latency |
|-----------|---------|
| **get_neighbors (degree 10)** | 95 ns |
| **get_neighbors (degree 50)** | 485 ns |
| **add_edge** | 265 ns |
| **BFS depth 3** | 3.32 µs |
| **Parallel reads (8 threads)** | 292 µs |

### Graph Traversal V2 — CSR Snapshot (Issue #491)

*Measured April 2026 with Criterion on the same test environment.*

| Operation | Latency | Notes |
|-----------|---------|-------|
| **BFS CSR 1K nodes (deg 5, depth 3)** | 3.2 µs | Zero-copy slice access |
| **BFS CSR 10K nodes** | 2.8 µs | Cache-optimal CSR layout |
| **BFS CSR 100K nodes** | 2.8 µs | Scales perfectly — same latency |
| **BFS dense 10K (deg 20)** | 4.6 µs | 4x more neighbors, 1.6x slower |
| **Predicate pushdown 1/5 labels** | 290 ns | 12x faster than unfiltered |
| **Predicate pushdown 2/5 labels** | 721 ns | Linear with label count |
| **No filter baseline** | 3.4 µs | Reference |
| **CSR build 1K nodes** | 262 µs | One-shot construction |
| **CSR build 10K nodes** | 5.8 ms | O(N+E) |
| **add_edge (lazy CSR)** | 442 ns/edge | No O(N+E) rebuild per mutation |

### Filtered Search — Bitmap Pre-filter V2 (Issue #487)

*Recorded by commit 8939a728 (2026-04-03, 1.11.0), which names no machine.*

| Selectivity | Latency | Strategy |
|-------------|---------|----------|
| **1% (rare)** | 32 µs | Full-scan brute-force |
| **10% (uncommon)** | 65 µs | HNSW + bitmap pre-filter |
| **50% (common)** | 302 µs | Post-filter fallback (>30% threshold) |
| **Unfiltered baseline** | 83 µs | Reference |

### Bulk Insert V2 (Issue #488)

*`bulk_insert_v2_benchmark`: 10,000 vectors of 16 dimensions (its `DIMENSION`), recorded by commit 8939a728 (2026-04-03), which names no machine.*

| Operation | Latency | Throughput |
|-----------|---------|------------|
| **upsert_bulk standard** | 77 ms / 10K | 130K vec/s |

The two rows this table also carried measured the builder's buffer alone —
`drain_buffer` and `search_buffer`, which no longer exist.
What a caller pays instead is `search_with_10k_pending_768d`: a search while
the builder still holds 10K bulk-loaded 768-dimensional points, each of which
every search scores exactly, on the vector storage holds for it, until a
flush links it.

| Operation | Latency |
|-----------|---------|
| **Search, 10K × 768-d points pending (Cosine, k=10)** | 2.33 ms (95% CI 2.25–2.41 ms) |

*Measured 2026-10-31 on a shared 4-vCPU cloud sandbox (Intel Xeon @ 2.10 GHz)
while other builds ran, criterion with 50 samples: an order-of-magnitude
figure, not the reference machine. The scan is single-threaded and linear in
both the pending count and the dimension; it stops once a flush, or the
`merge_threshold`-th pending point, links them into the graph. An unfiltered
search keeps the best `k` of them; a search that post-filters keeps every
pending point its bitmap admits and resolves them against its filter, and a
batch or multi-query search pays the scan once per query.*

---

## 9. Third-party benchmarks

VelesDB does not currently publish head-to-head measurements against other
vector or graph databases. An earlier revision of this section contained
Docker-harness comparisons against Qdrant, Memgraph, and ClickHouse driven
by three scripts (`bench_full_audit.py`, `bench_graph_quick.py`,
`bench_clickbench.py`). Those scripts were **not committed to this
repository** and the numbers cannot be reproduced from the current source
tree. They have been removed to preserve benchmark credibility ahead of
the pre-seed round.

### Current reproducible reference

The only reproducible cross-implementation reference point today is the
**SIFT1M standardized ANN harness** (§11). SIFT1M is the de-facto standard
ANN benchmark used by Faiss, HNSWlib, ScaNN, DiskANN, Qdrant, Weaviate,
and Milvus. Recall@10 and per-query latency are reported against a fixed
public dataset (INRIA TEXMEX) with pinned `ef_search` values and
groundtruth supplied by the dataset itself, which lets an external
reviewer compare VelesDB against the numbers those libraries publish for
the same corpus.

### Planned competitor harness

Head-to-head comparisons with other engines will be published in a future
release with a **fully reproducible harness** committed to the repository.
That harness will include:

- Exact Docker Compose files for each competitor (pinned image digests,
  not floating tags).
- A shared dataset fingerprint (SHA-256 pinned) and identical query set.
- Identical HNSW parameter configurations where applicable (`M`,
  `ef_construction`, `ef_search`), and documented divergences where the
  competitor's parameter space does not map cleanly.
- Hardware specifications (CPU, RAM, OS, Rust toolchain) captured at run
  time.
- Warm-up protocol, percentile reporting (p50 / p95 / p99), and a
  configurable number of repetitions.
- Recall@10 reported for every latency number — no index-only numbers
  reported without a recall companion.

Until that harness ships, comparing VelesDB against another engine is the
reader's responsibility. Run your own benchmarks on your own hardware,
with your own dataset, using the methodology described in §11.

### SIMD distance kernel positioning

This section previously included a comparison table against SimSIMD,
NumPy, and SciPy. Those numbers were single-point micro-benchmarks on a
specific machine without a committed reproducer and have been removed.
Absolute SIMD kernel latencies measured on the reference machine are in
§1 ("Dense Search Baseline") and are reproducible via
`cargo bench -p velesdb-core --bench simd_benchmark -- --noplot`.

### Industry context

VelesDB is optimized for **local-first / in-process** deployment with
sub-millisecond latencies at 10K–100K scale. Cloud and distributed
vector databases (Qdrant, Milvus, Weaviate, Pinecone) target different
deployment models and scale profiles (1M+ vectors, multi-node clusters).
Direct latency comparisons are not meaningful across these different
architectures without a reproducible side-by-side harness — see above.

---

## 10. Performance Targets by Scale

These are targets, not measurements: no recorded run measures search P99 at
any of these scales, and recall is measured in §5 (10K) and §11.3 (1M). The
100K row used to read "Achieved (96.1%)"; that recall came from a Docker run
recorded by commit 32bfd2df (2026-03-07) whose P99 was far above the 5 ms
target, so it met the row's recall target, not its latency target.

| Dataset Size | Search P99 target | Recall@10 target |
|--------------|-------------------|------------------|
| 10K vectors | < 1 ms | >= 98% |
| 100K vectors | < 5 ms | >= 95% |
| 1M vectors | < 50 ms | >= 95% |

---

## 11. SIFT1M — Standard ANN Benchmark

Section 9 explains why VelesDB does not currently publish head-to-head competitor numbers. This section is the only reproducible cross-implementation reference: a **fully self-reproducible** SIFT1M harness with dataset, parameters, and methodology pinned in source, that anyone can rerun on their hardware.

### 11.1 Dataset provenance

- **Source**: Jégou, Douze, Schmid — *Product Quantization for Nearest Neighbor Search*, IEEE TPAMI 33(1), 2011.
- **Host**: INRIA TEXMEX project — [corpus-texmex.irisa.fr](http://corpus-texmex.irisa.fr/).
- **Composition**: 1,000,000 base vectors + 10,000 queries + 100 groundtruth nearest neighbours per query. 128-dim SIFT descriptors, L2 distance.
- **Why SIFT1M**: de facto standard in ANN benchmark literature — Faiss, ScaNN, HNSWlib, DiskANN, Qdrant, Weaviate, Milvus all publish SIFT1M numbers. Cross-implementation comparable, unlike synthetic corpora.
- **NOT committed to git** (≈ 525 MB uncompressed). Downloaded on first bench run into `target/bench-data/sift1m/`, or pre-populate and point `VELESDB_SIFT1M_DIR` at it.

### 11.2 Methodology

- Brute-force groundtruth **provided by the dataset** — no internal computation, no risk of a home-cooked reference drifting over time.
- Index: native HNSW (`max_connections = 16`, `ef_construction = 200`) — matches the canonical HNSWlib SIFT1M reference methodology.
- Metric: `DistanceMetric::Euclidean` (L2) — SIFT descriptors are L2.
- `ef_search` sweep: 64, 128, 256, 512. Values in the `RECALL_REPORT` output lines are **exact** — passed to the graph traversal verbatim.
- **Search path**: [`HnswIndex::search_raw`] — the raw HNSW graph search, bypassing `SearchQuality` ef scaling and two-stage reranking. This produces numbers directly comparable with HNSWlib / Faiss / ScaNN plain HNSW. VelesDB's production search path (`search_with_quality`) wraps this with quality-aware ef scaling and exact-SIMD reranking in the fixed-ef modes (Fast, Balanced, Accurate, Custom), while `Perfect` scans exhaustively. This harness's `report_recall_quality` measures that path for `Accurate` and `Perfect` (§11.3), and `benches/recall_comprehensive.rs` covers the modes; the two sets of numbers are intentionally different and cover different questions (apples-to-apples cross-implementation vs. end-to-end product path).
- **Recall@10** = mean over 10,000 queries of `|retrieved_top10 ∩ groundtruth_top10| / 10`.
- **Latency** measured by Criterion (20 samples / ef value, mean + 95% CI). Recall measured in a separate pass after the timing pass so the timing loop is not polluted by intersection bookkeeping.

### 11.3 Measured results

First reproducible run, **VelesDB v3.3.0** (M=16, ef_construction=200, L2), full 1M base × 10K queries. Host: **Apple Silicon (M-series, ARM64/NEON), rustc release build**, measured on an **otherwise-idle machine, single bench process** (Criterion 20-sample with 95% CIs; latency stable within ±1% run-to-run). The i9-14900KF `target-cpu=native` reference run is tracked separately — latency is hardware-specific; **recall is hardware-independent**, so the recall columns are portable.

**Plain-HNSW path** (`search_raw`, fixed `ef_search`, no reranking — the apples-to-apples methodology comparable to the SIFT1M numbers HNSWlib, Faiss or ScaNN publish):

| ef_search | Recall@10 | p50 latency (Criterion median) |
|-----------|-----------|--------------------------------|
| 64 | 0.9012 | 71.8 µs |
| 128 | 0.9435 | 130.5 µs |
| 256 | 0.9659 | 235.8 µs |
| 512 | 0.9759 | 433.3 µs |

**Production path** (`search_with_quality` — quality-aware ef scaling; every mode scores the rows it returns on their stored vectors, and the fixed-ef modes (Fast, Balanced, Accurate, Custom) choose them from an oversampled candidate pool; `Perfect` is a plain exhaustive scan, which a collection refuses at this size):

| Mode | ef_search (at 1M) | Recall@10 |
|------|-------------------|-----------|
| Accurate | ~1024 | 0.9803 |
| Perfect (exhaustive scan) ¹ | — | 0.9994 |

Notes:
- The two paths answer different questions: the plain path is for cross-implementation comparison; the production path is what an application actually calls. Don't compare the plain numbers against the 10K production-path figures elsewhere in this doc.
- Recall climbs monotonically with `ef_search`; ef=128 (0.9435) clears the ≥ 0.90 regression floor (§11.5) with margin.
- ¹ **This row is `Perfect`, an exhaustive scan.** It comes from `sift1m_recall.rs` (#1225), whose quality report calls `HnswIndex::search_with_quality(…, Perfect)`: that returns `search_brute_force` over every stored vector before any ef is computed. The `~8192` the row used to show was `Perfect.ef_search_for_scale(10, 1M)`, a computed label, not an effort that ran. Why an exhaustive scan scores 0.9994 rather than 1.0 against SIFT1M's ground truth is not established: distance ties among SIFT's integer-valued vectors, broken differently from the ground truth, and f32 rounding are candidates, not measured causes. A collection refuses `Perfect` at 1M under the default `limits.max_perfect_mode_vectors` (500 000); this bench calls `HnswIndex` directly, which has no cap.

Other libraries' SIFT1M figures are not reproduced here: this section cited no
source for the ones it used to show, and none was re-measured on this harness.
Compare against the numbers each library publishes for its own configuration
(§9).

### 11.4 How to run

```bash
# One-shot: download + index + measure (the first run downloads SIFT1M)
cargo bench -p velesdb-core --bench sift1m_recall --features bench-sift1m

# Using pre-downloaded data (offline / CI runner):
VELESDB_SIFT1M_DIR=/data/sift1m \
  cargo bench -p velesdb-core --bench sift1m_recall --features bench-sift1m

# Smoke run without the full 1M build (agent / CI smoke):
VELESDB_SIFT1M_SUBSET_BASE=10000 VELESDB_SIFT1M_SUBSET_QUERY=100 \
  cargo bench -p velesdb-core --bench sift1m_recall --features bench-sift1m

# Extract the recall numbers:
cargo bench -p velesdb-core --bench sift1m_recall --features bench-sift1m 2>&1 \
  | grep RECALL_REPORT
```

### 11.5 How to interpret

- **Recall@10 < 0.90 at ef=128** → HNSW quality regression. Block the merge; investigate before accepting.
- **p50 latency > 1 ms at ef=128 on reference hardware** → treat as a performance regression (latency is reported, not gated — §11.6).
- **QPS < 1,000 single-thread** → SIMD dispatch or `target-cpu=native` flag may be disabled on the build host.

### 11.6 CI coverage

Two layers of CI coverage:

- **Per-PR compile check** — the SIFT1M bench is feature-gated behind `bench-sift1m`, so regular workspace `cargo check` / `cargo clippy` runs do NOT discover this code. To prevent silent API drift (e.g., [`HnswIndex::search_raw`] signature changes), CI runs a dedicated `Bench SIFT1M Compile Check` job (see `.github/workflows/ci.yml`) that invokes `cargo check -p velesdb-core --benches --features bench-sift1m` and the same for `--tests ... --test sift1m_loader_unit_tests`. The job only type-checks — it does not download the dataset or run any benchmark.
- **Nightly recall gate** — `.github/workflows/bench-sift1m-nightly.yml` (`SIFT1M Recall (nightly)`) downloads the dataset, builds the full 1M index, runs the ef sweep, and **gates Recall@10 ≥ 0.90 at ef=128** (§11.5). Latency is reported but not gated (runner variance). This is the job that keeps the §11.3 numbers from silently regressing.

### 11.7 Known limitations of this harness

- First run downloads from `http://corpus-texmex.irisa.fr/sift.tar.gz`. The primary INRIA HTTP mirror has returned 404 since mid-2025; the loader automatically falls back to the Hugging Face mirror (`huggingface.co/datasets/qbo-odp/sift1m`), downloading the three files individually. Manual pre-population via `VELESDB_SIFT1M_DIR` remains supported — the bench detects the cache and skips the download.
- **SHA-256 fingerprints are currently placeholders** (`TODO(US-S4-BENCH-SIFT1M)`). On first run (or any run while the placeholders are in place), `verify_fingerprint` prints the observed SHA-256 to stderr with a `[WARN]` prefix and the exact pinning instructions. Paste those values into the `SHA256_BASE` / `SHA256_QUERY` / `SHA256_GT` constants in `crates/velesdb-core/benches/datasets/sift1m.rs` (around line 96) after verifying against the INRIA distribution. **Until pinned, bit-level corruption inside a valid-shape file is NOT detected** — only row count and dimension are validated by `check_shape`. Pinning closes that gap.
- No competitor comparison in this section — Section 9 owns that. Re-running Section 9 requires a separate Docker Compose harness (tracked as a follow-up PR).

---

## 12. velesdb-memory — graph-extraction models

*Measured 2026-08-16 on an Apple M5 Pro (64 GB unified memory), against
velesdb-memory 0.12.0 as shipped on that date — a different machine from the Test Environment above,
which describes the Core reference host.*

Eight Ollama models and four MLX configurations were scored on nineteen
French/English extraction scenarios, with declarative oracles rather than a
human reading outputs. Three findings, and no latency figures:

- **Schema discipline eliminates candidates; size does not rank them.** With the
  settings the product sends today, exactly one measured model produced valid
  JSON on every case without breaking the relation schema. A 35B model came out
  *behind* a 14B one on error count while weighing over three times as much.
- **Constrained decoding matters more than the model.** Passing the extraction
  schema as Ollama's `format` took the 8 GB tier from no eligible model to two,
  and took one model from zero valid replies to all of them. `velesdb-memory`
  does not send `format` today, so this measures a product change.
- **Quality repeated on one machine; latency did not.** Two full campaigns half
  an hour apart on the same machine gave the same quality counts run for run
  under greedy decoding, while the order control — first configuration replayed
  last — disagreed with itself by 26% and then 55% on timing. The timings are
  therefore not published. The quality counts are unverified beyond that
  machine: a re-run elsewhere gave different ones, and none of the 26
  screening files the two campaigns published records the Ollama version, or
  any decode option but the generation cap, that would say why; the 2 that
  hold their model's digest hold it by accident (#1949).

Full tables: [`benchmarks/results/2026-08-16-memory-extraction-report.md`](../benchmarks/results/2026-08-16-memory-extraction-report.md).
How to choose, including for models we did not test:
[Extraction models guide](guides/MEMORY_EXTRACTOR_MODELS.md).

---

## Methodology

- **Hardware**: See Test Environment section above
- **Framework**: Criterion.rs (`--release`, `--noplot`)
- **Concurrency**: Tests run with `--test-threads=1` for isolation
- **Reproducibility**: Seeded RNG for synthetic data generation
- **Reporting**: Criterion `estimate` value (center of confidence interval)

All benchmarks can be reproduced with:
```bash
cargo bench -p velesdb-core --bench <benchmark_name> -- --noplot
```
