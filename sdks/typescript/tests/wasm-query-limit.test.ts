/**
 * The WASM backend keeps no copy of core's `LIMIT` ceiling.
 *
 * With the VelesQL executor (`WasmDatabase`), a `LIMIT` above core's
 * `MAX_SELECT_LIMIT` is the executor's to refuse: its `V024` surfaces as a
 * `QueryError`. On a binding without one (velesdb-wasm 8.2.0 and older),
 * the pure-`NEAR` path hands the `LIMIT` to the binding as its `k`, and
 * refuses with `BAD_REQUEST` one above that binding's 32-bit `k`.
 */

import { beforeEach, describe, expect, it, vi } from 'vitest';
import { WasmBackend } from '../src/backends/wasm';
import { wasmQuery } from '../src/backends/wasm-search';
import type { CollectionData, WasmContext, WasmVectorStore } from '../src/backends/wasm-types';
import { QueryError } from '../src/errors';
import { VelesDBError } from '../src/types';

const NEAR = 'SELECT * FROM docs WHERE vector NEAR $v LIMIT';

class MockVectorStore {
  insert = vi.fn();
  free = vi.fn();
  len = 0;
  is_empty = true;
  storage_mode = 'full';
  static new_with_mode(): MockVectorStore {
    return new MockVectorStore();
  }
  static new_metadata_only(): MockVectorStore {
    return new MockVectorStore();
  }
}

class MockWasmDatabase {
  static last: MockWasmDatabase | null = null;
  nextError: unknown = null;
  attachStore = vi.fn();
  delete_collection = vi.fn();
  executeQuery = vi.fn(() => {
    throw this.nextError;
  });
  free = vi.fn();
  constructor() {
    MockWasmDatabase.last = this;
  }
}

vi.mock('@wiscale/velesdb-wasm', () => ({
  default: vi.fn(() => Promise.resolve()),
  VectorStore: MockVectorStore,
  WasmDatabase: MockWasmDatabase,
  VelesQL: {
    parse: vi.fn(() => ({ isSelect: true, isAggregation: false, collectionName: 'docs', free: vi.fn() })),
  },
}));
vi.mock('../src/backends/wasm-node-loader', () => ({
  isNodeRuntime: () => false,
  loadWasmBytesNode: vi.fn(() => Promise.resolve(new Uint8Array(0))),
}));

/** A context over one `docs` collection whose binding has no executor. */
function bindingWithoutExecutor(query: ReturnType<typeof vi.fn>): WasmContext {
  const data = {
    config: { dimension: 2, metric: 'cosine' },
    store: { query } as unknown as WasmVectorStore,
    payloads: new Map(),
    createdAt: new Date(),
  } as CollectionData;
  return {
    getCollection: (name: string) => (name === 'docs' ? data : undefined),
  } as unknown as WasmContext;
}

describe('WASM query() — the executor owns the LIMIT ceiling', () => {
  beforeEach(() => {
    MockWasmDatabase.last = null;
  });

  it("when the executor refuses a LIMIT above MAX_SELECT_LIMIT, then its V024 surfaces as a QueryError", async () => {
    const backend = new WasmBackend();
    await backend.init();
    await backend.createCollection('docs', { dimension: 2, metric: 'cosine' });
    // The binding's validator owns the refusal: the SDK sends the statement
    // and relays core's code and text.
    const v024 =
      '[VELES-010] VelesQL error: [V024] LIMIT is above the most rows any engine returns: ' +
      'LIMIT 100001 asks for more';
    MockWasmDatabase.last!.nextError = Object.assign(new Error(v024), { code: 'VELES-010' });

    const error = await backend.query('docs', `${NEAR} 100001`, { v: [1, 0] }).catch((e: unknown) => e);

    expect(error).toBeInstanceOf(QueryError);
    expect(error).toMatchObject({ code: 'VELES-010', message: v024 });
    expect(MockWasmDatabase.last!.executeQuery).toHaveBeenCalledTimes(1);
  });
});

describe('WASM query() — a binding without the executor takes the LIMIT as its k', () => {
  it.each([100_000, 100_001])('hands LIMIT %s to the binding uncut', async (limit) => {
    const query = vi.fn(() => []);

    await wasmQuery(bindingWithoutExecutor(query), 'docs', `${NEAR} ${limit}`, { v: [0.1, 0.2] });

    expect(query).toHaveBeenLastCalledWith(expect.any(Float32Array), limit);
  });

  it("refuses LIMIT 18446744073709551615, the largest u64, above the binding's 32-bit k", async () => {
    const query = vi.fn(() => []);

    const outcome = await wasmQuery(bindingWithoutExecutor(query), 'docs', `${NEAR} 18446744073709551615`, {
      v: [0.1, 0.2],
    }).catch((error: unknown) => error);

    expect(outcome).toBeInstanceOf(VelesDBError);
    expect((outcome as VelesDBError).code).toBe('BAD_REQUEST');
    expect((outcome as VelesDBError).message).toContain('32-bit');
    expect(query).not.toHaveBeenCalled();
  });
});
