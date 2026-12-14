/**
 * Scroll Backend operations for VelesDB REST API.
 *
 * Implements cursor-based scroll pagination for iterating over collection points.
 */

import type { ScrollRequest, ScrollResponse } from '../types';
import type { BaseTransport } from './shared';
import { throwOnError, collectionPath } from './shared';
import { normalizeFilter } from '../filter';
import { parsePointId } from './point-id';
import { answerOf } from './response-fields';

/** Minimal transport interface for scroll operations. */
export type ScrollTransport = BaseTransport;

/** Raw API response shape (snake_case). */
interface ScrollApiResponse {
  points: Array<{
    id: string | number;
    vector?: number[];
    payload?: Record<string, unknown>;
  }>;
  next_cursor: string | number | null;
}

/**
 * Scroll through collection points with cursor-based pagination.
 *
 * @param transport - Transport for HTTP requests
 * @param collection - Collection name
 * @param request - Optional scroll parameters (cursor, batchSize, filter).
 *   The cursor is the id of the point to resume after: anything that is not
 *   a u64 is a `ValidationError` before a request is sent.
 * @returns Scroll response with points and next cursor
 */
export async function scroll(
  transport: ScrollTransport,
  collection: string,
  request?: ScrollRequest
): Promise<ScrollResponse> {
  // Build request body, mapping camelCase → snake_case
  const body: Record<string, unknown> = {};
  if (request?.cursor !== undefined) {
    // "Resume after this point": the cursor is a point id, read by the gate.
    body.cursor = parsePointId(request.cursor, 'Scroll cursor');
  }
  if (request?.batchSize !== undefined) {
    body.batch_size = request.batchSize;
  }
  if (request?.filter !== undefined) {
    body.filter = normalizeFilter(request.filter);
  }

  const response = await transport.requestJson<ScrollApiResponse>(
    'POST',
    `${collectionPath(collection)}/points/scroll`,
    body
  );

  throwOnError(response, `Collection '${collection}'`);

  const data = answerOf<ScrollApiResponse>(response.data, `the scroll of collection '${collection}'`, {
    points: 'list',
    next_cursor: 'id or null',
  });
  return {
    points: data.points,
    nextCursor: data.next_cursor,
  };
}
