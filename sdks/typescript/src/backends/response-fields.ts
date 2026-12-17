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

/** Refuse an answer that is not one, for the reason given. */
export function notAnAnswer(what: string, why: string): never {
  throw new VelesDBError(`The server's answer for ${what} ${why}`, 'INVALID_RESPONSE');
}

function refuse(what: string, field: string, kind: string): never {
  notAnAnswer(what, `carries no ${field} ${kind}`);
}

/** Read `field` of `data`; a dotted name (`meta.count`) reads a nested object. */
function fieldOf(data: unknown, field: string): unknown {
  let value = data;
  for (const key of field.split('.')) {
    value = typeof value === 'object' && value !== null
      ? (value as Record<string, unknown>)[key]
      : undefined;
  }
  return value;
}

/** What a field is on the wire, as the readers name it in a refusal. */
export type WireKind =
  | 'count'
  | 'number'
  | 'flag'
  | 'list'
  | 'id'
  | 'text'
  | 'object'
  | 'object or list'
  | 'value'
  | 'count or null'
  | 'id or null'
  | 'text or null';

const isCount = (v: unknown): v is number =>
  typeof v === 'number' && Number.isSafeInteger(v) && v >= 0;
const isId = (v: unknown): boolean => typeof v === 'string' || typeof v === 'number';

const ACCEPTS: Readonly<Record<WireKind, (value: unknown) => boolean>> = {
  count: isCount,
  number: (v) => typeof v === 'number' && Number.isFinite(v),
  flag: (v) => typeof v === 'boolean',
  list: Array.isArray,
  id: isId,
  text: (v) => typeof v === 'string',
  object: (v) => typeof v === 'object' && v !== null && !Array.isArray(v),
  'object or list': (v) => typeof v === 'object' && v !== null,
  value: (v) => v !== undefined,
  'count or null': (v) => v === null || isCount(v),
  'id or null': (v) => v === null || isId(v),
  'text or null': (v) => v === null || typeof v === 'string',
};

function read(data: unknown, field: string, what: string, kind: WireKind): unknown {
  const value = fieldOf(data, field);
  if (!ACCEPTS[kind](value)) {
    refuse(what, field, kind);
  }
  return value;
}

/**
 * The server's answer, with every field the SDK returns from it checked.
 *
 * `fields` names each field the method reads (a dotted name reaches into a
 * nested object) with its wire kind. The body is returned typed when every
 * one is there with that kind; otherwise the call throws `INVALID_RESPONSE`
 * naming the first field that is not. Fields not named — optional ones, and
 * the items of a list — are passed as the server wrote them.
 */
export function answerOf<T>(
  data: unknown,
  what: string,
  fields: Readonly<Record<string, WireKind>>
): T {
  for (const [field, kind] of Object.entries(fields)) {
    read(data, field, what, kind);
  }
  return data as T;
}

/** A count: a non-negative safe integer. */
export function countField(data: unknown, field: string, what: string): number {
  return read(data, field, what, 'count') as number;
}

/** A measure the server reports as a finite number (a duration, for one). */
export function numberField(data: unknown, field: string, what: string): number {
  return read(data, field, what, 'number') as number;
}

/** A flag: `true` or `false`, nothing that merely reads as one. */
export function booleanField(data: unknown, field: string, what: string): boolean {
  return read(data, field, what, 'flag') as boolean;
}

/** A list; an empty one is an answer, an absent one is not. */
export function arrayField<T>(data: unknown, field: string, what: string): T[] {
  return read(data, field, what, 'list') as T[];
}

/** An id as the server writes one: a decimal string, or a number. */
export function idField(data: unknown, field: string, what: string): string | number {
  return read(data, field, what, 'id') as string | number;
}

/** A text field: a string, possibly empty. */
export function textField(data: unknown, field: string, what: string): string {
  return read(data, field, what, 'text') as string;
}
