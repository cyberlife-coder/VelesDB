/**
 * A node-keyed graph method takes the ids `listNodes` returns.
 *
 * `listNodes` hands a node id back as the server wrote it: a decimal string,
 * exact past 2^53. `getNodeDegree`, `getNodeEdges`, `getNodePayload` and
 * `upsertNodePayload` were typed `nodeId: number` and interpolated what they
 * got, so the id of a node above `Number.MAX_SAFE_INTEGER` could not be
 * passed back without rounding it to another node's, and `getNodeDegree`
 * refused every string. They read their id through the gate like every
 * other graph method.
 */

import { describe, it, expect, vi } from 'vitest';
import { getNodeDegree } from '../src/backends/graph-backend';
import {
  getNodeEdges,
  getNodePayload,
  upsertNodePayload,
  listNodes,
} from '../src/backends/missing-endpoints';
import * as graphMethods from '../src/client/graph-methods';
import type { BaseTransport } from '../src/backends/shared';
import type { GraphNodeId, IVelesDBBackend } from '../src/types';
import { ValidationError } from '../src/types';
import { REFUSED_IDS } from './helpers/refused-ids';

function transport(data: unknown = {}): BaseTransport & { requestJson: ReturnType<typeof vi.fn> } {
  return { requestJson: vi.fn().mockResolvedValue({ data }) };
}

type Call = (t: BaseTransport, id: GraphNodeId) => Promise<unknown>;

const NODE_KEYED: ReadonlyArray<[string, Call, unknown]> = [
  ['getNodeDegree', (t, id) => getNodeDegree(t, 'kg', id), { in_degree: 1, out_degree: 2 }],
  ['getNodeEdges', (t, id) => getNodeEdges(t, 'kg', id), { edges: [], count: 0 }],
  ['getNodePayload', (t, id) => getNodePayload(t, 'kg', id), { node_id: '1', payload: null }],
  ['upsertNodePayload', (t, id) => upsertNodePayload(t, 'kg', id, { a: 1 }), {}],
];

const BIG = '9007199254740993';

describe.each(NODE_KEYED)('%s', (name, call, data) => {
  const segment = name === 'getNodeDegree' ? 'degree' : name === 'getNodeEdges' ? 'edges' : 'payload';

  it('asks for the node whose id listNodes returned, exact past 2^53', async () => {
    const listed = await listNodes(transport({ node_ids: [BIG], count: 1 }), 'kg');
    const t = transport(data);
    await call(t, listed.nodeIds[0]!);
    expect(t.requestJson.mock.calls[0]![1]).toBe(`/collections/kg/graph/nodes/${BIG}/${segment}`);
  });

  it('writes a number and its decimal string as the same node', async () => {
    const t = transport(data);
    await call(t, 7);
    await call(t, '007');
    expect(t.requestJson.mock.calls.map((c) => c[1])).toEqual([
      `/collections/kg/graph/nodes/7/${segment}`,
      `/collections/kg/graph/nodes/7/${segment}`,
    ]);
  });

  it.each(REFUSED_IDS)('refuses %s before any request', async (_what, id) => {
    const t = transport(data);
    await expect((async () => call(t, id as never))()).rejects.toBeInstanceOf(ValidationError);
    expect(t.requestJson).not.toHaveBeenCalled();
  });
});

describe('the client refuses a bad node id before it reaches a backend', () => {
  const backend = (): IVelesDBBackend =>
    ({
      getNodeDegree: vi.fn(),
      getNodeEdges: vi.fn(),
      getNodePayload: vi.fn(),
      upsertNodePayload: vi.fn(),
    }) as unknown as IVelesDBBackend;

  const CLIENT: ReadonlyArray<[keyof IVelesDBBackend, (b: IVelesDBBackend, id: GraphNodeId) => unknown]> = [
    ['getNodeDegree', (b, id) => graphMethods.getNodeDegree(b, 'kg', id)],
    ['getNodeEdges', (b, id) => graphMethods.getNodeEdges(b, 'kg', id)],
    ['getNodePayload', (b, id) => graphMethods.getNodePayload(b, 'kg', id)],
    ['upsertNodePayload', (b, id) => graphMethods.upsertNodePayload(b, 'kg', id, {})],
  ];

  it.each(CLIENT)('%s: on WASM too, where the method is not supported', (method, call) => {
    const b = backend();
    expect(() => call(b, 'abc')).toThrow(ValidationError);
    expect(() => call(b, 2 ** 53 + 2)).toThrow(/Node ID must be a u64/);
    expect(b[method]).not.toHaveBeenCalled();
  });

  it.each(CLIENT)('%s: forwards a decimal string id', (method, call) => {
    const b = backend();
    void call(b, BIG);
    expect(b[method]).toHaveBeenCalledWith('kg', BIG, ...(method === 'upsertNodePayload' ? [{}] : method === 'getNodeEdges' ? [undefined] : []));
  });
});
