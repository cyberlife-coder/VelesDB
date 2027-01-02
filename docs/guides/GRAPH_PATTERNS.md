# Graph Patterns Guide

*Version 8.2.0 -- May 2026*

Practical guide for using VelesQL `MATCH` graph patterns in VelesDB.

---

## How MATCH Works

MATCH graph patterns operate within a **single collection's internal graph store**. When you write:

```sql
MATCH (doc:Document)-[:AUTHORED_BY]->(author:Person)
RETURN doc.title, author.name
```

VelesDB iterates over points in the current collection, filters by `_labels` payload arrays, follows edges in the collection's edge store, and projects the requested fields.

Both `doc` and `author` are points **in the same collection**. Labels are metadata tags, not collection names.

---

## Setting Up Data for MATCH

Every point that participates in label-based MATCH patterns needs a `_labels` array in its payload.

Every collection a REST example of this guide uses is created by the guide.
The first sections use a vector collection named `knowledge`, created with the
dimension of the vectors its points carry; the parallel traversal and the
cross-collection query further down create their own (`kg`, `catalog_graph`
and `inventory`).

```bash
curl -X POST http://localhost:8080/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "knowledge", "dimension": 4, "metric": "cosine"}'
```

Other guides use the name `knowledge` for a collection of another dimension,
and the REST tour creates a `kg` of its own. If one already exists the call
answers `409`: use another name here, or delete that collection first.

```bash
curl -X POST http://localhost:8080/collections/knowledge/points \
  -H "Content-Type: application/json" \
  -d '{"points": [
    {"id": 1, "vector": [0.1, 0.2, 0.3, 0.4],
     "payload": {"_labels": ["Document"], "title": "HNSW Overview"}},
    {"id": 2, "vector": [0.5, 0.6, 0.7, 0.8],
     "payload": {"_labels": ["Person"], "name": "Alice"}}
  ]}'
```

```rust
use velesdb_core::point::Point;

collection.upsert(vec![
    Point::new(1, vec![0.1, 0.2, 0.3, 0.4], Some(json!({
        "_labels": ["Document"], "title": "HNSW Overview"
    }))),
    Point::new(2, vec![0.5, 0.6, 0.7, 0.8], Some(json!({
        "_labels": ["Person"], "name": "Alice"
    }))),
])?;
```

A point can have multiple labels: `"_labels": ["Document", "Published", "Reviewed"]`.

---

## Creating Edges

Edges must exist in the collection's edge store before MATCH can traverse them.

**Both endpoints must already be stored before you call `add_edge`** — with a
vector, a payload or both: a point upserted with an embedding and no payload
is as much an endpoint as one with a payload.
`add_edge`/`add_edges_batch` reject an edge whose `source` or `target` was never
created (`404 NodeNotFound` over REST, `Error::NodeNotFound` in Rust). This is
enforced, not just recommended: create the points first (see "Setting Up Data
for MATCH" above), then add the edge (#1442).

> **Legacy databases**: this enforcement only applies to edges written
> through `add_edge`/`add_edges_batch`. A database created before this
> validation existed may already contain edges whose endpoint was never
> stored — those are loaded as-is on open (re-validating the
> whole edge store at load time could turn a legitimate edge-only graph
> into data loss) and stay invisible to `all_node_ids()`/MATCH until you
> store the missing endpoint yourself. Use `velesdb-cli graph
> doctor <collection>` to scan for these "phantom" edges — it is
> read-only by default and only mutates the database when you pass
> `--purge` (remove the phantom edges) or `--stub` (seed a minimal `{}`
> payload for each missing endpoint). See the
> [CLI reference](CLI_COMMAND_REFERENCE.md#graph) and
> [issue #1469](https://github.com/cyberlife-coder/VelesDB/issues/1469).

```bash
# Report phantom edges without changing anything (dry-run, the default)
velesdb graph doctor ./data knowledge

# Remove phantom edges from the edge store
velesdb graph doctor ./data knowledge --purge

# Seed a minimal {} payload for each missing endpoint instead
velesdb graph doctor ./data knowledge --stub
```

Over REST, a vector collection takes its edges through `/relations`; the
server assigns the edge id and returns it as `edge_id`:

```bash
curl -X POST http://localhost:8080/collections/knowledge/relations \
  -H "Content-Type: application/json" \
  -d '{"source": 1, "target": 2, "rel_type": "AUTHORED_BY", "properties": {"year": 2026}}'
```

`/collections/{name}/graph/edges` is the route of a graph-typed collection
(`"collection_type": "graph"`), where the caller chooses the edge `id`. Called
on a vector collection such as `knowledge` it answers `409`, and on a name no
collection has, `404`.

```rust
use velesdb_core::collection::graph::GraphEdge;

let edge = GraphEdge::new(1, 1, 2, "AUTHORED_BY")?
    .with_properties(HashMap::from([("year".to_string(), json!(2026))]));
collection.add_edge(edge)?;
```

---

## Example Queries

```sql
-- Simple traversal
MATCH (doc:Document)-[:AUTHORED_BY]->(author:Person)
RETURN doc.title, author.name

-- With vector similarity
MATCH (doc:Document)-[:AUTHORED_BY]->(author:Person)
WHERE similarity(doc.embedding, $question) > 0.8
RETURN author.name, doc.title
ORDER BY similarity() DESC LIMIT 5

-- Co-purchase recommendations
MATCH (product:Product)-[:BOUGHT_TOGETHER]->(related:Product)
WHERE similarity(product.embedding, $query) > 0.7
RETURN related.name, related.price
```

---

## Common Pitfalls

### 1. Missing `_labels` array

MATCH returns no results even though points and edges exist. Points without `"_labels"` in their payload are silently skipped. **Fix**: add `"_labels": ["YourLabel"]` to each point's payload.

### 2. Edges in the wrong collection

MATCH only sees edges in the current collection's edge store. If edges were created in a different collection, MATCH will not find them. **Fix**: create edges in the same collection where your points live.

### 3. Expecting cross-collection traversal

MATCH traversal is scoped to the primary collection. `@collection` annotations give a bound node the properties of another collection's point with the same id, but they do not make edges span multiple graph stores. **Fix**: keep edges in the primary graph collection, then use `alias@collection` to read properties stored elsewhere.

### 4. Label mismatch (case-sensitive)

Labels are case-sensitive. `"Product"` and `"product"` are different labels. Ensure `_labels` values match the MATCH pattern exactly.

---

## MATCH vs Direct Graph API

| Feature | VelesQL MATCH | Direct Graph API |
|---------|--------------|-----------------|
| **Scope** | Single collection | Single `GraphCollection` |
| **Query style** | Declarative (SQL-like) | Imperative (method calls) |
| **Vector + graph fusion** | Built-in (`similarity()` in WHERE) | Manual (search + traverse separately) |
| **Cross-collection** | Node properties from another collection via `@collection` | Possible via application code |

**Use MATCH when**: you need graph patterns combined with vector similarity or metadata filtering in a single query within one collection.

**Use the direct graph API when**: you need to traverse a standalone `GraphCollection`, combine results from multiple collections, or perform BFS/DFS with custom logic.

```rust
// Direct graph API example
let outgoing = graph_collection.get_outgoing(node_id)?;
let config = TraversalConfig::with_range(1, max_depth);
let bfs_results = graph_collection.traverse_bfs(start_id, &config)?;
```

---

## Parallel BFS Traversal

A BFS from several starting nodes at once. The nearest nodes come first, whatever
their source; `limit` is that of the whole call, and a node near two sources is a
result for each.

### REST API

`/graph/traverse/parallel` is a route of a graph-typed collection. The example
runs on `kg`, created here with four nodes and three edges (a node exists once
it stores a payload, and an edge is refused until both of its ends exist):

```bash
curl -X POST http://localhost:8080/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "kg", "collection_type": "graph"}'

curl -X PUT http://localhost:8080/collections/kg/graph/nodes/1/payload \
  -H "Content-Type: application/json" \
  -d '{"payload": {"name": "Alice", "_labels": ["Person"]}}'
curl -X PUT http://localhost:8080/collections/kg/graph/nodes/5/payload \
  -H "Content-Type: application/json" \
  -d '{"payload": {"name": "Bob", "_labels": ["Person"]}}'
curl -X PUT http://localhost:8080/collections/kg/graph/nodes/10/payload \
  -H "Content-Type: application/json" \
  -d '{"payload": {"name": "Carol", "_labels": ["Person"]}}'
curl -X PUT http://localhost:8080/collections/kg/graph/nodes/20/payload \
  -H "Content-Type: application/json" \
  -d '{"payload": {"name": "Acme", "_labels": ["Company"]}}'

curl -X POST http://localhost:8080/collections/kg/graph/edges \
  -H "Content-Type: application/json" \
  -d '{"id": 1, "source": 1, "target": 20, "label": "WORKS_AT"}'
curl -X POST http://localhost:8080/collections/kg/graph/edges \
  -H "Content-Type: application/json" \
  -d '{"id": 2, "source": 5, "target": 20, "label": "WORKS_AT"}'
curl -X POST http://localhost:8080/collections/kg/graph/edges \
  -H "Content-Type: application/json" \
  -d '{"id": 3, "source": 10, "target": 5, "label": "KNOWS"}'
```

```bash
curl -X POST http://localhost:8080/collections/kg/graph/traverse/parallel \
  -H "Content-Type: application/json" \
  -d '{"sources": [1, 5, 10], "max_depth": 3, "limit": 100}'
```

Each result is one path: the node it reaches, its depth, and the ids of the
edges it followed.

```json
{"results":[{"target_id":"20","depth":1,"path":["1"]},{"target_id":"20","depth":1,"path":["2"]},{"target_id":"5","depth":1,"path":["3"]},{"target_id":"20","depth":2,"path":["3","2"]}],"has_more":false,"stats":{"visited":4,"depth_reached":2}}
```

The Python, Tauri and mobile calls below read a graph collection of the same
name.

### Python

```python
results = graph_collection.traverse_bfs_parallel(
    source_ids=[1, 5, 10],
    max_depth=3,
    limit=100
)
```

### Tauri

```javascript
const results = await invoke('plugin:velesdb|traverse_graph_parallel', {
  request: { collection: 'kg', sources: [1, 5, 10], maxDepth: 3, limit: 100 }
});
```

### Mobile (UniFFI)

```swift
let graphStore = try db.getGraphStore(name: "kg")!
let results = try graphStore.bfsTraverseParallel(sourceIds: [1, 5, 10], maxDepth: 3, limit: 100)
```

---

## Cross-Collection MATCH (`@collection`)

By default, MATCH operates within a single collection. The `@collection` annotation
gives a node the properties stored for it in another collection.

### Syntax

```sql
MATCH (p:Product)-[:STORED_IN]->(w:Warehouse@inventory)
RETURN p.name, w.price, w.stock
LIMIT 20
```

- `p:Product` — resolved from the primary collection (the one with edges)
- `w:Warehouse@inventory` — a node of the primary collection whose properties also include those of the `inventory` point with the same id

### How it works

1. The MATCH query executes on the primary collection (specified via `_collection` param or `\use` in REPL)
2. Graph traversal follows edges in that collection
3. Each annotated node's properties are the union of its own payload and its annotated point's, the node's own fields winning a collision; labels stay the graph's
4. WHERE, ORDER BY, RETURN and inline pattern properties (`(w:Warehouse@inventory {stock: 0})`) read that union during the walk

### Example: E-commerce catalog

```python
# Python SDK
params = {"_collection": "catalog_graph"}
results = db.query(
    """MATCH (p:Product)-[:STORED_IN]->(inv:Inventory@inventory)
       WHERE p.category = 'audio'
       RETURN p.name, inv.price, inv.stock
       LIMIT 20""",
    params=params
)
```

### REST API

The query needs two collections: `catalog_graph`, the primary one, which holds
the two nodes and the edge between them, and `inventory`, which holds a row
with the id of the node it completes (`100`):

```bash
curl -X POST http://localhost:8080/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "catalog_graph", "collection_type": "graph"}'
curl -X PUT http://localhost:8080/collections/catalog_graph/graph/nodes/1/payload \
  -H "Content-Type: application/json" \
  -d '{"payload": {"name": "Headphones", "category": "audio", "_labels": ["Product"]}}'
curl -X PUT http://localhost:8080/collections/catalog_graph/graph/nodes/100/payload \
  -H "Content-Type: application/json" \
  -d '{"payload": {"_labels": ["Inventory"]}}'
curl -X POST http://localhost:8080/collections/catalog_graph/graph/edges \
  -H "Content-Type: application/json" \
  -d '{"id": 1, "source": 1, "target": 100, "label": "STORED_IN"}'

curl -X POST http://localhost:8080/collections \
  -H "Content-Type: application/json" \
  -d '{"name": "inventory", "collection_type": "metadata_only"}'
curl -X POST http://localhost:8080/query \
  -H "Content-Type: application/json" \
  -d '{"query": "INSERT INTO inventory (id, price, stock) VALUES (100, 129.0, 12)"}'
```

```bash
curl -X POST http://localhost:8080/query \
  -H "Content-Type: application/json" \
  -d '{
    "query": "MATCH (p:Product)-[:STORED_IN]->(inv:Inventory@inventory) RETURN p, inv LIMIT 20",
    "collection": "catalog_graph",
    "params": {}
  }'
```

The row carries the properties of `inv` from both collections: its label from
`catalog_graph`, `price` and `stock` from `inventory`.

```json
{"results":[{"_bindings":{"inv":100,"p":1},"_labels":["Inventory"],"id":100,"inv._labels":["Inventory"],"inv.id":100,"inv.price":129.0,"inv.stock":12,"p._labels":["Product"],"p.category":"audio","p.id":1,"p.name":"Headphones"}],"timing_ms":2.010063,"took_ms":2,"rows_returned":1,"meta":{"velesql_contract_version":"3.0.0","count":1}}
```

### Limitations

- The graph traversal (edges) always runs on the primary collection
- `@collection` adds properties — it does not change which edges are traversed or which labels a node has
- An annotation naming no collection refuses the query
- Cross-collection vector search (`similarity()` on an annotated node) is not yet supported: `similarity()` scores the node's vector in the primary collection

---

## VelesQL MATCH / Cypher Support Surface

VelesQL's `MATCH` is a focused subset of Cypher, not a full implementation. The
supported surface is defined by the grammar (`crates/velesdb-core/src/velesql/grammar.pest`)
and the parser's complexity validation. The limits below are verified against the
grammar and parser; queries that violate them are rejected at parse time.

### Supported

- **A single linear pattern**: `(node)-[rel]->(node)` chains, e.g.
  `MATCH (a:A)-[:R]->(b:B)-[:S]->(c:C)`. The pattern is one connected path.
- **Directed and undirected relationships**: `-[:R]->`, `<-[:R]-`, `-[:R]-`.
- **Relationship type alternation**: `-[:R|S|T]->`.
- **Relationship aliases and inline properties**: `-[r:R {year: 2026}]->`.
- **`WHERE`** filtering, including `similarity(node.embedding, $param)`.
- **`RETURN`** of: an alias (`a`), a property access (`a.title`), `*`, or the
  zero-argument `similarity()` pseudo-function — each optionally `AS`-aliased.
- **`ORDER BY`** — supported expressions: the zero-arg `similarity()`, `depth`,
  a valid `alias.property` path, `similarity(field, $vec)`, and arithmetic over a
  **bare** property identifier (e.g. `ORDER BY year - 2000 DESC`). Arithmetic over
  a dotted path (e.g. `ORDER BY d.year - 2000`) is a parse error. Aggregates (no
  `GROUP BY`) and bare names (a pattern alias, a `RETURN` alias, an unqualified
  property) are refused at validation with `V015` rather than silently ignored.
- **`LIMIT`**.
- **Cross-collection node properties** via `alias@collection` (see above).

### Not supported

- **No comma-separated multi-pattern MATCH.** `MATCH (a), (b) RETURN a` is a
  parse error. The grammar's `graph_pattern` is one node-relationship chain only.
- **No `OPTIONAL MATCH`, no `WITH` pipeline, no `UNWIND`, no subqueries.** The
  `match_query` rule is `MATCH pattern [WHERE] RETURN [ORDER BY] [LIMIT]` — none
  of those keywords appear in it.
- **No aggregation over a MATCH in `RETURN`.** `RETURN count(a)` or any arbitrary
  function call (`RETURN upper(a.name)`) is a parse error. The only callable form
  in a MATCH `RETURN` is the zero-arg `similarity()`.

### Variable-length relationships — depth limits

Variable-length is written with an explicit bounded range: `-[*1..5]->`,
`-[*3]->` (exact), `-[:R*2..4]->`. Two limits apply, and they are easy to confuse:

- **Parse-time complexity budget — 32.** The largest range upper bound in a query
  may not exceed `DEFAULT_MAX_GRAPH_EXPANSION = 32`
  (`crates/velesdb-core/src/velesql/validation_types.rs`). `MATCH (a)-[*1..50]->(b)`
  is rejected with `[E007] Graph expansion exceeded: max=32`. An **unbounded**
  range (`-[*]->` or `-[*1..]->`) defaults to `u32::MAX` and is therefore rejected
  too — you must give an explicit upper bound `<= 32`. This budget is per
  relationship (the *maximum* single range bound), not a sum across the path, so
  `(a)-[*1..20]->(b)-[*1..20]->(c)` parses.
- **Runtime traversal guardrail — default 10.** On the standard VelesQL query path
  a `QueryContext` guardrail is installed with `DEFAULT_MAX_DEPTH = 10`
  (`crates/velesdb-core/src/guardrails/limits.rs`); a traversal exceeding that depth
  raises a guard-rail error. This is configurable (`QueryLimits::with_max_depth`),
  and the direct `execute_match` API (no context) does not apply it.

Net effect for everyday queries: keep variable-length upper bounds within the
runtime guardrail (default 10), and never above the parse-time budget of 32.

> Note: earlier drafts of this guide referenced a "10-hop" or "100-hop" cap. The
> precise picture is the two distinct limits above (32 at parse time, 10 by
> default at run time); `SAFETY_MAX_DEPTH = 100` in
> `crates/velesdb-core/src/collection/graph/traversal.rs` is only
> the cap applied by the imperative `with_unbounded_range` traversal builder, not
> by the VelesQL MATCH path.

### `LET` before `MATCH`

`LET x = 0.5 MATCH (a)-[:R]->(b) RETURN b` **parses** — the grammar allows
`let_clause*` before any statement — but is **rejected at execution**. MATCH runs
on a dedicated traversal path that bypasses LET evaluation, so the engine returns
an explicit error rather than silently discarding the binding:

```
Error: LET bindings are not supported with MATCH queries in this version
```

Rank graph rows with `RETURN ... ORDER BY` instead. `LET` bindings are supported
only on `SELECT` queries, whatever their search; see the LET Clause section of
`docs/VELESQL_SPEC.md`.

### Hybrid fusion entry points

Two distinct fusion paths exist, with different reach:

- The **everyday vector + BM25 hybrid** (`hybrid_search`) uses **weighted RRF**:
  reciprocal-rank fusion with a `vector_weight`/`text_weight` split (default
  0.5/0.5), constant `k = 60`, and 0-based ranks. This is what a plain
  `MATCH ... NEAR ...` hybrid query uses.
- The **richer `fusion::FusionStrategy`** (RRF, RSF, weighted, average, max) is
  currently reachable only through dense+sparse fusion and `NEAR_FUSED`. RSF /
  weighted / avg / max are **not** selectable for the plain vector + BM25 hybrid;
  use dense+sparse to choose any non-RRF strategy, or `NEAR_FUSED` for average
  / max (it rejects RSF and weighted with `V012`: N query vectors against one
  index are not two branches to weigh).

## Related Documentation

- [VelesQL Specification](../VELESQL_SPEC.md) -- Full VelesQL language reference
- [Search Modes Guide](SEARCH_MODES.md) -- Configuring recall vs latency
- [Agent Memory Guide](AGENT_MEMORY.md) -- AI agent memory subsystems
