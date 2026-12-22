/**
 * Scroll Backend Tests (S4-07)
 *
 * Covers the cursor-based pagination wrapper in
 * `src/backends/scroll-backend.ts`. Verifies:
 * - camelCase → snake_case body mapping for each optional field
 * - empty-request path (no body keys)
 * - next_cursor → nextCursor response mapping (keeps null)
 * - URL encoding of the collection segment
 * - VELES-002 error routing to CollectionNotFoundError
 * - the cursor is a point id ("resume after this point"): it is read by the
 *   id gate like every other id, before any request
 */

import { describe, it, expect, vi, beforeEach } from 'vitest';
import { scroll } from '../src/backends/scroll-backend';
import type { ScrollTransport } from '../src/backends/scroll-backend';
import type { TransportResponse } from '../src/backends/shared';
import { CollectionNotFoundError } from '../src/errors';
import { VelesDB } from '../src/client';
import { ValidationError } from '../src/types';
import type { IVelesDBBackend } from '../src/types';
import { REFUSED_IDS } from './helpers/refused-ids';

function buildTransport(overrides: Partial<ScrollTransport> = {}): ScrollTransport {
  return {
    requestJson: vi.fn(),
    ...overrides,
  };
}

function mockSuccess(
  transport: ScrollTransport,
  data: Record<string, unknown>
): void {
  (transport.requestJson as ReturnType<typeof vi.fn>).mockResolvedValueOnce({
    data,
  } satisfies TransportResponse<unknown>);
}

describe('scroll', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('sends all fields snake-cased when cursor, batchSize, and filter are provided', async () => {
    const transport = buildTransport();
    mockSuccess(transport, { points: [], next_cursor: null });

    await scroll(transport, 'docs', {
      cursor: '9007199254740993',
      batchSize: 50,
      filter: { condition: { type: 'eq', field: 'category', value: 'tech' } },
    });

    expect(transport.requestJson).toHaveBeenCalledWith(
      'POST',
      '/collections/docs/points/scroll',
      { cursor: '9007199254740993', batch_size: 50, filter: { condition: { type: 'eq', field: 'category', value: 'tech' } } }
    );
  });

  it('sends an empty body {} when request is omitted', async () => {
    const transport = buildTransport();
    mockSuccess(transport, { points: [], next_cursor: null });

    await scroll(transport, 'docs');

    expect(transport.requestJson).toHaveBeenCalledWith(
      'POST',
      '/collections/docs/points/scroll',
      {}
    );
  });

  it('sends only cursor when only cursor is set', async () => {
    const transport = buildTransport();
    mockSuccess(transport, { points: [], next_cursor: null });

    await scroll(transport, 'docs', { cursor: 42 });

    expect(transport.requestJson).toHaveBeenCalledWith(
      'POST',
      '/collections/docs/points/scroll',
      { cursor: 42 }
    );
  });

  it('sends only batch_size when only batchSize is set', async () => {
    const transport = buildTransport();
    mockSuccess(transport, { points: [], next_cursor: null });

    await scroll(transport, 'docs', { batchSize: 25 });

    expect(transport.requestJson).toHaveBeenCalledWith(
      'POST',
      '/collections/docs/points/scroll',
      { batch_size: 25 }
    );
  });

  it('sends only filter when only filter is set', async () => {
    const transport = buildTransport();
    mockSuccess(transport, { points: [], next_cursor: null });

    await scroll(transport, 'docs', { filter: { condition: { type: 'eq', field: 'active', value: true } } });

    expect(transport.requestJson).toHaveBeenCalledWith(
      'POST',
      '/collections/docs/points/scroll',
      { filter: { condition: { type: 'eq', field: 'active', value: true } } }
    );
  });

  it('maps next_cursor to nextCursor and passes points through', async () => {
    const transport = buildTransport();
    mockSuccess(transport, {
      points: [
        { id: 1, vector: [0.1, 0.2], payload: { title: 'A' } },
        { id: 2, vector: [0.3, 0.4], payload: { title: 'B' } },
      ],
      next_cursor: 'page-2',
    });

    const result = await scroll(transport, 'docs');

    expect(result.points).toHaveLength(2);
    expect(result.points[0]).toEqual({
      id: 1,
      vector: [0.1, 0.2],
      payload: { title: 'A' },
    });
    expect(result.nextCursor).toBe('page-2');
  });

  it('preserves null next_cursor (end-of-stream signal)', async () => {
    const transport = buildTransport();
    mockSuccess(transport, { points: [], next_cursor: null });

    const result = await scroll(transport, 'docs');
    expect(result.nextCursor).toBeNull();
  });

  it('URL-encodes collection name containing a space', async () => {
    const transport = buildTransport();
    mockSuccess(transport, { points: [], next_cursor: null });

    await scroll(transport, 'my col');

    const call = (transport.requestJson as ReturnType<typeof vi.fn>).mock.calls[0]!;
    expect(call[1]).toBe('/collections/my%20col/points/scroll');
  });

  it('throws CollectionNotFoundError on VELES-002', async () => {
    const transport = buildTransport();
    (transport.requestJson as ReturnType<typeof vi.fn>).mockResolvedValueOnce({
      error: { code: 'VELES-002', message: "Collection 'missing' not found" },
    });

    await expect(scroll(transport, 'missing')).rejects.toThrow(
      CollectionNotFoundError
    );
  });
});

/** An absent cursor is no cursor; every other value has to name a point. */
const REFUSED_CURSORS = REFUSED_IDS.filter(([, id]) => id !== undefined);

describe('the scroll cursor is a point id', () => {
  it.each(REFUSED_CURSORS)('the backend refuses %s before any request', async (_what, cursor) => {
    const transport = buildTransport();
    await expect(scroll(transport, 'docs', { cursor: cursor as never })).rejects.toBeInstanceOf(
      ValidationError
    );
    expect(transport.requestJson).not.toHaveBeenCalled();
  });

  it('names the cursor in its refusal', async () => {
    await expect(scroll(buildTransport(), 'docs', { cursor: 'abc' })).rejects.toThrow(/^Scroll cursor /);
  });

  it('sends a decimal string as the integer it names', async () => {
    const transport = buildTransport();
    mockSuccess(transport, { points: [], next_cursor: null });

    await scroll(transport, 'docs', { cursor: '007' });

    expect(transport.requestJson).toHaveBeenCalledWith('POST', '/collections/docs/points/scroll', {
      cursor: 7,
    });
  });

  it.each(REFUSED_CURSORS)('the client refuses %s before the backend is called', async (_what, cursor) => {
    const backend = { scroll: vi.fn(() => Promise.resolve({ points: [], nextCursor: null })) };
    const db = new VelesDB({ backend: 'rest', url: 'http://localhost:8080' });
    Object.assign(db as unknown as { backend: IVelesDBBackend; initialized: boolean }, {
      backend: backend as unknown as IVelesDBBackend,
      initialized: true,
    });

    await expect(db.scroll('docs', { cursor: cursor as never })).rejects.toBeInstanceOf(ValidationError);
    expect(backend.scroll).not.toHaveBeenCalled();
  });
});
