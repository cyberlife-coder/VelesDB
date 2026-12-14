/**
 * Streaming Backend operations for VelesDB REST API.
 *
 * Extracted from rest.ts to keep file size manageable.
 * Implements: trainPq, streamInsert, streamUpsertPoints.
 */

import type {
  VectorDocument,
  PqTrainOptions,
  SparseVector,
  RestPointId,
  StreamUpsertResponse,
  StreamingConfig,
} from '../types';
import { BackpressureError, ConnectionError, ValidationError, VelesDBError } from '../types';
import type { BaseTransport } from './shared';
import {
  throwOnError,
  collectionPath,
  toNumberArray,
  validateCollectionName,
  safeJsonParse,
} from './shared';

/** Minimal transport interface for streaming operations. */
export interface StreamingTransport extends BaseTransport {
  readonly baseUrl: string;
  readonly apiKey: string | undefined;
  readonly timeout: number;

  parseRestPointId(id: string | number): RestPointId;
  sparseVectorToRestFormat(sv: SparseVector): Record<string, number>;
  mapStatusToErrorCode(status: number): string;
  extractErrorPayload(data: unknown): { code?: string; message?: string };
}

export async function trainPq(
  transport: StreamingTransport,
  collection: string,
  options?: PqTrainOptions
): Promise<string> {
  // Defence-in-depth: the collection name is interpolated into the
  // VelesQL query below (the grammar does not bind identifiers as
  // parameters at this position), so we validate client-side with the
  // exact same rules as the core Rust validator to prevent injection.
  // Fixes #597.
  validateCollectionName(collection);

  const m = options?.m ?? 8;
  const k = options?.k ?? 256;
  const withClause = options?.opq
    ? `WITH (m=${m}, k=${k}, type=opq)`
    : `WITH (m=${m}, k=${k})`;
  const queryString = `TRAIN QUANTIZER ON ${collection} ${withClause}`;

  const response = await transport.requestJson<{ message: string }>(
    'POST',
    '/query',
    { query: queryString }
  );

  throwOnError(response);

  return response.data?.message ?? 'PQ training initiated';
}

/**
 * Why streamInsert does NOT use transport.requestJson:
 *
 * 1. **Backpressure signalling** — the streaming endpoint returns HTTP 429 to
 *    signal backpressure (the ingestion channel is full), which is semantically
 *    different from a rate-limit 429.  requestJson maps every non-2xx status to
 *    a generic VelesDBError; here we must catch 429 *before* that mapping and
 *    raise BackpressureError so callers can react with back-off logic.
 *
 * 2. **Custom endpoint** — the target URL is
 *    `<collection>/stream/insert`, not the shared `/query` endpoint used by
 *    requestJson, so the helper's URL construction does not apply.
 *
 * 3. **202 Accepted** — the endpoint may return 202 (enqueued, not yet
 *    persisted) as a success code; requestJson treats only 2xx as success
 *    but does not special-case 202 vs 200 for streaming semantics.
 *
 * 4. **No sparse vector** — the server's `StreamInsertRequest` is
 *    `{id, vector, payload}` only, so a `sparse_vector` field sent here would
 *    be silently ignored (serde drops unknown fields). Sparse vectors must
 *    go through `upsert`/`upsertBatch` or the NDJSON `streamUpsertPoints`,
 *    whose `Point` deserialiser accepts them; this function therefore does
 *    not send the field at all rather than imply support the route lacks.
 */
export async function streamInsert(
  transport: StreamingTransport,
  collection: string,
  docs: VectorDocument[]
): Promise<void> {
  for (const doc of docs) {
    const restId = transport.parseRestPointId(doc.id);
    const vector = toNumberArray(doc.vector);

    const body: Record<string, unknown> = {
      id: restId,
      vector,
      payload: doc.payload ?? null,
    };

    const url = `${transport.baseUrl}${collectionPath(collection)}/stream/insert`;
    const headers: Record<string, string> = {
      'Content-Type': 'application/json',
    };

    if (transport.apiKey) {
      headers['Authorization'] = `Bearer ${transport.apiKey}`;
    }

    const controller = new AbortController();
    const timeoutId = setTimeout(() => controller.abort(), transport.timeout);

    try {
      const response = await fetch(url, {
        method: 'POST',
        headers,
        body: JSON.stringify(body),
        signal: controller.signal,
      });

      clearTimeout(timeoutId);

      if (response.status === 429) {
        throw new BackpressureError();
      }

      if (!response.ok && response.status !== 202) {
        const data = await safeJsonParse(response);
        const errorPayload = transport.extractErrorPayload(data);
        throw new VelesDBError(
          errorPayload.message ?? `HTTP ${response.status}`,
          errorPayload.code ?? transport.mapStatusToErrorCode(response.status)
        );
      }
    } catch (error) {
      clearTimeout(timeoutId);

      if (error instanceof BackpressureError || error instanceof VelesDBError) {
        throw error;
      }

      if (error instanceof Error && error.name === 'AbortError') {
        throw new ConnectionError('Request timeout');
      }

      throw new ConnectionError(
        `Stream insert failed: ${error instanceof Error ? error.message : 'Unknown error'}`,
        error instanceof Error ? error : undefined
      );
    }
  }
}

/**
 * Enable the bounded streaming-ingestion channel on a collection.
 *
 * POSTs the optional `StreamingConfig` to `/collections/{name}/stream/enable`
 * as a snake_case JSON body. Omitted fields are left out of the body so the
 * server applies its own defaults (`buffer_size` 10000, `batch_size` 128,
 * `flush_interval_ms` 50). A non-2xx response raises `VelesDBError` and an
 * abort raises `ConnectionError` (both via the shared `requestJson` path).
 */
export async function enableStreaming(
  transport: StreamingTransport,
  collection: string,
  config?: StreamingConfig
): Promise<void> {
  const body: Record<string, number> = {};
  if (config?.bufferSize !== undefined) {
    body.buffer_size = config.bufferSize;
  }
  if (config?.batchSize !== undefined) {
    body.batch_size = config.batchSize;
  }
  if (config?.flushIntervalMs !== undefined) {
    body.flush_interval_ms = config.flushIntervalMs;
  }

  const response = await transport.requestJson(
    'POST',
    `${collectionPath(collection)}/stream/enable`,
    body
  );

  throwOnError(response);
}

/**
 * Reject precision-critical string ids on the NDJSON bulk path.
 *
 * The `/points/stream` endpoint deserialises each line into core `Point`,
 * whose id is a plain JSON-number u64 (no string-or-number deserialiser), so
 * a string id (> 2^53-1, kept verbatim by `parseRestPointId`) must fail fast
 * here instead of being forwarded and counted as `malformed` by the server.
 */
function requireSafeRangeId(restId: RestPointId): number {
  if (typeof restId === 'string') {
    throw new ValidationError(
      `streamUpsertPoints requires ids in the JS safe integer range (0..${Number.MAX_SAFE_INTEGER}); ` +
        `use upsert/upsertBatch for string ids above it. Received: ${restId}`
    );
  }
  return restId;
}

/**
 * Batch upsert points via the NDJSON streaming endpoint.
 *
 * Sends all documents as a single `application/x-ndjson` POST to
 * `POST /collections/{name}/points/stream`. The server reads that body line
 * by line and never buffers it whole, so the route has no body limit: what
 * `[server] max_body_size` (100 MiB by default) bounds there is one line. A
 * longer line is dropped and counted in `malformed`; the batch goes on.
 * Each document is serialised as one JSON line (NDJSON format) matching the
 * server-side `Point` schema: `{ "id": <u64>, "vector": [...], "payload": {...} }`.
 *
 * Unlike `streamInsert` (which sends one point per HTTP request via the
 * bounded ingestion channel), this function sends the entire batch in a
 * single request, making it far more efficient for bulk loads.
 *
 * The server returns statistics about the processing (inserted, malformed,
 * failed, network errors). If any points failed, the function still resolves
 * with the response so the caller can inspect partial results. A 429 response
 * raises `BackpressureError` for caller-side retry logic.
 */
export async function streamUpsertPoints(
  transport: StreamingTransport,
  collection: string,
  docs: VectorDocument[]
): Promise<StreamUpsertResponse> {
  const ndjsonLines = docs.map(doc => {
    const restId = requireSafeRangeId(transport.parseRestPointId(doc.id));
    const vector = toNumberArray(doc.vector);

    const point: Record<string, unknown> = {
      id: restId,
      vector,
      payload: doc.payload ?? null,
    };

    if (doc.sparseVector) {
      point.sparse_vector = transport.sparseVectorToRestFormat(doc.sparseVector);
    }
    if (doc.sparseVectors) {
      // The server-side `Point` deserialiser accepts `sparse_vectors`, so the
      // named map goes through here too (unlike the single-point
      // `/stream/insert`, whose DTO has no sparse field at all).
      const named: Record<string, Record<string, number>> = {};
      for (const [indexName, sv] of Object.entries(doc.sparseVectors)) {
        named[indexName] = transport.sparseVectorToRestFormat(sv);
      }
      point.sparse_vectors = named;
    }

    return JSON.stringify(point);
  });

  const body = ndjsonLines.join('\n');
  const url = `${transport.baseUrl}${collectionPath(collection)}/points/stream`;
  const headers: Record<string, string> = {
    'Content-Type': 'application/x-ndjson',
  };

  if (transport.apiKey) {
    headers['Authorization'] = `Bearer ${transport.apiKey}`;
  }

  const controller = new AbortController();
  const timeoutId = setTimeout(() => controller.abort(), transport.timeout);

  try {
    const response = await fetch(url, {
      method: 'POST',
      headers,
      body,
      signal: controller.signal,
    });

    clearTimeout(timeoutId);

    if (response.status === 429) {
      throw new BackpressureError();
    }

    if (!response.ok) {
      const data = await safeJsonParse(response);
      const errorPayload = transport.extractErrorPayload(data);
      throw new VelesDBError(
        errorPayload.message ?? `HTTP ${response.status}`,
        errorPayload.code ?? transport.mapStatusToErrorCode(response.status)
      );
    }

    const data = await safeJsonParse(response);
    return {
      message: typeof data.message === 'string' ? data.message : 'Stream processed',
      inserted: typeof data.inserted === 'number' ? data.inserted : 0,
      malformed: typeof data.malformed === 'number' ? data.malformed : 0,
      failedUpserts: typeof data.failed_upserts === 'number' ? data.failed_upserts : 0,
      networkErrors: typeof data.network_errors === 'number' ? data.network_errors : 0,
    };
  } catch (error) {
    clearTimeout(timeoutId);

    if (error instanceof BackpressureError || error instanceof VelesDBError) {
      throw error;
    }

    if (error instanceof Error && error.name === 'AbortError') {
      throw new ConnectionError('Request timeout');
    }

    throw new ConnectionError(
      `Stream upsert failed: ${error instanceof Error ? error.message : 'Unknown error'}`,
      error instanceof Error ? error : undefined
    );
  }
}
