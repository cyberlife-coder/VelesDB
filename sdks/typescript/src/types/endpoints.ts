/**
 * VelesDB TypeScript SDK - Additional Endpoint Type Definitions
 *
 * Types for Sprint 2 Wave 4 endpoints: rebuild index, guardrails,
 * aggregate, match query, graph node operations, and graph search.
 * @packageDocumentation
 */

import type { GraphNodeId } from './graph';

// ============================================================================
// Additional endpoint types (Sprint 2 Wave 4 -- S2-NEW-10)
// ============================================================================

/** Result of `POST /collections/{name}/index/rebuild`. */
export interface RebuildIndexResponse {
  /** Informational message from the server. */
  message: string;
  /** Collection name. */
  collection: string;
  /**
   * How many vectors the new index holds. `null` when the access policy of
   * the server does not let the caller read every row.
   */
  compactedEntries: number | null;
}

/** Guard-rails config sent to `PUT /guardrails` (partial update). */
export interface GuardRailsUpdateRequest {
  maxDepth?: number;
  maxCardinality?: number;
  memoryLimitBytes?: number;
  timeoutMs?: number;
  rateLimitQps?: number;
  circuitFailureThreshold?: number;
  circuitRecoverySeconds?: number;
}

/** Guard-rails config returned by `GET /guardrails` and `PUT /guardrails`. */
export interface GuardRailsConfigResponse {
  maxDepth: number;
  maxCardinality: number;
  memoryLimitBytes: number;
  timeoutMs: number;
  rateLimitQps: number;
  circuitFailureThreshold: number;
  circuitRecoverySeconds: number;
}

/** Options for `listNodes`. */
export interface ListNodesResponse {
  /** Node IDs in insertion order (string|number to preserve u64 precision). */
  nodeIds: GraphNodeId[];
  /** Total count -- matches `nodeIds.length`. */
  count: number;
}

/** Options for `getNodeEdges`. Mirrors `NodeEdgeQueryParams` on the server. */
export interface GetNodeEdgesOptions {
  /** Edge direction: "in", "out" (default), or "both". */
  direction?: 'in' | 'out' | 'both';
  /** Optional label filter. */
  label?: string;
}

/** Result of `GET /collections/{name}/graph/nodes/{id}/payload`. */
export interface NodePayloadResponse {
  /** Node ID. */
  nodeId: GraphNodeId;
  /** Stored payload -- `null` if no payload has been set. */
  payload: Record<string, unknown> | null;
}

/** Request body for `POST /collections/{name}/graph/search`. */
export interface GraphSearchRequest {
  /** Query vector for embedding similarity. */
  vector: number[] | Float32Array;
  /** Number of results (default: 10). */
  k?: number;
}

/** Single result item from `graphSearch`. */
export interface GraphSearchResultItem {
  /** Node ID. */
  id: GraphNodeId;
  /** Similarity score. */
  score: number;
  /** Optional node payload (mirror of `GraphSearchResultItem.payload`). */
  payload?: Record<string, unknown> | null;
}

/** Response of `graphSearch`. */
export interface GraphSearchResponse {
  /** Result items ordered by score. */
  results: GraphSearchResultItem[];
}

/**
 * Options for `matchQuery`. Mirrors the extra fields accepted by
 * `velesdb_server::handlers::match_query::MatchQueryRequest`
 * beyond `query` and `params`.
 */
export interface MatchQueryOptions {
  /** Query vector for `similarity()` scoring inside the MATCH clause. */
  vector?: number[] | Float32Array;
  /**
   * Score threshold for `vector`, in the collection metric's direction: a row
   * is kept when its score is at least this under a similarity metric, at
   * most this under a distance metric (`euclidean`, `hamming`). Any finite
   * number, sent with `vector` (without one no row is scored, and the
   * engine refuses it, `VELES-010`); omitted, every scored row is kept.
   */
  threshold?: number;
}

/** Response from `POST /collections/{name}/match`. Mirrors the Rust
 * `MatchQueryResponse` struct -- intentionally distinct from the
 * `/query` and `/aggregate` response shapes. */
export interface MatchQueryResponse {
  /** Pattern matches returned by the MATCH clause. */
  results: MatchQueryResultItem[];
  /** Server-side execution time in whole milliseconds. */
  tookMs: number;
  /** Number of result rows (matches `results.length`). */
  count: number;
  /** Response metadata (VelesQL contract version). */
  meta: { velesqlContractVersion: string };
}

/** Single row of a `MatchQueryResponse`. */
export interface MatchQueryResultItem {
  /** Variable-binding map from the MATCH pattern. */
  bindings: Record<string, GraphNodeId>;
  /**
   * Similarity score, present only when a vector scored the row: a
   * `similarity()` or a `vector NEAR` in the WHERE, or the request's `vector`.
   */
  score?: number;
  /** Traversal depth reached to produce this row. */
  depth: number;
  /** Projected properties from the RETURN clause. */
  projected: Record<string, unknown>;
}

/** Options for `aggregate`. Mirrors the extra fields accepted by
 * `velesdb_core::api_types::QueryRequest` beyond `query` and `params`. */
export interface AggregateQueryOptions {
  /**
   * Optional collection name when the query string does not carry an
   * explicit `FROM <collection>` clause.
   */
  collection?: string;
}

/** Response from `POST /aggregate`. Mirrors the Rust `AggregationResponse`. */
export interface AggregateResponse {
  /** Aggregation result -- shape depends on the SELECT clause. */
  result: unknown;
  /** Query execution time in milliseconds. */
  timingMs: number;
  /** Response metadata. */
  meta: { velesqlContractVersion: string; count: number };
}

/**
 * Configuration for `POST /collections/{name}/stream/enable`.
 *
 * Enables the bounded streaming-ingestion channel on a collection so that
 * subsequent `streamInsert` calls are accepted. Every field is optional;
 * omitted fields fall back to the server defaults (`bufferSize` 10000,
 * `batchSize` 128, `flushIntervalMs` 50). camelCase here, converted to the
 * snake_case wire body by the backend.
 */
export interface StreamingConfig {
  /** Bounded ingestion channel capacity (server default: 10000). */
  bufferSize?: number;
  /** Points flushed to the index per batch (server default: 128). */
  batchSize?: number;
  /** Max milliseconds before a partial batch is flushed (server default: 50). */
  flushIntervalMs?: number;
}

/**
 * Response from `POST /collections/{name}/points/stream` (NDJSON batch upsert).
 *
 * The server returns statistics about the stream processing: how many points
 * were inserted, how many were malformed, how many upserts failed, and how
 * many network errors occurred while reading the request body.
 */
export interface StreamUpsertResponse {
  /** Informational message from the server. */
  message: string;
  /** Number of points successfully upserted. */
  inserted: number;
  /** Number of NDJSON lines that could not be parsed as a valid Point. */
  malformed: number;
  /** Number of points where the upsert operation itself failed. */
  failedUpserts: number;
  /** Number of HTTP body stream read errors (non-zero means truncated transfer). */
  networkErrors: number;
}

// ============================================================================
// Maintenance, diagnostics and health endpoints (parity audit)
// ============================================================================

/** Liveness/readiness probe body (`GET /health`, `GET /ready`). */
export interface HealthStatus {
  /** Server-reported status string (`"ok"`, `"ready"`, `"not_ready"`). */
  status: string;
  /** Server version (`CARGO_PKG_VERSION` of velesdb-server). */
  version: string;
}

/** Result of `POST /collections/{name}/vacuum`. */
export interface VacuumResult {
  /** Informational message from the server. */
  message: string;
  /** Collection name. */
  collection: string;
  /**
   * How many vectors the new index holds. `null` when the access policy of
   * the server does not let the caller read every row.
   */
  compactedEntries: number | null;
}

/** Result of `POST /collections/{name}/compact`. */
export interface CompactResult {
  /** Informational message from the server. */
  message: string;
  /** Collection name. */
  collection: string;
  /** Bytes reclaimed by rewriting the vector storage. */
  bytesReclaimed: number;
}

/** Result of `POST /collections/{name}/locality/reorder`. */
export interface ReorderResult {
  /** Informational message from the server. */
  message: string;
  /** Collection name. */
  collection: string;
}

/** Result of `GET /collections/{name}/diagnostics` (`CollectionDiagnosticsResponse`). */
export interface CollectionDiagnostics {
  hasVectors: boolean;
  searchReady: boolean;
  dimensionConfigured: boolean;
  pointCount: number;
  /** Index health: `"healthy"` | `"empty"` | `"needs_rebuild"` | `"unknown"`. */
  indexHealth: string;
  /** Rebuild reason when `indexHealth` is `"needs_rebuild"`. */
  indexHealthDetail?: string;
}
