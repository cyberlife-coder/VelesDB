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
import { answerOf } from './response-fields';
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

  const response = await transport.requestJson<{ results: unknown[] }>(
    'POST',
    '/query',
    { query: queryString }
  );

  throwOnError(response);

  // `TRAIN QUANTIZER` answers as a query: one row whose `status` says what
  // the server did (`"trained"`), beside the trained parameters.
  const what = `the quantizer training of collection '${collection}'`;
  const { results } = answerOf<{ results: [{ status: string }, ...unknown[]] }>(response.data, what, {
    results: 'list',
    'results.0.status': 'text',
  });
  return results[0].status;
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

/** What `/stream/upsert` answers: the counts of what it did with each line. */
interface StreamUpsertWire {
  message: string;
  inserted: number;
  malformed: number;
  failed_upserts: number;
  network_errors: number;
}

const STREAM_UPSERT_FIELDS = {
  message: 'text',
  inserted: 'count',
  malformed: 'count',
  failed_upserts: 'count',
  network_errors: 'count',
} as const;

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
  const body = docs.map((doc) => toStreamUpsertLine(transport, doc)).join('\n');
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
    return await readStreamUpsertAnswer(transport, collection, response);
  } catch (error) {
    clearTimeout(timeoutId);
    throw toStreamUpsertError(error);
  }
}

/** One NDJSON line of `/points/stream`: the point as the server's `Point` reads it. */
function toStreamUpsertLine(transport: StreamingTransport, doc: VectorDocument): string {
  const point: Record<string, unknown> = {
    id: requireSafeRangeId(transport.parseRestPointId(doc.id)),
    vector: toNumberArray(doc.vector),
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
}

/** The typed error for a refused stream upsert, or its counts read from the answer. */
async function readStreamUpsertAnswer(
  transport: StreamingTransport,
  collection: string,
  response: Response
): Promise<StreamUpsertResponse> {
  if (response.status === 429) {
    throw new BackpressureError();
  }

  if (!response.ok) {
    const errorPayload = transport.extractErrorPayload(await safeJsonParse(response));
    throw new VelesDBError(
      errorPayload.message ?? `HTTP ${response.status}`,
      errorPayload.code ?? transport.mapStatusToErrorCode(response.status)
    );
  }

  const data = answerOf<StreamUpsertWire>(
    await safeJsonParse(response),
    `the stream upsert into collection '${collection}'`,
    STREAM_UPSERT_FIELDS
  );
  return {
    message: data.message,
    inserted: data.inserted,
    malformed: data.malformed,
    failedUpserts: data.failed_upserts,
    networkErrors: data.network_errors,
  };
}

/** Typed SDK errors pass through; an abort is a timeout; anything else a ConnectionError. */
function toStreamUpsertError(error: unknown): Error {
  if (error instanceof BackpressureError || error instanceof VelesDBError) {
    return error;
  }

  if (error instanceof Error && error.name === 'AbortError') {
    return new ConnectionError('Request timeout');
  }

  return new ConnectionError(
    `Stream upsert failed: ${error instanceof Error ? error.message : 'Unknown error'}`,
    error instanceof Error ? error : undefined
  );
}
