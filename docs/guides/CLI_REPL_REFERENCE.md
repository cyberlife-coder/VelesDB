# VelesQL REPL reference

Complete reference for the interactive REPL started by
`velesdb repl [path]`, shipped by the
[`velesdb-cli`](../../crates/velesdb-cli/README.md) crate.

Related: [CLI command reference](CLI_COMMAND_REFERENCE.md) ·
[VelesQL cookbook](CLI_VELESQL_COOKBOOK.md) ·
[VelesQL spec](../VELESQL_SPEC.md)

---

## Starting the REPL

```bash
velesdb repl            # default database directory: ./data
velesdb repl ./my_db    # explicit path
```

```
VelesDB v8.2.0 - VelesQL REPL
Database: ./data
Type .help for commands, .quit to exit

velesdb>
```

The REPL accepts three kinds of input:

1. **dot-commands** — `.help`, `.schema docs`, `.graph count kg`
2. **backslash session commands** — `\set`, `\show`, `\use` (the dot prefix is
   also accepted: `.set`, `.show`, `.use`)
3. **raw VelesQL** — anything else is parsed, validated and executed

Two behaviours worth knowing up front:

- The REPL is **single-line only** — each command or query must fit on one line.
  Multi-line input is not supported.
- History is persisted across sessions in `.velesdb_history` inside the
  platform local-data directory (`~/.local/share/.velesdb_history` on Linux),
  falling back to the current directory when no such directory is available.

`Ctrl-C` prints `Use .quit to exit`; `Ctrl-D` exits.

---

## General commands

| Command | Aliases | Description |
|---------|---------|-------------|
| `.help` | `.h` | Show all available commands |
| `.quit` | `.exit`, `.q` | Exit the REPL |
| `.collections` | `.tables` | List all collections (vector, graph, metadata) |
| `.clear` | | Clear the terminal screen |
| `.timing on\|off` | | Toggle query execution time display (default: on). Also accepts `true`/`false`, `1`/`0`. |
| `.format table\|json` | | Set output format for query results |

## Collection inspection

| Command | Aliases | Description |
|---------|---------|-------------|
| `.schema <name>` | | Show collection type, dimension, metric, and point count |
| `.describe <name>` | `.desc` | Detailed collection info (memory estimate, schema, storage mode) |
| `.stats <name>` | | Collection statistics (point count, dimension, memory) |
| `.diagnostics <name>` | `.diag` | Collection health snapshot (dimension configured, point count, index health) |
| `.count <name>` | | Show record/edge/item count |
| `.sample <name> [n]` | | Show first N records (default: 5). Works for Vector, Graph, and Metadata collections. |
| `.browse <name> [page]` | | Paginated record browsing (10 per page). Works for Vector, Graph, and Metadata collections. |
| `.scroll <name> [batch_size] [cursor]` | | Cursor-based pagination (20 rows, or `search.max_results` when that is lower); prints the next cursor after the rows |
| `.nodes <name> [page]` | | Paginated node browsing for Graph collections (20 per page, includes payload) |

## Data operations

| Command | Description |
|---------|-------------|
| `.upsert <col> <id> <vector> [payload]` | Upsert a point, e.g. `.upsert docs 42 [0.5,0.5,0.5,0.5] {"title":"from repl"}` |
| `.export <name> [file]` | Export collection to JSON (default: `<name>.json`). Supports Vector and Metadata collections. |
| `.delete <name> <id> [id2...]` | Delete points by ID |
| `.flush <name>` | Flush collection data to disk |

Vectors and payloads passed to `.upsert` must contain **no spaces** — the REPL
splits input on whitespace.

## Query analysis

| Command | Description |
|---------|-------------|
| `.explain <query>` | Show the execution plan for a VelesQL query (tree format) |
| `.explain-analyze <query>` | Execute the query and print the plan with actual row counts, per-node timings and cache-reuse counters |
| `.analyze <name>` | Analyze collection: row count, deletion ratio, field stats, index stats |
| `.bench <name> [n] [k]` | Benchmark N random queries with top-k (default: 100 queries, k=10), at the session's search quality (its `ef_search` when set, else its `mode`, else the configured default), which it prints. A failed query stops it with the error. Also available as `\bench`. |

`.explain-analyze` output:

```
Query Plan:
├─ TableScan: quickstart
└─ Limit: 1

Estimated cost: 2.001ms
Cache hit: false
Plan reuse count: 0

Actual Statistics:
  Actual rows: 1
  Actual time: 1.371ms
  Loops: 1
  Nodes visited: 0
  Edges traversed: 0
  Calibration source: N/A
  Cost factors: N/A

Per-Node Statistics:
  TableScan:  1.357ms (rows: 1 → 1) (estimated)
  Limit:  0.014ms (rows: 1 → 1) (estimated)
```

## Index management

| Command | Description |
|---------|-------------|
| `.indexes <name>` | List all indexes on a collection (type, cardinality, memory) |
| `.create-index <name> <field> [--type secondary\|property\|range]` | Create an index (default: secondary) |
| `.drop-index <name> <label> <property>` | Drop an index by label and property |

## Advanced search

| Command | Description |
|---------|-------------|
| `.sparse-search <col> <index> <json> [k]` | Sparse vector search. JSON format: `[[idx, weight], ...]`. Default k=10. |
| `.hybrid-sparse <col> <dense> <sparse> [k] [--strategy rrf\|average\|max\|weighted\|relative_score] [--index <name>]` | Dense+sparse hybrid search with fusion. Default k=10, strategy=rrf. Strategy names follow core's grammar (`avg`, `max`, `rsf` aliases, any case); `weighted` uses core's 0.6 / 0.3 / 0.1. |
| `.guardrails` | Display current query guard-rails (timeout, memory limit, rate limit, circuit breaker) |
| `.agent <question>` | Bounded ReAct agent — see [ReAct agent](#react-agent) below. Alias: `\agent` |
| `.agent tools` | List the whitelisted tools and their argument contracts |
| `.agent max-iterations [N]` | Show, or set for this session, the Reason→Act cap (1..=32, default 8) |
| `.agent save <file>` | Write the last `.agent` run's full transcript (answer, backend, `fallback` cause, sources, every iteration) as pretty JSON. Errors if no question was asked yet |

```
velesdb> .sparse-search my_col sparse_idx [[42,0.8],[137,0.6],[891,0.3]] 10
velesdb> .hybrid-sparse docs [0.1,0.2,0.3,0.4] [[0,1.5],[3,0.8]] 10 --strategy rrf
```

Dense vector is a JSON array `[0.1, 0.2, ...]`; sparse vector is
`[[index, weight], ...]`. Valid strategies: `rrf`, `average`, `max` (also
accepts `maximum`).

## ReAct agent

`.agent <question>` (alias `\agent`) asks a natural-language question about
the open database through a bounded Reason→Act loop: **8 iterations by
default** (the cap is 32), over a whitelist of VelesQL tools —
`list`, `describe`, `search`, `hybrid`, `explain`, `aggregate`, `graph`.
Anything outside the whitelist is refused. Every iteration is logged (thought /
action / observation) and the final answer cites the tool outputs it used
(`sources:`).

```bash
velesdb> .agent what collections exist
velesdb> \agent find documents about rust      # same thing, backslash alias
velesdb> .agent tools                          # list the whitelisted tools + contracts
velesdb> .agent max-iterations                 # show the session cap (default 8)
velesdb> .agent max-iterations 16              # raise it for this session (1..=32)
velesdb> .agent save run.json                  # dump the last run's transcript as JSON
velesdb> .agent                                # prints the agent sub-commands
```

Bare `.agent` prints those sub-commands (and notes that agent *memory*
management lives in the Python/TypeScript SDKs or the REST API, not in the
REPL).

Verified output with no LLM reachable (deterministic offline router; only the
`notice:` cause text varies with the failure):

```
velesdb> .agent what collections exist

Agent (ReAct)
  Backend: offline
  notice: answered by the deterministic offline router — no LLM reachable at http://127.0.0.1:11434/api/tags: …

  ── iteration 1
    thought: ground the run: enumerate collections
    action: list()
    observation: 1 collection(s): docs
  ── iteration 2
    thought: default: describe available collections
    action: describe(docs)
    observation: docs: kind=vector/metadata (no stats file yet)

Answer: offline mode — what the tools saw:
• docs: kind=vector/metadata (no stats file yet)

  sources: list() · describe(docs)
```

Backends:

- **Ollama** — when `GET $VELESDB_AGENT_URL/api/tags` answers (default
  `http://127.0.0.1:11434`), reasoning delegates to `$VELESDB_AGENT_MODEL`
  (default `qwen3:4b`).
- **Offline router** — when the LLM is unusable (unreachable, timeout, 404 for
  an unpulled model, 500…, at the probe or mid-loop), a deterministic
  keyword-intent router runs the same tools and prints the `notice:` line with
  the cause. No LLM is ever required.

With `.format json` active, `.agent` prints the machine-readable transcript
instead (`answer`, `backend`, `fallback`, `iterations`, `sources`):

```
velesdb> .format json
velesdb> .agent find documents about rust
{"answer":"offline mode — what the tools saw:\n• SELECT * FROM docs WHERE content MATCH 'rust' LIMIT 5 -> 1 row(s): …","backend":"offline","fallback":"no LLM reachable at …","iterations":[…],"sources":["list()","search(docs content rust)"]}
```

The same loop is available outside the REPL as
[`velesdb agent <path> <question…>`](CLI_COMMAND_REFERENCE.md#agent).

## Graph commands

| Command | Description |
|---------|-------------|
| `.graph add-edge <col> <id> <src> <tgt> <label>` | Add a directed edge |
| `.graph edges <col> [--label <label>]` | List edges, optionally filtered by label |
| `.graph degree <col> <node_id>` | Show in-degree, out-degree, and total degree |
| `.graph traverse <col> <source> [--algo bfs\|dfs] [--depth N] [--limit N]` | BFS/DFS traversal from a source node |
| `.graph neighbors <col> <node_id> [--direction in\|out\|both]` | List neighbors of a node (default: out) |
| `.graph remove-edge <col> <edge_id>` | Remove an edge by ID |
| `.graph count <col>` | Show edge and node count |
| `.graph search <col> <vector_json> [k]` | Search by embedding similarity (requires embeddings) |
| `.graph store-payload <col> <node_id> <json> [--vector <json_array>]` | Store JSON payload on a node; `--vector` also stores its embedding (graph collections created with a dimension), so the node answers `similarity()` in MATCH |
| `.graph get-payload <col> <node_id>` | Retrieve node payload |
| `.graph nodes <col> [--page N]` | Paginated node browsing (20 per page) |
| `.graph help` | Full graph help |

> **Other collection types:** `.graph` commands open graph collections only.
> Vector and metadata collections hold edges too: use VelesQL there, e.g.
> `INSERT EDGE INTO docs (source = 1, target = 2, label = 'CITES');`,
> `SELECT EDGES FROM docs WHERE source = 1;` and `DELETE EDGE 10 FROM docs;`.

> **Naming note:** the REPL uses `.graph edges` while the CLI subcommand uses
> `graph get-edges`. Both do the same thing.

> **CLI-only:** `graph doctor` (legacy phantom-edge audit/repair) is a
> standalone CLI subcommand and has no REPL equivalent. See the
> [CLI command reference](CLI_COMMAND_REFERENCE.md#graph).

## Session commands

Session commands use the backslash prefix; the dot prefix is also accepted.

| Command | Description |
|---------|-------------|
| `\set <key> <value>` | Set a session parameter |
| `\show [key]` | Show all session settings or a specific one |
| `\reset [key]` | Reset one setting or all settings to defaults |
| `\use <collection>` | Set the active collection for the session |
| `\info` | Show database version, collection count, total points |
| `\bench <col> [n] [k]` | Quick benchmark (same as `.bench`) |

**Effect of `\use <collection>`:** sets the `collection` session setting. The
REPL verifies that the collection exists (vector, graph, or metadata) and
displays its type. `\use` records the active collection in the session state
(visible via `\show`). A `MATCH` query or a `GROUP BY` / aggregate `SELECT`
without `FROM` runs against the active collection; any other `SELECT` still
needs an explicit `FROM <collection>`. Dot-commands always name their
collection.

**Example — one collection, three engines.** A graph collection with a
dimension stores node payloads, node embeddings and edges; one `MATCH` then
filters on all three:

```sql
CREATE GRAPH COLLECTION kg (dimension = 4, metric = 'cosine');
```

```text
.graph store-payload kg 100 {"name":"Ada","kind":"author","_labels":["Person"]} --vector [0.9,0.1,0.0,0.0]
.graph store-payload kg 1 {"name":"LSM-tree internals","_labels":["Doc"]} --vector [0.9,0.1,0.0,0.0]
.graph add-edge kg 1 100 1 WROTE
\use kg
```

```sql
MATCH (a:Person)-[:WROTE]->(d:Doc) WHERE similarity(d.embedding, [1.0, 0.0, 0.0, 0.0]) > 0.8 AND a.kind = 'author' RETURN a.name, d.name;
```

Node labels live in the `_labels` payload key.

---

## History, scripts and results

The daily-driver commands track the last submitted query and the last
result so they can be edited, re-run, saved and copied. The last query is
recorded even when it fails — editing a failed query is the point of
`\edit`.

| Command | Description |
|---------|-------------|
| `\history` | Print the session command history, numbered, oldest first |
| `\save <file>` | Write the last submitted query to a script file |
| `\save --result <file>` | Write the last result rows as pretty JSON |
| `\load <file>` | Run each non-empty, non-`--`-comment line of a script file (dot-commands and VelesQL alike). Nested `\load` is bounded (depth 8) so a self-including script errors instead of recursing forever. |
| `\watch [seconds] [count]` | Re-run the last query `count` times (default 3, max 1000) every `seconds` (default 2, fractions allowed) |
| `\edit` | Write the last query to a scratch file, open it in `$VISUAL`/`$EDITOR`, then run the edited lines. Errors when no editor is configured or no query was run. |
| `\copy` | Copy the last result rows as JSON to the system clipboard |
| `\copy query` | Copy the last query text instead |

`\copy` uses the platform clipboard tool (`pbcopy` on macOS, `clip` on
Windows, `wl-copy`/`xclip`/`xsel` on Linux). When none is available — a
headless or piped session — the payload is printed instead of being lost.

```
velesdb> SELECT * FROM docs LIMIT 3;
velesdb> \save find_docs.sql
velesdb> \load find_docs.sql
velesdb> \watch 5 12        -- re-runs the query every 5 s, 12 times
velesdb> \edit             -- fix the query in $EDITOR, then it runs
velesdb> \save --result rows.json
velesdb> \copy             -- last result JSON -> clipboard
```

---

## Multiple databases

One REPL session can hold several open databases. The database the REPL
was started on is registered as `main`.

| Command | Description |
|---------|-------------|
| `\attach <db_path> [alias]` | Open another database; alias defaults to the directory's file stem |
| `\databases` | List attached aliases, their paths, and the active one |
| `\connect <alias>` | Switch the database every command runs on (clears the active collection — it belonged to the previous database) |
| `\detach <alias>` | Close an attached database (not the active one) |

```
velesdb> \attach ./other_db aux
velesdb> \databases
velesdb> \connect aux
velesdb> .collections          -- now lists other_db's collections
velesdb> \connect main        -- back to the starting database
```

---

## CLI subcommand syntax in the REPL

Lines that look like CLI subcommands are translated instead of failing
with a bare `VelesQL` parse error. The match is on the exact first word —
`VelesQL` statements never start with `collection`, `data`, `query`,
`graph`, `index`, `info`, `agent`, `license`, `simd`, `repl`,
`completions` or `help`, so a real query can never be captured.

The database-path positional the CLI form carries is dropped when it
looks like a path (`collection show ./db docs` → `.describe docs`).

| Typed in the REPL | Runs |
|-------------------|------|
| `collection list` | `.collections` |
| `collection show <name>` | `.describe <name>` |
| `collection analyze <name>` | `.analyze <name>` |
| `data export <col>` | `.export <col>` |
| `data scroll <col>` | `.scroll <col>` |
| `data delete <col> <ids>` | `.delete <col> <ids>` |
| `query execute "<sql>"` | the SQL itself |
| `query explain "<sql>"` | `.explain <sql>` |
| `graph <sub> ...` | `.graph <sub> ...` (`get-edges` → `edges`) |
| `index list <col>` | `.indexes <col>` |
| `info` | `\info` |
| `agent <question>` | `.agent <question>` |
| `help` | `.help` |

Subcommands with no REPL equivalent (`data import`, `collection create`,
`license`, `simd`, `completions`, `repl`, `index create|drop`, `graph
doctor`, `query search|batch-search`) print a hint naming the shell form
(`velesdb <subcommand> ...`) and the closest REPL command.

---

## Session settings

Session settings control REPL search behaviour. Set with `\set`, view with
`\show`, reset with `\reset`.

| Setting | Range / values | Default | Description |
|---------|---------------|---------|-------------|
| `mode` | `fast`, `balanced`, `accurate`, `perfect`, `autotune` (or `auto`, `auto_tune`), `custom:<ef>`, `adaptive:<min>:<max>` | unset: the `[search]` default of the `--config`/`VELESDB_CONFIG` file, else of `./velesdb.toml` when it exists (#2400), else `balanced` | Search quality preset (sets `ef_search` automatically); a session that set neither `mode` nor `ef_search` adds no quality to a query, so the configured default applies wherever the engine honours it (see [Configuration](CONFIGURATION.md), #2430), and `\show` prints it marked `(configured default)` (#2303); `adaptive` needs `min` ≤ `max`, and `\set mode` refuses any mode a query would refuse (#2267) |
| `ef_search` | 16–4096 (or `auto` from mode) | auto | HNSW graph exploration factor |
| `timeout_ms` | >= 100 | unset: the collection's own limit | Time budget in milliseconds, added as `WITH (timeout_ms = ...)` to every `SELECT` that returns rows (or aggregates over a `JOIN`) and names none, each operand of a `UNION` / `INTERSECT` / `EXCEPT` included; an aggregation over one collection runs without a time budget and gets none. It can shorten the collection's limit, never extend it. Also accepts the alias `timeout`. |
| `rerank` | `true`/`false`, `on`/`off`, `1`/`0`, `yes`/`no` | unset: the engine decides | Forces reranking on or off, added as `WITH (rerank = ...)` to every `SELECT` that reads it and names none: one that returns rows from a `NEAR` (a hybrid with a text `MATCH` and a graph-anchored `NEAR` included) or from a `similarity(vector, $v) > t` the index bounds. A `SPARSE_NEAR`, a `NEAR_FUSED`, a `similarity()` the exact scan runs and an aggregation read none and get none; the same holds for `mode` and `ef_search`. A statement whose search runs `perfect` — `mode = 'perfect'`, its own or the session's, with no `ef_search`, which wins over the mode — reads no `rerank` (an exhaustive exact scan has nothing to rerank, `V022`), so the session adds none to it; and a session `\set mode perfect` is not added to a statement that writes its own `rerank`, which then runs at the configured quality. A statement that writes `mode = 'perfect'` beside its own `ef_search` walks the graph at that ef: it reads the session's `rerank`, and the REPL adds it |
| `max_results` | 1–10000, at most the database's `search.max_results` | 100 | The `LIMIT` the REPL gives a read written without one (a SELECT, a compound, a MATCH `RETURN`, `SELECT EDGES`), at most `search.max_results`; the result says `LIMIT N added`. A ranked or reordered page whose `OFFSET` leaves fewer rows above row 100,000 gets those rows, so the default never makes the database refuse a statement it accepts. A `LIMIT` you write is never changed, and a statement that reads no rows (DDL, DML, SHOW, DESCRIBE) or a scalar aggregate gets none; `EXPLAIN` shows the statement with the `LIMIT` it would get. `\set max_results` above `search.max_results` is refused |
| `collection` | collection name | (none) | Active collection, shown by `\show` and cleared by `\reset collection`; it is chosen with `\use`, not `\set` |

```
velesdb> \set mode accurate
velesdb> \set ef_search 512
velesdb> \set timeout 5000
velesdb> \set rerank no
velesdb> \show
velesdb> \show mode
velesdb> \reset ef_search
velesdb> \reset
velesdb> \use documents
```

---

## VelesQL in the REPL

Any input not starting with `.` or `\` is executed as a VelesQL query through
the full pipeline (parse → validate → execute):

```
velesdb> SELECT * FROM docs WHERE category = 'tech' LIMIT 10;
velesdb> SELECT * FROM docs WHERE vector NEAR [0.1, 0.2, 0.3] LIMIT 5;
velesdb> SELECT * FROM docs WHERE similarity(vector, [0.1, 0.2]) > 0.8 LIMIT 10;
velesdb> SELECT * FROM docs WHERE content MATCH 'rust programming' LIMIT 10;
velesdb> CREATE COLLECTION test (dimension = 4, metric = 'cosine');
velesdb> DROP COLLECTION test;
velesdb> SELECT EDGES FROM kg WHERE label = 'KNOWS';
velesdb> MATCH (a:Person)-[:KNOWS]->(b) RETURN a, b LIMIT 10;
velesdb> SELECT category, COUNT(*) FROM docs GROUP BY category HAVING COUNT(*) > 5;
velesdb> TRAIN QUANTIZER ON docs WITH (m = 8, k = 256);
```

**Supported statements:** SELECT, INSERT (with `$params`), UPSERT, UPDATE,
DELETE, CREATE/DROP COLLECTION, CREATE/DROP INDEX, TRUNCATE, FLUSH, ANALYZE,
SHOW COLLECTIONS, DESCRIBE COLLECTION, EXPLAIN, TRAIN QUANTIZER, INSERT EDGE,
DELETE EDGE, INSERT NODE, SELECT EDGES, MATCH (graph patterns),
UNION/INTERSECT/EXCEPT, JOIN.

**Supported WHERE clauses:** `=`, `!=`, `>`, `<`, `>=`, `<=`, `IN`, `NOT IN`,
`BETWEEN`, `IS NULL`, `IS NOT NULL`, `LIKE`, `ILIKE`, `NOT`, `AND`, `OR`,
`NEAR` (vector), `NEAR_FUSED` (multi-vector), `SPARSE_NEAR`, `MATCH` (BM25),
`similarity()` threshold.

**Supported modifiers:** `LIMIT`, `OFFSET`, `ORDER BY`, `GROUP BY`, `HAVING`,
`DISTINCT`, `WITH (mode, ef_search, timeout_ms, rerank, max_groups)`,
`USING FUSION (rrf, rsf, weighted, maximum)`.

> **Limitation:** bind parameters (`$v`, `$query`) are not supported in the REPL
> because there is no mechanism to pass external values. Use literal vectors
> `[0.1, 0.2, ...]` for search queries. For INSERT with vectors, use the
> `velesdb data upsert` CLI command instead. Bind parameters work via the REST
> API (`POST /query` with `params`).

> **MATCH queries** require an active collection set via
> `\use <collection_name>`. The REPL tries graph collections first, then vector
> collections.

---

## Output formats

Two output formats, controlled by `.format` in the REPL or `--format` on CLI
subcommands:

- **table** (default) — UTF-8 formatted table with coloured headers. The `id`
  column is always first; remaining columns are sorted alphabetically. Missing
  or null values render as `-`.
- **json** — pretty-printed JSON array.

```
velesdb> .format json
velesdb> SELECT * FROM documents LIMIT 3;
```

```bash
velesdb query execute ./data "SELECT * FROM docs LIMIT 3" --format json
```

When a statement returns no rows, the REPL prints a kind-specific message
instead of an empty table: `No results.` (SELECT), `DDL statement executed
successfully.`, `DML statement executed successfully.`, `TRAIN statement
executed successfully.`, `Admin statement executed successfully.`, or
`No collections found.` (introspection).

---

Last updated: 2026-11-11 · Applies to: velesdb-core 8.2.0
