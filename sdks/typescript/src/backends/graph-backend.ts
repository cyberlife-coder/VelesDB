/**
 * Graph Backend operations for VelesDB REST API.
 *
 * Extracted from rest.ts to keep file size manageable.
 * Implements: addEdge, getEdges, traverseGraph, getNodeDegree,
 * createGraphCollection.
 */

import type {
  AddEdgeRequest,
  AddEdgesBatchResponse,
  GetEdgesOptions,
  GraphEdge,
  GraphNodeId,
  TraverseRequest,
  TraverseParallelRequest,
  TraverseResponse,
  DegreeResponse,
  GraphCollectionConfig,
  RelateRequest,
  RelateResponse,
  RelationsResponse,
} from '../types';
import type { BaseTransport } from './shared';
import { throwOnError, collectionPath, isAddressedResourceAbsent } from './shared';
import { EdgeNotFoundError } from '../errors';
import { ValidationError } from '../types';
import { parsePointId } from './point-id';
import { answerOf, arrayField, countField, idField } from './response-fields';

/** Minimal transport interface for graph operations. */
export type GraphTransport = BaseTransport;

/** An edge as the server takes it, each id read by the gate. */
function edgeWire(edge: AddEdgeRequest): Record<string, unknown> {
  return {
    id: parsePointId(edge.id, 'Edge ID'),
    source: parsePointId(edge.source, 'Edge source'),
    target: parsePointId(edge.target, 'Edge target'),
    label: edge.label,
    properties: edge.properties ?? {},
  };
}

export async function addEdge(
  transport: GraphTransport,
  collection: string,
  edge: AddEdgeRequest
): Promise<void> {
  const response = await transport.requestJson(
    'POST',
    `${collectionPath(collection)}/graph/edges`,
    edgeWire(edge)
  );

  throwOnError(response, `Collection '${collection}'`);
}

/**
 * `POST /collections/{name}/graph/edges/batch` — insert many edges at once.
 *
 * Edges whose ID already exists (in the request or the graph) are silently
 * skipped server-side; compare `added` against `edges.length` to detect them.
 */
export async function addEdgesBatch(
  transport: GraphTransport,
  collection: string,
  edges: AddEdgeRequest[]
): Promise<AddEdgesBatchResponse> {
  const body = { edges: edges.map(edgeWire) };
  const response = await transport.requestJson<{ added: number }>(
    'POST',
    `${collectionPath(collection)}/graph/edges/batch`,
    body
  );

  throwOnError(response, `Collection '${collection}'`);
  return { added: countField(response.data, 'added', `the edges added to collection '${collection}'`) };
}

/**
 * Raw wire shape of an edge from the server.
 *
 * `id`/`source`/`target` arrive as **strings** because the server's
 * `EdgeResponse` struct uses `serialize_id_as_string` to avoid
 * JavaScript `Number.MAX_SAFE_INTEGER` precision loss on u64 values.
 * The `toGraphEdge` helper preserves string IDs so u64 values above
 * `Number.MAX_SAFE_INTEGER` remain exact in JavaScript.
 */
interface EdgeWire {
  id: number | string;
  source: number | string;
  target: number | string;
  label: string;
  properties?: Record<string, unknown>;
}

function toGraphEdge(e: EdgeWire): GraphEdge {
  return {
    id: e.id,
    source: e.source,
    target: e.target,
    label: e.label,
    properties: e.properties,
  };
}

/**
 * Raw wire shape of a traverse / traverse-parallel response.
 *
 * `target_id` and `path` arrive as `number | string` to preserve u64 node IDs
 * above `Number.MAX_SAFE_INTEGER` (see {@link EdgeWire}).
 */
interface TraverseWire {
  results: Array<{ target_id: number | string; depth: number; path: Array<number | string> }>;
  has_more: boolean;
  stats: { visited: number; depth_reached: number };
}

/** Maps a raw traverse wire response to the public {@link TraverseResponse}. */
function toTraverseResponse(answer: unknown, collection: string): TraverseResponse {
  const data = answerOf<TraverseWire>(answer, `the traversal of collection '${collection}'`, {
    results: 'list',
    has_more: 'flag',
    'stats.visited': 'count',
    'stats.depth_reached': 'count',
  });
  return {
    results: data.results.map(r => ({
      targetId: r.target_id,
      depth: r.depth,
      path: r.path,
    })),
    hasMore: data.has_more,
    stats: {
      visited: data.stats.visited,
      depthReached: data.stats.depth_reached,
    },
  };
}

export async function getEdges(
  transport: GraphTransport,
  collection: string,
  options?: GetEdgesOptions
): Promise<GraphEdge[]> {
  const queryParams = options?.label ? `?label=${encodeURIComponent(options.label)}` : '';

  const response = await transport.requestJson<{ edges: EdgeWire[]; count: number }>(
    'GET',
    `${collectionPath(collection)}/graph/edges${queryParams}`
  );

  throwOnError(response, `Collection '${collection}'`);

  return arrayField<EdgeWire>(response.data, 'edges', `the edges of collection '${collection}'`).map(toGraphEdge);
}

/**
 * The traversal bounds a request sets, in wire form. A bound left out is not
 * sent, so the server applies core's traversal default rather than a copy of
 * it kept here.
 */
function traversalBounds(request: { maxDepth?: number; limit?: number }): Record<string, number> {
  const bounds: Record<string, number> = {};
  if (request.maxDepth !== undefined) bounds.max_depth = request.maxDepth;
  if (request.limit !== undefined) bounds.limit = request.limit;
  return bounds;
}

export async function traverseGraph(
  transport: GraphTransport,
  collection: string,
  request: TraverseRequest
): Promise<TraverseResponse> {
  const response = await transport.requestJson<TraverseWire>(
    'POST',
    `${collectionPath(collection)}/graph/traverse`,
    {
      source: parsePointId(request.source, 'Source node ID'),
      strategy: request.strategy ?? 'bfs',
      ...traversalBounds(request),
      rel_types: request.relTypes ?? [],
    }
  );

  throwOnError(response, `Collection '${collection}'`);

  return toTraverseResponse(response.data, collection);
}

/**
 * The degree of a node. A node with no edge answers `0`/`0`, so a response
 * that does not carry both counts is refused (`INVALID_RESPONSE`) rather
 * than read as an isolated node.
 */
export async function getNodeDegree(
  transport: GraphTransport,
  collection: string,
  nodeId: GraphNodeId
): Promise<DegreeResponse> {
  const node = parsePointId(nodeId, 'Node ID');
  const response = await transport.requestJson<{ in_degree?: unknown; out_degree?: unknown }>(
    'GET',
    `${collectionPath(collection)}/graph/nodes/${node}/degree`
  );

  throwOnError(response, `Collection '${collection}'`);

  const what = `the degree of node ${node} of collection '${collection}'`;
  return {
    inDegree: countField(response.data, 'in_degree', what),
    outDegree: countField(response.data, 'out_degree', what),
  };
}

/**
 * The `graph_schema` velesdb-server deserializes as `velesdb_core::GraphSchema`
 * (pinned by `conformance/graph_schema_wire_cases.json`). Core keeps the types
 * of a schemaless schema but never checks them, so declaring any there is
 * refused rather than sent to be ignored.
 */
function graphSchemaWire(config: GraphCollectionConfig | undefined): Record<string, unknown> {
  const nodeTypes = config?.nodeTypes ?? [];
  const edgeTypes = config?.edgeTypes ?? [];
  const schemaless = (config?.schemaMode ?? 'schemaless') === 'schemaless';
  if (schemaless && (nodeTypes.length > 0 || edgeTypes.length > 0)) {
    throw new ValidationError(
      "nodeTypes and edgeTypes apply to a strict graph only: set schemaMode: 'strict'"
    );
  }
  return {
    schemaless,
    node_types: nodeTypes.map((t) => ({ name: t.name, properties: t.properties ?? {} })),
    edge_types: edgeTypes.map((t) => ({
      name: t.name,
      from_type: t.fromType,
      to_type: t.toType,
      properties: t.properties ?? {},
    })),
  };
}

export async function createGraphCollection(
  transport: GraphTransport,
  name: string,
  config?: GraphCollectionConfig
): Promise<void> {
  const response = await transport.requestJson('POST', '/collections', {
    name,
    collection_type: 'graph',
    dimension: config?.dimension,
    metric: config?.metric ?? 'cosine',
    graph_schema: graphSchemaWire(config),
  });

  throwOnError(response);
}

export async function traverseParallel(
  transport: GraphTransport,
  collection: string,
  request: TraverseParallelRequest
): Promise<TraverseResponse> {
  const response = await transport.requestJson<TraverseWire>(
    'POST',
    `${collectionPath(collection)}/graph/traverse/parallel`,
    {
      sources: request.sources.map((source) => parsePointId(source, 'Source node ID')),
      ...traversalBounds(request),
      rel_types: request.relTypes ?? [],
    }
  );

  throwOnError(response, `Collection '${collection}'`);

  return toTraverseResponse(response.data, collection);
}

/** Wire shape of a RelateResponse from the server. */
interface RelateWire {
  edge_id: number | string;
}

/** Wire shape of a RelationEdge from the server. */
interface RelationEdgeWire {
  id: number | string;
  source: number | string;
  target: number | string;
  rel_type: string;
  properties?: Record<string, unknown>;
}

/** Wire shape of a RelationsResponse from the server. */
interface RelationsWire {
  edges: RelationEdgeWire[];
  count: number;
}

/** Create a typed relation edge between two points. Returns the allocated edge ID. */
export async function relate(
  transport: GraphTransport,
  collection: string,
  req: RelateRequest
): Promise<RelateResponse> {
  const response = await transport.requestJson<RelateWire>(
    'POST',
    `${collectionPath(collection)}/relations`,
    {
      source: parsePointId(req.source, 'Relation source'),
      target: parsePointId(req.target, 'Relation target'),
      rel_type: req.relType,
      properties: req.properties ?? {},
    }
  );

  throwOnError(response, `Collection '${collection}'`);

  return { edgeId: idField(response.data, 'edge_id', `the relation created in collection '${collection}'`) };
}

/** Remove a relation edge by ID. Returns `true` if removed. */
export async function unrelate(
  transport: GraphTransport,
  collection: string,
  edgeId: GraphNodeId
): Promise<boolean> {
  const response = await transport.requestJson(
    'DELETE',
    `${collectionPath(collection)}/relations/${parsePointId(edgeId, 'Edge ID')}`
  );

  return !isAddressedResourceAbsent(response, EdgeNotFoundError);
}

/** List outgoing relation edges for a point. */
export async function getRelations(
  transport: GraphTransport,
  collection: string,
  pointId: GraphNodeId
): Promise<RelationsResponse> {
  const response = await transport.requestJson<RelationsWire>(
    'GET',
    `${collectionPath(collection)}/points/${parsePointId(pointId)}/relations`
  );

  throwOnError(response, `Collection '${collection}'`);

  const raw = answerOf<RelationsWire>(
    response.data,
    `the relations of point ${String(pointId)} of collection '${collection}'`,
    { edges: 'list', count: 'count' }
  );
  return {
    edges: raw.edges.map(e => ({
      id: e.id,
      source: e.source,
      target: e.target,
      relType: e.rel_type,
      properties: e.properties,
    })),
    count: raw.count,
  };
}

/** Durably set (or refresh) the TTL of a point. */
export async function setTtlDurable(
  transport: GraphTransport,
  collection: string,
  pointId: GraphNodeId,
  ttlSeconds: number
): Promise<void> {
  const response = await transport.requestJson(
    'PATCH',
    `${collectionPath(collection)}/points/${parsePointId(pointId)}/ttl`,
    { ttl_seconds: ttlSeconds }
  );

  throwOnError(response, `Collection '${collection}'`);
}
