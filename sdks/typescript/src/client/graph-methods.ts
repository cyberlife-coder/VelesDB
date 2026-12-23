/**
 * VelesDB Client - Graph operation methods
 *
 * Standalone functions implementing knowledge graph operations
 * (edges, traversal, degree, graph collections, and Wave 4 graph
 * endpoints) for the VelesDB client class.
 * @packageDocumentation
 */

import type {
  IVelesDBBackend,
  IVelesDBMaintenanceBackend,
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
  ListNodesResponse,
  GetNodeEdgesOptions,
  NodePayloadResponse,
  GraphSearchRequest,
  GraphSearchResponse,
  MatchQueryOptions,
  MatchQueryResponse,
  RelateRequest,
  RelateResponse,
  RelationsResponse,
} from '../types';
import { ValidationError, VelesDBError } from '../types';
import { requireNonEmptyString } from './validation';
import { parsePointId } from '../backends/point-id';

/** Read the three ids of an edge through the id gate, before any backend call. */
function requireEdgeIds(edge: AddEdgeRequest): void {
  parsePointId(edge.id, 'Edge ID');
  parsePointId(edge.source, 'Edge source');
  parsePointId(edge.target, 'Edge target');
}

/** Add an edge to the collection's knowledge graph. */
export function addEdge(
  backend: IVelesDBBackend,
  collection: string,
  edge: AddEdgeRequest
): Promise<void> {
  if (!edge.label || typeof edge.label !== 'string') {
    throw new ValidationError('Edge label is required and must be a string');
  }

  requireEdgeIds(edge);

  return backend.addEdge(collection, edge);
}

/**
 * Add many edges at once (`POST .../graph/edges/batch`).
 *
 * The backend method is optional on `IVelesDBBackend`: a backend that cannot
 * serve the route leaves it undefined and the call refuses with a typed
 * `NOT_SUPPORTED`, same code as the WASM stubs.
 */
export function addEdgesBatch(
  backend: IVelesDBBackend,
  collection: string,
  edges: AddEdgeRequest[]
): Promise<AddEdgesBatchResponse> {
  requireNonEmptyString(collection, 'Collection');
  const ops = backend as IVelesDBMaintenanceBackend;
  if (!ops.addEdgesBatch) {
    throw new VelesDBError(
      'addEdgesBatch is not supported by this backend. Use REST backend.',
      'NOT_SUPPORTED'
    );
  }
  if (!Array.isArray(edges)) {
    throw new ValidationError('Edges must be an array');
  }
  for (const edge of edges) {
    if (!edge.label || typeof edge.label !== 'string') {
      throw new ValidationError('Edge label is required and must be a string');
    }
    requireEdgeIds(edge);
  }
  return ops.addEdgesBatch(collection, edges);
}

/** Get edges from the collection's knowledge graph. */
export function getEdges(
  backend: IVelesDBBackend,
  collection: string,
  options?: GetEdgesOptions
): Promise<GraphEdge[]> {
  return backend.getEdges(collection, options);
}

/** Traverse the graph using BFS or DFS from a source node. */
export function traverseGraph(
  backend: IVelesDBBackend,
  collection: string,
  request: TraverseRequest
): Promise<TraverseResponse> {
  parsePointId(request.source, 'Source node ID');

  if (request.strategy && !['bfs', 'dfs'].includes(request.strategy)) {
    throw new ValidationError("Strategy must be 'bfs' or 'dfs'");
  }

  return backend.traverseGraph(collection, request);
}

/** Multi-source parallel BFS traversal with deduplication. */
export function traverseParallel(
  backend: IVelesDBBackend,
  collection: string,
  request: TraverseParallelRequest
): Promise<TraverseResponse> {
  if (!Array.isArray(request.sources) || request.sources.length === 0) {
    throw new ValidationError('At least one source node ID is required');
  }
  for (const source of request.sources) {
    parsePointId(source, 'Source node ID');
  }

  return backend.traverseParallel(collection, request);
}

/** Get the in-degree and out-degree of a node. */
export function getNodeDegree(
  backend: IVelesDBBackend,
  collection: string,
  nodeId: GraphNodeId
): Promise<DegreeResponse> {
  parsePointId(nodeId, 'Node ID');
  return backend.getNodeDegree(collection, nodeId);
}

/** Create a graph collection. */
export function createGraphCollection(
  backend: IVelesDBBackend,
  name: string,
  config?: GraphCollectionConfig
): Promise<void> {
  requireNonEmptyString(name, 'Collection name');
  return backend.createGraphCollection(name, config);
}

/** Execute a VelesQL `MATCH (...)` graph query scoped to a collection. */
export function matchQuery(
  backend: IVelesDBBackend,
  collection: string,
  queryString: string,
  params?: Record<string, unknown>,
  options?: MatchQueryOptions
): Promise<MatchQueryResponse> {
  requireNonEmptyString(collection, 'Collection');
  requireNonEmptyString(queryString, 'Query string');
  return backend.matchQuery(collection, queryString, params, options);
}

/** Remove a graph edge by ID. Returns `true` if removed, `false` if not found. */
export function removeEdge(
  backend: IVelesDBBackend,
  collection: string,
  edgeId: GraphNodeId
): Promise<boolean> {
  requireNonEmptyString(collection, 'Collection');
  parsePointId(edgeId, 'Edge ID');
  return backend.removeEdge(collection, edgeId);
}

/** Total edge count in a graph collection. */
export function getEdgeCount(
  backend: IVelesDBBackend,
  collection: string
): Promise<number> {
  requireNonEmptyString(collection, 'Collection');
  return backend.getEdgeCount(collection);
}

/** List every node ID in a graph collection. */
export function listNodes(
  backend: IVelesDBBackend,
  collection: string
): Promise<ListNodesResponse> {
  requireNonEmptyString(collection, 'Collection');
  return backend.listNodes(collection);
}

/** Get edges adjacent to a node (filterable by direction + label). */
export function getNodeEdges(
  backend: IVelesDBBackend,
  collection: string,
  nodeId: GraphNodeId,
  options?: GetNodeEdgesOptions
): Promise<GraphEdge[]> {
  requireNonEmptyString(collection, 'Collection');
  parsePointId(nodeId, 'Node ID');
  return backend.getNodeEdges(collection, nodeId, options);
}

/** Read the JSON payload attached to a graph node. */
export function getNodePayload(
  backend: IVelesDBBackend,
  collection: string,
  nodeId: GraphNodeId
): Promise<NodePayloadResponse> {
  requireNonEmptyString(collection, 'Collection');
  parsePointId(nodeId, 'Node ID');
  return backend.getNodePayload(collection, nodeId);
}

/** Upsert (create or replace) the JSON payload of a graph node. */
export function upsertNodePayload(
  backend: IVelesDBBackend,
  collection: string,
  nodeId: GraphNodeId,
  payload: Record<string, unknown>
): Promise<void> {
  requireNonEmptyString(collection, 'Collection');
  parsePointId(nodeId, 'Node ID');
  return backend.upsertNodePayload(collection, nodeId, payload);
}

/** Vector similarity search scoped to graph nodes only. */
export function graphSearch(
  backend: IVelesDBBackend,
  collection: string,
  request: GraphSearchRequest
): Promise<GraphSearchResponse> {
  requireNonEmptyString(collection, 'Collection');
  return backend.graphSearch(collection, request);
}

/** Create a typed relation edge between two points. Returns the allocated edge ID. */
export function relate(
  backend: IVelesDBBackend,
  collection: string,
  req: RelateRequest
): Promise<RelateResponse> {
  requireNonEmptyString(collection, 'Collection');
  if (!req.relType || typeof req.relType !== 'string') {
    throw new ValidationError('Relation type is required and must be a string');
  }
  parsePointId(req.source, 'Relation source');
  parsePointId(req.target, 'Relation target');
  return backend.relate(collection, req);
}

/** Remove a relation edge by ID. Returns `true` if removed. */
export function unrelate(
  backend: IVelesDBBackend,
  collection: string,
  edgeId: GraphNodeId
): Promise<boolean> {
  requireNonEmptyString(collection, 'Collection');
  parsePointId(edgeId, 'Edge ID');
  return backend.unrelate(collection, edgeId);
}

/** List outgoing relation edges for a point. */
export function getRelations(
  backend: IVelesDBBackend,
  collection: string,
  pointId: GraphNodeId
): Promise<RelationsResponse> {
  requireNonEmptyString(collection, 'Collection');
  parsePointId(pointId);
  return backend.getRelations(collection, pointId);
}

/** Durably set (or refresh) the TTL of a point. */
export function setTtlDurable(
  backend: IVelesDBBackend,
  collection: string,
  pointId: GraphNodeId,
  ttlSeconds: number
): Promise<void> {
  requireNonEmptyString(collection, 'Collection');
  parsePointId(pointId);
  if (typeof ttlSeconds !== 'number' || ttlSeconds < 0) {
    throw new ValidationError('ttlSeconds must be a non-negative number');
  }
  return backend.setTtlDurable(collection, pointId, ttlSeconds);
}
