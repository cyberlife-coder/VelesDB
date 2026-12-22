/**
 * WASM Helpers Tests (#598)
 *
 * Covers the pure helpers in `src/backends/wasm-helpers.ts`:
 * canonicalPayloadKey, canonicalPayloadKeyFromResultId,
 * toPointId, exactGraphId, sparseVectorToArrays, buildWasmContext,
 * buildCollectionInfo, describeWasmThrow, wasmThrowToError.
 * These are all pure/synchronous — no fetch or WASM module instantiation
 * required.
 */

import { describe, it, expect } from 'vitest';
import {
  canonicalPayloadKey,
  canonicalPayloadKeyFromResultId,
  toPointId,
  exactGraphId,
  sparseVectorToArrays,
  buildWasmContext,
  buildCollectionInfo,
  describeWasmThrow,
  wasmThrowToError,
} from '../src/backends/wasm-helpers';
import { CollectionNotFoundError, QueryParameterError } from '../src/errors';
import { ValidationError, VelesDBError } from '../src/types';
import type {
  CollectionData,
  WasmModule,
  WasmVectorStore,
} from '../src/backends/wasm-types';

describe('canonicalPayloadKey', () => {
  it('is the decimal string of the u64 the id names', () => {
    expect(canonicalPayloadKey(42)).toBe('42');
    expect(canonicalPayloadKey('00042')).toBe('42');
    expect(canonicalPayloadKey('7')).toBe('7');
    expect(canonicalPayloadKey('0')).toBe('0');
    expect(canonicalPayloadKey('100')).toBe('100');
  });

  // Inverted: these pinned `42.9` truncated to '42' and 'abc' stored under a
  // hash of its characters. Neither names a u64; the id gate refuses both.
  it('refuses an id that names no u64', () => {
    expect(() => canonicalPayloadKey(42.9)).toThrow(ValidationError);
    expect(() => canonicalPayloadKey('abc')).toThrow(ValidationError);
  });
});

describe('canonicalPayloadKeyFromResultId', () => {
  it('handles bigint', () => {
    expect(canonicalPayloadKeyFromResultId(12345n)).toBe('12345');
  });

  it('handles number', () => {
    expect(canonicalPayloadKeyFromResultId(42)).toBe('42');
  });

  it('handles pure-integer string, stripping leading zeros', () => {
    expect(canonicalPayloadKeyFromResultId('00042')).toBe('42');
    expect(canonicalPayloadKeyFromResultId('7')).toBe('7');
  });

  it('refuses a result id that names no u64', () => {
    expect(() => canonicalPayloadKeyFromResultId('abc')).toThrow(ValidationError);
    expect(() => canonicalPayloadKeyFromResultId(42.7)).toThrow(ValidationError);
  });
});

describe('toPointId', () => {
  it('takes a number as that integer', () => {
    expect(toPointId(42)).toBe(42n);
    expect(toPointId(0)).toBe(0n);
    expect(toPointId(Number.MAX_SAFE_INTEGER)).toBe(BigInt(Number.MAX_SAFE_INTEGER));
  });

  it('parses a decimal string, leading zeros included', () => {
    expect(toPointId('42')).toBe(42n);
    expect(toPointId('0042')).toBe(42n);
  });

  // Inverted: ' 0042 ' was trimmed and 'hello' hashed. REST refused both, so
  // the same program addressed different points on the two backends.
  it('refuses a padded decimal and a string that is no number', () => {
    expect(() => toPointId(' 0042 ')).toThrow(ValidationError);
    expect(() => toPointId('hello')).toThrow(ValidationError);
  });

  it('keeps a decimal id past MAX_SAFE_INTEGER exactly, up to u64::MAX', () => {
    // The binding returns every point id as its decimal string, so the id
    // comes back as it went in: no hash, no rounding, no refusal.
    expect(toPointId('9007199254740993')).toBe(9007199254740993n);
    expect(toPointId('18446744073709551615')).toBe(18446744073709551615n);
  });

  it('refuses a decimal id past u64::MAX', () => {
    expect(() => toPointId('18446744073709551616')).toThrow(ValidationError);
    expect(() => toPointId('18446744073709551616')).toThrow(/u64::MAX/);
  });

  it('refuses a number that is not a non-negative safe integer instead of wrapping it', () => {
    // wasm-bindgen passes a u64 as raw i64 bits: -1 would address
    // u64::MAX, 2^64 would address 0, and 1.5 throws a native RangeError.
    for (const bad of [-1, 2 ** 64, 2 ** 53, 1.5, Number.NaN, Infinity, -Infinity]) {
      expect(() => toPointId(bad), String(bad)).toThrow(ValidationError);
    }
  });
});

describe('exactGraphId', () => {
  it('keeps a decimal id past 2^53 exactly', () => {
    expect(exactGraphId('9007199254740993', 'Edge ID')).toBe('9007199254740993');
  });

  it('writes a safe integer as its decimal string', () => {
    expect(exactGraphId(42, 'Edge ID')).toBe('42');
    expect(exactGraphId('042', 'Edge ID')).toBe('42');
  });

  it('refuses anything a u64 id cannot be, naming the field', () => {
    for (const bad of ['doc-a', '', ' 42 ', '-1', '1.5', -1, 1.5, 2 ** 53, Number.NaN, undefined, null, {}, 7n, true]) {
      expect(() => exactGraphId(bad, 'Edge source')).toThrow(ValidationError);
      expect(() => exactGraphId(bad, 'Edge source')).toThrow(/^Edge source /);
    }
  });
});

describe('sparseVectorToArrays', () => {
  it('returns empty parallel arrays for empty input', () => {
    expect(sparseVectorToArrays({})).toEqual({ indices: [], values: [] });
  });

  it('preserves order of Object.entries', () => {
    const out = sparseVectorToArrays({ 1: 0.5, 2: 0.7 });
    expect(out.indices).toEqual([1, 2]);
    expect(out.values).toEqual([0.5, 0.7]);
  });

  it('coerces string keys to number via Number()', () => {
    const out = sparseVectorToArrays({ 42: 0.9 });
    expect(out.indices).toEqual([42]);
    expect(out.values).toEqual([0.9]);
  });

  it('keeps the u32 bounds and a zero-padded key, as core parses them', () => {
    const out = sparseVectorToArrays({ 0: 1, 4294967295: 2, ['007' as unknown as number]: 3 });
    expect(out.indices).toEqual([0, 4294967295, 7]);
  });

  it('refuses a key that is not a u32 term id with BAD_REQUEST, naming it', () => {
    for (const key of ['foo', '-1', '4294967296', '1.5', '', '1e3', '0x10']) {
      const sv = { [key]: 1 } as unknown as Record<number, number>;
      const outcome = (() => {
        try { return sparseVectorToArrays(sv); } catch (err) { return err; }
      })();
      expect(outcome, key).toBeInstanceOf(VelesDBError);
      expect((outcome as VelesDBError).code).toBe('BAD_REQUEST');
      expect((outcome as VelesDBError).message).toContain(`'${key}'`);
    }
  });
});

describe('buildWasmContext', () => {
  it('exposes delegating helpers and collection lookup', () => {
    const collections = new Map<string, CollectionData>();
    const store = {} as WasmVectorStore;
    const data: CollectionData = {
      config: { dimension: 128, metric: 'cosine' },
      store,
      payloads: new Map(),
      createdAt: new Date(),
    };
    collections.set('docs', data);

    const wasmModule = {} as WasmModule;
    const ctx = buildWasmContext(wasmModule, collections);

    expect(ctx.wasmModule).toBe(wasmModule);
    expect(ctx.getCollection('docs')).toBe(data);
    expect(ctx.getCollection('missing')).toBeUndefined();
    expect(ctx.canonicalPayloadKey('00042')).toBe('42');
    expect(ctx.canonicalPayloadKeyFromResultId(42n)).toBe('42');
    expect(ctx.toPointId('7')).toBe(7n);
    expect(ctx.sparseVectorToArrays({ 1: 0.5 })).toEqual({
      indices: [1],
      values: [0.5],
    });
  });
});

describe('buildCollectionInfo', () => {
  it('maps dimension/metric/count/createdAt from CollectionData', () => {
    const createdAt = new Date('2024-01-01');
    const data: CollectionData = {
      config: { dimension: 128, metric: 'euclidean' },
      // store only needs `len` for this helper
      store: { len: 42 } as unknown as WasmVectorStore,
      payloads: new Map(),
      createdAt,
    };

    const info = buildCollectionInfo('docs', data);
    expect(info).toEqual({
      name: 'docs',
      dimension: 128,
      metric: 'euclidean',
      count: 42,
      createdAt,
    });
  });

  it('defaults to dimension=0 and metric=cosine when unset', () => {
    const data: CollectionData = {
      config: {} as CollectionData['config'],
      store: { len: 0 } as unknown as WasmVectorStore,
      payloads: new Map(),
      createdAt: new Date(),
    };

    const info = buildCollectionInfo('empty', data);
    expect(info.dimension).toBe(0);
    expect(info.metric).toBe('cosine');
    expect(info.count).toBe(0);
  });
});

/**
 * `describeWasmThrow` runs INSIDE a catch block, so it must be total: if it
 * throws, the reason it was written to salvage is replaced by its own
 * `TypeError` and the caller reads a message about primitive conversion
 * instead of what the binding said. Every shape below is one a wasm binding
 * can hand back — `Result::Err(String)` is the common one, and the exotic
 * ones (prototype-less object, poisoned `toString`) are the same hazard
 * `describeValue` (`wasm-search.ts`) and `toTypedError` (`memory.ts`)
 * already guard against elsewhere in this SDK.
 */
describe('describeWasmThrow is total (#2282)', () => {
  it("returns a bare string verbatim — wasm-bindgen's Result::Err(String)", () => {
    expect(describeWasmThrow('expected magic word 00 61 73 6d')).toBe(
      'expected magic word 00 61 73 6d'
    );
  });

  it("returns an Error's message", () => {
    expect(describeWasmThrow(new Error('boom'))).toBe('boom');
  });

  it("returns a WebAssembly.RuntimeError's message", () => {
    expect(describeWasmThrow(new WebAssembly.RuntimeError('unreachable'))).toBe(
      'unreachable'
    );
  });

  it.each([
    ['undefined', undefined, 'undefined'],
    ['null', null, 'null'],
    ['a number', 42, '42'],
    ['a plain object', { a: 1 }, '[object Object]'],
  ] as const)('coerces %s', (_label, thrown, expected) => {
    expect(describeWasmThrow(thrown)).toBe(expected);
  });

  it('names a prototype-less object by its type instead of coercing it', () => {
    // `String(Object.create(null))` throws "Cannot convert object to
    // primitive value": the value has no `toString`, and no prototype to
    // inherit one from.
    const thrown: unknown = Object.create(null);
    expect(() => describeWasmThrow(thrown)).not.toThrow();
    expect(describeWasmThrow(thrown)).toBe('a value of type object');
  });

  it('survives a toString that throws', () => {
    const thrown = {
      toString() {
        throw new TypeError('poisoned');
      },
    };
    expect(() => describeWasmThrow(thrown)).not.toThrow();
    expect(describeWasmThrow(thrown)).toBe('a value of type object');
  });

  it('survives an Error whose message getter throws', () => {
    const thrown = new Error('unread');
    Object.defineProperty(thrown, 'message', {
      get() {
        throw new TypeError('poisoned');
      },
    });
    expect(() => describeWasmThrow(thrown)).not.toThrow();
    expect(describeWasmThrow(thrown)).toBe('a value of type object');
  });

  it('survives a revoked proxy, whose prototype walk throws', () => {
    const { proxy, revoke } = Proxy.revocable({}, {});
    revoke();
    expect(() => describeWasmThrow(proxy)).not.toThrow();
    expect(describeWasmThrow(proxy)).toBe('a value of type object');
  });

  it('survives a symbol, which interpolation refuses to coerce', () => {
    expect(() => describeWasmThrow(Symbol('s'))).not.toThrow();
  });
});


describe('wasmThrowToError', () => {
  it('maps an Error carrying a core code to its typed class, message kept whole', () => {
    const thrown = Object.assign(new Error('[VELES-038] Query parameter $v: not bound'), { code: 'VELES-038' });
    const error = wasmThrowToError(thrown);
    expect(error).toBeInstanceOf(QueryParameterError);
    expect(error).toMatchObject({ code: 'VELES-038', message: '[VELES-038] Query parameter $v: not bound' });
  });

  it("maps the binding's missing collection (DROP COLLECTION, FLUSH) to CollectionNotFoundError", () => {
    const thrown = Object.assign(new Error("[VELES-002] Collection 'ghost' not found"), { code: 'VELES-002' });
    const error = wasmThrowToError(thrown);
    expect(error).toBeInstanceOf(CollectionNotFoundError);
    expect(error).toMatchObject({ code: 'VELES-002', message: "[VELES-002] Collection 'ghost' not found" });
  });

  it.each([
    ['a bare string', 'Unknown column at position 7'],
    ['an Error without a code', new Error('boom')],
    ['an Error whose code is not a VELES code', Object.assign(new Error('x'), { code: 'VELES-38' })],
    ['null', null],
  ])('maps %s to a VelesDBError with the fallback code', (_what, thrown) => {
    const error = wasmThrowToError(thrown);
    expect(error).not.toBeInstanceOf(QueryParameterError);
    expect(error).toBeInstanceOf(VelesDBError);
    expect(error.code).toBe('BAD_REQUEST');
    expect(wasmThrowToError(thrown, 'NOT_FOUND').code).toBe('NOT_FOUND');
  });
});
