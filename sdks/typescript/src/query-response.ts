/**
 * The two answers of `query()`, told apart in one place.
 *
 * @packageDocumentation
 */

import type { AggregationQueryResponse, QueryApiResponse } from './types';

/**
 * Whether a `query()` answer is an aggregation's (`GROUP BY`, `COUNT`,
 * `SUM`, ...): its `result` and `meta`, and stats without a scanned-node
 * count. Otherwise it is a statement's rows (`QueryResponse`: `results`
 * and `stats.scannedNodes`). Narrow the answer with it before reading a
 * field one member has and the other does not.
 *
 * @example
 * ```typescript
 * const answer = await db.query('docs', 'SELECT * FROM docs LIMIT 5');
 * if (!isAggregationResponse(answer)) {
 *   console.log(answer.results.length, answer.stats.scannedNodes);
 * }
 * ```
 */
export function isAggregationResponse(answer: QueryApiResponse): answer is AggregationQueryResponse {
  return 'result' in answer;
}
