/**
 * Missing REST Endpoint Wrappers (Sprint 2 Wave 4 — S2-NEW-10)
 *
 * Thin wrappers for the 12 `velesdb-server` endpoints that the pre-v1.13
 * TypeScript SDK did not expose. Each function takes a `BaseTransport`
 * and delegates to `requestJson`, keeping the REST backend compositional
 * and extractable per-endpoint. A single file holds all 12 so the diff
 * is auditable; see CHANGELOG for the scoping decision that left
 * `streamTraverse` (SSE) out of that commit — it is now covered by
 * `sse-backend.ts`.
 *
 * Endpoints covered:
 * - Admin: rebuildIndex, getGuardrails, updateGuardrails
 * - Query: aggregate, matchQuery
 * - Graph: removeEdge, getEdgeCount, listNodes, getNodeEdges,
 *          getNodePayload, upsertNodePayload, graphSearch
 *
 * This file traces that sprint, not the current route inventory: the
 * authoritative list of server routes is
 * `crates/velesdb-server/src/routes.rs` — cross-check it before declaring
 * an endpoint "missing" here. Routes added later (vacuum, compact,
 * locality/reorder, diagnostics, health/ready, edges/batch) live in
 * `maintenance-backend.ts` / `graph-backend.ts`.
 */

import type {
  RebuildIndexResponse,
  GuardRailsUpdateRequest,
  GuardRailsConfigResponse,
  ListNodesResponse,
  GetNodeEdgesOptions,
  NodePayloadResponse,
  GraphSearchRequest,
  GraphSearchResponse,
  GraphSearchResultItem,
  GraphEdge,
  GraphNodeId,
  MatchQueryOptions,
  MatchQueryResponse,
  MatchQueryResultItem,
  AggregateQueryOptions,
  AggregateResponse,
} from '../types';
import type { BaseTransport } from './shared';
import { throwOnError, collectionPath, toNumberArray, isAddressedResourceAbsent } from './shared';
import { parsePointId } from './point-id';
import { answerOf, arrayField, countField } from './response-fields';
import { EdgeNotFoundError } from '../errors';

// ============================================================================
// Admin
// ============================================================================

/** Raw wire shape returned by `POST /collections/{name}/index/rebuild`. */
interface RebuildIndexWire {
  message: string;
  collection: string;
  compacted_entries: number | null;
}

/**
 * Rebuild the HNSW index of a collection, reclaiming memory from
 * tombstoned entries.
 */
export async function rebuildIndex(
  transport: BaseTransport,
  collection: string
): Promise<RebuildIndexResponse> {
  const response = await transport.requestJson<RebuildIndexWire>(
    'POST',
    `${collectionPath(collection)}/index/rebuild`
  );
  throwOnError(response, `Collection '${collection}'`);
  const data = answerOf<RebuildIndexWire>(response.data, `the index rebuild of collection '${collection}'`, {
    message: 'text',
    collection: 'text',
    compacted_entries: 'count or null',
  });
  return {
    message: data.message,
    collection: data.collection,
    compactedEntries: data.compacted_entries,
  };
}

/** Raw wire shape of `GET /guardrails` / `PUT /guardrails`. */
interface GuardRailsWire {
  max_depth: number;
  max_cardinality: number;
  memory_limit_bytes: number;
  timeout_ms: number;
  rate_limit_qps: number;
  circuit_failure_threshold: number;
  circuit_recovery_seconds: number;
}

function mapGuardRailsWire(answer: unknown): GuardRailsConfigResponse {
  const data = answerOf<GuardRailsWire>(answer, 'the guard-rails configuration', {
    max_depth: 'count',
    max_cardinality: 'count',
    memory_limit_bytes: 'count',
    timeout_ms: 'count',
    rate_limit_qps: 'count',
    circuit_failure_threshold: 'count',
    circuit_recovery_seconds: 'count',
  });
  return {
    maxDepth: data.max_depth,
    maxCardinality: data.max_cardinality,
    memoryLimitBytes: data.memory_limit_bytes,
    timeoutMs: data.timeout_ms,
    rateLimitQps: data.rate_limit_qps,
    circuitFailureThreshold: data.circuit_failure_threshold,
    circuitRecoverySeconds: data.circuit_recovery_seconds,
  };
}

function toGuardRailsWireUpdate(
  req: GuardRailsUpdateRequest
): Record<string, unknown> {
  const wire: Record<string, unknown> = {};
  if (req.maxDepth !== undefined) wire.max_depth = req.maxDepth;
  if (req.maxCardinality !== undefined) wire.max_cardinality = req.maxCardinality;
  if (req.memoryLimitBytes !== undefined) wire.memory_limit_bytes = req.memoryLimitBytes;
  if (req.timeoutMs !== undefined) wire.timeout_ms = req.timeoutMs;
  if (req.rateLimitQps !== undefined) wire.rate_limit_qps = req.rateLimitQps;
  if (req.circuitFailureThreshold !== undefined) {
    wire.circuit_failure_threshold = req.circuitFailureThreshold;
  }
  if (req.circuitRecoverySeconds !== undefined) {
    wire.circuit_recovery_seconds = req.circuitRecoverySeconds;
  }
  return wire;
}

/** Read the current guard-rails configuration (process-wide). */
export async function getGuardrails(
  transport: BaseTransport
): Promise<GuardRailsConfigResponse> {
  const response = await transport.requestJson<GuardRailsWire>('GET', '/guardrails');
  throwOnError(response);
  return mapGuardRailsWire(response.data);
}

/**
 * Partial-update the guard-rails configuration. Any omitted field is
 * left unchanged on the server.
 */
export async function updateGuardrails(
  transport: BaseTransport,
  req: GuardRailsUpdateRequest
): Promise<GuardRailsConfigResponse> {
  const response = await transport.requestJson<GuardRailsWire>(
    'PUT',
    '/guardrails',
    toGuardRailsWireUpdate(req)
  );
  throwOnError(response);
  return mapGuardRailsWire(response.data);
}

// ============================================================================
// Query
// ============================================================================

/** Raw wire shape of `POST /aggregate`. */
interface AggregateResponseWire {
  result: unknown;
  timing_ms: number;
  meta: { velesql_contract_version: string; count: number };
}

/**
 * Execute a VelesQL aggregate query (`SELECT COUNT(*) / AVG(...) / ...`).
 *
 * The server exposes a dedicated `/aggregate` endpoint optimised for
 * group-by + aggregation queries; this wrapper forwards the query
 * string and optional bind parameters verbatim. The return type is
 * the dedicated `AggregateResponse` — NOT the generic `QueryApiResponse`
 * — because the wire format is distinct (`{ result, timing_ms, meta }`,
 * not `{ rows, stats }`).
 */
export async function aggregate(
  transport: BaseTransport,
  queryString: string,
  params?: Record<string, unknown>,
  options?: AggregateQueryOptions
): Promise<AggregateResponse> {
  const body: Record<string, unknown> = {
    query: queryString,
    params: params ?? {},
  };
  if (options?.collection !== undefined) {
    body.collection = options.collection;
  }
  const response = await transport.requestJson<AggregateResponseWire>(
    'POST',
    '/aggregate',
    body
  );
  throwOnError(response);
  const data = answerOf<AggregateResponseWire>(response.data, 'the aggregation', {
    result: 'value',
    timing_ms: 'number',
    'meta.velesql_contract_version': 'text',
    'meta.count': 'count',
  });
  return {
    result: data.result,
    timingMs: data.timing_ms,
    meta: {
      velesqlContractVersion: data.meta.velesql_contract_version,
      count: data.meta.count,
    },
  };
}

/** Raw wire shape of `POST /collections/{name}/match`. */
interface MatchQueryResponseWire {
  results: Array<{
    bindings: Record<string, number | string>;
    score?: number;
    depth: number;
    projected?: Record<string, unknown>;
  }>;
  took_ms: number;
  count: number;
  meta: { velesql_contract_version: string };
}

/**
 * Execute a VelesQL `MATCH (...)` graph query against a specific
 * collection. Thin wrapper around `POST /collections/{name}/match`.
 *
 * Returns the dedicated `MatchQueryResponse` type (pattern-binding
 * rows + meta) rather than the generic `QueryApiResponse`, matching
 * the actual `MatchQueryResponse` struct emitted by the server. The
 * optional `vector` + `threshold` in `options` are forwarded to the
 * MATCH similarity scorer when the query uses `similarity(node.vec, $v)`.
 */
export async function matchQuery(
  transport: BaseTransport,
  collection: string,
  queryString: string,
  params?: Record<string, unknown>,
  options?: MatchQueryOptions
): Promise<MatchQueryResponse> {
  const body: Record<string, unknown> = {
    query: queryString,
    params: params ?? {},
  };
  if (options?.vector !== undefined) {
    body.vector = toNumberArray(options.vector);
  }
  if (options?.threshold !== undefined) {
    body.threshold = options.threshold;
  }
  const response = await transport.requestJson<MatchQueryResponseWire>(
    'POST',
    `${collectionPath(collection)}/match`,
    body
  );
  throwOnError(response, `Collection '${collection}'`);
  const data = answerOf<MatchQueryResponseWire>(response.data, `the MATCH query of collection '${collection}'`, {
    results: 'list',
    took_ms: 'count',
    count: 'count',
    'meta.velesql_contract_version': 'text',
  });
  const items: MatchQueryResultItem[] = data.results.map((r) => ({
    bindings: r.bindings,
    score: r.score,
    depth: r.depth,
    projected: r.projected ?? {},
  }));
  return {
    results: items,
    tookMs: data.took_ms,
    count: data.count,
    meta: { velesqlContractVersion: data.meta.velesql_contract_version },
  };
}

// ============================================================================
// Graph — extended endpoints
// ============================================================================

/**
 * Remove an edge by ID. Returns `true` if removed, `false` if the
 * specific edge does not exist.
 *
 * **Scope contract** (PR #586 Devin finding #6): only edge-not-found
 * is absorbed as `false`. Collection-not-found, point-not-found,
 * node-not-found, and every other error are re-thrown so the caller
 * sees the real problem instead of a misleading "edge not in this
 * collection" boolean.
 *
 * Accepts two wire formats:
 * - **Typed** — server emitted `VELES-020` via
 *   `core_error_response(Error::EdgeNotFound)`, producing an
 *   `EdgeNotFoundError`.
 * - **Legacy** — server emitted no VELES code, the transport layer
 *   filled in `'NOT_FOUND'` via `mapStatusToErrorCode(404)`. Since
 *   the legacy path cannot distinguish "edge missing" from
 *   "collection missing", we accept it as an edge-not-found signal
 *   ONLY when the DELETE URL already targets a specific edge (which
 *   it does — the route is `/collections/{name}/graph/edges/{id}`).
 *   This path is safe because the server only 404s here for a
 *   missing edge; missing-collection errors go through
 *   `get_graph_collection_or_404` which now emits typed `VELES-002`.
 */
export async function removeEdge(
  transport: BaseTransport,
  collection: string,
  edgeId: GraphNodeId
): Promise<boolean> {
  const response = await transport.requestJson(
    'DELETE',
    `${collectionPath(collection)}/graph/edges/${parsePointId(edgeId, 'Edge ID')}`
  );
  return !isAddressedResourceAbsent(response, EdgeNotFoundError);
}

/** Total edge count in the graph collection. */
export async function getEdgeCount(
  transport: BaseTransport,
  collection: string
): Promise<number> {
  const response = await transport.requestJson<{ count: number }>(
    'GET',
    `${collectionPath(collection)}/graph/edges/count`
  );
  throwOnError(response, `Collection '${collection}'`);
  return countField(response.data, 'count', `the edge count of collection '${collection}'`);
}

/** List all node IDs in the graph collection. */
export async function listNodes(
  transport: BaseTransport,
  collection: string
): Promise<ListNodesResponse> {
  const response = await transport.requestJson<{
    node_ids: Array<number | string>;
    count: number;
  }>('GET', `${collectionPath(collection)}/graph/nodes`);
  throwOnError(response, `Collection '${collection}'`);
  const data = answerOf<{ node_ids: Array<number | string>; count: number }>(
    response.data,
    `the nodes of collection '${collection}'`,
    { node_ids: 'list', count: 'count' }
  );
  // Pass node ids through unchanged (string|number) — no lossy Number() coercion.
  return { nodeIds: data.node_ids, count: data.count };
}

/**
 * Raw wire shape of an edge as returned by the server.
 *
 * `id`/`source`/`target` arrive as **strings** because the server's
 * `EdgeResponse` struct uses `#[serde(serialize_with =
 * "serde_id::serialize_id_as_string")]` to avoid JavaScript's
 * `Number.MAX_SAFE_INTEGER` (2^53-1) precision loss on u64 values.
 * The mapper preserves string IDs so u64 values above
 * `Number.MAX_SAFE_INTEGER` remain exact in JavaScript.
 */
interface EdgeWire {
  id: number | string;
  source: number | string;
  target: number | string;
  label: string;
  properties?: Record<string, unknown>;
}

function idToGraphId(id: number | string): number | string {
  return id;
}

/**
 * Get edges adjacent to a node, filtered by direction and optional label.
 */
export async function getNodeEdges(
  transport: BaseTransport,
  collection: string,
  nodeId: GraphNodeId,
  options?: GetNodeEdgesOptions
): Promise<GraphEdge[]> {
  const params = new URLSearchParams();
  if (options?.direction) params.set('direction', options.direction);
  if (options?.label) params.set('label', options.label);
  const qs = params.toString();
  const url =
    `${collectionPath(collection)}/graph/nodes/${parsePointId(nodeId, 'Node ID')}/edges` +
    (qs ? `?${qs}` : '');

  const response = await transport.requestJson<{
    edges: EdgeWire[];
    count: number;
  }>('GET', url);
  throwOnError(response, `Collection '${collection}'`);

  const what = `the edges of node ${String(nodeId)} of collection '${collection}'`;
  return arrayField<EdgeWire>(response.data, 'edges', what).map((e) => ({
    id: e.id,
    source: e.source,
    target: e.target,
    label: e.label,
    properties: e.properties,
  }));
}

/** Read the JSON payload attached to a graph node. */
export async function getNodePayload(
  transport: BaseTransport,
  collection: string,
  nodeId: GraphNodeId
): Promise<NodePayloadResponse> {
  const response = await transport.requestJson<{
    node_id: number | string;
    payload: Record<string, unknown> | null;
  }>('GET', `${collectionPath(collection)}/graph/nodes/${parsePointId(nodeId, 'Node ID')}/payload`);
  throwOnError(response, `Collection '${collection}'`);
  const data = answerOf<{ node_id: number | string; payload: Record<string, unknown> | null }>(
    response.data,
    `the payload of node ${String(nodeId)} of collection '${collection}'`,
    { node_id: 'id', payload: 'value' }
  );
  return {
    nodeId: idToGraphId(data.node_id),
    payload: data.payload,
  };
}

/** Upsert (create or replace) the JSON payload of a graph node. */
export async function upsertNodePayload(
  transport: BaseTransport,
  collection: string,
  nodeId: GraphNodeId,
  payload: Record<string, unknown>
): Promise<void> {
  const response = await transport.requestJson(
    'PUT',
    `${collectionPath(collection)}/graph/nodes/${parsePointId(nodeId, 'Node ID')}/payload`,
    { payload }
  );
  throwOnError(response, `Collection '${collection}'`);
}

/**
 * Find graph nodes whose embedding is closest to a query vector.
 *
 * This is the graph-scoped equivalent of `/collections/{name}/search`;
 * results carry only node IDs and scores (no payload hydration, no
 * filtering).
 */
export async function graphSearch(
  transport: BaseTransport,
  collection: string,
  request: GraphSearchRequest
): Promise<GraphSearchResponse> {
  const response = await transport.requestJson<{
    results: Array<{
      id: number | string;
      score: number;
      payload?: Record<string, unknown> | null;
    }>;
  }>(
    'POST',
    `${collectionPath(collection)}/graph/search`,
    {
      vector: toNumberArray(request.vector),
      top_k: request.k ?? 10,
    }
  );
  throwOnError(response, `Collection '${collection}'`);
  const found = arrayField<{ id: number | string; score: number; payload?: Record<string, unknown> | null }>(
    response.data,
    'results',
    `the graph search of collection '${collection}'`
  );
  const items: GraphSearchResultItem[] = found.map(
    (r) => ({
      id: idToGraphId(r.id),
      score: r.score,
      payload: r.payload,
    })
  );
  return { results: items };
}
