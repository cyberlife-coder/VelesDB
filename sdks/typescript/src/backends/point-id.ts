/**
 * The id gate: the one reader of an id a caller hands the SDK.
 *
 * A point, node, edge or relation id is a `u64`. Every id a caller hands the
 * SDK is read here and nowhere else, on the REST backend and on the WASM
 * one, so the two accept the same ids and refuse the others with the same
 * `ValidationError`, before a request is sent or the store is touched.
 *
 * Accepted: a number that is a non-negative safe integer, and a string of
 * ASCII decimal digits no larger than `u64::MAX`. Refused: everything else —
 * a sign, whitespace, an exponent, a hex literal, a fraction, a number past
 * `Number.MAX_SAFE_INTEGER` (it no longer names one integer), a bigint, and
 * any string that is not a number. The server reads a few more spellings
 * (`'+7'`, a JSON integer above 2^53); the SDK does not write them.
 */

import type { RestPointId } from '../types';
import { ValidationError } from '../types';

/** Largest value a u64 id can take (`u64::MAX`). */
const U64_MAX = 18446744073709551615n;

const SAFE_MAX = BigInt(Number.MAX_SAFE_INTEGER);

/**
 * The `u64` a string names: the exact integer a run of ASCII digits writes,
 * when it is no larger than `u64::MAX`. `null` for anything else.
 */
function decimalValue(id: unknown): bigint | null {
  if (typeof id !== 'string' || !/^[0-9]+$/.test(id)) {
    return null;
  }
  const value = BigInt(id);
  return value > U64_MAX ? null : value;
}

function refuse(id: unknown, what: string): never {
  let shown: string;
  if (typeof id === 'string') {
    shown = JSON.stringify(id);
  } else if (typeof id === 'number' || typeof id === 'bigint') {
    shown = `${String(id)} (${typeof id})`;
  } else {
    shown = id === null ? 'null' : typeof id;
  }
  throw new ValidationError(
    `${what} must be a u64: a non-negative integer in the JS safe integer range (0..${Number.MAX_SAFE_INTEGER}) or a string of decimal digits up to u64::MAX (${U64_MAX}). Received: ${shown}`
  );
}

/**
 * Read an id. Returns the integer it names: a number when it is exactly
 * representable, else its canonical decimal string (so the exact value
 * survives JavaScript; the server reads an id from either JSON form).
 *
 * @param id - What the caller passed, of any type.
 * @param what - How the refusal names it (`'Point ID'`, `'Edge ID'`, ...).
 * @throws ValidationError when `id` names no `u64`.
 */
export function parsePointId(id: unknown, what = 'Point ID'): RestPointId {
  if (typeof id === 'number') {
    // `+ 0` turns `-0` into `0`.
    return Number.isSafeInteger(id) && id >= 0 ? id + 0 : refuse(id, what);
  }
  const value = decimalValue(id);
  if (value === null) {
    return refuse(id, what);
  }
  return value > SAFE_MAX ? value.toString() : Number(value);
}

/** The same id as the exact `u64` it names. */
export function parsePointIdBigInt(id: unknown, what = 'Point ID'): bigint {
  return BigInt(parsePointId(id, what));
}
