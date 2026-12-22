# Multi-Model Queries Guide

VelesDB supports **multi-model queries** that combine vector similarity, graph traversal, and structured data in a single unified query language: **VelesQL**.

## Quick Start

### Python
```python
import velesdb

db = velesdb.Database("./data")
collection = db.get_collection("documents")

# Multi-model query: vector similarity + graph context
results = collection.query(
    "MATCH (d:Doc) WHERE vector NEAR $q RETURN d LIMIT 20",
    params={"q": query_embedding}
)

for r in results:
    print(f"Node: {r['node_id']}, Score: {r['fused_score']:.3f}")
```

### TypeScript
```typescript
import { VelesDB } from '@wiscale/velesdb-sdk';

const db = new VelesDB({ url: 'http://localhost:8080', backend: 'rest' });
await db.init();

const response = await db.query('documents', 
    'MATCH (d:Doc) WHERE vector NEAR $q RETURN d LIMIT 20',
    { q: queryVector }
);

response.results.forEach(r => {
    console.log(`Node: ${r.nodeId}, Score: ${r.fusedScore.toFixed(3)}`);
});
```

### Rust
```rust
use velesdb_core::{Database, velesql::Parser};

let db = Database::open("./data")?;
let collection = db.get_vector_collection("documents").unwrap();

let query = Parser::parse("MATCH (d:Doc) WHERE vector NEAR $q RETURN d LIMIT 20")?;
let params = [("q".to_string(), serde_json::json!(query_vector))].into();

let results = collection.execute_query(&query, &params)?;
for r in results {
    println!("Node: {}, Score: {:.3}", r.point.id, r.score);
}
```

### Tauri (Desktop)
```typescript
import { invoke } from '@tauri-apps/api/tauri';

const results = await invoke('plugin:velesdb|query', {
    query: 'MATCH (d:Doc) WHERE vector NEAR $q RETURN d LIMIT 20',
    params: { q: queryVector }
});
```

## Result Format

All SDKs return results in a unified **HybridResult** format:

| Field | Type | Description |
|-------|------|-------------|
| `nodeId` / `node_id` | u64 | Point/node identifier |
| `vectorScore` / `vector_score` | f32? | Vector similarity score: the `vector_score` component core tagged the row with (a `NEAR` row, a row a `similarity()` threshold scored, a graph `MATCH` row `similarity()` scored); `null` on a row that carries none, which includes a row fused from `NEAR` and `SPARSE_NEAR` and a `NEAR_FUSED` row |
| `graphScore` / `graph_score` | f32? | Reserved: no execution path computes a graph relevance score, so it is `null` on every row |
| `fusedScore` / `fused_score` | f32 | Combined score |
| `bindings` | object? | Matched node properties |
| `columnData` / `column_data` | object? | JOIN data (future) |

## VelesQL Syntax

### Vector Similarity
```sql
-- Basic vector search
SELECT * FROM collection WHERE vector NEAR $query LIMIT 10

-- With threshold
SELECT * FROM collection WHERE similarity(vector, $query) > 0.8 LIMIT 10
```

### Graph Traversal (MATCH)
```sql
-- Find connected nodes
MATCH (doc:Document)-[:REFERENCES]->(ref:Document)
WHERE vector NEAR $query
RETURN doc, ref
LIMIT 20
```

### ORDER BY Expressions
```sql
-- Custom scoring formula
SELECT * FROM docs 
WHERE vector NEAR $q AND content MATCH 'rust'
ORDER BY 0.7 * vector_score + 0.3 * bm25_score DESC
LIMIT 10
```

The engine records two components on a row, `vector_score` where a dense
search scored it and `bm25_score` where a text `MATCH` did, and reads each
variable from that record: a component the record does not hold reads `0`.
A row that carries no record at all (a `SPARSE_NEAR` row, a row fused from
`NEAR` and `SPARSE_NEAR`, a `NEAR_FUSED` row, a graph `MATCH` row) gives its
primary score to every variable, whatever its name. `graph_score` parses as a
score variable but is reserved, so it reads `0` in the query above; in a graph
`MATCH` it is accepted inside an arithmetic expression only, where it reads the
`similarity()` score, or `0` when the statement has none. The table by
statement is in [Score Variables](../VELESQL_SPEC.md#score-variables).

## Fusion Strategies

When combining vector and graph results:

| Strategy | Use Case |
|----------|----------|
| `RRF` (default) | Balanced, works well in most cases |
| `average` | Equal weight to all signals |
| `maximum` | Prefer strongest signal |
| `weighted` | Custom weights per signal |

## Best Practices

1. **Always set LIMIT** - Unbounded queries are expensive
2. **Use indexes** - Create property indexes for filtered fields
3. **Batch queries** - Use multi-query search for multiple vectors
4. **Monitor timing** - Check `timing_ms` in responses

## SDK Availability

| SDK | Multi-Model Query | Status |
|-----|-------------------|--------|
| Python | `collection.query()` | ✅ |
| TypeScript | `db.query()` | ✅ |
| WASM | `store.query()` | ✅ |
| Tauri | `invoke('plugin:velesdb\|query')` | ✅ |
| REST API | `POST /query (and POST /aggregate for aggregation-only)` | ✅ |

## Architecture

```
┌─────────────────────────────────────────────────────────────────┐
│                        VelesQL Parser                           │
│   "MATCH (d:Doc) JOIN prices ON ... WHERE vector NEAR $v"       │
└─────────────────────────────────────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────────┐
│                    Filter Pushdown Analysis                     │
│  ┌─────────────┐  ┌──────────────┐  ┌────────────────┐         │
│  │ Graph       │  │ ColumnStore  │  │ Post-JOIN      │         │
│  │ Filters     │  │ Filters      │  │ Filters        │         │
│  └─────────────┘  └──────────────┘  └────────────────┘         │
└─────────────────────────────────────────────────────────────────┘
          │                  │                   │
          ▼                  ▼                   │
┌─────────────────┐  ┌─────────────────┐        │
│   Graph Engine  │  │ ColumnStore     │        │
│ ┌─────────────┐ │  │ ┌─────────────┐ │        │
│ │ HNSW Vector │ │  │ │ B-Tree      │ │        │
│ │ Index       │ │  │ │ Indexes     │ │        │
│ └─────────────┘ │  │ └─────────────┘ │        │
│ ┌─────────────┐ │  │ ┌─────────────┐ │        │
│ │ Graph       │ │  │ │ Column      │ │        │
│ │ Traversal   │ │  │ │ Storage     │ │        │
│ └─────────────┘ │  │ └─────────────┘ │        │
└─────────────────┘  └─────────────────┘        │
          │                  │                   │
          └────────┬─────────┘                   │
                   ▼                             │
┌─────────────────────────────────────────────────────────────────┐
│                    JOIN Executor (Batch Adaptive)               │
│   Combines Graph results with ColumnStore data                  │
└─────────────────────────────────────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────────┐
│                    Score Evaluator                              │
│   ORDER BY 0.7 * vector_score + 0.3 * bm25_score DESC          │
└─────────────────────────────────────────────────────────────────┘
                              │
                              ▼
┌─────────────────────────────────────────────────────────────────┐
│                    HybridResult[]                               │
│   { nodeId, vectorScore, graphScore, fusedScore, bindings }    │
└─────────────────────────────────────────────────────────────────┘
```

## Troubleshooting

### Common Errors

| Error | Cause | Solution |
|-------|-------|----------|
| `Parameter '$v' not provided` | Missing query vector | Add vector to params: `params={"v": [...]}` |
| `Collection not found` | Wrong collection name | Check collection exists with `db.list_collections()` |
| `Unknown column` | Invalid field in WHERE | Verify field exists in payload |
| `Dimension mismatch` | Vector size ≠ collection dimension | Check embedding dimension |

### Performance Tips

1. **Always set LIMIT** - Unbounded queries scan entire collection
2. **Filter early** - High-selectivity filters reduce candidates
3. **Use indexes** - Create property indexes for filtered fields
4. **Batch queries** - Use multi-query fusion for multiple vectors
5. **Monitor timing** - Check `timing_ms` in response

## See Also

- [VelesQL Specification](../VELESQL_SPEC.md)
- [Search Modes](./SEARCH_MODES.md)
- [Benchmarks](../BENCHMARKS.md)

---

Last updated: 2026-08-08 · Applies to: velesdb-core 8.2.0

