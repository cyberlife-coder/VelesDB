/**
 * The reader of a field the server's answer promises.
 *
 * What the SDK returns as an answer — a count, a flag, a list — is a field of
 * the server's body. A default in its place (`?? 0`, `?? []`, `?? true`)
 * turns an answer that is not one (an empty body, a proxy's page, a renamed
 * field, a count of the wrong type) into a legitimate-looking result: "no
 * edge added", "nothing found", "the collection is empty". Every such field
 * is read here: it is present with the type it has on the wire, or the call
 * throws a `VelesDBError` coded `INVALID_RESPONSE`.
 */

import { VelesDBError } from '../types';

function refuse(what: string, field: string, kind: string): never {
  throw new VelesDBError(
    `The server's answer for ${what} carries no ${field} ${kind}`,
    'INVALID_RESPONSE'
  );
}

function fieldOf(data: unknown, field: string): unknown {
  return typeof data === 'object' && data !== null
    ? (data as Record<string, unknown>)[field]
    : undefined;
}

/** A count: a non-negative safe integer. */
export function countField(data: unknown, field: string, what: string): number {
  const value = fieldOf(data, field);
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    refuse(what, field, 'count');
  }
  return value;
}

/** A measure the server reports as a finite number (a duration, for one). */
export function numberField(data: unknown, field: string, what: string): number {
  const value = fieldOf(data, field);
  if (typeof value !== 'number' || !Number.isFinite(value)) {
    refuse(what, field, 'number');
  }
  return value;
}

/** A flag: `true` or `false`, nothing that merely reads as one. */
export function booleanField(data: unknown, field: string, what: string): boolean {
  const value = fieldOf(data, field);
  if (typeof value !== 'boolean') {
    refuse(what, field, 'flag');
  }
  return value;
}

/** A list; an empty one is an answer, an absent one is not. */
export function arrayField<T>(data: unknown, field: string, what: string): T[] {
  const value = fieldOf(data, field);
  if (!Array.isArray(value)) {
    refuse(what, field, 'list');
  }
  return value as T[];
}

/** An id as the server writes one: a decimal string, or a number. */
export function idField(data: unknown, field: string, what: string): string | number {
  const value = fieldOf(data, field);
  if (typeof value !== 'string' && typeof value !== 'number') {
    refuse(what, field, 'id');
  }
  return value;
}
