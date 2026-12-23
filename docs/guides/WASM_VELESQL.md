# VelesQL in the browser (WASM)

Companion to [`crates/velesdb-wasm/README.md`](../../crates/velesdb-wasm/README.md).
VelesQL is **parsed, validated and executed** entirely client-side by
`@wiscale/velesdb-wasm`. This guide states exactly what runs, what is rejected,
and when to move to the REST server instead.

## Parsing and validation

`VelesQL` is a static class — nothing to construct.

```javascript
import init, { VelesQL } from '@wiscale/velesdb-wasm';

await init();

const parsed = VelesQL.parse('SELECT * FROM docs WHERE vector NEAR $v LIMIT 10');
console.log(parsed.tableName);        // "docs"
console.log(parsed.hasVectorSearch);  // true
console.log(parsed.limit);            // 10n   <- BigInt, not 10

console.log(VelesQL.isValid('SELECT * FROM docs'));   // true
console.log(VelesQL.isValid('SELEC * FROM docs'));    // false

const match = VelesQL.parse('MATCH (p:Person)-[:KNOWS]->(f:Person) RETURN f.name');
console.log(match.isMatch);                 // true
console.log(match.matchNodeCount);          // 2
console.log(match.matchRelationshipCount);  // 1
```

`ParsedQuery` also exposes `isValid`, `isSelect`, `isDdl`, `isDml`,
`collectionName`, `columns`, `hasDistinct`, `hasWhereClause`, `hasOrderBy`,
`hasGroupBy`, `hasJoins`, `hasFusion`, `offset`, `orderBy`, `groupBy` and
`joinCount` — all **properties**, not calls. `limit` and `offset` are
`bigint | undefined`. `isDml` is false for `SELECT EDGES`, a read, and
`readCollections` lists every collection the statement reads — its `FROM`,
each `JOIN`, the `FROM` of every subquery and compound operand, each MATCH
`@collection` — in the order they first appear, as core's
`Query::read_collections` returns them.

## Executing queries

Execution goes through `WasmDatabase.executeQuery(sql, paramsJson)`. The second
argument is a **JSON string** (or `null`), not an object. The result is a
`QueryResult` with `kind`, `message`, `rowCount` and `rowsJson`.

```javascript
import init, { WasmDatabase } from '@wiscale/velesdb-wasm';

await init();

const db = new WasmDatabase();
db.createMetadataCollection('docs');

let r = db.executeQuery("INSERT INTO docs (id, title, views) VALUES (1, 'hello', 5)", null);
console.log(r.kind, r.rowCount, r.message);   // mutation 1 1 row(s) affected

db.executeQuery("INSERT INTO docs (id, title, views) VALUES (2, 'world', 50)", null);

r = db.executeQuery('SELECT title FROM docs WHERE views > 10', null);
console.log(r.kind, r.rowCount, r.rowsJson);  // rows 1 [{"title":"world"}]
```

`EXPLAIN` uses the same plan vocabulary as the REST server (core's
`QueryPlan::to_plan_steps()`), so a plan captured in the browser is comparable
to a server plan, and it follows core's EXPLAIN contract
([VELESQL_SPEC.md](../VELESQL_SPEC.md), EXPLAIN): it plans a read — a SELECT,
every operand of a compound query, a MATCH, a SELECT EDGES — and the grammar
admits nothing else after `EXPLAIN`. It is admitted as the read it explains
is — `executeQuery` has one admission for both, so what the run refuses before
it reads a value or a row, `EXPLAIN` refuses too: a registered observer that
refuses the read refuses its plan, a
collection the read names that does not exist — a `FROM`, a `JOIN`'s other
side, a set-operation operand, a scalar subquery's `FROM`, a MATCH's
`_collection` or `@collection`, a `SELECT EDGES` collection — is `Collection
'…' not found` (`VELES-002`, core's rule, `Query::ensure_reads_exist`), and a
read this executor does not run — every shape under
[What is rejected, and how](#what-is-rejected-and-how) — is refused with the
run's own refusal, not a plan. A shape is refused before any row is read, so
the refusal does not depend on what the collection holds. What only the run
can refuse is planned: a parameter that is missing or cannot take its value,
and a `MATCH` with no graph to read (below):

```javascript
const plan = db.executeQuery('EXPLAIN SELECT title FROM docs WHERE views > 10', null);
console.log(plan.rowsJson);
// [{"description":"Scan collection 'docs'","estimated_rows":2,
//   "estimation_method":"row count","operation":"FullScan","step":1},
//  {"description":"Apply WHERE clause predicates","operation":"Filter","step":2}, …]
```

`createMetadataCollection` exists precisely so payload-only workloads can run
VelesQL without declaring a `vector` column.

### Graph patterns: `executeMatch`

A `MATCH` reads one graph: the `_collection` param, else the default `graph`
(MATCH has no `FROM`). A `_collection` that is not a non-empty string is core's
`VELES-038`, and one naming no collection is `VELES-002`. A `MATCH` with no
`_collection` in a database that has no `graph` is refused as core refuses a
`MATCH` without a target: `VELES-010`, `MATCH query requires a target
collection`. As in core, the points of the collection with that name
are its nodes (payload as properties, `_labels` as labels), and its edges come
from `INSERT EDGE`, which, as core's, joins two nodes of the collection — a
point of it or a node `INSERT NODE` wrote — and refuses an endpoint that is
neither with `VELES-022`. The walk is core's:

- a pattern node needs **every** label it lists, a relationship **any** type it
  lists (`[:A|B]`);
- inline properties `(n {k: v})` and `-[r {k: v}]->` filter as `n.k = v` would
  in WHERE (three-valued, a `$name` bound from the params, `id` the element id);
- an alias repeated in the pattern names one node (`(a)-[:R]->(b)-[:R]->(a)` is
  a cycle), and an unnamed node is walked but bound to no name;
- `WHERE r.prop` reads a named relationship's properties, and a bare column
  reads the walk's target, the last node;
- one row per distinct binding of the named nodes and relationships;
- `(w:Warehouse@pricing)` gives `w` the properties of the `pricing` point with
  the same id (the node's own win), seen by WHERE, the pattern, ORDER BY and
  RETURN alike; an annotation naming no collection refuses the MATCH.

An `executeQuery` MATCH row carries the walk's target as its id and, as its
score, the `similarity()` or `vector NEAR` score or else `1 / (hops + 1)`, as
core's rows do. A pattern of one node has a row per matching node, named or
not (`MATCH (:Doc) RETURN *` has a row for every `Doc`), as in core.

`executeQuery` returns one alias-keyed object per MATCH row. `executeMatch`
runs the same MATCH and returns a JSON string of rows in core's
`MatchResult` shape, the rows of REST `POST /collections/{name}/match`:

```javascript
// Edges as data (like REST /graph/edges); VelesQL INSERT EDGE takes literals only.
db.addEdge('docs', JSON.stringify({ source: 1, target: 2, label: 'CITES', properties: { weight: 0.5 } }));

const rows = JSON.parse(db.executeMatch(
  "MATCH (a)-[:CITES]->(b) RETURN b.title AS cited, b.id",
  JSON.stringify({ _collection: 'docs' })
));
// [{ "bindings": { "a": "1", "b": "2" }, "depth": 1,
//    "projected": { "cited": "world", "b.id": 2 } }]
```

`executeCollectionMatch(name, sql, params, vector, threshold)` is the same
call on one collection, as REST `POST /collections/{name}/match` is: it reads
`name` alone, scoped by core's `velesql::scope_to_collection`, so a node
`@other` naming another collection is refused with `VELES-010` instead of
reading it. The TypeScript SDK's WASM backend runs `matchQuery` through it.

Before any collection is looked up, `executeQuery`, `executeMatch` and
`executeCollectionMatch` ask a registered observer about every collection the
statement reads — compound operands, `JOIN`s, scalar subqueries, a MATCH's
target and `@collection`s, the read an `EXPLAIN` carries, the target of an
`UPDATE`, a `DELETE` or a `DELETE EDGE` — through core's
`Query::gate_reads`, the walk core's own gate uses. A collection handle from
`getCollection` asks the observer registered when it was handed out, about
its collection, before every read it answers: `search`, and the `len`,
`is_empty` and `dimension` properties. A handle's write asks the read gate
nothing, so a delete reports what it removed to a caller the gate denies
reads: the handle's `remove` whether the id was there, `removePoints` how many
ids were, `removeEdge` whether the edge was. Core does the same: a
collection's `delete_counted` counts the ids that existed. A VelesQL
statement that writes follows core's rule
([VELESQL_SPEC.md](../VELESQL_SPEC.md#which-rows-dml-reads-and-writes)): an
`UPDATE`, a `DELETE` or a `DELETE EDGE` selects what it writes, so a caller
the gate denies is refused with `VELES-037` before anything is written; an
`INSERT` or an `UPSERT` states its rows and runs. Each write that runs returns
its count (`rowCount`). `TRUNCATE` runs, and answers core's row,
`{"deleted_count": N}`, or no row to a caller the gate denies. A write of
another dimension is
refused with `VELES-004` naming the collection's dimension, to a caller the
gate denies reads as to any other: a caller who may write a collection may
learn the shape of what it writes. `SHOW COLLECTIONS` answers core's row,
`{"name", "type"}`, and asks the gate nothing, as core: it reads no
collection, so it carries nothing a read answers — a collection's dimension
is `DESCRIBE COLLECTION`'s, a gated read.

Each `bindings` node id is its exact decimal string, as REST `/match` sends it
(a JSON number rounds a `u64` past 2^53). `projected` keeps core's VelesQL row
contract, shared with `executeQuery` and REST `/query`: an `alias.id` there is
a number.

`projected` follows core's RETURN rules: `alias.property` under its `AS` alias or
its text, `alias.id` for the element id, a bare alias as every `alias.key` plus
`alias.id`, and `*` for every bound node.

A `vector NEAR` in the WHERE ranks the rows, by core's rule
(`velesql::match_near`): one `NEAR`, AND-ed with the rest of the WHERE, over a
pattern of one node — `MATCH (d:Doc) WHERE vector NEAR $v AND d.year > 2020
RETURN d LIMIT 5` — scores every node the pattern matches by its own vector
and returns them best first; a RETURN `ORDER BY` overrides that order, and
`executeMatch`'s own `vector` beside it is refused (two rankings). Every node
the pattern matches is scored — no index serves the ranking — so the walk is
bounded by the cardinality guard-rail (`VELES-027`), not by `LIMIT`. Any other
vector predicate in a MATCH WHERE — a `NEAR` under `OR` / `NOT`, a second
`NEAR`, a `NEAR` beside `similarity()` or over a pattern with a relationship,
`NEAR_FUSED`, `SPARSE_NEAR` — is refused with `V021`, as in core.

The nodes' vectors score `similarity()` as in core. `WHERE similarity(b.embedding,
$v) > 0.8` scores the node `b` binds (a bare field: the row's last node), and
under a distance metric "more similar" means "closer". `ORDER BY similarity()`
is most-similar-first and `RETURN similarity()` projects the score, which the
row also carries as `score`. `executeMatch(sql, params, vector, threshold)`
takes REST `/match`'s query vector and threshold: it scores each row's last
node, drops rows past the threshold (a row is kept when its score is at least
it under a similarity metric, at most it under a distance metric — core's
`velesql::match_threshold_keeps`; without one, every row is kept) and orders by
score. The threshold follows core's rule (`velesql::validate_match_threshold`),
applied once when the call builds its scoring: a finite number, given with a
`vector`, else `VELES-010`. Before the walk, that vector and every
`similarity()` query vector of the MATCH are checked against the collection by
core's `velesql::QueryVectorTarget::check_match`, as REST `/match` checks them: a collection
without vectors refuses with `VELES-015`, another dimension with `VELES-004` —
whether or not the walk would find a row.

## What runs in WASM

| Feature | WASM | REST server |
|---|---|---|
| Vector search (`NEAR`) | yes | yes |
| Metadata filtering | yes | yes |
| Hybrid search (vector + text) | yes | yes |
| Full-text search | yes | yes |
| Multi-query fusion (MQG) | yes | yes |
| Batch search | yes | yes |
| Sparse search | yes | yes |
| Knowledge graph (nodes, edges, traversal) | yes | yes |
| Agent memory (`MemoryService`) | yes | yes |
| VelesQL parsing and validation | yes | yes |
| VelesQL execution | yes, minus the carve-outs below | yes |
| Column projection / aliases / window functions | yes | yes |
| `GROUP BY` / `HAVING` / aggregates | yes | yes |
| Aggregate `ORDER BY` over a `GROUP BY` | yes | yes |
| `UNION` / `INTERSECT` / `EXCEPT` | yes | yes |
| `JOIN` | `INNER`, `LEFT`, `RIGHT`, `FULL`, on any column | all |
| `MATCH` graph traversal | one fixed-length pattern, any number of hops | any depth, multi-pattern, variable-length |
| Cross-collection `MATCH` (`@collection`) | yes | yes |
| `EXPLAIN` (core plan vocabulary) | yes | yes |
| Persistence | IndexedDB | Disk (mmap) |
| Practical ceiling | ~100 K vectors (browser RAM) | millions |

The single-collection executor supports `SELECT` (with `WHERE`, `NEAR`,
`NEAR_FUSED`, `similarity()` thresholds — on the point's own vector or a named
payload vector, several under `AND` — read and ranked as in core),
`SELECT DISTINCT` (core's dedup key, applied before `ORDER BY` and `LIMIT`),
projection / aliases / window functions
(`ROW_NUMBER`, `RANK`, `DENSE_RANK`), `GROUP BY` / `HAVING`, aggregates,
`ORDER BY` (payload columns, `similarity()`, `score` and the component scores
resolved by core's `velesql::ScoreContext`, arithmetic expressions, and
aggregate `ORDER BY` over a `GROUP BY`), a default `LIMIT 10`,
`UNION` / `INTERSECT` / `EXCEPT` (core's semantics, `velesql::execute_compound`;
an operand cannot join or aggregate), `INNER` / `LEFT` / `RIGHT` / `FULL JOIN`
on any column (core's algorithm, `velesql::hash_join`, and core's joined row,
each side under its alias; WHERE, DISTINCT, ORDER BY, GROUP BY and LIMIT over
the joined rows),
`INSERT` / `UPSERT` / `UPDATE` / `DELETE`, DDL
(`CREATE` / `DROP` / `TRUNCATE COLLECTION`), introspection
(`SHOW COLLECTIONS`, `DESCRIBE COLLECTION`), admin (`FLUSH`, a no-op), and
fixed-length `MATCH` of any number of hops.

A `WHERE` predicate (comparisons, `IN`, `BETWEEN`, `LIKE` / `ILIKE`,
`IS NULL`, through `AND` / `OR` / `NOT`) is evaluated by core's payload
filter, the one the server runs: its parameters bind as in core and it
answers the same rows — `x != 'a'` and `x NOT IN (…)` hold on a payload
without `x`, `LIKE` honours `\` escapes, numbers compare by exact value.

## Parity with core, family by family

The executor is WASM's own (core's needs the `persistence` feature), so its
answers are checked rather than assumed: every family below runs the same
query text on both engines from `conformance/velesql_executor_cases.json`,
which asserts ids, order, scores and refusals
(`crates/velesdb-wasm/src/velesql_executor_conformance_tests.rs` beside
`crates/velesdb-core/tests/velesql_executor_conformance.rs`). Both engines run
core's `QueryValidator` first, so a refusal carries the same `[Vnnn]` code.

| Family | WASM vs core | Pinned by |
|---|---|---|
| `WHERE`: comparisons, `IN`, `BETWEEN`, `LIKE` / `ILIKE`, `IS NULL`, `AND` / `OR` / `NOT` | Same rows — core's payload filter runs in both | `cases` X001–X020, `number_cases`, `join_cases` J015 (`IS NULL`) |
| `NEAR`, `similarity()` thresholds, `NEAR` under `OR` | Same ids and scores | `near_cases` N001–N034, `cases` X021–X022 |
| `NEAR_FUSED` + `USING FUSION` `rrf` / `average` / `maximum` | Same ids and scores; `weighted` / `rsf` refused by both (V012) | `fusion_cases`, `rejected_cases` |
| `SPARSE_NEAR` alone, or beside a `NEAR` with or without `USING FUSION` | Same ids and scores | `velesql_sparse_parity_tests.rs` (against a core `Database`) |
| `ORDER BY`, `DISTINCT`, `LIMIT` / `OFFSET`, nulls ordering | Same order; a NaN score ranks last, as in core | `cases`, `null_order_cases`, `near_cases`; NaN: `vector_ops_tests.rs`, `velesql_match_rank_tests.rs` |
| Projection, aliases, window functions | Same rows | `projection_cases` P001–P009 |
| `GROUP BY` / `HAVING` / aggregates, vector `GROUP BY` | Same groups and values | `aggregate_cases` G001–G027, `vector_group_cases` V001–V010 |
| `UNION` / `INTERSECT` / `EXCEPT` | Same ids, in order | `setops_cases` S001–S008 |
| `JOIN` (`INNER` / `LEFT` / `RIGHT` / `FULL`, any column) | Same joined rows | `join_cases` J001–J018 |
| `INSERT` / `UPSERT` / `UPDATE` / `DELETE` | Same effect; a row and a `SET` list are bound by core's DML binder (`velesql::bind_insert_row`, `bind_update_assignments`), so the same refusals in the same words, an `UPDATE` or a `DELETE` resolves its collection, then refuses a WHERE holding a `similarity()`, `NEAR`, graph or full-text `MATCH` predicate with core's `VELES-010` before any `$name` is bound (`velesql::check_dml_where`), then an `UPDATE` binds before it reads a row (an unbound `$v` refuses it whatever its WHERE matches; a WHERE matching no row updates none), and a `DELETE` binds its WHERE before it reads the ids it names (`id = $id`, `id IN ($a, $b)`); a bound `vector` has the collection's dimension — one of another dimension refused with `VELES-004`, an empty one with `VELES-016`, every row of a vector collection storing a vector | `dml_cases` W001–W012, `velesql_exec_error_code_tests.rs` |
| Fixed-length `MATCH`: hops, anonymous nodes, inline properties, `WHERE`, `ORDER BY` | Same rows; edges are stored beside the collection rather than on it (D004, storage only) | `match_cases` M001–M006; labels, relationship properties, repeated aliases and `@collection` against core's semantics in `velesql_match_parity_tests.rs` |
| `vector NEAR` in a `MATCH` `WHERE` | Same ids and scores, on a similarity and on a distance metric; the same `V021` refusals | `match_near_cases` MN001–MN006, `rejected_cases` R034–R040 |
| Shapes core's validator refuses; DML vector parameters of the wrong type; a query vector of another dimension, whatever the operator, boolean position, ORDER BY or MATCH plan; an unbound `DELETE … WHERE id = $id`; an `UPDATE` on a missing collection | Same `[Vnnn]` code; same `VELES-038` / `VELES-004` / `VELES-002`, carried as core's error | `rejected_cases` R001–R031 |
| `NOW()` / `INTERVAL` | Same — `NOW()` reads the page's clock | `crates/velesdb-wasm/tests/velesql_temporal_web.rs` |

What WASM does **not** run, refused by name (the next section lists the
messages): multi-pattern and variable-length `MATCH`, scalar subqueries, `LET`,
BM25 `MATCH` / `CONTAINS` / geospatial predicates in `WHERE`,
`ALTER COLLECTION`, graph collections in DDL and `TRAIN QUANTIZER`. A
`USING FUSION` over a `NEAR` and a text `MATCH` is refused by name (D013):
there is no text search to fuse with. A `NEAR` fuses with a `SPARSE_NEAR`,
and several query vectors are one `NEAR_FUSED`, as in core.

`WITH` options follow core's rule — an option on a statement that does not
read it, or an unknown key, is refused with `V022` — with two differences
that follow from how this engine runs. The recall hints (`mode`, `quality`,
`ef_search`, `rerank`) are accepted where core reads them and change
nothing: every search here is an exact scan, which meets any of them; their
values are still checked (`V013`, `V014`). `timeout_ms` is refused by name:
a statement runs to completion on the calling thread and the executor keeps
no clock for it. `max_groups` is honoured as in core.

Outside VelesQL, two JavaScript entry points differ from core by design:
`VectorStore.textSearch` is a case-insensitive substring match with no score,
not BM25, and `hybrid_search` blends that match linearly with the dense score
(expected divergence F003 in `conformance/search_fidelity_cases.json`).

## What is rejected, and how

Every query first goes through `velesdb-core`'s own `velesql::ensure_runnable`,
the rule core's runs and its `EXPLAIN` ask, so a statement no engine runs is
refused here with core's code and message (its `[Vnnn]` when a validation rule
refuses it) rather than answered differently: a `GROUP BY` without an aggregate
function, a `LET` on a `MATCH`, a `JOIN … USING (a, b)`, two `SPARSE_NEAR`, …
([VELESQL_SPEC.md](../VELESQL_SPEC.md), EXPLAIN, lists them). The table below is
what core runs and this engine does not.

Every unsupported shape is a **loud rejection**: WASM never returns a
quietly-wrong result for a query it cannot honour. A `WITH (timeout_ms = …)`
is one of them (`WITH (timeout_ms = ...) is not available in the browser
engine`); the recall hints are accepted because an exact scan meets them
(see above). The messages below are a historical
reference from `@wiscale/velesdb-wasm@4.0.0`.

| Shape | Message |
|---|---|
| `LET` score bindings | `LET bindings are not supported in WASM` |
| Scalar subqueries | `scalar subqueries are not supported by the WASM executor: run the subquery first and pass its value as a parameter` |
| Multi-pattern `MATCH` | `Multi-pattern MATCH is not yet supported in WASM (N patterns in this query)` |
| Variable-length relationship (`[*1..3]`) | `Variable-length relationships (e.g. [*1..3]) are not yet supported in WASM` |
| `ALTER COLLECTION` | `ALTER COLLECTION is not supported in WASM yet` |
| Graph collections in DDL | `Graph collections are not supported in WASM (use GraphStore directly)` |
| Graph `MATCH` predicate in `WHERE` | `Graph MATCH predicates are not supported in WASM` |
| BM25 `MATCH` condition in `WHERE` | `MATCH (BM25) conditions are not supported in WASM` |
| `CONTAINS` / `CONTAINS_TEXT` | `CONTAINS / CONTAINS_TEXT conditions are not supported in WASM` |
| Geospatial conditions | `Geospatial conditions are not supported in WASM` |
| Inline vectors in `INSERT` | `… inline vectors are not supported in WASM INSERT` |
| An aggregate `ORDER BY` in a `MATCH` | `MATCH ORDER BY aggregate expression is not supported …` (as in core) |
| A `NEAR` over the rows of a `JOIN` | `Vector NEAR clauses over joined rows are not supported in WASM` |
| A `similarity()` threshold over the rows of a `JOIN` | `similarity() threshold filters over joined rows are not supported in WASM` |
| A `JOIN` or an aggregation in a set-operation operand | `a JOIN or an aggregation in a UNION / INTERSECT / EXCEPT operand is not supported in WASM` |

One case deserves more than a one-liner:

- **`TRAIN QUANTIZER`** — recognized for API parity but unavailable: training
  needs `ndarray`/`persistence`, which are compiled out for WASM. Product
  Quantization has the same constraint (it needs `rayon`).

### Fusion strategies

`USING FUSION` follows core's validation (V012):

- On a **single-vector `NEAR`** there is one fusable branch and nothing to
  fuse, so `USING FUSION` is refused whatever the strategy. Drop the clause:
  a metadata predicate beside the `NEAR` already filters the hits.
- On a **multi-vector `NEAR_FUSED`** query, `rrf` (the default, with an
  optional `k`), `average` and `maximum` run exactly as in core, scores
  included; `weighted` and `rsf` are refused, being ill-defined over
  homogeneous query vectors. Each query vector contributes the same number of
  best points passing the metadata filter as in core
  (`fusion::branch_depth`), at most `fusion::MAX_FUSED_VECTORS` vectors, and a
  distance metric fuses closest-first.
- A **`NEAR` beside a `SPARSE_NEAR`** is core's hybrid dense + sparse search:
  each branch keeps as many best points passing the metadata filter as core
  (`fusion::dense_sparse_candidate_k`), and the branches fuse by the strategy
  core maps from the clause (`FusionClause::dense_sparse_strategy`, RRF without
  one): `rrf`, `average`, `maximum`, `rsf`, `weighted` and `weighted_rrf` all
  run, with a distance metric read closest-first. A lone `SPARSE_NEAR` ranks
  by the sparse score. The store's one sparse index is the default index: a
  store without sparse vectors, or a named index (`USING 'name'`), is refused
  as core refuses a missing index, with core's error.
- `DISTINCT` and a vector `GROUP BY` beside a `SPARSE_NEAR` or a
  `NEAR_FUSED` read every candidate core reads before `LIMIT` / `OFFSET`
  apply (`SelectStatement::reshapes_rows_before_window`), so the window bounds
  the distinct rows or groups, not the hits.
- A `similarity()` threshold beside a `SPARSE_NEAR` bounds both branches,
  evaluated as on the dense path, under `AND`, `OR` and `NOT`, as core
  bounds them.
- The vector-predicate shapes core refuses (`NEAR_FUSED` under `OR` / `NOT` or
  beside another vector predicate, several `SPARSE_NEAR`, several
  `similarity()` under one `OR`) are refused by the same check
  (`velesql::validate_vector_predicates`).

Both rules, and the ranking of every accepted shape, are pinned against core by
`conformance/velesql_executor_cases.json` (`fusion_cases`, `rejected_cases`).

### `ORDER BY similarity()`

`ORDER BY similarity()` is the search score. `ORDER BY similarity(field, $v)`
scores each row as core does: `vector` against the row's own vector, any other
field against the payload's named vector, a row without one of the query's
dimension a null key — last under `ASC`, first under `DESC`, keeping its own
score (core's `velesql::compare_scores`). It is refused only over grouped
rows. A `MATCH` orders as core's does: `depth`, `alias.property`,
`similarity()`, `similarity(alias.vector, $v)` (the node `alias` binds, the
target for a bare field) and arithmetic over the target, an unscored row a
null key there too.

## Error surface: mixed, coerce before reading

In the historical 4.0.0 release, error reporting was **partly structured**.
Some boundaries threw a real
JS `Error` carrying a non-enumerable, machine-readable `code`; others still
threw a bare string. This historical reference was verified against
the historical `@wiscale/velesdb-wasm@4.0.0` package:

| Operation | Thrown value |
|---|---|
| `store.search()` with a wrong query length | `Error`, `e.code === 'VELES-004'`, message `[VELES-004] Vector dimension mismatch: expected 3, got 2` |
| `new VectorStore(3, 'nope')` | plain string, `Unknown metric. Use: cosine, euclidean, l2, dot, dotproduct, inner, ip, hamming, jaccard` |
| `db.get_collection('nope')` | plain string, `Collection 'nope' not found` |
| `db.executeQuery('SELECT * FROM missing')` | plain string, `Collection 'missing' not found` |
| A VelesQL syntax error | plain string, `VelesQL parse error at position N: …` with a caret-annotated excerpt |

Today the VelesQL executor carries an error core defines as core's error,
from where it is raised to the boundary, which reads its `code` from the
error's variant, never from the message: `executeQuery` and `executeMatch`
throw a JS `Error` with core's `code` and core's message — `VELES-010` for a
syntax or validation error (the `[Vnnn]` validation code stays in the
message; a syntax error reads as core's, `[E00n] … at position N`),
`VELES-038` for a `$name` that is unbound or bound to a value its position
cannot take (`[VELES-038] Query parameter $v: not bound`; an `INSERT` or
`UPDATE` vector included) and for a `_collection` that is not a non-empty
string, `VELES-002` for a missing collection (`DROP COLLECTION`, `FLUSH`, the
edge reads and a `MATCH` whose `_collection` names none included),
`VELES-015` for any query vector on a collection without vectors (a `NEAR`,
a `NEAR_FUSED` vector, a `similarity(vector, …)` or a MATCH `similarity()`,
under `NOT` or `OR` alike, and `executeMatch`'s `vector`), `VELES-004` for a
query vector of another dimension — both checked by core's
`velesql::QueryVectorTarget::check_select` / `check_match` before any row is
read, as in core, so the refusal does not depend on the scan, the operator or
the rows (the scans after it check only that the vector is finite),
`VELES-009` for a missing sparse index, a fusion the strategy refuses or more
`NEAR_FUSED` vectors than a fusion takes, `VELES-010` for the `INSERT` /
`UPDATE` refusals core words the same way (no `id`, a `vector` missing on a
vector collection, an `UPDATE` of `id`, an unknown `CREATE COLLECTION`
storage mode, a MATCH pattern without a node), `VELES-014` for a `vector` set
on a collection that stores none, `VELES-027` for a guard rail and
`VELES-037` for a read the observer denies. The collection and edge methods
(`createCollection`, `deleteCollection`, `getCollection`, `addEdge`,
`getEdges`, …) throw the same way. Only what core has no rule for stays a
plain string: a statement, clause or value core runs and WASM does not, and
the WASM surface's own inputs (the params JSON, a decimal edge id,
`createCollection`'s metric argument, `executeMatch` on a statement that is
not a `MATCH`).

Write handlers that survive both:

```javascript
try {
  db.executeQuery(sql, null);
} catch (e) {
  const code = e && typeof e === 'object' ? e.code : undefined;   // may be undefined
  console.error(code ?? 'UNKNOWN', String(e));
}
```

## When to move to the REST server

Reach for the [REST server](https://github.com/cyberlife-coder/VelesDB) when you
need:

- **Multi-pattern or variable-length `MATCH`** — `(a), (b)` patterns and `[*1..3]` ranges.
- **More than ~100 K vectors** — browser RAM is the ceiling.
- **Quantizer training, geospatial or BM25 predicates.**
- **Centralized, shared state** — WASM is per-tab and per-user by definition.

### Migrating a query to REST

```javascript
// Client-side (WASM)
import init, { VectorStore } from '@wiscale/velesdb-wasm';
await init();
const store = new VectorStore(768, 'cosine');
const wasmResults = store.search(query, 10);

// Server-side (REST) — vector search
const searchResponse = await fetch('http://localhost:8080/collections/docs/search', {
  method: 'POST',
  headers: { 'Content-Type': 'application/json' },
  body: JSON.stringify({ vector: Array.from(query), top_k: 10 }),
});
const restResults = await searchResponse.json();

// Server-side (REST) — VelesQL
const queryResponse = await fetch('http://localhost:8080/query', {
  method: 'POST',
  headers: { 'Content-Type': 'application/json' },
  body: JSON.stringify({
    query: "SELECT * FROM docs WHERE vector NEAR $v AND category = 'tech' LIMIT 10",
    params: { v: Array.from(query) },
  }),
});
const restRows = await queryResponse.json();
```

The REST endpoints above are the server's documented surface; check
[`docs/openapi.yaml`](../openapi.yaml) for the authoritative contract of the
version you run.

## Related

- [VelesDB WASM JavaScript API](WASM_API.md)
- [VelesDB WASM persistence and binary format](WASM_PERSISTENCE.md)
- [VelesQL specification](../VELESQL_SPEC.md)
- [Error codes reference](../reference/ERROR_CODES.md)

---

Last updated: 2026-10-29 · Applies to: velesdb-core 8.2.0
