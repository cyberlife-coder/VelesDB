# VelesQL Ecosystem Parity Matrix

Last updated: 2026-11-09 (v8.2.0 + unreleased fusion/search-mode grammar and fused score direction; velesdb-memory 0.18.0)

This matrix tracks runtime contract and feature parity across the VelesDB ecosystem.

## Contract Baseline

- Canonical REST contract: `docs/reference/VELESQL_CONTRACT.md`
- Canonical conformance fixture: `conformance/velesql_contract_cases.json`
- Contract version: `3.0.0`

## Endpoint and Payload Parity

| Surface | `/query` | `/aggregate` | `/collections/{name}/match` | Error model (`code/message/hint/details`) | Contract meta |
|---------|----------|--------------|------------------------------|-------------------------------------------|---------------|
| `velesdb-server` | yes | yes | yes | yes | yes (`meta.velesql_contract_version`) |
| TypeScript SDK (REST backend) | yes | yes (auto-routed for aggregate queries) | indirect | yes (nested error parsing) | yes |
| WASM SDK | n/a (no server; VelesQL runs in the page: `WasmDatabase.executeQuery`) | n/a (aggregates run through `executeQuery`) | n/a (`WasmDatabase.executeMatch` returns `/match`-shaped rows) | n/a | n/a |
| CLI (`velesdb-cli`) | yes via server/core path | yes via server/core path | indirect | partial passthrough | partial assertion |
| Python bindings (`velesdb-python`) | core path (non-REST) | core path (non-REST) | core path (non-REST) | n/a REST | n/a REST |
| LangChain integration | via Python binding | via Python binding | via Python binding | n/a REST | n/a REST |
| LlamaIndex integration | via Python binding | via Python binding | via Python binding | n/a REST | n/a REST |
| Haystack integration | via Python binding | via Python binding | via Python binding | n/a REST | n/a REST |

## Feature Parity Matrix (86 features, 11 components)

Legend: ✅ full support | ⚠️ partial / limited | ❌ not supported | N/A not applicable

| Feature Group | Core | Server | Python | WASM | Mobile | CLI | TS SDK | Tauri | LangChain | LlamaIndex | Haystack |
|---------------|------|--------|--------|------|--------|-----|--------|-------|-----------|------------|----------|
| **Vector CRUD** (insert, upsert, delete, get) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Batch Operations** (batch_insert, batch_upsert) | ✅ | ✅ | ✅ | ⚠️ | ⚠️ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Streaming Ingestion** (enableStreaming / stream_insert) | ✅ | ✅ | ✅ | ❌ | ✅ | ⚠️ | ✅ | ✅ | ⚠️ | ⚠️ | ⚠️ |
| **Vector Search** (k-NN, filtered, batch) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Multi-Query Fusion** (RRF) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⚠️ |
| **Multi-Query Fusion** (RSF / Weighted) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⚠️ |
| **Hybrid Search** (dense+sparse, dense+text) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⚠️ |
| **Text Search BM25** | ✅ | ✅ | ✅ | ⚠️ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⚠️ |
| **Sparse Vector Search** (sparse index) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Sparse Vector Search** (named indexes) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⚠️ | ⚠️ | ✅ |
| **Graph Operations** (nodes, edges, traversal) | ✅ | ✅ | ✅ | ⚠️ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | N/A |
| **Cross-Collection MATCH** (`@collection`) | ✅ | ✅ | ⚠️ | ✅ | ❌ | ✅ | ⚠️ | ❌ | ❌ | ❌ | ❌ |
| **VelesQL** (parser + executor) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⚠️ | ⚠️ | ⚠️ |
| **Collection Types** (Vector) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Collection Types** (Graph) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | N/A |
| **Collection Types** (Metadata) | ✅ | ✅ | ✅ | ⚠️ | ✅ | ✅ | ✅ | ✅ | ⚠️ | ⚠️ | ⚠️ |
| **Property Indexes** (secondary, trigram) | ✅ | ✅ | ✅ | ❌ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ⚠️ |
| **Quantization** (SQ8 / Binary / PQ) | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Quantization** (RaBitQ) | ⚠️ | ⚠️ | ⚠️ | ⚠️ | ⚠️ | ⚠️ | ⚠️ | ⚠️ | ⚠️ | ⚠️ | ⚠️ |
| **Agent Memory** (semantic, episodic, procedural) | ✅ | ⚠️ | ✅ | ⚠️ | ⚠️ | N/A | ✅ | ✅ | ⚠️ | ⚠️ | N/A |
| **Persistence** (WAL / mmap) | ✅ | ✅ | ✅ | ❌ | ✅ | N/A | N/A | N/A | N/A | N/A | N/A |
| **GPU Acceleration** (wgpu) | ✅ | ✅ | ✅ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ |

### Notes

- **Cross-Collection MATCH**: Core and Server support `@collection` annotation on MATCH node patterns: an annotated node carries the annotated collection's properties in WHERE, ORDER BY, RETURN and inline pattern properties, read during the walk (`match_exec/sources.rs`), on `/query` and on `/collections/{name}/match` alike (`Database::match_query`). Python bindings support via `_collection` param. CLI supports via `\use`. Mobile reaches it through `execute_query` (full VelesQL pass-through, `crates/velesdb-mobile/src/lib.rs:342`). WASM runs the same MATCH semantics (`crates/velesdb-wasm/src/velesql_match.rs`, `velesql_match_sources.rs`): target from `_collection`, `@collection` properties seen by WHERE, the pattern, ORDER BY and RETURN, a missing annotation refused; the MATCH conformance cases run one query text on both engines. Tauri and integrations do not yet expose this feature.
- **Batch Operations**: WASM and Mobile use streaming chunked inserts instead of single-call bulk to stay within memory constraints. WASM additionally exposes a single-call raw-bulk path via `VectorStore.insertBatchRaw` (see the Raw-Bulk Insert note).
- **Streaming Ingestion** (2026-07-23): Core, Server (`POST /collections/{name}/stream/enable` + `/stream/insert`), Python, Tauri, Mobile (`enableStreaming()` / `streamInsert()` on its own tokio streaming runtime), and the TS SDK (`enableStreaming()` / `streamInsert()`, REST backend) support the bounded ingestion channel. The CLI reaches it ⚠️ via the embedded core path with no dedicated REPL command. WASM throws `NOT_SUPPORTED` (no persistence layer). LangChain and LlamaIndex expose streaming via `stream_insert()`/`add_texts_streaming()`/`add_streaming()`, and Haystack via `VelesDBDocumentStore.stream_insert()`/`write_documents_streaming()` (issue #1548); all forward to `collection.stream_insert`. Each store has the prerequisite as a public method, `enable_streaming(config=None)` (one implementation, `velesdb_common.collection_admin`), covered against the real binding.
- **Raw-Bulk Insert** (2026-06-14): the zero-copy raw-bulk path is now exposed by Core (`upsert_bulk_from_raw`), Server (`POST /collections/{name}/points/raw`, VRB1 binary), the TS SDK (`upsertBatchRaw`), WASM (`VectorStore.insertBatchRaw(ids, vectors, dim)`, writing into its in-memory buffer), and the CLI (`velesdb data import <file.bin>`, VRB1 binary). Mobile remains a follow-up. All surfaces share the one `velesdb_core::wire::vrb1` codec.
- **Multi-Query Fusion (RSF/Weighted)** (2026-06-14, completed 2026-11-16): WASM's multi-query `fuse_results` delegates **every** strategy (`average`, `maximum`, `weighted`, `rrf`, `weighted_rrf`, `relative_score`) to the canonical `velesdb_core::FusionStrategy::fuse`, so the browser engine reproduces core's ranking 1:1 (`crates/velesdb-wasm/src/fusion.rs`; equivalence pinned by `test_fuse_results_matches_core_ordering` and `test_rsf_is_cores_relative_score_for_every_branch_count`). `relative_score` / `rsf` was the last WASM-local one (D005): core's `RelativeScore` dropped every branch past the second, while WASM averaged each document over the branches it appeared in. Core now fuses every branch — dense and sparse weights for two, `1/N` each beyond (unequal weights over 3+ branches are refused), a document absent from a branch getting 0 from it — and WASM runs it. (This is the multi-query fusion entry point; the VelesQL `USING FUSION (...)` clause executor in `velesql_fusion.rs` already builds every strategy — including RSF — directly from `velesdb_core::fusion::FusionStrategy`.) LangChain and LlamaIndex expose RSF/Weighted through `multi_query_search(fusion=...)`, which delegates to the shared `velesdb_common.fusion.build_fusion_strategy` (builds `weighted()` and `relative_score()`). Haystack reaches RSF/Weighted/RRF/etc. fusion via its own `VelesDBDocumentStore.embedding_retrieval(fusion=..., fusion_params=...)`, which delegates to `velesdb_common.fusion.build_fusion_strategy` and `Collection.multi_query_search`.
- **Sparse Vector Search (named indexes) — LangChain/LlamaIndex**: ⚠️ query-side only. Both integrations forward a `sparse_index_name` argument to the underlying `collection.search`/`hybrid_search`, so an existing named sparse index can be *queried*. Named sparse indexes are also created on the upsert/write path: passing a named mapping such as `{"bge_m3": {0: 1.5}}` to `add_texts`/`add`/`add_bulk` (LC/LI) or `write_documents` (Haystack) creates the named index, validated by `velesdb_common.security.validate_named_sparse_vector`.
- **LangGraph integration** (2026-07-23, updated #1546): `integrations/langgraph` ships ten memory tools via `make_memory_tools` — `remember` (with `links`/`metadata`/`ttl_seconds`), `recall`, `recall_where`, `recall_fused` (incl. `date_field=` dated timelines), `relate`, `forget`, `feedback`, `why`, and `save_working_context`/`load_working_context`. That is not the whole wedge: `entity`, `unrelate`, and the context-compiler tools are not exposed (see the memory-surface gap block below). It is deliberately narrow — no vector-store surface — and is not yet a column in the matrices above. Remaining gap: `list_working_contexts` is not exposed by the LangGraph toolkit, though the `velesdb` Python binding (`MemoryService.list_working_contexts`) does have it since 0.11.x — `load_working_context`'s `other_sessions` now covers the typo-recovery case the listing was mainly wanted for. The package declares the floor of every Python integration, `velesdb>=8.2.0`, and each of the ten tools works on it: `feedback`, `save_working_context`, `load_working_context` (the envelope) and the `_veles_date` auto-stamp below are all in that release (see the integration's README "Compatibility" section).
- **Auto `_veles_date` stamp (introduced in velesdb-memory 0.11.0)**: every `remember` now auto-stamps a reserved `_veles_date` metadata field (`YYYYMMDD`, caller-set value never overwritten), making `recall_fused(date_field=…)` work with zero setup. Surfaced by delegation in Python (`tests/test_memory_service.py` asserts the stamp) and Node (`recallFusedDated`). **WASM is read-side only**: no clock exists on `wasm32-unknown-unknown`, so the WASM write path never stamps `_veles_date` (`MemoryService::remember_with_ttl`'s contract) — `recallFusedDated` exists there, but zero-setup dating does not; a caller must set `_veles_date` explicitly for the timeline to fill. The TS SDK (which wraps WASM) types and documents the `_veles_date` key (`sdks/typescript/src/memory.ts`, `MemoryMetadata._veles_date`) and ships `recallFusedDated`, under the same explicit-stamp caveat. LangGraph now exposes `recall_where`/`recall_fused(date_field=…)` to reach it too (see above), pending a `velesdb` release past 3.12.0.
- **`_veles_date` from LangGraph needs no further release**: the one the entry above waits for is published. The floor the package declares, `velesdb>=8.2.0`, stamps `_veles_date`, so `recall_fused(date_field=…)` works on every install it accepts.
- **`load_working_context` returns an ENVELOPE on every surface since velesdb-memory 0.12.0**: `{found, working, other_sessions}` — the MCP tool, the Node, Python and WASM bindings, and the TS SDK. **Breaking** for the three bindings and the SDK, which until 0.12.0 returned the bare working context (or `null`/`None`): read `.working` for that value. The bare form could not express the difference between "nothing was ever saved" and "a typo in `session` missed a session that exists" — `other_sessions` names the near-misses, and is filled in on a hit too, since a typo landing on another REAL session is the case a caller can least detect. Shape parity is now enforced, not just method-name parity: `crates/velesdb-memory/tests/binding_parity_bdd.rs` reads each tool's `output_schema` root keys off the LIVE server and requires every binding to relay them or declare the divergence. Three pre-existing divergences it surfaced were declared there as known gaps (six entries, since two of them spanned more than one binding): all three bindings dropped `entity.relations_in` (added server-side by #1681), the Node binding's `CompiledContextJs` dropped `compile_context.warnings`, and both the Node and Python bindings dropped `remember_extracted.skipped_over_cap`. **All six are closed** (#1690, #1691, #1692); `SHAPE_DIVERGENCES` now holds deliberate unwraps only.
- **The TypeScript SDK is inside a guard's perimeter (#1721)**: it had never been in one, and shipped 17 of the 19 methods the WASM binding exposed for its whole life — `entity` and `unrelate` were simply absent. It is checked as a SECOND LINK rather than as a fourth binding: the SDK wraps the WASM bundle and can never publish more than it does, so the invariant is "the SDK relays every tool that reaches WASM", composed with the existing "WASM relays every tool the server advertises". Framing it as a fourth binding would have duplicated WASM's `feedback` exemption into a second list — and a decision recorded twice is a decision that will drift. The reader is a small TypeScript-aware scan in the same file, because the tool list comes from a REAL running MCP server; a check living in the SDK's own test suite would have had to hard-code that list, which is the very defect #1721 reports.
- **Hybrid Search (dense + sparse) — one fusion in core** (2026-10-29): `VectorCollection::hybrid_sparse_search` / `hybrid_sparse_search_filtered`, the entry point the server, CLI, Python, mobile and Tauri call, carried its own copy of the dense + sparse fusion without the #2102 score-direction alignment, so on a Euclidean or Hamming collection a score-level strategy ranked the farthest dense point first. It now delegates to `Collection::hybrid_sparse_search_inner`, the body the VelesQL `NEAR ... AND SPARSE_NEAR ...` path fuses through. On every one of those surfaces a dense vector of the wrong dimension fails with `DimensionMismatch` (VELES-004) and an unknown sparse index with `Sparse index '...' not found` (VELES-009), as the sparse-only search already did; both used to degrade to the other branch. WASM's in-memory `hybrid_search_fuse` is a separate path and unchanged.
- **VelesQL `NEAR` under `OR`** (2026-10-29): core and WASM agree. `vector NEAR $v OR <metadata>` returns the NEAR ranking with NEAR scores and reads the rest of the WHERE with the NEAR leaf as TRUE — what the WASM executor already did, and what core's WHERE evaluator says. Core used to drop the NEAR hits. Executor fixture cases X021–X022 run on core, CLI and WASM.
- **`NEAR_FUSED ... USING FUSION 'weighted'|'rsf'`** (closed 2026-11-16, #2803): refused with `V012` on both engines. WASM runs core's `QueryValidator` before executing (`crates/velesdb-wasm/src/velesql_exec.rs`) and fuses the accepted strategies through `FusionConfig::near_fused_strategy` (`velesql_fused.rs`); `fusion_cases` and `rejected_cases` in `conformance/velesql_executor_cases.json` pin both.
- **Text Search BM25 (WASM)** (2026-11-08, #2681): ⚠️ substring match, not BM25. `VectorStore.textSearch` runs a case-insensitive substring scan over payload text and returns `score: null` (`crates/velesdb-wasm/src/text_search.rs`, `vector_store.rs`) — it selects documents without ranking them, where core runs a real BM25 index. The ranking divergence this creates on the hybrid path is pinned as expected divergence F003 in `conformance/search_fidelity_cases.json`. Mobile delegates to core BM25 and stays ✅; shipping a real BM25 index to the WASM store remains a product decision.
- **Graph Operations (WASM)**: ⚠️ node/edge CRUD, traversal and `MATCH` run in the page; a `MATCH` pattern of any fixed length runs with core's semantics (`match_cases` in `conformance/velesql_executor_cases.json`), but multi-pattern `MATCH` and variable-length relationships (`[*1..3]`) are refused by name. Edges live in a graph store beside the collection rather than on it (documented divergence D004, storage only: the same query text returns the same rows). The full shape list is in [VelesQL in the browser](../guides/WASM_VELESQL.md#parity-with-core-family-by-family).
- **VelesQL (LangChain/LlamaIndex/Haystack)**: Pass-through to Python bindings works for simple queries; full parser integration is not surfaced in the integration API.
- **Haystack DocumentStore protocol limits**: The Haystack 2.x `DocumentStore` ABC exposes `write_documents`, `filter_documents`, `embedding_retrieval`, `count_documents`, and `delete_documents`. Dense retrieval in pipelines ships as the dedicated `VelesDBEmbeddingRetriever` component (`integrations/haystack/src/haystack_velesdb/retriever.py`), sparse retrieval as `VelesDBSparseEmbeddingRetriever` and dense + sparse (engine-fused) as `VelesDBHybridRetriever`, over the store's `sparse_embedding_retrieval` / `hybrid_retrieval` (both read the default or a named sparse index); a document's `sparse_embedding` is written to the sparse index. Hybrid search stays ⚠️ for dense + text: a BM25 retriever component remains a follow-up. Graph collections and agent memory are intentionally `N/A` because they have no idiomatic mapping in Haystack's protocol and are reachable through the raw `velesdb` Python wrapper if needed.
- **Collection Types (Metadata)**: WASM and integration SDKs expose metadata collections with reduced column-type support.
- **Property Indexes (WASM)**: Disabled by design — no persistence layer means indexes cannot survive page reloads.
- **Quantization (RaBitQ)**: Experimental across all surfaces; API is unstable.
- **Agent Memory (Server)**: ⚠️ — durable point TTL **is** exposed over REST
  (`PATCH /collections/{name}/points/{id}/ttl`, persisted as
  `_veles_expires_at` and enforced on every read surface — search/get/scroll/
  query/MATCH), and relation edges are managed via
  `POST /collections/{name}/relations`, `DELETE .../relations/{edge_id}`, and
  `GET .../points/{id}/relations`. Still embedded-only: temporal/confidence-only
  queries, reinforcement, and snapshots.
  Per-binding parity for the relation + durable-TTL surface:

  | Operation | REST | TS SDK (REST backend) | TS SDK (WASM backend) | Python |
  |---|---|---|---|---|
  | `relate()` (create edge) | ✅ `POST .../relations` | ✅ `client.relate()` | ❌ (`wasmRelate` throws `NOT_SUPPORTED` — REST backend only) | ❌ (use `GraphCollection.add_edge` or the core API) |
  | `unrelate()` (delete edge) | ✅ `DELETE .../relations/{edge_id}` | ✅ `client.unrelate()` | ❌ (throws `NOT_SUPPORTED`) | ❌ |
  | `getRelations()` (list outgoing) | ✅ `GET .../points/{id}/relations` | ✅ `client.getRelations()` | ❌ (throws `NOT_SUPPORTED`) | ❌ |
  | Durable TTL set/refresh | ✅ `PATCH .../points/{id}/ttl` | ✅ `client.setTtlDurable()` | ❌ (throws `NOT_SUPPORTED`) | ✅ `set_semantic/episodic/procedural_ttl_durable`, `store_with_ttl`, `record_with_ttl`, `learn_with_ttl` |
  | Temporal recall facades | n/a (use `/query`) | ✅ `recallRecent` / `recallOlderThan` | ❌ (throws `NOT_SUPPORTED`) | ✅ `episodic.recent` / `episodic.older_than` |
- **Agent Memory (WASM / Mobile)**: WASM now ships the high-level `MemoryService` wedge (remember — incl. per-fact `ttlSeconds` — /recall/recallWhere/recallFused/relate/unrelate/forget/entity/why/rememberExtracted; in-memory only, no persistence under WASM, #1310) alongside the primitive `SemanticMemory`. `rememberExtracted` on WASM (and on the TS SDK wrapping it) runs the deterministic, network-free `outline` extractor ONLY — a generative backend (`"ollama"`) is refused by name rather than silently substituted, because it would put a network call in the bundle (`crates/velesdb-wasm/src/memory_service.rs`, `sdks/typescript/src/memory.ts` `rememberExtracted`). `feedback` remains deliberately absent on WASM (it sits behind the `persistence` feature; a durable learned confidence is meaningless for a store that disappears on page reload). Mobile remains ⚠️ semantic-only (`VelesSemanticMemory`). Episodic/procedural memory, the standalone TTL setters (`setTtlDurable`-style), and snapshots are not exposed on these bindings.
- **Agent Memory — search quality per call (velesdb-core 8.2.0)**: `SemanticMemory::query_with_quality`, `query_filtered_with_quality` and `query_excluding_with_quality` run one semantic search at an explicit `SearchQuality`; `query`, `query_filtered` and `query_excluding` keep the collection's runtime quality. Usage: [AGENT_MEMORY.md](../guides/AGENT_MEMORY.md#semantic-search-at-an-explicit-quality). Where the choice reaches a caller:

  | Surface | Per-call quality | Per-store quality |
  |---|---|---|
  | Core (`SemanticMemory`) | ✅ the three `*_with_quality` methods | n/a |
  | `velesdb-memory` MCP server | n/a | ✅ `VELESDB_MEMORY_SEARCH_QUALITY` / `[search] quality` ([MCP_SERVER_SETUP.md](../guides/MCP_SERVER_SETUP.md#recall-quality)) |
  | Python `MemoryService` | n/a | ✅ `MemoryService(path, ..., search_quality=...)` |
  | Node `MemoryService` | n/a | ✅ `searchQuality` |
  | Python `AgentMemory.semantic` | ✅ `query(embedding, top_k, quality=...)` → `query_with_quality` | n/a |
  | Tauri plugin | ✅ `semantic_query`'s optional `quality` → `query_with_quality` | n/a |
  | Mobile `VelesSemanticMemory` | ✅ `query_with_quality(embedding, top_k, SearchQuality)` through the collection's gated `search_with_quality` | n/a |
  | WASM / TS SDK `MemoryService` | N/A — brute-force search, no HNSW (see `SearchQuality` below) | N/A |

  Every string setting and argument is parsed with `velesdb_core::api_types::parse_search_mode`, so the accepted forms (`custom:<ef>` and `adaptive:<min_ef>:<max_ef>` included) and the refusal of an unknown one are the same everywhere; mobile takes its typed `SearchQuality` enum, checked against the same ef range by `api_types::validate_ef_search`. Mobile is the one surface not served by `SemanticMemory::query_with_quality`: that method reads the collection leaf directly, and every mobile read goes through the observer read gate (`Database::gated_search`, #1392), so the mobile memory keeps its gated collection search and only gains the quality. The filtered and excluding `*_with_quality` variants are Rust-only. `recall_where` / column-predicate recall runs its own search path and is not affected.
- **Auto-extraction (text → graph)**: lives in the high-level `velesdb-memory` **MCP server**, not in this core-feature matrix. `MemoryService::remember_extracted` (and the `remember_extracted` MCP tool) run an `Extractor` over raw text and auto-wire the fact↔topic graph; MCP accepts the backend per call, with the daemon's configured backend as the default and `outline` always available. The reusable core primitive it builds on is `SemanticMemory::query_excluding` (negative-filter vector search, used to keep internal entity hubs out of recall/why). The MCP `recall`/`why` tools inherit hub-exclusion transparently. The high-level `MemoryService` wedge (remember/recall/recall_where/relate/forget/why/remember_extracted) is now exposed beyond the MCP server in **Python** (`velesdb-python`, #1242), **Node.js** (`velesdb-node` / npm `@wiscale/velesdb-memory-node`, #1245), and the **TS/WASM SDK** (`MemoryService` over the in-browser backend, #1310 — `rememberExtracted` included there via the deterministic `outline` extractor only; a generative backend is refused, see the Agent Memory (WASM / Mobile) note).
- **Node binding parity with the MCP memory surface** (2026-11 audit): `velesdb-node` now exposes the anchored API (`remember(anchors, anchorRoot)` / `recall(anchorRoot)`, per-hit `freshness` verdicts), `path` fragments in `compileContext`/`compileTranscript`/`explainCompilation`, and the per-call `openai` extractor in `rememberExtracted` (plus `VELESDB_MEMORY_EXTRACTOR` as the default backend name). All file reads are gated on `VELESDB_MEMORY_INGEST_ROOTS`, read once at `open`, with containment enforced at the sink (`AnchorRoot` / `context::ingest`) — fail-closed with `[INVALID_INPUT]` when unset, exactly like the MCP server.
- **Persistence (WASM)**: Disabled by design — `persistence` feature flag is excluded for `wasm32-unknown-unknown` targets.
- **GPU**: Requires `gpu` feature flag; only available in crates that link `wgpu` (core, server, Python bindings). The Node binding reaches it through an opt-in passthrough (`velesdb-node` → `velesdb-memory/gpu` → `velesdb-core/gpu`, #1965) — its license boundary forbids a direct `velesdb-core` edge.

## Feature Execution Parity (Core Runtime)

| Feature | Parser | Executor | Status |
|---------|--------|----------|--------|
| `SELECT ... FROM ... WHERE ...` | yes | yes | stable |
| `MATCH (...) RETURN ...` | yes | yes | stable |
| `MATCH` via `/query` with `collection` | yes | yes | stable |
| `JOIN ... ON` | yes | yes | stable |
| `JOIN ... USING (...)` | yes | yes (single-column) | stable |
| `LEFT/RIGHT/FULL JOIN` | yes | yes | stable |
| `GROUP BY`, `HAVING` | yes | yes | stable |
| `UNION/INTERSECT/EXCEPT` | yes | yes | stable |

## Conformance Test Coverage

| Surface | Fixture | Test |
|---------|---------|------|
| Server REST contract | `conformance/velesql_contract_cases.json` | `crates/velesdb-server/tests/velesql_conformance_tests.rs` |
| TypeScript SDK contract mapping | `conformance/velesql_contract_cases.json` | `sdks/typescript/tests/velesql-contract-fixtures.test.ts` |
| Core executor (rows/counts/ordering) | `conformance/velesql_executor_cases.json` | `crates/velesdb-core/tests/velesql_executor_conformance.rs` |
| CLI executor (rows/counts/ordering) | `conformance/velesql_executor_cases.json` | `crates/velesdb-cli/tests/velesql_executor_conformance.rs` |
| WASM executor (rows/counts/ordering) | `conformance/velesql_executor_cases.json` | `crates/velesdb-wasm/src/velesql_executor_conformance_tests.rs` |
| Core parser | `conformance/velesql_parser_cases.json` | `crates/velesdb-core/tests/velesql_parser_conformance.rs` |
| CLI parser | `conformance/velesql_parser_cases.json` | `crates/velesdb-cli/tests/velesql_parser_conformance.rs` |
| WASM parser | `conformance/velesql_parser_cases.json` | `crates/velesdb-wasm/tests/velesql_parser_conformance.rs` |

The executor fixture (added 2026-06-14, extended 2026-06-20) asserts the exact
result set (ids, count, ordering) each executor produces for a fixed dataset. As
of 2026-06-20 the **WASM and CLI executors are fixture-checked against the same
goldens too** — the CLI drives the real binary end-to-end and WASM runs its own
SELECT/ORDER BY pipeline — so a result-shape divergence on those surfaces fails
CI rather than going unnoticed. Coverage includes scalar WHERE filters, single-
and multi-column ORDER BY, the ascending-id tie-break, and bounded top-k
(`ORDER BY ... LIMIT k`); see
[KNOWN_LIMITATIONS #13](./KNOWN_LIMITATIONS.md#13-velesql-executor-conformance-core-wasm-cli)
(resolved).

Since fixture v2.1.0 (2026-10-29) the core and WASM halves also cover the
statement families the WASM executor implements on its own rather than through
core: NEAR ranking, hybrid NEAR + metadata and `similarity()` thresholds, with
each row's score (`near_cases`); `NEAR_FUSED` rrf/average/maximum
(`fusion_cases`); queries both engines must refuse (`rejected_cases`);
UPDATE/DELETE followed by a SELECT (`dml_cases`); DISTINCT and named-column
projection (`projection_cases`). LIKE, ILIKE and OFFSET joined the scalar cases
the CLI runs as well. Growing the fixture surfaced three WASM defects, now
fixed: the executor did not run core's `QueryValidator` (it answered `USING
FUSION` over a single `NEAR`, and `NEAR_FUSED` weighted/rsf, which core
refuses), a `similarity()` threshold without `NEAR` came back unranked with
score 0.0, and `SELECT DISTINCT` ignored `ORDER BY` and the default `LIMIT`.
The accepted gaps that remain are the fixture's `documented_divergences`:
D004 (MATCH data model). D005 (multi-query rsf) was closed on 2026-11-16:
both engines run core's `RelativeScore` over every branch. D007 (core DELETE took
only id predicates) was closed on 2026-11-16: core's DELETE takes any
metadata WHERE, as WASM's does. D008 (core UPDATE may set
`vector`) was closed on 2026-11-16: WASM's UPDATE sets it too.
D003 (set-operation row order) was closed on 2026-11-15: both run
`velesql::execute_compound`. D009 (an unranked row scored 1.0 on core,
0.0 on WASM) was closed on 2026-11-15: both report
`velesql::METADATA_MATCH_SCORE`. D001 (unaliased aggregate key) was closed in 8.0.0: both name it
through `AggregateFunction::result_key`.

## Enum Propagation Matrix

Tracks whether core enums are fully propagated to each ecosystem component.

Legend: ✅ full (all variants) | N/A not applicable (brute-force only, no HNSW)

### DistanceMetric — 10/10 (100%)

All 5 variants (`Cosine`, `Euclidean`, `DotProduct`, `Hamming`, `Jaccard`) are supported in all 10 components (Haystack inherits via the Python binding pass-through).

| Component | Status |
|-----------|--------|
| Core | ✅ (source of truth) |
| Server | ✅ |
| Python | ✅ |
| WASM | ✅ |
| Mobile | ✅ |
| CLI | ✅ |
| TS SDK | ✅ |
| Tauri | ✅ |
| LangChain | ✅ |
| LlamaIndex | ✅ |
| Haystack | ✅ |

### StorageMode — 10/10 (100%)

All 5 variants (`Full`, `SQ8`, `Binary`, `ProductQuantization`, `RaBitQ`) are supported in all 10 components (Haystack inherits via the Python binding pass-through).

> **Documented divergence — the memory behaviour of `SQ8` and `RaBitQ` is not uniform across surfaces.** The API is: every component accepts and persists all 5 variants, which is what the 10/10 above measures. What differs is what the mode *does* to the resident set.
>
> Since #2112 those two modes keep their f32 vectors in a file-backed arena rather than an anonymous allocation, cutting anonymous RSS 61% at 100 000 × 768-d (see [QUANTIZATION.md](../guides/QUANTIZATION.md#measured-resident-set)). That arena is gated on the `persistence` feature and needs a writable collection directory. A native host that cannot host the arena file (read-only directory, no space) runs those modes with a heap arena and no resident-set saving, by design and with a `warn!`.
>
> **WASM: same mode name, same results, no memory saving.** The browser `VectorStore` does not use core's index: it searches by brute force. Every storage mode keeps the f32 vectors (4 bytes per dimension plus 8 per id, as `Full`) and scores them exactly, so each mode returns the same top-k and scores as a core collection created with it — core re-ranks its quantized modes with exact f32 and runs `Binary` as `Full`. `crates/velesdb-wasm/src/quantization_parity_tests.rs` pins this per mode and metric against a real core collection (CI's "WASM↔core quantization parity" step). This was not true until the change that introduced that test: the browser store kept only lossy codes (a per-vector SQ8 for `SQ8`/`ProductQuantization`/`RaBitQ`, sign bits decoded to 0/1 for `Binary`) and scored the reconstruction, so the same mode name ranked differently from core. Stores saved in that format (`VELS` v2) still load, as their reconstruction.
>
> One core-side split remains, and the browser follows core's exact side of it: once a `ProductQuantization` collection has trained its quantizer (128 inserts), core's default `search()` returns ADC-approximated scores over an oversampled candidate set, while `search_with_quality` returns exact f32 scores (`collection/search/vector.rs`). The browser store returns the exact scores in both entry points.
>
> Nothing to fix in the bindings: they pass the mode through and core decides. It is recorded here because "supported everywhere" is true of the surface and would be misread as true of the benefit.

| Component | Status |
|-----------|--------|
| Core | ✅ (source of truth) |
| Server | ✅ |
| Python | ✅ |
| WASM | ✅ |
| Mobile | ✅ |
| CLI | ✅ |
| TS SDK | ✅ |
| Tauri | ✅ |
| LangChain | ✅ |
| LlamaIndex | ✅ |
| Haystack | ✅ |

### FusionStrategy — 10/10 (100%)

All six strategies (`RRF`, `WeightedRRF`, `Weighted`, `Maximum`, `RSF`, `Average`) are reachable on every native surface (#2369): `weighted_rrf` joined core's name grammar with one weight per branch — `branch_weights` on `/search/multi`, `dense_w`/`sparse_w` on the hybrid `FusionRequest` and in `USING FUSION`, `FusionStrategy.weighted_rrf()` / `from_name`'s `weights` kwarg in Python, the `weights` argument of WASM's `multi_query_search`, `WeightedRrf { weights, k }` on mobile, a `weights`/`branchWeights` key in Tauri's `fusion_params`, `--branch-weights` on the CLI and `fusionParams.branchWeights` on the TS SDK. The three Python integrations name it too: their shared `velesdb_common.fusion.build_fusion_strategy` forwards the `weights` key through to `FusionStrategy.from_name` (LangChain/LlamaIndex via `multi_query_search(fusion=..., fusion_params={"weights": [...]})`; Haystack via `VelesDBDocumentStore.embedding_retrieval(fusion=..., fusion_params=...)`, which delegates to `velesdb_common.fusion.build_fusion_strategy` and `Collection.multi_query_search`).

| Component | Status |
|-----------|--------|
| Core | ✅ (source of truth) |
| Server | ✅ |
| Python | ✅ |
| WASM | ✅ |
| Mobile | ✅ |
| CLI | ✅ |
| TS SDK | ✅ |
| Tauri | ✅ |
| LangChain | ✅ |
| LlamaIndex | ✅ |
| Haystack | ✅ |

### SearchQuality — 9/10

3 HNSW presets (`Fast`, `Balanced`, `Accurate`); `Perfect`, an exhaustive scan that leaves the graph and is capped by `limits.max_perfect_mode_vectors`; plus `Custom(usize)`, `Adaptive` and `AutoTune`. WASM uses brute-force search (no HNSW), so `SearchQuality` is not applicable there; Mobile and Tauri are HNSW-backed via core defaults and expose the presets (`crates/velesdb-mobile/src/types.rs` `SearchQuality`, `crates/tauri-plugin-velesdb/src/helpers.rs` `parse_search_quality`).

| Component | Status | Notes |
|-----------|--------|-------|
| Core | ✅ (source of truth) | |
| Server | ✅ | |
| Python | ✅ | |
| WASM | N/A | Brute-force only, no HNSW index; the mode string is still validated by core's `parse_search_mode` |
| Mobile | ✅ | `SearchQuality` enum mapped to core (`search_with_quality`) |
| CLI | ✅ | |
| TS SDK | ✅ | |
| Tauri | ✅ | `search_quality` param + `hnsw_m`/`hnsw_ef_construction` at creation |
| LangChain | ✅ | |
| LlamaIndex | ✅ | |
| Haystack | ✅ | |

### CollectionType — 9/10

3 types (`Vector`, `MetadataOnly`, `Graph`). All native crates expose graph
collection creation; only Haystack is limited by its DocumentStore protocol.

| Component | Status | Notes |
|-----------|--------|-------|
| Core | ✅ (source of truth) | |
| Server | ✅ | |
| Python | ✅ | |
| WASM | ✅ | |
| Mobile | ✅ | `create_graph_collection` / `create_graph_collection_with_embeddings` exposed via `#[uniffi::export]`; `get_graph_store` hands back the collection's graph as a `MobileGraphStore` |
| CLI | ✅ | |
| TS SDK | ✅ | |
| Tauri | ✅ | |
| LangChain | ✅ | |
| LlamaIndex | ✅ | |
| Haystack | ⚠️ 1/3 | `Vector` only — `Graph` and `MetadataOnly` have no idiomatic mapping in the Haystack DocumentStore protocol |

### Propagation Summary

| Enum | Coverage | Status |
|------|----------|--------|
| `DistanceMetric` | 10/10 | 100% |
| `StorageMode` | 10/10 | 100% |
| `FusionStrategy` | 10/10 | 100% |
| `SearchQuality` | 9/10 | N/A for WASM only (brute-force, no HNSW) |
| `CollectionType` | 9/10 | Haystack `Vector` only by protocol; all native crates full |

---

## Recently Landed (2026-10-29)

- **Agent-memory semantic search takes a quality per call in Python, Tauri and mobile.** See the "search quality per call" matrix above: Python `memory.semantic.query(..., quality=...)` and the Tauri `semantic_query` `quality` field parse with core's `parse_search_mode` and call `SemanticMemory::query_with_quality`; mobile adds `VelesSemanticMemory::query_with_quality` over its gated collection search.
- **Python's `GraphStore.traverse_dfs` is core's DFS.** Core gains `collection::graph::dfs_traverse(&EdgeStore, source, &TraversalConfig)`, the loop a collection's `traverse_dfs_config` now runs too (an equivalence test pins the two), and `crates/velesdb-python/src/graph_store.rs` drops its own `dfs_collect`, which emitted one result per edge (a node reached by two edges twice) in an order of its own. Its BFS already delegated to `bfs_stream`; both now share one result mapping. `velesdb-wasm`'s `GraphStore` runs the same depth-first walk (`graph_walk::ShortestDepthFirst`, which needs no `persistence`) and still carries its own breadth-first one.

- **The Python integrations call core instead of copying it.** `velesdb-python` now exposes `velesdb.hash_id` (`velesdb_core::hash_id`), `velesdb.metric_higher_is_better` (`DistanceMetric::higher_is_better`) and `velesdb.validate_search_quality` (`api_types::parse_search_mode`). The MIT `velesdb_common` package dropped its FNV-1a copy (`stable_hash_id(algorithm="fnv1a")` delegates, and raises `ImportError` on a wheel older than 8.0.0) and its search-quality grammar (it delegates and wraps core's `ValueError` as `SecurityError`; an older wheel leaves the check to search time). The SHA-256 default of `stable_hash_id` and its documented divergence from core ([KNOWN_LIMITATIONS #12](./KNOWN_LIMITATIONS.md#12-string--u64-point-id-hashing-differs-across-components)) are unchanged.
- **LlamaIndex score direction fixed for Jaccard.** `VelesDBVectorStore` treated Jaccard, a similarity in core, as a distance and inverted its ranking through `1 / (1 + s)`. The direction now comes from the binding via `velesdb_common.scores.score_to_similarity` (offline fallback pinned to the binding by a drift test), with an end-to-end regression test on a real Jaccard collection. LangChain's threshold followed in the next entry.
- **Score direction holds on every integration search path.** Core states the direction of fused scores (`FusionStrategy::fused_direction`, Python `FusionStrategy.fused_higher_is_better`): RRF and relative-score scores are higher-is-better under every metric, average/maximum/weighted keep the metric's units. LlamaIndex stopped mapping RRF/RSF fusion, `hybrid_query`, `text_query`, dense + sparse and CONTAINS_TEXT scores through `1 / (1 + s)` on `euclidean`/`hamming`, which ranked the best fused match least similar; only raw single-metric scores and score-space fusions of a distance are mapped. LangChain's `similarity_search_with_relevance_scores` returns higher-is-closer relevance under every metric (a distance becomes `1 / (1 + d)`), so `score_threshold`, the `similarity_score_threshold` retriever and `GraphRetriever.score_threshold` keep the closest documents instead of the farthest. Both read the direction from the binding through `velesdb_common.scores`, with a literal fallback pinned by drift tests for a wheel older than 8.0.0. Haystack's `Document.score` follows the same rule under `scale_score=True`, and LangChain's async relevance path runs the sync one. A dense + sparse search with an empty branch is fused too, so its scores always have the stated direction. Open: LlamaIndex `velesql()` reads every score in the metric's direction, so on a distance collection a `USING FUSION`/`NEAR_FUSED` statement's fused score, a text `MATCH` score and the `1.0` a non-`NEAR` `SELECT` row carries are all mapped like a `NEAR` distance; core exposes no per-statement score direction to tell them apart.
- **The TypeScript SDK's WASM allowlist lists every storage mode.** `WASM_CAPABILITIES.storageModes` now includes `pq` and `rabitq`, which velesdb-wasm keeps as f32 and answers with core's results like the other modes; they were refused with `NOT_SUPPORTED` while the browser stored them as SQ8.
- **`SearchConfigOptions.default_mode` maps through core's serde names** instead of a hand-written table in `crates/velesdb-python/src/options/search.rs`, so a `SearchMode` variant core adds is accepted from Python as it is from a `[search]` TOML section.
- **Fusion strategy names are single-sourced in core.** `velesdb_core::FusionStrategy::from_name(name, FusionParams)` is the one reading of `rrf`, `average`/`avg`, `maximum`/`max`, `weighted`, `relative_score`/`rsf` (case-insensitive), with core's defaults (`DEFAULT_RRF_K`, `DEFAULT_WEIGHTED_*`, `DEFAULT_RELATIVE_SCORE_*`) and the validating constructors. The server (`/search/multi` and the hybrid `fusion` object), the CLI (`multi-search` and the REPL's `.hybrid-sparse`), Tauri and WASM's `fuse_results` delegate to it; Python exposes it as `FusionStrategy.from_name`. This removed three drifts: the CLI's `weighted` used the pre-#1545 0.5/0.3/0.2, the REPL was case-sensitive and refused `avg`, and Tauri refused `avg`/`max`. WASM's `rsf` aggregation, the last local one, now runs core's too (D005, 2026-11-16). Still on their own name tables, outside this change: the MIT `velesdb_common.fusion` builder and the TS SDK's `FUSION_STRATEGY_NAMES` (`sdks/typescript/src/backends/wasm-search.ts`).
- **`weighted_rrf` joined the grammar and every surface (#2369).** `FusionStrategy::from_name_with_weights(name, params, weights)` extends the same name table with the one parameter `FusionParams` cannot hold — `weighted_rrf`'s one weight per branch, refused as `FusionError::MissingWeights` when absent — so `WeightedRRF` is no longer reachable only from the Rust embedding API (the gap `docs/guides/CORE_SPARSE_AND_FUSION.md` measured in #2095). Every surface that reads strategy names went through the same call: REST `/search/multi` (`branch_weights`, arity-checked against the vector count), the hybrid `FusionRequest` (`dense_w`/`sparse_w`), VelesQL `USING FUSION (strategy='weighted_rrf')` (`dense_weight`/`sparse_weight`, 0.5/0.5, non-negative — the same math `weighted` computes), Python (`FusionStrategy.weighted_rrf`, `from_name`'s `weights` kwarg), WASM (`weights` reinterpreted per strategy name), mobile (`WeightedRrf { weights, k }` through a `TryFrom` that runs core's validating ctor), Tauri (`weights`/`branch_weights`/`branchWeights` in `fusion_params`), the CLI (`--branch-weights`) and the TS SDK (`fusionParams.branchWeights`, `FUSION_STRATEGY_NAMES` updated). The MIT `velesdb_common.fusion` builder forwards `weights` through `FusionStrategy.from_name` (#2633), so LangChain, LlamaIndex and Haystack name `weighted_rrf` like every other strategy.
- **WASM's search-mode grammar is core's.** `SearchQuality` and `api_types::parse_search_mode` no longer need `persistence`, so `velesdb-wasm` validates `search_with_quality` modes with core's parser. Its local copy in `parsing.rs` is gone, and an equivalence test pins the decision on a shared table.

## Recently Landed (2026-06-14)

- **WASM fusion delegates every strategy to core.** `average`/`maximum`/`weighted`/`rrf`/`relative_score` map onto `velesdb_core::FusionStrategy::fuse` (ranking identical to core, pinned by an equivalence test). See the RSF/Weighted note above.
- **(2026-10-29) Executor conformance covers the WASM executor's own modules.** Fixture v2.1.0 adds NEAR, `similarity()`, `NEAR_FUSED`, rejected, UPDATE/DELETE and DISTINCT/projection cases, run against core and WASM; the WASM executor now validates with core's `QueryValidator` and dedups through core's `velesql::distinct_evaluator`. See the Conformance Test Coverage section above.
- **Executor-level conformance now exists for core.** `conformance/velesql_executor_cases.json` + `crates/velesdb-core/tests/velesql_executor_conformance.rs` assert result rows/counts/ordering (not just that a query parses). Extended to the WASM and CLI executors on 2026-06-20 (action item 2 — now done).
- **Scalar `ORDER BY` + `LIMIT` correctness bug fixed.** A scalar (non-`similarity()`) `ORDER BY <col> ... LIMIT k` previously truncated to `k` in storage order *before* sorting; it now fetches the full matching set so the sort precedes truncation, restoring the [KNOWN_LIMITATIONS #9](./KNOWN_LIMITATIONS.md#9-bounded-query-result-materialization) bounded==unbounded guarantee. The `similarity()`-ordered HNSW fast path was untouched, so recall is unaffected. (Surfaced by the new executor conformance net above.)
- **Point-ID hashing single-sourced for Haystack.** The Haystack `DocumentStore` now imports the canonical `velesdb_common.ids.stable_hash_id` instead of a bit-identical forked copy (behaviour-preserving; removes a re-implemented hash from an MIT package). The intentional remaining divergence — `velesdb-migrate`'s distinct `stable_point_id` — is documented in [KNOWN_LIMITATIONS #12](./KNOWN_LIMITATIONS.md#12-string--u64-point-id-hashing-differs-across-components).
- **(2026-07-23) FNV-1a stable-hash dedup, plus an opt-in Python alignment path (#1542).** `velesdb-core` now exports a public `hash_id_bytes`; `velesdb-memory::id::stable_id[_bytes]` and `velesdb-migrate::pipeline::fnv1a64` delegate to it instead of each re-declaring the FNV-1a offset/prime constants — behaviour-preserving (golden-vector regression tests pin the pre-refactor output for ASCII and multi-byte UTF-8). This removes the duplication risk flagged by the parity audit but does **not** change the ecosystem-level divergence: `velesdb_common.ids.stable_hash_id`'s SHA-256 default is intentionally unchanged (flipping it would orphan every string ID already stored via LangChain/LlamaIndex/Haystack). It gains an opt-in `algorithm="fnv1a"` parameter, pure-Python and MIT-licensed, verified byte-for-byte against core's published golden vectors, for callers that need a Python-derived ID to agree with core/`velesdb-migrate`'s FNV-1a for the same string. `velesdb-migrate`'s numeric-preserve fast-path is now explicitly documented as a third, deliberately distinct semantics. Full contract in [KNOWN_LIMITATIONS #12](./KNOWN_LIMITATIONS.md#12-string--u64-point-id-hashing-differs-across-components).

## Remaining Gaps and Action Items

1. ✅ **Done (2026-06-24).** Explicit server-side assertions for the full REST `VelesqlErrorResponse` shape (`code`/`message`/`hint`/`details`) are now enforced in `crates/velesdb-server/tests/velesql_conformance_tests.rs` via the shared fixture. Cases C002 (`VELESQL_MISSING_COLLECTION`), C003 (`VELESQL_COLLECTION_NOT_FOUND`), and C007 (`VELESQL_AGGREGATION_ERROR`) each assert all four fields, pinning the complete error body contract for the `/query` and `/aggregate` semantic-error paths. Parse errors (`QueryErrorResponse`) retain their own parser-specific shape and are tested separately by C004/C013 (status code only, by design — the parser error format is defined at `E0XX` layer). (The CLI has no HTTP layer — it executes against embedded core — so this contract belongs exclusively to `velesdb-server`.)
2. ✅ **Done (2026-06-20).** The executor-level conformance net now covers **core, WASM, and CLI** — all three run `conformance/velesql_executor_cases.json`, including scalar WHERE filters, single- and multi-column ORDER BY, the ascending-id tie-break, and bounded top-k. See [KNOWN_LIMITATIONS #13](./KNOWN_LIMITATIONS.md#13-velesql-executor-conformance-core-wasm-cli) (resolved).
3. Keep docs, fixtures, and examples synchronized on every contract version change.
4. Promote RaBitQ from experimental to stable once the API is finalized.
5. ✅ **Done.** RSF/Weighted fusion is exposed in Haystack via
   `embedding_retrieval(fusion=...)` through `velesdb_common.fusion` (already
   exposed in LangChain and LlamaIndex via the shared `velesdb_common.fusion`
   module).
6. ✅ **Done.** Named-sparse-index *creation* is exposed on the upsert/write path
   of LangChain, LlamaIndex, and Haystack (query-side `sparse_index_name`
   targeting already works).
7. Propagate `@collection` cross-collection MATCH to WASM, Mobile, Tauri, LangChain, LlamaIndex, and Haystack.
8. Add cross-collection vector search (`similarity()` on `@collection`-annotated nodes).
9. **Memory-surface gaps (2026-08 audit).**
   - **Autograph exposure**: the decoupled autograph path
     (`MemoryService::spawn_autograph_worker`) is spawned only by the MCP
     server/daemon (`McpServer::new`); the Python, Node, and TS-SDK bindings
     expose no way to enable autograph at all — neither the inline mode nor
     the worker. Follow-up decision: expose it, or record the daemon-only
     scoping as deliberate.
   - **LangGraph toolkit omissions**: `make_memory_tools` exposes ten tools
     and deliberately omits `entity`, `unrelate`, and every context-compiler
     tool (plus `list_working_contexts`, tracked above). Presumed by-design
     toolkit scoping — to be confirmed and recorded, not inferred.
   - **Mobile**: `velesdb-mobile` ships only a thin semantic-memory slice
     (`VelesSemanticMemory`); its `MobileGraphStore` is a core graph
     collection (item 13), not a memory surface. No doc records whether full
     memory-wedge parity on mobile is wanted or declined. Open decision.
   - **REST relation/TTL divergences from the memory wedge**
     (documented pending a decision, not silently): REST `relate`
     (`POST /collections/{name}/relations`,
     `crates/velesdb-server/src/handlers/points/relations.rs:114`) is
     non-idempotent — a fresh auto-assigned edge id per POST, and no
     self-loop refusal — where the wedge derives the edge id from
     `(from, relation, to)` and refuses `from == to`; REST `unrelate`
     (`DELETE .../relations/{edge_id}`, `relations.rs:204`) answers 404 on an
     absent edge where the wedge replays safely with `found: false`; REST TTL
     (`PATCH .../points/{id}/ttl`, `relations.rs:290`) accepts
     `ttl_seconds: 0` as expire-now where the wedge refuses `Some(0)`
     (`ZeroTtl`).
10. **Read-path gate (observer) parity (audit F-5.4).** The 3.10.0 read-path gate — `velesdb_core::observer` + `database::gated_search` / `authorize_read` (scope AND-composed with the caller filter, fail-closed on non-filterable paths) — is wired into **`velesdb-server`** (search/match/graph handlers) and **`velesdb-python`** (`.search()` gating). `tauri-plugin-velesdb` ships a **notify-only** observer (no deny). **`velesdb-mobile`** now ships a deny-capable observer (`open_with_observer` + `MobileObserver`/`MobileAccessDecision`, `crates/velesdb-mobile/src/lib.rs:145`). **`velesdb-node`** (memory-only, out of scope by design) exposes **no** observer, so the gate is inactive there. **`velesdb-wasm`** has a deny-capable read gate of its own (`WasmObserver`, `crates/velesdb-wasm/src/observer.rs`) that only Rust can register — `WasmDatabase::register_observer` is not exported to JavaScript — so it is inactive for a JavaScript caller. This is a **parity gap, not a vulnerability**: the core contract is fail-open *only when no observer is registered* (no policy ⇒ no denial to enforce), so an ungated binding simply has no governance layer to bypass. Governance-sensitive deployments must use the server or Python surface. Exporting the WASM observer registration to JavaScript is a follow-up; node is intentionally excluded (it never touches the gated core `Collection`).
11. **Core documentation gaps (2026-10 parity audit).** ✅ **Documented (2026-10-29).** Core surfaces that had no usage documentation now have it, in the guide where a user of that surface looks:
    - [CORE_OPERATIONS_API.md](../guides/CORE_OPERATIONS_API.md) (new): the observer port (`open_with_observer`, the DDL / DML / read hooks, `AccessDecision` / `AccessScope` / `QueryAccessContext`), governed reads (`gated_search` with every `GatedRead` variant, `authorize_read`), guard-rails (`QueryLimits`, `Database::update_guardrails`, `CircuitBreaker`, `RateLimiter`), validation and stable ids (`validate_*`, `MAX_COLLECTION_NAME_LENGTH`, `MIN`/`MAX_DIMENSION`, `hash_id`, `hash_id_bytes`, `hash_edge_id`), index introspection (`list_indexes`, `indexes_memory_usage`, `order_by_index_advice`), `apply_advanced_config`, auto-reindex detection, the filter-strategy decision and planner, the standalone `ColumnStore` with its filters and TTLs, and the metrics types including `graph_metrics_prometheus` / `match_metrics_prometheus` and every retrieval metric.
    - [api-reference.md](./api-reference.md): every `/metrics` family the server writes, `velesdb_graph_*` and `velesdb_match_*` included; the `/search` request fields the table omitted (`mode`, `ef_search`, `timeout_ms`, the sparse and fusion fields) and what `/search/batch` does with them; the real `/guardrails` defaults, which the example misstated (`memory_limit_bytes` 1 GiB and `rate_limit_qps` 100, for 100 MiB and 100 000).
    - [CORE_COLLECTIONS_AND_METRICS.md](../guides/CORE_COLLECTIONS_AND_METRICS.md): `AnyCollection`'s shared operations and `is_*` / `as_*` / `into_*` access; [SEARCH_MODES.md](../guides/SEARCH_MODES.md): the `api_types` mode parser and ef bounds; [AGENT_MEMORY.md](../guides/AGENT_MEMORY.md): the `*_with_quality` searches, incoming and bounded relations, and relations on episodic and procedural memory; [CORE_API_MAP.md](../guides/CORE_API_MAP.md): the import paths of all of the above.

    Writing them down surfaced behaviour that did less than its name, since fixed in core (unreleased) and documented as fixed:
    - **Guard-rails reach every limit.** `Database::update_guardrails` (and `PUT /guardrails`, now `update_guardrails_with`) reconfigures each collection's `RateLimiter` and `CircuitBreaker` in place, and every collection created or opened afterwards starts from the updated limits; `Database::guardrail_limits` is the single source `GET /guardrails` reads. The server's own `AppState.query_limits` copy is gone. Python, Mobile and Tauri call the same `update_guardrails`, so they get the same reach with no binding change.
    - **Advanced config takes effect or says it will not yet.** `apply_advanced_config` installs a deferred indexer or an async index builder at once into a collection that runs none (`POST /collections` creates it with them); a change to a live one is persisted for the next open and named by the new `VectorCollection::pending_reopen` (`PendingReopen`). Python `Collection.pending_reopen()` and Mobile `pending_reopen()` relay it as field names. REST has no endpoint that changes these settings after creation, so it needs none.
    - **Every `/metrics` family is fed.** Core feeds `velesdb_limits_exceeded_total` (`QueryContext` checks), `velesdb_rate_limit_requests_total` (`RateLimiter::check`), `velesdb_cache_collision_fallback_total` (query-cache bucket collisions), `velesdb_match_guardrail_hits_total` and `velesdb_match_similarity_queries_total`, and `velesdb_match_latency_seconds` has `_sum` / `_count`; `Database::refresh_storage_gauges` sets `velesdb_documents_total` and `velesdb_index_size_bytes` at each scrape; the server counts `velesdb_active_connections` on both serving paths and `velesdb_queries_by_type{type="graph"}` on its traversal and `/match` handlers. The never-fed `velesdb_traversal_*` families are removed in favour of the per-collection `velesdb_graph_traversal*` core already feeds, and in 8.0.0 so is `velesdb_core::TraversalMetrics`, the never-fed type whose `export_prometheus` still wrote them.
    - **`list_indexes` reports real figures.** `memory_bytes` is each index's heap estimate, a secondary index is labelled `btree` (it was `hash`), range indexes report their cardinality, and `indexes_memory_usage` includes secondary indexes.
12. ✅ **Done (2026-10-29). Bindings carry core's error taxonomy and result
    kind instead of re-deriving them.** `tauri-plugin-velesdb` reports
    core's `VELES-###` code and `Error::is_recoverable` for every condition core
    codes, the ones the plugin detects itself included (`VELES-003`,
    `VELES-004`, `VELES-009`, `VELES-010`, `VELES-012` replace `NOT_FOUND`,
    `DIMENSION_MISMATCH`, `INVALID_CONFIG` and `SERIALIZATION_ERROR`;
    `crates/tauri-plugin-velesdb/src/error.rs`), with `TASK_JOIN` the one
    plugin-only code. `velesdb-mobile` maps a core error through core's code
    and recoverability on `execute_query`, `query`, `train_pq` and the sparse
    and multi-query leaves, which answered a codeless, always-recoverable
    `Database` error (`VelesError::from_core`, `crates/velesdb-mobile/src/types.rs`).
    Its typed `Collection` and `DimensionMismatch` variants carry the same
    `code` and `recoverable` as `Database`, read from core's error, and a
    collection of the wrong kind is coded as core's own lookups code it,
    `VELES-002` (`VelesError::wrong_collection_kind`).
    The statement result kind is single-sourced in core as
    `velesql::Query::result_kind`, which mobile and WASM both map from, so
    mobile's `SELECT EDGES` is `Rows`, as WASM's was. `velesdb-server` was
    checked and needed no change: its `VELES-004` and `VELES-027` literals
    match core's taxonomy (`VELES-027` covers a timeout through
    `GuardRailViolation::Timeout`).
13. ✅ **Done (2026-10-29) for mobile. Graph traversal is core's on mobile.**
    `velesdb-mobile` carried a second graph engine (`MobileGraphStore`: hash
    maps, its own BFS and DFS, a JSON `save`/`load`) whose multi-source BFS
    deduplicated by node where core deduplicates by path, and which accepted
    edges to unknown nodes. It is now a handle on a core `GraphCollection`
    obtained with `VelesDatabase::get_graph_store`: storage, BFS, DFS and
    multi-source BFS are core's, nodes carry core's `_labels` so VelesQL
    `MATCH` sees them, and every read passes the read gate as
    `GraphTraversal` (`crates/velesdb-mobile/src/graph.rs`;
    `traversals_are_cores` and `velesql_match_sees_store_nodes` in
    `graph_tests.rs` pin both). `import_snapshot` migrates a file the old
    `save` wrote. `remove_edge` returns whether it removed an edge and
    surfaces a refused write-ahead-log append as core's `VELES-006`, through
    the new `GraphCollection::try_remove_edge`; `clear` removes edges before
    nodes, as core's `TRUNCATE` does. Still forked: `velesdb-wasm` keeps its
    own `GraphStore` (`crates/velesdb-wasm/src/graph.rs`) because core's
    graph module is gated behind `persistence`, which wasm does not build.
    `velesdb-python`'s in-memory `GraphStore` is no longer forked: its BFS and,
    since #2549, its DFS run core's over a standalone `EdgeStore`
    (`bfs_stream` and the free `collection::graph::dfs_traverse`,
    `crates/velesdb-python/src/graph_store.rs`).
