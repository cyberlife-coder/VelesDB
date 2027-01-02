/** A point read by `get` or `scroll`, upserted again, is unchanged. */

import { describe, expect, it, vi } from 'vitest';
import { get, upsert, type CrudTransport } from '../src/backends/crud-backend';
import { pointFromWire } from '../src/backends/point-wire';
import { scroll } from '../src/backends/scroll-backend';

const STORED = {
  id: '1',
  vector: [0.5, 0.5],
  payload: { t: 'a' },
  sparse_vectors: {
    '': { indices: [7], values: [1.5] },
    title: { indices: [3, 9], values: [0.5, 2] },
  },
};

function answering(data: unknown) {
  const requestJson = vi.fn().mockResolvedValue({ data });
  return { transport: { requestJson } as unknown as CrudTransport, requestJson };
}

describe('the sparse vectors of a point that was read', () => {
  it('are under the keys an upsert reads them from', () => {
    expect(pointFromWire(STORED)).toEqual({
      id: '1',
      vector: [0.5, 0.5],
      payload: { t: 'a' },
      sparseVector: { 7: 1.5 },
      sparseVectors: { title: { 3: 0.5, 9: 2 } },
    });
  });

  it('have no key where the point stores none', () => {
    const bare = { id: '2', vector: [0.5, 0.5] };
    expect(pointFromWire(bare)).toEqual(bare);
    const inDefault = { '': STORED.sparse_vectors[''] };
    expect(pointFromWire({ ...STORED, sparse_vectors: inDefault })).not.toHaveProperty(
      'sparseVectors'
    );
  });

  it('reach the server again when the point is upserted', async () => {
    const read = await get(answering(STORED).transport, 'docs', 1);
    const page = await scroll(answering({ points: [STORED], next_cursor: null }).transport, 'docs');
    expect(page.points).toEqual([read]);

    const { transport, requestJson } = answering({});
    await upsert(transport, 'docs', read!);
    const [, , body] = requestJson.mock.calls[0] as [string, string, { points: unknown[] }];
    expect(body.points).toEqual([
      {
        id: 1,
        vector: [0.5, 0.5],
        payload: { t: 'a' },
        sparse_vector: { 7: 1.5 },
        sparse_vectors: { title: { 3: 0.5, 9: 2 } },
      },
    ]);
  });
});
