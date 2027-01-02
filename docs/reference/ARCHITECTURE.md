# VelesDB Architecture

This document describes the internal architecture of VelesDB.

## Architecture Status Update (2026-02-26)

VelesDB core architecture is explicitly **hybrid by design**:

- **Vector engine** with 5 metrics (`Cosine`, `Euclidean`, `DotProduct`, `Hamming`, `Jaccard`) and SIMD acceleration.
- **Graph engine** for nodes/edges/traversal inside collection runtime.
- **Multi-column engine** (`ColumnStore`) for typed filtering and bitmap operations.
- **VelesQL control plane** (parser/validation/planning/cache) orchestrating cross-domain execution paths.

## High-Level Overview

```
┌─────────────────────────────────────────────────────────────────────────┐
│                               CLIENT LAYER                              │
├─────────────────────────────────────────────────────────────────────────┤
│ TypeScript SDK │ Python SDK │ REST Client │ VelesQL CLI │  Mobile SDK   │
│ @wiscale/      │ (velesdb)  │ (curl/HTTP) │ (velesdb)   │ (iOS/Android) │
│   velesdb-sdk  │            │             │             │               │
└────────┬───────┴──────────┬─┴─────────────┴─┬───────────┴─────┬─────────┘
         │                  │                 │                 │
         ▼                  ▼                 ▼                 ▼
┌─────────────────────────────────────────────────────────────────────────┐
│                           API LAYER                                     │
├─────────────────────────────────────────────────────────────────────────┤
│   WASM Module     │   Python Bindings   │    REST Server    │   CLI     │
│  (velesdb-wasm)   │   (velesdb-python)  │  (velesdb-server) │  (REPL)   │
│                   │       PyO3          │      Axum         │           │
└────────┬──────────┴───────┬─────────────┴────────┬──────────┴────┬──────┘
         │                  │                      │               │
         ▼                  ▼                      ▼               ▼
┌─────────────────────────────────────────────────────────────────────────┐
│                          CORE ENGINE                                    │
│                         (velesdb-core)                                  │
├─────────────────────────────────────────────────────────────────────────┤
│                                                                         │
│  ┌──────────────┐  ┌──────────────┐  ┌──────────────┐  ┌─────────────┐  │
│  │   Database   │  │  Collection  │  │   VelesQL    │  │   Filter    │  │
│  │  Management  │  │  Operations  │  │   Parser     │  │   Engine    │  │
│  └──────┬───────┘  └──────┬───────┘  └──────┬───────┘  └──────┬──────┘  │
│         │                 │                 │                 │         │
│         ▼                 ▼                 ▼                 ▼         │
│  ┌──────────────────────────────────────────────────────────────────┐   │
│  │                       INDEX LAYER                                │   │
│  ├──────────────────────────────────────────────────────────────────┤   │
│  │   ┌─────────────┐    ┌─────────────┐    ┌─────────────────────┐  │   │
│  │   │  HNSW Index │    │ BM25 Index  │    │  ColumnStore Filter │  │   │
│  │   │  (ANN)      │    │ (Full-Text) │    │  (RoaringBitmap)    │  │   │
│  │   └──────┬──────┘    └──────┬──────┘    └──────────┬──────────┘  │   │
│  └──────────┼──────────────────┼─────────────────────┼──────────────┘   │
│             │                  │                     │                  │
│             ▼                  ▼                     ▼                  │
│  ┌──────────────────────────────────────────────────────────────────┐   │
│  │                     DISTANCE LAYER (SIMD)                        │   │
│  ├──────────────────────────────────────────────────────────────────┤   │
│  │  Cosine  │  Euclidean  │  Dot Product  │  Hamming  │  Jaccard    │   │
│  │                                                                  │   │
│  │  AVX2/AVX-512 │ ARM64 NEON │ Scalar fallback (incl. WASM —       │   │
│  │               │ simd_native│ SIMD128 planned)                    │   │
│  └──────────────────────────────────────────────────────────────────┘   │
│                                                                         │
└────────────────────────────────────┬────────────────────────────────────┘
                                     │
                                     ▼
┌─────────────────────────────────────────────────────────────────────────┐
│                         STORAGE LAYER                                   │
├─────────────────────────────────────────────────────────────────────────┤
│  ┌─────────────┐  ┌─────────────┐  ┌─────────────┐  ┌────────────────┐  │
│  │ Vector Data │  │   Payload   │  │     WAL     │  │  Binary Export │  │
│  │  (mmap)     │  │   Storage   │  │ (durability)│  │  (VELS format) │  │
│  └─────────────┘  └─────────────┘  └─────────────┘  └────────────────┘  │
│                                                                         │
│  File System / Memory / IndexedDB (WASM)                                │
└─────────────────────────────────────────────────────────────────────────┘
```

> Distance-layer latencies in the diagram are the contract values from
> `docs/reference/promise-contract.json` (see the Distance Layer table below).

## Component Details

### 1. Client Layer

| Component | Language | Purpose |
|-----------|----------|---------|
| **TypeScript SDK** | TypeScript | Unified client for browser/Node.js |
| **Python SDK** | Python | Native bindings via PyO3 |
| **Mobile SDK** | Swift/Kotlin | Native iOS and Android bindings via UniFFI |
| **REST Client** | Any | HTTP API access |
| **VelesQL CLI** | Rust | Interactive query REPL |

### 2. API Layer

#### velesdb-wasm
- WebAssembly module for browser/Node.js
- Scalar distance calculations (SIMD128 kernels planned)
- IndexedDB persistence via binary export/import
- Historical reference: ~550 KB gzipped (`@wiscale/velesdb-wasm@3.12.0` npm artifact, `velesdb_wasm_bg.wasm` gzip -9 = 549,285 bytes, measured 2026-07-20)

#### velesdb-server
- Axum-based REST API server
- OpenAPI/Swagger documentation
- 54 REST endpoints (61 method+path operations)
- Prometheus metrics served by default (`GET /metrics`)

#### velesdb-python
- PyO3 bindings for Python
- NumPy array support
- Zero-copy when possible

#### velesdb-mobile
- UniFFI bindings for iOS (Swift) and Android (Kotlin)
- Thread-safe `Arc`-wrapped handles
- StorageMode support (Full, SQ8, Binary) for IoT/Edge
- Targets: `aarch64-apple-ios`, `aarch64-linux-android`, etc.

### 3. Core Engine (velesdb-core)

#### Database
- Collection management via typed registries, each behind a `parking_lot::RwLock`:
  - `vector_colls: RwLock<HashMap<String, VectorCollection>>`
  - `graph_colls: RwLock<HashMap<String, GraphCollection>>`
  - `metadata_colls: RwLock<HashMap<String, MetadataCollection>>`
- Multi-collection support
- Automatic persistence

#### Collection
- Three typed collection variants: `VectorCollection`, `GraphCollection`, `MetadataCollection`
- Point CRUD operations
- Vector search (single & batch)
- Text search (BM25)
- Hybrid search (vector + text)

#### VelesQL Parser (v2.0)
- SQL-like query language
- Parses a simple query in ~1.26 µs ([BENCHMARKS §7](../BENCHMARKS.md#7-velesql-parser), 2026-03-19, 1.6.0)
- Bound parameters support
- **v2.0 Features**:
  - `GROUP BY` / `HAVING` (AND/OR)
  - `ORDER BY` (multi-column, similarity)
  - `JOIN` with aliases
  - `UNION` / `INTERSECT` / `EXCEPT`
  - `USING FUSION` (hybrid search)
  - `WITH` (max_groups, group_limit)

#### Filter Engine
- ColumnStore-based filtering (adaptive per-collection payload mirror in the `SELECT ... WHERE` path)
- RoaringBitmap for set operations
- Up to 130x faster than JSON filtering (filtering-API micro-benchmark)

#### Aggregation Engine (EPIC-017/018)
- Streaming aggregation executor
- **Performance Optimizations**:
  - `process_batch()` - SIMD-friendly vectorized aggregation
  - Parallel aggregation with Rayon (10K+ datasets)
  - Pre-computed hash for GROUP BY (vs JSON serialization)
  - String interning to avoid allocations in hot path
- Speeds up large aggregations (not benchmarked here)

### 4. Knowledge Graph Layer (EPIC-019)

```
┌─────────────────────────────────────────────────────────────────────────┐
│                      KNOWLEDGE GRAPH ENGINE                              │
├─────────────────────────────────────────────────────────────────────────┤
│  ┌──────────────────┐  ┌──────────────────┐  ┌────────────────────────┐ │
│  │   GraphSchema    │  │    GraphNode     │  │      GraphEdge         │ │
│  │  (labels, types) │  │ (id, properties) │  │ (src, tgt, label, props)│ │
│  └────────┬─────────┘  └────────┬─────────┘  └───────────┬────────────┘ │
│           │                     │                        │              │
│           ▼                     ▼                        ▼              │
│  ┌─────────────────────────────────────────────────────────────────┐   │
│  │                    ConcurrentEdgeStore                           │   │
│  │  ┌─────────────┐  ┌─────────────┐  ┌─────────────────────────┐  │   │
│  │  │  256 Shards │  │  edge_ids   │  │    Label Indices        │  │   │
│  │  │ (RwLock<    │  │  HashMap    │  │  by_label, outgoing_    │  │   │
│  │  │  EdgeStore>)│  │ (edge→src)  │  │  by_label               │  │   │
│  │  └──────┬──────┘  └──────┬──────┘  └───────────┬─────────────┘  │   │
│  │         │                │                     │                 │   │
│  │         ▼                ▼                     ▼                 │   │
│  │  ┌──────────────────────────────────────────────────────────┐   │   │
│  │  │  Optimized Operations:                                    │   │   │
│  │  │  • add_edge: O(1) with cross-shard dual-insert           │   │   │
│  │  │  • remove_edge: O(1) 2-shard lookup (not 256)            │   │   │
│  │  │  • get_edges_by_label: O(k) via label index              │   │   │
│  │  └──────────────────────────────────────────────────────────┘   │   │
│  └─────────────────────────────────────────────────────────────────┘   │
│                                                                          │
│  ┌──────────────────┐  ┌──────────────────┐  ┌────────────────────────┐ │
│  │   LabelTable     │  │   BfsIterator    │  │    GraphMetrics        │ │
│  │ String interning │  │ Streaming BFS    │  │  LatencyHistogram      │ │
│  │  LabelId (u32)   │  │ yields lazily    │  │  edge counters         │ │
│  └──────────────────┘  └──────────────────┘  └────────────────────────┘ │
└─────────────────────────────────────────────────────────────────────────┘
```

**Scalability (10M+ edges)**:
- Adaptive sharding: 1-512 shards based on graph size
- 2-shard removal: O(1) instead of O(256) lock acquisitions
- Label indices: O(k) edge lookup by relationship type
- String interning: ~60% memory reduction for labels
- **CsrSnapshot**: Zero-copy CSR (Compressed Sparse Row) snapshot for
  cache-friendly BFS/DFS traversal. Built on-demand after load or
  `build_read_snapshot()`, auto-invalidated by writes. Returns neighbor
  IDs as contiguous `&[u64]` slices instead of per-shard edge lookups.
- **Parent-pointer BFS**: BFS/DFS uses a `FxHashMap` parent-pointer map
  instead of cloning path vectors at every edge expansion. Paths are
  reconstructed on-demand via `reconstruct_path()` only when emitting
  results. Uses `FxHashSet` visited sets (via `rustc_hash`) for faster
  hashing than `std::HashSet`.
- **Multi-source BFS**: one queue over several start nodes (`traverse_bfs_parallel`)
  launches concurrent BFS from multiple source nodes with deduplication
  by path signature. Available across all components: server REST API,
  Python bindings (GIL-released), Mobile (UniFFI), Tauri plugin, and
  TypeScript SDK.

### 5. Index Layer

#### HNSW Index
```
                    Entry Point (Layer L)
                          │
            ┌─────────────┼─────────────┐
            ▼             ▼             ▼
         Node A ─────── Node B ─────── Node C   (Layer L-1)
            │             │             │
    ┌───────┼───────┐     │     ┌───────┼───────┐
    ▼       ▼       ▼     ▼     ▼       ▼       ▼
   ...     ...     ...   ...   ...     ...     ... (Layer 0)
```

- **Parameters**:
  - `M`: Max connections per node (default: 24-32, auto-tuned by dimension)
  - `ef_construction`: Build-time search width (default: 300-400, auto-tuned by dimension)
  - `ef_search`: Query-time search width (default: 160, Balanced mode). An explicit `WITH (ef_search = N)` is passed through as the requested budget (raised to `k` when smaller, and not widened with the size of the index, as a preset is above 10,000 rows), instead of being snapped to a coarse named profile. (Updated 2026-06-14.)

- **Features**:
  - Thread-safe parallel insertions, with lock-free entry-point reads and a small lock for its rare promotions
  - Graduated ef_construction (3-phase VAMANA/DiskANN schedule for batches >= 1000)
  - Pre-allocated vector storage (reserve + bulk push to minimize lock contention)
  - Automatic level assignment
  - Persistent storage with WAL recovery

#### BM25 Index
- Term frequency / inverse document frequency
- Tokenization with stopword removal
- Persistent storage

#### ColumnStore
- Columnar storage for typed metadata
- String interning for efficient comparisons
- RoaringBitmap for fast set operations

### 5. Distance Layer (SIMD)

| Metric | Implementation | Latency (768D) | Run (i9-14900KF, version) |
|--------|---------------|----------------|---------------------------|
| Dot Product | AVX2 FMA | **21.7 ns** | 2026-03-27, 1.7.2 |
| Euclidean | AVX2 FMA | **26.0 ns** | 2026-04-03, 1.11.0 |
| Cosine | AVX2 4-acc, single-sqrt finish | **33.1 ns** | 2026-03-24, 1.7.0 |
| Hamming | AVX2 FP-domain 4-acc | **35.8 ns** | 2026-03-24, 1.7.0 |
| Jaccard | AVX2 4-acc | **35.1 ns** | 2026-03-24, 1.7.0 |

> The rows come from three runs on the same machine, one per date: compare two
> kernels only within one run. Each row's source is in
> `docs/reference/promise-contract.json`. The 2026-04-03 run timed all five
> kernels together: [BENCHMARKS §1](../BENCHMARKS.md#simd-kernel-latency).

**SIMD Strategy**:
1. **Native (x86_64)**: AVX2/AVX-512 via `core::arch` intrinsics with 4-accumulator ILP
2. **Native (aarch64)**: NEON 128-bit with 1-acc/4-acc variants
3. **WASM**: scalar fallback (SIMD128 kernels planned; `wasm32` dispatches to `SimdLevel::Scalar`)
4. **Fallback**: Scalar with loop unrolling

### 6. Storage Layer

#### Vector Data
- Memory-mapped files for large datasets
- Contiguous f32 buffer for cache locality
- Lazy loading support

#### Payload Storage
- JSON-based payload storage
- Nested field access with dot notation
- Type-aware indexing

#### WAL (Write-Ahead Log)
- Durability guarantees
- Automatic recovery on restart
- Configurable sync policy

#### Binary Export (WASM)
Current format version 4, little-endian (`crates/velesdb-wasm/src/serialization.rs`):

```
┌────────┬─────────┬───────────┬────────┬──────────────┬─────────┐
│ "VELS" │ Version │ Dimension │ Metric │ Storage mode │  Count  │
│ 4 bytes│ 1 byte  │  4 bytes  │ 1 byte │    1 byte    │ 8 bytes │
└────────┴─────────┴───────────┴────────┴──────────────┴─────────┘
followed by:
  IDs        count × u64
  Vectors    one length-prefixed f32 blob (count × dimension values)
  Payloads   count length-prefixed JSON blobs (empty = no payload)
  Sparse     the sparse index, one record per document (since v4)
```

Versions 1 to 3 are still read; they carry no sparse index.

## Data Flow

### Vector Search Flow

```
Query Vector
     │
     ▼
┌─────────────────┐
│  VelesQL Parse  │ (optional)
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│  Filter Engine  │ (if filters present:
│ (secondary idx +│  secondary indexes + JSON
│  JSON filters)  │  payload filters)
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│   HNSW Search   │
│  (entry → L0)   │
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│  SIMD Distance  │
│  Calculations   │
└────────┬────────┘
         │
         ▼
┌─────────────────┐
│  Top-K Results  │
│  (min-heap)     │
└────────┬────────┘
         │
         ▼
   Sorted Results
```

### Hybrid Search Flow

```
Query Vector + Text Query
         │
    ┌────┴────┐
    ▼         ▼
┌───────┐ ┌───────┐
│ HNSW  │ │ BM25  │
│Search │ │Search │
└───┬───┘ └───┬───┘
    │         │
    ▼         ▼
┌─────────────────┐
│  RRF Fusion     │
│ (Reciprocal     │
│  Rank Fusion)   │
└────────┬────────┘
         │
         ▼
   Merged Results
```

### VelesQL v2.0 Query Flow

```
┌─────────────────────────────────────────────────────────────────┐
│                      VelesQL v2.0 Parser                         │
├─────────────────────────────────────────────────────────────────┤
│  SQL Query                                                       │
│    │                                                             │
│    ▼                                                             │
│  ┌────────────────┐                                              │
│  │  Pest Grammar  │  compound_query → select_stmt [set_op]       │
│  └────────┬───────┘                                              │
│           │                                                      │
│           ▼                                                      │
│  ┌────────────────────────────────────────────────────────────┐ │
│  │                        AST                                  │ │
│  ├────────────────────────────────────────────────────────────┤ │
│  │  Query {                                                    │ │
│  │    select: SelectStatement {                                │ │
│  │      columns, from, joins[], where_clause,                  │ │
│  │      group_by, having, order_by, limit, offset,             │ │
│  │      with_clause, fusion_clause                             │ │
│  │    },                                                       │ │
│  │    compound: Option<CompoundQuery> {                        │ │
│  │      operator: UNION|INTERSECT|EXCEPT,                      │ │
│  │      right: SelectStatement                                 │ │
│  │    }                                                        │ │
│  │  }                                                          │ │
│  └────────────────────────────────────────────────────────────┘ │
│           │                                                      │
│           ▼                                                      │
│  ┌────────────────────────────────────────────────────────────┐ │
│  │                    Execution Engine                         │ │
│  ├────────────────────────────────────────────────────────────┤ │
│  │  1. Filter Pushdown → ColumnStore                           │ │
│  │  2. Vector Search → HNSW (if NEAR clause)                   │ │
│  │  3. JOIN Execution → Cross-collection merge                 │ │
│  │  4. Aggregation → GROUP BY + HAVING                         │ │
│  │  5. Ordering → ORDER BY (columns, similarity)               │ │
│  │  6. Set Operations → UNION/INTERSECT/EXCEPT                 │ │
│  │  7. Fusion → RRF/Weighted/Maximum (if USING FUSION)         │ │
│  └────────────────────────────────────────────────────────────┘ │
└─────────────────────────────────────────────────────────────────┘
```

**VelesQL v2.0 Supported Syntax:**

```sql
-- Aggregation with GROUP BY and HAVING
SELECT category, COUNT(*), AVG(price) 
FROM products 
GROUP BY category 
HAVING COUNT(*) > 5 AND AVG(price) > 50

-- ORDER BY with similarity function
SELECT * FROM docs 
ORDER BY similarity(vector, $query) DESC 
LIMIT 10

-- JOIN across collections
SELECT * FROM orders 
JOIN customers AS c ON orders.customer_id = c.id
WHERE status = 'active'

-- Set operations
SELECT * FROM active_users UNION SELECT * FROM archived_users

-- Hybrid fusion search (USING FUSION is a trailing clause: after LIMIT,
-- and needs at least two branches to fuse, or a NEAR_FUSED predicate)
SELECT * FROM documents
WHERE vector NEAR $v AND content MATCH 'rust'
LIMIT 20 USING FUSION(strategy='rrf', k=60)
```

## Performance Characteristics

### Memory Usage

| Component | Per Vector (768D) |
|-----------|-------------------|
| Vector Data (f32) | 3,072 bytes |
| Vector Data (f16) | 1,536 bytes |
| Vector Data (SQ8) | 768 bytes |
| HNSW Links | ~256 bytes |
| HNSW reachability anchor | 4 bytes |
| Payload (avg) | ~200 bytes |

### Throughput

| Operation | Throughput |
|-----------|------------|
| Insert (HNSW index, 768D) | [BENCHMARKS §5](../BENCHMARKS.md#5-hnsw-vector-search) |
| Search k=10 (10K vectors, 768D, HNSW index-only) | ~55 µs |
| Search end-to-end p50 (10K/384D, WAL ON, recall ≥ 96%) | ~450 µs (2026-03-27, 1.7.2) |
| Search (100K vectors) | < 5 ms (target, [BENCHMARKS §10](../BENCHMARKS.md#10-performance-targets-by-scale)) |
| VelesQL parse (simple query) | 1.26 µs, ~794K QPS (2026-03-19, 1.6.0; [BENCHMARKS §7](../BENCHMARKS.md#7-velesql-parser)) |
| Export (WASM) | 4,479 MB/s (0.3.0 release notes, 2025-12-22) |
| Import (WASM) | 2,943 MB/s (0.3.0 release notes, 2025-12-22) |

## Platform Support

| Platform | Status | SIMD | Performance |
|----------|--------|------|-------------|
| Linux x86_64 | ✅ Full | AVX2/AVX-512 | 100% |
| Windows x86_64 | ✅ Full | AVX2 | 100% |
| macOS x86_64 | ✅ Full | AVX2 | 100% |
| **macOS ARM64** | ✅ Full | **NEON** | **~90%** |
| WASM (Browser) | ✅ Full | Scalar (SIMD128 planned) | ~70% |
| WASM (Node.js) | ✅ Full | Scalar (SIMD128 planned) | ~70% |
| **iOS (ARM64)** | ✅ Full | NEON | ~90% |
| **Android (ARM64)** | ✅ Full | NEON | ~90% |
| **Android (ARMv7)** | ✅ Full | Fallback | ~70% |

### ARM64 (Apple Silicon / Mobile) Note

On ARM64 platforms (macOS M1/M2/M3, iOS, Android), VelesDB uses native **NEON SIMD**
instructions for distance calculations via the `simd_native` module, with both
1-accumulator and 4-accumulator variants depending on vector size.

**Impact:**
- Distance calculations use NEON instead of AVX2; no recorded run compares the two
- All other operations (indexing, storage, queries) are unaffected
- Overall search latency remains in the microsecond range

## Future Architecture

### Planned Components

```
┌─────────────────────────────────────────────────────────────────────────┐
│                     DISTRIBUTED LAYER (planned)                          │
├─────────────────────────────────────────────────────────────────────────┤
│   Coordinator   │   Sharding   │   Replication   │   Consensus (Raft)  │
└─────────────────────────────────────────────────────────────────────────┘
```

- **GPU Acceleration** (shipped): wgpu-based distance kernels behind the
  optional `gpu` feature (`crates/velesdb-core/src/gpu/`)

### v1.6.0 Architecture Improvements (Shipped)

The following architectural changes, originally identified in the January 2026 technical audit, have been implemented as of v1.6.0:

| Change | Before (v0.8.x) | After (v1.6.0) |
|--------|---------|--------|
| **Concurrency** | Global `RwLock<HashMap>` | `DashMap` for the HNSW id mappings (`index/hnsw/sharded_mappings.rs`) and a 16-shard `RwLock<FxHashMap>` offset index for mmap storage (`storage/sharded_index.rs`). The three collection registries of `Database` are `RwLock<HashMap>` (see [Database](#database)) |
| **Memory** | `Vec<f32>` allocations per read | Zero-copy `&[f32]` from mmap |
| **SIMD Dispatch** | Per-call feature detection | `OnceLock` function pointer |
| **Unsafe** | `'static` lifetime tricks | No self-referential crate; every production file that holds `unsafe` is covered in [`SOUNDNESS.md`](../SOUNDNESS.md), a list `scripts/tests/test_soundness_coverage.py` derives from the tree |

The original audit plan document has been retired; ongoing architectural debt
is tracked in [`docs/TECH_DEBT_REGISTRY.md`](../TECH_DEBT_REGISTRY.md).

## Code-Truth Matrix (2026-02-26)

| Capability | Runtime module(s) | Notes |
|-----------|--------------------|-------|
| VelesQL parser + validation + planning | `crates/velesdb-core/src/velesql/*` | Query control plane and parse cache |
| Vector engine (5 metrics) | `crates/velesdb-core/src/distance.rs`, `simd_native/*`, `index/hnsw/*` | Cosine, Euclidean, DotProduct, Hamming, Jaccard |
| Graph engine | `crates/velesdb-core/src/collection/graph/*` | Nodes/edges/traversal/property indexes |
| Multi-column filtering | `crates/velesdb-core/src/column_store/*` | Typed filters + bitmap paths |
| Hybrid execution / fusion | `crates/velesdb-core/src/collection/search/query/*` | Pushdown + fusion strategies |
| Storage + WAL/recovery | `crates/velesdb-core/src/storage/*` | mmap storage and recovery tests |
