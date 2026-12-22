/**
 * The ids of the streaming, SSE and agent-memory methods go through the gate.
 *
 * `streamInsert` and `streamUpsertPoints` read a point id per document,
 * `streamTraverse` a start node, `storeSemanticFact` the id of the fact. Each
 * read was already `parsePointId`, and no test said so: every gate of the
 * four could be removed with the suite still green, because the streaming
 * tests run on a stand-in transport that has its own id reader and the
 * delegation tests only ever pass a valid id.
 *
 * These run the real `RestBackend` (so the transport it builds is the one
 * under test) and the real client over a recording backend.
 */

import { describe, it, expect, vi, beforeEach } from 'vitest';
import { RestBackend } from '../src/backends/rest';
import { VelesDB } from '../src/client';
import { ValidationError } from '../src/types';
import type { IVelesDBBackend, VectorDocument } from '../src/types';
import { REFUSED_IDS } from './helpers/refused-ids';

const mockFetch = vi.fn();
global.fetch = mockFetch;

const doc = (id: unknown): VectorDocument => ({ id, vector: [0.1, 0.2] }) as VectorDocument;

/** Drain an async iterable: `streamTraverse` reads its request on the first pull. */
async function drain(events: AsyncIterable<unknown>): Promise<void> {
  const pull = events[Symbol.asyncIterator]();
  while (!(await pull.next()).done) {
    // nothing to keep
  }
}

type BackendCall = (backend: RestBackend, id: unknown) => Promise<unknown>;

/** One row per id a REST streaming or agent-memory function reads. */
const REST_ID_INPUTS: ReadonlyArray<[string, BackendCall]> = [
  ['streamInsert', (b, id) => b.streamInsert('c', [doc(id)])],
  ['streamUpsertPoints', (b, id) => b.streamUpsertPoints('c', [doc(1), doc(id)])],
  ['streamTraverse startNode', (b, id) => drain(b.streamTraverse('c', { startNode: id as number }))],
  [
    'storeSemanticFact',
    (b, id) => b.storeSemanticFact('c', { id: id as number, text: 't', embedding: [0.1, 0.2] }),
  ],
];

describe.each(REST_ID_INPUTS)('RestBackend.%s', (_name, call) => {
  let backend: RestBackend;

  beforeEach(async () => {
    mockFetch.mockReset();
    mockFetch.mockResolvedValue({ ok: true, status: 200, json: () => Promise.resolve({ status: 'ok' }) });
    backend = new RestBackend('http://localhost:8080', 'key');
    await backend.init();
    mockFetch.mockClear();
  });

  it.each(REFUSED_IDS)('refuses %s before any request', async (_what, id) => {
    await expect(call(backend, id)).rejects.toBeInstanceOf(ValidationError);
    expect(mockFetch).not.toHaveBeenCalled();
  });
});

describe('the client reads every id of a stream before it hands the batch over', () => {
  const backend = {
    capabilities: () => ({ namedSparseIndexes: true }),
    streamInsert: vi.fn(() => Promise.resolve()),
    streamUpsertPoints: vi.fn(() => Promise.resolve({ upserted: 0, errors: 0 })),
  };
  const db = new VelesDB({ backend: 'rest', url: 'http://localhost:8080' });
  Object.assign(db as unknown as { backend: IVelesDBBackend; initialized: boolean }, {
    backend: backend as unknown as IVelesDBBackend,
    initialized: true,
  });

  beforeEach(() => {
    backend.streamInsert.mockClear();
    backend.streamUpsertPoints.mockClear();
  });

  it.each(REFUSED_IDS)('streamInsert refuses a batch holding %s, whole', async (_what, id) => {
    await expect(db.streamInsert('c', [doc(1), doc(id)])).rejects.toBeInstanceOf(ValidationError);
    expect(backend.streamInsert).not.toHaveBeenCalled();
  });

  it.each(REFUSED_IDS)('streamUpsertPoints refuses a batch holding %s, whole', async (_what, id) => {
    await expect(db.streamUpsertPoints('c', [doc(1), doc(id)])).rejects.toBeInstanceOf(ValidationError);
    expect(backend.streamUpsertPoints).not.toHaveBeenCalled();
  });
});

describe('an id the gate accepts leaves a stream as the integer it names', () => {
  let backend: RestBackend;

  beforeEach(async () => {
    mockFetch.mockReset();
    mockFetch.mockResolvedValue({
      ok: true,
      status: 200,
      // Both answers at once: `/health`'s `status`, and `/points/stream`'s counts.
      json: () =>
        Promise.resolve({
          status: 'ok',
          message: 'Stream processed',
          inserted: 1,
          malformed: 0,
          failed_upserts: 0,
          network_errors: 0,
        }),
    });
    backend = new RestBackend('http://localhost:8080', 'key');
    await backend.init();
    mockFetch.mockClear();
  });

  it('streamInsert sends the decimal string as its number', async () => {
    await backend.streamInsert('c', [doc('007')]);
    const [, init] = mockFetch.mock.calls[0] as [string, RequestInit];
    expect(JSON.parse(init.body as string)).toMatchObject({ id: 7 });
  });

  it('streamUpsertPoints writes the id it read on the line', async () => {
    await backend.streamUpsertPoints('c', [doc('0042')]);
    const [, init] = mockFetch.mock.calls[0] as [string, RequestInit];
    expect(JSON.parse(String(init.body).trim())).toMatchObject({ id: 42 });
  });
});
