/**
 * REST Backend Integration Tests
 * 
 * Tests the RestBackend class with mocked fetch
 */

import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { RestBackend } from '../src/backends/rest';
import { VelesDBError, NotFoundError, ConnectionError, ValidationError } from '../src/types';
import {
  CollectionNotFoundError,
  DimensionMismatchError,
  VectorRequiredError,
} from '../src/errors';

// Mock global fetch
const mockFetch = vi.fn();
global.fetch = mockFetch;

describe('RestBackend', () => {
  let backend: RestBackend;

  beforeEach(() => {
    vi.clearAllMocks();
    backend = new RestBackend('http://localhost:8080', 'test-api-key');
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  describe('initialization', () => {
    it('should initialize with health check', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ status: 'ok' }),
      });

      await backend.init();
      expect(backend.isInitialized()).toBe(true);
      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/health',
        expect.objectContaining({
          method: 'GET',
          headers: expect.objectContaining({
            'Authorization': 'Bearer test-api-key',
          }),
        })
      );
    });

    it('should throw on connection failure', async () => {
      mockFetch.mockRejectedValueOnce(new Error('Network error'));
      await expect(backend.init()).rejects.toThrow(ConnectionError);
    });

    it('should throw on unhealthy server', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: false,
        json: () => Promise.resolve({ code: 'SERVER_ERROR', message: 'Internal error' }),
      });
      await expect(backend.init()).rejects.toThrow(ConnectionError);
    });
  });

  describe('collection operations', () => {
    beforeEach(async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ status: 'ok' }),
      });
      await backend.init();
      vi.clearAllMocks();
    });

    it('should create a collection', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ name: 'test', dimension: 128 }),
      });

      await backend.createCollection('test', { dimension: 128, metric: 'cosine' });

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({
            name: 'test',
            dimension: 128,
            metric: 'cosine',
            storage_mode: 'full',
            collection_type: 'vector',
          }),
        })
      );
    });

    it('should get a collection', async () => {
      // Real wire shape: `CollectionResponse` sends `point_count` and
      // `storage_mode` (snake_case), which the backend maps to
      // `count` / `storageMode`.
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () =>
          Promise.resolve({
            name: 'test',
            dimension: 128,
            metric: 'cosine',
            point_count: 100,
            storage_mode: 'full',
          }),
      });

      const col = await backend.getCollection('test');
      expect(col?.name).toBe('test');
      expect(col?.dimension).toBe(128);
      expect(col?.count).toBe(100);
      expect(col?.storageMode).toBe('full');
    });

    it('should bulk delete points via POST points/delete', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ deleted_count: 2 }),
      });

      const count = await backend.bulkDelete('docs', [5, 42]);

      expect(count).toBe(2);
      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/docs/points/delete',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({ ids: ['5', '42'] }),
        })
      );
    });

    it('should return null for non-existent collection (typed VELES-002)', async () => {
      // Modern server emits the VELES-002 code verbatim via
      // `core_error_response`; the transport layer recognises
      // `CollectionNotFoundError` as the "absent" signal and returns null.
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 404,
        json: () => Promise.resolve({
          code: 'VELES-002',
          error: "[VELES-002] Collection 'nonexistent' not found",
        }),
      });

      const col = await backend.getCollection('nonexistent');
      expect(col).toBeNull();
    });

    it('should return null for non-existent collection (legacy status-derived NOT_FOUND)', async () => {
      // Legacy server handlers that still use `error_response` omit
      // the `code` field entirely. The transport layer falls back to
      // `mapStatusToErrorCode(404)` → `'NOT_FOUND'`, which
      // `returnNullOnNotFound` recognises via `isNotFoundError`. This
      // guards against the regression described in PR #586 Devin
      // finding #1 where the pre-fix `instanceof CollectionNotFoundError`
      // check missed the legacy format and threw instead of returning null.
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 404,
        json: () => Promise.resolve({
          error: "Collection 'nonexistent' not found",
        }),
      });

      const col = await backend.getCollection('nonexistent');
      expect(col).toBeNull();
    });

    it('throwOnError preserves legacy NotFoundError when resourceLabel provided (PR #586 Devin #7)', async () => {
      // Pre-v1.13 callers narrow on `(e instanceof NotFoundError)` for
      // REST 404 responses without VELES codes. The commit that
      // introduced parseVelesError temporarily lost this path; this
      // regression test guards against losing it again.
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 404,
        json: () => Promise.resolve({
          error: 'Collection not found',
        }),
      });
      // getCollection uses returnNullOnNotFound (returns null), so
      // reach into a method that calls throwOnError with a label:
      // listCollections on a backend that 404s is unusual, but we
      // can exercise the helper directly via a method that passes
      // resourceLabel. `multiQuerySearch` calls
      // `throwOnError(response, "Collection '...'")`.
      await expect(
        backend.multiQuerySearch('missing', [[0.1, 0.2]])
      ).rejects.toThrow(NotFoundError);
    });

    it('should delete a collection', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({}),
      });

      await backend.deleteCollection('test');
      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/test',
        expect.objectContaining({ method: 'DELETE' })
      );
    });

    it('should list collections', async () => {
      // Real wire shape: `GET /collections` answers `{ "collections": [...] }`
      // with collection NAMES (core `list_collections()` -> Vec<String>); the
      // backend hydrates each name via `GET /collections/{name}`.
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ collections: ['col1', 'col2'] }),
      });
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () =>
          Promise.resolve({ name: 'col1', dimension: 128, metric: 'cosine', point_count: 3, storage_mode: 'full' }),
      });
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () =>
          Promise.resolve({ name: 'col2', dimension: 256, metric: 'dot', point_count: 0, storage_mode: 'sq8' }),
      });

      const list = await backend.listCollections();
      expect(list.length).toBe(2);
      expect(list[0]).toMatchObject({ name: 'col1', dimension: 128, count: 3, storageMode: 'full' });
      expect(list[1]).toMatchObject({ name: 'col2', dimension: 256, count: 0, storageMode: 'sq8' });
      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections',
        expect.objectContaining({ method: 'GET' })
      );
    });
  });

  describe('vector operations', () => {
    beforeEach(async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ status: 'ok' }),
      });
      await backend.init();
      vi.clearAllMocks();
    });

    // The REST backend relays core's refusal, which the WASM backend raises
    // itself for the same input (`wasm-backend.test.ts`): an empty vector is
    // VELES-016, one of another length VELES-004.
    it.each([
      ['an empty vector', [], 'VELES-016', VectorRequiredError,
        "[VELES-016] Vector required for collection 'test' (not metadata-only)"],
      ['a vector of another length', [1.0, 0.0], 'VELES-004', DimensionMismatchError,
        '[VELES-004] Dimension mismatch: expected 3, got 2'],
    ])('relays core\'s refusal of %s on upsert', async (_label, vector, code, ErrorClass, error) => {
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 400,
        json: () => Promise.resolve({ code, error }),
      });

      const outcome = await backend.upsert('test', { id: 1, vector }).catch((err) => err);

      expect(outcome).toBeInstanceOf(ErrorClass);
      expect(outcome.code).toBe(code);
    });

    // The REST backend relays core's refusal, which the WASM backend raises
    // itself for the same input (`wasm-backend.test.ts`): an empty vector is
    // VELES-016, one of another length VELES-004.
    it.each([
      ['an empty vector', [], 'VELES-016', VectorRequiredError,
        "[VELES-016] Vector required for collection 'test' (not metadata-only)"],
      ['a vector of another length', [1.0, 0.0], 'VELES-004', DimensionMismatchError,
        '[VELES-004] Dimension mismatch: expected 3, got 2'],
    ])('relays core\'s refusal of %s on upsert', async (_label, vector, code, ErrorClass, error) => {
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 400,
        json: () => Promise.resolve({ code, error }),
      });

      const outcome = await backend.upsert('test', { id: 1, vector }).catch((err) => err);

      expect(outcome).toBeInstanceOf(ErrorClass);
      expect(outcome.code).toBe(code);
    });

    it('should upsert a vector', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({}),
      });

      await backend.upsert('test', {
        id: 1,
        vector: [1.0, 0.0, 0.0],
        payload: { title: 'Test' },
      });

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/test/points',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({
            points: [{
              id: 1,
              vector: [1.0, 0.0, 0.0],
              payload: { title: 'Test' },
            }],
          }),
        })
      );
    });

    it('should upsert batch', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({}),
      });

      await backend.upsertBatch('test', [
        { id: 1, vector: [1.0, 0.0] },
        { id: 2, vector: [0.0, 1.0] },
      ]);

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/test/points',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({
            points: [
              { id: 1, vector: [1.0, 0.0], payload: null },
              { id: 2, vector: [0.0, 1.0], payload: null },
            ],
          }),
        })
      );
    });

    it('should forward sparse_vector and sparse_vectors on upsert', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({}),
      });

      await backend.upsert('test', {
        id: 7,
        vector: [1.0, 0.0],
        sparseVector: { 42: 0.5 },
        sparseVectors: { title_bm25: { 1337: 1.2 } },
      });

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/test/points',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({
            points: [{
              id: 7,
              vector: [1.0, 0.0],
              payload: null,
              sparse_vector: { '42': 0.5 },
              sparse_vectors: { title_bm25: { '1337': 1.2 } },
            }],
          }),
        })
      );
    });

    it('forwards sparseVector as sparse_vector on upsert', async () => {
      // Pinned defect: the REST upsert silently dropped sparseVector while
      // the server accepts it and the streaming backend forwarded it —
      // producing an empty sparse index and degraded hybrid search.
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({}),
      });

      await backend.upsert('test', {
        id: 1,
        vector: [1.0, 0.0],
        payload: { title: 'Test' },
        sparseVector: { 10: 0.5, 42: 1.25 },
      });

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/test/points',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({
            points: [{
              id: 1,
              vector: [1.0, 0.0],
              payload: { title: 'Test' },
              sparse_vector: { '10': 0.5, '42': 1.25 },
            }],
          }),
        })
      );
    });

    it('forwards sparseVector per point on upsertBatch', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({}),
      });

      await backend.upsertBatch('test', [
        { id: 1, vector: [1.0, 0.0], sparseVector: { 7: 2.0 } },
        { id: 2, vector: [0.0, 1.0] },
      ]);

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/test/points',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({
            points: [
              { id: 1, vector: [1.0, 0.0], payload: null, sparse_vector: { '7': 2.0 } },
              { id: 2, vector: [0.0, 1.0], payload: null },
            ],
          }),
        })
      );
    });

    it('should search vectors', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({
          results: [
            { id: '1', score: 0.95 },
            { id: '2', score: 0.85 },
          ],
        }),
      });

      const results = await backend.search('test', [1.0, 0.0], { k: 5 });
      expect(results.length).toBe(2);
      expect(results[0]!.score).toBe(0.95);
      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/test/search',
        expect.objectContaining({
          body: JSON.stringify({
            top_k: 5,
            vector: [1.0, 0.0],
          }),
        })
      );
    });

    // The server's `delete_point` wire shape (pinned by the server's
    // `test_delete_point_by_id`): 200 `{ message, id }` when a point was
    // removed, 404 `VELES-003` when none was stored under the id, 404
    // `VELES-002` when the collection is missing.
    it('should delete a vector', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ message: 'Point deleted', id: '1' }),
      });

      const deleted = await backend.delete('test', 1);
      expect(deleted).toBe(true);
    });

    it('delete returns false when no point was stored under the id', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 404,
        json: () => Promise.resolve({
          code: 'VELES-003',
          error: '[VELES-003] Point 1 not found',
        }),
      });

      await expect(backend.delete('test', 1)).resolves.toBe(false);
    });

    it('delete throws when the collection is missing', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 404,
        json: () => Promise.resolve({
          code: 'VELES-002',
          error: "[VELES-002] Collection 'ghost' not found",
        }),
      });

      await expect(backend.delete('ghost', 1)).rejects.toThrow(CollectionNotFoundError);
    });

    it('get returns null for a missing point but throws for a missing collection', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 404,
        json: () => Promise.resolve({
          code: 'VELES-003',
          error: '[VELES-003] Point 1 not found',
        }),
      });
      await expect(backend.get('test', 1)).resolves.toBeNull();

      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 404,
        json: () => Promise.resolve({
          code: 'VELES-002',
          error: "[VELES-002] Collection 'ghost' not found",
        }),
      });
      await expect(backend.get('ghost', 1)).rejects.toThrow(CollectionNotFoundError);
    });

    it('should get a vector', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ id: 1, vector: [1.0, 0.0], payload: { title: 'Test' } }),
      });

      const doc = await backend.get('test', 1);
      expect(doc?.id).toBe(1);
      expect(doc?.payload).toEqual({ title: 'Test' });
    });

    it('should reject non-numeric IDs for REST operations', async () => {
      await expect(
        backend.upsert('test', {
          id: 'doc-1',
          vector: [1.0, 0.0, 0.0],
        })
      ).rejects.toThrow(ValidationError);

      await expect(backend.get('test', 'doc-1')).rejects.toThrow(ValidationError);
      await expect(backend.delete('test', 'doc-1')).rejects.toThrow(ValidationError);
    });

    it('should reject IDs above JS safe integer range for REST operations', async () => {
      const tooLarge = Number.MAX_SAFE_INTEGER + 1;

      await expect(
        backend.upsert('test', {
          id: tooLarge,
          vector: [1.0, 0.0, 0.0],
        })
      ).rejects.toThrow(ValidationError);

      await expect(backend.get('test', tooLarge)).rejects.toThrow(ValidationError);
      await expect(backend.delete('test', tooLarge)).rejects.toThrow(ValidationError);
    });
  });

  describe('multiQuerySearch', () => {
    beforeEach(async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ status: 'ok' }),
      });
      await backend.init();
      vi.clearAllMocks();
    });

    it('should send POST to /search/multi with correct body', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ results: [{ id: '1', score: 0.95 }] }),
      });

      const vectors = [[0.1, 0.2], [0.3, 0.4]];
      const options = { k: 10, fusion: 'rrf' as const, fusionParams: { k: 60 } };
      
      await backend.multiQuerySearch('test', vectors, options);

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/test/search/multi',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({
            vectors: vectors,
            top_k: 10,
            strategy: 'rrf',
            rrf_k: 60,
            avg_weight: undefined,
            max_weight: undefined,
            hit_weight: undefined,
            filter: undefined,
          }),
        })
      );
    });

    it('should forward weighted fusion params', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ results: [] }),
      });

      await backend.multiQuerySearch('test', [[0.1, 0.2]], {
        fusion: 'weighted',
        fusionParams: {
          avgWeight: 0.6,
          maxWeight: 0.3,
          hitWeight: 0.1,
        },
      });

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/test/search/multi',
        expect.objectContaining({
          body: JSON.stringify({
            vectors: [[0.1, 0.2]],
            top_k: 10,
            strategy: 'weighted',
            rrf_k: 60,
            avg_weight: 0.6,
            max_weight: 0.3,
            hit_weight: 0.1,
            filter: undefined,
          }),
        })
      );
    });

    it('should return fused search results', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ 
          results: [
            { id: '1', score: 0.95 },
            { id: '2', score: 0.85 }
          ] 
        }),
      });

      const results = await backend.multiQuerySearch('test', [[0.1, 0.2]], { k: 5 });
      
      expect(results.length).toBe(2);
      expect(results[0]!.id).toBe('1');
      expect(results[0]!.score).toBe(0.95);
    });

    it('should handle collection not found (typed VELES-002 → CollectionNotFoundError)', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 404,
        json: () => Promise.resolve({
          code: 'VELES-002',
          error: "[VELES-002] Collection 'nonexistent' not found",
        }),
      });

      await expect(backend.multiQuerySearch('nonexistent', [[0.1, 0.2]]))
        .rejects.toThrow(CollectionNotFoundError);
    });

    it('should use default fusion strategy when not specified', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ results: [] }),
      });

      await backend.multiQuerySearch('test', [[0.1, 0.2]]);

      expect(mockFetch).toHaveBeenCalledWith(
        expect.any(String),
        expect.objectContaining({
          body: expect.stringContaining('"strategy":"rrf"'),
        })
      );
    });
  });

  describe('Knowledge Graph (EPIC-016 US-041)', () => {
    beforeEach(async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ status: 'ok' }),
      });
      await backend.init();
      vi.clearAllMocks();
    });

    it('should send POST to /graph/edges for addEdge', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({}),
      });

      const edge = { id: 1, source: 100, target: 200, label: 'FOLLOWS' };
      await backend.addEdge('social', edge);

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/social/graph/edges',
        expect.objectContaining({ method: 'POST' })
      );
    });

    it('should send GET to /graph/edges for getEdges', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ edges: [], count: 0 }),
      });

      await backend.getEdges('social');

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/social/graph/edges',
        expect.objectContaining({ method: 'GET' })
      );
    });

    it('should filter by label in query params', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ edges: [{ id: 1, source: 100, target: 200, label: 'FOLLOWS' }], count: 1 }),
      });

      const edges = await backend.getEdges('social', { label: 'FOLLOWS' });

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/social/graph/edges?label=FOLLOWS',
        expect.objectContaining({ method: 'GET' })
      );
      expect(edges.length).toBe(1);
    });
  });

  describe('error handling', () => {
    beforeEach(async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ status: 'ok' }),
      });
      await backend.init();
      vi.clearAllMocks();
    });

    it('should handle API errors', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: false,
        json: () => Promise.resolve({ code: 'VALIDATION_ERROR', message: 'Invalid request' }),
      });

      await expect(backend.createCollection('test', { dimension: 128 }))
        .rejects.toThrow(VelesDBError);
    });

    it('should handle nested velesql error payload', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: false,
        status: 422,
        json: () =>
          Promise.resolve({
            error: {
              code: 'VELESQL_MISSING_COLLECTION',
              message: 'MATCH query via /query requires `collection` in request body or `_collection` in params',
              hint: 'Add collection',
            },
          }),
      });

      await expect(backend.query('docs', 'MATCH (d:Doc) RETURN d LIMIT 1', {})).rejects.toThrow(
        VelesDBError
      );
    });

    it('should handle timeout', async () => {
      const abortError = new Error('Aborted');
      abortError.name = 'AbortError';
      mockFetch.mockRejectedValueOnce(abortError);

      await expect(backend.createCollection('test', { dimension: 128 }))
        .rejects.toThrow(ConnectionError);
    });
  });

  describe('query forwarding', () => {
    beforeEach(async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({ status: 'ok' }),
      });
      await backend.init();
      vi.clearAllMocks();
    });

    it('should forward collection in /query body for MATCH compatibility', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({
          results: [],
          timing_ms: 0.1,
          took_ms: 0,
          rows_returned: 0,
          meta: { velesql_contract_version: '3.0.0', count: 0 },
        }),
      });

      await backend.query('docs', 'MATCH (d:Doc) RETURN d LIMIT 1', {});

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/query',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({
            query: 'MATCH (d:Doc) RETURN d LIMIT 1',
            params: {},
            collection: 'docs',
          }),
        })
      );
    });

    it('should map aggregation response from /query', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () =>
          Promise.resolve({
            result: [{ category: 'tech', count: 2 }],
            timing_ms: 0.9,
            meta: { velesql_contract_version: '3.0.0', count: 1 },
          }),
      });

      const response = await backend.query(
        'docs',
        'SELECT category, COUNT(*) FROM docs GROUP BY category',
        {}
      );

      expect('result' in response).toBe(true);
      if ('result' in response) {
        expect(Array.isArray(response.result)).toBe(true);
        expect(response.stats.strategy).toBe('aggregation');
      }
    });

    it('should call /query/explain and return explain payload', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({
          query: 'SELECT * FROM docs LIMIT 10',
          query_type: 'SELECT',
          collection: 'docs',
          plan: [{ step: 1, operation: 'FullScan', description: 'Scan collection', estimated_rows: null }],
          estimated_cost: {
            uses_index: false,
            index_name: null,
            selectivity: 1,
            complexity: 'O(n)',
          },
          features: {
            has_vector_search: false,
            has_filter: false,
            has_order_by: false,
            has_group_by: false,
            has_aggregation: false,
            has_join: false,
            has_fusion: false,
            limit: 10,
            offset: null,
          },
        }),
      });

      const explain = await backend.queryExplain('SELECT * FROM docs LIMIT 10', {});

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/query/explain',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({
            query: 'SELECT * FROM docs LIMIT 10',
            params: {},
          }),
        })
      );
      expect(explain.queryType).toBe('SELECT');
      expect(explain.plan[0]?.operation).toBe('FullScan');
    });

    it('should call /collections/{name}/sanity and map response', async () => {
      mockFetch.mockResolvedValueOnce({
        ok: true,
        json: () => Promise.resolve({
          collection: 'docs',
          dimension: 768,
          metric: 'cosine',
          point_count: 42,
          is_empty: false,
          checks: {
            has_vectors: true,
            search_ready: true,
            dimension_configured: true,
          },
          diagnostics: {
            search_requests_total: 3,
            dimension_mismatch_total: 0,
            empty_search_results_total: 1,
            filter_parse_errors_total: 0,
          },
          hints: ['hint-1'],
        }),
      });

      const sanity = await backend.collectionSanity('docs');

      expect(mockFetch).toHaveBeenCalledWith(
        'http://localhost:8080/collections/docs/sanity',
        expect.objectContaining({ method: 'GET' })
      );
      expect(sanity.pointCount).toBe(42);
      expect(sanity.checks.searchReady).toBe(true);
      expect(sanity.diagnostics.searchRequestsTotal).toBe(3);
    });
  });
});
