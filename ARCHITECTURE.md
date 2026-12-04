# VelesDB Architecture — at a glance

This document is the **15-minute read** an engineer or a technical due-diligence reviewer should start with. It tells you what VelesDB is, how it is shaped, and where to dig deeper.

> **Last updated:** 2026-11-09 — applies to v9.x (workspace 9.0.0).

---

## TL;DR — three sentences

VelesDB is **the explainable, local-first memory engine for AI agents**: a **single-binary, embeddable database** that fuses a **vector index (HNSW)**, a **graph engine** (nodes + edges + traversal), and a **typed columnstore** behind a **shared SQL-like query language called VelesQL**. The target use case is local-first AI agents and RAG pipelines that today have to stitch together pgvector + Neo4j + PostgreSQL by hand. The whole engine ships as a single ~15 MB binary (6–13 MB depending on platform and binary, measured on v1.18.0 release artifacts), runs on Linux/macOS/Windows/iOS/Android/WASM, and persists to a directory on disk that the user controls.

Because the graph and columnstore live in the same address space as the vectors, the high-level `MemoryService` can answer **`why()`** — returning not just an answer but the *evidence path* behind every recall (which facts it used and how they connect). That auditable recall trail is the kind of traceability the [EU AI Act](https://artificialintelligenceact.eu/implementation-timeline/) (enforceable from Aug 2026) asks of AI systems; running fully local, VelesDB **helps meet** those data-residency and explainability expectations rather than claiming certified compliance. The memory layer's **deterministic context compiler** extends that trail to what agents *send*: every compression decision is recorded with a stable rule id, reason, and risk (`explain_compilation` re-derives it on demand, since compilation is reproducible byte for byte), and originals stay recoverable through content-addressed `ctx://source/` handles — the same helps-meet-not-certified framing applies. Architecturally it is a pure pipeline (`chunk → classify → dedup → score → pack → assemble`) inside `velesdb-memory`'s `context/` module, with injectable seams (`TokenEstimator`, `Reranker`, `CompilePolicy`) a control plane can build on without the core ever referencing one.

---

## The three engines and why they share an address space

| Engine | What it does | Backed by |
|--------|-------------|-----------|
| **Vector** | k-nearest-neighbor search over high-dimensional embeddings | Native HNSW + SIMD-accelerated distance kernels (AVX-512, AVX2, NEON; WASM uses the scalar fallback — SIMD128 kernels planned) |
| **Graph** | Node/edge storage with BFS/DFS traversal, relationship properties | CSR-snapshot zero-copy traversal, FxHashSet visited sets |
| **ColumnStore** | Typed metadata filtering (eq, range, IN, BETWEEN, LIKE) at scale | Per-column secondary indexes, RoaringBitmap for set operations |

The reason these three live together is not because the developer was bored. It is because **a real RAG query is a join of all three**. *"Show me documents semantically close to my question, written by engineers in my team, after 2024-Q1, where the source repository is in our allowlist"* needs the vector engine for similarity, the graph engine for `:AUTHORED_BY` and `:WORKS_IN`, and the columnstore for the date and the allowlist. Doing this across three external systems means three network hops, three caches, three failure modes, and a planner that no one owns.

VelesDB pushes all three down to one query plan, on one cache, on one storage layer.

---

## Layered diagram

```
                ┌─────────────────────────────────────────┐
                │               CLIENTS                    │
                │  Python │ TypeScript │ REST │ CLI │ Mobile│
                └─────┬─────┬───────────┬─────┬─────┬──────┘
                      │     │           │     │     │
                      ▼     ▼           ▼     ▼     ▼
                ┌─────────────────────────────────────────┐
                │              API LAYER                   │
                │ velesdb-python │ velesdb-server │ ...   │
                │   (PyO3)       │    (Axum)      │ wasm  │
                └────────────────┬────────────────────────┘
                                 │
                                 ▼
                ┌─────────────────────────────────────────┐
                │         CORE ENGINE (velesdb-core)       │
                │                                          │
                │   VelesQL parser + planner + cost-based  │
                │   ──────────────────────────────────────  │
                │   Vector | Graph | ColumnStore | Sparse  │
                │   ──────────────────────────────────────  │
                │   HNSW | BM25 | Property indexes          │
                │   ──────────────────────────────────────  │
                │   SIMD distance kernels                   │
                └────────────────┬────────────────────────┘
                                 │
                                 ▼
                ┌─────────────────────────────────────────┐
                │           STORAGE LAYER                  │
                │   mmap | WAL | Snapshots | RoaringBitmap │
                └─────────────────────────────────────────┘
```

For component-level box diagrams, see [`docs/reference/ARCHITECTURE.md`](docs/reference/ARCHITECTURE.md). For the data-flow walkthrough of a search, see the *Anatomy of a query* section below.

---

## The crates

The workspace is laid out as eleven crates with one-way dependencies (no cycles) — ten shippable artifacts plus `velesdb-rustdoc-guard`, a test-only crate that is never published.

| Crate | Role | Public surface | Notes |
|-------|------|---------------|-------|
| **`velesdb-core`** | The engine. HNSW, SIMD, VelesQL, collections, storage, recovery, GPU pipeline. Everything else depends on it. | `Database`, `VectorCollection`, `GraphCollection`, `MetadataCollection`, VelesQL parser, error types | The only crate where `unsafe` lives in non-trivial volume (SIMD intrinsics, mmap). All `unsafe` is documented in [`docs/SOUNDNESS.md`](docs/SOUNDNESS.md). |
| **`velesdb-server`** | Axum REST + OpenAPI server. 54 endpoints (61 operations), including relation/TTL management and a Prometheus `GET /metrics` served by default. | HTTP API | Optional; `feature = "openapi"` exposes the schema. |
| **`velesdb-python`** | PyO3 bindings + NumPy interop. | `velesdb` package on PyPI | Released as wheels via maturin (abi3-py39, manylinux + macOS arm64/x64 + Windows x64). |
| **`velesdb-wasm`** | Browser-side vector search. | `@wiscale/velesdb-sdk` partial | No `persistence` feature; transient in-memory. |
| **`velesdb-mobile`** | iOS / Android bindings via UniFFI. | Swift + Kotlin | One binding crate, two outputs. |
| **`velesdb-cli`** | Interactive REPL for VelesQL. | Single binary | Wraps `velesdb-core`. |
| **`velesdb-migrate`** | Migration tooling: import from Pinecone / Qdrant / Milvus / Weaviate / Chroma / Elasticsearch / Redis. | CLI tool | Strategic candidate to extract to a separate repo (tracked in ROADMAP.md, "Later"). |
| **`velesdb-memory`** | Local-first MCP agent-memory server: the high-level `MemoryService` wedge (remember/recall/recall_where/relate/forget/why/remember_extracted) plus the deterministic context compiler (`compile_context` / `context_savings` / `explain_compilation` / `retrieve_context_source`). | MCP server + Rust/Python/Node API | Independent `0.x` cadence (currently 0.17.1). Depends on `velesdb-core` via the workspace version. |
| **`velesdb-node`** | Node.js (napi-rs) binding of the memory wedge. | `@wiscale/velesdb-memory-node` (npm) | Depends on `velesdb-memory` only (never `velesdb-core` directly) — the license boundary. |
| **`tauri-plugin-velesdb`** | Tauri desktop integration. | Plugin | Used by `demos/tauri-rag-app`. |
| **`velesdb-rustdoc-guard`** | Test-only lint target: flags rustdoc link syntax left in the descriptions `velesdb-memory` (MCP schemas) and `velesdb-server` (OpenAPI) publish. | None (never published) | Dev-dependency of the two crates' test suites; the release sees nothing of it. |

The dependency graph is strictly downward: `server`, `python`, `wasm`, `mobile`, `cli`, `migrate`, `memory`, `tauri-plugin` all depend on `velesdb-core` and never on each other. `velesdb-node` is the one exception by design — it depends only on `velesdb-memory` (which re-exposes memory semantics), keeping the raw engine behind the license boundary. `velesdb-rustdoc-guard` sits outside this graph entirely: a dev-dependency of the `velesdb-memory` and `velesdb-server` test suites, shipped in no artifact.

---

## Anatomy of a query: walking through `SELECT * FROM docs NEAR $vec WHERE date > '2024-01-01' LIMIT 10`

The steps below trace the filtered SQL query. The canonical 450 µs p50 latency claim comes from a separate Python SDK benchmark that calls the vector search API directly with no filter.

1. **Parse.** The query enters the VelesQL parser (PEG grammar in `crates/velesdb-core/src/velesql/parser/`). A cheap O(n) pre-scan first rejects queries over `max_query_length` or with bracket/`NOT` nesting depth > 64 (guarding against a parser stack-overflow DoS) before `pest` runs. Output: a typed AST (`Query`).
2. **Validate.** Names, types, dimension, distance metric, and feature gates are checked against the live catalog (`Database` registry).
3. **Plan.** The cost-based optimizer (CBO) in `crates/velesdb-core/src/velesql/cost_estimator/` picks an execution strategy. For a vector + filter query, the choice is typically between *pre-filter* (apply the WHERE first then NEAR on the remaining points) and *post-filter* (NEAR first then WHERE on the result). Selectivity statistics drive the choice.
4. **Cache.** A two-tier LRU plan cache (write-generation invalidated) hits or misses. A hit short-circuits steps 1–3 for repeat queries (a µs-scale lookup).
5. **Execute.** The plan calls into the index layer:
   - HNSW search descends the graph, calling SIMD distance kernels (one of AVX-512 / AVX2 / NEON / scalar) chosen at runtime by `simd_dispatch.rs`; WASM dispatches to the scalar fallback (SIMD128 kernels planned).
   - The filter engine applies `date > '2024-01-01'` against the secondary index (RoaringBitmap intersection if multiple predicates).
6. **Hydrate.** Top-k IDs are resolved to full `Point` records (vector + payload).
7. **Serialize and return.** Results travel back up through the API layer.

If the query mutates state (`INSERT`, `UPDATE`, `DELETE`), the WAL (Write-Ahead Log) is updated **before** the in-memory state, with `fsync` controlled by the durability policy.

For the deep walkthrough with code references at every step, see [`docs/reference/ARCHITECTURE.md`](docs/reference/ARCHITECTURE.md). For the data-flow diagram, see [`docs/reference/ARCHITECTURE_DIAGRAMS.md`](docs/reference/ARCHITECTURE_DIAGRAMS.md).

---

## Concurrency, locking, and the happy path of a write

Concurrency is the area where embedded databases earn their reputation. VelesDB uses a few principles:

1. **No `std::sync` lock primitives.** All locks are `parking_lot::RwLock` or `Mutex`. Reasons: no poisoning (so no `.unwrap()` on locks), faster uncontended path, and they release deterministically on `drop`.
2. **Lock ordering is documented and enforced by code review.** See [`docs/CONCURRENCY_MODEL.md`](docs/CONCURRENCY_MODEL.md) for the full lock graph and deadlock-prevention rules. Every code path that takes more than one lock is annotated with a `// LOCK ORDER:` comment naming the order.
3. **Single-writer per collection by default.** This is the v1.x trade-off: simple correctness and no write-write contention. A concurrent WAL writer is tracked for the Enterprise edition, see ROADMAP.md.
4. **Tests run single-threaded.** `--test-threads=1` is mandatory because tests share temp directories. CI enforces it.

The write path for a single point looks like:

```
    upsert(point)
       │
       ▼
   ┌──────────────────────────────────┐
   │ collection write-lock acquired   │   <- single writer
   ├──────────────────────────────────┤
   │ WAL.append(record)               │
   │ WAL.fsync() if durable           │
   ├──────────────────────────────────┤
   │ in-memory vector layer updated   │
   │ HNSW index updated               │
   │ secondary indexes updated        │
   ├──────────────────────────────────┤
   │ collection write-lock released   │
   └──────────────────────────────────┘
```

Reads take a read-lock and never block each other. Read-mostly workloads scale linearly with cores until the network or the memory bandwidth becomes the limit.

---

## Storage on disk

A VelesDB database is **a directory**: `velesdb.lock`, the exclusive process lock, and one subdirectory per collection — a subdirectory without a `config.json` is not a collection. A collection's directory holds:

- `config.json` — the collection's configuration
- `vectors.dat`, `vectors.idx`, `vectors.wal` — the memory-mapped vector store, its id → offset index, and the write-ahead log replayed into it at open
- `payloads.log`, `payloads.snapshot` — point payloads, append-only, and a snapshot of their id → offset index
- `native_hnsw.graph`, `native_hnsw.vectors`, `native_hnsw.gen`, `native_mappings.bin`, `native_meta.bin` — the persisted HNSW graph, reloaded at open; `native_meta.bin` is written last, as the commit point
- `hnsw-<token>.arena` — a disposable f32 arena, in SQ8 and RaBitQ collections whose `.vectors` was not adopted; removed when the graph drops
- `sparse.wal`, `sparse.snapshot` and generation files (`.idx`, `.terms`, `.meta`) — sparse-vector indexes, prefixed `sparse-<name>` for a named one
- `bm25.snapshot`, `bm25.wal` — the BM25 full-text index and the log of changes since its last snapshot
- `codebook.pq`, `rotation.opq`, `rabitq.idx`, `sq8.idx` — trained quantizers, when the collection has one
- `edge_store.bin`, `edges.wal`, `property_index.bin`, `range_index.bin` — graph edges, the log of edge changes since their last flush, and property indexes, when the collection has them
- `collection.stats.json` — the statistics `ANALYZE` records, histograms included

Secondary indexes have no file of their own: they live in memory and are rebuilt at open from the definitions in `config.json`.

Recovery on restart replays `vectors.wal` into the vector store, `payloads.log` past `payloads.snapshot`, `bm25.wal` over `bm25.snapshot` (BM25 is rebuilt from the payloads only when no snapshot exists, or when no `bm25.coverage` marker vouches for a graph's snapshot — an older binary left out its nodes without an embedding; a vouched graph snapshot is caught up on the payloads stored since the marker's position) and the sparse WALs over their snapshots, reconciles the HNSW graph against the store, and last replays `edges.wal` over `edge_store.bin`: see [CONCURRENCY_MODEL.md](docs/CONCURRENCY_MODEL.md#recovery-architecture).

For the byte-level layout and serialization format, see [`docs/STORAGE_FORMAT.md`](docs/STORAGE_FORMAT.md).

---

## What's NOT in VelesDB (deliberately)

These are intentional non-features. Each one keeps the engine simple at the cost of a use case we have ruled out for now:

- **No Raft / multi-node replication.** Single-node, local-first. Tracked as a `roadmap` issue (Enterprise-edition scope, not committed).
- **No built-in embedding model.** Embedding is a model concern; you bring your own (sentence-transformers, OpenAI, Cohere, BGE, CLIP).
- **No K8s operator / cloud-managed mode.** Conflicts with local-first. Run it on a server, on your laptop, in a container, in WASM, in a mobile app — all the same code.
- **No reranker / LLM glue.** That's user space.
- **No SQL OLTP/OLAP generalist queries.** We do vector + graph + columnstore. `JOIN` is part of VelesQL (stable since 2.0: `INNER`; `LEFT`/`RIGHT`/`FULL OUTER` restricted to column-store primary-key joins; single-column `USING`) — a bounded surface, not a general relational engine ([`docs/VELESQL_SPEC.md`](docs/VELESQL_SPEC.md)).

The full out-of-scope list is in [`ROADMAP.md`](ROADMAP.md).

---

## Soundness, safety, and what we audit

The areas where VelesDB uses `unsafe` are:

| Area | Why `unsafe` | Documented at |
|------|-------------|--------------|
| SIMD intrinsics (AVX2, AVX-512, NEON) | The intrinsics themselves are `unsafe fn` | `crates/velesdb-core/src/simd_native/` (every block annotated `// SAFETY:`) |
| `mmap` of vector data | Reading `&[f32]` from a memory-mapped file | `crates/velesdb-core/src/storage/mmap.rs` |
| FFI for UniFFI mobile bindings | C ABI boundary | `crates/velesdb-mobile/` |
| Compute shader buffer mapping (GPU) | wgpu buffer lifetime | `crates/velesdb-core/src/gpu/` |

Every `unsafe` block has a `// SAFETY: <reason>` comment, enforced by `scripts/verify_unsafe_safety_template.py` in CI. Live counts (unsafe sites and `// SAFETY:` comments) are reported by the script on every push and tracked release-over-release in `CHANGELOG.md`. The full audit narrative is in [`docs/SOUNDNESS.md`](docs/SOUNDNESS.md).

External soundness audit (Cure53 / independent Rust safety expert) is planned, conditional on funding — see QUALITY_BAR.md.

---

## Performance — what is the canonical number

> **The Python vector search benchmark measured 450 µs p50 end-to-end** (10K vectors, 384D, WAL ON, recall ≥ 96%), on the i9-14900KF reference machine on 2026-03-27 with version 1.7.2, reproducible via `python benchmarks/velesdb_benchmark.py --recall`.

Index-only micro-benchmarks (HNSW search isolated, no WAL, hot cache) measure ~55 µs in the same conditions at 10K/768D. They are useful to understand where the time goes but they are **not the same number**. The README and the crate README disambiguate explicitly since v1.13.3.

The full performance budget gates are in [`QUALITY_BAR.md`](QUALITY_BAR.md). The benchmark methodology is in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md). A reproducible head-to-head benchmark vs Qdrant + Chroma + pgvector under Docker Compose is tracked as a `roadmap` issue (see ROADMAP.md, "Later").

---

## Where to go next, by question

| Your question | Read this |
|--------------|-----------|
| What does the workspace look like crate by crate? | [`docs/contributing/PROJECT_STRUCTURE.md`](docs/contributing/PROJECT_STRUCTURE.md) |
| What is the deep architecture, with all box diagrams? | [`docs/reference/ARCHITECTURE.md`](docs/reference/ARCHITECTURE.md) and [`docs/reference/ARCHITECTURE_DIAGRAMS.md`](docs/reference/ARCHITECTURE_DIAGRAMS.md) |
| How does concurrency / locking work? | [`docs/CONCURRENCY_MODEL.md`](docs/CONCURRENCY_MODEL.md) |
| What is the on-disk format? | [`docs/STORAGE_FORMAT.md`](docs/STORAGE_FORMAT.md) |
| Where is `unsafe` used and why is it sound? | [`docs/SOUNDNESS.md`](docs/SOUNDNESS.md) |
| What's the query language? | [`docs/VELESQL_SPEC.md`](docs/VELESQL_SPEC.md) |
| How do I tune HNSW parameters? | [`docs/guides/TUNING_GUIDE.md`](docs/guides/TUNING_GUIDE.md) |
| What are the current technical limitations? | [`docs/reference/KNOWN_LIMITATIONS.md`](docs/reference/KNOWN_LIMITATIONS.md) |
| What architectural debt is tracked? | [`docs/TECH_DEBT_REGISTRY.md`](docs/TECH_DEBT_REGISTRY.md) |
| What's coming next? | [`ROADMAP.md`](ROADMAP.md) |
| What is the quality bar for shipping? | [`QUALITY_BAR.md`](QUALITY_BAR.md) |
| How does a query become results, line by line? | The *Anatomy of a query* section above; deep version in [`docs/reference/ARCHITECTURE.md`](docs/reference/ARCHITECTURE.md) §3 |

---

## A note on naming

Architectural tech debt is tracked separately in [`docs/TECH_DEBT_REGISTRY.md`](docs/TECH_DEBT_REGISTRY.md) (e.g. the `Collection` god-object split, EPIC #1384 — resolved: the internals were organized into named concern sub-structs and a shared `Arc<GraphStore>` handle, while exclusive per-kind ownership was shown to be infeasible because edge/graph, label-index, and query-engine state are legitimately shared across all three collection kinds; see its F2.2 section). The architecture documents are this file (high-level, narrative) and [`docs/reference/ARCHITECTURE.md`](docs/reference/ARCHITECTURE.md) (deep, comprehensive).
