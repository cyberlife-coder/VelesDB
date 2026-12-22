/**
 * One gate reads every id a caller hands the SDK.
 *
 * Before: REST read a point id with `parseRestPointId` (digits only, safe
 * integers, decimal strings up to `u64::MAX`), while the WASM backend had its
 * own reader that trimmed whitespace and stored every other string under a
 * 32-bit hash of its characters, so two ids could share a point and the same
 * program addressed different points on the two backends. The gate is now one
 * function, `parsePointId`, and both backends refuse what it refuses with one
 * `ValidationError`.
 */

import { describe, it, expect } from 'vitest';
import { parsePointId } from '../src/backends/point-id';
import { toPointId, exactGraphId, canonicalPayloadKey } from '../src/backends/wasm-helpers';
import { ValidationError } from '../src/types';
import { REFUSED_IDS } from './helpers/refused-ids';

const U64_MAX = '18446744073709551615';

/** What `read` throws; the test fails when it throws nothing. */
function refusalOf(read: () => unknown): Error {
  try {
    read();
  } catch (err) {
    return err as Error;
  }
  throw new Error('not refused');
}

describe('parsePointId', () => {
  it.each(REFUSED_IDS)('refuses %s with a ValidationError', (_name, id) => {
    expect(() => parsePointId(id)).toThrow(ValidationError);
  });

  it('names what it was reading', () => {
    expect(() => parsePointId('abc', 'Edge ID')).toThrow(/^Edge ID /);
    expect(() => parsePointId('abc')).toThrow(/^Point ID /);
  });

  it('reads a safe integer as that number', () => {
    expect(parsePointId(0)).toBe(0);
    expect(parsePointId(42)).toBe(42);
    expect(parsePointId(Number.MAX_SAFE_INTEGER)).toBe(Number.MAX_SAFE_INTEGER);
    expect(Object.is(parsePointId(-0), 0)).toBe(true);
  });

  it('reads a decimal string as the integer it writes', () => {
    expect(parsePointId('42')).toBe(42);
    expect(parsePointId('007')).toBe(7);
    expect(parsePointId('0')).toBe(0);
  });

  it('keeps a decimal string past the safe range exact, in canonical form', () => {
    expect(parsePointId('9007199254740993')).toBe('9007199254740993');
    expect(parsePointId(U64_MAX)).toBe(U64_MAX);
    expect(parsePointId(`00${U64_MAX}`)).toBe(U64_MAX);
  });
});

describe('the WASM backend reads ids through the same gate', () => {
  it.each(REFUSED_IDS)('toPointId refuses %s as REST does', (_name, id) => {
    const refusal = refusalOf(() => parsePointId(id));
    expect(refusal).toBeInstanceOf(ValidationError);
    expect(() => toPointId(id as string)).toThrow(ValidationError);
    expect(() => toPointId(id as string)).toThrow(refusal.message);
  });

  it('never stores a non-numeric id under a hash', () => {
    expect(() => toPointId('hello')).toThrow(ValidationError);
    expect(() => canonicalPayloadKey('hello')).toThrow(ValidationError);
  });

  it('gives the exact u64 a decimal id names', () => {
    expect(toPointId(42)).toBe(42n);
    expect(toPointId('007')).toBe(7n);
    expect(toPointId('9007199254740993')).toBe(9007199254740993n);
    expect(toPointId(U64_MAX)).toBe(18446744073709551615n);
    expect(canonicalPayloadKey('00042')).toBe('42');
    expect(canonicalPayloadKey(U64_MAX)).toBe(U64_MAX);
  });

  it.each(REFUSED_IDS)('exactGraphId refuses %s in the words of the gate', (_name, id) => {
    const refusal = refusalOf(() => parsePointId(id, 'Edge ID'));
    expect(() => exactGraphId(id as string, 'Edge ID')).toThrow(ValidationError);
    expect(() => exactGraphId(id as string, 'Edge ID')).toThrow(refusal.message);
  });

  it('exactGraphId gives the exact decimal string', () => {
    expect(exactGraphId('9007199254740993', 'Edge ID')).toBe('9007199254740993');
    expect(exactGraphId(7, 'Edge ID')).toBe('7');
    expect(exactGraphId('007', 'Edge ID')).toBe('7');
  });
});
