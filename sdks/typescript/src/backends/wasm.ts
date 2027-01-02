/**
 * WASM Backend for VelesDB
 *
 * Uses velesdb-wasm for in-browser/Node.js vector operations.
 * Search/query logic lives in wasm-search.ts; unsupported-feature
 * stubs live in wasm-stubs.ts and wasm-wave4-stubs.ts.
 */

import type {
  IVelesDBBackend,
  CollectionConfig,
  Collection,
  VectorDocument,
  SearchOptions,
  SearchQuality,
  SearchResult,
  SearchIdResult,
  TextSearchResult,
  MultiQuerySearchOptions,
  CreateIndexOptions,
  IndexInfo,
  AddEdgeRequest,
  GetEdgesOptions,
  GraphEdge,
  GraphNodeId,
  TraverseRequest,
  TraverseParallelRequest,
  TraverseResponse,
  DegreeResponse,
  QueryApiResponse,
  ExplainResponse,
  CollectionSanityResponse,
  PqTrainOptions,
  GraphCollectionConfig,
  CollectionStatsResponse,
  CollectionConfigResponse,
  SemanticEntry,
  EpisodicEvent,
  EpisodicRecord,
  ProceduralPattern,
  ScrollRequest,
  ScrollResponse,
} from '../types';
import type { FilterInput } from '../filter';
import type { CapabilityMap } from '../capabilities';
import { WASM_CAPABILITIES } from '../capabilities';
import { ConnectionError, NotFoundError, VelesDBError } from '../types';
import type { WasmModule, CollectionData, WasmVectorStore } from './wasm-types';
import { requireWasmFieldsListed, requireWasmValueListed } from './wasm-capability-guards';
import { sparseFromWire } from './point-wire';
import { validateSparse, writeSparse } from './wasm-sparse';
import { validateCollectionName } from './shared';

// Internal helpers
import {
  toPointId,
  canonicalPayloadKey,
  canonicalPayloadKeyFromResultId,
  buildWasmContext,
  buildCollectionInfo,
  describeWasmThrow,
  requireVectorOfDimension,
} from './wasm-helpers';

// VelesQL executor over the attached stores
import { WasmVelesQL } from './wasm-velesql';
import type { WasmGraph } from './wasm-graph';

// Search & query delegates
import {
  wasmSearch,
  wasmSearchBatch,
  wasmTextSearch,
  wasmHybridSearch,
  wasmMultiQuerySearch,
  wasmQuery,
} from './wasm-search';

// Unsupported-feature stubs (pre-Wave 4)
import {
  wasmCreateIndex,
  wasmListIndexes,
  wasmHasIndex,
  wasmDropIndex,
  wasmAddEdge,
  wasmGetEdges,
  wasmTraverseGraph,
  wasmTraverseParallel,
  wasmGetNodeDegree,
  wasmQueryExplain,
  wasmCollectionSanity,
  wasmScroll,
  wasmTrainPq,
  wasmEnableStreaming,
  wasmStreamInsert,
  wasmStreamUpsertPoints,
  wasmUpsertBatchRaw,
  wasmCreateGraphCollection,
  wasmGetCollectionStats,
  wasmAnalyzeCollection,
  wasmGetCollectionConfig,
  wasmSearchIds,
  wasmMultiQuerySearchIds,
  wasmStoreSemanticFact,
  wasmSearchSemanticMemory,
  wasmRecordEpisodicEvent,
  wasmRecallEpisodicEvents,
  wasmRecallRecentEvents,
  wasmRecallOlderThanEvents,
  wasmStoreProceduralPattern,
  wasmMatchProceduralPatterns,
} from './wasm-stubs';

// Wave 4 unsupported stubs
import {
  wasmRebuildIndex,
  wasmGetGuardrails,
  wasmUpdateGuardrails,
  wasmAggregate,
  wasmMatchQuery,
  wasmRemoveEdge,
  wasmGetEdgeCount,
  wasmListNodes,
  wasmGetNodeEdges,
  wasmGetNodePayload,
  wasmUpsertNodePayload,
  wasmGraphSearch,
  wasmSparseSearchNamed,
  wasmRelate,
  wasmUnrelate,
  wasmGetRelations,
  wasmSetTtlDurable,
} from './wasm-wave4-stubs';

/**
 * WASM Backend
 *
 * Provides vector storage using WebAssembly for optimal performance
 * in browser and Node.js environments.
 */
export class WasmBackend implements IVelesDBBackend {
  private wasmModule: WasmModule | null = null;
  private collections: Map<string, CollectionData> = new Map();
  // VelesQL over the collections' stores, when the binding can share them
  // (`wasm-velesql.ts`); `null` on velesdb-wasm 8.2.0 and older.
  private velesql: WasmVelesQL | null = null;
  // Graph operations and matchQuery over the same database, when the binding
  // has the edge API and executeCollectionMatch (`wasm-graph.ts`).
  private graph: WasmGraph | null = null;
  private _initialized = false;
  // Memoized single-shot init promise. Subsequent concurrent calls to init()
  // await the same in-flight initialization instead of racing into duplicate
  // wasm-bindgen `default()` invocations. Cleared on close() so a fresh
  // backend instance can re-initialize if needed.
  private _initInFlight: Promise<void> | null = null;
  // Generation token bumped by close(). runInit() captures the token at
  // entry and refuses to publish its result if close() advanced the
  // generation while the async work was in flight. Without this, calling
  // close() during an in-flight init() would let the racy completion of
  // runInit() flip _initialized back to true after close() set it false.
  private _initGen = 0;
  // Creates the scratch store the binding validates sparse vectors in.
  private readonly newScratchStore = (): WasmVectorStore =>
    this.wasmModule!.VectorStore.new_metadata_only();

  // ========================================================================
  // Lifecycle
  // ========================================================================

  async init(): Promise<void> {
    if (this._initialized) { return; }
    if (this._initInFlight) { return this._initInFlight; }
    const gen = this._initGen;
    this._initInFlight = this.runInit(gen).finally(() => {
      // Only clear the in-flight slot if this run is still the active one.
      // close() may have already cleared it and advanced the generation.
      if (this._initGen === gen) {
        this._initInFlight = null;
      }
    });
    return this._initInFlight;
  }

  private async runInit(gen: number): Promise<void> {
    try {
      const mod = (await import('@wiscale/velesdb-wasm')) as unknown as WasmModule;
      // The wasm-pack default init() does `fetch(wasmUrl)` to locate the .wasm
      // binary. That works in the browser but Node's undici has no scheme
      // handler for `file://`, so the import explodes with
      // "not implemented... yet..." (see #379 honesty notes).
      //
      // Import the Node-only loader **dynamically** so browser bundlers can
      // tree-shake the entire `wasm-node-loader` module — including the
      // `node:module` / `node:fs/promises` / `node:path` references inside
      // it — out of browser builds. A static `import { ... } from '...'`
      // would force every bundle (web, react-native, electron-renderer) to
      // ship those `node:` specifiers, which some bundlers warn on.
      const nodeLoader = await import('./wasm-node-loader');
      if (nodeLoader.isNodeRuntime()) {
        await mod.default(await nodeLoader.loadWasmBytesNode());
      } else {
        await mod.default();
      }
      // Publish the result only if close() did not advance the generation
      // while the async work above was running. Otherwise the run is stale
      // and must not flip _initialized back to true after close() reset it.
      if (this._initGen !== gen) { return; }
      this.wasmModule = mod;
      this.velesql = WasmVelesQL.create(mod);
      this.graph = this.velesql?.graph(mod, (name) => this.collections.has(name)) ?? null;
      this._initialized = true;
    } catch (error) {
      // Probed on 6.0.0: this loader rejects with a
      // `WebAssembly.CompileError`, so `cause` does carry it. The reason
      // still goes in the message, because a caller reading `err.message`
      // would otherwise see only "Failed to initialize WASM module".
      // `describeWasmThrow` reads it because a foreign runtime is free to
      // throw a non-`Error` — on the method-call path this binding does.
      throw new ConnectionError(
        `Failed to initialize WASM module: ${describeWasmThrow(error)}`,
        error instanceof Error ? error : undefined
      );
    }
  }

  isInitialized(): boolean { return this._initialized; }

  async close(): Promise<void> {
    for (const [, data] of this.collections) {
      data.store.free();
    }
    this.collections.clear();
    this.graph = null;
    this.velesql?.free();
    this.velesql = null;
    this._initialized = false;
    this._initInFlight = null;
    // Drop the WASM module reference so a future init() picks up a fresh
    // import rather than reusing a possibly-stale handle, and bump the
    // generation so any concurrently in-flight runInit() refuses to
    // publish its result over our cleared state.
    this.wasmModule = null;
    this._initGen += 1;
  }

  capabilities(): Readonly<CapabilityMap> { return WASM_CAPABILITIES; }

  private ensureInitialized(): void {
    if (!this._initialized || !this.wasmModule) {
      throw new ConnectionError('WASM backend not initialized');
    }
  }

  // ========================================================================
  // Collection management
  // ========================================================================

  async createCollection(name: string, config: CollectionConfig): Promise<void> {
    this.ensureInitialized();
    // Core's name rules, refused as REST refuses them (VELES-034), before
    // the binding is handed a name it would throw on.
    validateCollectionName(name);
    if (this.collections.has(name)) {
      throw new VelesDBError(`Collection '${name}' already exists`, 'COLLECTION_EXISTS');
    }
    requireWasmFieldsListed('collectionConfig', 'createCollection', config);
    const mode = config.storageMode ?? 'full';
    requireWasmValueListed('storageModes', 'createCollection storageMode', mode);
    requireWasmValueListed(
      'collectionTypes',
      'createCollection collectionType',
      config.collectionType ?? 'vector'
    );
    const dimension = config.dimension ?? 0;
    const metric = config.metric ?? 'cosine';
    const store = this.wasmModule!.VectorStore.new_with_mode(dimension, metric, mode);
    try {
      this.velesql?.attach(name, store);
    } catch (error) {
      // No handle reaches the store but this one: free it, or it leaks.
      store.free();
      throw error;
    }
    this.collections.set(name, {
      config: { ...config, metric },
      store,
      payloads: new Map(),
      createdAt: new Date(),
    });
  }

  async deleteCollection(name: string): Promise<void> {
    this.ensureInitialized();
    const collection = this.collections.get(name);
    if (!collection) { throw new NotFoundError(`Collection '${name}'`); }
    // The executor shares the store: drop its reference before freeing it.
    this.velesql?.detach(name);
    collection.store.free();
    this.collections.delete(name);
  }

  async getCollection(name: string): Promise<Collection | null> {
    this.ensureInitialized();
    const data = this.collections.get(name);
    return data ? buildCollectionInfo(name, data) : null;
  }

  async listCollections(): Promise<Collection[]> {
    this.ensureInitialized();
    const result: Collection[] = [];
    for (const [name, data] of this.collections) {
      result.push(buildCollectionInfo(name, data));
    }
    return result;
  }

  // ========================================================================
  // Point CRUD
  // ========================================================================

  async upsert(collectionName: string, doc: VectorDocument): Promise<void> {
    this.ensureInitialized();
    const collection = this.collections.get(collectionName);
    if (!collection) { throw new NotFoundError(`Collection '${collectionName}'`); }

    const id = toPointId(doc.id);
    const vector = doc.vector instanceof Float32Array
      ? doc.vector
      : new Float32Array(doc.vector);

    requireVectorOfDimension(collectionName, vector.length, collection.config.dimension ?? 0);

    this.replacePoints(collection, [doc], () => {
      if (doc.payload) {
        collection.store.insert_with_payload(id, vector, doc.payload);
      } else {
        collection.store.insert(id, vector);
      }
    });
  }

  async upsertBatch(collectionName: string, docs: VectorDocument[]): Promise<void> {
    this.ensureInitialized();
    const collection = this.collections.get(collectionName);
    if (!collection) { throw new NotFoundError(`Collection '${collectionName}'`); }

    for (const doc of docs) {
      // An omitted vector is an empty one, refused as REST refuses it.
      requireVectorOfDimension(
        collectionName,
        doc.vector?.length ?? 0,
        collection.config.dimension ?? 0,
        `Vector dimension mismatch for doc ${doc.id}`,
      );
    }
    // Every id is checked before any point is written.
    const ids = docs.map((doc) => toPointId(doc.id));

    // Points are written in input order, so an id repeated in `docs` keeps
    // its last version, as core's upsert does: the run of payload-less docs
    // pending in `batch` is flushed before each payload doc is written.
    this.replacePoints(collection, docs, () => {
      collection.store.reserve(docs.length);
      let batch: Array<[bigint, number[]]> = [];
      const flush = (): void => {
        if (batch.length > 0) { collection.store.insert_batch(batch); }
        batch = [];
      };
      docs.forEach((doc, i) => {
        const id = ids[i]!;
        const vector = doc.vector instanceof Float32Array
          ? doc.vector
          : new Float32Array(doc.vector);
        if (doc.payload) {
          flush();
          collection.store.insert_with_payload(id, vector, doc.payload);
        } else {
          batch.push([id, Array.from(vector)]);
        }
      });
      flush();
    });
  }

  /**
   * Replace each of `docs`' points whole, as core's upsert does. The binding
   * validates their sparse vectors first, so one it refuses fails the call
   * before `writeDense` touches any point; once it has written them, each
   * point's sparse vector and SDK-side payload become the ones its new version
   * carries — none where it carries none (`writeSparse`).
   */
  private replacePoints(
    collection: CollectionData,
    docs: VectorDocument[],
    writeDense: () => void
  ): void {
    const sparse = docs.map((doc) => doc.sparseVector ?? undefined);
    validateSparse(this.newScratchStore, sparse);
    writeDense();
    writeSparse(collection.store, docs.map((doc) => toPointId(doc.id)), sparse);
    for (const doc of docs) {
      const key = canonicalPayloadKey(doc.id);
      if (doc.payload) {
        collection.payloads.set(key, doc.payload);
      } else {
        collection.payloads.delete(key);
      }
    }
  }

  async upsertBatchRaw(c: string, d: VectorDocument[]): Promise<number> { return wasmUpsertBatchRaw(c, d); }

  async delete(collectionName: string, id: string | number): Promise<boolean> {
    return (await this.bulkDelete(collectionName, [id])) > 0;
  }

  /**
   * Remove points, their sparse postings and their bookkeeping. Through the
   * database when it can, so the edges a removed point is an end of go with
   * it, as core's delete cascades (#900); otherwise through the store, which
   * then has no edges. The postings are removed by id: the binding's
   * `remove` drops them only since the release after 8.2.0.
   */
  async bulkDelete(collectionName: string, ids: Array<string | number>): Promise<number> {
    this.ensureInitialized();
    const collection = this.collections.get(collectionName);
    if (!collection) { throw new NotFoundError(`Collection '${collectionName}'`); }
    const pointIds = ids.map((id) => toPointId(id));
    const count = this.velesql?.removePoints(collectionName, pointIds)
      ?? pointIds.filter((id) => collection.store.remove(id)).length;
    ids.forEach((id, i) => {
      collection.payloads.delete(canonicalPayloadKey(id));
      collection.store.sparse_remove(pointIds[i]!);
    });
    return count;
  }

  async get(collectionName: string, id: string | number): Promise<VectorDocument | null> {
    this.ensureInitialized();
    const collection = this.collections.get(collectionName);
    if (!collection) { throw new NotFoundError(`Collection '${collectionName}'`); }
    const pointId = toPointId(id);
    const point = collection.store.get(pointId);
    if (!point) { return null; }
    const payload = point.payload ?? collection.payloads.get(canonicalPayloadKeyFromResultId(pointId));
    return {
      id: String(point.id),
      vector: Array.isArray(point.vector) ? point.vector : Array.from(point.vector),
      payload,
      ...sparseFromWire(point.sparse_vectors),
    };
  }

  // ========================================================================
  // Collection utilities
  // ========================================================================

  async isEmpty(collectionName: string): Promise<boolean> {
    this.ensureInitialized();
    const collection = this.collections.get(collectionName);
    if (!collection) { throw new NotFoundError(`Collection '${collectionName}'`); }
    return collection.store.is_empty;
  }

  async flush(collectionName: string): Promise<void> {
    this.ensureInitialized();
    const collection = this.collections.get(collectionName);
    if (!collection) { throw new NotFoundError(`Collection '${collectionName}'`); }
    // WASM runs in-memory, flush is a no-op
  }

  // ========================================================================
  // Search & Query -- delegates to wasm-search.ts
  // ========================================================================

  async search(c: string, q: number[] | Float32Array, o?: SearchOptions): Promise<SearchResult[]> {
    this.ensureInitialized();
    return wasmSearch(buildWasmContext(this.wasmModule!, this.collections), c, q, o);
  }

  async searchBatch(c: string, s: Array<{ vector: number[] | Float32Array; k?: number; filter?: FilterInput; quality?: SearchQuality }>): Promise<SearchResult[][]> {
    this.ensureInitialized();
    return wasmSearchBatch(buildWasmContext(this.wasmModule!, this.collections), c, s);
  }

  async textSearch(c: string, q: string, o?: { k?: number; filter?: FilterInput }): Promise<TextSearchResult[]> {
    this.ensureInitialized();
    return wasmTextSearch(buildWasmContext(this.wasmModule!, this.collections), c, q, o);
  }

  async hybridSearch(c: string, v: number[] | Float32Array, t: string, o?: { k?: number; vectorWeight?: number; filter?: FilterInput }): Promise<SearchResult[]> {
    this.ensureInitialized();
    return wasmHybridSearch(buildWasmContext(this.wasmModule!, this.collections), c, v, t, o);
  }

  async query(c: string, q: string, p?: Record<string, unknown>): Promise<QueryApiResponse> {
    this.ensureInitialized();
    // Every read-only SELECT the executor takes, the pure `NEAR` shape
    // included: it returns core's rows, whatever the WHERE clause holds.
    if (this.velesql) {
      if (!this.collections.has(c)) { throw new NotFoundError(`Collection '${c}'`); }
      const selected = this.velesql.trySelect(c, q, p);
      if (selected) { return selected; }
    }
    return wasmQuery(buildWasmContext(this.wasmModule!, this.collections), c, q, p);
  }

  async multiQuerySearch(c: string, v: Array<number[] | Float32Array>, o?: MultiQuerySearchOptions): Promise<SearchResult[]> {
    this.ensureInitialized();
    return wasmMultiQuerySearch(buildWasmContext(this.wasmModule!, this.collections), c, v, o);
  }

  // ========================================================================
  // Stubs -- delegates to wasm-stubs.ts & wasm-wave4-stubs.ts
  // ========================================================================

  async queryExplain(q: string, p?: Record<string, unknown>, o?: { analyze?: boolean }): Promise<ExplainResponse> { this.ensureInitialized(); return wasmQueryExplain(q, p, o); }
  async collectionSanity(c: string): Promise<CollectionSanityResponse> { this.ensureInitialized(); return wasmCollectionSanity(c); }
  async scroll(c: string, r?: ScrollRequest): Promise<ScrollResponse> { this.ensureInitialized(); return wasmScroll(c, r); }
  async createIndex(c: string, o: CreateIndexOptions): Promise<void> { this.ensureInitialized(); return wasmCreateIndex(c, o); }
  async listIndexes(c: string): Promise<IndexInfo[]> { this.ensureInitialized(); return wasmListIndexes(c); }
  async hasIndex(c: string, l: string, p: string): Promise<boolean> { this.ensureInitialized(); return wasmHasIndex(c, l, p); }
  async dropIndex(c: string, l: string, p: string): Promise<boolean> { this.ensureInitialized(); return wasmDropIndex(c, l, p); }
  async addEdge(c: string, e: AddEdgeRequest): Promise<void> { this.ensureInitialized(); return this.graph ? this.graph.addEdge(c, e) : wasmAddEdge(c, e); }
  async getEdges(c: string, o?: GetEdgesOptions): Promise<GraphEdge[]> { this.ensureInitialized(); return this.graph ? this.graph.getEdges(c, o) : wasmGetEdges(c, o); }
  async traverseGraph(c: string, r: TraverseRequest): Promise<TraverseResponse> { this.ensureInitialized(); return wasmTraverseGraph(c, r); }
  async traverseParallel(c: string, r: TraverseParallelRequest): Promise<TraverseResponse> { this.ensureInitialized(); return wasmTraverseParallel(c, r); }
  async getNodeDegree(c: string, n: GraphNodeId): Promise<DegreeResponse> { this.ensureInitialized(); return wasmGetNodeDegree(c, n); }
  async trainPq(c: string, o?: PqTrainOptions): Promise<string> { this.ensureInitialized(); return wasmTrainPq(c, o); }
  async enableStreaming(c: string, cfg?: import('../types').StreamingConfig): Promise<void> { this.ensureInitialized(); return wasmEnableStreaming(c, cfg); }
  async streamInsert(c: string, d: VectorDocument[]): Promise<void> { this.ensureInitialized(); return wasmStreamInsert(c, d); }
  async streamUpsertPoints(c: string, d: VectorDocument[]): Promise<import('../types').StreamUpsertResponse> { this.ensureInitialized(); return wasmStreamUpsertPoints(c, d); }
  async createGraphCollection(n: string, c?: GraphCollectionConfig): Promise<void> { this.ensureInitialized(); return wasmCreateGraphCollection(n, c); }
  async getCollectionStats(c: string): Promise<CollectionStatsResponse | null> { this.ensureInitialized(); return wasmGetCollectionStats(c); }
  async analyzeCollection(c: string): Promise<CollectionStatsResponse> { this.ensureInitialized(); return wasmAnalyzeCollection(c); }
  async getCollectionConfig(c: string): Promise<CollectionConfigResponse> { this.ensureInitialized(); return wasmGetCollectionConfig(c); }
  async searchIds(c: string, q: number[] | Float32Array, o?: SearchOptions): Promise<SearchIdResult[]> { this.ensureInitialized(); return wasmSearchIds(c, q, o); }
  async multiQuerySearchIds(c: string, v: Array<number[] | Float32Array>, o?: MultiQuerySearchOptions): Promise<SearchIdResult[]> { this.ensureInitialized(); return wasmMultiQuerySearchIds(c, v, o); }
  async storeSemanticFact(c: string, e: SemanticEntry): Promise<void> { this.ensureInitialized(); return wasmStoreSemanticFact(c, e); }
  async searchSemanticMemory(c: string, e: number[], k?: number): Promise<SearchResult[]> { this.ensureInitialized(); return wasmSearchSemanticMemory(c, e, k); }
  async recordEpisodicEvent(c: string, e: EpisodicEvent): Promise<string> { this.ensureInitialized(); return wasmRecordEpisodicEvent(c, e); }
  async recallEpisodicEvents(c: string, e: number[], k?: number): Promise<SearchResult[]> { this.ensureInitialized(); return wasmRecallEpisodicEvents(c, e, k); }
  async recallRecentEvents(c: string, since?: number): Promise<EpisodicRecord[]> { this.ensureInitialized(); return wasmRecallRecentEvents(c, since); }
  async recallOlderThanEvents(c: string, before: number): Promise<EpisodicRecord[]> { this.ensureInitialized(); return wasmRecallOlderThanEvents(c, before); }
  async storeProceduralPattern(c: string, p: ProceduralPattern): Promise<string> { this.ensureInitialized(); return wasmStoreProceduralPattern(c, p); }
  async matchProceduralPatterns(c: string, e: number[], k?: number): Promise<SearchResult[]> { this.ensureInitialized(); return wasmMatchProceduralPatterns(c, e, k); }

  // Wave 4 stubs
  async rebuildIndex(c: string): Promise<import('../types').RebuildIndexResponse> { this.ensureInitialized(); return wasmRebuildIndex(c); }
  async getGuardrails(): Promise<import('../types').GuardRailsConfigResponse> { this.ensureInitialized(); return wasmGetGuardrails(); }
  async updateGuardrails(r: import('../types').GuardRailsUpdateRequest): Promise<import('../types').GuardRailsConfigResponse> { this.ensureInitialized(); return wasmUpdateGuardrails(r); }
  async aggregate(_q: string, _p?: Record<string, unknown>, _o?: import('../types').AggregateQueryOptions): Promise<import('../types').AggregateResponse> { this.ensureInitialized(); return wasmAggregate(_q, _p, _o); }
  async matchQuery(c: string, q: string, p?: Record<string, unknown>, o?: import('../types').MatchQueryOptions): Promise<import('../types').MatchQueryResponse> { this.ensureInitialized(); return this.graph ? this.graph.match(c, q, p, o) : wasmMatchQuery(c, q, p, o); }
  async removeEdge(c: string, id: import('../types').GraphNodeId): Promise<boolean> { this.ensureInitialized(); return this.graph ? this.graph.removeEdge(c, id) : wasmRemoveEdge(c, id); }
  async getEdgeCount(c: string): Promise<number> { this.ensureInitialized(); return this.graph ? this.graph.edgeCount(c) : wasmGetEdgeCount(c); }
  async listNodes(c: string): Promise<import('../types').ListNodesResponse> { this.ensureInitialized(); return wasmListNodes(c); }
  async getNodeEdges(c: string, id: GraphNodeId, o?: import('../types').GetNodeEdgesOptions): Promise<GraphEdge[]> { this.ensureInitialized(); return wasmGetNodeEdges(c, id, o); }
  async getNodePayload(c: string, id: GraphNodeId): Promise<import('../types').NodePayloadResponse> { this.ensureInitialized(); return wasmGetNodePayload(c, id); }
  async upsertNodePayload(c: string, id: GraphNodeId, p: Record<string, unknown>): Promise<void> { this.ensureInitialized(); return wasmUpsertNodePayload(c, id, p); }
  async graphSearch(c: string, r: import('../types').GraphSearchRequest): Promise<import('../types').GraphSearchResponse> { this.ensureInitialized(); return wasmGraphSearch(c, r); }
  async sparseSearchNamed(c: string, q: import('../types').SparseVector, idx: string, o?: import('../types').SparseSearchNamedOptions): Promise<import('../types').SearchResult[]> { this.ensureInitialized(); return wasmSparseSearchNamed(c, q, idx, o); }
  async relate(c: string, req: import('../types').RelateRequest): Promise<import('../types').RelateResponse> { this.ensureInitialized(); return wasmRelate(c, req); }
  async unrelate(c: string, edgeId: import('../types').GraphNodeId): Promise<boolean> { this.ensureInitialized(); return wasmUnrelate(c, edgeId); }
  async getRelations(c: string, pointId: import('../types').GraphNodeId): Promise<import('../types').RelationsResponse> { this.ensureInitialized(); return wasmGetRelations(c, pointId); }
  async setTtlDurable(c: string, pointId: import('../types').GraphNodeId, ttlSeconds: number): Promise<void> { this.ensureInitialized(); return wasmSetTtlDurable(c, pointId, ttlSeconds); }
}

// Node-only init helpers (`isNodeRuntime`, `loadWasmBytesNode`) live in
// `./wasm-node-loader` so this file stays under the project's
// 500-NLOC code-quality ceiling. Browser bundles never reach the
// loader because `init()` gates the import on `isNodeRuntime()`.
