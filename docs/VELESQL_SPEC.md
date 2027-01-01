# VelesQL Language Specification

> SQL-like query language for vector + graph + column-store search in VelesDB.

**Version**: 3.10.0 | Last updated: 2026-10-31 · Applies to: velesdb-core 8.2.0

---

## Overview

VelesQL is a SQL-inspired query language designed for hybrid search workloads.
It combines familiar SQL syntax with vector-specific operations (`NEAR`,
`SPARSE_NEAR`, `NEAR_FUSED`), graph pattern matching (`MATCH`), full-text search
(`MATCH` BM25), and collection management (`CREATE`, `DROP`).

All keywords are **case-insensitive**: `SELECT`, `select`, and `Select` are
equivalent. Identifiers (collection names, column names) are case-sensitive.

### Feature Support Status

| Feature | Status | Version |
|---------|--------|---------|
| SELECT, FROM, WHERE | Stable | 1.0 |
| NEAR vector search | Stable | 1.0 |
| similarity() function | Stable | 1.3 |
| LIMIT, OFFSET | Stable | 1.0 |
| WITH clause | Stable | 1.0 |
| ORDER BY | Stable | 2.0 |
| GROUP BY, HAVING | Stable | 2.0 |
| JOIN (INNER ... ON) | Stable | 2.0 |
| JOIN (LEFT, RIGHT, FULL OUTER) | Stable (any column, indexed or not — `velesql::hash_join`) | 2.0 |
| JOIN USING | Stable (single-column only; multi-column `USING (a, b, …)` parses but is rejected at execution) | 2.0 |
| Set Operations (UNION, INTERSECT, EXCEPT) | Stable | 2.0 |
| USING FUSION | Stable | 2.0 |
| NOW() / INTERVAL temporal | Stable | 2.1 |
| MATCH graph traversal | Stable | 2.1 |
| SPARSE_NEAR sparse vector search | Stable | 2.2 |
| NEAR_FUSED multi-vector fusion | Stable | 2.2 |
| TRAIN QUANTIZER command | Stable | 2.2 |
| ORDER BY arithmetic scoring | Stable | 3.0 |
| LET score bindings | Stable | 3.2 |
| Agent Memory VelesQL queries | Stable | 3.2 |
| INSERT INTO statement | Stable | 3.2 |
| UPDATE statement | Stable | 3.2 |
| CREATE COLLECTION | Stable | 3.3 |
| DROP COLLECTION | Stable | 3.3 |
| INSERT EDGE graph mutation | Stable | 3.3 |
| DELETE FROM statement | Stable | 3.3 |
| DELETE EDGE graph mutation | Stable | 3.3 |
| DISTINCT modifier | Stable | 3.3 |
| ILIKE case-insensitive pattern | Stable | 3.3 |
| FROM / JOIN aliases | Stable (INNER JOIN) | 2.0 |
| Scalar subqueries | Executed and substituted as a literal; correlated ones rejected (V010, see below) | 3.2 |
| SQL comments (`--`) | Stable | 1.0 |
| Identifier quoting (backtick, double-quote) | Stable | 1.3 |
| SHOW COLLECTIONS | Stable | 3.4 |
| DESCRIBE COLLECTION | Stable | 3.4 |
| EXPLAIN query plan | Stable | 3.4 |
| EXPLAIN ANALYZE execution stats | API-level (via `explain_analyze_query()` and `/query/explain?analyze=true`, not a parsed VelesQL statement) | 3.8 |
| CREATE INDEX / DROP INDEX | Stable | 3.5 |
| ANALYZE | Stable | 3.5 |
| TRUNCATE | Stable | 3.5 |
| ALTER COLLECTION | Stable | 3.5 |
| Multi-row INSERT | Stable | 3.5 |
| UPSERT INTO statement | Stable | 3.5 |
| WITH (quality='...') alias | Stable | 3.5 |
| SELECT EDGES graph query | Stable | 3.5 |
| INSERT NODE graph mutation | Stable | 3.5 |
| FLUSH / FLUSH FULL | Stable | 3.6 |
| CONTAINS array filter | Stable | 3.7 |
| GEO_DISTANCE / GEO_BBOX geospatial | Stable | 3.7 |
| GROUP BY MAX(score) / AVG(score) | Stable | 3.7 |
| FIRST(column) projection | Stable | 3.7 |
| CONTAINS_TEXT strict text filter | Stable | 3.8 |
| Window functions (`ROW_NUMBER`, `RANK`, `DENSE_RANK`) with `OVER`, `PARTITION BY`, `ORDER BY` | Stable | 3.9 (introduced in VelesDB v1.13.0) |
| CBO feedback calibration in `EXPLAIN ANALYZE` | Stable | 3.10 (introduced in VelesDB v1.15.0) |
| FUSE BY fusion clause | Planned | -- |

### REST Contract Notes

- `/query` supports top-level `MATCH`, but request body must include `collection`.
- `/collections/{name}/match` is the collection-scoped graph endpoint.
- Canonical payload contract: `docs/reference/VELESQL_CONTRACT.md`.
- Conformance test matrix: `docs/reference/VELESQL_CONFORMANCE_MATRIX.md`.
- Recommended developer syntax for mixed filters:
  `SELECT ... FROM <collection> WHERE ... AND MATCH (...)`.
  When `FROM` declares an alias, the MATCH anchor either reuses it or — when
  no pattern alias matches a declared alias — binds implicitly to the FROM
  rows (rule V011 — see
  [Graph Match Predicate in WHERE](#graph-match-predicate-in-where)).

---

## Comments

VelesQL supports single-line comments with `--`. Everything after `--` to the end
of the line is ignored by the parser.

```sql
-- This is a comment
SELECT * FROM docs LIMIT 10  -- inline comment after a statement
```

Block comments (`/* ... */`) are **not** supported.

---

## SELECT Statement

The SELECT statement is the primary way to query data from collections.

### Full Syntax

```text
[LET <name> = <expr> ...]
SELECT [DISTINCT] <columns> [, <window_fn>() OVER (...) [AS <alias>] ...]
FROM <collection> [[AS] <alias>]
[JOIN <collection2> [[AS] <alias>] ON <condition> | USING (<column>)]
[WHERE <conditions>]
[GROUP BY <columns>]
[HAVING <aggregate_condition>]
[ORDER BY <expressions>]
[LIMIT <n>]
[OFFSET <n>]
[WITH (<options>)]
[USING FUSION (<strategy>)]
```

---

## SELECT Clause

### Select All Columns

```sql
SELECT * FROM documents
```

### Select Specific Columns

```sql
SELECT id, score FROM documents;
SELECT id, payload.title, payload.category FROM documents;
```

### Nested Payload Fields

Access nested JSON fields using dot notation at any depth:

```sql
SELECT payload.metadata.author FROM articles;
SELECT payload.stats.views, payload.stats.likes FROM posts;
```

Every clause reads a dotted path the same way: WHERE, ORDER BY, GROUP BY,
DISTINCT, projection, window functions, set operations, subqueries, and
MATCH `WHERE` / `RETURN`, in the server and in the browser. Each segment
names an object key. A segment never indexes an array nor reads through a
scalar, so `tags.0` on `{"tags": ["a"]}` is absent (`NULL`). `id` is the
point id, even when the payload has its own `id` field.

### Column Aliases

Rename output columns with `AS`:

```sql
SELECT id, payload.title AS title FROM docs;
SELECT id AS doc_id, category AS cat FROM products;
```

### DISTINCT Modifier

Eliminate duplicate rows from the result set. DISTINCT applies to ALL selected
columns -- two rows are considered duplicates only when every selected column
has the same value.

```sql
-- Unique categories
SELECT DISTINCT category FROM products

-- Unique authors from nested payload
SELECT DISTINCT payload.author FROM docs

-- DISTINCT with WHERE filter
SELECT DISTINCT category FROM products WHERE price > 50

-- DISTINCT on multiple columns (unique combinations)
SELECT DISTINCT category, status FROM products
```

With a `GROUP BY`, DISTINCT applies to the groups that pass HAVING, compared on
the selected group keys and aggregates, and keeps the first of equal ones:

```sql
-- The sizes a category has, each once
SELECT DISTINCT COUNT(*) AS n FROM products GROUP BY category ORDER BY n
```

When combined with vector search, DISTINCT deduplicates based on payload values
after the search results are returned:

```sql
SELECT DISTINCT payload.source FROM docs WHERE vector NEAR $v LIMIT 20
```

### Qualified Wildcard

Select all columns from a specific alias in a JOIN:

```sql
SELECT ctx.* FROM docs AS ctx WHERE vector NEAR $v LIMIT 10
```

### Aggregate Functions in SELECT

```sql
SELECT COUNT(*) FROM docs;
SELECT category, COUNT(*), AVG(price), MAX(rating) FROM products GROUP BY category;
SELECT SUM(quantity) AS total FROM orders;
```

| Function | Description | Argument |
|----------|-------------|----------|
| `COUNT(*)` | Count all rows | Wildcard |
| `COUNT(col)` | Count non-null values in column, of any type | Column name |
| `SUM(col)` | Sum of numeric values | Column name |
| `AVG(col)` | Average of numeric values | Column name |
| `MIN(col)` | Minimum numeric value, an integer exactly (`null` when the group has none) | Column name |
| `MAX(col)` | Maximum numeric value, an integer exactly (`null` when the group has none) | Column name |
| `MAX(score)` | Max similarity score across group (v3.7+) | `score` pseudo-column |
| `AVG(score)` | Mean similarity score across group (v3.7+) | `score` pseudo-column |
| `FIRST(col)` | Value from the group's best row (v3.7+) | Column name |

Every engine groups the same way:

- A `GROUP BY` column, and an aggregate's column, reads as every clause
  reads it: `id` is the point id, any other name a payload path
  (`meta.lang`). A row without it belongs to the `NULL` group. Numbers equal
  by exact value are one group: `1` and `1.0`, `0.0` and `-0.0`, `2^53` as
  an integer and as a float, as WHERE's `=` finds them equal. Window
  `PARTITION BY` and `DISTINCT` key numbers the same way.
- `MIN` and `MAX` return the extreme value as it is stored, an integer
  exactly. Among values equal by value, the integer wins (`3` over `3.0`,
  `0` over `-0.0`), then `0.0` over `-0.0`, whichever row comes first.
- A grouped row carries its `GROUP BY` columns and its aggregates, nothing
  else: a selected column outside `GROUP BY` is not output.
- `FIRST(col)` reads the group's best row. In a vector search that is the
  most similar row (the highest score, the lowest distance) and, among
  equally similar rows, the one with the smallest point id; elsewhere rows
  carry no score, and it is the row with the smallest point id. The best
  row never depends on the order the engine scans rows in.
- `score` as an aggregate argument is the search score in a vector
  `GROUP BY`, and a payload field named `score` everywhere else.
- An aggregate without a vector `GROUP BY` ranks nothing: a `NEAR` or
  `NEAR_FUSED` in its WHERE bounds none of its rows, whatever its `LIMIT`,
  and reads the rows such a search can rank — those storing a vector. On a
  vector collection that is every row; on a graph a node without an
  embedding is no row of it (`SELECT COUNT(*) FROM g WHERE vector NEAR $v`
  counts the embedded nodes). A `SPARSE_NEAR` narrows nothing: a row without
  a dense vector may carry sparse ones.
- Without ORDER BY, the groups of a SQL `GROUP BY` come by `GROUP BY` key,
  ascending, `NULL` last. Groups an ORDER BY ties also fall back to that
  order, and groups whose keys compare equal (two arrays) come by their best
  row's id.
- `LIMIT` and `OFFSET` bound the rows an aggregate returns, after its ORDER
  BY: the groups of a `GROUP BY` — every one when it names no `LIMIT` — and
  the one row of an aggregate without one, which `LIMIT 0` and `OFFSET 1`
  leave out (a scalar subquery then reads `NULL`).
- Rows are aggregated in point id order, so a float `SUM` or `AVG` is the
  same on every run. Core sums an aggregate without `GROUP BY` over more
  than 10,000 rows per 1,000-row chunk, then adds the chunk sums, so its
  last digits there can differ from WASM's row-by-row sum; a `GROUP BY` sums
  row by row in both engines.
- A group key normalises a number (`1.0` is the key `1`); a number nested in
  an array or object key is compared as JSON, so `[1]` and `[1.0]` are two
  groups.
- A `GROUP BY` holds at most `WITH (max_groups = N)` groups, 1,000,000 at
  most, in every engine; one more group fails the query (`Too many
  groups`). A SQL `GROUP BY` that names no budget holds 10,000; a vector
  `GROUP BY` that names none has no budget of its own — it groups its
  search results, which its LIMIT already bounds.

### Similarity Score in SELECT

Use the zero-argument `similarity()` to project the pre-computed search score:

```sql
SELECT similarity() FROM docs WHERE vector NEAR $v LIMIT 10;
SELECT similarity() AS score FROM docs WHERE vector NEAR $v LIMIT 10;
SELECT id, payload.title, similarity() AS relevance
FROM docs WHERE vector NEAR $v ORDER BY similarity() DESC LIMIT 5;
```

---

## FROM Clause

Specify the source collection. An optional alias enables shorter column references
and is required for self-joins. The `AS` keyword is optional: `FROM documents d`
and `FROM documents AS d` are strictly equivalent. A bare alias may not be a
reserved clause keyword (`WHERE`, `GROUP`, `HAVING`, `ORDER`, `LIMIT`, `OFFSET`,
`WITH`, `USING`, `UNION`, `INTERSECT`, `EXCEPT`, `INNER`, `LEFT`, `RIGHT`,
`FULL`, `OUTER`, `JOIN`, `ON`, `AS`) nor one of the join kinds VelesQL does
not have (`CROSS`, `NATURAL`, `LATERAL`, `SEMI`, `ANTI`, `ASOF`), so
`FROM a CROSS JOIN b` is a parse error at the keyword rather than a join
under the alias `cross`. The reservation is the bare form's only: after `AS`
any identifier is an alias (`FROM a AS cross`, `FROM a AS limit`), and a bare
alias escapes it by quotes (`` FROM a `limit` ``).
`FROM` names exactly one collection: a comma-separated list (`FROM a, b`, an
implicit cross join) is a parse error — combine collections with `JOIN ... ON`.

```sql
-- Simple
SELECT * FROM my_collection

-- With alias
SELECT * FROM documents AS d

-- Bare alias (no AS) — identical semantics
SELECT * FROM documents d

-- Alias used in column references
SELECT d.title, d.category FROM documents AS d WHERE d.price > 50
```

---

## JOIN Clause (v2.0+)

Combine data from multiple collections.

### Syntax

```text
SELECT <columns>
FROM <table1> [[AS] <alias1>]
[INNER | LEFT | RIGHT | FULL] JOIN <table2> [[AS] <alias2>]
  ON <alias1>.<col> = <alias2>.<col>
```

### Join Types

| Type | Keyword | Description | Runtime |
|------|---------|-------------|---------|
| Inner | `JOIN` or `INNER JOIN` | Only matching rows from both sides | Fully executed |
| Left | `LEFT JOIN` or `LEFT OUTER JOIN` | All left rows; unmatched right side gets `NULL`s for joined columns | Fully executed |
| Right | `RIGHT JOIN` or `RIGHT OUTER JOIN` | All right rows; unmatched left side gets `NULL`s | Fully executed |
| Full | `FULL JOIN` or `FULL OUTER JOIN` | All rows from both sides with `NULL`s on the unmatched side | Fully executed |

> **Join column:** any column of either side, indexed or not, of any JSON
> type; `id` reads the point id. Two values match when a WHERE `=` finds
> them equal (`1` and `1.0` are one number, `"1"` is not); `NULL` or an
> absent value matches nothing. Every engine runs one algorithm,
> `velesql::hash_join`, core and WASM alike. An INNER or LEFT join on `id`
> or on a column with a secondary index only reads fewer points for it (see
> *JOIN Optimizations*).
>
> A JOIN's `ON` is oriented by which side names the joined collection: its
> alias first, then its table name, so a self-join written
> `FROM t JOIN t AS m ON t.boss = m.id` reads `m` as the joined side. An `ON`
> that names the table and not the alias, where an earlier side goes by that
> name (`FROM t JOIN t AS m ON t.boss = t.id`), is refused (`VELES-010`). When
> neither side names it, `ON base = joined` is read in the order written.

### Joined rows

One definition serves every engine (`velesql::scope_base` / `merge_side`,
core and WASM). A joined row is the base point — its id and score — whose
payload carries each side twice:

- **under its alias** (the table name when it has none), with that side's
  `id`: `o.amount`, `c.name`, `c.id` read that side in WHERE, ORDER BY,
  GROUP BY, DISTINCT and the projection, so a self-join's `e.name` and
  `m.name` stay apart;
- **flat**, every field at the root, a later side overwriting an earlier one
  of the same name, so a bare `amount` still reads.

A side's name names that side wherever it is read: a field that bears it — a
joined side's `d` beside `FROM docs d`, or a field `o` of `docs` beside
`JOIN orders o` — has no flat copy and reads under its own side (`o.d`,
`d.o`), in `SELECT *` too.

A LEFT or FULL row without a match carries every column of the joined
collection as `null`, flat and under the alias, the alias's `id` included. A
RIGHT or FULL row for a joined point no base row matched is that point's own
row: its id, score `0`, its fields flat and under its alias, and every
earlier side's alias with a `null` id, so `WHERE o.id IS NULL` finds it.

The FROM side is named by its alias, or by its table when it has none; an
aliased table's own name names no side, as in SQL. Each side of a JOIN has a
name of its own: two under one, an unaliased self-join (`FROM t JOIN t`)
included, are refused (`VELES-010`) by the run and by `EXPLAIN`, and an alias
tells them apart (`FROM t JOIN t AS m`). What a column name means
depends on the FROM alone, never on the clause that reads it, and is decided
once for the whole statement (`velesql::resolve_names`, core and WASM):

- **Without a JOIN**, a name the FROM side's name qualifies is the row's own
  column in every clause: in `FROM docs d`, `d.cat` reads what `cat` reads in
  the SELECT list, WHERE, GROUP BY, HAVING, an aggregate, ORDER BY
  (`similarity(d.emb, $v)` included), DISTINCT and a window. The output keeps
  the name the statement writes: `SELECT d.cat, COUNT(d.x)` returns `d.cat`
  and `count_d.x`, and `GROUP BY d.cat` a group keyed `d.cat`. The ORDER BY
  of a set operation reads the first operand's columns, by its qualifier.
- **In a JOIN**, a name one side qualifies is that side's column in every
  clause. A name no side qualifies is the FROM side's own column in the WHERE,
  under every type of join, and in every clause after the WHERE the joined
  row's flat field, which a later side overwrites. So `WHERE x > 5` filters
  on the FROM row's `x`, and holds for no row a RIGHT or FULL JOIN adds without
  one; qualify a joined side's column to filter on it (`o.x > 5`).
- **A qualifier naming no side** is no qualifier: the name is the payload path
  it spells — `meta.lang` reads a nested field, and `zz.cat` a `cat` nested
  under `zz`, `null` in a row without one — except in a JOIN's text `MATCH`,
  where it is refused (`VELES-010`).
- **In an `UPDATE` or a `DELETE`**, the table's name qualifies a column of the
  WHERE as it does in a SELECT of that table: `docs.cat` in `DELETE FROM docs`
  is the row's own `cat`.

Without an ORDER BY, joined rows come in the order of the FROM rows, a row's
matches by ascending point id, then a RIGHT or FULL join's points without a
match by ascending id: the same rows under a LIMIT on every engine, with or
without an index.

As in SQL, WHERE filters the joined rows, then DISTINCT, ORDER BY, OFFSET and
LIMIT (10 by default) apply to them, and an aggregate groups them. A search of
the FROM side runs before the join under every type of join
([below](#join-with-vector-search)). Of the other predicates, only one on the
base collection alone filters the base rows before the join, and only when no
join of the query is RIGHT or FULL (there it would hide the base row a joined
point matches, so it holds on the joined rows); every predicate that reads a
join side — an OR across two sides, a `NOT`, a predicate on a LEFT join's outer
side — holds or fails on the joined row. A predicate on one INNER join side is also pushed below the join, to
that side only, as an optimization, unless a RIGHT or FULL join follows it in
the chain (the row it drops is one a later joined point matches). So `LEFT JOIN c ... WHERE c.id IS NULL`
finds the rows without a match, `WHERE c.name = 'x'` keeps the rows whose
match is named `x`, and `WHERE c.price > 10` drops the unmatched rows.

OFFSET and LIMIT cut the rows of the whole chain of joins: `LIMIT 1` over
three tables returns the first row that survives the last join. Each stage of a
JOIN — the base read, then every join — holds at most `MAX_SELECT_LIMIT`
(100,000) rows; a stage that reaches this ceiling is logged as a warning, since
rows past it may be missing from the answer.

### ON Condition

Specify the join equality condition:

```sql
SELECT o.id, c.name
FROM orders AS o
JOIN customers AS c ON o.customer_id = c.id
```

### USING Clause

Shorthand when both tables share the same column name:

```sql
SELECT o.id, c.name
FROM orders AS o
JOIN customers AS c USING (customer_id)
```

> **Limitation:** `USING` currently supports a single column only.
> Multi-column `USING (a, b, …)` parses successfully but is rejected at
> execution with the error
> `"JOIN on table 'T' must use ON condition or USING(single_column)"`.

### Self-Join

Join a collection with itself using aliases:

```sql
SELECT e.name AS employee, m.name AS manager
FROM employees AS e
JOIN employees AS m ON e.manager_id = m.id
```

### Multiple Joins

Chain multiple JOINs in a single query:

```sql
SELECT e.name, m.name AS manager, d.name AS director
FROM employees AS e
JOIN employees AS m ON e.manager_id = m.id
JOIN employees AS d ON m.manager_id = d.id
```

### JOIN with Vector Search

```sql
SELECT p.title, c.name AS category_name
FROM products AS p
JOIN categories AS c ON p.category_id = c.id
WHERE similarity(p.embedding, $query) > 0.7
LIMIT 20
```

A vector predicate on the FROM side — `NEAR`, `NEAR_FUSED`, `SPARSE_NEAR`,
`similarity()` compared with a threshold — and a text `MATCH` on it mean the
same under every type of join. ANDed in the WHERE, they run on the FROM
collection before the join: the joined rows carry that search's scores and its
order, whatever the LIMIT. Such a predicate holds for no row without a FROM
row, so a RIGHT or FULL JOIN beside one returns no row that a joined point
supplies alone, and a vector `GROUP BY` over it groups the rows it returns.

What the FROM side cannot decide alone is refused (`VELES-010`), by the run
and by `EXPLAIN`: a vector predicate under `OR` or `NOT` beside a predicate of
a joined side (`vector NEAR $v OR c.name = 'x'`) and, with a RIGHT or FULL
JOIN, one beside an `IS NULL` or a negated `MATCH` (text or graph) that a
missing FROM row makes true (`vector NEAR $v OR p.name IS NULL`,
`vector NEAR $v OR NOT (p.body MATCH 'x')`). AND the vector predicate with the
rest of the WHERE, or run one statement per alternative.

`similarity()` of a joined side's field (`similarity(c.embedding, $query) > 0.7`)
is a test of the joined row, on a vector the joined point stores in its
payload. It ranks nothing, so beside it alone `similarity()` in SELECT or
ORDER BY has no score (`V006`). A joined row carries no joined point's own
vector: `similarity(c.vector, $query)`, in WHERE or ORDER BY, is refused
(`VELES-010`). Make that side the FROM one, or store the vector in a payload
field under another name.

### JOIN Optimizations (v1.12+)

The query engine automatically chooses which points of a joined collection a JOIN reads:

**Filter Pushdown**: WHERE conditions that reference only one INNER-joined table (using qualified column names like `inventory.price > 100`) are also pushed down and evaluated before the joined collection's points are read into the join. This reduces memory usage and I/O for large joined collections; the condition is still evaluated on the joined row.

```sql
-- inventory.stock > 0 is pushed down to filter inventory before JOIN
SELECT * FROM products
JOIN inventory ON products.id = inventory.id
WHERE inventory.stock > 0
```

**Lookup Join**: When an INNER or LEFT JOIN condition references the primary key (`id`) on both sides, the base side's `id` being the FROM row's own, and no pushdown filters apply, the engine uses direct `collection.get()` lookups instead of reading the whole joined collection, achieving O(K) instead of O(N) retrieval.

**Indexed Join**: When the join-side column carries a secondary index (and the join is INNER or LEFT, with no pushdown filters), the engine reads only the points the index holds for the rows' keys — one lookup per distinct key — instead of the whole joined collection. Every other join reads the joined collection's points, cached while the collection is unchanged. So does a LEFT JOIN by lookup or index that has a row without a match, for the columns that row carries as `NULL`.

```sql
-- Uses optimized lookup path (both sides reference id)
SELECT * FROM products
JOIN inventory ON products.id = inventory.id
```

Whichever points are read, `velesql::hash_join` matches, merges and orders them, so the rows are those of a join that reads every point.

---

## WHERE Clause

The WHERE clause filters rows using conditions. Multiple conditions are combined
with `AND`, `OR`, and `NOT`.

`id` is the point id in every clause of a SELECT — WHERE, the projection,
ORDER BY (arithmetic and `LET` included), GROUP BY, aggregates, a window
function's PARTITION BY and ORDER BY, and JOIN keys — in core and WASM
alike, and in an UPDATE or DELETE. In a MATCH, `n.id` is the node id and `r.id`
the relationship id, in WHERE, ORDER BY and RETURN (`RETURN n` projects it
under `n.id`, whatever the node's payload). `id = n` and `id IN (...)` visit
the points they name directly, in a SELECT, an aggregate or an UPDATE
(EXPLAIN: `PointIdLookup`); no payload or property index answers for `id`,
and an index named `@velesql.point_id`, the name `id` is read through, is
refused. A point without payload is a row like any other: a scan, an UPDATE
and a JOIN visit it. A payload field named `id` is not reachable
from VelesQL: `SELECT *` returns the point id under `id`, and `WHERE id = 3`
compares the point id. A JSON filter on a REST search or scroll,
`{"condition": {"type": "eq", "field": "id", "value": 3}}`, still reads the
payload field.

Numbers compare by their exact mathematical value, in every clause and
every engine: WHERE (`=`, `!=`, `<`, `>`, `IN`, `BETWEEN`), a MATCH WHERE,
HAVING, ORDER BY, GROUP BY, DISTINCT, PARTITION BY, `MIN` / `MAX` and JOIN
keys. An integer and a float compare by the values they stand for, beyond
2^53 included (`2^53 + 1 > 2^53.0`); `-0.0` equals `0`; no tolerance makes
two different numbers equal, so `0.30000000000000004` (`0.1 + 0.2` in
binary floating point) is not `0.3`. Compare a computed float with a range
instead: `x BETWEEN 0.29999 AND 0.30001`. A NaN or an infinity is no JSON
number and never reaches a comparison. `=`, `<` and `>` are a trichotomy and
`=` is transitive, so a payload index, the columnar payload mirror and an
`IN` list of any length return the rows a scan returns. A payload index keys
numbers by `f64`, so a range, ORDER BY or JOIN whose literal or keys reach
2^53 runs without it, with the same result. A `similarity()` threshold
compares a search score, not a stored number, and is outside this rule.

### Comparison Operators

| Operator | Description | Example |
|----------|-------------|---------|
| `=` | Equal | `category = 'tech'` |
| `!=` or `<>` | Not equal | `status != 'deleted'` |
| `>` | Greater than | `price > 100` |
| `>=` | Greater or equal | `score >= 0.8` |
| `<` | Less than | `count < 50` |
| `<=` | Less or equal | `rating <= 5` |

```sql
SELECT * FROM products WHERE price > 100 AND category = 'electronics';
SELECT * FROM users WHERE age >= 18 AND age <= 65;
SELECT * FROM docs WHERE status <> 'deleted';
```

### Logical Operators (AND, OR, NOT)

| Priority | Operator | Description |
|----------|----------|-------------|
| 1 (highest) | `NOT` | Negation |
| 2 | `AND` | Conjunction |
| 3 (lowest) | `OR` | Disjunction |

```sql
-- AND
SELECT * FROM docs WHERE category = 'tech' AND price > 50

-- OR
SELECT * FROM docs WHERE category = 'tech' OR category = 'science'

-- Parentheses to override precedence
SELECT * FROM docs WHERE (category = 'tech' OR category = 'ai') AND price > 100
```

#### NOT Expression

The `NOT` operator negates any condition, including comparisons, `IN`, `BETWEEN`,
and parenthesized groups.

```sql
-- Negate a comparison
SELECT * FROM docs WHERE NOT (price > 100)

-- Negate an IN list
SELECT * FROM docs WHERE NOT (category IN ('draft', 'archived'))

-- Negate a compound condition
SELECT * FROM docs WHERE NOT (status = 'deleted' AND archived = true)

-- NOT with vector search filter
SELECT * FROM docs
WHERE vector NEAR $v AND NOT (category = 'spam')
LIMIT 10
```

`NOT` distributes over `AND` and `OR` by De Morgan's laws, as in SQL:
`NOT (A AND B)` admits every row failing *either* conjunct, and
`NOT (A OR B)` only rows failing *both*. This holds when one side is a
`similarity()` predicate.

#### Three-valued logic

WHERE evaluates in SQL's three-valued logic: a predicate is true, false, or
**unknown**, and WHERE admits only the rows whose condition is known true —
on every path: a payload scan, an indexed field, the columnar mirror, a
filtered vector search, a graph-predicate WHERE and a MATCH return the same
rows.

A comparison is unknown when either side is `NULL`: a field that is `null` or
absent from the payload, or a `NULL` literal (`x = NULL` and `x != NULL` are
unknown for every row; test with `IS [NOT] NULL`, which is never unknown).
The same holds for `IN`, `BETWEEN`, `LIKE` / `ILIKE`, `CONTAINS` and the
geospatial predicates, and `x IN ('a', NULL)` is unknown for any `x` other
than `'a'`. A value of another type than the one compared is known
different: `x != 'a'` holds, and `x = 'a'` fails, for `x = 5`. A
`similarity()` predicate is unknown for a row whose vector cannot be scored
against the query vector — different lengths, an empty vector, or no vector
on that field. Unknown is not false, and the difference is only visible under
negation:

| Expression, for a row without `x` | Result |
|---|---|
| `x = 'a'` | unknown: row excluded |
| `x != 'a'`, `NOT (x = 'a')`, `x NOT IN ('a')` | unknown: row excluded |
| `NOT (x = 'a') OR x IS NULL` | true: row admitted |
| `x = 'a' OR x != 'a'` | unknown: row excluded |

The same rules, for `similarity()` and for any unknown predicate:

| Expression | Result |
|---|---|
| `sim` unknown | row excluded (WHERE admits only *known* true) |
| `NOT sim` where `sim` is unknown | row excluded — `NOT unknown` is unknown |
| `unknown AND false` | `false`, so `NOT (unknown AND false)` admits the row |
| `unknown AND true` | unknown |
| `unknown OR true` | `true` |
| `unknown OR false` | unknown |

The fourth row is the case worth reading twice: when the metadata side alone
settles a conjunction, the row is decided without ever scoring the vector, and
the negation admits it. Treating unknown as false instead would both admit
rows nothing was computed for (under `NOT`) and hide rows the metadata had
already decided.

### IN / NOT IN

Test membership in a list of values:

```sql
-- String values
SELECT * FROM docs WHERE category IN ('tech', 'science', 'ai')

-- Integer values
SELECT * FROM docs WHERE id IN (1, 2, 3, 4, 5)

-- NOT IN
SELECT * FROM docs WHERE category NOT IN ('draft', 'deleted');
SELECT * FROM docs WHERE id NOT IN (1, 2, 3);
```

**Index acceleration**: When a secondary index exists on the filtered column,
`IN` uses bitmap pre-filtering to restrict HNSW traversal to matching points
only. The engine builds a `RoaringBitmap` by unioning per-value B-tree lookups
(time complexity: O(N × log K) where N = list size, K = index cardinality).
`NOT IN` on indexed fields computes the universe bitmap minus the IN bitmap
(set subtraction). Queries on non-indexed fields fall back to post-filtering
transparently. Results are identical in both paths.

### BETWEEN

Test if a value falls within a range (inclusive). `x BETWEEN a AND b` is
exactly `x >= a AND x <= b`, for number, string and date bounds alike:

```sql
SELECT * FROM docs WHERE price BETWEEN 10 AND 100;
SELECT * FROM docs WHERE date BETWEEN '2024-01-01' AND '2024-12-31';
SELECT * FROM products WHERE rating BETWEEN 3.5 AND 5.0;
```

### LIKE (Pattern Matching)

Case-sensitive pattern matching with wildcards:

| Wildcard | Meaning |
|----------|---------|
| `%` | Any sequence of characters (including empty) |
| `_` | Exactly one character (a Unicode character, not a byte: `'caf_'` matches `café`) |

```sql
-- Suffix match
SELECT * FROM docs WHERE title LIKE '%database%'

-- Prefix match
SELECT * FROM docs WHERE name LIKE 'vec%'

-- Single character wildcard
SELECT * FROM docs WHERE code LIKE 'v_les'

-- Combined with other filters
SELECT * FROM docs WHERE name LIKE 'John%' AND active = true
```

### ILIKE (Case-Insensitive Pattern Matching)

`ILIKE` works identically to `LIKE` but performs case-insensitive matching.
The same `%` and `_` wildcards apply.

```sql
-- Matches 'Database', 'DATABASE', 'database', etc.
SELECT * FROM docs WHERE title ILIKE '%database%'

-- Case-insensitive prefix match
SELECT * FROM docs WHERE name ILIKE 'vec%'

-- Single-character wildcard (case-insensitive)
SELECT * FROM docs WHERE code ILIKE 'v_les'

-- Combined with other filters
SELECT * FROM docs
WHERE category ILIKE '%science%' AND price > 50
LIMIT 20
```

| Operator | Case-Sensitive | Example Match for `'hello'` |
|----------|---------------|------------------------------|
| `LIKE` | Yes | `LIKE 'hello'` matches `hello` only |
| `ILIKE` | No | `ILIKE 'hello'` matches `Hello`, `HELLO`, `hello` |

Unicode behavior: case folding follows Rust's default Unicode lowercase rules.
Characters without a defined case mapping (e.g., CJK ideographs) are compared as-is.

### IS NULL / IS NOT NULL

Test for null values:

```sql
SELECT * FROM docs WHERE category IS NULL;
SELECT * FROM docs WHERE category IS NOT NULL;
SELECT * FROM users WHERE email IS NOT NULL AND verified = true;
```

### CONTAINS (Array Filter, v3.7+)

Test whether an array field contains specific values. Three modes are supported:

| Syntax | Description |
|--------|-------------|
| `column CONTAINS value` | Array contains the single value |
| `column CONTAINS ANY (v1, v2, ...)` | Array contains at least one of the values |
| `column CONTAINS ALL (v1, v2, ...)` | Array contains every listed value |

```sql
-- Single value containment
SELECT * FROM hotels WHERE amenities CONTAINS 'pool' LIMIT 10

-- At least one match (OR semantics)
SELECT * FROM hotels WHERE amenities CONTAINS ANY ('spa', 'bar') LIMIT 10

-- All values must be present (AND semantics)
SELECT * FROM hotels WHERE amenities CONTAINS ALL ('pool', 'gym') LIMIT 10

-- Combined with scalar filters
SELECT * FROM hotels
WHERE amenities CONTAINS 'pool' AND rating > 4.5
LIMIT 10

-- Combined with vector search
SELECT * FROM hotels
WHERE amenities CONTAINS 'spa' OR vector NEAR $v
LIMIT 10

-- Integer arrays
SELECT * FROM items WHERE scores CONTAINS 10 LIMIT 10

-- NOT negation
SELECT * FROM hotels WHERE NOT (amenities CONTAINS 'pool') LIMIT 10

-- Multiple array fields
SELECT * FROM hotels
WHERE amenities CONTAINS 'gym' AND tags CONTAINS 'luxury'
LIMIT 10
```

Behavior on edge cases:
- Empty array (`[]`): CONTAINS returns no match
- Null/missing field: row excluded from results
- Non-array field: CONTAINS returns no match (use `LIKE` for substring matching)
- Non-existent field: returns empty result set

### Full-Text Search (MATCH)

The `MATCH` operator performs BM25 full-text search against the collection's
text index.

**MATCH alone** -- returns BM25 text search results ranked by text relevance:

```sql
SELECT * FROM docs WHERE content MATCH 'vector database' LIMIT 10
```

Every row a SELECT reads can match: a metadata collection's rows and a
graph's nodes without an embedding included, read with an empty `vector`.
Every write keeps the text index in step with the payload it stores — a
graph's node-payload write (`INSERT NODE`, an `INSERT` without `vector`) as
much as a vector upsert — so a payload rewritten by either matches its new
text and no longer its old one.

**MATCH + metadata conditions** -- the `MATCH` ranks the rows by BM25 and
the rest of the WHERE, AND-ed with it, admits them: the result is the best
`LIMIT` rows that hold both, however far below the best of the collection a
matching row ranks.

```sql
SELECT * FROM docs WHERE content MATCH 'database' AND category = 'tech' LIMIT 10
```

**What a MATCH selects.** A `MATCH` holds for a row when the row is a BM25
hit for its query: the text index holds a document for the row with at
least one of the query's terms, tokenized as `text_search` tokenizes them
(case-folded words, so `MATCH 'apple'` holds for "Apple pie" and not for
"pineapple juice"). The leaf means that wherever the WHERE is evaluated —
the text search, a graph predicate's post-filter, a scan, an aggregate
(`COUNT(*)` with a `MATCH` counts the rows the SELECT returns), a JOIN's
filters, a MATCH statement's WHERE (`d.content MATCH 'x'` tests the node
`d` binds). The hit set is computed once per query (`velesql::text_match`).
It is true or false, never unknown: a joined row whose side is absent (an
outer JOIN's unmatched row) is no hit, so `NOT (d.content MATCH 'x')` keeps
it. A graph predicate of a JOIN's WHERE follows the same rule.

**Which MATCH ranks.** The one `MATCH` the WHERE AND-requires (reached from
its root through `AND` and groups) ranks a SELECT: alone, by BM25, returning
only hits; beside one dense `NEAR`, as the text branch of a hybrid search (a
boost, below). Every other `MATCH` — under `OR` or `NOT`, beside a
`similarity()` threshold, or in an aggregate without a `NEAR` — is a test of
membership in its hit set, and the rows come in the order of whatever ranks
them:

```sql
SELECT * FROM docs WHERE content MATCH 'apple' OR category = 'tech' LIMIT 10
```

```sql
SELECT * FROM docs WHERE similarity(vector, $v) > 0.8 AND NOT (content MATCH 'draft')
```

```sql
SELECT category, COUNT(*) FROM docs WHERE content MATCH 'apple' GROUP BY category
```

Refused with `VELES-010` (core and the WASM executor alike,
`velesql::validate_vector_predicates`): a second AND-required `MATCH` where
one would rank (a query runs one text search: combine the terms), and an
AND-required `MATCH` beside a `SPARSE_NEAR`, a `NEAR_FUSED`, or a `NEAR`
with a `similarity()` threshold — rankings no executor fuses with text. A
`MATCH` on a relationship alias of a MATCH statement is refused too (an edge
has no indexed text), and so is a `SPARSE_NEAR` under `NOT`, which used to
run without its negation. In a JOIN, a `MATCH` on a joined table's column
tests that table's hits for the joined row. The WASM executor has no text
index and refuses every `MATCH`.

**MATCH + NEAR (hybrid search)** -- triggers Reciprocal Rank Fusion (RRF)
between vector similarity and BM25 text relevance. In this mode, `MATCH` acts
as a **score boost, not a strict filter**. Results that do not contain the
keyword may still appear with lower fused scores:

```sql
-- Hybrid: vector similarity fused with BM25 text relevance via RRF
SELECT * FROM docs WHERE vector NEAR $v AND content MATCH 'database' LIMIT 10
```

**Multi-condition hybrid search**:

```sql
SELECT * FROM docs
WHERE vector NEAR $v AND title MATCH 'vector database' AND category = 'tech'
LIMIT 10
```

> **Known Limitations (v1.9.0)**:
> - **Column parameter ignored**: The column name (e.g., `content`) is parsed but
>   the execution engine searches all indexed text fields regardless.

> **Tip**: For strict text filtering (exclude results that do not contain a keyword),
> use `CONTAINS_TEXT` instead of `MATCH`. See the CONTAINS_TEXT section below.

#### What is searchable

A point is searchable exactly when its **current** payload yields indexable
text. Upserting it with a payload that no longer carries any takes it out of
the text index, so `MATCH` never returns a point over a term its payload has
since lost — the same rule that governs `_labels` and the secondary indexes.
Re-upserting with *different* text replaces the old terms rather than adding
to them.

A point that has never carried text is not written to the index at all, so a
bulk load of vectors without text costs nothing here.

### Strict Text Filter (CONTAINS_TEXT, v3.8+)

The `CONTAINS_TEXT` operator performs case-sensitive substring matching on a
string payload field. Unlike `MATCH` (which boosts via RRF), `CONTAINS_TEXT`
is a **strict filter**: any result whose target field does not contain the
specified substring is excluded from the result set.

```text
column CONTAINS_TEXT 'substring'
```

The keyword is case-insensitive (`contains_text`, `Contains_Text`, `CONTAINS_TEXT`
are all valid). The substring match itself is case-sensitive.

**Standalone metadata filter** — returns all documents where the field contains
the substring:

```sql
SELECT * FROM docs WHERE content CONTAINS_TEXT 'rust' LIMIT 10
```

**With vector search (hybrid strict filter)** — applies as a post-filter on
vector search results, guaranteeing every returned result contains the substring:

```sql
-- Every result is guaranteed to contain 'database' in the content field
SELECT * FROM docs
WHERE vector NEAR $v AND content CONTAINS_TEXT 'database'
LIMIT 10
```

**Combined with MATCH (boost + strict filter)** — `MATCH` provides RRF score
boosting while `CONTAINS_TEXT` enforces strict inclusion:

```sql
-- MATCH boosts results mentioning 'database' via RRF
-- CONTAINS_TEXT guarantees every result actually contains 'database'
SELECT * FROM docs
WHERE vector NEAR $v
  AND content MATCH 'database'
  AND content CONTAINS_TEXT 'database'
LIMIT 10
```

**Combined with other filters**:

```sql
SELECT * FROM docs
WHERE content CONTAINS_TEXT 'rust' AND category = 'tech'
LIMIT 10
```

#### MATCH vs CONTAINS_TEXT

| Feature | `MATCH` | `CONTAINS_TEXT` |
|---------|---------|-----------------|
| Purpose | BM25 text search / RRF boost | Strict substring filter |
| With NEAR | Boosts score via RRF fusion | Excludes non-matching results |
| Non-matching results | May still appear (lower score) | Always excluded |
| Matching | BM25 tokenized relevance | Case-sensitive `str::contains()` |
| Best for | "Rank by text relevance" | "Must contain this text" |

#### Edge Cases

| Scenario | Behavior |
|----------|----------|
| `CONTAINS_TEXT ''` (empty string) | Matches all string fields (every string contains `""`) |
| Missing payload field | Returns `false` (row excluded) |
| Non-string field (e.g., integer) | Returns `false` (row excluded) |
| All results filtered out | Empty result set, no error |
| Unicode text | Supported (case-sensitive byte-level matching) |

### Vector Search (NEAR)

Use `NEAR` for approximate nearest neighbor search on dense vectors:

```sql
-- With parameter placeholder
SELECT * FROM docs WHERE vector NEAR $v LIMIT 10

-- With literal vector
SELECT * FROM docs WHERE vector NEAR [0.1, 0.2, 0.3, 0.4] LIMIT 5

-- With metadata filter
SELECT * FROM docs
WHERE vector NEAR $v AND category = 'tech' AND price > 50
LIMIT 10

-- With similarity score projection and ordering
SELECT id, title, similarity() AS score
FROM docs WHERE vector NEAR $query
ORDER BY similarity() DESC
LIMIT 5

-- With search quality tuning
SELECT * FROM docs WHERE vector NEAR $v LIMIT 10
WITH (mode = 'accurate', ef_search = 256)
```

**`NEAR` under `OR`.** `NEAR` ranks rows; as a boolean it is TRUE for every
row it ranks. A disjunction with a `NEAR` side is therefore TRUE, and the rest
of the `WHERE` is read with the `NEAR` leaf as TRUE:

```sql
-- Same rows, same order, same scores as `WHERE vector NEAR $v LIMIT 5`
SELECT * FROM docs WHERE vector NEAR $v OR category = 'other' LIMIT 5

-- `(TRUE OR ...) AND year >= 2021`: the NEAR ranking, filtered by year
SELECT * FROM docs
WHERE (vector NEAR $v OR category = 'other') AND year >= 2021
LIMIT 5
```

Every row carries its `NEAR` score. This differs from a `similarity()`
threshold under `OR`, which is a real predicate: `similarity(...) > 0.8 OR
category = 'other'` returns the rows either side holds for, each scored by its
real similarity and ranked by it (see `similarity()` semantics below).

**One `NEAR` per statement, never negated.** A statement has one ranking, so
a `WHERE` holds at most one `vector NEAR`, and never under `NOT`. Both shapes
are refused at validation with `V023` (`UnrankableNear`), before any row is
read, by `EXPLAIN` as by the statement itself, in core and in the browser
engine alike:

```velesql-error
-- V023: a second NEAR. Several query vectors are one fused predicate
-- (RRF unless it names another strategy): WHERE vector NEAR_FUSED [$a, $b]
SELECT * FROM docs WHERE vector NEAR $a AND vector NEAR $b LIMIT 5

-- V023: a ranking has no truth value to negate. Negate the conditions
-- beside it, or bound the score: NOT similarity(vector, $v) > 0.8
SELECT * FROM docs WHERE NOT (vector NEAR $v) LIMIT 5
```

Two `NEAR` joined by `OR` keep the code they always had, `V001`, with the
same `NEAR_FUSED` hint. A `NEAR` beside a `similarity()` threshold is not a
second ranking and stays valid: the `NEAR` ranks, the threshold filters.

### Sparse Vector Search (SPARSE_NEAR, v2.2+)

Use `SPARSE_NEAR` for sparse vector similarity search (SPLADE, BM42, or custom
sparse embeddings).

```sql
-- With parameter placeholder
SELECT * FROM docs WHERE vector SPARSE_NEAR $sv LIMIT 10

-- With inline sparse vector literal (dimension_index: weight)
SELECT * FROM docs
WHERE vector SPARSE_NEAR {0: 0.9, 14: 0.7, 256: 0.5, 1024: 0.3}
LIMIT 10

-- With named sparse index
SELECT * FROM docs
WHERE vector SPARSE_NEAR $sparse USING 'bm42_index'
LIMIT 10

-- Combined dense + sparse (hybrid)
SELECT * FROM docs
WHERE vector NEAR $dense AND vector SPARSE_NEAR $sparse
LIMIT 10
```

A query has at most one `SPARSE_NEAR`: it runs a single sparse search, so
a second clause (under `AND` or `OR`) is rejected with a query error rather
than ignored. Run one query per sparse vector and fuse the results.

Sparse vectors use `{index: weight}` format where `index` is a non-negative
integer (dimension) and `weight` is a float value. Scoring uses inner product
with MaxScore DAAT for efficient top-K retrieval.

**The candidate depth of a ranked page.** A ranked read whose page depends
on the candidates it takes — a fusion, a rescored pool, a condition judged
on the ranked rows — takes them at one depth: the rows its page reads down
to (`OFFSET + LIMIT`), at least 100 (the candidate floor), times the path's
oversampling:

| Path | Oversampling |
|---|---|
| Each branch of a dense + sparse hybrid, or of a `NEAR` with a text `MATCH`, under any `USING FUSION` | 2 |
| Each branch of a `NEAR` with a text `MATCH`, restricted to a graph `MATCH`'s anchors (at most 10 000, or twice `OFFSET + LIMIT` when that is more) | 10 |
| Each branch of a `NEAR_FUSED` | 5 |
| The pool of a product-quantized `NEAR` | the collection's `oversampling` |
| The pool of a `NEAR` under `WITH (rerank = true)` | 4 |
| The rows a graph `MATCH` under `OR` or `NOT` is judged on (at most 10 000; a plain `NEAR` they leave short of `LIMIT` reads deeper) | 10 |

Every page of such a read whose `OFFSET + LIMIT` is at most 100 ranks the
same candidates, a score tie by ascending id, so it is a window of one
ranking: `LIMIT 5 OFFSET 5` returns rows 5 to 9 of `LIMIT 10` and of
`LIMIT 40`. A deeper page ranks the candidates of its own depth.

A read that scores every row it can return is a window of one ranking at any
depth: a `NEAR` whose filter a secondary index answers with at most 1 % of
the collection, a `NEAR` under `WITH (mode = 'perfect')`, and a `SPARSE_NEAR`
that is not fused.

**Every other `NEAR` is approximate, and its pages are not windows of one
ranking**: a plain one, one with any other metadata filter (`WITH (rerank =
true)` included), one with a `similarity()` threshold, one within the anchors
of a graph `MATCH`. Its walk of the graph is as wide as its page is deep, with
no floor: 100 candidates for every page would slow every small search. Each
row it returns carries its own vector's score, and the rows are in the order of
those scores, ties by ascending id. But a longer page can find a row, nearer
than some it returns, that a shorter page missed: `LIMIT 5` is then not the
head of `LIMIT 40`, and a row can appear on two `OFFSET` pages or on none.
Read the depth you need with one `LIMIT`, or page under one of the options
above.

### Multi-Vector Fusion (NEAR_FUSED, v2.2+)

`NEAR_FUSED` combines multiple embedding vectors into a single similarity search
using a fusion strategy (multi-modal or ensemble search). It is executed by
routing to the engine's multi-vector fusion (`multi_query_search`): each query
vector runs its own search and the rankings are fused. `USING FUSION 'rrf'`
(default, `k=60`), `'average'`, and `'maximum'` are honored; `'weighted'` and
`'rsf'` are rejected at validation (see the strategy table below). An optional
`AND <metadata>` predicate is applied as a pre-fusion filter, and an
`AND MATCH (...)` graph predicate on the fused rows, before `LIMIT`.

`NEAR_FUSED` must be the **only vector predicate** in the `WHERE`: combining it
with `OR`/`NOT`, or with another `NEAR` / `similarity()` / `SPARSE_NEAR`, is
rejected (it can only be `AND`-ed with metadata filters and graph
predicates).

```sql
-- Two-vector fusion with RRF
SELECT * FROM products
WHERE vector NEAR_FUSED [$text_emb, $image_emb]
USING FUSION 'rrf' (k=60)
LIMIT 20

-- Three-vector ensemble
SELECT * FROM docs
WHERE vector NEAR_FUSED [$query_v1, $query_v2, $query_v3]
USING FUSION 'maximum'
LIMIT 10

-- Without explicit fusion (defaults to RRF)
SELECT * FROM docs
WHERE vector NEAR_FUSED [$v1, $v2]
LIMIT 5
```

The vector array `[$v1, $v2, ...]` accepts parameters (`$name`) or vector
literals (`[0.1, 0.2, ...]`).

| Strategy | Best For | Parameters |
|----------|----------|------------|
| `rrf` | General-purpose ensemble (default) | `k` (default: 60) |
| `average` | Balanced score blending | (none) |
| `maximum` | Conservative high-precision | (none) |

Only `rrf`, `average`, and `maximum` are honored. `rsf` and `weighted` are
**rejected at validation** with `V012` — per-branch dense/sparse weights are
ill-defined over N homogeneous query vectors. A strategy name outside these
five is not rejected on `NEAR_FUSED` (unlike the query-level
`USING FUSION(strategy = ...)`, whose parser refuses it): it runs as `rrf`.

### Similarity Function (v1.3+)

The `similarity()` function enables threshold-based vector filtering -- filter
results by similarity score rather than just finding nearest neighbors.

#### Syntax

```text
similarity(field, vector_expr) <operator> threshold
```

| Parameter | Description |
|-----------|-------------|
| `field` | `vector` for the point's own vector, or the payload field holding a named vector (e.g. `embedding`) |
| `vector_expr` | A parameter (`$v`) or literal vector (`[0.1, 0.2, ...]`) |
| `operator` | Comparison: `>`, `>=`, `<`, `<=`, `=`, `!=` |
| `threshold` | The metric's score: a similarity (cosine, dot) or a distance (euclidean, hamming) |

#### Semantics

One definition serves every engine (`velesql::similarity_holds`, core and
WASM):

- **Direction.** `>` means *more similar than*. Under a distance metric that
  is *closer than*: `similarity(vector, $v) > 1.5` keeps the points at a
  distance below 1.5.
- **Equality** `=` / `!=` allows a tolerance of `0.001`
  (`velesql::SIMILARITY_EQ_TOLERANCE`); scores compare in `f64`.
- **Named vectors.** `similarity(embedding, $v)` scores the numeric array the
  payload holds under `embedding`. A point with no such array, or one of
  another dimension, cannot be scored: the predicate is UNKNOWN for it (see
  three-valued logic above), so neither `similarity(...) > t` nor its `NOT`
  keeps it.
- **Several thresholds.** Under `AND` each `similarity()` filters with its
  own field and query vector. Several under one `OR` are refused (V001): that
  would be a union of vector searches.
- **Score.** Without a `NEAR`, a row carries its similarity to the first
  `similarity()` of the `WHERE`, and rows come back most similar first; a row
  that leaf cannot score (one that passed through an `OR`) comes after them
  with the metadata score `1.0`. With a `NEAR`, the `NEAR` ranks the rows and
  gives their score; the threshold only filters.
- **Completeness.** A threshold filters the whole collection: `LIMIT n`
  returns the `n` best rows the `WHERE` holds for, however selective its other
  predicates. A threshold of the form `similarity(vector, $v) > t` (or `>=`),
  or any threshold beside a `NEAR`, is served by the vector index, searched
  until it has `n` passing rows or no closer point remains. Every other shape —
  a negated threshold, one under `OR`, one on a named vector, `<` / `<=` /
  `=` / `!=` — is an exhaustive scan, refused above 5 000 000 vectors.

#### Examples

```sql
-- Find documents with similarity > 0.8
SELECT * FROM docs WHERE similarity(vector, $query) > 0.8

-- High precision filtering (>= 0.9)
SELECT * FROM docs WHERE similarity(embedding, $v) >= 0.9 LIMIT 10

-- Exclude very similar documents (deduplication)
SELECT * FROM docs WHERE similarity(vector, $ref) < 0.95

-- Combined with metadata filters
SELECT * FROM docs
WHERE similarity(vector, $q) > 0.7 AND category = 'technology'
LIMIT 20
```

#### NEAR vs similarity()

| Feature | `NEAR` | `similarity()` |
|---------|--------|----------------|
| Purpose | Find K nearest neighbors | Filter by score threshold |
| Returns | Top-K results | All matching results |
| Control | `LIMIT N` | Threshold value |
| Best for | "Find similar" | "Filter by quality" |

```sql
-- NEAR: "Give me 10 most similar docs"
SELECT * FROM docs WHERE vector NEAR $v LIMIT 10

-- similarity(): "Give me docs with similarity > 0.8"
SELECT * FROM docs WHERE similarity(vector, $v) > 0.8
```

### Temporal Functions (v2.1+)

VelesQL supports temporal expressions for date/time filtering using `NOW()`
and `INTERVAL`. These are the only temporal functions: there is no date
extraction or truncation (`DATE()`, `EXTRACT()`, `DATE_TRUNC()` are parse
errors), so group by a day or month field stored in the payload instead.

#### NOW() Function

Returns the current Unix timestamp (seconds since epoch):

```sql
SELECT * FROM events WHERE timestamp > NOW();
SELECT * FROM items WHERE created_at > NOW();
```

#### INTERVAL Expression

Defines a time duration with the syntax `INTERVAL '<magnitude> <unit>'`:

| Unit | Aliases | Interval (seconds) |
|------|---------|---------|
| seconds | s, sec, second | 1 |
| minutes | m, min, minute | 60 |
| hours | h, hour | 3,600 |
| days | d, day | 86,400 |
| weeks | w, week | 604,800 |
| months (30 days) | month | 2,592,000 |

#### Temporal Arithmetic

Combine `NOW()` with `INTERVAL` using `+` or `-`:

```sql
-- Last 7 days
SELECT * FROM logs WHERE created_at > NOW() - INTERVAL '7 days'

-- Last hour
SELECT * FROM events WHERE timestamp > NOW() - INTERVAL '1 hour'

-- Next week (future events)
SELECT * FROM tasks WHERE due_date < NOW() + INTERVAL '7 days'

-- Shorthand units
SELECT * FROM metrics WHERE ts > NOW() - INTERVAL '30 min'

-- Filter items older than 30 days
SELECT * FROM logs WHERE created_at < NOW() - INTERVAL '30 days'
```

#### Common Temporal Patterns

| Use Case | Query |
|----------|-------|
| Last 24 hours | `WHERE ts > NOW() - INTERVAL '24 hours'` |
| This week | `WHERE ts > NOW() - INTERVAL '7 days'` |
| Last month | `WHERE ts > NOW() - INTERVAL '1 month'` |
| Recent activity | `WHERE last_seen > NOW() - INTERVAL '5 minutes'` |

> **Note:** `NOW()` returns a Unix timestamp in seconds (timezone-agnostic).
> Month intervals are approximated as 2,592,000 seconds (30 days).

### Scalar Subqueries (v3.2+)

A scalar subquery in `WHERE`/`HAVING` (or an `INSERT`/`UPDATE` value) is
**executed and substituted as a literal** before the outer query runs
(EPIC-039). It compares against a value computed from another (or the same)
collection, and must return **exactly one row and one column**.

```sql
-- Executes: the subquery resolves to AVG(amount), then the outer filter runs.
SELECT * FROM orders
WHERE amount > (SELECT AVG(amount) FROM orders)
```

A subquery is enclosed in parentheses and contains a full SELECT statement
(with optional WHERE, GROUP BY, HAVING, LIMIT). It runs through the core query
engine, so the same query executes identically on the REST `/query` endpoint and
the CLI REPL (both route through `Database::execute_query`).

**Cardinality contract:**

| Subquery result | Behavior |
|-----------------|----------|
| Exactly one row, one column | resolves to that scalar value |
| **0 rows** | resolves to `NULL` (a comparison against `NULL` is never true, so the outer query returns no matching rows) |
| **> 1 row** | error `VELES-010` (Query): *returned N rows but must return at most one row* |
| **> 1 column** (e.g. `SELECT *`, multiple columns) | error `VELES-010` (Query): *must select exactly one column* |

**Supported forms:**

- Aggregate subqueries — `(SELECT AVG(amount) FROM t)`, `COUNT(*)`, `MIN`/`MAX`/`SUM`.
- Single-column row projection — `(SELECT amount FROM t WHERE id = 1)`.
- `WHERE`, `HAVING`, `BETWEEN`, `IN (...)`, `CONTAINS (...)` value positions.
- `INSERT ... VALUES (..., (SELECT MAX(x) FROM t))` and `UPDATE ... SET c = (SELECT ...)`.
- **`UPDATE ... WHERE` and `DELETE ... WHERE`** predicates — the subquery is
  resolved to a literal *before* the mutation runs, so
  `UPDATE t SET flagged = true WHERE amount > (SELECT AVG(amount) FROM t)` updates
  exactly the matching rows, and `DELETE FROM t WHERE id = (SELECT … )` deletes
  the resolved id (`DELETE … WHERE id` still requires the resolved value to be an
  integer).
- A subquery whose **inner `WHERE` filters on a payload path** — e.g.
  `(SELECT AVG(price) FROM t WHERE meta.cat = 5)` — is a plain payload filter on
  the subquery's own collection, **not** a correlation, so it executes normally.
- Nesting up to 8 levels deep (a deeper nest errors with `VELES-010`).

**Not supported:** set-membership subqueries — `id IN (SELECT doc_id FROM t)`
and `EXISTS (...)` — are not in the grammar and fail to parse. A subquery inside
an `IN (...)` list is a scalar like any other: `id IN ((SELECT MAX(id) FROM t))`.

**Not yet supported (rejected at validation with `V010`):**

- **Correlated subqueries** — a subquery whose inner `WHERE` references one of the
  *outer* query's tables/aliases (e.g. with the outer query `... FROM orders ...`,
  the inner `(SELECT AVG(x) FROM s WHERE orders.id = 5)`). A dotted reference is
  only correlated when its prefix names an outer table/alias; a payload path such
  as `meta.cat` is not. Rewrite without the outer reference.
- **A subquery in a graph clause** — a `MATCH` `WHERE` or node property, a
  graph `MATCH` predicate in a `WHERE`, `SELECT EDGES`' `WHERE`. The graph
  engine runs no subquery: it used to compare the unresolved subquery with
  nothing (`=` never held, `!=` always did) without reading the collection it
  names. Run the subquery as its own `SELECT` and pass its value as a
  parameter.

> **Surface note.** Scalar subqueries are resolved in `velesdb-core`, so the
> REST `/query` endpoint and the CLI REPL support them. **WASM** uses a separate
> executor that does not yet resolve subqueries and still rejects them.

### Graph Match Predicate in WHERE

Embed a graph pattern inside a WHERE clause using the `MATCH` keyword:

```sql
SELECT * FROM docs
WHERE category = 'tech' AND MATCH (d:Doc)-[:REL]->(x)
LIMIT 10
```

This filters rows that participate in the specified graph pattern, combined with
any other scalar conditions.

**Anchor rule (V011) — explicit and implicit.** The first node of the pattern
(the *anchor*) must carry an alias. The pattern binds to the FROM rows:

- **Explicitly** — when the anchor alias is the name of the FROM side: its
  alias or, without one, its table.
- **Implicitly** — when **no** alias in the pattern matches a declared alias,
  the leftmost node binds to the FROM rows. Three guards apply:
  - **G1**: if a pattern alias *does* match a declared alias, the anchor must
    be the FROM alias (catches inverted pattern directions);
  - **G2**: the implicit anchor alias must not appear in another `MATCH`
    predicate of the same WHERE clause — chain into a single pattern instead,
    e.g. `MATCH (m)-[:R]->(f)-[:S]->(g)`;
  - **G3**: the anchor node must not carry a `@collection` override (it would
    resolve outside the FROM collection).
- When neither `FROM` nor a `JOIN` declares an alias, any anchor alias that
  does not name a joined table is accepted.

**Never on a joined side (V011).** A predicate walks the graph of the FROM
collection, so an anchor that names a joined side — its alias or, without one,
its table, in a self-join too — is refused. Anchor the pattern on the FROM
side, or put the joined collection in the FROM. After the anchor, a node may
carry a joined side's name: it is a node of the pattern, not that side's row.

`NOT MATCH` applies the same rule uniformly (exact dual of the positive case).

**No `@collection` in a predicate (V011).** A predicate tests the FROM
collection's own graph; it reads no other collection, so a `@collection`
annotation on any of its nodes is refused rather than ignored. Read an
annotated collection's properties with a standalone `MATCH` statement.

> **Note.** Implicit binding is *not* Cypher's existential MATCH semantics:
> the leftmost node always binds to the candidate row. `MATCH (ctx)-[:R]->(f)`
> keeps the rows that have an outgoing `R` edge — it does not test whether the
> pattern exists *anywhere* in the graph.

Violations are rejected at validation time with error code `V011`
(`MATCH predicate must be anchored on the FROM collection`):

```sql
-- OK: anchor 'd' matches the FROM alias (explicit)
SELECT * FROM docs AS d
WHERE category = 'tech' AND MATCH (d)-[:REL]->(x)
LIMIT 10

-- OK: no pattern alias matches 'd' — 'ctx' binds implicitly to the docs rows
SELECT * FROM docs AS d
WHERE category = 'tech' AND MATCH (ctx)-[:REL]->(x)
LIMIT 10
```

```velesql-error
-- Rejected with V011 (G1): the FROM alias 'd' is in a non-anchor position;
-- anchor the pattern on it instead, e.g. MATCH (d)-[:REL]->(w)
SELECT * FROM docs AS d
WHERE category = 'tech' AND MATCH (w)-[:REL]->(d)
LIMIT 10
```

```velesql-error
-- Rejected with V011: 'o' names a joined side; anchor the pattern on 'd'
SELECT * FROM docs AS d JOIN owners AS o ON d.owner_id = o.id
WHERE MATCH (o)-[:REL]->(x)
LIMIT 10
```

**Execution note (GraphFirst anchored fetch).** When every `MATCH (...)`
predicate is AND-required by the WHERE clause (not wrapped in `OR`/`NOT`),
the engine evaluates the graph patterns FIRST and fetches *within* their
anchor sets — retrieval is then **exhaustive**: a matching row is returned no
matter how it ranks globally. This covers `vector NEAR` (anchor sets up to
10 000 ids are scored exactly; larger ones go through the bitmap-filtered
HNSW path, or judge what the unrestricted search finds when one of their ids is
above 4294967295, which a bitmap cannot hold), metadata-only fetches (the anchors are hydrated directly),
sparse-only fetches (anchors feed the sparse index's per-id filter), and
exhaustive `similarity()` scans (restricted to the anchors).

A dense `NEAR` fused with a text `MATCH` takes it too: both hybrid
branches rank only the anchors the WHERE's metadata conditions match, the
text branch exhaustively, the vector branch as the anchored `NEAR` above.

**Execution note (a graph predicate under `OR`/`NOT` beside a `NEAR`).** The
search judges each row it finds by the whole `WHERE` and reads deeper until
the page is full or every row is read, as for a metadata filter: it returns
`LIMIT` rows, or every row the `WHERE` holds for when fewer do. A pattern few
rows satisfy reads the payload of every row; make the pattern required, or add
an indexed condition, to read fewer.

**Execution note (over-fetch window, residual shapes).** The other query
shapes that cannot use the anchored fetch keep the windowed execution: a
graph predicate beside a `similarity()` threshold cascade, a text `MATCH`
without a `NEAR`, or hybrid dense+sparse fusion, and one under `OR`/`NOT`
beside a `NEAR` with a text `MATCH`. There, a ranked fetch
retrieves up to ten times the larger of `OFFSET + LIMIT` and 100 candidates
(at most 10 000, or `OFFSET + LIMIT` when that is more) and keeps those that
satisfy the pattern (rows ranked beyond the window are not returned —
increase `LIMIT` past 100 to widen it); unranked shapes scan up to 100 000
candidates by ascending id.

### Vector Search with Filters

Combine vector search with any number of metadata filters:

```sql
SELECT * FROM docs
WHERE vector NEAR $v
  AND category = 'tech'
  AND price > 50
  AND status IS NOT NULL
  AND tags IN ('ai', 'ml')
LIMIT 10
```

A filtered `NEAR` returns `min(LIMIT, matches)` rows, whatever the filter's
selectivity and whatever `WITH` option it carries. The selectivity estimate
sizes the first ask of the index only. While the answer is short of `LIMIT`,
each further ask is sized by the pass rate the last answer measured, and the
read switches to an exact **filter-first scan** as soon as that ask would cost
more than the scan (or after a bounded number of asks):

- **Trigger**: a filter passing fewer rows than the index answers find — a
  rare value, or one passing nothing.
- **Cost**: the scan reads only what the read can match. With an index on the
  filtered field the filter is a bitmap, and the scan scores its members alone.
  Without one, it reads the payload of every live row and scores the rows the
  filter passes. A filter passing nothing pays that read before it answers
  with no rows.
- **Remedy**: a secondary index on the filtered field (`CREATE INDEX`).
- `EXPLAIN ANALYZE` reports the scan as the executed filter strategy
  `filter-first (exact scan of the rows the filter passes)`.

The design and its prior art:
[`docs/decisions/filtered-near-returns-every-match.md`](decisions/filtered-near-returns-every-match.md).

---

## GROUP BY Clause (v2.0+)

Group results by one or more columns and apply aggregate functions. The SELECT
may name none, over a table or a JOIN: `SELECT category FROM products GROUP BY
category` answers one row per group.

```sql
-- Count by category
SELECT category, COUNT(*) FROM products GROUP BY category

-- Multiple aggregates
SELECT category, COUNT(*), AVG(price), MAX(rating)
FROM products
GROUP BY category

-- Nested payload fields
SELECT payload.author, payload.metadata.language, COUNT(*)
FROM articles
GROUP BY payload.author, payload.metadata.language

-- With vector similarity threshold
SELECT category, COUNT(*)
FROM documents
WHERE similarity(embedding, $query) > 0.6
GROUP BY category
ORDER BY COUNT(*) DESC
LIMIT 10
```

### Vector-Search GROUP BY (Parent-Document Retrieval, v3.7+)

When combined with a vector NEAR search, GROUP BY enables parent-document
retrieval from chunked collections. This groups search results by a parent
field and aggregates similarity scores across chunks.

Use `MAX(score)` for ColBERT-style MaxSim (max score across chunks),
`AVG(score)` for mean similarity, and `FIRST(column)` to surface the
excerpt from the highest-scoring chunk.

```sql
-- Parent-document retrieval with MAX_SIM scoring
SELECT parent_id, MAX(score) AS relevance, FIRST(text) AS excerpt
FROM chunks
WHERE vector NEAR $embedding
GROUP BY parent_id
ORDER BY relevance DESC
LIMIT 20

-- AVG_SIM scoring (mean across chunks)
SELECT document_id, AVG(score) AS avg_sim
FROM paragraphs
WHERE vector NEAR $query
GROUP BY document_id
ORDER BY avg_sim DESC
LIMIT 10

-- Combined with metadata filter
SELECT parent_id, MAX(score) AS relevance, FIRST(text) AS excerpt
FROM chunks
WHERE vector NEAR $v AND category = 'science'
GROUP BY parent_id
ORDER BY relevance DESC
LIMIT 10
```

| Function | Description | Requires |
|----------|-------------|----------|
| `MAX(score)` | Maximum similarity score across chunks in group | `NEAR` + `GROUP BY` |
| `AVG(score)` | Mean similarity score across chunks in group | `NEAR` + `GROUP BY` |
| `FIRST(col)` | Value of `col` from the highest-scoring chunk | `GROUP BY` |

Behavior:
- Every aggregate (`COUNT`, `SUM`, `AVG`, `MIN`, `MAX`, `FIRST`) is computed
  per group, and `HAVING` filters the groups
- Each group is returned as a search result: its best (most similar)
  chunk's id — the smallest id among equally similar chunks — the group
  score — that chunk's score, or the mean when the SELECT asks
  for `AVG(score)` and not `MAX(score)` — and the group row as payload
- Without ORDER BY, groups come best score first, ties by id; without LIMIT,
  the SELECT default of 10 applies, as for any search
- Chunks missing the GROUP BY field form the `NULL` group
- `FIRST(col)` returns `null` if the best chunk lacks the specified column
- Multiple `FIRST` projections all come from the same highest-scoring chunk
- `FIRST(*)` is not supported (parse error)
- `MAX(score)` / `AVG(score)` without `NEAR` returns an error
- `FIRST(col)` without `GROUP BY` returns an error

---

## HAVING Clause (v2.0+)

Filter groups after aggregation. HAVING conditions compare aggregate functions
against numbers, combined with `AND`/`OR`. As in SQL, `AND` binds tighter
than `OR`: `HAVING COUNT(*) = 2 OR COUNT(*) > 0 AND SUM(x) > 5` keeps a group
of two whatever its sum. HAVING requires `GROUP BY`, and each threshold must
be a number (a literal, a parameter bound to one, or a scalar subquery
returning one) or `NULL`: validation refuses anything else with `V018`, and
a parameter or subquery whose value is neither fails the query with `V018`
too. A `NULL` threshold — `= NULL`, a parameter bound to `null`, a subquery
returning no row — is SQL's UNKNOWN and matches no group. HAVING may test any aggregate, listed in SELECT or
not; `COUNT(col)` over a column no row of the group holds is `0`.
`FIRST(col)` reads the group's best row, as it does in SELECT; a value that
is not a number matches no threshold.

```sql
-- Single condition
SELECT category, COUNT(*) FROM docs
GROUP BY category
HAVING COUNT(*) > 10

-- Multiple conditions
SELECT category, COUNT(*) FROM items
GROUP BY category
HAVING COUNT(*) > 10 AND AVG(price) < 100

-- OR logic
SELECT region, SUM(amount) FROM sales
GROUP BY region
HAVING SUM(amount) > 1000 OR COUNT(*) > 50

-- Full pipeline: GROUP BY + HAVING + ORDER BY
SELECT category, COUNT(*) AS total, AVG(price) AS avg_price
FROM products
GROUP BY category
HAVING COUNT(*) > 5
ORDER BY AVG(price) DESC
```

---

## Window Functions (v1.13.0+)

Window functions compute a value for each row based on a "window" of related rows,
without collapsing the result set the way `GROUP BY` does. VelesDB supports
three ranking functions over a `PARTITION BY` / `ORDER BY` window.

### Syntax

```text
<function>() OVER ([PARTITION BY <expr> [, <expr> ...]] [ORDER BY <expr> [ASC|DESC] [, <expr> ...]])
```

Place the window call in the SELECT list, optionally with an alias.

### Supported Functions

| Function | Description |
|----------|-------------|
| `ROW_NUMBER()` | Sequential position within the window (1, 2, 3, ...). Ties are broken by input order. |
| `RANK()` | Rank with gaps after ties. Tied rows share a rank; the next distinct row skips ahead (e.g. 1, 2, 2, 4). |
| `DENSE_RANK()` | Rank without gaps (e.g. 1, 2, 2, 3). |

All three functions take no arguments; the `OVER (...)` clause is mandatory.

### Semantics

- **`PARTITION BY`** (optional) groups rows into independent windows. Each
  partition restarts the row counter / rank at 1.
- **`ORDER BY`** (optional inside `OVER`) defines the ordering within each
  partition. Without an `ORDER BY`, ranks are assigned in the order rows
  arrive at the evaluator — deterministic for a given input but not
  meaningful. Inside `OVER`, `similarity() DESC` assigns the best score
  rank 1. Dense scores follow the vector metric (the smallest Euclidean or
  Hamming distance). BM25, sparse dot products, RRF and mixed-branch
  relevance scores rank highest first. A `NEAR_FUSED` average or maximum
  of homogeneous distances retains distance units and ranks lowest first.
  An outer join retains the base search's score convention. In a native
  metadata scan a matched base row scores 1, and a row supplied solely by
  the right side scores 0, in core and in the WASM executor alike
  (`join_cases` J019, J020).
  Infinities retain their numeric order, signed zeros tie, and NaNs tie
  after all numbers in either direction. The statement's outer
  `ORDER BY similarity()` reads the primary score in the collection
  metric's direction.
- A field named `similarity` can participate in the same window as the score.
  For example, `OVER (ORDER BY similarity ASC, similarity() DESC)` sorts by
  the field first, then uses the search score to break ties. In Rust, a
  `MixedWithTypedWindows` projection represents the field as
  `WindowOrderKey::Field("similarity".into())` and the score as
  `WindowOrderKey::Similarity`. Existing `WindowOrderBy` values keep their
  original meaning, including the score spelling `column: "similarity"`.
  Readers of serialized query ASTs need support for the new projection
  before a writer sends a window that uses the literal field.
- **Stability**: when two rows tie on the `ORDER BY` key, relative input
  order is preserved (stable ordering).

### Evaluation Order

Window functions are evaluated **after** `WHERE`, `GROUP BY`, `HAVING`, and
`DISTINCT`, and **before** the outer `ORDER BY` / `LIMIT` / `OFFSET`.
Each window call pre-captures its inputs and emits one output value per
input row; the outer `ORDER BY` then sees those values as ordinary
projected columns.
For example, `GROUP BY similarity HAVING COUNT(*) > 1` leaves one row
per qualifying group. A projected `RANK() OVER (ORDER BY similarity DESC) AS r`
ranks those groups, and `ORDER BY r LIMIT 1` returns the highest-ranked group.
Ordinary SQL groups have no primary score, so they tie on a window's
`similarity()` key, even when a similarity threshold filtered their inputs.
A vector group retains its search score. A sparse dot product selects
the largest score for `FIRST`. A dense Euclidean search selects the
smallest distance.
With a JOIN, the window ranks the joined rows. A parent with several
matching children can have a different rank on each result row. The native
engine applies its JOIN candidate ceiling even when the outer query asks
for a single row.
Explicitly selected input columns remain available when a window alias
reuses their qualifier.

Grammar: `grammar.pest:window_item`, `grammar.pest:over_clause`.
Evaluator: `crates/velesdb-core/src/velesql/window_evaluator.rs`.

### Examples

```sql
-- Rank products by price within each category
SELECT
  category,
  name,
  price,
  ROW_NUMBER() OVER (PARTITION BY category ORDER BY price DESC) AS rank
FROM products
```

Expected output (shape, not literal rows):

```
category   name             price   rank
tech       laptop-pro       1999    1
tech       laptop-mid       999     2
tech       laptop-entry     499     3
books      encyclopedia     120     1
books      paperback        12      2
```

```sql
-- DENSE_RANK on similarity scores inside each department
SELECT
  payload.department AS dept,
  payload.title,
  similarity() AS score,
  DENSE_RANK() OVER (PARTITION BY payload.department ORDER BY similarity() DESC) AS r
FROM docs
WHERE vector NEAR $query
LIMIT 100
```

```sql
-- Global row numbering, no partition
SELECT
  id,
  payload.title,
  ROW_NUMBER() OVER (ORDER BY payload.created_at DESC) AS seq
FROM posts
LIMIT 50
```

### Limitations

- Framing clauses (`ROWS BETWEEN ... AND ...`, `RANGE`, `GROUPS`) are **not**
  supported. All three functions operate on the full partition.
- Aggregate windows (`SUM() OVER`, `AVG() OVER`, `LAG`, `LEAD`, `NTILE`,
  `PERCENT_RANK`, `CUME_DIST`, `FIRST_VALUE`, `LAST_VALUE`) are **not** yet
  supported.
- A single query may contain multiple window calls, each with its own
  `OVER (...)` clause.

---

## ORDER BY Clause (v2.0+)

Sort results by one or more expressions, each with an optional direction.

### Direction

| Keyword | Description |
|---------|-------------|
| `ASC` | Ascending (default) |
| `DESC` | Descending |

### Basic Sorting

```sql
SELECT * FROM docs ORDER BY created_at DESC;
SELECT * FROM docs ORDER BY category ASC, price DESC;
```

### Value order and NULLs

Every ORDER BY — on rows, `GROUP BY` groups, vector `GROUP BY` results,
`MATCH` results and window functions, in every engine — sorts values the
same way. A `null` or missing value sorts after every other value: **last
under `ASC`, first under `DESC`** (PostgreSQL's default). Other values sort
by type first — booleans, numbers, strings, arrays, objects — then by value
within a type (`false` before `true`, numbers numerically, strings by code
point).

### Order by Similarity

```sql
-- Highest similarity first
SELECT * FROM docs
WHERE vector NEAR $v
ORDER BY similarity() DESC
LIMIT 10

-- Two-argument similarity
SELECT * FROM docs
WHERE similarity(embedding, $query) > 0.5
ORDER BY similarity(embedding, $query) DESC
LIMIT 10

-- Multi-column with similarity
SELECT * FROM docs
WHERE vector NEAR $v
ORDER BY similarity() DESC, created_at DESC
LIMIT 20
```

A row `similarity(<col>, $q)` cannot score — it has no vector on that field
(a graph node without an embedding, a payload without the named vector) or
one of another length — has a null key, sorted as every ORDER BY sorts a
`null`: last under `ASC`, first under `DESC`, whatever the metric, in SELECT
and MATCH alike, in core and WASM. Such a row keeps the score its plan gave
it, without a `vector_score`: no stand-in score is written back.
For computed SELECT similarity scores, a NaN sorts after every numeric
score in either direction. Positive and negative zero tie, and equal
scores use the next sort key, then ascending row id. Rows of a join that
also share the same base id keep their input order across pages.

Like every ORDER BY, it ranks every row the statement admits before
`OFFSET` and `LIMIT` cut them. For `ORDER BY similarity() DESC`, a
`NEAR` can fetch the requested prefix in retrieval order. An index-bounded
`similarity(vector, $v) > t` (or `>=`) threshold and a standalone
`SPARSE_NEAR` can also use a prefix when their scores have the requested
order. An unfiltered native `NEAR` can use secondary keys on this prefix
when retrieval is exhaustive and the entire collection fits below the fetch
ceiling. The engine then reads through the boundary tie before applying the
secondary keys and ascending row id. When the ordered scan ranks an
unfiltered `NEAR` with secondary keys, its score calculation is independent
of the requested page. Sparse hits already break ties by id.

A descending `similarity(vector, $q)` on the same query vector can use the
bounded fetch when retrieval uses the same scoring calculation. An explicit
similarity key and a similarity threshold score each row's vector in the
form the index stores it (unit-norm under Cosine): bit for bit the score a
`NEAR` gives the row, in SELECT and MATCH alike. They scan the admitted
rows when PQ or OPQ codes, cosine or Jaccard rounding, or a device
reduction could change the order. Bare `similarity()` on a
`NEAR` uses the retrieval score. If a native ordered scan admits additional
rows beyond the hits returned by a GPU graph traversal, it scores those
rows on the CPU and keeps the GPU traversal's scores for its returned hits.
The HNSW candidate search remains approximate.
A `NEAR` with a metadata filter returns `LIMIT` rows, or every row the
filter matches when fewer do. When a secondary index names the matching rows
and they are at most 1 % of the collection, every one of them is scored
exactly, with no graph walk. Any other filter judges the candidates of a
graph walk, which reads deeper until the page is full, or scores every row
the filter passes once that costs less; an explicit `ef_search` sets the
quality of that walk, never how many rows come back. A filter few rows match,
on fields no index holds, reads the payload of every row: `CREATE INDEX` on
the field avoids it.
The bounded fetch and its extension for ties stop at `MAX_SELECT_LIMIT`
(100,000): a ranked page whose `OFFSET` plus `LIMIT` reaches past it is
refused with `V024`, never answered short or empty.

**The score of a `NEAR` row.** A row of a `NEAR` carries the score of the
vector the index stores for it: the graph walk finds the candidates, their
stored vectors score them. The score does not depend on how deep the search
reads — the same row and the same query vector give the same score at any
`LIMIT` and `OFFSET`, under every `mode`, with or without a filter, under
one sort key or several. A Cosine index stores each vector normalized, and a
row the engine scores from the collection's own copy — a row written and not
yet indexed, a `NEAR` restricted to few graph anchors, the scan a compound
sort key reads, a filtered `NEAR` run metadata first — is scored in that
same form. The graph's own score — under Cosine and Jaccard a rounded
`1 - distance` that differs from the stored vector's score in its last bits
and ties rows the stored vectors tell apart — is returned in two cases:
under `WITH (rerank = false)`, filtered or not, whatever strategy the
planner picks (a row not yet indexed keeps its stored vector's score), and,
with `rerank` unset, by an index built without exact distances (Rust:
`HnswIndex::new_fast_insert`) when the search walks the graph, through an
index bitmap or not. Such an index returns its stored vectors' scores when
the search reads the rows instead — under `mode = 'perfect'`, on an index
small enough to scan, or on a bitmap scanned row by row — and under
`WITH (rerank = true)`, which rescores the rows it walked on their stored
vectors. Under Euclidean, DotProduct and Hamming the two scores are the
same bits.

On a product-quantized collection a `NEAR` that names none of `mode`,
`ef_search` and `rerank` and is not restricted by an index bitmap —
unfiltered, or filtered after the search — gathers a candidate pool of
`oversampling` times the larger of `OFFSET + LIMIT` and 100 rows (the
candidate floor), and the pool is ranked, cut and paged by one score: the
score of the vector the collection keeps at full precision for each row,
which the row carries, a tie broken by ascending id. Every page whose
`OFFSET + LIMIT` is at most 100 ranks the same pool, so it is a window of
one ranking: no row repeats or goes missing from one such page to the
next. A deeper page is a window of the full-precision ranking of the pool
of its own depth: the search stays approximate, and a deeper pool can
surface a row a shallower one missed. The codes' own scores are never
returned. Every other read of such a collection — a
`NEAR` with a `WITH` search option or restricted by an index bitmap, a page
whose `ORDER BY` is sorted after the search, an ordered scan — reads the
index's own search over the full-precision vectors, with no code pool, and
its rows carry the scores this section gives for any index: the stored
vector's, the graph's under `rerank = false`. Only an index that keeps no
full-precision vectors ranks and scores rows by their codes.

Under Cosine and Jaccard the cut of a page can fall inside a tie of the
graph. The walk then runs again twice as deep, at most twice, and the page
holds the best rows by stored score among those it read: every row of the
tie when the walk reached the end of the index, or of the rows a filter
admits — the page is then exact — and an approximation otherwise, as the
walk itself is. A search that scores an oversampled candidate pool (the
`fast`, `balanced`, `accurate` and `custom` modes on a page shorter than
half the index) and the code pool of a product-quantized `NEAR` keep their
pool as their approximation and are not read deeper.

Rows with equal *stored* scores come by ascending row id within a page. When
the cut falls inside such a tie, `ORDER BY similarity()` and `mode = 'perfect'`
read the tie through and keep its lowest ids. A bare `NEAR` keeps the lowest
ids among the rows it read: under the default options or `fast`, `balanced`
and `accurate`, on a page shorter than half the index, those of its candidate
pool, which holds the whole tie unless the tie is wider than the pool; under
`autotune`, `adaptive:<min>:<max>` or `rerank = false`, and on a deeper page,
those its walk stopped on. Write the `ORDER BY` when it matters which of them
come back.

In a default build those scores are the same bits on every read of the same
row. In a build with the `gpu` feature they are while both reads pick the
same scorer: rows rescored together are scored on the host, or on the device
once their number times the dimension passes the device rerank threshold,
except those of a search restricted to a set of ids (an indexed filter's, a
graph pattern's), always scored on the host; a bounded read picks its scorer
from its candidate pool, a read of the whole ranking from the whole index,
and a device score can differ from a host score in its last bits. Hamming
and Jaccard have no device scorer.

An ordered scan ranks every admitted row for a scalar key, `ASC`, another
vector or field, an arithmetic expression or a second key when the scan can
compute the scores. This includes metadata and graph scans, `NEAR` and
similarity thresholds. Queries that require an exact `similarity()` scan
retain its server limit on candidate count. The scan stores all candidate
IDs and narrows batches of hydrated rows to the leading `OFFSET + LIMIT`
window. Its ranking buffer holds O(window size + batch size) rows. Batches
take separate storage read locks and can observe different concurrent writes.

A fusion (`NEAR` with a text `MATCH`, `NEAR` with `SPARSE_NEAR`,
`NEAR_FUSED`), a BM25 or sparse score read in another order, `DISTINCT`, a
vector `GROUP BY` and a window function read at most the `MAX_SELECT_LIMIT`
row ceiling before the window instead; a read that reaches the ceiling is
logged as a warning, since rows past it may be missing. The cardinality
guard-rail (`max_cardinality`) counts the rows a statement returns, not the
rows its window was selected from (see
`crates/velesdb-core/src/collection/search/query/fetch_window.rs`). A MATCH
ranks every row its walk produces before its `LIMIT`. In the WASM executor,
plain and single-vector scans rank all admitted rows. Sparse and fused
searches use the candidate ceiling when their final order or partition
requires it and report a full capped fetch in the browser console.

### Order by Aggregate

```sql
SELECT category, COUNT(*) AS cnt
FROM products
GROUP BY category
ORDER BY COUNT(*) DESC
LIMIT 10
```

An aggregate's output field is its alias, else a default name: `count` for
`COUNT(*)`, `<function>_<column>` otherwise (`sum_price`, `avg_score`), in
every engine. The output columns of an aggregate query — its `GROUP BY`
columns, its selected columns and its aggregates — must carry distinct names:
a query in which two would share one (`GROUP BY category, count` beside
`COUNT(*)`, `COUNT(*) AS n, SUM(year) AS n`, or `SELECT title, ...,
COUNT(*) AS title` — a selected column counts even outside `GROUP BY`, where
no grouped row carries it) fails validation with `V017` rather than
returning one of them. In a vector `GROUP BY` an aggregate may not be named
`id` or `score` either: each group is a search result carrying its own,
which `ORDER BY id` / `ORDER BY score` reads. A SQL `GROUP BY` row has
neither, so `AVG(rating) AS score` is a plain name there. Alias an aggregate
to rename it.

An ORDER BY item of a `GROUP BY` query names a column of the grouped rows: a
SELECT aggregate repeated as an expression (`COUNT(*)` above, which sorts on
`cnt`), or the name of a `GROUP BY` column or of a SELECT aggregate (its
alias, or its default name: `ORDER BY count` beside an unaliased
`COUNT(*)`). An item that names none — an aggregate the SELECT does not list,
a column outside `GROUP BY`, `similarity()` or an arithmetic expression —
fails validation with `V016` instead of leaving the groups unsorted. Groups
equal on every ORDER BY item come by `GROUP BY` key, ascending, so the order
— and what LIMIT keeps — is the same in every engine. `HAVING` may test any
aggregate, listed in SELECT or not.

A vector `GROUP BY` (`NEAR` in WHERE, see
[Vector-Search GROUP BY](#vector-search-group-by-parent-document-retrieval-v37))
returns one search result per group, scored by its best row (or by the
average, when the SELECT asks for `AVG(score)` and not `MAX(score)`). Its
ORDER BY may use `similarity()` (that group score), arithmetic and the
group's fields, as a search does; only an ORDER BY aggregate the SELECT does
not list fails with `V016`.

### Arithmetic Scoring (v3.0+)

Combine multiple score components with arithmetic expressions in ORDER BY:

```sql
-- Weighted hybrid scoring: 70% vector + 30% text relevance
SELECT * FROM docs
WHERE vector NEAR $v AND content MATCH 'machine learning'
ORDER BY 0.7 * vector_score + 0.3 * bm25_score DESC
LIMIT 10

-- Average of two scores
SELECT * FROM docs
WHERE vector NEAR $v AND content MATCH 'machine learning'
ORDER BY (vector_score + bm25_score) / 2 DESC
LIMIT 10

-- Boost similarity
SELECT * FROM docs
WHERE vector NEAR $v
ORDER BY similarity() * 2 + 1 ASC
LIMIT 10

-- The fused score blended with the BM25 component
SELECT * FROM docs
WHERE vector NEAR $v AND content MATCH 'AI'
ORDER BY 0.5 * similarity() + 0.5 * bm25_score DESC
LIMIT 10
```

Arithmetic expressions support `+`, `-`, `*`, `/`, parentheses, numeric
literals, score variables, and `similarity()`.

#### Score Variables

A score variable reads what the engine recorded on the row, which is not
always the score its name says. This section states what each one reads
today, case by case.

| Variable | Reads |
|----------|-------|
| `vector_score` | The dense similarity, on a row the engine tagged with one: a `NEAR` row (with or without a metadata filter or a text `MATCH`), a row a `similarity()` threshold scored, `ORDER BY similarity(field, $v)` on a row no search scored |
| `bm25_score` | The BM25 score, on a row a text `MATCH` scored |
| `sparse_score` | Never recorded as a component. On a `SPARSE_NEAR` row it reads the row's primary score, which is the sparse score |
| `graph_score` | Reserved: no execution path computes a graph relevance score, and none is ever recorded |
| `fused_score` | The row's primary score, fused or not |
| `similarity()` | The row's primary score. Refused with `V006` in a statement that runs no vector search (a text `MATCH` alone, a metadata filter alone) |

The engine records a component in two cases, and only those two: `vector_score`
when a dense search scored the row, `bm25_score` when a text `MATCH` did. A
`NEAR` beside a text `MATCH` records both, each with its own value before
fusion. A row of any other origin carries no record: a `SPARSE_NEAR` row, a row
fused from `NEAR` and `SPARSE_NEAR`, a `NEAR_FUSED` row, and every row a graph
`MATCH` orders.

A component variable is read from that record:

- on a row that carries one, a component it does not hold reads `0`;
- on a row that carries none, every component variable reads the row's
  primary score, whatever its name.

So on the rows of the second kind a variable reads a score it does not name:
`vector_score` on a row fused from `NEAR` and `SPARSE_NEAR` is the fused score,
not the dense one, and `graph_score` in a graph `MATCH` is the similarity
score. This is tracked in
[`TECH_DEBT_REGISTRY.md`](TECH_DEBT_REGISTRY.md#a-score-variable-reads-a-score-it-does-not-name).

| Statement | `vector_score` | `bm25_score` | `sparse_score` | `graph_score` | `fused_score` |
|-----------|----------------|--------------|----------------|---------------|---------------|
| `NEAR` | Dense score | 0 | 0 | 0 | Dense score |
| `similarity()` threshold | Dense score | 0 | 0 | 0 | Dense score |
| Text `MATCH` | 0 | BM25 score | 0 | 0 | BM25 score |
| `NEAR` + text `MATCH` | Dense score | BM25 score | 0 | 0 | Fused score |
| `SPARSE_NEAR` | Sparse score | Sparse score | Sparse score | Sparse score | Sparse score |
| `NEAR` + `SPARSE_NEAR` | Fused score | Fused score | Fused score | Fused score | Fused score |
| `NEAR_FUSED` | Fused score | Fused score | Fused score | Fused score | Fused score |
| No search clause | 0 | 0 | 0 | 0 | 0 |
| Graph `MATCH` with a `similarity()` condition | Similarity score | Similarity score | Similarity score | Similarity score | Similarity score |
| Graph `MATCH` without one | 0 | 0 | 0 | 0 | 0 |

The two graph rows are what a variable reads inside an arithmetic expression
(`ORDER BY 0.5 * vector_score + 0.01 * year DESC`), the only place a graph
`MATCH` accepts one: a variable alone (`ORDER BY graph_score DESC`) is refused
there with `V015`, for every variable of the table. In a `SELECT` the variable
alone ranks by the score of its cell, and rows that tie on it come back by id.

The `SearchResult` a graph `MATCH` returns from the core API is scored apart
from that: it carries its `similarity()` score with a `vector_score` component
when the statement has a `similarity()` condition, and `1 / (depth + 1)` with
no component otherwise. No `ORDER BY` reads either.

`crates/velesdb-core/tests/score_variable_doc_table.rs` runs one statement per
row of the table and fails when the row and the engine disagree.

---

## LIMIT and OFFSET

```sql
-- Limit results
SELECT * FROM docs LIMIT 10

-- Pagination: skip first 20, return next 10
SELECT * FROM docs LIMIT 10 OFFSET 20
```

**Order without an `ORDER BY`.** A SELECT that ranks nothing and has no
`ORDER BY` reads its rows by ascending `id`, whichever way the engine finds
them (a full scan, an index, the payload mirror); the WASM executor reads
them in its store's own order. That order never depends on `LIMIT` or
`OFFSET`: over an unchanged collection, successive pages hold every row once.
The same holds of the rows a `DISTINCT`, a `GROUP BY`, a JOIN or a compound
makes of them.

**Default LIMIT.** Unlike standard SQL, VelesQL applies `LIMIT 10` by default
to every SELECT statement that has no explicit `LIMIT` clause — vector NEAR,
sparse, scalar-filter, and hybrid forms alike. VelesQL is ANN-first: a SELECT
is a top-k retrieval, so an unbounded default would defeat top-k vector search.
`EXPLAIN` surfaces the implicit limit as `Limit: 10 (default)`.

Exceptions (no implicit `LIMIT 10`):

- `MATCH ... RETURN` graph queries return all matching rows, bounded by the
  cardinality guard-rail (`max_cardinality`, 100 000 rows by default): a walk
  that would hold more rows is refused with `VELES-027`, never cut short, as
  is one that would hand back more than the result ceiling below. A
  `LIMIT` stops the walk early only when nothing reorders the rows: an
  `ORDER BY` reorders them, and so does a `vector NEAR` in the `WHERE` (or
  REST `/match`'s query vector), which ranks every matched node by its own
  vector. Under either, every row is ranked before the `LIMIT` applies;
- compound queries (`UNION` / `INTERSECT` / `EXCEPT`) return every combined
  row. An operand without a `LIMIT` reads up to 100 000 rows; on a `Database`
  a combined result above the result ceiling below is refused.

Always specify `LIMIT` explicitly — both to bound vector search and for
exhaustive retrieval beyond the default 10 rows.

**Result ceilings.** No engine cuts a result to a ceiling without a word:
a request above one is refused.

- An engine without a `Database` — a collection opened on its own, the
  WASM executor — refuses a `LIMIT` above `MAX_SELECT_LIMIT` (100,000) at
  validation, with `V024`. On a `Database` the result ceiling below, at
  most 10,000, is checked first, so a statement's `LIMIT` too large is
  `VELES-027` there however large it is. Every engine refuses with `V024`
  a page that holds its leading rows — a `NEAR`, `SPARSE_NEAR`,
  `NEAR_FUSED`, `similarity()`, text or graph `MATCH` in its WHERE, a
  fusion, an `ORDER BY` on anything but `id` alone, `DISTINCT`, a window
  function, an aggregation, a JOIN — whose `OFFSET` plus `LIMIT` (the
  default `LIMIT 10` when none is written) reads past row 100,000: no
  engine holds deeper. A scan without an `ORDER BY`, or by `id`, comes back
  in full however deep its `OFFSET`. A compound operand written without a
  `LIMIT` runs with every row of its page down to row 100,000 when it
  holds its leading rows, else 100,000 rows.
- A `Database` hands back at most `search.max_results` rows per request
  (1,000 by default, at most 10,000; see
  [Configuration](guides/CONFIGURATION.md)), through `VelesQL` and through
  the collections it serves alike. A `LIMIT` above it, or the `k` / `top_k`
  of a search, is refused with `VELES-027` (a guard-rail error that names
  the ceiling and how to raise it), even when fewer rows match. A statement
  without a `LIMIT` that would hand back more rows — a `MATCH ... RETURN`,
  a compound, a SELECT whose default `LIMIT 10` is above a smaller ceiling
  — is refused too. The ceiling counts the rows returned, after `ORDER BY`,
  `OFFSET` and `LIMIT` — the groups of a `GROUP BY`, one row for a scalar
  aggregate; a deployment that reads deeper pages raises it. The
  `batch_size` of a scroll page above it is refused too.
- The ceiling bounds reads only — SELECT, a compound, MATCH, `SELECT
  EDGES`. A write (INSERT, UPSERT, UPDATE, DELETE) or a statement that hands
  back no read rows (SHOW, DESCRIBE, EXPLAIN and EXPLAIN ANALYZE, DDL, TRAIN,
  FLUSH) is never
  measured against it, before or after it runs. Nor is what a statement
  reads on the way: a scalar subquery, a compound operand, a JOIN stage.
  EXPLAIN is still validated, so it plans a `LIMIT` the ceiling would refuse
  and refuses one no engine can run: with the default ceiling, `LIMIT 5000`
  is `VELES-027` when it runs and a plan under EXPLAIN; `LIMIT 200000` is
  `VELES-027` when it runs and `V024` under EXPLAIN.
- A collection opened without a `Database` (`Collection::open`,
  `VectorCollection::create`) has no `search.max_results` ceiling.

---

## LET Clause (Score Bindings, v3.2+)

Define named score bindings evaluated once and reusable in SELECT and ORDER BY.
LET clauses appear **before** the SELECT statement.

### Syntax

```text
LET <name> = <arithmetic_expression>
```

### Rules

- LET clauses appear **before** the SELECT statement.
- Each binding has a name and an arithmetic expression.
- Bindings can reference earlier bindings (forward references are invalid).
- Available in ORDER BY and SELECT projection.
- **NOT** available in WHERE (WHERE runs before scores exist).
- LET names take **highest priority** in variable resolution (overrides component scores).
- Case-insensitive keyword (`LET`, `let`, `Let` all work).

#### The rows a binding reads

A binding is evaluated on the rows the statement's `ORDER BY` reads, before its
`LIMIT` and `OFFSET`, and holds that value in the projection:

- Over a JOIN, the joined rows its WHERE keeps. A bare field reads the
  flat view of the row ([Joined rows](#joined-rows)). A binding named like a
  field, or like a side, hides it in the projection, as it does a field of a
  table.
- Over a compound, the combined rows. The rows a set operator compares hold no
  binding, so a `LET` never keeps two equal rows apart. An operand that keeps
  its own `ORDER BY` reads the binding on its own rows there.
- `DISTINCT` runs first, on a table as over a JOIN: it does not compare the
  binding, a listed one included.
- `similarity()` in a binding is the row's score, the one an
  `ORDER BY similarity(field, $v)` computes when there is one.

#### Unsupported query shapes

A LET binding reads the rows a SELECT returns, or the groups of a vector
`GROUP BY`, whatever its search: dense `NEAR`, `SPARSE_NEAR`, `NEAR_FUSED`,
hybrid, text `MATCH '...'`, a `similarity()` threshold in any form, or a plain
filter. Two shapes have no such row, and the engine **rejects** a LET clause
on them:

| Shape | Trigger | Error |
|-------|---------|-------|
| Graph pattern | `MATCH (...) RETURN ...` | `LET bindings are not supported with MATCH queries in this version` |
| Aggregate over a search | Aggregates or a SQL `GROUP BY` over a `SPARSE_NEAR`, a `NEAR_FUSED`, or an exhaustive `similarity()` scan (`NOT similarity(...)`, `similarity(...) OR ...`, or, without `NEAR`, a first `similarity()` on a named vector or not of the form `> t` / `>= t`) | `LET bindings are not supported beside an aggregate over a SPARSE_NEAR: it reads none of them` (or `a NEAR_FUSED`, `an exhaustive similarity() scan`) |

Beside any other aggregate a LET is accepted and read by nothing.

##### Ordering by a built-in score without a vector component

On a `SPARSE_NEAR`, a `NEAR_FUSED` or an exhaustive `similarity()` scan, a
**bare** built-in score variable in `ORDER BY` (`vector_score`, `bm25_score`, `sparse_score`,
`graph_score`, `fused_score`) ranks by the score the arithmetic form reads
(see the table of [Score Variables](#score-variables): on a `SPARSE_NEAR` or
`NEAR_FUSED` row every one of them reads the row's primary score, and a row
of an exhaustive `similarity()` scan is tagged as a `similarity()` threshold
row is). A graph `MATCH` refuses the bare form with `V015` and accepts the
variable inside an arithmetic expression.

```sql
-- Ranks by sparse score (bare and arithmetic forms are equivalent):
SELECT * FROM docs
WHERE vector SPARSE_NEAR $sparse
ORDER BY sparse_score DESC
LIMIT 5
```

### Expression Support

LET expressions support the same arithmetic as ORDER BY:

```sql
LET boost = 1.5
LET weighted = 0.7 * vector_score + 0.3 * bm25_score
LET final_score = weighted * boost
LET sim = similarity()
SELECT * FROM documents
WHERE vector NEAR $query AND content MATCH 'machine learning'
ORDER BY final_score DESC
LIMIT 10
```

Available variables: `vector_score`, `bm25_score`, `graph_score`, `sparse_score`,
`fused_score`, `similarity()`, numeric literals, and earlier LET bindings.

### Examples

```sql
-- RAG scoring: blend vector similarity with text relevance
-- (the evaluated binding 'relevance' is injected into each row's payload;
--  note that `SELECT *, expr` is not valid syntax — use `*` or an explicit list)
LET relevance = 0.7 * vector_score + 0.3 * bm25_score
SELECT *
FROM documents
WHERE vector NEAR $query AND content MATCH 'machine learning'
ORDER BY relevance DESC
LIMIT 10

-- Chained bindings: later bindings can reference earlier ones
LET base = 0.6 * vector_score + 0.4 * bm25_score
LET boosted = base * 1.5
SELECT * FROM docs
WHERE vector NEAR $query AND content MATCH 'AI'
ORDER BY boosted DESC
LIMIT 5

-- A LET clause on a MATCH graph query is REJECTED (see "Unsupported query
-- shapes" above). MATCH runs on a dedicated traversal path that bypasses
-- LET evaluation, so the engine returns an explicit error rather than
-- silently discarding the binding:
--   LET x = similarity() MATCH (a)-[r]->(b) RETURN a LIMIT 5
--   -> Error: LET bindings are not supported with MATCH queries in this version
-- Rank graph rows with RETURN ... ORDER BY instead.

-- A LET over a sparse search: rank by its score and a payload field
LET boosted = sparse_score * 2 + priority
SELECT * FROM docs
WHERE vector SPARSE_NEAR $sparse
ORDER BY boosted DESC
LIMIT 5
```

---

## WITH Clause (Search Options)

Control search behavior with per-query configuration overrides.

```sql
SELECT * FROM docs WHERE vector NEAR $v LIMIT 10
WITH (mode = 'accurate', ef_search = 512, timeout_ms = 5000)
```

### Available Options

| Option | Type | Values | Description |
|--------|------|--------|-------------|
| `mode` | string | `fast`, `balanced`, `accurate`, `perfect`, `autotune`, `custom:<ef>`, `adaptive:<min_ef>:<max_ef>` | Search quality preset: `fast`/`balanced`/`accurate` map to ef_search 96/160/512, `perfect` is an exhaustive scan capped by `limits.max_perfect_mode_vectors`, `autotune` derives an ef range from the collection's size, `custom:<ef>` sets the ef, `adaptive:<min_ef>:<max_ef>` runs the two-phase adaptive search, with `min_ef` at most `max_ef`. `custom`'s `ef` and `adaptive`'s `min_ef`/`max_ef` are each bounded to the same 16--4096 range as the dedicated `ef_search` option: an integer outside it fails the query with `V013`, naming the value (#2275). Names match in any letter case. Every value given for the mode is checked, even one another `mode` or `quality` entry shadows: any other value, or one that is not a string, fails the query with `V013`, naming the accepted forms, whatever the query's shape, in every engine (#2267) |
| `quality` | string | same as `mode` | Alias for `mode` (v3.5+). If both are set, `mode` takes precedence, and a repeated key's first value applies; every value given is checked as `mode`'s are. |
| `ef_search` | integer | 16--4096 | HNSW ef_search parameter (overrides `mode`). Enforced, for every value a repeated key gives: a value that is not an integer, or one outside this range — a negative literal included, which the grammar accepts and a plain cast would wrap to near `usize::MAX` — fails the query with `V014`, in every engine (#2274) |
| `timeout_ms` | integer | `0` or any positive integer (no minimum is enforced) | Per-query timeout in milliseconds. It can shorten the server's limit (`QueryLimits::timeout_ms`), never lengthen it; `0` keeps the server's limit. The REST search's `timeout_ms` resolves the same way. A timeout under a budget tighter than the limit is the client's: it never counts toward the circuit breaker, and `/query` answers it `422`. An integer of 0 or more: any other value is refused (`V022`) |
| `rerank` | boolean | `true`/`false` | Which score a `NEAR` row carries (see [Order by Similarity](#order-by-similarity)). Unset: the score of the vector the index stores for the row — on an index built without exact distances (Rust: `HnswIndex::new_fast_insert`), the graph's own score wherever the search walks the graph, through an index bitmap or not. `true`: the stored vector's score, on every index. On an unfiltered `NEAR`, and on one filtered after the search, it reads a deeper candidate list: the search of the `mode` is asked for four times the larger of `OFFSET + LIMIT` and 100 rows — a search that itself scores an oversampled pool of them on their stored vectors (three times under `balanced`, four under `accurate` and `custom`, half the walk's `ef_search` under `fast`, each at least half the walk's `ef_search`, while the index holds more than twice the rows asked; the rows its walk read under `adaptive` and `auto`) — and keeps the best `LIMIT` by stored score. On a `NEAR` filtered by an index bitmap it reads the rows the unset option reads, and changes their score only on an index built without exact distances, whose walked rows it rescores on their stored vectors: the bitmap walk of any other index, and the scan of a bitmap row by row, already return the stored vectors' scores. `false`: the graph's own score, with no rescoring — under Cosine and Jaccard a rounded `1 - distance`; filtered or not, whatever strategy the planner picks. On a product-quantized collection any `rerank` value replaces the code pool by the index's own search ([Order by Similarity](#order-by-similarity)). On an index small enough to scan, every row is read whatever `rerank`: it chooses the score the rows carry, never how deep the search reads. A row written and not yet indexed is scored on its stored vector whatever the option. A value that is not a boolean is refused (`V022`), and so is either value beside a search that runs `perfect` — `mode = 'perfect'` (or `quality`) with no `ef_search`, which wins over the mode — whose exhaustive scan scores every stored vector exactly and leaves a rerank nothing to change. Beside `mode = 'perfect', ef_search = 64` the search walks the graph at ef 64, and its `rerank` runs |
| `max_groups` (alias `group_limit`) | integer | 1 .. 1,000,000 | GROUP BY group budget, of a SQL `GROUP BY` and of a vector `GROUP BY` alike. Lowers the default of a SQL `GROUP BY` (10,000); a value above 1,000,000 is **clamped down** to that server ceiling — it cannot raise it; a value below 1, or one that is not an integer, is refused (`V022`). See [GROUP BY](#group-by-clause-v20). |

An option does what it says or the statement is refused: `WITH` accepts
the options of this table only, each on the statements that read it, and
refuses any other with `V022` (`InvalidWithOption`), before any row is
read. A key matches in any letter case.

| Option | Read by a `SELECT` that |
|--------|-------------------------|
| `timeout_ms` | returns rows, or aggregates over a `JOIN`. An aggregation over one collection runs without a time budget, so the option is refused there |
| `mode`, `quality`, `ef_search`, `rerank` | returns rows from an HNSW search, which applies them: a `vector NEAR` — alone, beside metadata conditions, beside a text `MATCH` (the hybrid's dense branch) or beside a graph `MATCH` (the anchored search) — or, with no `NEAR`, a `similarity(vector, $v) > t` (or `>=`), which the index bounds, alone or AND-ed with metadata conditions. The options are refused on the shapes the exact scan runs, which reads none of them: a `similarity()` under `NOT`, under `OR` beside another condition, on a named vector (`similarity(embedding, $v)`) or bounded with `<`, `<=` or `=` with no `NEAR` beside it, and an `ORDER BY similarity()` with no `NEAR` or bounded `similarity()` in the `WHERE`. They are refused on a `SPARSE_NEAR` (alone or beside a `NEAR`) and a `NEAR_FUSED`, whose dense branches run at the configured quality, and on an aggregation |
| `rerank` | the same, unless its search runs `perfect`: it asks for `mode = 'perfect'` (or `quality = 'perfect'`) and gives no `ef_search`, which wins over the mode, as the executor resolves it. The exhaustive scan scores every vector exactly, so `rerank = true` and `rerank = false` are both refused beside it — keep the mode or the rerank |
| `max_groups`, `group_limit` | has a `GROUP BY` |

Each `SELECT` of a `UNION` / `INTERSECT` / `EXCEPT` carries its own `WITH`
and is checked alone. A `MATCH` statement takes no `WITH`. The keys
`quantization` and `oversampling`, which earlier versions of this table
listed, were never read by a query: they are refused like any unknown key
(quantization is a property of the collection, set at `CREATE COLLECTION`).

The executor routes a `similarity()` by the same rule the validator reads
(`velesql::needs_exact_similarity_scan`), so an accepted option always
reaches an index read. A plan that scores every candidate exactly instead —
a small graph-anchor set, the GraphFirst scan the planner picks for a
selective filter beside a `NEAR` (a full metadata scan scored by vector
similarity), or an `ORDER BY` the index cannot cut — meets any quality and
still refuses a `perfect` over `limits.max_perfect_mode_vectors`, as
[Search Modes](guides/SEARCH_MODES.md) details. An `ef_search` beside the
mode wins over it there too, and the plan runs.

**Engines.** These rules are the validator's and hold in every engine. The
WASM executor differs in two ways, both from how it runs: it accepts the
recall hints (`mode`, `quality`, `ef_search`, `rerank`) where core reads
them and changes nothing for them — every search there is an exact scan,
which meets any of them — and it refuses `timeout_ms` by name, since a
statement runs to completion on the calling thread and the executor keeps
no clock for it.

> **Query guard-rails.** Two hard limits protect the server from adversarial
> queries. (1) A query is rejected before parsing if its length exceeds the
> configured `max_query_length` or its bracket/`NOT` nesting depth exceeds
> **64** (prevents a parser stack-overflow DoS). (2) `WITH (max_groups = N)` for
> GROUP BY is clamped to a server-side ceiling of **1,000,000** groups; the
> query can lower its budget but never raise the server memory ceiling.

### Examples

```sql
-- Fast search for autocomplete
SELECT * FROM suggestions WHERE vector NEAR $v LIMIT 5 WITH (mode = 'fast')

-- High accuracy for production
SELECT * FROM docs WHERE vector NEAR $v LIMIT 10 WITH (mode = 'accurate')

-- Custom ef_search
SELECT * FROM docs WHERE vector NEAR $v LIMIT 10 WITH (ef_search = 512)

-- Combined options
SELECT * FROM docs WHERE vector NEAR $v LIMIT 10
WITH (mode = 'balanced', ef_search = 256, rerank = true)

-- quality alias for mode (v3.5+)
SELECT * FROM docs WHERE vector NEAR $v LIMIT 10 WITH (quality = 'accurate')
```

---

## USING FUSION -- Hybrid Search (v2.0+)

Combine multiple search strategies with result fusion.

### Syntax

```sql
SELECT * FROM docs
WHERE vector NEAR $v AND content MATCH 'query'
USING FUSION(strategy = 'rrf', k = 60)
```

### Fusion Strategies

| Strategy | Description | Parameters | Use Case |
|----------|-------------|------------|----------|
| `rrf` | Reciprocal Rank Fusion | `k` (default: 60) | Balanced ranking (default) |
| `weighted` | Weighted combination | vector+text: `vector_weight`, `graph_weight`; dense+sparse: `dense_weight`, `sparse_weight` | Custom importance |
| `maximum` | Take highest score | (none) | Best match wins |
| `average` | Mean score across branches | (none) | General-purpose blending of same-scale scores |
| `rsf` | Relative Score Fusion (alias: `relative_score`) | `dense_weight`, `sparse_weight` (must sum to 1.0) | Dense + sparse blending |

> **Scale-mixing caveat for `maximum` and `average`**: these two strategies
> combine the **raw** scores of each branch without any normalization. In a
> vector `NEAR` + text `MATCH` hybrid query, the vector branch produces
> bounded similarity scores (cosine ∈ [0, 1]) while the text branch produces
> unbounded BM25 scores (routinely > 1, often 5–20 on longer queries), so the
> BM25 branch mechanically dominates the fused ranking. This is a documented
> design choice, not a bug: `maximum`/`average` are intended for branches
> whose scores share a scale (e.g. two vector branches with the same metric).
> For mixed-scale hybrids prefer `rrf` (rank-based, insensitive to score
> scale) or `rsf` (min-max normalizes each branch to [0, 1] before the
> weighted sum).

> **USING FUSION requires at least two fusable branches** (e.g. `vector NEAR`
> + `MATCH`, or `vector NEAR` + `vector SPARSE_NEAR`) or a single `NEAR_FUSED`
> predicate. Applied to a single-branch query it is rejected at validation with
> error code `V012` (`FusionMisconfigured`). Two `vector NEAR` are not two
> branches: a second `NEAR` is refused with `V023` whatever follows it — write
> `vector NEAR_FUSED [$a, $b]`. The same `V012` code covers RSF weights
> that do not sum to 1.0, negative weights, and `weighted`/`rsf` on a
> `NEAR_FUSED` predicate.
> `dense_w`/`sparse_w` are accepted as short aliases of `dense_weight`/`sparse_weight`.
> Unknown strategy names and unknown option keys are rejected (no silent RRF fallback).

### Examples

> `USING FUSION(...)` is a **trailing clause**: it must come *after* `LIMIT`
> (and `OFFSET`), not before it.

```sql
-- Default RRF fusion
SELECT * FROM docs
WHERE vector NEAR $v AND content MATCH 'neural networks'
LIMIT 10 USING FUSION(strategy = 'rrf', k = 60)

-- Weighted fusion (70% vector, 30% graph/text)
SELECT * FROM docs
WHERE vector NEAR $semantic AND content MATCH 'machine learning'
LIMIT 20 USING FUSION(strategy = 'weighted', vector_weight = 0.7, graph_weight = 0.3)

-- Dense + sparse hybrid with RSF
SELECT * FROM docs
WHERE vector NEAR $dense AND vector SPARSE_NEAR $sparse
LIMIT 10 USING FUSION(strategy = 'rsf', dense_weight = 0.7, sparse_weight = 0.3)

-- Maximum score fusion (requires two fusable branches; USING FUSION on a
-- single-branch query — e.g. similarity()-only or pure NEAR — is rejected)
SELECT * FROM docs
WHERE vector NEAR $q AND content MATCH 'transformers'
LIMIT 10 USING FUSION(strategy = 'maximum')
```

### FUSE BY (Planned Syntax)

> **PLANNED**: `FUSE BY` is not yet implemented in the grammar.
> Use `USING FUSION(...)` instead for all hybrid search queries.

---

## Set Operations (v2.0+)

Combine results from multiple SELECT queries. N-ary chaining is supported.

> **Precedence note:** VelesQL evaluates set operators strictly **left-to-right**,
> unlike standard SQL where `INTERSECT` binds tighter than `UNION`. Use
> parenthesized subqueries if different evaluation order is needed.

#### Semantics

One definition serves every engine (`velesql::execute_compound`, core and
WASM):

- **Window.** As in SQL, the `ORDER BY`, `LIMIT` and `OFFSET` written after the
  last operand apply to the combined rows. A compound has no implicit
  `LIMIT 10` (see the defaults table): without a `LIMIT`, every combined row
  up to the 100 000-row ceiling. An operand other than the last keeps its own
  clauses; without a `LIMIT` it returns 100 000 rows, or, when it holds its
  leading rows (ranked, reordered, reshaped), every row of its page down to
  row 100 000, the `LIMIT` validation checks it with. A `LIMIT` above
  100 000 is refused (`V024`), and on a `Database` a combined result, or its
  `LIMIT`, above `search.max_results` is (`VELES-027`).
- **Columns.** Positional, named by the first operand: a later operand's
  column `i` comes back under the first operand's column `i`, so
  `SELECT year FROM a UNION ALL SELECT age FROM b` returns `b`'s ages under
  `year`, and the window's `ORDER BY year` reads them.
- **Rows.** Two rows are the same row when their projected values are: the
  listed columns (window outputs included), compared by position, or the id
  and payload for `*`. So
  `SELECT id FROM a INTERSECT SELECT id FROM b` intersects ids, while
  `SELECT * FROM a INTERSECT SELECT * FROM b` keeps only points whose id and
  payload both agree. `UNION`, `INTERSECT` and `EXCEPT` return distinct rows;
  `UNION ALL` keeps every row. A row met twice keeps its first position and
  its better score, with that score's breakdown (`vector_score`, ...).
- **Order.** The window's `ORDER BY` when there is one; otherwise the rows rank
  by score in the first operand's metric direction (most similar first,
  closest first under a distance), ties in the order they were met. A NaN
  score ranks last, and a duplicate's number always beats its twin's NaN.
- The combined rows are projected by the first operand's column list.
- **Operands are rows of points.** An aggregation — scalar aggregates
  (`COUNT`, `SUM`, `AVG`, `MIN`, `MAX`) or `GROUP BY`, a vector
  `GROUP BY` (`NEAR` + `GROUP BY`) excepted — is no operand: a compound
  holding one is refused at validation with `V019`
  (`CompoundAggregation`, a `VELES-010`) on every engine and entry point,
  `execute_query` and `execute_aggregate` alike. Run each aggregate as its
  own statement.

```sql
-- The 3 latest documents of either category, by year:
SELECT id, year FROM docs WHERE category = 'tech'
UNION
SELECT id, year FROM docs WHERE category = 'science'
ORDER BY year DESC LIMIT 3
```

### UNION

Combine results, removing duplicates:

```sql
SELECT id, title FROM articles WHERE category = 'tech'
UNION
SELECT id, title FROM articles WHERE category = 'science'
```

### UNION ALL

Combine results, keeping duplicates:

```sql
SELECT * FROM table1 WHERE similarity(v, $q) > 0.8
UNION ALL
SELECT * FROM table2 WHERE similarity(v, $q) > 0.8
```

### INTERSECT

Only rows present in both queries:

```sql
SELECT item_id FROM user_likes WHERE user_id = 1
INTERSECT
SELECT item_id FROM user_likes WHERE user_id = 2
```

### EXCEPT

Rows in first query but not in second:

```sql
SELECT id FROM all_items
EXCEPT
SELECT id FROM purchased_items
```

### Three-Way Set Operations

```sql
-- Evaluated left-to-right: (A UNION B) UNION C
SELECT id FROM recent_docs WHERE created_at > 1000
UNION
SELECT id FROM popular_docs WHERE views > 100
UNION
SELECT id FROM featured_docs WHERE featured = TRUE

-- Mixed operators: (A UNION B) INTERSECT C
SELECT * FROM a UNION SELECT * FROM b INTERSECT SELECT * FROM c
```

---

## MATCH Statement (Graph Queries, v2.1+)

Execute graph pattern matching queries with optional vector similarity filtering.

A point past its TTL is no node: no path starts from it, ends on it or passes
through it.

### Syntax

```text
MATCH <pattern>
[WHERE <conditions>]
RETURN <projection>
[ORDER BY <expression>]
[LIMIT <n>]
```

`ORDER BY` takes `depth`, an `alias.property` path, `similarity(field, $vec)`,
or arithmetic over a bare property identifier. An aggregate or a bare name
(a pattern alias, a `RETURN` alias, an unqualified property) is refused at
validation with `V015`, before any traversal (see
[Graph Patterns](guides/GRAPH_PATTERNS.md)).

### Vector Predicates in WHERE

A MATCH `WHERE` filters the rows the pattern binds. Two vector predicates run
in it:

| Predicate | What it does | Where |
|-----------|--------------|-------|
| `similarity(alias.field, $q) <op> t` | Compares one bound node's vector with a threshold; the row's score is its first `similarity()` leaf's | Any pattern, anywhere in the condition tree |
| `vector NEAR $q` | **Ranks** the rows: every node the pattern and the rest of the `WHERE` keep is scored by its own vector in the collection's metric, best first | A pattern of one node, the `NEAR` AND-ed with the rest of the `WHERE`, once |

```sql
MATCH (d:Doc) WHERE d.category = 'tech' AND vector NEAR $q RETURN d LIMIT 10
```

A `NEAR` filters nothing by itself: without a `LIMIT` it returns every row,
ordered. A RETURN `ORDER BY` overrides the score order and `LIMIT` applies
last. A node that holds no vector is not returned.

The ranking is a scan: the vector index does not serve it. Every node the
pattern matches is scored, so the cost follows the pattern's match count, not
`LIMIT`, and the walk is bounded by the `max_cardinality` guard-rail, which
refuses the first row past it with `VELES-027` (`Cardinality exceeded`). On a
large collection, narrow the pattern or use `SELECT ... WHERE vector NEAR $q`,
which the index serves.

Every other vector or graph predicate a MATCH `WHERE` can spell is refused at
validation with `V021` (`UnsupportedMatchPredicate`), before any row is read,
on both engines:

- a `vector NEAR` under `OR` or `NOT`, a second `vector NEAR`, a `vector NEAR`
  beside a `similarity()` (two rankings for one row), or a `vector NEAR` over
  a pattern with a relationship or several nodes (`vector` does not say which
  node it ranks);
- `NEAR_FUSED` and `SPARSE_NEAR`;
- a graph `MATCH (...)` predicate (a pattern belongs in the MATCH clause).

A text `MATCH` (`d.title MATCH 'alpha'`) is not one of them: it filters,
alone or beside a `NEAR`. Before this rule each refused predicate, and the
`NEAR` itself, read TRUE and the query returned unranked rows.

A request that carries its own query vector (REST `/match`'s `vector`, the
SDKs' `vector=` argument) ranks the same way; giving one to a MATCH whose
`WHERE` holds a `NEAR` is refused, since each would rank the rows.

### Pattern Syntax

#### Node Patterns

A node is enclosed in parentheses with optional alias, labels, and properties:

```text
(alias)                          -- Any node
(alias:Label)                    -- Node with label
(alias:Label1:Label2)            -- Node with multiple labels
(alias:Label {prop: value})      -- Node with property filter
(:Label)                         -- Anonymous node with label
()                               -- Anonymous node (any)
(alias:Label@collection)         -- Node resolved from a specific collection (cross-collection)
```

A node matches a pattern node when it carries **every** listed label. A
relationship matches when its type is **one of** the listed types
(`-[:A|B]->`). Inline properties `(n {k: v})` and `-[r {k: v}]->` mean `n.k = v`
/ `r.k = v` for each pair, evaluated as WHERE evaluates `=`: in three-valued
logic (`{k: NULL}`, or a `null` or absent `k`, matches nothing), numbers by
exact value, `{id: 3}` reading the element's id, and `{k: $name}` taking the
caller's parameter (an unbound one refuses the query). An alias repeated in
the pattern names one node, so `(a)-[:R]->(b)-[:R]->(a)` requires a cycle; an
unnamed node is walked but binds no name, and a query returns one row per
distinct binding of its named nodes and relationships.

#### Cross-Collection Annotation (`@collection`)

The `@collection` suffix on a node pattern gives the node the properties of the
point with the same id in another collection. The graph traversal runs on one
collection (the primary/edge collection); the annotated node's properties are the
union of its own payload and that point's.

```sql
-- Products in the 'catalog' graph, priced and stocked in 'inventory'
MATCH (p:Product)-[:STORED_IN]->(w:Warehouse@inventory {stock: 0})
WHERE w.price < 100
RETURN p.name, w.name, w.price
ORDER BY w.price DESC
LIMIT 20
```

When using `@collection`:
- The graph traversal (edges) runs on the primary collection specified via the `_collection` param or the `FROM` clause.
- **WHERE, ORDER BY, RETURN and the pattern's inline properties** all read the union, during the walk: `WHERE w.price < 100` filters on the annotated collection, and three-valued logic applies to it as to any property.
- **The node's own fields win a collision**, so an annotation adds properties and never overwrites the node's identity. Labels are always the graph's own: `(w:Product@inventory)` matches only nodes labelled `Product` in the graph.
- A column without an alias (`WHERE price < 100`) reads the traversal target's own payload; qualify it (`w.price`) to read the annotation.
- A qualifier that names nothing the pattern binds is no alias: `meta.lang = 'en'` reads the field nested under `meta` in the traversal target's payload. A text `MATCH` and a `similarity()` threshold read no such path, only a node's indexed text and its vector, so there a qualifier naming no node is refused (`VELES-010`): write `d.meta.title MATCH 'x'` or `title MATCH 'x'`.
- RETURN projects with the alias prefix (`w.price`); `RETURN w` projects every property of the union.
- An annotation naming no collection refuses the query (`VELES-002`), and the read gate decides every annotated collection as a graph-traversal read of its own. A denied one refuses the query.
- REST `/collections/{name}/match` runs a bare clause the same way: the same gate, the same properties, the same ordering.

#### Relationship Patterns

Relationships connect nodes with direction and optional type/range:

```text
-[r:TYPE]->                      -- Outgoing, named
<-[r:TYPE]-                      -- Incoming, named
-[r:TYPE]-                       -- Undirected, named
-[:TYPE]->                       -- Outgoing, anonymous
-[r:TYPE1|TYPE2]->               -- Multiple relationship types
-[*1..3]->                       -- Variable-length (1 to 3 hops)
-[r:TYPE *2..5]->                -- Named with type and range
```

#### Range Specification

| Syntax | Meaning | Executable |
|--------|---------|------------|
| `*1..3` | Between 1 and 3 hops | Yes |
| `*..5` | Up to 5 hops (lower bound defaults to 1) | Yes |
| `*3` | Exactly 3 hops | Yes |
| `*2..` | At least 2 hops, open-ended | Parses, **rejected at validation** |
| `*` | Any number of hops | Parses, **rejected at validation** |

**Hop bound.** The maximum hop count of any range is capped by the validator at
`DEFAULT_MAX_GRAPH_EXPANSION = 32` (configurable via
`ValidationConfig::max_graph_expansion`). Open-ended forms (`*`, `*2..`) map to
an unbounded upper limit and are therefore always rejected under the default
configuration with a `Graph expansion exceeded: max=32` complexity error
(surfaced directly by `Parser::parse`) — use an explicit bounded range such as
`*1..32` instead.

**Variable-length alias semantics (openCypher lists).** A relationship alias
on a ranged pattern (`-[r:TYPE*1..3]->`) binds the **ordered list** of
traversed relationships, not a single edge:

- `RETURN r` projects the ordered edge-id list (e.g. `[100, 101]`).
- `RETURN r.prop` projects the positional list of per-edge values
  (missing properties yield `null`), like openCypher's `[rel IN r | rel.prop]`.
- `WHERE r.prop = x` uses **ANY-element semantics**: the path matches when at
  least one traversed edge satisfies the condition (openCypher's
  `any(rel IN r WHERE rel.prop = x)`).
- Distinct edge paths to the same target are distinct result rows, and
  parallel edges between the same node pair yield one row per aliased edge.
  **Anonymous relationships** (`-[:TYPE]->`) keep the collapsed cardinality —
  bind an alias when parallel edges must be distinguished (a known divergence
  from openCypher, which always counts one row per relationship).

### RETURN Clause

Project fields from matched nodes and relationships:

```text
RETURN a.name, b.title             -- Property access
RETURN a.name AS author            -- With alias
RETURN *                           -- All bound variables
RETURN similarity()                -- Pre-computed similarity score
RETURN a.name, similarity() AS score
```

`similarity()` (in `RETURN` and in `ORDER BY`) and each row's score are the
similarity of the node targeted by the first `similarity()` leaf of `WHERE`:
`d` in `WHERE similarity(d.embedding, $v) > 0.8`, the traversal target for a
bare field. This holds on every alias of the pattern, whichever execution
strategy the planner picks. Without a similarity leaf, a row's score falls
back to its depth, `1 / (depth + 1)`.

### Full Examples

```sql
-- Simple graph traversal
MATCH (a:Person)-[:KNOWS]->(b:Person)
RETURN a.name, b.name

-- With similarity filter (RAG use case)
MATCH (doc:Document)
WHERE similarity(doc.embedding, $query) > 0.8
RETURN doc.title, doc.content
ORDER BY similarity() DESC
LIMIT 5

-- Multi-hop traversal
MATCH (a:Person)-[:KNOWS]->(b:Person)-[:WORKS_AT]->(c:Company)
WHERE a.department = 'engineering'
RETURN a.name, b.name, c.name
LIMIT 20

-- Variable-length paths
MATCH (start:Document)-[*1..3]->(end:Document)
WHERE start.topic = 'AI'
RETURN start.title, end.title

-- Bidirectional relationship
MATCH (a:Person)-[:COLLABORATES]-(b:Person)
RETURN a.name, b.name

-- Multiple relationship types
MATCH (p:Person)-[r:KNOWS|WORKS_WITH]->(q:Person)
RETURN p.name, q.name
LIMIT 10

-- Combined graph + vector + column (AIOps)
MATCH (incident:Ticket)-[:IMPACTS]->(service:Microservice)
WHERE similarity(incident.log_embedding, $error_vec) > 0.85
  AND incident.status = 'RESOLVED'
  AND service.criticality = 'HIGH'
RETURN incident.solution, service.name
ORDER BY similarity() DESC
LIMIT 3
```

### Scope and Requirements

**Collection Scope**: MATCH patterns operate within the current collection's
internal graph store. They do NOT traverse across different collections.

**Label Requirement**: Points must have a `_labels` array in their payload:

```json
{ "_labels": ["Product"], "name": "Headphones", "price": 99.99 }
```

**Edge Requirement**: Edges must exist in the collection's edge store. Create
them via `collection.add_edge()` (Rust/Python) or the REST API.

### Execution Strategies

The query planner automatically chooses the optimal strategy:

| Strategy | When Used | Description |
|----------|-----------|-------------|
| **GraphFirst** | Every other MATCH | Walk the pattern from every node its first node matches |
| **VectorFirst** | `LIMIT`, and a `similarity(start.field, $v) >`/`>=` threshold joined to WHERE by `AND` | Walk the pattern from the nodes nearest `$v`, nearest first |

Both strategies run the same walk: the whole pattern (labels, inline
properties, every hop), the whole WHERE (the `similarity()` leaf included),
each path its own row. VectorFirst only chooses where the walk starts, so it
returns the rows GraphFirst returns: it applies only when the nearest start
nodes are the ones the rows come from — one pattern, an explicit `LIMIT`, the
first `similarity()` leaf scoring the start node towards "closer", and any
`ORDER BY` being `similarity() DESC`. Its seeds grow until the walk has its
`LIMIT` of rows, the collection is exhausted, or the farthest seed fails the
threshold. No strategy runs both.

### REST API

```
POST /collections/{name}/match
Content-Type: application/json

{
  "query": "MATCH (a:Person)-[:KNOWS]->(b) WHERE similarity(a.vec, $v) > 0.8 RETURN a.name",
  "params": { "v": [0.1, 0.2, ...] }
}
```

---

## Introspection Statements (v3.4+)

### SHOW COLLECTIONS

Lists the collections the database has open, with their names and types. One
that another process has open is not among them; `GET /collections` names it in
`not_open`, and the CLI lists do on stderr.

```sql
-- List all collections
SHOW COLLECTIONS

-- With trailing semicolon
SHOW COLLECTIONS;
```

Returns one row per collection, each containing:

| Field | Type | Description |
|-------|------|-------------|
| `name` | string | Collection name |
| `type` | string | Collection type: `vector`, `graph`, or `metadata` |

### DESCRIBE COLLECTION

Returns metadata about a specific collection. The `COLLECTION` keyword is optional.

```sql
-- With COLLECTION keyword
DESCRIBE COLLECTION docs

-- Without COLLECTION keyword (equivalent)
DESCRIBE docs
```

Returns a single row with:

| Field | Type | Present When |
|-------|------|-------------|
| `name` | string | Always |
| `type` | string | Always (`vector`, `graph`, or `metadata`) |
| `dimension` | integer | Vector collections |
| `metric` | string | Vector collections |
| `point_count` | integer | All types |

Returns an error if the collection does not exist.

### EXPLAIN

Returns the execution plan of a read without running it.

```sql
-- Explain a simple query
EXPLAIN SELECT * FROM docs LIMIT 10

-- Explain a complex query
EXPLAIN SELECT * FROM docs WHERE vector NEAR $v LIMIT 10

-- Explain a graph pattern
EXPLAIN MATCH (a)-[:REL]->(b) RETURN a, b LIMIT 5

-- Explain an edge listing
EXPLAIN SELECT EDGES FROM docs

-- Explain a set operation: every operand is planned
EXPLAIN SELECT * FROM docs WHERE x < 3 UNION SELECT * FROM other WHERE x > 4
```

#### The contract

Core owns one EXPLAIN contract, and every surface answers it the same way:
core (`Database::explain_query_with_params`, `explain_analyze_query`, and the
statement text through `execute_query`), REST (`POST /query/explain`, and
`/query` for the statement text), Python (`Database.explain`,
`Database.explain_analyze`, and `Collection.explain` on the statement
retargeted onto the handle), WASM (`executeQuery("EXPLAIN …")`) and the
TypeScript SDK over either. The table
`conformance/explain_contract_cases.json` lists the cases; a conformance test
on each surface runs it.

| Statement | Plan (`EXPLAIN`) | `EXPLAIN ANALYZE` | Statement text `EXPLAIN <it>` |
|-----------|------------------|-------------------|-------------------------------|
| SELECT, aggregation, GROUP BY, JOIN, scalar subquery | planned | runs it, reports what ran | one row holding the plan |
| Compound (`UNION`, `UNION ALL`, `INTERSECT`, `EXCEPT`) | every operand planned, each under a `SetOperation` node | runs it | one row |
| MATCH | planned on the statistics of the collection it reads (its `_collection`, or the collection of the handle it runs on); a MATCH that names no collection is planned on the default statistics | runs it; a MATCH that names no collection is refused (`VELES-010`, `MATCH query requires a target collection`) | one row |
| SELECT EDGES | planned as a scan of the collection's edges | runs it | one row |
| `EXPLAIN <read>` given to the API | the read it carries is planned (one level is unwrapped) | runs that read | syntax error (`EXPLAIN EXPLAIN`) |
| INSERT, UPSERT, UPDATE, DELETE, INSERT/DELETE EDGE, CREATE, DROP, TRUNCATE, ALTER, CREATE/DROP INDEX, ANALYZE, FLUSH, TRAIN | refused: `EXPLAIN plans a read` | refused, nothing runs | syntax error |
| DESCRIBE, SHOW | refused: `nothing to plan` | refused | syntax error |
| A read no engine runs, whatever its parameters and rows (below) | refused, with the run's own code and words | refused, the same way | refused, the same way |
| A read naming a collection that does not exist (its `FROM`, a JOIN's other side, a set-operation operand, a scalar subquery's `FROM`, a MATCH's `_collection` or `@collection`, a SELECT EDGES collection) | refused: collection not found (`VELES-002`; REST answers 404 `VELESQL_COLLECTION_NOT_FOUND`) | refused, the same way | refused, the same way |

Every engine answers a missing collection by one rule
(`Query::ensure_reads_exist`): each collection the statement's read gate is
asked about must exist. A collection handle (Python `Collection.explain`)
reads its own collection only, so a read naming any other one, existing or
not, is refused at the handle's boundary first, with `VELES-010`.

What is refused before anything is read is what the statement alone decides,
by one rule the run and the plan both ask (`velesql::ensure_runnable`), so
`EXPLAIN` refuses such a statement exactly when its run does, with the same
code and words, in core and in the WASM executor alike:

- every `V0xx` rule, in the statement and in each scalar subquery it holds;
- vector predicates no search runs together: a `NEAR_FUSED` beside another
  vector predicate or under `OR` / `NOT`, two `SPARSE_NEAR` or one under
  `NOT`, a text `MATCH` AND-ed with a ranking other than a lone `NEAR`, two
  AND-ed text `MATCH`;
- `LET` beside an aggregate over a `SPARSE_NEAR`, a `NEAR_FUSED` or an
  exhaustive `similarity()` scan, or on a `MATCH` (given to
  a plan API: after the word `EXPLAIN` the grammar takes no `LET`);
- a JOIN with no single equality to match on (`USING (a, b)`), a text `MATCH`
  naming none of its sides, a `similarity()` of a joined side's own vector, and
  a vector predicate its FROM side cannot decide alone ([JOIN with Vector Search](#join-with-vector-search));
- a scalar subquery that selects anything but one column, groups its rows, or
  nests more than 8 deep;
- a `SELECT EDGES` `WHERE` outside `source = N`, `target = N`, `label = 'X'`
  and `AND`; in a `MATCH`, a text `MATCH` on a relationship or on an
  `@collection` node, and a text `MATCH` or a `similarity()` threshold whose
  qualifier names no node of the pattern.

What a run refuses for a value or for what a collection holds stays with the
run, and `EXPLAIN` plans the read: a parameter that is missing or cannot take
its value (`VELES-038`), a query vector of another dimension (`VELES-004`) or
on a collection without vectors (`VELES-015`), a `SPARSE_NEAR` on a
collection without the sparse index, a scalar subquery that returns several
rows or an array, a guard rail. A `MATCH` names its target by the
`_collection` parameter, so one that names none is of this kind too: it is
planned, and refused by the run, in core and in the browser engine (which
first reads the collection `graph`, when there is one).

The WASM executor also refuses, in a run and in its `EXPLAIN` alike, the
shapes core runs and it does not — a scalar subquery (`wasm_text` in the
table), a full-text `MATCH`, …
([the list](guides/WASM_VELESQL.md#what-is-rejected-and-how)) — and a
`SPARSE_NEAR` on a store without the index, which it knows without reading a
row.

Why writes are refused rather than planned: a write has no read plan, so a
plan of it would describe nothing that runs, and EXPLAIN ANALYZE runs the
statement it explains, so analyzing a write would perform the write. One rule
covers both: EXPLAIN plans reads. DESCRIBE and SHOW read metadata through no
planner path, so there is nothing to plan.

Parameters: a plan binds none. A parameter the statement names but the call
does not give is not an error for `EXPLAIN`, and a parameter the statement
does not name is ignored. `EXPLAIN ANALYZE` runs the statement, so it binds
the parameters the statement needs and fails with `VELES-038` when one is
missing; extra parameters are ignored there too.

Planned and executed path: plain `EXPLAIN` shows the path the planner
chooses. `EXPLAIN ANALYZE` returns that same plan and, beside it in
`actual_stats`, what ran: `actual_rows` is the number of rows the statement
returns (after `LIMIT`), and `executed_filter_strategy` names the filter
strategy the executor actually used (for example the exact pre-filter scan),
which can differ from the plan's estimated `filter_strategy`. When it is
reported is stated once, in `actual_stats` below.

Read access: EXPLAIN is a read of every collection the plan names, so it
passes the same read gate as the statement: a denied read refuses the plan
before any statistics are looked up.

Plan cache: running a SELECT caches its plan, and `cache_hit` says whether
EXPLAIN found the plan there. A plan-only EXPLAIN caches nothing, nor does a
MATCH or an aggregation, nor a statement holding a scalar subquery — neither
as written nor as its resolution rewrites it: its plan depends on values its
run resolves, so EXPLAIN of it is always a miss. EXPLAIN ANALYZE of a SELECT
runs it, and that run caches its plan as any run does. Execution never reads the cache: every run
plans its statement. A plan is
cached under what it depends on: the statement as the planner reads it, the
schema, and the write, index and analyze generations of the collections it
reads — `CREATE INDEX` and `DROP INDEX`, through VelesQL or a collection's
API, move the index generation, so the next plan reads the index set the
collection has.
A parameter is no part of a plan, except the `_collection` that names the
collection a MATCH reads: two `_collection` values are two plans. The name a
collection handle keeps for the `FROM` it scoped onto its collection is no
part of a plan either, so a handle's read and the same read through the
database share one cached plan; a column the statement qualifies with that
name stays part of its text.

#### Phase 2A enhancements (v1.13.0)

`EXPLAIN` output is now **stat-aware**: Filter nodes report a cardinality
estimate derived from column histograms (`ANALYZE` output) rather than a
hard-coded fallback, and join / sort cost factors are calibrated against
`CollectionStats::calibrated_cost_factors`. As a result, the `estimated_cost`
field returned in the plan tracks real execution time closely enough for
the CBO to decide between HNSW routing, bitmap pre-filter, and full scan
on the same query shape. Plan-cost consistency fixes (`#607` / `#608` /
`#609`) ensure a single query produces the same plan whether invoked via
the REST `/query/explain` endpoint, the CLI `.explain` command, or
`EXPLAIN ANALYZE`.

When `ORDER BY similarity(<col>, $q)` is present without `NEAR`, the plan
tree now explicitly surfaces the similarity-as-predicate routing decision
(see **Order by Similarity** above) — the `VectorSearch` node appears even
though the SQL text has no `NEAR`.

#### v3.2.0 — REST plan single-sourced from core

The REST `/query/explain` step list is now produced directly from the engine
plan via `QueryPlan::to_plan_steps()`, the same `PlanNode` tree the CLI
`.explain` renders — it is no longer reconstructed from the parsed AST. The
wire `operation` vocabulary is unchanged (additive): a full scan still reports
`FullScan` and joins still report `{Type}Join`. As a side effect, `GROUP BY`,
aggregation, `ORDER BY`, and `JOIN` steps now also appear in the CLI/Python
`to_tree()` output (previously only the REST view surfaced them), and an
indexed-equality predicate may surface an `IndexLookup` step.

Returns a single row with:

| Field | Type | Description |
|-------|------|-------------|
| `plan` | object | Structured query plan (JSON) |
| `tree` | string | Human-readable plan tree |

The `tree` field now surfaces additional context when the query uses `WITH`, `LET`, or `FUSION`
clauses:

- **`WITH` options** — `ef_search`, `mode`, `rerank`, `timeout_ms` are read from the `WITH` clause
  and displayed as-is (no longer hardcoded to 100 for `ef_search`).
- **`LET` bindings** — each named binding is listed under a `LET bindings:` node.
- **`FUSION` details** — strategy name, `k`, and per-source weights appear under a `FUSION:` node.

Example enriched output:

```
── VectorSearch (docs) ef_search=512
   ├── WITH options:
   │   ├── ef_search: 512
   │   ├── mode: accurate
   │   └── rerank: true
   ├── LET bindings:
   │   └── boost = vector_score * 1.5
   ├── FUSION: rrf (k=60, vector_weight=0.7, bm25_weight=0.3)
   ├── Filter (PreFilter)
   └── Limit 10
```

### EXPLAIN ANALYZE (v3.8+)

Executes the query with lightweight instrumentation and returns both the
estimated plan and actual execution statistics side-by-side. Unlike `EXPLAIN`
(which only plans), `EXPLAIN ANALYZE` runs the query to collect real metrics.

EXPLAIN ANALYZE executes the query, so it accepts what `EXPLAIN` plans,
reads only: a write is refused before anything runs (see **The contract**
above). `Collection::explain_analyze_query` reads that collection's rows alone:
it accepts what `Collection::execute_query` runs, or an `EXPLAIN` of it, and
refuses a SELECT EDGES, an aggregation, a JOIN and a scalar subquery
(`VELES-010`).

#### Invocation

`EXPLAIN ANALYZE` is **not a parsed VelesQL statement** — the grammar
accepts `EXPLAIN <read>` (a SELECT or compound query, a MATCH, a SELECT
EDGES). ANALYZE mode is requested at the API level:

- REST: `POST /query/explain` with `"analyze": true` in the request body.
- Rust API: `Database::explain_analyze_query(...)` /
  `Collection::explain_analyze_query(...)`.

```json
POST /query/explain
{
  "query": "SELECT * FROM docs WHERE vector NEAR $v LIMIT 10",
  "params": { "v": [0.1, 0.2, 0.3] },
  "analyze": true
}
```

#### Return Fields

The result includes the estimated plan (identical to `EXPLAIN`) plus:

| Field | Type | Description |
|-------|------|-------------|
| `plan` | object | Estimated query plan (same as EXPLAIN) |
| `actual_stats` | object | Top-level actual execution statistics |
| `node_stats` | array | Per-plan-node actual statistics |
| `cost_factors` | object \| null | Effective cost factors used for this plan (operation-by-operation cost weights). `null` when EXPLAIN is called without ANALYZE. |
| `calibration_source` | string \| null | Where the cost model picked its values: `"histogram"` if the collection's `ANALYZE` histogram was used, `"default"` otherwise. `null` without ANALYZE. |
| `feedback_calibration` | object \| null | Runtime CBO calibration from the EMA feedback loop (v1.15.0, issue #469 Phase 2). Present only once the loop has observed ≥ 10 vector queries on this collection. See subsection below. |

**`actual_stats` fields:**

| Field | Type | Description |
|-------|------|-------------|
| `actual_rows` | u64 | Number of rows returned by execution |
| `actual_time_ms` | f64 | Wall-clock execution time in milliseconds |
| `loops` | u64 | Number of execution iterations (always 1) |
| `nodes_visited` | u64 | For MATCH queries, an approximate (best-effort, lower-bound) graph-traversal node count (start nodes read + nodes reached by following edges); 0 for non-MATCH queries |
| `edges_traversed` | u64 | For MATCH queries, an approximate (best-effort, lower-bound) count of edges followed during traversal; 0 for non-MATCH queries |
| `traversal_counters_approximate` | bool | `true` when `nodes_visited` / `edges_traversed` are strategy-dependent approximations (a lower bound), not exact measured counts; `false` for non-graph queries where both counters are 0. |
| `executed_filter_strategy` | string \| absent | The filter strategy the executor **actually ran**, recorded at the dispatch site itself: `"pre-filtering (high selectivity)"` (the index search restricted to the bitmap of the rows the filter's secondary indexes match), `"pre-filtering (exact, brute-force scan)"` (the rows of that bitmap scored exactly, no index search: the bitmap is that small), `"post-filtering (low selectivity)"` (the index search, the filter checked on its candidates), or `"filter-first (exact scan of the rows the filter passes)"` — the filter evaluated on every row, only the rows it passes scored, which runs when the cost model finds that cheaper than an index search (a small collection, a selective filter) and when a filtered search's index answers fall short of its `LIMIT`. **The rule** (every surface's field links here): present exactly when a single SELECT ran a vector search whose rows a predicate decides — a metadata filter, the anchors of a graph `MATCH` predicate (the anchors are the bitmap), a `similarity()` threshold the index search ranks (its candidates post-filtered), and the base read of a JOIN, whose `NEAR` is post-filtered by a `WHERE` the joined rows answer — at every collection size, an empty one included. **Omitted** when none ran: a SELECT without `NEAR` or with an exact `similarity()` scan, a `NEAR` without a filter, a `NEAR` fused with a text `MATCH` and no other filter (the `MATCH` boosts the fusion, it filters nothing), an aggregation (a `NEAR` ranks nothing there, no vector search runs), a `NEAR` whose rows an `ORDER BY` reads by scanning them in order rather than by a filtered search, a MATCH, a compound query (several SELECTs, no single strategy). Unlike the plan's `filter_strategy` (an estimate), this is ground truth: comparing the two surfaces plan/execution divergence. |

> **Note:** `nodes_visited` / `edges_traversed` are an **approximate, best-effort
> lower bound** on the graph traversal across all MATCH strategies — not exact
> figures. For **GraphFirst** they are the start nodes read, not those an
> index or the lack of an edge rules out, plus the edges/nodes reached; for the similarity-anchored **VectorFirst** strategy
> they are the same counts over the seeded walk (its seeds as start nodes).

**`feedback_calibration` fields (v1.15.0+, EXPLAIN ANALYZE only):**

| Field | Type | Description |
|-------|------|-------------|
| `ms_per_cost_unit` | f64 | EMA-adjusted milliseconds per cost unit observed at runtime. Compares against the static default of `0.1 ms/unit`. Values consistently below `0.1` indicate the cost model is over-estimating latency; above indicate under-estimation. |
| `sample_count` | u64 | Number of vector query samples that produced this estimate. Low counts (< ~50) mean the EMA is still in warm-up; higher counts indicate a stable, deployment-specific calibration. |

The block is **omitted from the JSON** (via `skip_serializing_if`) when the
feedback loop has not yet warmed (< 10 samples for that collection) and on
plain `EXPLAIN` (no execution → no runtime samples).

See `crates/velesdb-core/src/velesql/explain/types.rs:160-180` for the
canonical type definition and `ExplainOutput::with_feedback_calibration`
for how the planner attaches it.

**`node_stats` entry fields:**

| Field | Type | Description |
|-------|------|-------------|
| `node_label` | string | Plan node type (e.g. "VectorSearch", "Filter") |
| `actual_time_ms` | f64 | **Estimated** (not measured) wall-clock time for this node, derived by distributing the plan-global `actual_time_ms` across nodes via fixed weight fractions. Heuristic until per-node instrumentation lands (#467). |
| `actual_rows_in` | u64 | **Estimated** (heuristic) rows entering this node, not a measured count. |
| `actual_rows_out` | u64 | **Estimated** (heuristic) rows leaving this node, not a measured count. |
| `loops` | u64 | Loop iterations for this node |
| `estimated` | bool | Always `true` until instrumented timing lands (#467): the `actual_*` row/time values above are heuristic estimates, not real per-node measurements. The `actual_` prefix is kept for API stability. |

**Filter plan fields (v3.9+):**

When histogram data is available, `Filter` plan nodes include additional fields:

| Field | Type | Description |
|-------|------|-------------|
| `estimated_rows` | u64? | Histogram-based cardinality estimate (selectivity × total_rows) |
| `estimation_method` | string? | `"histogram"`, `"cardinality"`, or `"no histogram"` |

#### Examples

Queries to analyze are passed in the `query` field of `/query/explain` with
`"analyze": true` (the `EXPLAIN` keyword itself must not be part of the string):

```json
// Analyze a vector search query
{ "query": "SELECT * FROM docs WHERE vector NEAR $v LIMIT 10",
  "params": { "v": [0.1, 0.2] }, "analyze": true }

// Analyze a filtered query
{ "query": "SELECT * FROM products WHERE category = 'tech' AND price > 50 LIMIT 20",
  "analyze": true }
```

After ≥ 10 vector queries against the same collection, the EMA feedback
loop (v1.15.0) attaches a `feedback_calibration` block:

```json
{
  "plan": { ... },
  "actual_stats": {
    "actual_rows": 10,
    "actual_time_ms": 1.234,
    "loops": 1,
    "nodes_visited": 0,
    "edges_traversed": 0
  },
  "node_stats": [ ... ],
  "cost_factors": { ... },
  "calibration_source": "histogram",
  "feedback_calibration": {
    "ms_per_cost_unit": 0.087,
    "sample_count": 42
  }
}
```

Read the block as: *"On this deployment, every CBO cost unit has cost
0.087 ms in practice (vs the 0.1 ms default) across the last 42 vector
queries"*. A persistent gap between estimated and actual time (the `⚠`
warning below) usually shows up here as `ms_per_cost_unit` drifting
significantly away from `0.1`.

#### CLI Usage

The CLI REPL provides the `.explain-analyze` command:

```
velesdb> .explain-analyze SELECT * FROM docs WHERE vector NEAR [0.1, 0.2, 0.3] LIMIT 10

Query Plan:
└─ VectorSearch
   ├─ Collection: docs
   ├─ ef_search: 100
   └─ Candidates: 10

Estimated cost: 0.050ms

Actual Statistics:
  Actual rows:      10
  Actual time:      1.234ms
  Loops:            1
  Nodes visited:    0
  Edges traversed:  0

Per-Node Statistics:
  VectorSearch:  1.173ms (rows: 10 → 10)
  Limit:         0.012ms (rows: 10 → 10)
```

When the estimated cost diverges from actual time by more than a fixed 10×
threshold (not a measurement), a `⚠` warning marker is displayed to highlight
potential cost model inaccuracies.

#### HTTP API

Send a POST to `/query/explain` with `"analyze": true` in the request body:

```json
{
  "query": "SELECT * FROM docs WHERE vector NEAR $v LIMIT 10",
  "params": { "v": [0.1, 0.2, 0.3] },
  "analyze": true
}
```

The response includes `actual_stats` and `node_stats` fields alongside the
plan. When `analyze` is `false` or absent, the endpoint behaves identically
to the existing EXPLAIN-only mode.

---

## DDL Statements (v3.3+) and Admin Statements (v3.5+)

### CREATE COLLECTION

Create vector, graph, or metadata-only collections.

#### Vector Collection

```sql
-- Minimal: dimension only (metric defaults to cosine)
CREATE COLLECTION docs (dimension = 768)

-- Explicit metric
CREATE COLLECTION docs (dimension = 768, metric = 'euclidean')

-- With storage quantization and HNSW parameters
CREATE COLLECTION docs (dimension = 768, metric = 'cosine')
  WITH (storage = 'sq8', m = 16, ef_construction = 200)

-- Dot product metric
CREATE COLLECTION embeddings (dimension = 384, metric = 'dotproduct')
```

#### Graph Collection

```sql
-- Schemaless graph with embeddings
CREATE GRAPH COLLECTION knowledge (dimension = 768, metric = 'cosine') SCHEMALESS

-- Schemaless pure graph (no embeddings)
CREATE GRAPH COLLECTION pure_graph

-- Typed graph with schema definition
CREATE GRAPH COLLECTION ontology (dimension = 768, metric = 'cosine') WITH SCHEMA (
  NODE Person (name: STRING, age: INTEGER),
  NODE Document (title: STRING, year: INTEGER),
  EDGE AUTHORED_BY FROM Person TO Document,
  EDGE CITED_BY FROM Document TO Document
)
```

#### Metadata Collection

```sql
-- No vectors, metadata-only storage
CREATE METADATA COLLECTION tags
```

#### CREATE Parameters

| Parameter | Type | Required | Default | Description |
|-----------|------|----------|---------|-------------|
| `dimension` | integer | Yes (vector/graph) | -- | Embedding dimension |
| `metric` | string | No | `cosine` | Distance metric: `cosine`, `euclidean`, `dotproduct` |

#### WITH Options

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `storage` | string | `full` | Storage mode: `full`, `sq8`, `binary`, `pq`, `rabitq` |
| `m` | integer | 16 | HNSW M parameter (max links per node) |
| `ef_construction` | integer | 200 | HNSW build-time expansion factor |

**What each `storage` mode does to the search path:**

| `storage` | Kind | Collection search path |
|-----------|------|------------------------|
| `full` | full-precision | f32 (baseline) |
| `sq8` | search-path mode | int8 traversal + exact f32 re-rank (Euclidean/Cosine; other metrics stay f32) |
| `binary` | full-precision | f32 — behaves as `full` today, no search-path change |
| `pq` | search-path mode | ADC-rescored (wired) |
| `rabitq` | search-path mode | quantized traversal (wired end-to-end) |

Choose `rabitq`, `sq8` (Euclidean/Cosine) or `pq` (via `TRAIN QUANTIZER`)
for a quantized search path. All quantized paths keep the f32 vectors for
exact re-ranking, so total resident memory does not shrink — for `rabitq`
and `sq8` it rises, because the codes are additive. What `rabitq` and `sq8`
do shrink is the *un-evictable* share: their f32 sits in a file-backed arena
the kernel can reclaim. Measured at 100 000 x 768-d, anonymous RSS falls 61%
while total RSS rises 11%. See `docs/guides/QUANTIZATION.md`.

#### Schema Type Names

| Type | Description |
|------|-------------|
| `STRING` | Text value |
| `INTEGER` | Integer value |
| `FLOAT` | Floating-point value |
| `BOOLEAN` | True/false value |
| `VECTOR` | Vector field (special) |

### DROP COLLECTION

```sql
-- Error if collection not found
DROP COLLECTION documents

-- No error if absent
DROP COLLECTION IF EXISTS documents
```

### Index Management (v3.5+)

Create or drop secondary metadata indexes on collection payload fields.
Secondary indexes use a BTree structure for O(log n) equality lookups on
metadata fields, accelerating WHERE-clause filters.

#### CREATE INDEX

```sql
-- Create a secondary index on a metadata field
CREATE INDEX ON docs (category)

-- Case-insensitive keywords
create index on docs (status)
```

Index creation is **idempotent** -- creating an index that already exists is a
no-op.

#### DROP INDEX

```sql
-- Remove a secondary metadata index
DROP INDEX ON docs (category)
```

Dropping a non-existent index succeeds silently (no error).

#### Notes

- Secondary indexes only apply to **metadata payload fields** (not vector data).
- Indexes accelerate equality filters in WHERE clauses (e.g., `WHERE category = 'tech'`).
- `CREATE INDEX` retroactively indexes all existing payloads for the field (a
  one-time backfill scan); the index is then maintained incrementally on
  subsequent upserts and deletes.
- Secondary index *definitions* persist: a `CREATE INDEX` records the field in
  `config.json` and the index is rebuilt from the stored payloads on the next
  open, so it survives a process restart (EPIC-081). `DROP INDEX` removes the
  field from `config.json`, so a dropped index does not reappear on restart.

### ANALYZE (v3.5+, histograms v3.9+)

Computes cost-based optimizer (CBO) statistics for a collection. The statistics
are cached in memory and persisted to disk (`collection.stats.json`).

```sql
-- Compute statistics for query optimizer
ANALYZE docs;
ANALYZE COLLECTION docs;   -- optional COLLECTION keyword
```

Returns a JSON payload with collection statistics including `total_points`,
`row_count`, `deleted_count`, `avg_row_size_bytes`, `payload_size_bytes`,
and per-field cardinality information.

#### Histogram Construction (v3.9+)

`ANALYZE` builds equi-depth histograms on Int, Float, and String columns to
enable accurate selectivity estimation for the CBO. Key characteristics:

- **Sampling**: up to 10,000 rows sampled per column (separate from the
  1,000-row payload stats sample).
- **Bucket count**: 64 buckets by default. Fewer buckets when distinct values
  < 64 (one bucket per distinct value).
- **String columns**: mapped to ordinal ranks (lexicographic sort order) for
  histogram construction.
- **Persistence**: histograms are serialized as part of `collection.stats.json`
  and restored on database startup.
- **Incremental maintenance**: upsert/delete operations update histogram bucket
  counts incrementally (O(log B) binary search). After 20% cumulative updates,
  the histogram is marked stale and a `debug!` log recommends re-running ANALYZE.
- **Backward compatibility**: new histogram fields use `#[serde(default)]` so
  pre-histogram stats files deserialize without error.

### TRUNCATE (v3.5+)

Deletes all rows from a collection without dropping the collection itself.
Unlike `DELETE FROM` which requires a `WHERE` clause, `TRUNCATE` removes
all data unconditionally.

```sql
-- Delete all rows
TRUNCATE docs;
TRUNCATE COLLECTION docs;   -- optional COLLECTION keyword
```

Returns a payload with `{"deleted_count": N}`; on a graph collection,
`{"deleted_nodes", "deleted_edges", "deleted_count"}`. Truncating an empty
collection succeeds with `deleted_count: 0`. `TRUNCATE` names no row, so it
asks no leave to read; how many rows it removed is a read all the same: to a
caller the read gate denies the collection, or narrows with a scope's filter,
it runs and returns no row. The collection structure (config, indexes)
is preserved after truncation.

### ALTER COLLECTION (v3.5+)

Modifies collection settings at runtime. Uses the same key-value option
syntax as `CREATE COLLECTION`.

```sql
-- Enable auto-reindex
ALTER COLLECTION docs SET (auto_reindex = true)

-- Disable auto-reindex
ALTER COLLECTION docs SET (auto_reindex = false)
```

**Supported options:**

| Option | Type | Description |
|--------|------|-------------|
| `auto_reindex` | boolean | Enable/disable automatic HNSW parameter tuning |

Unknown options are rejected with an error message listing supported options.
The change is applied to the live collection and persisted immediately, so it
survives a restart — the auto-reindex policy is restored automatically on the
next collection open. Setting `auto_reindex = false` keeps the policy attached
but disabled (preserving any previously configured thresholds for a symmetric
round-trip).

### FLUSH (v3.6+)

Persists collection data to disk. Supports fast flush (WAL only) and full flush
(includes index serialization). Can target all collections or a specific one.

```sql
-- Fast flush all collections (WAL only)
FLUSH

-- Full flush all collections (includes index serialization)
FLUSH FULL

-- Fast flush a specific collection
FLUSH docs

-- Full flush a specific collection
FLUSH FULL docs
```

Returns a payload with `{"status": "flushed", "full": true/false}`.

- **Fast flush** (`FLUSH`): Writes WAL data to disk. Fast but requires WAL replay
  on next startup if the process crashes before a full flush.
- **Full flush** (`FLUSH FULL`): Writes WAL data and serializes vector indexes.
  Slower but ensures fast startup without WAL replay. Recommended before
  graceful shutdown.

Flushing a nonexistent collection returns a `CollectionNotFound` error.
Flushing an empty database (no collections) succeeds with no error.

> **Note:** `full` (case-insensitive) is a reserved modifier for FLUSH. To flush a
> collection named `full`, use `FLUSH FULL full` or quote the identifier:
> `` FLUSH `full` ``.

---

## DML Statements (INSERT, UPDATE, DELETE)

### INSERT INTO (v3.2+, multi-row v3.5+)

Insert one or more rows into a collection. Column names are listed in parentheses,
followed by corresponding values. Multiple rows are separated by commas (v3.5+).

```sql
-- Insert a single row
INSERT INTO docs (id, title, category) VALUES (1, 'Getting Started', 'tutorial')

-- Insert with numeric values
INSERT INTO products (id, price, stock) VALUES (42, 29.99, 100)

-- Insert with boolean values
INSERT INTO flags (id, active, verified) VALUES (1, TRUE, FALSE)

-- Insert with NULL
INSERT INTO events (id, description, metadata) VALUES (10, 'system boot', NULL)

-- Insert with parameter-bound vector
INSERT INTO docs (id, vector, category) VALUES (1, $vector, 'test')

-- Multi-row insert (v3.5+)
INSERT INTO docs (id, vector, title) VALUES (1, $v1, 'Hello'), (2, $v2, 'World'), (3, $v3, 'Foo')
```

Column count must match value count **in every row**. Types are inferred from
literal values. Multi-row INSERT executes as a single batch `upsert()` call.

### UPSERT INTO (v3.5+)

Insert or update rows. Identical syntax to INSERT; semantically equivalent since
VelesDB's INSERT is always idempotent (existing IDs are overwritten). UPSERT
makes this intent explicit at the SQL level.

```sql
-- Single-row upsert
UPSERT INTO docs (id, vector, title) VALUES (1, $v, 'Updated')

-- Multi-row upsert
UPSERT INTO docs (id, vector, title) VALUES (1, $v1, 'A'), (2, $v2, 'B')
```

### UPDATE (v3.2+)

Update one or more fields in existing rows.

```sql
-- Update a single field
UPDATE docs SET status = 'archived' WHERE id = 42

-- Update multiple fields
UPDATE products SET price = 19.99, stock = 50 WHERE category = 'sale'

-- Update with boolean
UPDATE products SET featured = TRUE WHERE id = 1

-- Update without WHERE (updates all rows -- use with caution)
UPDATE products SET featured = FALSE
```

The WHERE clause is optional but strongly recommended.

### DELETE FROM (v3.3+)

Delete rows from a collection. The WHERE clause is **mandatory** to prevent
accidental full-collection deletion.

```sql
-- Delete by single ID
DELETE FROM docs WHERE id = 42

-- Delete by multiple IDs
DELETE FROM docs WHERE id IN (1, 2, 3)

-- Delete with string comparison
DELETE FROM logs WHERE level = 'debug'

-- Delete with compound condition
DELETE FROM events WHERE status = 'expired' AND created_at < 1000
```

> VelesQL rejects `DELETE FROM <collection>` without a WHERE predicate as a safety
> measure.

#### Which rows DML reads and writes

`UPDATE` and a `DELETE` whose `WHERE` does not name ids touch exactly the rows
a `SELECT` with the same `WHERE` reads: a vector collection's points with a
vector, a metadata collection's rows, and every stored node of a graph — one
with an embedding, a payload or both (`DELETE … WHERE id = …` removes the
named ids whatever they store, and so does `… WHERE docs.id = …` on `docs`).
A column a `SET` assigns is one name, never qualified: `SET docs.cat = 'x'` is
a syntax error, and a quoted `` `docs.cat` `` a field of that literal name. A
DML `WHERE` filters on metadata: a
`similarity()`, `NEAR`, graph `MATCH` or full-text `MATCH` predicate is refused
with `VELES-010`, checked before any `$name` is bound — so such a `WHERE` is
`VELES-010` even when its parameter is unbound, and an unbound parameter of a
metadata `WHERE` is `VELES-038`.

In core, a row whose payload is stored and cannot be read — the system fails
the read, or its bytes are damaged — is not a row without a payload. An
`UPDATE`, or a `DELETE` whose `WHERE` does not name ids, that has to read it
fails with the error of the read (`VELES-011`). Every row is read before one is
written, so a statement over several rows of which one cannot be read changes
none of them. The rows it has to read are those `WHERE id = …` names, those a secondary index
narrows the `WHERE` to, or else every row of the collection; a warning in the log
names the one that failed. A row whose bytes are damaged can still be removed by
`DELETE … WHERE id = …` or stated again by an `UPSERT`, which decide nothing on
its payload. A `SELECT` still answers such a row, without its payload.

Where a scope's filter narrows what the caller reads, no `UPDATE` or `DELETE` of
theirs takes such a row, not even under a scope that is decided on the id alone:
whether its `WHERE` names the row's id or not, the statement leaves the row as
it is, does not count it, and answers as for an id no row has. Only the log says
that a row was left out. A `SELECT` decides the scope on the row without its
payload: `tenant IS NULL` and `id < 4` can hold for it, `tenant = 'a'` and
`NOT (tenant = 'a')` cannot.

Two things a statement cannot promise. Damage that is there when a collection is
opened can go unseen: the open skips a payload whose checksum is wrong, with a
warning in the log, and the row reads with the payload it had before that one,
or with none; a statement takes that for what the row holds. And the rows of an
`UPDATE` are written together: once it has returned, all of them are, and one
that returns an error leaves the rows as they were, but a process that stops, or
a power cut, before it returns can leave a part of them written
(`docs/CONCURRENCY_MODEL.md`, "What a row write is after a crash", which also
says when a refused write is not yet taken back on disk).

Other writes may change the rows a statement selected before it writes them.
An `UPDATE`, and a `DELETE` whose `WHERE` names no ids, then takes such a row
as that write left it: the `WHERE` is judged on it again, and the `SET` list
applied to it. Two `UPDATE`s of one row that assign different columns both
stay; a row that no longer matches, or that was deleted or has expired, is left
as it is and not counted. A row that starts to match once the rows were
selected is not written. A `DELETE` that names its ids removes them whatever
they hold.

Each row is written by what it stores. The `vector` column is required in
a vector collection (`VELES-010` without it) and refused in a metadata
collection or a graph without embeddings (`VELES-014`, as the collection API
refuses a vector written where none is stored). In a graph with embeddings it
is optional: an `INSERT` or `UPSERT` without it writes the node's payload and
leaves its vector store alone — a new node has no embedding (the node `INSERT
NODE` writes), an existing one keeps the embedding it has — and `UPDATE … SET
vector = $v` attaches one, its dimension checked (`VELES-004`). A row without a
vector never reaches the vector store. An `UPDATE` changes the columns it
assigns and nothing else: a row keeps its sparse vectors, which no VelesQL
column names, and its vector, which is stored and indexed again only when the
`SET` list names it, while an `INSERT` or `UPSERT` states the row and leaves it
none. `INSERT`, `UPSERT` and `UPDATE` return
the rows they leave stored, as a `SELECT` reads them back: a row written
without a vector returns the embedding its node kept. In core the read-back
follows the write, one row per row written, in statement order: a row already
TTL-expired, or deleted by a concurrent write in between, is left out; an id
the statement wrote twice is returned twice, both times as finally stored;
and no returned row carries sparse vectors. A `vector` the statement binds is always a vector of the
collection's dimension: an empty one is refused with `VELES-004`, on a graph
as on a vector collection — only a row without the column is a row without a
vector.

**A VelesQL statement that selects what it writes reads its target.** The
read gate decides it before anything is written, whatever the statement would
have found:

- An `UPDATE` or a `DELETE` selects rows, with a `WHERE` or without one: a
  `SELECT` of the target. A denial refuses the statement with the observer's
  error, as it refuses the `SELECT`. A scope joins the `WHERE`: a row outside
  it is neither written nor counted, as if it were not there. Nor is a row
  whose stored payload cannot be read ("Which rows DML reads and writes").
- A `DELETE EDGE` selects an edge: the read `SELECT EDGES` makes. A denial
  refuses it, and so does a scope with a filter (`VELES-009`), which edges
  have no row to apply to.
- An `INSERT` or an `UPSERT` states its rows and selects none, so the write
  gate alone (`on_dml_mutation_request`) decides it. An `UPSERT` over a row
  outside the caller's scope writes it: a refusal would say that the row
  exists. `INSERT NODE` and `INSERT EDGE` select nothing either; the check
  that an edge's endpoints exist (`VELES-022`) is on ids the caller states.
- What a scalar subquery reads is decided on the collection it reads, in any
  statement.

What an `INSERT`, an `UPSERT` or an `UPDATE` returns of the rows it leaves
stored is a read of whole rows. A caller the gate allows without a filter gets
the rows; any other caller whose statement runs gets one row,
`{"affected_count": N}`: the number of rows the statement wrote — those an
`INSERT` states, those of the caller's scope an `UPDATE` selects — never a
row, and never an error once the write is done. An observer that fails refuses
the statement before anything is written. A `DELETE` returns no row in core.
The WASM executor, whose gate allows or denies and has no scope, returns the
count of every write that runs.

### INSERT EDGE (v3.3+)

Insert a labeled edge between two nodes of a collection. Vector, graph and
metadata collections share one edge store, so every collection type accepts
`INSERT EDGE`, `DELETE EDGE` and `SELECT EDGES`; in a vector or metadata
collection the nodes are its points.

```sql
-- Basic edge insertion
INSERT EDGE INTO knowledge (source = 1, target = 2, label = 'AUTHORED_BY')

-- With explicit edge ID
INSERT EDGE INTO knowledge (id = 10, source = 1, target = 2, label = 'KNOWS')

-- With edge properties
INSERT EDGE INTO knowledge (source = 1, target = 2, label = 'AUTHORED_BY')
  WITH PROPERTIES (year = 2026, confidence = 0.95)

-- With ID and properties
INSERT EDGE INTO kg (id = 20, source = 2, target = 3, label = 'KNOWS')
  WITH PROPERTIES (weight = 0.9)
```

#### Edge Parameters

| Parameter | Type | Required | Description |
|-----------|------|----------|-------------|
| `source` | integer | Yes | Source node ID |
| `target` | integer | Yes | Target node ID |
| `label` | string | Yes | Edge relationship type |
| `id` | integer | No | Explicit edge ID (auto-generated if omitted) |

WITH PROPERTIES accepts key-value pairs (strings, integers, or floats).

> `source` and `target` must already exist as nodes (created via
> `INSERT NODE` or a point upsert) before `INSERT EDGE` — an edge to a
> node that was never created is rejected with `NodeNotFound` (#1442),
> since `SELECT NODES` / MATCH resolve nodes from what the collection
> stores under an id (a vector, a payload or both), not the edge store.

### DELETE EDGE (v3.3+)

Remove an edge by its ID from a collection of any type. It reads the edge it
removes: the read gate decides it as `SELECT EDGES` (see
[Which rows DML reads and writes](#which-rows-dml-reads-and-writes)).

```sql
DELETE EDGE 123 FROM knowledge;
DELETE EDGE 10 FROM kg;
```

### SELECT EDGES (v3.5+)

Query edges from a collection of any type with optional filtering by source node,
target node, or edge label.

```sql
-- All edges
SELECT EDGES FROM kg LIMIT 100

-- Outgoing edges from a node
SELECT EDGES FROM kg WHERE source = 1

-- Incoming edges to a node
SELECT EDGES FROM kg WHERE target = 2

-- Edges by label
SELECT EDGES FROM kg WHERE label = 'KNOWS'

-- Combined: outgoing with label
SELECT EDGES FROM kg WHERE source = 1 AND label = 'KNOWS'
```

Each result contains a JSON payload with `edge_id`, `source`, `target`, `label`,
and `properties` fields.

> **Limitation:** WHERE supports at most two conditions combined with AND. Three-condition
> queries like `WHERE source = 1 AND label = 'X' AND target = 2` are not supported.
> Use two-condition AND and filter results client-side if needed.

### INSERT NODE (v3.5+)

Insert or update a node's payload in a graph collection. `INSERT NODE` is
graph-only: in a vector or metadata collection a node is a point, written with
`INSERT INTO`/`UPSERT`; there it fails with `VELES-018` (graph not supported),
naming the collection's type.

```sql
-- With JSON payload
INSERT NODE INTO kg (id = 42, payload = '{"name": "Alice", "_labels": ["Person"]}')

-- With inline fields (collected into a JSON object)
INSERT NODE INTO kg (id = 10, name = 'Bob', age = 30)
```

If a node with the given `id` already exists, the payload is replaced (upsert
semantics).

---

## TRAIN QUANTIZER Command (v2.2+)

Explicitly train a Product Quantizer on a collection's vector data.

### Syntax

```text
TRAIN QUANTIZER ON <collection> WITH (<parameters>)
```

### Parameters

| Parameter | Type | Default | Description |
|-----------|------|---------|-------------|
| `m` | integer | -- (required for `pq`/`opq`) | Number of subspaces (ignored by `rabitq`/`sq8`) |
| `k` | integer | 256 | Codebook size per subspace (`pq`/`opq` only) |
| `type` | string | `pq` | Quantizer type: `pq`, `opq`, `rabitq`, `sq8` |
| `oversampling` | integer | -- | Training oversampling ratio |
| `sample` | integer | -- | Number of vectors to sample |
| `force` | boolean | false | Force retrain if exists |

Any other key is refused with `VELES-028` (invalid quantizer configuration),
naming the key and the supported list: a misspelt parameter fails instead of
silently falling back to its default. OPQ is `type = opq`; there is no `opq`
key.

### Examples

```sql
-- Train with standard parameters
TRAIN QUANTIZER ON my_embeddings WITH (m = 8, k = 256)

-- Higher compression (more subspaces)
TRAIN QUANTIZER ON large_collection WITH (m = 16, k = 256)

-- Finer codebooks
TRAIN QUANTIZER ON precision_collection WITH (m = 8, k = 512)

-- With quantizer type
TRAIN QUANTIZER ON vectors WITH (m = 16, k = 256, type = opq)

-- Force retrain with oversampling
TRAIN QUANTIZER ON my_coll WITH (m = 8, k = 256, oversampling = 4, force = true)

-- Semicolons optional
TRAIN QUANTIZER ON my_collection WITH (m = 8, k = 256);
```

### Notes

- Training is explicit -- it does not happen automatically.
- The collection must contain enough vectors (recommended: at least `k`).
- Re-training overwrites the existing quantizer.
- OPQ can be enabled via the `type` parameter.
- Trained quantizers are persisted in the collection directory
  (`codebook.pq` for PQ/OPQ, rotation included; `rabitq.idx` for RaBitQ;
  `sq8.idx` for SQ8) and restored on database open: the PQ cache and the
  RaBitQ/SQ8 encodings are rebuilt by re-encoding the stored vectors (O(n)
  at open).
- `type = rabitq` and `type = sq8` also install the trained quantizer into
  the live index when the collection was created with the matching storage
  mode. For collections created with another storage mode, training
  persists the artifact and flips the collection's storage mode; the
  quantized backend takes effect at the next open.
- `type = sq8` is accepted only on Euclidean and Cosine collections — the
  int8 traversal distance cannot preserve the ordering of the other
  metrics, and training on them is rejected.

---

## Agent Memory VelesQL Queries (v3.2+)

The Agent Memory SDK creates three internal collections queryable via VelesQL:

### Semantic Memory (`_semantic_memory`)

```sql
SELECT * FROM _semantic_memory
WHERE vector NEAR $query_embedding
LIMIT 10 WITH (mode = 'accurate')
```

Payload fields: `content` (string).

### Episodic Memory (`_episodic_memory`)

```sql
-- Recent events (last 24h)
SELECT * FROM _episodic_memory
WHERE timestamp > 1711234567
ORDER BY timestamp DESC
LIMIT 20

-- Similarity search on events
SELECT * FROM _episodic_memory
WHERE vector NEAR $query_embedding
LIMIT 5
```

Payload fields: `description` (string), `timestamp` (integer, Unix epoch).

### Procedural Memory (`_procedural_memory`)

```sql
SELECT * FROM _procedural_memory
WHERE confidence > 0.7
ORDER BY confidence DESC
LIMIT 10
```

Payload fields: `name` (string), `steps` (array), `confidence` (float),
`usage_count` (integer), `created_at` (integer), `last_used_at` (integer).

> **ACT-R activation decay (v1.15.0, opt-in).** When the surrounding
> `ProceduralMemory` is built with
> `ProceduralMemory::with_activation_decay(d)` (Phase 1 of
> [#433](https://github.com/cyberlife-coder/VelesDB/issues/433)), the
> `confidence` value returned by recall queries is **adjusted on read**
> by an ACT-R base-level activation decay
> (`c_effective = c_stored × (Δt^-d)`, Anderson 1996, default `d ≈ 0.5`).
> The stored value is unchanged — VelesQL filters and `ORDER BY` see the
> decayed (effective) confidence. Queries written before v1.15.0 keep
> working unchanged because the strategy is opt-in.

### Convenience API (Rust/Python)

```rust
let results = agent_memory.query_semantic(
    "SELECT * FROM _semantic_memory WHERE vector NEAR $v LIMIT 5",
    &params,
)?;
```

All three subsystems support: vector NEAR, payload filters, ORDER BY,
LIMIT/OFFSET, WITH options, LET bindings, and USING FUSION.

VelesQL queryability of agent memory collections is verified by BDD integration
tests (`tests/bdd/agent_memory.rs`) that exercise the full
`Database::execute_query` pipeline, and by unit tests in
`src/agent/velesql_bridge_tests.rs` that test the `Collection::execute_query_str`
path.

---

## Value Types

### Strings

Single-quoted. To include a single quote, double it (`''`):

```text
'hello world'
'O''Brien'                -- produces: O'Brien
'It''s a ''test'''        -- produces: It's a 'test'
''                        -- empty string
```

Unicode characters are fully supported:

```text
'日本語テキスト'
'🚀 Launch'
```

> **Warning**: Backslash escaping (`\'`) is **not** supported. Always use `''`.

### Numbers

```text
42            -- integer
3.14          -- float
-100          -- negative integer
-0.5          -- negative float
```

### Booleans

```text
TRUE
FALSE
```

Case-insensitive: `true`, `True`, `TRUE` are all equivalent.

### Vectors

```text
[0.1, 0.2, 0.3, 0.4]           -- literal vector (dense)
$query_vector                    -- parameter reference
```

### Sparse Vectors

```text
{0: 0.9, 14: 0.7, 256: 0.5}   -- literal sparse vector
$sparse_query                    -- parameter reference
```

### NULL

```text
NULL
```

### Temporal Values

```text
NOW()                            -- current Unix timestamp
INTERVAL '7 days'               -- time duration
NOW() - INTERVAL '24 hours'     -- temporal arithmetic
```

---

## Parameters

Use `$name` syntax for parameterized queries. Parameters are resolved at runtime
from the query context.

```sql
SELECT * FROM docs WHERE vector NEAR $query_vector AND category = $cat LIMIT 10
```

Parameters can be used for:
- Vectors: `$v`, `$query_embedding`
- Sparse vectors: `$sparse`, `$sv`
- Scalar values: `$category`, `$min_price`

---

## Execution Surfaces & CLI REPL Limitations

VelesQL is accepted by the REST API (`velesdb-server`), the language SDKs, and
the interactive CLI REPL (`velesdb-cli`). The grammar is identical across all
three, but the **CLI REPL has two execution limitations** a newcomer should know:

- **Parameterized vector search is not executed in the REPL.** A query whose
  `WHERE` uses `vector NEAR $param` (or `MATCH ... $param`) prints
  *"Vector search with $parameter requires REST API"* and returns **zero rows** —
  the REPL has no way to bind an external vector. Use an **inline vector literal**
  (`WHERE vector NEAR [0.1, 0.2, 0.3]`), a metadata-only query, or the REST API
  with the parameter supplied in the request body.
- **`MATCH` requires an active collection.** Run `.use <collection_name>` first;
  otherwise the REPL reports *"MATCH queries require an active collection"*.

These limitations are specific to the REPL; the REST API and SDKs execute both
parameterized vector search and `MATCH` normally.

### Divergences from standard SQL

- **Bare table aliases reserve clause keywords**: `FROM docs d` and
  `FROM docs AS d` are both accepted and equivalent, but a bare alias may not
  be a clause keyword (`WHERE`, `LIMIT`, `JOIN`, `UNION`, ...) — quote it with
  backticks to use one anyway.
- **`vector` and `score` are reserved keywords**, not free payload field names —
  `vector NEAR ...` and `score` in aggregates/ordering refer to the query vector
  and the computed similarity score.

---

## Identifier Quoting

### Reserved Keywords

The following keywords cannot be used as identifiers without quoting:

| Category | Keywords |
|----------|----------|
| Query structure | `SELECT`, `FROM`, `WHERE`, `AS` |
| Logical operators | `AND`, `OR`, `NOT` |
| Comparison operators | `IN`, `BETWEEN`, `LIKE`, `ILIKE`, `MATCH` |
| NULL handling | `IS`, `NULL` |
| Boolean literals | `TRUE`, `FALSE` |
| Pagination | `LIMIT`, `OFFSET` |
| Sorting | `ORDER`, `BY`, `ASC`, `DESC` |
| Aggregation | `GROUP`, `HAVING` |
| Vector operations | `NEAR`, `NEAR_FUSED`, `SPARSE_NEAR`, `SIMILARITY` |
| Extensions | `FUSE`, `TRAIN`, `QUANTIZER`, `WITH` |
| DDL | `CREATE`, `DROP`, `COLLECTION`, `GRAPH`, `METADATA` |
| Graph/DML | `EDGE`, `SCHEMALESS`, `SCHEMA`, `NODE`, `PROPERTIES` |
| Conditional | `IF`, `EXISTS` |
| DML | `INSERT`, `INTO`, `UPDATE`, `SET`, `DELETE`, `VALUES` |
| Set operations | `UNION`, `ALL`, `INTERSECT`, `EXCEPT` |
| JOINs | `JOIN`, `INNER`, `LEFT`, `RIGHT`, `FULL`, `OUTER`, `ON`, `USING` |
| Bindings | `LET`, `RETURN`, `MATCH` |
| Temporal | `NOW`, `INTERVAL` |
| Misc | `DISTINCT`, `COUNT`, `SUM`, `AVG`, `MIN`, `MAX`, `FIRST`, `CONTAINS` |

### Quoting Styles

To use reserved keywords or special characters as identifiers, quote them:

**Backtick quoting** (MySQL-style):

```sql
SELECT `select`, `from`, `order` FROM docs
```

**Double-quote quoting** (SQL standard):

```sql
SELECT "select", "from", "order" FROM docs
```

**Mixed styles** in the same query:

```sql
SELECT `select`, "order" FROM my_table WHERE `limit` > 10
```

### Escaping Quotes Inside Identifiers

Double the quote character to include it:

```sql
-- Column named: col"name
SELECT "col""name" FROM docs
```

### Examples

```sql
-- Reserved keyword as collection name
SELECT * FROM `order`

-- Reserved keywords in WHERE
SELECT * FROM docs WHERE `select` = 'value' AND `from` LIKE '%pattern%'

-- Reserved keywords in ORDER BY
SELECT * FROM docs ORDER BY `order` ASC

-- Reserved keywords in GROUP BY
SELECT `group`, COUNT(*) FROM docs GROUP BY `group`

-- Reserved keyword as alias
SELECT id AS `select` FROM docs
```

---

## Default Values Reference

| Feature | Default | Notes |
|---------|---------|-------|
| LIMIT | 10 (every SELECT form) | Exceptions: `MATCH ... RETURN` and compound queries (UNION/INTERSECT/EXCEPT) have no implicit `LIMIT 10`; on a `Database`, one that would return more than `search.max_results` rows (1,000 by default) is refused with `VELES-027`. Always specify LIMIT for exhaustive retrieval |
| OFFSET | 0 | |
| ORDER BY direction | ASC | Explicit DESC recommended for similarity |
| metric (CREATE) | cosine | |
| storage (CREATE) | full | full = no quantization |
| m (HNSW) | 16 | |
| ef_construction | 200 | |
| WITH mode | balanced | |
| USING FUSION strategy | rrf | |
| USING FUSION k | 60 | |
| ef_search | Depends on mode | fast=96, balanced=160, accurate=512; perfect has none (exhaustive scan) |

---

## Error Handling

VelesQL returns structured errors:

| Error Type | Description |
|------------|-------------|
| `SyntaxError` | Invalid query syntax |
| `SemanticError` | Valid syntax but invalid semantics |
| `CollectionNotFound` | Referenced collection doesn't exist |
| `ColumnNotFound` | Referenced column doesn't exist |
| `TypeMismatch` | Incompatible types in comparison |
| `Timeout` | Query exceeded timeout_ms |

---

## Quick Reference

### Statement Types

| Statement | Purpose | Example |
|-----------|---------|---------|
| `SELECT` | Query data | `SELECT * FROM docs WHERE vector NEAR $v LIMIT 10` |
| `MATCH` | Graph traversal | `MATCH (a)-[:KNOWS]->(b) RETURN a.name` |
| `INSERT INTO` | Add rows (multi-row) | `INSERT INTO docs (id, title) VALUES (1, 'A'), (2, 'B')` |
| `UPSERT INTO` | Insert or update rows | `UPSERT INTO docs (id, title) VALUES (1, 'Updated')` |
| `UPDATE` | Modify rows | `UPDATE docs SET status = 'done' WHERE id = 1` |
| `DELETE FROM` | Remove rows | `DELETE FROM docs WHERE id = 42` |
| `INSERT EDGE` | Add graph edge | `INSERT EDGE INTO kg (source=1, target=2, label='REL')` |
| `DELETE EDGE` | Remove graph edge | `DELETE EDGE 123 FROM kg` |
| `SELECT EDGES` | Query graph edges | `SELECT EDGES FROM kg WHERE source = 1 LIMIT 10` |
| `INSERT NODE` | Add/update node payload | `INSERT NODE INTO kg (id = 42, payload = '{"name": "Alice"}')` |
| `CREATE COLLECTION` | Create collection | `CREATE COLLECTION docs (dimension=768)` |
| `DROP COLLECTION` | Delete collection | `DROP COLLECTION IF EXISTS docs` |
| `CREATE INDEX` | Add metadata index | `CREATE INDEX ON docs (category)` |
| `DROP INDEX` | Remove metadata index | `DROP INDEX ON docs (category)` |
| `TRAIN QUANTIZER` | Train compression | `TRAIN QUANTIZER ON docs WITH (m=8, k=256)` |
| `SHOW COLLECTIONS` | List collections | `SHOW COLLECTIONS` |
| `DESCRIBE` | Collection metadata | `DESCRIBE COLLECTION docs` |
| `EXPLAIN` | Query plan | `EXPLAIN SELECT * FROM docs LIMIT 10` |

### WHERE Operators

| Operator | Syntax | Example |
|----------|--------|---------|
| NEAR | `vector NEAR $v` | `WHERE vector NEAR $query` |
| SPARSE_NEAR | `vector SPARSE_NEAR $v` | `WHERE vector SPARSE_NEAR $sparse` |
| NEAR_FUSED | `vector NEAR_FUSED [$v1,$v2]` | `WHERE vector NEAR_FUSED [$a, $b]` |
| similarity() | `similarity(field, $v) op N` | `WHERE similarity(emb, $v) > 0.8` |
| MATCH (text) | `column MATCH 'text'` | `WHERE content MATCH 'database'` |
| CONTAINS_TEXT | `column CONTAINS_TEXT 'literal'` | `WHERE name CONTAINS_TEXT 'rust'` (case-insensitive, no BM25 ranking) |
| CONTAINS (array) | `column CONTAINS value` | `WHERE tags CONTAINS 'rust'` |
| `=` `!=` `<>` `>` `>=` `<` `<=` | `column op value` | `WHERE price > 100` |
| IN / NOT IN | `column [NOT] IN (values)` | `WHERE id IN (1, 2, 3)` |
| BETWEEN | `column BETWEEN low AND high` | `WHERE price BETWEEN 50 AND 200` |
| LIKE / ILIKE | `column [I]LIKE 'pattern'` | `WHERE title LIKE 'rust%'`, `WHERE name ILIKE '%rust%'` |
| IS NULL / IS NOT NULL | `column IS [NOT] NULL` | `WHERE email IS NOT NULL` |
| Scalar subquery | `column op (SELECT … )` | `WHERE views > (SELECT AVG(views) FROM stats)` — executed and substituted as a literal; **correlated** subqueries rejected with V010 (SubqueryNotExecutable) |
| Graph match predicate | `MATCH (...)` in WHERE | `WHERE MATCH (a:Person)-[:KNOWS]->(b) AND a.id = $u` |
| GEO_DISTANCE | `GEO_DISTANCE(col, lat, lng) op meters` | `WHERE GEO_DISTANCE(location, 48.8566, 2.3522) < 500` |
| GEO_BBOX | `GEO_BBOX(col, lat_min, lng_min, lat_max, lng_max)` | `WHERE GEO_BBOX(location, 48.8, 2.3, 48.9, 2.4)` |

### Geospatial Functions

#### GEO_DISTANCE

Computes the great-circle distance in meters, on a sphere of radius 6,371 km, between a GeoPoint column value and a reference coordinate pair. The distance uses the spherical Vincenty formula, accurate for every pair of points, antipodes included.

```sql
SELECT * FROM places WHERE GEO_DISTANCE(location, 48.8566, 2.3522) < 500;
SELECT * FROM places WHERE GEO_DISTANCE(location, 48, 2) >= 1000;
```

- Coordinates accept both float (`48.8566`) and integer (`48`) literals.
- Returns distance in meters (SI unit).
- Null GeoPoint values are excluded from results.
- Non-GeoPoint or non-existent columns return empty results (no error).
- Combinable with AND, OR, NOT, and other WHERE operators.
- `=` and `!=` follow one rule: two distances are equal when they agree to
  the millimetre (they differ by less than 1 mm). `<`, `<=`, `>`, `>=`
  compare exactly.
- A point whose latitude is outside `[-90, 90]` or longitude outside
  `[-180, 180]`, in the row or in the query, has no distance: the comparison
  matches no row under any operator, `!=` included, as for a null GeoPoint.

#### GEO_BBOX

Tests whether a GeoPoint column value falls within a latitude/longitude bounding box (inclusive).

```sql
SELECT * FROM places WHERE GEO_BBOX(location, 48.8, 2.3, 48.9, 2.4);
```

- All four coordinate parameters accept float and integer literals.
- Boundary is inclusive: points exactly on the edge are included.
- Inverted coordinates (`lat_min > lat_max`) return empty results.
- Null GeoPoint values are excluded from results.

### Clauses

| Clause | Purpose | Example |
|--------|---------|---------|
| `FROM ... AS` | Source with alias | `FROM docs AS d` |
| `WHERE` | Filter conditions | `WHERE status = 'active'` |
| `ORDER BY ... ASC/DESC` | Sort results | `ORDER BY similarity() DESC` |
| `LIMIT N` | Cap result count | `LIMIT 10` |
| `OFFSET N` | Skip first N results | `OFFSET 20` |
| `GROUP BY` | Aggregate grouping | `GROUP BY category` |
| `HAVING` | Filter groups | `HAVING COUNT(*) > 5` |
| `JOIN ... ON` | Combine collections | `JOIN users ON docs.author_id = users.id` |
| `WITH (...)` | Search options | `WITH (mode = 'accurate')` |
| `USING FUSION(...)` | Hybrid strategy | `USING FUSION(strategy = 'rrf')` |
| `LET x = expr` | Score binding | `LET score = 0.7 * vector_score` |
| `DISTINCT` | Deduplicate | `SELECT DISTINCT category FROM docs` |

### Aggregate Functions

| Function | Description | Example |
|----------|-------------|---------|
| `COUNT(*)` | Count rows | `SELECT COUNT(*) FROM docs` |
| `COUNT(col)` | Count non-null | `SELECT COUNT(email) FROM users` |
| `SUM(col)` | Sum values | `SELECT SUM(price) FROM orders` |
| `AVG(col)` | Average value | `SELECT AVG(rating) FROM reviews` |
| `MIN(col)` | Minimum value | `SELECT MIN(created_at) FROM logs` |
| `MAX(col)` | Maximum value | `SELECT MAX(score) FROM results` |
| `MAX(score)` | Max similarity in group | `SELECT MAX(score) AS rel FROM chunks ... GROUP BY parent_id` |
| `AVG(score)` | Mean similarity in group | `SELECT AVG(score) AS avg FROM chunks ... GROUP BY parent_id` |
| `FIRST(col)` | Value from best chunk | `SELECT FIRST(text) AS excerpt FROM chunks ... GROUP BY parent_id` |

### Value Types

| Type | Syntax | Example |
|------|--------|---------|
| String | `'single quotes'` | `'hello world'` |
| Integer | digits | `42`, `-7` |
| Float | digits.digits | `3.14`, `-0.5` |
| Boolean | `TRUE` / `FALSE` | `TRUE` |
| NULL | `NULL` | `NULL` |
| Vector | `[floats]` | `[0.1, 0.2, 0.3]` |
| Sparse Vector | `{idx: val}` | `{12: 0.8, 45: 0.3}` |
| Parameter | `$name` | `$query_vector` |
| Temporal | `NOW()`, `INTERVAL` | `NOW() - INTERVAL '7 days'` |

An integer literal is an `i64`, or a `u64` above `i64::MAX`; past `u64::MAX`
it reads as a float. A numeric literal too large for an `f64` (past about
309 digits) is refused at parse time with "Numeric literal out of range":
an infinity has no JSON form, so no literal stands for one.

### Score Variables (for ORDER BY and LET)

| Variable | Reads |
|----------|-------|
| `vector_score` | The dense similarity, on a row a dense search scored |
| `bm25_score` | The BM25 score, on a row a text `MATCH` scored |
| `sparse_score` | Never recorded as a component; on a `SPARSE_NEAR` row it reads the primary (sparse) score |
| `graph_score` | Reserved, never recorded |
| `fused_score` | The row's primary score, fused or not |
| `similarity()` | The row's primary score; refused (`V006`) where no vector search runs |

On a row the engine tagged with no component (`SPARSE_NEAR`, `NEAR` +
`SPARSE_NEAR`, `NEAR_FUSED`, a graph `MATCH`), every component variable reads
the row's primary score: see [Score Variables](#score-variables) for the table
by statement.

The rule is in [Score Variables](#score-variables): a component reads its own
value, or `0`, only on a row a dense or BM25 search scored; any other row
reads its primary score for every component.

Wherever results are ranked by score without an `ORDER BY` (search, the
exhaustive `similarity()` scan, MATCH, set operations), the best score comes
first in the metric's direction and a NaN score ranks after every number,
whatever its sign and on every architecture. `-0.0` and `0.0` are one score.
Fusion keeps its own documented order.

---

## Complete Examples

### Vector Similarity Search

```sql
-- Basic: find 10 nearest documents
SELECT * FROM documents WHERE vector NEAR $query LIMIT 10

-- With similarity score in results
SELECT id, title, similarity() AS score
FROM documents WHERE vector NEAR $query
ORDER BY similarity() DESC LIMIT 5

-- With metadata filter
SELECT * FROM articles
WHERE vector NEAR $query AND category = 'science' AND year >= 2024
LIMIT 10

-- With search quality tuning
SELECT * FROM embeddings WHERE vector NEAR $query
ORDER BY similarity() DESC LIMIT 20
WITH (mode = 'accurate', ef_search = 256)
```

### Full-Text Search

```sql
-- Keyword search with BM25 scoring
SELECT * FROM articles WHERE content MATCH 'machine learning' LIMIT 10

-- Case-insensitive pattern matching
SELECT * FROM users WHERE name ILIKE '%john%'

-- Pattern with wildcards
SELECT * FROM products WHERE sku LIKE 'SKU-2024-%'
```

### Hybrid Search (Vector + Text)

```sql
-- Dense vector + BM25 text with RRF fusion
SELECT * FROM docs
WHERE vector NEAR $query AND content MATCH 'neural networks'
LIMIT 10 USING FUSION(strategy = 'rrf', k = 60)

-- With custom scoring weights (the evaluated binding 'score' is injected
-- into each row's payload; `SELECT *, expr` is not valid syntax)
LET score = 0.7 * vector_score + 0.3 * bm25_score
SELECT *
FROM documents
WHERE vector NEAR $query AND content MATCH 'transformer'
ORDER BY score DESC
LIMIT 10

-- Dense + sparse vector fusion
SELECT * FROM docs
WHERE vector NEAR $dense_query AND vector SPARSE_NEAR $sparse_query
LIMIT 10 USING FUSION(strategy = 'rrf', k = 60)

-- Multi-vector fusion (text + image embeddings) — inline NEAR_FUSED form.
-- NEAR_FUSED supports only rrf, average, or maximum; 'weighted'/'rsf' are
-- rejected (ill-defined over homogeneous query vectors).
SELECT * FROM products
WHERE vector NEAR_FUSED [$text_emb, $image_emb] USING FUSION 'rrf'
LIMIT 20
```

### Filtering and Aggregation

```sql
-- Complex WHERE conditions
SELECT * FROM products
WHERE category IN ('electronics', 'computers')
  AND price BETWEEN 100 AND 500
  AND brand IS NOT NULL
  AND name NOT IN ('discontinued')
LIMIT 50

-- Aggregation with grouping
SELECT category, COUNT(*) AS total, AVG(price) AS avg_price
FROM products
GROUP BY category
HAVING COUNT(*) > 5
ORDER BY avg_price DESC

-- Nested payload field access
SELECT payload.author, payload.metadata.language, COUNT(*)
FROM articles
GROUP BY payload.author, payload.metadata.language

-- Temporal filtering
SELECT * FROM events
WHERE timestamp > NOW() - INTERVAL '7 days'
ORDER BY timestamp DESC
LIMIT 100

-- Deduplicated results
SELECT DISTINCT category FROM products WHERE stock > 0
```

### Graph Queries

```sql
-- Basic traversal
MATCH (person:Person)-[:AUTHORED]->(doc:Document)
WHERE similarity(doc.embedding, $query) > 0.7
RETURN person.name, doc.title, similarity() AS score
ORDER BY similarity() DESC
LIMIT 10

-- Multi-hop traversal
MATCH (a:Person)-[:KNOWS]->(b:Person)-[:WORKS_AT]->(c:Company)
WHERE a.department = 'engineering'
RETURN a.name, b.name, c.name
LIMIT 20

-- Variable-length paths (1 to 3 hops)
MATCH (start:Document)-[*1..3]->(end:Document)
WHERE start.topic = 'AI'
RETURN start.title, end.title

-- Graph mutations
INSERT NODE INTO knowledge (id = 1, payload = '{"name": "Alice", "_labels": ["Author"]}');
INSERT EDGE INTO knowledge (source = 1, target = 2, label = 'AUTHORED_BY')
  WITH PROPERTIES (confidence = 0.95, year = 2026);

-- Query edges
SELECT EDGES FROM knowledge WHERE source = 1;
SELECT EDGES FROM knowledge WHERE label = 'AUTHORED_BY' LIMIT 10;

DELETE EDGE 42 FROM knowledge;
```

### Collection Management (DDL)

```sql
-- Create vector collection
CREATE COLLECTION documents (dimension = 768)

-- Create with explicit parameters
CREATE COLLECTION embeddings (dimension = 384, metric = 'euclidean')
  WITH (storage = 'sq8', m = 16, ef_construction = 200)

-- Create graph collection
CREATE GRAPH COLLECTION knowledge (dimension = 768, metric = 'cosine') SCHEMALESS

-- Create graph with typed schema
CREATE GRAPH COLLECTION ontology (dimension = 768) WITH SCHEMA (
  NODE Person (name: STRING, age: INTEGER),
  NODE Organization (name: STRING),
  EDGE WORKS_AT FROM Person TO Organization
)

-- Create metadata-only collection
CREATE METADATA COLLECTION tags

-- Drop collection safely
DROP COLLECTION IF EXISTS old_data

-- Create a secondary index on a metadata field
CREATE INDEX ON documents (category)

-- Drop a secondary index
DROP INDEX ON documents (category)
```

### Data Manipulation (DML)

```sql
-- Insert a row
INSERT INTO documents (id, title, category) VALUES (1, 'Getting Started', 'tutorial')

-- Update fields
UPDATE documents SET status = 'published', updated = TRUE WHERE id = 1

-- Delete with mandatory WHERE
DELETE FROM documents WHERE id IN (10, 11, 12);
DELETE FROM logs WHERE level = 'debug' AND timestamp < 1000;
```

### Join Queries

```sql
-- Inner join
SELECT o.id, c.name, o.total
FROM orders AS o
JOIN customers AS c ON o.customer_id = c.id
WHERE o.total > 100

-- Self-join
SELECT a.title AS original, b.title AS related
FROM articles AS a
JOIN articles AS b ON a.parent_id = b.id
WHERE a.category = 'tech'

-- Join with USING shorthand
SELECT * FROM orders AS o
JOIN products AS p USING (product_id)
```

### Set Operations

```sql
-- Combine results from two queries
SELECT id FROM recommended_docs WHERE user_id = 1
UNION
SELECT id FROM trending_docs WHERE score > 0.8

-- Find common items
SELECT item_id FROM user_1_likes
INTERSECT
SELECT item_id FROM user_2_likes

-- Exclude items
SELECT id FROM all_docs
EXCEPT
SELECT id FROM archived_docs
```

### Advanced Scoring with LET

```sql
-- Weighted hybrid scoring
LET relevance = 0.6 * vector_score + 0.4 * bm25_score
SELECT id, title, relevance AS score
FROM articles
WHERE vector NEAR $query AND content MATCH 'deep learning'
ORDER BY relevance DESC
LIMIT 10

-- Chained bindings
LET base = 0.7 * vector_score + 0.3 * bm25_score
LET boosted = base * 1.5
SELECT * FROM docs
WHERE vector NEAR $v AND content MATCH 'AI'
ORDER BY boosted DESC
LIMIT 5
```

### Training

```sql
-- Train product quantizer
TRAIN QUANTIZER ON embeddings WITH (m = 8, k = 256)

-- Train with higher compression
TRAIN QUANTIZER ON large_collection WITH (m = 16, k = 256)
```

### Multi-Row INSERT and UPSERT

```sql
-- Multi-row insert (batch)
INSERT INTO products (id, title, price) VALUES
  (1, 'Laptop', 999.99),
  (2, 'Mouse', 29.99),
  (3, 'Keyboard', 79.99)

-- Upsert: insert or update if exists
UPSERT INTO products (id, title, price) VALUES (1, 'Laptop Pro', 1299.99)

-- Multi-row upsert
UPSERT INTO products (id, title, price) VALUES
  (1, 'Laptop Pro', 1299.99),
  (4, 'Monitor', 499.99)
```

### Graph Edge and Node Operations

```sql
-- Query all edges in a graph collection
SELECT EDGES FROM knowledge LIMIT 100

-- Query outgoing edges from a specific node
SELECT EDGES FROM knowledge WHERE source = 1

-- Query edges by relationship type
SELECT EDGES FROM knowledge WHERE label = 'AUTHORED_BY'

-- Insert a node with payload into a graph collection
INSERT NODE INTO knowledge (id = 42, payload = '{"name": "Alice", "_labels": ["Person"]}')
```

### Introspection

```sql
-- List all collections with their types
SHOW COLLECTIONS

-- Get collection metadata (dimension, metric, point count, type)
DESCRIBE COLLECTION documents;
DESCRIBE documents;

-- View query execution plan without running
EXPLAIN SELECT * FROM docs WHERE vector NEAR $v AND category = 'tech' LIMIT 10
```

For instrumented execution (plan + actual rows / time / per-node stats,
plus `feedback_calibration` once the EMA loop is warm), use
`POST /query/explain` with `"analyze": true` — see
[EXPLAIN ANALYZE](#explain-analyze-v38) above (`EXPLAIN ANALYZE` is not a
parsed statement).

### Window Functions

```sql
-- Rank top-3 results per category by vector similarity
SELECT id, title, category, similarity() AS score,
       ROW_NUMBER() OVER (PARTITION BY category ORDER BY similarity() DESC) AS rank_in_cat
FROM articles
WHERE vector NEAR $query
LIMIT 50

-- Dense rank per author by publication year (window ORDER BY accepts
-- columns or similarity(), not aggregate expressions like COUNT(*))
SELECT author, year, COUNT(*) AS papers,
       DENSE_RANK() OVER (PARTITION BY author ORDER BY year DESC) AS recency_rank
FROM publications
GROUP BY author, year
```

### Agent Memory

```sql
-- Recall the 5 facts most similar to a query embedding (semantic memory)
SELECT * FROM _semantic_memory
WHERE vector NEAR $query
ORDER BY similarity() DESC
LIMIT 5

-- Recent events from the last day (episodic memory)
SELECT * FROM _episodic_memory
WHERE timestamp > NOW() - INTERVAL '1 day'
ORDER BY timestamp DESC
LIMIT 50

-- Recall high-confidence procedures matching a goal embedding.
-- With v1.15.0 ACT-R decay enabled (`with_activation_decay(0.5)`),
-- `confidence` here is the time-decayed effective confidence.
SELECT * FROM _procedural_memory
WHERE vector NEAR $goal AND confidence > 0.6
ORDER BY confidence DESC
LIMIT 10
```

### Administration

```sql
-- Create a secondary index for fast metadata lookups
CREATE INDEX ON documents (category)

-- Drop an index
DROP INDEX ON documents (category)

-- Compute CBO statistics for query optimizer
ANALYZE documents

-- Delete all data from a collection (preserves the collection)
TRUNCATE documents

-- Modify collection settings
ALTER COLLECTION documents SET (auto_reindex = true)

-- Flush data to disk (WAL only)
FLUSH

-- Full flush (includes index serialization)
FLUSH FULL

-- Flush a specific collection
FLUSH documents
```

---

## EBNF Grammar (v3.10.0)

Derived from the executable PEG grammar
[`crates/velesdb-core/src/velesql/grammar.pest`](../crates/velesdb-core/src/velesql/grammar.pest)
(the source of truth — regenerate this annex whenever the grammar changes).

```ebnf
(* ═══════════════════════════════════════════════════════ *)
(* Entry point                                            *)
(* ═══════════════════════════════════════════════════════ *)

query             = let_clause* (show_collections_stmt | describe_stmt
                    | explain_stmt | analyze_stmt | truncate_stmt
                    | alter_collection_stmt | flush_stmt
                    | match_query | select_edges_stmt
                    | compound_query | train_stmt
                    | create_index_stmt | create_collection_stmt
                    | drop_index_stmt | drop_collection_stmt
                    | insert_node_stmt | insert_edge_stmt
                    | delete_edge_stmt | delete_stmt
                    | insert_stmt | upsert_stmt | update_stmt) [";"] ;

(* ═══════════════════════════════════════════════════════ *)
(* Introspection statements (v3.4)                        *)
(* ═══════════════════════════════════════════════════════ *)

show_collections_stmt = "SHOW" "COLLECTIONS" ;
describe_stmt         = "DESCRIBE" ["COLLECTION"] identifier ;
explain_stmt          = "EXPLAIN" (match_query | select_edges_stmt | compound_query) ;

(* ═══════════════════════════════════════════════════════ *)
(* LET bindings (v3.2)                                    *)
(* ═══════════════════════════════════════════════════════ *)

let_clause        = "LET" identifier "=" order_by_arithmetic ;

(* ═══════════════════════════════════════════════════════ *)
(* MATCH graph queries (v2.1)                             *)
(* ═══════════════════════════════════════════════════════ *)

match_query       = "MATCH" graph_pattern
                    [where_clause] return_clause
                    [order_by_clause] [limit_clause] ;

graph_pattern     = node_pattern (relationship_pattern node_pattern)* ;
node_pattern      = "(" [node_spec] ")" ;
node_spec         = [node_alias] [node_labels] [collection_annotation]
                    [node_properties] ;
node_alias        = identifier ;
node_labels       = ":" label_name (":" label_name)* ;
collection_annotation = "@" identifier ;
node_properties   = "{" property ("," property)* "}" ;
property          = identifier ":" property_value ;
property_value    = string | float | integer | boolean | null | parameter ;

relationship_pattern = rel_incoming | rel_outgoing | rel_undirected ;
rel_incoming      = "<-" [rel_spec] "-" ;
rel_outgoing      = "-" [rel_spec] "->" ;
rel_undirected    = "-" [rel_spec] "-" ;
rel_spec          = "[" [rel_details] "]" ;
rel_details       = [rel_alias] [rel_types] [rel_range] [node_properties] ;
rel_alias         = identifier ;
rel_types         = ":" rel_type_name ("|" rel_type_name)* ;
rel_range         = "*" [range_spec] ;
range_spec        = range_bound ".." [range_bound]
                  | ".." range_bound
                  | integer ;

return_clause     = "RETURN" return_item ("," return_item)* ;
return_item       = return_expr ["AS" identifier] ;
return_expr       = "similarity" "(" ")" | property_access | identifier | "*" ;
property_access   = identifier "." identifier ;

(* ═══════════════════════════════════════════════════════ *)
(* SELECT + compound queries                              *)
(* ═══════════════════════════════════════════════════════ *)

compound_query    = select_stmt (set_operator select_stmt)* ;
set_operator      = "UNION" "ALL" | "UNION" | "INTERSECT" | "EXCEPT" ;

select_stmt       = "SELECT" [distinct_modifier] select_list
                    "FROM" from_clause join_clause*
                    [where_clause]
                    [group_by_clause] [having_clause]
                    [order_by_clause]
                    [limit_clause] [offset_clause]
                    [with_clause]
                    [using_fusion_clause] ;

distinct_modifier = "DISTINCT" ;

(* SELECT list *)
select_list       = "*" | select_item ("," select_item)* ;
select_item       = "similarity" "(" ")" ["AS" identifier]
                  | window_item
                  | aggregate_function ["AS" identifier]
                  | qualified_wildcard
                  | column ["AS" identifier] ;
qualified_wildcard = identifier "." "*" ;
column            = identifier ("." identifier)* ;

(* Window functions (v1.13.0) *)
window_item       = window_function_name "(" ")" "OVER" "(" over_clause ")"
                    ["AS" identifier] ;
window_function_name = "ROW_NUMBER" | "DENSE_RANK" | "RANK" ;
over_clause       = [partition_by_clause] [window_order_by_clause] ;
partition_by_clause = "PARTITION" "BY" column ("," column)* ;
window_order_by_clause = "ORDER" "BY" window_order_by_item
                         ("," window_order_by_item)* ;
window_order_by_item = (order_by_similarity_bare | column) ["ASC" | "DESC"] ;

(* FROM clause — alias with AS or bare (non-reserved identifier) *)
from_clause       = identifier [["AS"] identifier] ;

(* JOIN clause (v2.0) *)
join_clause       = [join_type] "JOIN" identifier [["AS"] identifier]
                    (on_clause | using_clause) ;
join_type         = "LEFT" ["OUTER"]
                  | "RIGHT" ["OUTER"]
                  | "FULL" ["OUTER"]
                  | "INNER" ;
on_clause         = "ON" column_ref "=" column_ref ;
using_clause      = "USING" "(" identifier ("," identifier)* ")" ;
column_ref        = identifier "." identifier ;

(* ═══════════════════════════════════════════════════════ *)
(* WHERE clause                                           *)
(* ═══════════════════════════════════════════════════════ *)

where_clause      = "WHERE" or_expr ;
or_expr           = and_expr ("OR" and_expr)* ;
and_expr          = primary_expr ("AND" primary_expr)* ;
primary_expr      = "(" or_expr ")"
                  | not_expr
                  | graph_match_expr
                  | similarity_expr
                  | vector_fused_search
                  | sparse_vector_search
                  | vector_search
                  | match_expr
                  | in_expr
                  | between_expr
                  | like_expr
                  | is_null_expr
                  | contains_text_expr
                  | contains_expr
                  | geo_distance_expr
                  | geo_bbox_expr
                  | compare_expr ;

not_expr          = "NOT" primary_expr ;
graph_match_expr  = "MATCH" graph_pattern ;

(* Vector operations *)
vector_search     = "vector" "NEAR" vector_expr ;
vector_fused_search = "vector" "NEAR_FUSED" vector_array [fusion_clause_inline] ;
sparse_vector_search = "vector" "SPARSE_NEAR" sparse_vector_expr ["USING" string] ;
similarity_expr   = "similarity" "(" similarity_field "," vector_expr ")"
                    compare_op numeric_threshold ;

vector_expr       = vector_literal | parameter ;
vector_literal    = "[" (float | integer) ("," (float | integer))* "]" ;
vector_array      = "[" vector_expr ("," vector_expr)* "]" ;
sparse_vector_expr = sparse_literal | parameter ;
sparse_literal    = "{" sparse_entry ("," sparse_entry)* "}" ;
sparse_entry      = integer ":" float ;

fusion_clause_inline = "USING" "FUSION" string ["(" fusion_param_list ")"] ;
fusion_param_list = fusion_param ("," fusion_param)* ;
fusion_param      = identifier "=" (float | integer) ;

(* Comparisons *)
compare_expr      = where_column compare_op value ;
compare_op        = ">=" | "<=" | "<>" | "!=" | "=" | ">" | "<" ;
where_column      = identifier ("." identifier)* ;

(* Special conditions *)
in_expr           = where_column ["NOT"] "IN" "(" value ("," value)* ")" ;
between_expr      = where_column "BETWEEN" value "AND" value ;
like_expr         = where_column ("ILIKE" | "LIKE") string ;
is_null_expr      = where_column "IS" ["NOT"] "NULL" ;
match_expr        = where_column "MATCH" string ;

(* Array / substring containment *)
contains_text_expr = where_column "CONTAINS_TEXT" string ;
contains_expr     = where_column "CONTAINS" "ALL" "(" value ("," value)* ")"
                  | where_column "CONTAINS" "ANY" "(" value ("," value)* ")"
                  | where_column "CONTAINS" value ;

(* Geospatial predicates *)
geo_number        = float | integer ;
geo_distance_expr = "GEO_DISTANCE" "(" column "," geo_number "," geo_number ")"
                    compare_op geo_number ;
geo_bbox_expr     = "GEO_BBOX" "(" column "," geo_number "," geo_number ","
                    geo_number "," geo_number ")" ;

(* ═══════════════════════════════════════════════════════ *)
(* GROUP BY, HAVING (v2.0)                                *)
(* ═══════════════════════════════════════════════════════ *)

group_by_clause   = "GROUP" "BY" column ("," column)* ;

having_clause     = "HAVING" having_condition (("AND" | "OR") having_condition)* ;
having_condition  = aggregate_function compare_op value ;

aggregate_function = ("FIRST" | "COUNT" | "SUM" | "AVG" | "MIN" | "MAX")
                     "(" ("*" | "score" | column) ")" ;

(* ═══════════════════════════════════════════════════════ *)
(* ORDER BY (v2.0 + arithmetic v3.0)                      *)
(* ═══════════════════════════════════════════════════════ *)

order_by_clause   = "ORDER" "BY" order_by_item ("," order_by_item)* ;
order_by_item     = order_by_expr ["ASC" | "DESC"] ;
order_by_expr     = aggregate_function
                  | property_access
                  | order_by_arithmetic ;

order_by_arithmetic = oa_additive ;
oa_additive       = oa_multiplicative (("+" | "-") oa_multiplicative)* ;
oa_multiplicative = oa_atom (("*" | "/") oa_atom)* ;
oa_atom           = float | integer
                  | order_by_similarity
                  | order_by_similarity_bare
                  | "(" oa_additive ")"
                  | identifier ;

order_by_similarity      = "similarity" "(" similarity_field "," vector_expr ")" ;
order_by_similarity_bare = "similarity" "(" ")" ;

similarity_field  = (letter | "_") (letter | digit | "_" | ".")* ;

(* ═══════════════════════════════════════════════════════ *)
(* LIMIT, OFFSET, WITH, USING FUSION                      *)
(* ═══════════════════════════════════════════════════════ *)

limit_clause      = "LIMIT" integer ;
offset_clause     = "OFFSET" integer ;

with_clause       = "WITH" "(" with_option ("," with_option)* ")" ;
with_option       = identifier "=" with_value ;
with_value        = string | float | integer | boolean | identifier ;

using_fusion_clause = "USING" "FUSION" ["(" fusion_option_list ")"] ;
fusion_option_list = fusion_option ("," fusion_option)* ;
fusion_option     = identifier "=" (string | float | integer) ;

(* ═══════════════════════════════════════════════════════ *)
(* INSERT statement (v3.2)                                *)
(* ═══════════════════════════════════════════════════════ *)

insert_stmt       = "INSERT" "INTO" identifier
                    "(" identifier ("," identifier)* ")"
                    "VALUES" values_row ("," values_row)* ;
values_row        = "(" value ("," value)* ")" ;

(* ═══════════════════════════════════════════════════════ *)
(* UPDATE statement (v3.2)                                *)
(* ═══════════════════════════════════════════════════════ *)

update_stmt       = "UPDATE" identifier "SET"
                    assignment ("," assignment)*
                    [where_clause] ;
assignment        = identifier "=" value ;

(* ═══════════════════════════════════════════════════════ *)
(* DELETE statement (v3.3)                                *)
(* ═══════════════════════════════════════════════════════ *)

delete_stmt       = "DELETE" "FROM" identifier where_clause ;

(* ═══════════════════════════════════════════════════════ *)
(* Graph mutation statements (v3.3)                       *)
(* ═══════════════════════════════════════════════════════ *)

insert_edge_stmt  = "INSERT" "EDGE" "INTO" identifier
                    "(" edge_field ("," edge_field)* ")"
                    ["WITH" "PROPERTIES" "(" create_option_list ")"] ;
edge_field        = identifier "=" value ;

delete_edge_stmt  = "DELETE" "EDGE" value "FROM" identifier ;

(* ═══════════════════════════════════════════════════════ *)
(* DDL: CREATE / DROP COLLECTION, INDEX (v3.3 / v3.5)     *)
(* ═══════════════════════════════════════════════════════ *)

create_index_stmt = "CREATE" "INDEX" "ON" identifier "(" identifier ")" ;
drop_index_stmt   = "DROP" "INDEX" "ON" identifier "(" identifier ")" ;

create_collection_stmt = "CREATE" ["GRAPH" | "METADATA"] "COLLECTION" identifier
                         [create_body] ;
create_body       = "(" create_option_list ")" [create_suffix] ;
create_option_list = create_option ("," create_option)* ;
create_option     = identifier "=" create_option_value ;
create_option_value = string | float | integer | boolean | identifier ;

create_suffix     = "SCHEMALESS"
                  | "WITH" "SCHEMA" "(" schema_def_list ")"
                  | with_clause ;
schema_def_list   = schema_def ("," schema_def)* ;
schema_def        = node_type_def | edge_type_def ;
node_type_def     = "NODE" identifier "(" property_def_list ")" ;
edge_type_def     = "EDGE" identifier "FROM" identifier "TO" identifier ;
property_def_list = property_def ("," property_def)* ;
property_def      = identifier ":" type_name ;
type_name         = "STRING" | "INTEGER" | "FLOAT" | "BOOLEAN" | "VECTOR" ;

drop_collection_stmt = "DROP" "COLLECTION" ["IF" "EXISTS"] identifier ;

(* ═══════════════════════════════════════════════════════ *)
(* TRAIN QUANTIZER (v2.2)                                 *)
(* ═══════════════════════════════════════════════════════ *)

train_stmt        = "TRAIN" "QUANTIZER" "ON" identifier with_clause ;

(* ═══════════════════════════════════════════════════════ *)
(* Admin statements (v3.5-3.6)                            *)
(* ═══════════════════════════════════════════════════════ *)

analyze_stmt      = "ANALYZE" ["COLLECTION"] identifier ;
truncate_stmt     = "TRUNCATE" ["COLLECTION"] identifier ;
alter_collection_stmt = "ALTER" "COLLECTION" identifier "SET"
                        "(" create_option_list ")" ;
flush_stmt        = "FLUSH" ["FULL"] [identifier] ;

(* ═══════════════════════════════════════════════════════ *)
(* UPSERT (v3.5)                                          *)
(* ═══════════════════════════════════════════════════════ *)

upsert_stmt       = "UPSERT" "INTO" identifier
                    "(" identifier ("," identifier)* ")"
                    "VALUES" values_row ("," values_row)* ;

(* ═══════════════════════════════════════════════════════ *)
(* Graph edge/node queries (v3.5)                         *)
(* ═══════════════════════════════════════════════════════ *)

select_edges_stmt = "SELECT" "EDGES" "FROM" identifier
                    [where_clause] [limit_clause] ;
insert_node_stmt  = "INSERT" "NODE" "INTO" identifier
                    "(" edge_field ("," edge_field)* ")" ;

(* ═══════════════════════════════════════════════════════ *)
(* Subqueries (v3.2)                                      *)
(* ═══════════════════════════════════════════════════════ *)

subquery_expr     = "(" "SELECT" select_list "FROM" identifier
                    [where_clause] [group_by_clause] [having_clause]
                    [limit_clause] ")" ;

(* ═══════════════════════════════════════════════════════ *)
(* Values and literals                                    *)
(* ═══════════════════════════════════════════════════════ *)

value             = subquery_expr | temporal_expr | float | integer
                  | string | boolean | null | parameter ;

temporal_expr     = temporal_arithmetic | now_function | interval_expr ;
temporal_arithmetic = (now_function | interval_expr) ("+" | "-")
                      (now_function | interval_expr) ;
now_function      = "NOW" "(" ")" ;
interval_expr     = "INTERVAL" string ;

string            = "'" (char | "''")* "'" ;
integer           = ["-"] digit+ ;
float             = ["-"] digit+ "." digit+ ;
boolean           = "TRUE" | "FALSE" ;
null              = "NULL" ;
parameter         = "$" identifier ;

identifier        = quoted_identifier | regular_identifier ;
regular_identifier = (letter | "_") (letter | digit | "_")* ;
quoted_identifier = "`" backtick_inner "`" | '"' doublequote_inner '"' ;
backtick_inner    = (!"`" ANY)+ ;
doublequote_inner = (doublequote_escape | !('"') ANY)* ;
doublequote_escape = '""' ;

(* ═══════════════════════════════════════════════════════ *)
(* Whitespace and comments                                *)
(* ═══════════════════════════════════════════════════════ *)

WHITESPACE        = " " | "\t" | "\r" | "\n" ;
COMMENT           = "--" (!"\n" ANY)* ;
```

---

## License

VelesDB Core License 1.0
