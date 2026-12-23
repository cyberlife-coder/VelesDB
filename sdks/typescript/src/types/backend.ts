/**
 * VelesDB TypeScript SDK - Backend Interface
 *
 * The `IVelesDBBackend` interface that all backends must implement.
 * @packageDocumentation
 */

import type { FilterInput } from '../filter';
import type { CapabilityMap } from '../capabilities';
import type {
  CollectionConfig,
  Collection,
  VectorDocument,
  SparseVector,
  PqTrainOptions,
} from './core';
import type {
  SearchOptions,
  SearchResult,
  SearchIdResult,
  TextSearchResult,
  MultiQuerySearchOptions,
  SparseSearchNamedOptions,
  BatchSearchItem,
  HybridSearchOptions,
} from './search';
import type {
  GraphEdge,
  GraphNodeId,
  AddEdgeRequest,
  AddEdgesBatchResponse,
  GetEdgesOptions,
  TraverseRequest,
  TraverseParallelRequest,
  TraverseResponse,
  TraverseStreamEvent,
  StreamTraverseRequest,
  DegreeResponse,
  GraphCollectionConfig,
} from './graph';
import type {
  SemanticEntry,
  EpisodicEvent,
  ProceduralPattern,
  EpisodicRecord,
} from './agent';
import type {
  ScrollRequest,
  ScrollResponse,
  CollectionStatsResponse,
  CollectionConfigResponse,
  QueryApiResponse,
  ExplainResponse,
  CollectionSanityResponse,
} from './query';
import type {
  CreateIndexOptions,
  IndexInfo,
} from './index-types';
import type {
  RebuildIndexResponse,
  GuardRailsUpdateRequest,
  GuardRailsConfigResponse,
  ListNodesResponse,
  GetNodeEdgesOptions,
  NodePayloadResponse,
  GraphSearchRequest,
  GraphSearchResponse,
  MatchQueryOptions,
  MatchQueryResponse,
  AggregateQueryOptions,
  AggregateResponse,
  StreamUpsertResponse,
  StreamingConfig,
  HealthStatus,
  VacuumResult,
  CompactResult,
  ReorderResult,
  CollectionDiagnostics,
} from './endpoints';

/** Backend interface that all backends must implement */
export interface IVelesDBBackend {
  /** Initialize the backend */
  init(): Promise<void>;

  /** Check if backend is initialized */
  isInitialized(): boolean;

  /**
   * Return the static capability map for this backend.
   *
   * The map is frozen at backend construction -- it does NOT round-trip
   * to a live server. Use it to gracefully degrade UI / workflow when
   * a feature is not available instead of catching a runtime
   * `NOT_SUPPORTED` error after the fact.
   */
  capabilities(): Readonly<CapabilityMap>;

  /** Create a new collection */
  createCollection(name: string, config: CollectionConfig): Promise<void>;

  /** Delete a collection */
  deleteCollection(name: string): Promise<void>;

  /** Get collection info */
  getCollection(name: string): Promise<Collection | null>;

  /** List all collections */
  listCollections(): Promise<Collection[]>;

  /** Upsert (insert or replace) a single vector */
  upsert(collection: string, doc: VectorDocument): Promise<void>;

  /** Upsert (insert or replace) multiple vectors */
  upsertBatch(collection: string, docs: VectorDocument[]): Promise<void>;

  /**
   * Bulk upsert multiple vectors via the binary wire format (REST only).
   *
   * Encodes `(id, vector)` pairs into the deterministic VRB1 binary layout
   * and POSTs them as `application/octet-stream`, avoiding per-point JSON
   * overhead. Payloads are not carried on this path. Not supported by the
   * WASM backend.
   *
   * @returns the number of points the server reports as inserted.
   */
  upsertBatchRaw(collection: string, docs: VectorDocument[]): Promise<number>;

  /** Search for similar vectors */
  search(
    collection: string,
    query: number[] | Float32Array,
    options?: SearchOptions
  ): Promise<SearchResult[]>;

  /**
   * Delete a point by ID: `true` if it existed and was removed, `false` if no
   * point carried the id. A missing collection throws `CollectionNotFoundError`.
   */
  delete(collection: string, id: string | number): Promise<boolean>;

  /**
   * Delete points by ID in one request; returns how many were actually removed
   * (absent ids skipped, repeated ids counted once). A missing collection throws.
   */
  bulkDelete(collection: string, ids: Array<string | number>): Promise<number>;

  /** Get a vector by ID */
  get(collection: string, id: string | number): Promise<VectorDocument | null>;

  /** Search for multiple vectors in batch (each entry is a full SearchRequest) */
  searchBatch(
    collection: string,
    searches: BatchSearchItem[]
  ): Promise<SearchResult[][]>;

  /** Full-text search: BM25 on REST, unranked substring match on WASM */
  textSearch(
    collection: string,
    query: string,
    options?: { k?: number; filter?: FilterInput }
  ): Promise<TextSearchResult[]>;

  /** Hybrid search combining vector and text */
  hybridSearch(
    collection: string,
    vector: number[] | Float32Array,
    textQuery: string,
    options?: HybridSearchOptions
  ): Promise<SearchResult[]>;

  /** Execute VelesQL multi-model query (EPIC-031 US-011) */
  query(
    collection: string,
    queryString: string,
    params?: Record<string, unknown>
  ): Promise<QueryApiResponse>;

  /** Explain a VelesQL query without executing it */
  queryExplain(queryString: string, params?: Record<string, unknown>, options?: { analyze?: boolean }): Promise<ExplainResponse>;

  /** Scroll through collection points with cursor-based pagination */
  scroll(collection: string, request?: ScrollRequest): Promise<ScrollResponse>;

  /** Run collection sanity checks */
  collectionSanity(collection: string): Promise<CollectionSanityResponse>;

  /** Multi-query fusion search */
  multiQuerySearch(
    collection: string,
    vectors: Array<number[] | Float32Array>,
    options?: MultiQuerySearchOptions
  ): Promise<SearchResult[]>;

  /** Multi-query fusion search returning only IDs and scores */
  multiQuerySearchIds(
    collection: string,
    vectors: Array<number[] | Float32Array>,
    options?: MultiQuerySearchOptions
  ): Promise<SearchIdResult[]>;

  /** Check if collection is empty */
  isEmpty(collection: string): Promise<boolean>;

  /** Flush pending changes to disk */
  flush(collection: string): Promise<void>;

  /** Close/cleanup the backend */
  close(): Promise<void>;

  // Index Management (EPIC-009)

  /** Create a property index for O(1) equality lookups */
  createIndex(collection: string, options: CreateIndexOptions): Promise<void>;

  /** List all indexes on a collection */
  listIndexes(collection: string): Promise<IndexInfo[]>;

  /** Check if an index exists */
  hasIndex(collection: string, label: string, property: string): Promise<boolean>;

  /** Drop an index */
  dropIndex(collection: string, label: string, property: string): Promise<boolean>;

  // Knowledge Graph (EPIC-016 US-041, US-050)

  /** Add an edge to the collection's knowledge graph */
  addEdge(collection: string, edge: AddEdgeRequest): Promise<void>;

  /** Get edges from the collection's knowledge graph */
  getEdges(collection: string, options?: GetEdgesOptions): Promise<GraphEdge[]>;

  /** Traverse the graph using BFS or DFS from a source node */
  traverseGraph(collection: string, request: TraverseRequest): Promise<TraverseResponse>;

  /** Multi-source parallel BFS traversal with deduplication */
  traverseParallel(collection: string, request: TraverseParallelRequest): Promise<TraverseResponse>;

  /** Get the in-degree and out-degree of a node */
  getNodeDegree(collection: string, nodeId: GraphNodeId): Promise<DegreeResponse>;

  // Sparse / PQ / Streaming (v1.5)

  /**
   * Search a named sparse index (issue #380).
   *
   * Sends `sparse_vectors: { [indexName]: query }` and `sparse_index: indexName`
   * to the `/search` endpoint. When `options.vector` is provided, the request
   * also includes a dense vector for hybrid sparse+dense search against the
   * named index.
   *
   * WASM backend: not supported (throws `VelesDB-WASM-NOT-SUPPORTED`).
   */
  sparseSearchNamed(
    collection: string,
    query: SparseVector,
    indexName: string,
    options?: SparseSearchNamedOptions
  ): Promise<SearchResult[]>;

  /** Train Product Quantization on a collection; resolves to the server's status (`'trained'`). */
  trainPq(collection: string, options?: PqTrainOptions): Promise<string>;

  /**
   * Enable the bounded streaming-ingestion channel on a collection.
   *
   * POSTs an optional `StreamingConfig` to
   * `POST /collections/{name}/stream/enable`; omitted config fields fall
   * back to the server defaults. Must be called before `streamInsert`.
   */
  enableStreaming(collection: string, config?: StreamingConfig): Promise<void>;

  /** Stream-insert documents with backpressure support */
  streamInsert(collection: string, docs: VectorDocument[]): Promise<void>;

  /**
   * Batch upsert points via the NDJSON streaming endpoint.
   *
   * Sends all documents as a single NDJSON request to
   * `POST /collections/{name}/points/stream`. That route has no body
   * limit, only a per-line bound (`[server] max_body_size`).
   * Returns server-side processing statistics.
   */
  streamUpsertPoints(collection: string, docs: VectorDocument[]): Promise<StreamUpsertResponse>;

  // Graph Collection Management (Phase 8)

  /** Create a graph collection */
  createGraphCollection(name: string, config?: GraphCollectionConfig): Promise<void>;

  // Collection Stats / Config (Phase 8)

  /** Get collection statistics */
  getCollectionStats(collection: string): Promise<CollectionStatsResponse | null>;

  /** Analyze a collection */
  analyzeCollection(collection: string): Promise<CollectionStatsResponse>;

  /** Get collection configuration */
  getCollectionConfig(collection: string): Promise<CollectionConfigResponse>;

  /** Search returning only IDs and scores */
  searchIds(
    collection: string,
    query: number[] | Float32Array,
    options?: SearchOptions
  ): Promise<SearchIdResult[]>;

  // Agent Memory (Phase 8)

  /** Store a semantic fact */
  storeSemanticFact(collection: string, entry: SemanticEntry): Promise<void>;

  /** Search semantic memory */
  searchSemanticMemory(
    collection: string,
    embedding: number[],
    k?: number
  ): Promise<SearchResult[]>;

  /**
   * Record an episodic event. Returns the point ID as a string (u64
   * precision preserved).
   */
  recordEpisodicEvent(collection: string, event: EpisodicEvent): Promise<string>;

  /** Recall episodic events by vector similarity. */
  recallEpisodicEvents(
    collection: string,
    embedding: number[],
    k?: number
  ): Promise<SearchResult[]>;

  /**
   * Recall episodic events most-recent-first, optionally bounded below by
   * `since` (exclusive unix-seconds: strictly newer). Mirrors core `episodic.recent(since)`.
   */
  recallRecentEvents(collection: string, since?: number): Promise<EpisodicRecord[]>;

  /**
   * Recall episodic events strictly older than `before` (unix-seconds),
   * most-recent-first. Mirrors core `episodic.older_than(before)`.
   */
  recallOlderThanEvents(collection: string, before: number): Promise<EpisodicRecord[]>;

  /**
   * Store a procedural pattern. Returns the point ID as a string (u64
   * precision preserved).
   */
  storeProceduralPattern(collection: string, pattern: ProceduralPattern): Promise<string>;

  /** Match procedural patterns */
  matchProceduralPatterns(
    collection: string,
    embedding: number[],
    k?: number
  ): Promise<SearchResult[]>;

  // Sprint 2 Wave 4 -- S2-NEW-10: missing REST endpoint wrappers

  /** Rebuild a collection's HNSW index (compacts tombstones). */
  rebuildIndex(collection: string): Promise<RebuildIndexResponse>;

  /** Read the current process-wide guard-rails configuration. */
  getGuardrails(): Promise<GuardRailsConfigResponse>;

  /** Partial-update the process-wide guard-rails configuration. */
  updateGuardrails(req: GuardRailsUpdateRequest): Promise<GuardRailsConfigResponse>;

  /** Execute a VelesQL aggregate query (COUNT/AVG/GROUP BY/...). */
  aggregate(
    queryString: string,
    params?: Record<string, unknown>,
    options?: AggregateQueryOptions
  ): Promise<AggregateResponse>;

  /** Execute a VelesQL `MATCH (...)` graph query scoped to a collection. */
  matchQuery(
    collection: string,
    queryString: string,
    params?: Record<string, unknown>,
    options?: MatchQueryOptions
  ): Promise<MatchQueryResponse>;

  /** Remove a graph edge by ID. Returns `true` if removed, `false` if not found. */
  removeEdge(collection: string, edgeId: import('./graph').GraphNodeId): Promise<boolean>;

  /** Total edge count in a graph collection. */
  getEdgeCount(collection: string): Promise<number>;

  /** List every node ID in a graph collection. */
  listNodes(collection: string): Promise<ListNodesResponse>;

  /** Get edges adjacent to a node (filterable by direction + label). */
  getNodeEdges(
    collection: string,
    nodeId: GraphNodeId,
    options?: GetNodeEdgesOptions
  ): Promise<GraphEdge[]>;

  /** Read the JSON payload attached to a graph node. */
  getNodePayload(collection: string, nodeId: GraphNodeId): Promise<NodePayloadResponse>;

  /** Upsert (create or replace) the JSON payload of a graph node. */
  upsertNodePayload(
    collection: string,
    nodeId: GraphNodeId,
    payload: Record<string, unknown>
  ): Promise<void>;

  /** Vector similarity search scoped to graph nodes only. */
  graphSearch(
    collection: string,
    request: GraphSearchRequest
  ): Promise<GraphSearchResponse>;

  /** Create a typed relation edge between two points. Returns the allocated edge ID. */
  relate(collection: string, req: import('./graph').RelateRequest): Promise<import('./graph').RelateResponse>;

  /** Remove a relation edge by ID. Returns `true` if removed. */
  unrelate(collection: string, edgeId: import('./graph').GraphNodeId): Promise<boolean>;

  /** List outgoing relation edges for a point. */
  getRelations(collection: string, pointId: import('./graph').GraphNodeId): Promise<import('./graph').RelationsResponse>;

  /** Durably set (or refresh) the TTL of a point. */
  setTtlDurable(collection: string, pointId: import('./graph').GraphNodeId, ttlSeconds: number): Promise<void>;
}

/**
 * Maintenance / ops routes exposed by the REST backend
 * (`graph/edges/batch`, `vacuum`, `compact`, `locality/reorder`,
 * `diagnostics`, `health`, `ready`).
 *
 * Kept OUT of {@link IVelesDBBackend} on purpose: every method is optional,
 * so a backend that cannot serve a route simply omits it and the client
 * refuses the call with a typed `NOT_SUPPORTED`. Declaring them optional on
 * the main interface would leak `| undefined` into every mapped type over
 * `IVelesDBBackend` (e.g. the capability derivation in `capabilities.ts`).
 */
export interface IVelesDBMaintenanceBackend {
  /** `POST /collections/{name}/graph/edges/batch` */
  addEdgesBatch?(collection: string, edges: AddEdgeRequest[]): Promise<AddEdgesBatchResponse>;
  /** `POST /collections/{name}/vacuum` */
  vacuumCollection?(collection: string): Promise<VacuumResult>;
  /** `POST /collections/{name}/compact` */
  compactCollection?(collection: string): Promise<CompactResult>;
  /** `POST /collections/{name}/locality/reorder` */
  reorderForLocality?(collection: string): Promise<ReorderResult>;
  /** `GET /collections/{name}/diagnostics` */
  collectionDiagnostics?(collection: string): Promise<CollectionDiagnostics>;
  /** `GET /health` */
  healthCheck?(): Promise<HealthStatus>;
  /** `GET /ready` */
  readyCheck?(): Promise<HealthStatus>;
  /** `GET /collections/{name}/graph/traverse/stream` (SSE) */
  streamTraverse?(
    collection: string,
    request: StreamTraverseRequest
  ): AsyncIterable<TraverseStreamEvent>;
}
