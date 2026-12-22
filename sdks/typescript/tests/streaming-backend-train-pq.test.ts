/**
 * Streaming Backend Tests — trainPq (S4-02 / S4-07)
 *
 * Tests for the trainPq helper that POSTs a VelesQL TRAIN QUANTIZER
 * statement to /query, and returns the `status` of the one row the server
 * answers it with.
 *
 * Split from the original streaming-backend.test.ts to keep each test
 * file under the 500-line file-size limit. Sibling files:
 *   - streaming-backend.test.ts (streamUpsertPoints)
 *   - streaming-backend-insert.test.ts (streamInsert)
 */

import { describe, it, expect, vi, beforeEach } from 'vitest';
import { trainPq } from '../src/backends/streaming-backend';
import type { TransportResponse } from '../src/backends/shared';
import {
  CollectionNotFoundError,
  InvalidCollectionNameError,
} from '../src/errors';
import { buildTransport } from './helpers/build-streaming-transport';

/** What `/query` answers a TRAIN QUANTIZER with (core `database/training.rs`). */
const TRAINED = {
  results: [{ id: 0, status: 'trained', type: 'pq', m: 8, k: 256, codebook_size: 2048, training_vectors: 600 }],
  timing_ms: 12.5,
  took_ms: 13,
  rows_returned: 1,
  meta: { velesql_contract_version: '3.0.0', count: 1 },
};

describe('trainPq', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('uses defaults m=8, k=256 without opq', async () => {
    const transport = buildTransport();
    (transport.requestJson as ReturnType<typeof vi.fn>).mockResolvedValueOnce({
      data: TRAINED,
    } satisfies TransportResponse<typeof TRAINED>);

    await trainPq(transport, 'docs');

    expect(transport.requestJson).toHaveBeenCalledWith(
      'POST',
      '/query',
      { query: 'TRAIN QUANTIZER ON docs WITH (m=8, k=256)' }
    );
  });

  it('reflects explicit m=16, k=512 in the query', async () => {
    const transport = buildTransport();
    (transport.requestJson as ReturnType<typeof vi.fn>).mockResolvedValueOnce({
      data: TRAINED,
    });

    await trainPq(transport, 'docs', { m: 16, k: 512 });

    expect(transport.requestJson).toHaveBeenCalledWith(
      'POST',
      '/query',
      { query: 'TRAIN QUANTIZER ON docs WITH (m=16, k=512)' }
    );
  });

  // The VelesQL TRAIN parameter is `type=opq`; core refuses an `opq` key
  // (it used to ignore it and train plain PQ).
  it('sends type=opq when options.opq is set', async () => {
    const transport = buildTransport();
    (transport.requestJson as ReturnType<typeof vi.fn>).mockResolvedValueOnce({
      data: TRAINED,
    });

    await trainPq(transport, 'docs', { m: 8, k: 256, opq: true });

    expect(transport.requestJson).toHaveBeenCalledWith(
      'POST',
      '/query',
      { query: 'TRAIN QUANTIZER ON docs WITH (m=8, k=256, type=opq)' }
    );
  });

  it("returns the status the server answers (`'trained'`)", async () => {
    const transport = buildTransport();
    (transport.requestJson as ReturnType<typeof vi.fn>).mockResolvedValueOnce({
      data: TRAINED,
    });

    const result = await trainPq(transport, 'docs');
    expect(result).toBe('trained');
  });

  // The server never sends a `message`: the text this method used to return
  // for every call was a default, never the server's answer.
  it.each([
    ['no body', undefined],
    ['the message the server never sends', { message: 'PQ training initiated' }],
    ['no row', { ...TRAINED, results: [] }],
    ['a row without its status', { ...TRAINED, results: [{ id: 0, type: 'pq' }] }],
  ])('refuses %s with INVALID_RESPONSE', async (_what, data) => {
    const transport = buildTransport();
    (transport.requestJson as ReturnType<typeof vi.fn>).mockResolvedValueOnce({ data });

    await expect(trainPq(transport, 'docs')).rejects.toMatchObject({ code: 'INVALID_RESPONSE' });
  });

  it('throws a typed VelesError on error payload', async () => {
    const transport = buildTransport();
    (transport.requestJson as ReturnType<typeof vi.fn>).mockResolvedValueOnce({
      error: { code: 'VELES-002', message: "Collection 'missing' not found" },
    });

    await expect(trainPq(transport, 'missing')).rejects.toThrow(
      CollectionNotFoundError
    );
  });

  // Issue #597 (closed): trainPq now validates the collection name before
  // interpolating it into the VelesQL query, preventing VelesQL injection
  // via crafted names. Rules mirror the core Rust validator.
  describe('collection name validation (#597)', () => {
    const validNames = [
      'docs',
      'docs_v2',
      'docs-v2',
      'A1_b2-C3',
      'collection',
      'x',
      'x'.repeat(128), // max length
    ];

    for (const name of validNames) {
      it(`accepts valid collection name: ${name.length > 20 ? `${name.slice(0, 8)}... (len=${name.length})` : name}`, async () => {
        const transport = buildTransport();
        (
          transport.requestJson as ReturnType<typeof vi.fn>
        ).mockResolvedValueOnce({
          data: TRAINED,
        });

        await expect(trainPq(transport, name)).resolves.toBe('trained');
        expect(transport.requestJson).toHaveBeenCalledTimes(1);
      });
    }

    const invalidNames: Array<[string, string]> = [
      ['my collection', 'contains space'],
      ["a'; DROP TABLE users;--", 'contains SQL injection characters'],
      ['docs"', 'contains double quote'],
      ['docs;', 'contains semicolon'],
      ['docs*', 'contains asterisk'],
      ['docs.bak', 'contains dot'],
      ['docs/evil', 'contains forward slash'],
      ['docs\\evil', 'contains backslash'],
      ['-leading-hyphen', 'starts with hyphen'],
      ['', 'is empty'],
      ['.', 'is dot (path traversal)'],
      ['..', 'is dotdot (path traversal)'],
      ['café', 'contains non-ASCII character'],
      ['CON', 'is Windows reserved name'],
      ['x'.repeat(129), 'exceeds max length'],
    ];

    for (const [name, reason] of invalidNames) {
      it(`rejects invalid collection name (${reason})`, async () => {
        const transport = buildTransport();
        // requestJson must NOT be called — validation happens first.
        await expect(trainPq(transport, name)).rejects.toThrow(
          InvalidCollectionNameError
        );
        expect(transport.requestJson).not.toHaveBeenCalled();
      });
    }
  });
});
