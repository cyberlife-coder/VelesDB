/**
 * Each field a REST answer method returns as required is read, one by one.
 *
 * `rest-answers.test.ts` refuses bodies that are not answers at all. This
 * file takes the server's real answer for each method (the shapes of
 * `crates/velesdb-server/src/handlers` and `velesdb_core::api_types`), checks
 * it is read, then removes each required field in turn — nested ones
 * included — and expects `INVALID_RESPONSE` naming that field. A field the
 * wire allows to be `null` is `null` in the good answer, so it stays read as
 * such.
 */

import { describe, it, expect, vi, afterEach } from 'vitest';
import { RestBackend } from '../src/backends/rest';

type Call = (b: RestBackend) => Promise<unknown>;

const v = [0.1, 0.2];
const META = { velesql_contract_version: '3.0.0', count: 1 };
const STATS = {
  total_points: 6,
  total_size_bytes: 169,
  row_count: 6,
  deleted_count: 0,
  avg_row_size_bytes: 28,
  payload_size_bytes: 169,
  last_analyzed_epoch_ms: null,
  column_stats: {},
  index_stats: {},
};
const GUARDRAILS = {
  max_depth: 10,
  max_cardinality: 100000,
  memory_limit_bytes: 104857600,
  timeout_ms: 30000,
  rate_limit_qps: 100,
  circuit_failure_threshold: 5,
  circuit_recovery_seconds: 30,
};
const TRAVERSE = { results: [], has_more: false, stats: { visited: 0, depth_reached: 0 } };
const EXPLAIN = {
  query: 'SELECT * FROM c LIMIT 1',
  query_type: 'SELECT',
  collection: 'c',
  plan: [],
  estimated_cost: { uses_index: false, index_name: null, selectivity: 1, complexity: 'O(n)' },
  features: {
    has_vector_search: false,
    has_filter: false,
    has_order_by: false,
    has_group_by: false,
    has_aggregation: false,
    has_join: false,
    has_fusion: false,
    limit: 1,
    offset: null,
  },
};
const SANITY = {
  collection: 'c',
  dimension: 4,
  metric: 'cosine',
  point_count: 6,
  is_empty: false,
  checks: { has_vectors: true, search_ready: true, dimension_configured: true },
  diagnostics: {
    search_requests_total: 0,
    dimension_mismatch_total: 0,
    empty_search_results_total: 0,
    filter_parse_errors_total: 0,
  },
  hints: [],
};

/** Method, the server's answer, and the fields it must carry. */
const FIELDS: ReadonlyArray<[string, Call, Record<string, unknown>, string[]]> = [
  ['getCollection', (b) => b.getCollection('c'),
    { name: 'c', dimension: 4, metric: 'cosine', point_count: 6, storage_mode: 'full' },
    ['name', 'dimension', 'metric', 'point_count']],
  ['get', (b) => b.get('c', 1), { id: '1', vector: v, payload: null }, ['id', 'vector']],
  ['upsertBatchRaw', (b) => b.upsertBatchRaw('c', [{ id: 1, vector: v }]),
    { message: 'Points upserted', count: 1 }, ['count']],
  ['rebuildIndex', (b) => b.rebuildIndex('c'),
    { message: 'Index rebuilt', collection: 'c', compacted_entries: 0 },
    ['message', 'collection', 'compacted_entries']],
  ['getGuardrails', (b) => b.getGuardrails(), GUARDRAILS, Object.keys(GUARDRAILS)],
  ['updateGuardrails', (b) => b.updateGuardrails({ maxDepth: 10 }), GUARDRAILS, Object.keys(GUARDRAILS)],
  ['aggregate', (b) => b.aggregate('SELECT COUNT(*) FROM c'),
    { result: { count: 6 }, timing_ms: 0.9, meta: META },
    ['result', 'timing_ms', 'meta.velesql_contract_version', 'meta.count']],
  ['matchQuery', (b) => b.matchQuery('g', 'MATCH (a) RETURN a'),
    { results: [], took_ms: 1, count: 0, meta: { velesql_contract_version: '3.0.0' } },
    ['results', 'took_ms', 'count', 'meta.velesql_contract_version']],
  ['listNodes', (b) => b.listNodes('g'), { node_ids: ['1'], count: 1 }, ['node_ids', 'count']],
  ['getNodePayload', (b) => b.getNodePayload('g', 1), { node_id: '1', payload: null }, ['node_id', 'payload']],
  ['relate', (b) => b.relate('c', { source: 1, target: 2, relType: 'R' }), { edge_id: '1' }, ['edge_id']],
  ['getRelations', (b) => b.getRelations('c', 1), { edges: [], count: 0 }, ['edges', 'count']],
  ['traverseGraph', (b) => b.traverseGraph('g', { source: 1 }), TRAVERSE,
    ['results', 'has_more', 'stats.visited', 'stats.depth_reached']],
  ['traverseParallel', (b) => b.traverseParallel('g', { sources: [1] }), TRAVERSE,
    ['results', 'has_more', 'stats.visited', 'stats.depth_reached']],
  ['queryExplain', (b) => b.queryExplain('SELECT * FROM c LIMIT 1'), EXPLAIN, [
    'query', 'query_type', 'collection', 'plan',
    'estimated_cost.uses_index', 'estimated_cost.index_name', 'estimated_cost.selectivity',
    'estimated_cost.complexity', 'features.has_vector_search', 'features.has_filter',
    'features.has_order_by', 'features.has_group_by', 'features.has_aggregation',
    'features.has_join', 'features.has_fusion', 'features.limit', 'features.offset',
  ]],
  ['collectionSanity', (b) => b.collectionSanity('c'), SANITY, [
    'collection', 'dimension', 'metric', 'point_count', 'is_empty',
    'checks.has_vectors', 'checks.search_ready', 'checks.dimension_configured',
    'diagnostics.search_requests_total', 'diagnostics.dimension_mismatch_total',
    'diagnostics.empty_search_results_total', 'diagnostics.filter_parse_errors_total', 'hints',
  ]],
  ['scroll', (b) => b.scroll('c', {}), { points: [], next_cursor: null }, ['points', 'next_cursor']],
  ['dropIndex', (b) => b.dropIndex('c', 'L', 'p'),
    { message: 'Index deleted', label: 'L', property: 'p' }, ['label', 'property']],
  ['getCollectionStats', (b) => b.getCollectionStats('c'), STATS,
    Object.keys(STATS).filter((k) => !k.endsWith('_stats'))],
  ['analyzeCollection', (b) => b.analyzeCollection('c'), STATS,
    Object.keys(STATS).filter((k) => !k.endsWith('_stats'))],
  ['getCollectionConfig', (b) => b.getCollectionConfig('c'),
    { name: 'c', dimension: 4, metric: 'cosine', storage_mode: 'full', point_count: 6, metadata_only: false, schema_version: 2 },
    ['name', 'dimension', 'metric', 'storage_mode', 'point_count', 'metadata_only']],
  ['healthCheck', (b) => b.healthCheck(), { status: 'ok', version: '8.2.0' }, ['status', 'version']],
  ['readyCheck', (b) => b.readyCheck(), { status: 'ready', version: '8.2.0' }, ['status', 'version']],
  ['vacuumCollection', (b) => b.vacuumCollection('c'),
    { message: 'Index vacuumed', collection: 'c', compacted_entries: 0 },
    ['message', 'collection', 'compacted_entries']],
  ['compactCollection', (b) => b.compactCollection('c'),
    { message: 'Storage compacted', collection: 'c', bytes_reclaimed: 16 },
    ['message', 'collection', 'bytes_reclaimed']],
  ['reorderForLocality', (b) => b.reorderForLocality('c'),
    { message: 'Locality reordered', collection: 'c' }, ['message', 'collection']],
  ['collectionDiagnostics', (b) => b.collectionDiagnostics('c'),
    { has_vectors: true, search_ready: true, dimension_configured: true, point_count: 6, index_health: 'healthy' },
    ['has_vectors', 'search_ready', 'dimension_configured', 'point_count', 'index_health']],
  ['trainPq', (b) => b.trainPq('c'),
    { results: [{ id: 0, status: 'trained', type: 'pq' }], timing_ms: 1, took_ms: 1, rows_returned: 1, meta: META },
    ['results', 'results.0.status']],
  ['streamUpsertPoints', (b) => b.streamUpsertPoints('c', [{ id: 1, vector: v }]),
    { message: 'Stream processed', inserted: 1, malformed: 0, failed_upserts: 0, network_errors: 0 },
    ['message', 'inserted', 'malformed', 'failed_upserts', 'network_errors']],
];

function answerWith(body: unknown): void {
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => new Response(JSON.stringify(body), { status: 200 }))
  );
}

/** A deep copy of `body` without the field at the dotted `path`. */
function without(body: Record<string, unknown>, path: string): Record<string, unknown> {
  const copy = structuredClone(body);
  const keys = path.split('.');
  const leaf = keys.pop() as string;
  let parent: Record<string, unknown> = copy;
  for (const key of keys) parent = parent[key] as Record<string, unknown>;
  delete parent[leaf];
  return copy;
}

async function connected(): Promise<RestBackend> {
  answerWith({ status: 'ok', version: '8.2.0' });
  const backend = new RestBackend('http://stub');
  await backend.init();
  return backend;
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe.each(FIELDS)('%s', (_name, call, good, required) => {
  it('reads the server answer', async () => {
    const backend = await connected();
    answerWith(good);
    await expect(call(backend)).resolves.toBeDefined();
  });

  it.each(required)('refuses an answer without %s', async (path) => {
    const backend = await connected();
    answerWith(without(good, path));
    await expect(call(backend)).rejects.toMatchObject({
      code: 'INVALID_RESPONSE',
      message: expect.stringContaining(`carries no ${path} `),
    });
  });
});
