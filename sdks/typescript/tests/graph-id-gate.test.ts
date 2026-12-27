/**
 * Every graph, edge and relation id goes through the id gate.
 *
 * Before: the REST graph and relation functions forwarded ids as they came.
 * `removeEdge('kg', 2 ** 53 + 2)` requested `/graph/edges/9007199254740994`,
 * another edge than the one the caller meant; `'+7'`, `' 7 '`, `'1e3'`,
 * `'abc'`, `1.5`, `-1` all went on the wire; `setTtlDurable` interpolated its
 * point id the same way. The WASM backend refused some of them with another
 * error type. Now each id is read by `parsePointId` before any request, on
 * both backends, with one `ValidationError`.
 */

import { describe, it, expect, vi } from 'vitest';
import {
  addEdge,
  addEdgesBatch,
  relate,
  unrelate,
  getRelations,
  traverseGraph,
  traverseParallel,
  setTtlDurable,
} from '../src/backends/graph-backend';
import { removeEdge } from '../src/backends/missing-endpoints';
import { WasmGraph } from '../src/backends/wasm-graph';
import { parsePointId } from '../src/backends/point-id';
import type { BaseTransport } from '../src/backends/shared';
import { ValidationError } from '../src/types';
import { REFUSED_IDS } from './helpers/refused-ids';

type Call = (transport: BaseTransport, id: never) => Promise<unknown> | unknown;

const edge = (over: Record<string, unknown>) =>
  ({ id: 1, source: 2, target: 3, label: 'KNOWS', ...over }) as never;

/** One row per place a REST graph function takes an id from its caller. */
const ID_INPUTS: ReadonlyArray<[string, Call]> = [
  ['addEdge id', (t, id) => addEdge(t, 'kg', edge({ id }))],
  ['addEdge source', (t, id) => addEdge(t, 'kg', edge({ source: id }))],
  ['addEdge target', (t, id) => addEdge(t, 'kg', edge({ target: id }))],
  ['addEdgesBatch id', (t, id) => addEdgesBatch(t, 'kg', [edge({}), edge({ id })])],
  ['addEdgesBatch source', (t, id) => addEdgesBatch(t, 'kg', [edge({ source: id })])],
  ['addEdgesBatch target', (t, id) => addEdgesBatch(t, 'kg', [edge({ target: id })])],
  ['removeEdge', (t, id) => removeEdge(t, 'kg', id)],
  ['relate source', (t, id) => relate(t, 'kg', { source: id, target: 2, relType: 'R' })],
  ['relate target', (t, id) => relate(t, 'kg', { source: 1, target: id, relType: 'R' })],
  ['unrelate', (t, id) => unrelate(t, 'kg', id)],
  ['getRelations', (t, id) => getRelations(t, 'kg', id)],
  ['traverseGraph source', (t, id) => traverseGraph(t, 'kg', { source: id })],
  ['traverseParallel sources', (t, id) => traverseParallel(t, 'kg', { sources: [1, id] })],
  ['setTtlDurable', (t, id) => setTtlDurable(t, 'kg', id, 10)],
];

function transport(data: unknown = {}): BaseTransport & { requestJson: ReturnType<typeof vi.fn> } {
  return { requestJson: vi.fn().mockResolvedValue({ data }) };
}

describe.each(ID_INPUTS)('%s', (_name, call) => {
  it.each(REFUSED_IDS)('refuses %s before any request', async (_what, id) => {
    const t = transport();
    await expect((async () => call(t, id as never))()).rejects.toBeInstanceOf(ValidationError);
    expect(t.requestJson).not.toHaveBeenCalled();
  });
});

describe('an id the gate accepts leaves the SDK as the integer it names', () => {
  const big = '9007199254740993';

  it('in a path', async () => {
    const t = transport();
    await removeEdge(t, 'kg', '007');
    await unrelate(t, 'kg', big);
    await setTtlDurable(t, 'kg', '42', 10);
    await getRelations(transport({ edges: [], count: 0 }), 'kg', 5);
    expect(t.requestJson.mock.calls.map((c) => c[1])).toEqual([
      '/collections/kg/graph/edges/7',
      `/collections/kg/relations/${big}`,
      '/collections/kg/points/42/ttl',
    ]);
  });

  it('in a body, exact past the safe range', async () => {
    const t = transport({ added: 1 });
    await addEdge(t, 'kg', edge({ id: big, source: '007', target: 3 }));
    expect(t.requestJson.mock.calls[0]?.[2]).toMatchObject({ id: big, source: 7, target: 3 });
    await traverseParallel(
      transport({ results: [], has_more: false, stats: { visited: 0, depth_reached: 0 } }),
      'kg',
      { sources: ['1', big] }
    );
  });
});

describe('an edge id is refused in the same words by both backends', () => {
  const db = { addEdge: vi.fn(), getEdges: vi.fn(), removeEdge: vi.fn(), edgeCount: vi.fn(), executeCollectionMatch: vi.fn() };
  const graph = WasmGraph.create(
    { velesqlContractVersion: () => '3.0.0' } as unknown as Parameters<typeof WasmGraph.create>[0],
    db as unknown as Parameters<typeof WasmGraph.create>[1],
    () => true
  )!;

  const message = async (run: () => unknown): Promise<string> => {
    try { await run(); } catch (err) { return (err as Error).message; }
    throw new Error('not refused');
  };

  it.each(REFUSED_IDS)('removeEdge, for %s', async (_what, id) => {
    const rest = await message(() => removeEdge(transport(), 'kg', id as never));
    expect(await message(() => graph.removeEdge('kg', id as never))).toBe(rest);
    expect(rest).toBe(await message(() => parsePointId(id, 'Edge ID')));
  });

  it.each(['id', 'source', 'target'] as const)('addEdge %s', async (field) => {
    const rest = await message(() => addEdge(transport(), 'kg', edge({ [field]: 'abc' })));
    expect(await message(() => graph.addEdge('kg', edge({ [field]: 'abc' })))).toBe(rest);
  });

  it('never reaches the binding', () => {
    expect(db.addEdge).not.toHaveBeenCalled();
    expect(db.removeEdge).not.toHaveBeenCalled();
  });
});
