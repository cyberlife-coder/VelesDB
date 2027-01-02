/**
 * A point on the REST wire, for every route that takes or returns one:
 * upserts, the two streaming inserts, `get` and `scroll`.
 */

import type { RestPointId, SparseVector, VectorDocument } from '../types';
import { toNumberArray } from './shared';

/** The sparse vectors of a point as a read returns them, by index name. */
type SparseVectorsWire = Record<string, { indices: number[]; values: number[] }>;

/** The name of the default sparse index. */
const DEFAULT_INDEX = '';

/** A point as `get` and `scroll` return it. */
export type PointAnswer = Omit<VectorDocument, 'vector' | 'sparseVector' | 'sparseVectors'> & {
  vector: number[];
  sparse_vectors?: SparseVectorsWire;
};

export function sparseVectorToRestFormat(sv: SparseVector): Record<string, number> {
  const result: Record<string, number> = {};
  for (const [k, v] of Object.entries(sv)) {
    result[String(k)] = v;
  }
  return result;
}

/**
 * The body of `doc`, its sparse vectors included: a route that left them out
 * would store the point without them.
 */
export function pointToWire(id: RestPointId, doc: VectorDocument): Record<string, unknown> {
  const point: Record<string, unknown> = {
    id,
    vector: toNumberArray(doc.vector),
    payload: doc.payload ?? null,
  };
  if (doc.sparseVector) {
    point.sparse_vector = sparseVectorToRestFormat(doc.sparseVector);
  }
  if (doc.sparseVectors) {
    const named: Record<string, Record<string, number>> = {};
    for (const [indexName, sv] of Object.entries(doc.sparseVectors)) {
      named[indexName] = sparseVectorToRestFormat(sv);
    }
    point.sparse_vectors = named;
  }
  return point;
}

/**
 * The sparse vectors of a point that was read, under the keys an upsert reads
 * them from: `sparseVector` for the default index, `sparseVectors` for the
 * named ones, and neither for a point without any.
 */
export function sparseFromWire(
  wire: SparseVectorsWire | undefined
): Pick<VectorDocument, 'sparseVector' | 'sparseVectors'> {
  const { [DEFAULT_INDEX]: inDefault, ...others } = wire ?? {};
  const named = Object.entries(others).map(([name, { indices, values }]) => [
    name,
    toSparseVector(indices, values),
  ]);
  return {
    ...(inDefault && { sparseVector: toSparseVector(inDefault.indices, inDefault.values) }),
    ...(named.length > 0 && { sparseVectors: Object.fromEntries(named) }),
  };
}

function toSparseVector(indices: number[], values: number[]): SparseVector {
  return Object.fromEntries(indices.map((term, i) => [term, values[i]!]));
}

/** The document `point` stands for: upserted again, it is unchanged. */
export function pointFromWire({ sparse_vectors, ...point }: PointAnswer): VectorDocument & {
  vector: number[];
} {
  return { ...point, ...sparseFromWire(sparse_vectors) };
}
