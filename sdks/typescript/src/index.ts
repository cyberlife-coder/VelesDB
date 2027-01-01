/**
 * VelesDB TypeScript SDK
 * 
 * Official SDK for VelesDB - Vector Search in Microseconds
 * 
 * @example
 * ```typescript
 * import { VelesDB } from '@wiscale/velesdb-sdk';
 * 
 * // WASM backend (browser/Node.js)
 * const db = new VelesDB({ backend: 'wasm' });
 * 
 * // REST backend
 * const db = new VelesDB({ backend: 'rest', url: 'http://localhost:8080' });
 * 
 * await db.init();
 * await db.createCollection('docs', { dimension: 768 });
 * await db.upsert('docs', { id: '1', vector: [...] });
 * const results = await db.search('docs', queryVector, { k: 10 });
 * ```
 * 
 * @packageDocumentation
 */

export * from './types';
export { VelesDB, AgentMemoryClient } from './client';
export { WasmBackend } from './backends/wasm';
export { RestBackend } from './backends/rest';
export { MemoryService } from './memory';
export type {
  MemoryLink,
  MemoryRecollection,
  MemoryColumnFilter,
  MemoryFusionOptions,
  MemoryDatedRecall,
  MemoryNode,
  MemoryEdge,
  MemoryExplanation,
} from './memory';
export { isAggregationResponse } from './query-response';
export { VelesQLBuilder, velesql } from './query-builder';
export type {
  RelDirection,
  RelOptions,
  NearVectorOptions,
  NearFusedStrategy,
  NearFusedOptions,
  FusionOptions,
} from './query-builder';
export { f, isTypedFilter, normalizeFilter } from './filter';
export type { Filter, Condition, CompareOp, FilterInput, JsonValue } from './filter';
export { searchQualityToMode } from './search-quality';
export type { SearchQualityWire } from './search-quality';
export { REST_CAPABILITIES, WASM_CAPABILITIES } from './capabilities';
export type { CapabilityMap, FilteredSearchOperation } from './capabilities';
export {
  VelesError,
  CollectionExistsError,
  CollectionNotFoundError,
  PointNotFoundError,
  DimensionMismatchError,
  InvalidVectorError,
  StorageError,
  IndexError,
  IndexCorruptedError,
  ConfigError,
  QueryError,
  IoError,
  SerializationError,
  InternalError,
  VectorNotAllowedError,
  SearchNotSupportedError,
  VectorRequiredError,
  SchemaValidationError,
  GraphNotSupportedError,
  EdgeExistsError,
  EdgeNotFoundError,
  InvalidEdgeLabelError,
  NodeNotFoundError,
  OverflowError,
  ColumnStoreError,
  GpuError,
  EpochMismatchError,
  GuardRailError,
  InvalidQuantizerConfigError,
  TrainingFailedError,
  SparseIndexError,
  DatabaseLockedError,
  InvalidDimensionError,
  AllocationFailedError,
  InvalidCollectionNameError,
  SnapshotBuildFailedError,
  IncompatibleSchemaVersionError,
  AccessDeniedError,
  QueryParameterError,
  CollectionUnopenableError,
  CollectionDroppedError,
  CollectionInUseError,
  VELESQL_PARAMETER_ERROR,
  parseVelesError,
  VELES_ERROR_CODES,
} from './errors';
export type { VelesErrorCode } from './errors';
export { OpenAIEmbedder } from './embed';
export type { Embedder, OpenAIEmbedderOptions } from './embed';
