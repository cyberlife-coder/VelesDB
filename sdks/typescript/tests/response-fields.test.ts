/**
 * A server answer that lacks the field it promises is not an answer.
 *
 * `getNodeDegree` used to read a missing degree as `0`/`0`. The same default
 * sat on every other field the REST backend returns as an answer of its own:
 * a missing count was `0`, a missing list was `[]`, a missing `is_empty` was
 * `true`. An empty body, a proxy's page or a renamed field then read as "no
 * edge was added", "the search found nothing", "the collection is empty".
 * One reader owns the rule now (`src/backends/response-fields.ts`): the field
 * is there with the type it has on the wire, or the call throws
 * `INVALID_RESPONSE`.
 */

import { describe, it, expect, vi } from 'vitest';
import { addEdgesBatch, getEdges } from '../src/backends/graph-backend';
import { getEdgeCount, getNodeEdges, graphSearch } from '../src/backends/missing-endpoints';
import { bulkDeletePoints, isEmpty, listCollections } from '../src/backends/crud-backend';
import { listIndexes } from '../src/backends/index-backend';
import {
  search,
  searchBatch,
  textSearch,
  hybridSearch,
  multiQuerySearch,
  multiQuerySearchIds,
  sparseSearchNamed,
  searchIds,
} from '../src/backends/search-backend';
import { query } from '../src/backends/query-backend';
import { countField, booleanField, arrayField } from '../src/backends/response-fields';
import { VelesDBError } from '../src/types';

type AnyTransport = never;
type Call = (transport: AnyTransport) => Promise<unknown>;

const transportAnswering = (data: unknown) =>
  ({
    requestJson: vi.fn().mockResolvedValue({ data }),
    sparseToRest: (sv: Record<number, number>) => sv,
  }) as unknown as AnyTransport;

const edge = { id: 1, source: 2, target: 3, label: 'L' } as never;
const v = [0.1, 0.2];

/** Call, the answer that carries nothing, and what the call returns for it. */
const ANSWERS: ReadonlyArray<[string, Call, Record<string, unknown>, unknown]> = [
  ['addEdgesBatch', (t) => addEdgesBatch(t, 'kg', [edge]), { added: 0 }, { added: 0 }],
  ['getEdgeCount', (t) => getEdgeCount(t, 'kg'), { count: 0 }, 0],
  ['bulkDeletePoints', (t) => bulkDeletePoints(t, 'c', [1]), { deleted_count: 0 }, 0],
  ['isEmpty', (t) => isEmpty(t, 'c'), { is_empty: false }, false],
  ['listCollections', (t) => listCollections(t), { collections: [] }, []],
  ['getEdges', (t) => getEdges(t, 'kg'), { edges: [], count: 0 }, []],
  ['getNodeEdges', (t) => getNodeEdges(t, 'kg', 1), { edges: [], count: 0 }, []],
  ['listIndexes', (t) => listIndexes(t, 'c'), { indexes: [], total: 0 }, []],
  ['graphSearch', (t) => graphSearch(t, 'kg', { vector: v }), { results: [] }, { results: [] }],
  ['search', (t) => search(t, 'c', v), { results: [] }, []],
  ['searchBatch', (t) => searchBatch(t, 'c', [{ vector: v }]), { results: [] }, []],
  ['textSearch', (t) => textSearch(t, 'c', 'q'), { results: [] }, []],
  ['hybridSearch', (t) => hybridSearch(t, 'c', v, 'q'), { results: [] }, []],
  ['multiQuerySearch', (t) => multiQuerySearch(t, 'c', [v, v]), { results: [] }, []],
  ['multiQuerySearchIds', (t) => multiQuerySearchIds(t, 'c', [v, v]), { results: [] }, []],
  ['sparseSearchNamed', (t) => sparseSearchNamed(t, 'c', { 1: 0.5 }, 'idx'), { results: [] }, []],
  ['searchIds', (t) => searchIds(t, 'c', v), { results: [] }, []],
];

/** What a proxy, a renamed field or a truncated body leaves of an answer. */
const NOT_AN_ANSWER: ReadonlyArray<[string, (good: Record<string, unknown>) => unknown]> = [
  ['an empty object', () => ({})],
  ['no body', () => undefined],
  ['null', () => null],
  ['a page of text', () => '<html>502</html>'],
  ['the field under another type', (good) =>
    Object.fromEntries(Object.keys(good).map((k) => [k, 'x']))],
];

describe.each(ANSWERS)('%s', (_name, call, good, expected) => {
  it('returns the answer that says "nothing" when the server says nothing', async () => {
    expect(await call(transportAnswering(good))).toEqual(expected);
  });

  it.each(NOT_AN_ANSWER)('refuses %s with INVALID_RESPONSE', async (_what, broken) => {
    const error = await call(transportAnswering(broken(good))).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(VelesDBError);
    expect(error).toMatchObject({ code: 'INVALID_RESPONSE' });
  });
});

describe('a VelesQL answer', () => {
  // The server's `QueryResponse` always carries `took_ms` and `meta`. They
  // were cast as read (`took_ms as number`, `meta.count as number`), so an
  // answer without them, or with a `took_ms` of `"1"`, came back as one
  // whose `tookMs` and `meta` were whatever the body held (review r3 L-2).
  const answer = {
    results: [],
    timing_ms: 0.4,
    took_ms: 0,
    rows_returned: 0,
    meta: { velesql_contract_version: '3.0.0', count: 0 },
  };
  const run = (data: unknown) => query(transportAnswering(data), 'c', 'SELECT * FROM c LIMIT 1');

  it('reads its rows, its counters, its duration and its meta', async () => {
    expect(await run(answer)).toEqual({
      results: [],
      stats: { executionTimeMs: 0.4, strategy: 'select', scannedNodes: 0 },
      tookMs: 0,
      meta: { velesqlContractVersion: '3.0.0', count: 0 },
    });
  });

  it.each(['results', 'timing_ms', 'rows_returned', 'took_ms', 'meta', 'meta.velesql_contract_version', 'meta.count'])(
    'refuses an answer without %s',
    async (field) => {
      const broken = structuredClone(answer) as Record<string, unknown>;
      const [head = field, leaf] = field.split('.');
      if (leaf === undefined) delete broken[head];
      else delete (broken[head] as Record<string, unknown>)[leaf];
      await expect(run(broken)).rejects.toMatchObject({
        code: 'INVALID_RESPONSE',
        message: expect.stringContaining(leaf === undefined ? field : `${head}.`),
      });
    }
  );

  it.each([
    ['took_ms', { ...answer, took_ms: '0' }],
    ['took_ms', { ...answer, took_ms: -1 }],
    ['took_ms', { ...answer, took_ms: 0.5 }],
    ['meta.count', { ...answer, meta: { ...answer.meta, count: '0' } }],
    ['meta.velesql_contract_version', { ...answer, meta: { ...answer.meta, velesql_contract_version: 3 } }],
  ])('refuses an answer whose %s is not of its wire kind', async (field, data) => {
    await expect(run(data)).rejects.toMatchObject({
      code: 'INVALID_RESPONSE',
      message: expect.stringContaining(field),
    });
  });
});

describe('a list of collections', () => {
  // Each entry is a collection name (core's `list_collections()` is a
  // `Vec<String>`). An entry that was not one was dropped, so a body of
  // `[42]` read as "there are no collections" (review r3 L-3).
  it.each([
    ['a number', [42]],
    ['null', [null]],
    ['an object without a name', [{}]],
    ['a name beside a number', ['c', 7]],
  ])('refuses an entry that is %s', async (_what, collections) => {
    const transport = transportAnswering({ collections });
    await expect(listCollections(transport)).rejects.toMatchObject({
      code: 'INVALID_RESPONSE',
      message: expect.stringContaining('collections'),
    });
  });
});

describe('an aggregation answer of query()', () => {
  // `/aggregate` answers `{ result, timing_ms, meta }`. Its `timing_ms` was read
  // with a `?? 0` before: an answer without it reported a 0 ms aggregation.
  const answer = { result: { count: 3 }, timing_ms: 0.7, meta: { velesql_contract_version: '3.0.0', count: 1 } };
  const run = (data: unknown) => query(transportAnswering(data), 'c', 'SELECT COUNT(*) FROM c');

  it('reports the duration the server measured', async () => {
    expect(await run(answer)).toMatchObject({
      result: { count: 3 },
      stats: { executionTimeMs: 0.7, strategy: 'aggregation' },
    });
  });

  // Review r4 F4: `result` was cast as read (`null` and `'oops'` came back as
  // the aggregation's result), `meta` was dropped, and `scannedNodes: 0` was
  // reported though the server counts no scanned node for an aggregation.
  it('returns its result and its meta, and no scanned-node count it does not have', async () => {
    expect(await run(answer)).toEqual({
      result: { count: 3 },
      stats: { executionTimeMs: 0.7, strategy: 'aggregation' },
      meta: { velesqlContractVersion: '3.0.0', count: 1 },
    });
    const grouped = { ...answer, result: [{ cat: 'a', count: 2 }], meta: { ...answer.meta, count: 1 } };
    expect(await run(grouped)).toMatchObject({ result: [{ cat: 'a', count: 2 }] });
  });

  // Review r5 L2: the row without `result` passed vacuously: the answer was
  // read as a SELECT's, whose refusal names `results`, which holds "result".
  // Each refusal is now asserted whole, the field and its wire kind.
  it.each([
    ['result object or list', { ...answer, result: null }],
    ['result object or list', { ...answer, result: 'oops' }],
    ['result object or list', { ...answer, result: 3 }],
    ['result object or list', { timing_ms: 0.7, meta: answer.meta }],
    ['result object or list', {}],
    ['meta.velesql_contract_version text', { result: { count: 3 }, timing_ms: 0.7 }],
    ['meta.count count', { ...answer, meta: { ...answer.meta, count: '1' } }],
    ['meta.velesql_contract_version text', { ...answer, meta: { ...answer.meta, velesql_contract_version: 3 } }],
  ])('refuses an answer that carries no %s', async (field, data) => {
    await expect(run(data)).rejects.toMatchObject({
      code: 'INVALID_RESPONSE',
      message: `The server's answer for the aggregation carries no ${field}`,
    });
  });

  it.each([
    ['without its duration', { result: { count: 3 }, meta: answer.meta }],
    ['with a duration that is not a number', { ...answer, timing_ms: '0.7' }],
  ])('refuses an answer %s', async (_what, data) => {
    await expect(run(data)).rejects.toMatchObject({
      code: 'INVALID_RESPONSE',
      message: expect.stringContaining('timing_ms'),
    });
  });
});

describe('a batch search answer', () => {
  // Each entry of `results` is one search's `{ results }`: an entry without
  // its own list is not "this search found nothing".
  const run = (data: unknown) => searchBatch(transportAnswering(data), 'c', [{ vector: v }, { vector: v }]);

  it('reads one list per search', async () => {
    expect(await run({ results: [{ results: [] }, { results: [{ id: '1', score: 1 }] }] })).toEqual([
      [],
      [{ id: '1', score: 1 }],
    ]);
  });

  it.each([
    ['an entry without its list', { results: [{ results: [] }, {}] }],
    ['an entry that is not an object', { results: [{ results: [] }, null] }],
  ])('refuses %s', async (_what, data) => {
    await expect(run(data)).rejects.toMatchObject({
      code: 'INVALID_RESPONSE',
      message: expect.stringContaining('results list'),
    });
  });
});

describe('the readers', () => {
  it('name the field and what was asked', () => {
    expect(() => countField({}, 'added', "the edges added to 'kg'")).toThrow(
      "The server's answer for the edges added to 'kg' carries no added count"
    );
    expect(() => booleanField({ is_empty: 1 }, 'is_empty', 'x')).toThrow(/carries no is_empty flag/);
    expect(() => arrayField({ results: {} }, 'results', 'x')).toThrow(/carries no results list/);
  });

  it.each([-1, 1.5, '3', null, Number.NaN, 2 ** 53])('a count is a non-negative safe integer, not %s', (value) => {
    expect(() => countField({ n: value }, 'n', 'x')).toThrow(VelesDBError);
  });

  it('reads what is there', () => {
    expect(countField({ n: 0 }, 'n', 'x')).toBe(0);
    expect(booleanField({ b: false }, 'b', 'x')).toBe(false);
    expect(arrayField({ a: [] }, 'a', 'x')).toEqual([]);
  });
});
