/**
 * Index Backend operations for VelesDB REST API.
 *
 * Extracted from rest.ts to keep file size manageable.
 * Implements: createIndex, listIndexes, hasIndex, dropIndex.
 */

import type {
  CreateIndexOptions,
  IndexInfo,
} from '../types';
import type { BaseTransport } from './shared';
import { throwOnError, isAddressedResourceAbsent, collectionPath } from './shared';
import { arrayField } from './response-fields';

/** One index as `GET /collections/{name}/indexes` lists it. */
interface IndexWire {
  label: string;
  property: string;
  index_type: string;
  cardinality: number;
  memory_bytes: number;
}

/** Minimal transport interface for index operations. */
export type IndexTransport = BaseTransport;

export async function createIndex(
  transport: IndexTransport,
  collection: string,
  options: CreateIndexOptions
): Promise<void> {
  const response = await transport.requestJson(
    'POST',
    `${collectionPath(collection)}/indexes`,
    {
      label: options.label,
      property: options.property,
      index_type: options.indexType ?? 'hash',
    }
  );

  throwOnError(response, `Collection '${collection}'`);
}

export async function listIndexes(
  transport: IndexTransport,
  collection: string
): Promise<IndexInfo[]> {
  const response = await transport.requestJson<{ indexes: IndexWire[]; total: number }>(
    'GET',
    `${collectionPath(collection)}/indexes`
  );

  throwOnError(response, `Collection '${collection}'`);

  const indexes = arrayField<IndexWire>(response.data, 'indexes', `the indexes of collection '${collection}'`);
  return indexes.map(idx => ({
    label: idx.label,
    property: idx.property,
    indexType: idx.index_type as 'hash' | 'range',
    cardinality: idx.cardinality,
    memoryBytes: idx.memory_bytes,
  }));
}

export async function hasIndex(
  transport: IndexTransport,
  collection: string,
  label: string,
  property: string
): Promise<boolean> {
  const indexes = await listIndexes(transport, collection);
  return indexes.some(idx => idx.label === label && idx.property === property);
}

export async function dropIndex(
  transport: IndexTransport,
  collection: string,
  label: string,
  property: string
): Promise<boolean> {
  const response = await transport.requestJson<{ dropped: boolean }>(
    'DELETE',
    `${collectionPath(collection)}/indexes/${encodeURIComponent(label)}/${encodeURIComponent(property)}`
  );

  // Only the index's own (codeless) 404 means "absent"; a missing
  // collection (`VELES-002`) is thrown.
  if (isAddressedResourceAbsent(response)) {
    return false;
  }

  // BUG-2 FIX: Success without error = index was dropped
  // API may return 200/204 without body, so default to true on success
  return response.data?.dropped ?? true;
}
