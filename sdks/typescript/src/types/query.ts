/**
 * VelesDB TypeScript SDK - Query & Introspection Type Definitions
 *
 * VelesQL query types, scroll, column stats, EXPLAIN, and collection sanity.
 * @packageDocumentation
 */

import type { FilterInput } from '../filter';
import type { DistanceMetric, SparseVector, StorageMode } from './core';

// ============================================================================
// Scroll Types
// ============================================================================

/** Request parameters for cursor-based scroll pagination. */
export interface ScrollRequest {
  /**
   * The id of the point to resume after: the `nextCursor` of the previous
   * page. Read by the id gate like every point id (a `ValidationError` for
   * anything that is not a u64). Omit to start from the beginning.
   */
  cursor?: string | number;
  /**
   * Points per page: at least 1 and at most the server's
   * `search.max_results` (core refuses a larger page). Omitted, the server
   * pages 100 rows, or its ceiling when that is lower.
   */
  batchSize?: number;
  /** Optional filter expression. Accepts typed `Filter` (recommended) or legacy raw JSON. */
  filter?: FilterInput;
}

/** Response from scroll pagination. */
export interface ScrollResponse {
  /** Points in this page. */
  points: Array<{
    id: string | number;
    vector?: number[];
    payload?: Record<string, unknown>;
    /** The sparse vector stored under the default index, if any. */
    sparseVector?: SparseVector;
    /** The other sparse vectors stored, by index name, if any. */
    sparseVectors?: Record<string, SparseVector>;
  }>;
  /** Cursor for next page, or null if no more results. */
  nextCursor: string | number | null;
}

// ============================================================================
// Column Stats Types
// ============================================================================

/** Per-column statistics including histogram metadata. */
export interface ColumnStatsDetail {
  name: string;
  nullCount: number;
  distinctCount: number;
  minValue: unknown;
  maxValue: unknown;
  avgSizeBytes: number;
  histogramBuckets: number | null;
  histogramStale: boolean | null;
}

// ============================================================================
// EXPLAIN ANALYZE Types
// ============================================================================

/** Actual execution statistics from EXPLAIN ANALYZE. */
export interface ActualStats {
  actualRows: number;
  actualTimeMs: number;
  loops: number;
  nodesVisited: number;
  edgesTraversed: number;
  /**
   * When true, `nodesVisited`/`edgesTraversed` are strategy-dependent
   * approximations (a lower bound), not exact counts (server
   * `traversal_counters_approximate`).
   */
  traversalCountersApproximate?: boolean;
  /**
   * Filter strategy the executor actually ran (`executed_filter_strategy`).
   * When it is present is the rule of that field in `docs/VELESQL_SPEC.md`
   * (EXPLAIN ANALYZE, `actual_stats`), stated once.
   */
  executedFilterStrategy?: string | null;
}

/**
 * Per-node **estimated** execution statistics from EXPLAIN ANALYZE.
 *
 * All values are synthetic heuristics derived from the plan-global
 * `actualTimeMs` -- they are NOT individually measured per node.
 * Field names keep the `actual` prefix for API stability; check
 * the `estimated` flag to distinguish heuristic values from future
 * instrumented measurements.
 */
export interface NodeStats {
  nodeLabel: string;
  /** Estimated wall-clock time for this node (ms). */
  actualTimeMs: number;
  /** Estimated rows entering this node. */
  actualRowsIn: number;
  /** Estimated rows leaving this node. */
  actualRowsOut: number;
  loops: number;
  /** When true, all values are heuristic estimates, not measured. */
  estimated: boolean;
}

/** Per-index statistics in a collection stats response (`IndexStatsResponse`). */
export interface IndexStatsDetail {
  name: string;
  indexType: string;
  entryCount: number;
  depth: number;
  sizeBytes: number;
}

/** Collection statistics response */
export interface CollectionStatsResponse {
  totalPoints: number;
  totalSizeBytes: number;
  rowCount: number;
  deletedCount: number;
  avgRowSizeBytes: number;
  payloadSizeBytes: number;
  /** Epoch ms of the last ANALYZE, or `null` when never analyzed (server `Option<u64>`). */
  lastAnalyzedEpochMs: number | null;
  columnStats?: Record<string, ColumnStatsDetail>;
  /** Per-index statistics (`index_stats`), keyed by index name. */
  indexStats?: Record<string, IndexStatsDetail>;
}

/** Collection configuration response. Mirrors `velesdb_core::api_types::CollectionConfigResponse`. */
export interface CollectionConfigResponse {
  name: string;
  dimension: number;
  metric: DistanceMetric;
  storageMode: StorageMode;
  pointCount: number;
  metadataOnly: boolean;
  graphSchema?: Record<string, unknown>;
  embeddingDimension?: number;
  /**
   * On-disk schema version. Increments when the persisted `config.json`
   * format changes in a way older `VelesDB` versions cannot safely read.
   */
  schemaVersion?: number;
  /** PQ rescore oversampling factor -- see `CollectionConfig.pqRescoreOversampling`. */
  pqRescoreOversampling?: number;
  /** Persisted HNSW parameters when customised at create time (raw server JSON). */
  hnswParams?: Record<string, unknown>;
  /** Deferred indexing configuration (`null` / absent when the feature is disabled for this collection). */
  deferredIndexing?: Record<string, unknown>;
  /** Async index builder configuration (`null` / absent when the feature is disabled for this collection). */
  asyncIndexBuilder?: Record<string, unknown>;
}

// ============================================================================
// VelesQL Multi-Model Query Types (EPIC-031 US-011)
// ============================================================================


/**
 * Query result row from VelesQL query.
 *
 * Shape depends on the SELECT clause:
 * - `SELECT *` -> `{id, field1, field2, ...}` (no vector)
 * - `SELECT col1, col2` -> `{col1, col2}`
 * - `SELECT similarity() AS score, title` -> `{score, title}`
 */
export type QueryResult = Record<string, unknown>;

/** Query execution statistics */
export interface QueryStats {
  /** Execution time in milliseconds */
  executionTimeMs: number;
  /** Execution strategy used */
  strategy: string;
  /** Number of nodes scanned */
  scannedNodes: number;
}

/** Metadata section of a `/query` response (`QueryResponseMeta`). */
export interface QueryResponseMeta {
  /** VelesQL contract version used by this response. */
  velesqlContractVersion: string;
  /** Number of rows in `results`. */
  count: number;
}

/** Full query response with results and stats */
export interface QueryResponse {
  /** Query results */
  results: QueryResult[];
  /** Execution statistics */
  stats: QueryStats;
  /** Whole-millisecond execution time (`took_ms` on the wire). */
  tookMs?: number;
  /** Response metadata (`meta` on the wire). */
  meta?: QueryResponseMeta;
}

/**
 * Execution statistics of an aggregation. The server's `/aggregate` answer
 * counts no scanned node, so there is no `scannedNodes` to report; the
 * number of result rows is `meta.count`.
 */
export type AggregationStats = Omit<QueryStats, 'scannedNodes'>;

/** Aggregation query response from VelesQL (`GROUP BY`, `COUNT`, `SUM`, etc.). */
export interface AggregationQueryResponse {
  /** Aggregation result payload as returned by server: one row's object, or a list of groups. */
  result: Record<string, unknown> | unknown[];
  /** Execution statistics */
  stats: AggregationStats;
  /** Response metadata (`meta` on the wire): the contract version and the result's row count. */
  meta?: QueryResponseMeta;
}

/** Unified response type for `query()` (rows, aggregation, or DDL).
 *
 * DDL statements (CREATE, DROP) and mutations (INSERT EDGE, DELETE) return
 * a standard `QueryResponse` with an empty `results` array.
 */
export type QueryApiResponse = QueryResponse | AggregationQueryResponse;

// ============================================================================
// EXPLAIN / Sanity Types
// ============================================================================

/** Query explain request/response metadata */
export interface ExplainPlanStep {
  step: number;
  operation: string;
  description: string;
  estimatedRows: number | null;
  estimationMethod: string | null;
}

export interface ExplainCost {
  usesIndex: boolean;
  indexName: string | null;
  selectivity: number;
  complexity: string;
}

export interface ExplainFeatures {
  hasVectorSearch: boolean;
  hasFilter: boolean;
  hasOrderBy: boolean;
  hasGroupBy: boolean;
  hasAggregation: boolean;
  hasJoin: boolean;
  hasFusion: boolean;
  limit: number | null;
  offset: number | null;
}

export interface ExplainResponse {
  query: string;
  queryType: string;
  collection: string;
  plan: ExplainPlanStep[];
  estimatedCost: ExplainCost;
  features: ExplainFeatures;
  /** Whether the plan was served from the compiled plan cache (`cache_hit`). */
  cacheHit?: boolean | null;
  /** How many times the cached plan has been reused (`plan_reuse_count`). */
  planReuseCount?: number | null;
  /** Estimated cost in ms (`estimated_cost_ms`), for comparison with actual. */
  estimatedCostMs?: number | null;
  /** Actual execution time in ms, only when `analyze: true` (`actual_time_ms`). */
  actualTimeMs?: number | null;
  actualStats?: ActualStats | null;
  nodeStats?: NodeStats[] | null;
}

export interface CollectionSanityChecks {
  hasVectors: boolean;
  searchReady: boolean;
  dimensionConfigured: boolean;
}

export interface CollectionSanityDiagnostics {
  searchRequestsTotal: number;
  dimensionMismatchTotal: number;
  emptySearchResultsTotal: number;
  filterParseErrorsTotal: number;
}

export interface CollectionSanityResponse {
  collection: string;
  dimension: number;
  metric: string;
  pointCount: number;
  isEmpty: boolean;
  checks: CollectionSanityChecks;
  diagnostics: CollectionSanityDiagnostics;
  hints: string[];
}
