# Core: sparse vectors and result fusion

`velesdb-core` stores named sparse vectors (SPLADE, BM25 term weights, tag
sets) next to dense embeddings on the same point. You can search them
independently, or fuse dense and sparse rankings with Reciprocal Rank Fusion
(RRF) or Relative Score Fusion (RSF).

Moved out of `crates/velesdb-core/README.md` to keep that file under the
400-line documentation budget.

> The snippets below are function bodies: they use `?`, so paste them inside
> `fn main() -> Result<(), Box<dyn std::error::Error>> { ... Ok(()) }`. The
> search snippets continue the `collection` binding created in the first one.

---

## Upserting points with sparse vectors

```rust
use std::collections::BTreeMap;
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::{Database, DistanceMetric, Point};

let db = Database::open("./data")?;
db.create_collection("docs", 768, DistanceMetric::Cosine)?;
let collection = db
    .get_vector_collection("docs")
    .ok_or("collection not found")?;

// A sparse vector is a list of (term_index, weight) pairs.
let sparse = SparseVector::new(vec![
    (42, 1.2),   // term 42, weight 1.2
    (187, 0.8),  // term 187, weight 0.8
    (1024, 0.3),
]);

// Sparse vectors are named; "" is the default index.
let mut sparse_map = BTreeMap::new();
sparse_map.insert(String::new(), sparse);

let point = Point::with_sparse(
    1,
    vec![0.1; 768],                                    // dense embedding
    Some(serde_json::json!({ "title": "My doc" })),    // payload
    Some(sparse_map),                                  // named sparse vectors
);
collection.upsert(vec![point])?;
```

`get` and `scroll_batch` return the sparse vectors a point stores, so one that
was read can be changed and upserted as it is. `upsert` states what the whole
point is: the sparse vectors it does not carry are removed. A search hit and a
row of a query carry none: `write_back` stores such a row and keeps them.

## Sparse-only search (DAAT MaxScore)

The sparse engine uses a DAAT (Document-At-A-Time) MaxScore algorithm for fast
top-k retrieval by inner product, and falls back to a linear scan for
high-coverage queries.

```rust
use velesdb_core::sparse_index::SparseVector;
let query = SparseVector::new(vec![(42, 1.0), (187, 0.5)]);

// Top-5 on the default sparse index
let results = collection.sparse_search(&query, 5, "")?;
for result in &results {
    println!("ID: {}, Score: {:.4}", result.point.id, result.score);
}
```

## Hybrid dense + sparse with RRF fusion

The dense branch runs, then the sparse branch, and the two rankings are fused.

```rust
use velesdb_core::sparse_index::SparseVector;
use velesdb_core::FusionStrategy;
let dense_query = vec![0.15; 768];
let sparse_query = SparseVector::new(vec![(42, 1.0), (187, 0.5)]);

// RRF with the default k = 60
let strategy = FusionStrategy::rrf_default();
let results = collection.hybrid_sparse_search(
    &dense_query,
    &sparse_query,
    10,          // top-k
    "",          // default sparse index
    &strategy,
)?;

for result in &results {
    println!("ID: {}, Fused score: {:.4}", result.point.id, result.score);
}
```

Use `RelativeScore` when you want explicit weights instead of rank-based
fusion:

```rust
use velesdb_core::FusionStrategy;
// 70% dense, 30% sparse — the constructor validates the weights
let strategy = FusionStrategy::relative_score(0.7, 0.3)?;
```

## Fusion strategies, and where each one is reachable

A surface that takes the strategy by name reads it with
`FusionStrategy::from_name_with_weights(name, FusionParams, weights)` — the
`weights` channel exists because `FusionParams` is `Copy` and cannot hold
`weighted_rrf`'s one weight per branch, the one fusion parameter with no
default. The names are `rrf`, `weighted_rrf`, `average` (`avg`), `maximum`
(`max`), `weighted`, `relative_score` (`rsf`), case-insensitive, with core's
defaults for any parameter left out (`DEFAULT_RRF_K`, `DEFAULT_WEIGHTED_*`,
`DEFAULT_RELATIVE_SCORE_*`) and `FusionError::MissingWeights` for
`weighted_rrf` given none. REST, the CLI, Tauri, WASM and Python
(`FusionStrategy.from_name`) all go through it, so a name means the same
thing everywhere. VelesQL's `USING FUSION` clause has its own grammar, in the
table below.

`FusionStrategy` has six variants, and all six are reachable from every
surface this project ships. `WeightedRRF` was the last one out — reachable
only from the Rust embedding API, an asymmetry no design decision had
recorded — until #2369 carried it through the same name grammar under the
name `weighted_rrf`.

| Variant | Rust embedding | REST | VelesQL | Python | Swift / Kotlin | WASM / TS SDK | Tauri |
|---|---|---|---|---|---|---|---|
| `Average` | yes | `average` | `AVERAGE` | `FusionStrategy.average()` | yes | `average` | `average` |
| `Maximum` | yes | `maximum` | `MAXIMUM` | `FusionStrategy.maximum()` | yes | `maximum` | `maximum` |
| `RRF { k }` | yes | `rrf` | `RRF` | `FusionStrategy.rrf()` | yes | `rrf` | `rrf` |
| `Weighted { .. }` | yes | `weighted` | `WEIGHTED` | `FusionStrategy.weighted()` | yes | `weighted` | `weighted` |
| `RelativeScore { .. }` | yes | `relative_score` | `RSF` | `FusionStrategy.relative_score()` | yes | `relative_score` / `rsf` | `relative_score` / `rsf` |
| `WeightedRRF { weights, k }` | yes | `weighted_rrf` + `branch_weights` | `weighted_rrf` (`dense_weight`/`sparse_weight`) | `FusionStrategy.weighted_rrf()` | `WeightedRrf { weights, k }` | `weighted_rrf` + `branchWeights` | `weighted_rrf` + `weights` key |
| `WeightedRelativeScore { weights }` | yes | `relative_score` + `branch_weights` | — (two branches: `RelativeScore`) | `FusionStrategy.from_name("rsf", weights=...)` | no | `relative_score` + `branchWeights` | `relative_score` + `weights` key |

The per-branch weights each surface spells its own way: `branch_weights` on
`/search/multi` (one per query vector, in vector order — the server refuses a
count mismatch with a 400), `dense_w`/`sparse_w` on the hybrid `FusionRequest`
and `dense_weight`/`sparse_weight` in `USING FUSION` for the two-branch
dense + sparse case, the `weights` static-method argument or `from_name`
kwarg on Python, the `weights` argument of `multi_query_search` on WASM,
`fusionParams.branchWeights` on the TS SDK, `WeightedRrf { weights, k }` on
mobile, a `weights`/`branch_weights`/`branchWeights` key in Tauri's
`fusion_params`, and `--branch-weights` on the CLI's `search` subcommand.

`relative_score` / `rsf` reads the same per-branch weights: given, they are
its weights (one per branch, summing to 1.0) and its dense and sparse weights
do not apply. Without them it weighs two branches by `dense_weight` /
`sparse_weight` and more branches equally, `1/N` each; unequal dense and
sparse weights over three branches or more are refused, since they name a
dense and a sparse branch. Every branch is fused: a document absent from a
branch gets `0` from it. Mobile's `FusionStrategy` enum has no per-branch
`RelativeScore` case yet.

`WeightedRRF` is the variant the engine's own documentation calls *"the
correct strategy for hybrid dense + text search where branches carry
different retrieval precision characteristics"* — which is the subject of
this very guide. Unlike [`RRF`](#hybrid-dense--sparse-with-rrf-fusion) it
takes per-branch weights and 0-based ranks, so a caller who needs one branch
to count for more than another can express it on every surface.

An embedder writes it directly:

```rust
use velesdb_core::FusionStrategy;

// Dense retrieval trusted twice as much as the text branch, k = 60.
let strategy = FusionStrategy::weighted_rrf(vec![2.0, 1.0], 60.0)?;
```

Over REST, the same call is:

```json
{
  "vectors": [[0.1, 0.9, 0.0], [0.0, 0.2, 0.8]],
  "top_k": 10,
  "strategy": "weighted_rrf",
  "branch_weights": [2.0, 1.0],
  "rrf_k": 60
}
```

## Types and methods

| Type | Path | Description |
|------|------|-------------|
| `SparseVector` | `velesdb_core::sparse_index` | Sorted `(u32 index, f32 weight)` pairs; deduplicates and drops zeros on construction |
| `FusionStrategy` | `velesdb_core` | Six variants — see [Fusion strategies, and where each one is reachable](#fusion-strategies-and-where-each-one-is-reachable) |
| `ScoredDoc` | `velesdb_core::sparse_index` | Raw sparse result: `doc_id: u64`, `score: f32` |

| Method | On | Description |
|--------|----|-------------|
| `sparse_search(query, k, index_name)` | `VectorCollection` | Sparse search on the named index (`""` = default) |
| `hybrid_sparse_search(dense, sparse, k, index_name, strategy)` | `VectorCollection` | Dense + sparse with fusion |

Full signatures live on [docs.rs](https://docs.rs/velesdb-core).

## See also

- [velesdb-core README](../../crates/velesdb-core/README.md)
- [Core VelesQL reference](./CORE_VELESQL_REFERENCE.md)
- [Core performance](./CORE_PERFORMANCE.md) — sparse search micro-benchmark

---

Last updated: 2026-07-25 · Applies to: velesdb-core 8.2.0
