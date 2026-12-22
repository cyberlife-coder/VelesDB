/**
 * Every REST method that returns what the server answered reads that answer.
 *
 * `response-fields.test.ts` pins the reader on the methods it was first
 * applied to. This file holds the claim for the whole REST backend: each
 * public method of `RestBackend` is classified here, either as one that
 * returns a server answer (it must refuse a 200 that is not one with
 * `INVALID_RESPONSE`) or as one that returns nothing read from a body (it
 * must not need one). A method added to the backend and not classified fails
 * the first test, so the claim cannot go stale.
 *
 * The bodies are what a proxy, a gateway or a test double answers in place
 * of the server: `{}`, an HTML page and an empty body, all with status 200,
 * through the real transport (`fetch` is the only stub).
 */

import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { RestBackend } from '../src/backends/rest';
import { ConnectionError, VelesDBError } from '../src/types';

type Call = (b: RestBackend) => Promise<unknown>;

const v = [0.1, 0.2];
const edge = { id: 1, source: 2, target: 3, label: 'L' };
const doc = { id: 1, vector: v };

async function drain(stream: AsyncIterable<unknown>): Promise<unknown[]> {
  const out: unknown[] = [];
  for await (const event of stream) out.push(event);
  return out;
}

/** The methods that return what the server answered. */
const ANSWERS: Record<string, Call> = {
  getCollection: (b) => b.getCollection('c'),
  listCollections: (b) => b.listCollections(),
  upsertBatchRaw: (b) => b.upsertBatchRaw('c', [doc]),
  bulkDelete: (b) => b.bulkDelete('c', [1]),
  get: (b) => b.get('c', 1),
  isEmpty: (b) => b.isEmpty('c'),
  rebuildIndex: (b) => b.rebuildIndex('c'),
  getGuardrails: (b) => b.getGuardrails(),
  updateGuardrails: (b) => b.updateGuardrails({ maxDepth: 3 }),
  aggregate: (b) => b.aggregate('SELECT COUNT(*) FROM c'),
  matchQuery: (b) => b.matchQuery('c', 'MATCH (a) RETURN a'),
  getEdgeCount: (b) => b.getEdgeCount('c'),
  listNodes: (b) => b.listNodes('c'),
  getNodeEdges: (b) => b.getNodeEdges('c', 1),
  getNodePayload: (b) => b.getNodePayload('c', 1),
  graphSearch: (b) => b.graphSearch('c', { vector: v }),
  relate: (b) => b.relate('c', { source: 1, target: 2, relType: 'R' }),
  getRelations: (b) => b.getRelations('c', 1),
  search: (b) => b.search('c', v),
  searchBatch: (b) => b.searchBatch('c', [{ vector: v }]),
  textSearch: (b) => b.textSearch('c', 'q'),
  hybridSearch: (b) => b.hybridSearch('c', v, 'q'),
  multiQuerySearch: (b) => b.multiQuerySearch('c', [v, v]),
  multiQuerySearchIds: (b) => b.multiQuerySearchIds('c', [v, v]),
  searchIds: (b) => b.searchIds('c', v),
  sparseSearchNamed: (b) => b.sparseSearchNamed('c', { 1: 0.5 }, 'idx'),
  query: (b) => b.query('c', 'SELECT * FROM c LIMIT 1'),
  queryExplain: (b) => b.queryExplain('SELECT * FROM c LIMIT 1'),
  collectionSanity: (b) => b.collectionSanity('c'),
  scroll: (b) => b.scroll('c', {}),
  addEdgesBatch: (b) => b.addEdgesBatch('c', [edge]),
  getEdges: (b) => b.getEdges('c'),
  traverseGraph: (b) => b.traverseGraph('c', { source: 1 }),
  traverseParallel: (b) => b.traverseParallel('c', { sources: [1] }),
  getNodeDegree: (b) => b.getNodeDegree('c', 1),
  streamTraverse: (b) => drain(b.streamTraverse('c', { startNode: 1 })),
  listIndexes: (b) => b.listIndexes('c'),
  hasIndex: (b) => b.hasIndex('c', 'L', 'p'),
  dropIndex: (b) => b.dropIndex('c', 'L', 'p'),
  getCollectionStats: (b) => b.getCollectionStats('c'),
  analyzeCollection: (b) => b.analyzeCollection('c'),
  getCollectionConfig: (b) => b.getCollectionConfig('c'),
  healthCheck: (b) => b.healthCheck(),
  readyCheck: (b) => b.readyCheck(),
  vacuumCollection: (b) => b.vacuumCollection('c'),
  compactCollection: (b) => b.compactCollection('c'),
  reorderForLocality: (b) => b.reorderForLocality('c'),
  collectionDiagnostics: (b) => b.collectionDiagnostics('c'),
  trainPq: (b) => b.trainPq('c'),
  streamUpsertPoints: (b) => b.streamUpsertPoints('c', [doc]),
  searchSemanticMemory: (b) => b.searchSemanticMemory('c', v),
  recallEpisodicEvents: (b) => b.recallEpisodicEvents('c', v),
  recallRecentEvents: (b) => b.recallRecentEvents('c'),
  recallOlderThanEvents: (b) => b.recallOlderThanEvents('c', 100),
  matchProceduralPatterns: (b) => b.matchProceduralPatterns('c', v),
};

/**
 * The methods that return nothing read from a body: `void`, a status-derived
 * boolean, or the id the SDK itself chose for the point it wrote.
 */
const NO_BODY: Record<string, Call> = {
  close: (b) => b.close(),
  createCollection: (b) => b.createCollection('c', { dimension: 2 }),
  deleteCollection: (b) => b.deleteCollection('c'),
  upsert: (b) => b.upsert('c', doc),
  upsertBatch: (b) => b.upsertBatch('c', [doc]),
  delete: (b) => b.delete('c', 1),
  flush: (b) => b.flush('c'),
  removeEdge: (b) => b.removeEdge('c', 1),
  upsertNodePayload: (b) => b.upsertNodePayload('c', 1, { a: 1 }),
  unrelate: (b) => b.unrelate('c', 1),
  setTtlDurable: (b) => b.setTtlDurable('c', 1, 60),
  addEdge: (b) => b.addEdge('c', edge),
  createGraphCollection: (b) => b.createGraphCollection('g'),
  createIndex: (b) => b.createIndex('c', { label: 'L', property: 'p' }),
  enableStreaming: (b) => b.enableStreaming('c'),
  streamInsert: (b) => b.streamInsert('c', [doc]),
  storeSemanticFact: (b) => b.storeSemanticFact('c', { id: 1, text: 't', embedding: v }),
  recordEpisodicEvent: (b) => b.recordEpisodicEvent('c', { eventType: 'e', data: {}, embedding: v }),
  storeProceduralPattern: (b) =>
    b.storeProceduralPattern('c', { name: 'p', steps: ['s'], embedding: v }),
};

/** Not a REST call: local state, or the connection itself (tested below). */
const NOT_A_CALL = new Set(['constructor', 'init', 'isInitialized', 'capabilities', 'ensureInitialized']);

/** What stands in for the server's answer, with status 200. */
const NOT_AN_ANSWER: ReadonlyArray<[string, string, string]> = [
  ['an empty object', '{}', 'application/json'],
  ['a proxy page', '<html>proxy</html>', 'text/html'],
  ['an empty body', '', 'application/json'],
];

function answerWith(body: string, contentType: string): void {
  vi.stubGlobal(
    'fetch',
    vi.fn(async () => new Response(body, { status: 200, headers: { 'content-type': contentType } }))
  );
}

async function connected(): Promise<RestBackend> {
  answerWith(JSON.stringify({ status: 'ok', version: '8.2.0' }), 'application/json');
  const backend = new RestBackend('http://stub');
  await backend.init();
  return backend;
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('the REST backend', () => {
  it('classifies every public method as an answer or as no body', () => {
    const methods = Object.getOwnPropertyNames(RestBackend.prototype).filter((m) => !NOT_A_CALL.has(m));
    const classified = new Set([...Object.keys(ANSWERS), ...Object.keys(NO_BODY)]);
    expect(methods.filter((m) => !classified.has(m))).toEqual([]);
    expect([...classified].filter((m) => !methods.includes(m))).toEqual([]);
  });
});

describe.each(Object.entries(ANSWERS))('%s', (_name, call) => {
  let backend: RestBackend;
  beforeEach(async () => {
    backend = await connected();
  });

  it.each(NOT_AN_ANSWER)('refuses %s with INVALID_RESPONSE', async (_what, body, type) => {
    answerWith(body, type);
    const error = await call(backend).then(
      (value) => ({ resolved: value }),
      (e: unknown) => e
    );
    expect(error).toBeInstanceOf(VelesDBError);
    expect(error).toMatchObject({ code: 'INVALID_RESPONSE' });
  });
});

describe.each(Object.entries(NO_BODY))('%s', (_name, call) => {
  let backend: RestBackend;
  beforeEach(async () => {
    backend = await connected();
  });

  it.each(NOT_AN_ANSWER)('needs no answer body (%s)', async (_what, body, type) => {
    answerWith(body, type);
    await expect(call(backend)).resolves.not.toThrow();
  });
});

describe('init', () => {
  it.each(NOT_AN_ANSWER)('does not take %s for a VelesDB server', async (_what, body, type) => {
    answerWith(body, type);
    const backend = new RestBackend('http://stub');
    const error = await backend.init().catch((e: unknown) => e);
    expect(error).toBeInstanceOf(ConnectionError);
    expect((error as ConnectionError).cause).toMatchObject({ code: 'INVALID_RESPONSE' });
    expect(backend.isInitialized()).toBe(false);
  });
});
