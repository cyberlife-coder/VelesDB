/**
 * `query()` answers a `QueryApiResponse`: a SELECT's rows or an
 * aggregation's result. Review r5 M1: since the aggregation member lost
 * `stats.scannedNodes` (it was a fixed 0), `answer.stats.scannedNodes` no
 * longer compiles on the union, a SELECT caller's included; one exported
 * guard narrows it.
 */
import { describe, it, expect, expectTypeOf, vi } from 'vitest';
import {
  isAggregationResponse,
  type AggregationQueryResponse,
  type AggregationStats,
  type QueryApiResponse,
  type QueryResponse,
} from '../src';
import { query } from '../src/backends/query-backend';

const meta = { velesql_contract_version: '3.0.0', count: 1 };
const answering = (data: unknown) =>
  ({ requestJson: vi.fn().mockResolvedValue({ data }) }) as unknown as Parameters<typeof query>[0];

describe('isAggregationResponse', () => {
  it('tells the two answers of query() apart', async () => {
    const rows = await query(
      answering({ results: [{ id: 1 }], timing_ms: 0.5, rows_returned: 1, took_ms: 0, meta }),
      'c',
      'SELECT * FROM c LIMIT 1'
    );
    const aggregation = await query(answering({ result: { count: 3 }, timing_ms: 0.7, meta }), 'c', 'SELECT COUNT(*) FROM c');

    expect(isAggregationResponse(rows)).toBe(false);
    expect(isAggregationResponse(aggregation)).toBe(true);
  });

  it('narrows the union to each member', () => {
    const scanned = (answer: QueryApiResponse): number | undefined => {
      if (isAggregationResponse(answer)) {
        expectTypeOf(answer).toEqualTypeOf<AggregationQueryResponse>();
        return answer.meta?.count;
      }
      expectTypeOf(answer).toEqualTypeOf<QueryResponse>();
      return answer.stats.scannedNodes;
    };

    expect(scanned({ results: [], stats: { executionTimeMs: 1, strategy: 'select', scannedNodes: 4 } })).toBe(4);
    expect(scanned({ result: {}, stats: { executionTimeMs: 1, strategy: 'aggregation' }, meta: { velesqlContractVersion: '3.0.0', count: 1 } })).toBe(1);
  });

  it('pins both members of the answer', () => {
    expectTypeOf<QueryApiResponse>().toEqualTypeOf<QueryResponse | AggregationQueryResponse>();
    expectTypeOf<QueryResponse['stats']>().toHaveProperty('scannedNodes');
    expectTypeOf<AggregationQueryResponse['stats']>().toEqualTypeOf<AggregationStats>();
    expectTypeOf<AggregationStats>().not.toHaveProperty('scannedNodes');
    expectTypeOf<AggregationQueryResponse>().toHaveProperty('result');
    expectTypeOf<AggregationQueryResponse>().toHaveProperty('meta');
    // The migration: an answer read without narrowing has no scanned-node count.
    // @ts-expect-error `scannedNodes` is on the rows member only
    const unnarrowed = (answer: QueryApiResponse) => answer.stats.scannedNodes;
    expect(typeof unnarrowed).toBe('function');
  });
});
