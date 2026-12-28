/**
 * The page size of a scroll has one owner, core: the SDK forwards it and
 * lets the server refuse a page outside its bound with core's own error
 * (`VELES-027` above `search.max_results`), instead of a copy of the bound.
 */

import { describe, it, expect, vi } from 'vitest';
import { scroll } from '../src/client/search-methods';
import type { IVelesDBBackend, ScrollRequest } from '../src/types';

function scrollingBackend(): IVelesDBBackend {
  return {
    scroll: vi.fn(() => Promise.resolve({ points: [], nextCursor: null })),
  } as unknown as IVelesDBBackend;
}

describe('scroll page size', () => {
  it('forwards every batchSize to the server, which owns the bound', async () => {
    for (const batchSize of [0, 1, 10000, 10001, 200000]) {
      const backend = scrollingBackend();
      const request: ScrollRequest = { batchSize };
      await scroll(backend, 'docs', request);
      expect(backend.scroll).toHaveBeenCalledWith('docs', request);
    }
  });
});
