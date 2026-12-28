/**
 * Episodic recall scrolls without naming a page size, so the server pages
 * within its own result ceiling (`search.max_results`): a default is not a
 * request, and a fixed page above a lower ceiling would be refused.
 */

import { describe, it, expect, vi, beforeEach } from 'vitest';
import { RestBackend } from '../src/backends/rest';

const mockFetch = vi.fn();
global.fetch = mockFetch;

const emptyPage = {
  ok: true,
  json: () => Promise.resolve({ points: [], next_cursor: null }),
};

describe('episodic recall scroll page', () => {
  let backend: RestBackend;

  beforeEach(async () => {
    vi.clearAllMocks();
    backend = new RestBackend('http://localhost:8080', 'test-key');
    mockFetch.mockResolvedValueOnce({
      ok: true,
      json: () => Promise.resolve({ status: 'ok' }),
    });
    await backend.init();
    vi.clearAllMocks();
  });

  it('names no batch_size, so the server pages within its ceiling', async () => {
    for (const recall of [
      () => backend.recallRecentEvents('events'),
      () => backend.recallOlderThanEvents('events', 200),
    ]) {
      mockFetch.mockClear();
      mockFetch.mockResolvedValueOnce(emptyPage);
      await recall();
      const [url, init] = mockFetch.mock.calls[0]!;
      expect(String(url)).toContain('/points/scroll');
      expect(JSON.parse(init.body)).not.toHaveProperty('batch_size');
    }
  });
});
