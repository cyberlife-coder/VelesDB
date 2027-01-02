# `velesdb` command reference

Complete reference for the `velesdb` binary shipped by the
[`velesdb-cli`](../../crates/velesdb-cli/README.md) crate.

All subcommands operate **offline** against a database directory — no running
server is required. The examples below describe the current command surface.

Related: [REPL reference](CLI_REPL_REFERENCE.md) ·
[VelesQL cookbook](CLI_VELESQL_COOKBOOK.md) ·
[VelesQL spec](../VELESQL_SPEC.md)

---

## Table of contents

- [Command overview](#command-overview)
- [Global options](#global-options)
- [Exit codes](#exit-codes)
- [Configuration](#configuration)
- [Database maintenance](#database-maintenance)
- [Serve (embedded REST)](#serve-embedded-rest)
- [Collections](#collections)
- [Points](#points)
- [Import / export](#import--export)
- [Query](#query)
- [Analyze](#analyze)
- [Graph](#graph)
- [Index management](#index-management)
- [SIMD diagnostics](#simd-diagnostics)
- [License management](#license-management)
- [Shell completions](#shell-completions)
- [Agent](#agent)
- [Building the Debian package](#building-the-debian-package)
- [Error reference](#error-reference)

---

## Command overview

Every command runs offline against a database directory (`./data` unless a path
argument says otherwise). `velesdb --help` prints this same list.

| Command | Subcommands | Section |
|---------|-------------|---------|
| `velesdb repl [path]` | interactive REPL (dot-commands + `\session` commands) | [REPL reference](CLI_REPL_REFERENCE.md) |
| `velesdb info <path>` | database overview | [Collections](#collections) |
| `velesdb collection <path> …` | `create`, `create-graph`, `create-metadata`, `delete`, `list`, `show`, `analyze` | [Collections](#collections) · [Analyze](#analyze) |
| `velesdb data <path> …` | `import`, `export`, `upsert`, `get`, `delete`, `scroll`, `stream-insert` | [Points](#points) · [Import / export](#import--export) |
| `velesdb query <path> …` | `execute`, `search`, `batch-search`, `explain` | [Query](#query) |
| `velesdb graph <path> <col> …` | `add-edge`, `get-edges`, `degree`, `traverse`, `neighbors`, `store-payload`, `get-payload`, `remove-edge`, `count`, `search`, `nodes`, `doctor` | [Graph](#graph) |
| `velesdb index <path> <col> …` | `create`, `drop`, `list` | [Index management](#index-management) |
| `velesdb config …` | `path`, `show`, `validate`, `edit` — the engine configuration the CLI loads | [Configuration](#configuration) |
| `velesdb agent <path> <question…>` | bounded ReAct agent over whitelisted VelesQL tools | [Agent](#agent) |
| `velesdb simd …` | `info`, `benchmark` | [SIMD diagnostics](#simd-diagnostics) |
| `velesdb license …` | `show`, `activate`, `verify` | [License management](#license-management) |
| `velesdb completions <shell>` | `bash`, `zsh`, `fish`, `powershell`, `elvish` | [Shell completions](#shell-completions) |

---

## Global options

| Option | Environment variable | Effect |
|---|---|---|
| `--config <FILE>` | `VELESDB_CONFIG` | Path to a VelesDB TOML config file (search/HNSW/storage/limits/WAL batching). Applies to every command that opens a database, including the REPL. An invalid or missing path fails fast — it never silently falls back to defaults. Without it, `./velesdb.toml` is read when it exists (same engine sections and fallback as `velesdb-server`; an invalid one fails every command that opens a database until it is fixed or `--config` points elsewhere), else the core defaults apply. |
| `--output <FORMAT>` | — | Global output format: `table` (default), `json`, `jsonl` (one compact JSON value per line), `csv`. Honored by every command that prints data; overrides its per-command `--format`. `jsonl`/`csv` are meant for scripting: a SELECT with no rows prints `[]` (json) or nothing after the header (csv), never a prose line. |
| `--quiet` | — | Suppresses human-readable status messages (creation/import summaries…). Data output (table or machine format) still prints. Intended for scripts and CI together with `--output`. |
| `--no-color` | `NO_COLOR=1` | Disables colored output. |

```bash
velesdb --config ./velesdb.toml collection list ./data
velesdb --output jsonl --quiet query execute ./data "SELECT * FROM docs LIMIT 100"
velesdb --no-color collection list ./data
```

## Exit codes

Stable for scripting; also pinned by tests in `crates/velesdb-cli`.

| Code | Meaning | Examples |
|---|---|---|
| `0` | Success | |
| `1` | Generic error | invalid config file, validation failure, internal error |
| `2` | Usage error | unknown flag, invalid `--output` value, missing argument (reported by the argument parser) |
| `3` | Not found | collection / point / edge / node does not exist (`VELES-002`, `VELES-003`, `VELES-020`, `VELES-022`) |
| `4` | I/O error | database path unreadable or not a directory (`VELES-011`) |
| `5` | VelesQL query error | invalid query syntax or a statement the engine refuses (`VELES-010`); a `$name` parameter unbound or of the wrong type (`VELES-038`) |

Two more environment variables affect the binary:

| Variable | Effect |
|---|---|
| `VELESDB_NO_UPDATE_CHECK=1` | Disables the non-blocking background update check (built with the default `update-check` feature); [what it sends](CONFIGURATION.md#update-check-and-telemetry). Can also be disabled with `[update_check] enabled = false` in the config file. |
| `VELESDB_LICENSE_PUBLIC_KEY` | Base64 Ed25519 public key used by `license show` and `license activate`. Unset means a development fallback key is used, with a warning. |

---

## Configuration

`velesdb config` inspects the engine configuration through the same resolution
every database-opening command uses: `--config` / `VELESDB_CONFIG`, else
`./velesdb.toml`, else the core defaults — with the `VELESDB_*` engine
variables applied on top in every case.

```bash
# The file the CLI reads (absolute path on stdout; nothing on stdout, a note on
# stderr, when only the core defaults apply)
velesdb config path

# The effective engine configuration: defaults, then the file, then VELESDB_*.
# Only the engine tables ([search] [hnsw] [storage] [limits] [quantization]) are
# printed — the CLI reads no other table. TOML output loads back with --config.
velesdb config show
velesdb config show --format json

# Validate the resolved file, or a named one. Exit code 1 when invalid; tables
# the CLI engine does not read (e.g. velesdb-server's [server]/[auth]) are listed.
velesdb config validate
velesdb config validate ./staging.toml

# Open the resolved file in $VISUAL or $EDITOR, then validate what was saved
velesdb config edit
```

| Action | Exit code 1 when |
|---|---|
| `path` | an explicit `--config` file does not exist |
| `show` | the resolved configuration does not load |
| `validate` | the file does not parse or a value fails validation |
| `edit` | no file resolves, `$VISUAL`/`$EDITOR` is unset, the editor fails, or the saved file is invalid |

---

## Database maintenance

`velesdb db` operates offline on a database directory; every action opens the
database, so it takes the same exclusive `velesdb.lock` as any other command —
a running `velesdb-server` or REPL on the directory makes it fail rather than
race a live database.

```bash
# Per-collection stats: kind, point/node count, disk usage, last ANALYZE
velesdb db stats ./data
velesdb db stats ./data -f json

# Rebuild the HNSW index of every vector collection (drops tombstoned
# entries), or one with --collection; --compact also rewrites vector storage.
# Same core calls as POST /collections/{name}/vacuum and /compact.
velesdb db vacuum ./data
velesdb db vacuum ./data --collection docs --compact

# Flush everything and copy the tree into a fresh directory. The manifest is
# written last — a snapshot without it is an incomplete copy, not a snapshot.
velesdb db snapshot ./data -o ./backups/data-2026-11-10

# Verify the manifest, copy into a fresh directory, open it to prove it loads.
# Never overwrites: the destination must not exist or be empty.
velesdb db restore ./backups/data-2026-11-10 -o ./data
```

| Action | Exit code 1 when |
|---|---|
| `stats` | the database does not open or stats cannot be read |
| `vacuum` | the named collection is missing or not a vector collection, or a rebuild/flush fails |
| `snapshot` | a flush fails, the destination is not fresh, or it is inside the source tree |
| `restore` | the source has no manifest (incomplete copy), the destination is not fresh, or the copy fails to open |

---

## Serve (embedded REST)

`velesdb serve` runs the same REST API `velesdb-server` ships, in-process —
the two binaries share one bootstrap (`velesdb_server::serve`), so flags,
`VELESDB_*` env vars and `velesdb.toml` sections mean the same thing. The
subcommand exists only in builds with the `serve` cargo feature; a
CLI-only build prints a pointer to the feature or the standalone binary.

```bash
# Default dev settings: 127.0.0.1:8080, ./data
velesdb serve

# Same flags as velesdb-server
velesdb serve -d ./prod --host 127.0.0.1 --port 18080 \
  --rate-limit 100 --allowed-hosts db.internal

# TLS, identical to velesdb-server
velesdb serve --tls-cert cert.pem --tls-key key.pem
```

All endpoints are available under `/v1/…` plus the legacy unversioned set
(a `deprecation: true` header marks them). See
[SERVER_SECURITY](SERVER_SECURITY.md) for auth/TLS/CORS/Host-guard guidance —
it applies unchanged, and so does its warning: binding a public address
without API keys exposes every endpoint.

---

## Collections

```bash
# Create a vector collection
velesdb collection create ./data my_vectors \
  --dimension 384 \
  --metric cosine \
  --storage full

# Create a graph collection (schemaless)
velesdb collection create-graph ./data my_graph

# Create a graph collection with node embeddings — enables `graph search`
velesdb collection create-graph ./data my_embedded_graph --dimension 384

# Create a metadata-only collection (no vectors, no graph — structured payloads only)
velesdb collection create-metadata ./data my_metadata

# List all collections
velesdb collection list ./data
velesdb collection list ./data --format json

# Show collection details
velesdb collection show ./data my_vectors
velesdb collection show ./data my_vectors --samples 5 --format json

# Delete a collection (interactive confirmation, type `yes`)
velesdb collection delete ./data my_vectors
velesdb collection delete ./data my_vectors --force

# Database overview
velesdb info ./data
```

**`collection create` flags:**

| Flag | Values | Default | Description |
|------|--------|---------|-------------|
| `-d, --dimension` | integer | (required) | Vector dimension |
| `-m, --metric` | `cosine`, `euclidean`, `dot`, `hamming`, `jaccard` | `cosine` | Distance metric |
| `-s, --storage` | `full`, `sq8`, `binary`, `pq`, `rabitq` | `full` | Storage/quantization mode |

**`collection create-metadata`:** creates a collection that stores only
structured JSON payloads — no vectors, no graph edges. Useful for reference
tables, configuration, or any metadata that does not need similarity search.
There are no flags beyond the database path and the collection name.

---

## Points

```bash
# Upsert a point with vector and payload
velesdb data upsert ./data my_vectors \
  --id 1 \
  --vector '[0.1, 0.2, 0.3]' \
  --payload '{"title": "Hello World"}'

# Upsert with payload only (no --vector flag)
# The vector defaults to an empty array. This fails when the collection
# expects a specific dimension — the collection validates vector dimensions.
velesdb data upsert ./data my_vectors \
  --id 2 \
  --payload '{"title": "No vector"}'

# Get a point by ID (default output format: json)
velesdb data get ./data my_vectors 42
velesdb data get ./data my_vectors 42 --format table

# Delete points
velesdb data delete ./data my_vectors 1 2 3
```

`data upsert` operates on **vector collections only**. The `--vector` flag is
optional (an empty vector is used when omitted), but the collection rejects
vectors whose dimension does not match the configured dimension — that produces
`[VELES-004] Vector dimension mismatch: expected N, got M`. The `--id` flag is
required. The point replaces the one the id stores, and no flag gives a sparse
vector: use `data stream-insert` for a point that has one.

### Cursor pagination — `data scroll`

```bash
velesdb data scroll ./data my_vectors --batch-size 20
velesdb data scroll ./data my_vectors --batch-size 20 --cursor 20
velesdb data scroll ./data my_vectors --format table
```

| Flag | Default | Description |
|------|---------|-------------|
| `-b, --batch-size` | `20`, or `search.max_results` when that is lower | Points per page, at most `search.max_results` |
| `--cursor` | (first page) | Point ID to resume after |
| `-f, --format` | `json` | `table` or `json` |

JSON output carries the cursor for the next call:

```json
{
  "nextCursor": 1,
  "points": [
    {
      "id": 1,
      "payload": { "category": "tech", "title": "Rust in action" },
      "vector": [1.0, 0.0, 0.0, 0.0]
    }
  ]
}
```

### Streaming ingest — `data stream-insert`

Reads one JSON object per line from **stdin** and micro-batches the upserts:

```bash
printf '{"id":10,"vector":[0.1,0.2,0.3,0.4],"payload":{"title":"streamed"}}\n' \
  | velesdb data stream-insert ./data my_vectors --batch-size 100
```

```
✅ Stream insert complete: 1 inserted, 0 errors
```

| Flag | Default | Description |
|------|---------|-------------|
| `-b, --batch-size` | `100` | Points buffered before each upsert |

---

## Import / export

```bash
# Import from JSONL
velesdb data import data.jsonl \
  --database ./data \
  --collection documents \
  --dimension 768 \
  --metric cosine \
  --batch-size 1000

# Import from CSV (custom column names)
velesdb data import embeddings.csv \
  --database ./data \
  --collection docs \
  --id-column doc_id \
  --vector-column embedding

# Import from a VRB1 binary file (.bin / .vrb1) — zero-copy bulk path
velesdb data import vectors.bin \
  --database ./data \
  --collection docs

# Export to JSON (vector collections only)
velesdb data export ./data documents --output-file documents.json

# Export to JSONL or CSV (format inferred from the extension, or --format)
velesdb data export ./data documents --output-file documents.jsonl
velesdb data export ./data documents --output-file documents.csv --format csv

# Export only the rows matching a VelesQL filter condition
velesdb data export ./data documents -o tech.jsonl --where "cat = 'tech' AND id < 100"

# Export payloads only (omit vectors)
velesdb data export ./data documents --output-file meta.json --include-vectors false
```

> **Note on `--include-vectors`:** vectors and payloads are included by default.
> Pass `--include-vectors false` to export payloads only (the bare
> `--include-vectors` form still means "include").

### JSONL format for `data import`

Each line must be a valid JSON object:

```jsonl
{"id": 1, "vector": [0.1, 0.2, 0.3, 0.4], "payload": {"title": "Doc A", "category": "tech"}}
{"id": 2, "vector": [0.5, 0.6, 0.7, 0.8], "payload": {"title": "Doc B"}}
{"id": 3, "vector": [0.9, 0.0, 0.1, 0.2]}
```

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `id` | `u64` | yes | Unique point identifier |
| `vector` | `[f32]` | yes | Dense vector (must match the collection dimension) |
| `payload` | JSON object | no | Arbitrary JSON metadata |
| `sparse_vector` | sparse vector | no | For the default index: `{"42": 0.5}` or `{"indices": [42], "values": [0.5]}` |
| `sparse_vectors` | JSON object | no | Sparse vectors by index name, `""` for the default index |

`data stream-insert` reads a point the same way. A point replaces the one its id stores, payload and sparse vectors included: what the line leaves out is removed.

In a `.csv`, the sparse vectors are in the column `sparse_vectors`, a JSON object by index name, which `data export` writes. A second column of that name is a payload key. Lines with mismatched vector dimensions are counted as errors and skipped.

### VRB1 binary format for `data import` (`.bin` / `.vrb1`, since 2026-06-14)

A `.bin` / `.vrb1` file uses the VRB1 little-endian wire format: a 16-byte
header (`b"VRB1"` magic, `u32` count, `u32` dimension, `u8` id width = 8,
3 reserved zero bytes) followed by tightly-packed `u64` ids and row-major `f32`
vectors. It feeds the zero-copy bulk path and carries **no payloads** — use
`.jsonl` / `.csv` when payloads are needed. An id that is already stored gets the
new vector and keeps its payload and its sparse vectors. The declared dimension sizes a
freshly created collection, so `--dimension` is not required for `.bin` imports.

Any other extension is rejected with
`Unsupported file format: <ext>. Use .csv, .jsonl, or .bin (VRB1)`.

**`data import` flags:**

| Flag | Default | Description |
|------|---------|-------------|
| `-d, --database` | `./data` | Database directory |
| `-c, --collection` | (required) | Target collection name |
| `--dimension` | auto-detected | Vector dimension (detected from the first record if omitted) |
| `--metric` | `cosine` | Distance metric (`cosine`, `euclidean`, `dot`, `hamming`, `jaccard`) |
| `--storage-mode` | `full` | Storage mode (`full`, `sq8`, `binary`, `pq`, `rabitq`) |
| `--id-column` | `id` | ID column name (CSV only) |
| `--vector-column` | `vector` | Vector column name (CSV only) |
| `--batch-size` | `1000` | Insertion batch size |
| `--progress [true\|false]` | `true` | Show progress bar (`--progress false` to disable) |
| `--dry-run` | `false` | Validate and report without writing |
| `--on-conflict` | `upsert` | Existing-ID policy: `upsert`, `skip`, `fail` |
| `--continue-on-error` | `false` | Import valid records, report the invalid ones |
| `--error-report` | none | Write per-record errors to a JSONL file |

`data import` validates the whole file before writing. With neither flag, the
first invalid record aborts the command and nothing is written.
`--continue-on-error` imports the valid records and reports the rejected ones.
`--on-conflict skip` leaves existing points untouched (counted as skipped);
`--on-conflict fail` refuses before any write when an input ID already exists;
`upsert` keeps the historical overwrite behavior. `--dry-run` reports what
would happen — records, conflicts, errors — without creating or modifying a
collection. `--error-report <file>` writes every rejected record as
`{"line": N, "reason": "..."}` JSONL; in-memory error details are bounded
while the file captures the full stream.

**`data export` flags:**

| Flag | Default | Description |
|------|---------|-------------|
| `-o, --output-file` | `<collection>.<ext>` | Output file path (`<ext>` follows the format; `--output-file` because the global `--output` is the format) |
| `--format json\|jsonl\|csv` | inferred from `--output-file` extension, else `json` | Output file format |
| `--where '<cond>'` | none | VelesQL filter condition on exported rows (metadata predicates only — vector search, `similarity()`, `MATCH`, `$params` and subqueries are refused) |
| `--include-vectors [true\|false]` | `true` | Include vector data (`--include-vectors false` to omit) |

Formats: `json` is a pretty-printed array of `{id, vector, payload}` records,
`jsonl` is one compact record per line, `csv` is `id`, a JSON-array `vector`
column, then one column per payload key. A record whose point stores sparse
vectors has them in `sparse_vectors`, by index name; a CSV file has that column,
as JSON, when a point of the export has some. `--include-vectors false` leaves
them out with the dense ones. `data import` reads `jsonl` and `csv` files back.

Export operates on **vector collections only**. Exporting a graph or metadata
collection fails with
`Vector collection 'X' not found. Export requires a vector collection.`

---

## Query

```bash
# Execute a single VelesQL query
velesdb query execute ./data "SELECT * FROM documents LIMIT 10"
velesdb query execute ./data "SELECT * FROM docs WHERE category = 'tech' LIMIT 5" --format json

# Target a collection for a query with no FROM clause (e.g. a bare MATCH),
# mirroring the REST /query `collection` field
velesdb query execute ./data "MATCH (a)-[:KNOWS]->(b) RETURN a, b LIMIT 5" \
  --collection my_graph

# Multi-query fusion search (one fused result list)
velesdb query search ./data my_vectors \
  '[[0.1, 0.2, 0.3], [0.4, 0.5, 0.6]]' \
  -k 10 \
  --strategy rrf \
  --rrf-k 60

# Batch search (independent result list per query vector, run in parallel)
velesdb query batch-search ./data my_vectors \
  '[[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]]' -k 1

# Explain a query plan (default format: tree)
velesdb query explain ./data "SELECT * FROM docs WHERE vector NEAR [0.1, 0.2] LIMIT 5"
velesdb query explain ./data "SELECT * FROM docs LIMIT 10" --format json
```

**`query search` flags:**

| Flag | Default | Description |
|------|---------|-------------|
| `-k, --top-k` | `10` | Number of results to return |
| `-s, --strategy` | `rrf` | Fusion strategy: `average`, `maximum`, `rrf`, `weighted_rrf`, `weighted`, `relative_score` |
| `--rrf-k` | `60` | RRF k parameter (only used with the `rrf` and `weighted_rrf` strategies) |
| `--branch-weights` | — | Per-branch weights for `weighted_rrf`, comma-separated, one per query vector (e.g. `'0.7,0.3'`) |
| `-f, --format` | `table` | Output format (`table`, `json`) |

Strategy aliases: `average` (also `avg`), `maximum` (also `max`), `rrf`
(default), `weighted_rrf`, `weighted`, `relative_score` (also `rsf`), in any
case — the name grammar of `velesdb_core::FusionStrategy::from_name`, shared
with the server, Python, WASM and Tauri. `weighted_rrf` takes its per-branch
weights from `--branch-weights`. The `weighted` strategy uses core's default weights
(`avg_weight=0.6`, `max_weight=0.3`, `hit_weight=0.1`), the same as every other
surface; they are not configurable from the CLI.

**`query batch-search` flags:** `-k, --top-k` (default `10`) and
`-f, --format` (default `table`). Output groups results per query:

```
Batch Search Results (query 1)
  1. ID: 1 (score: 1.0000)
     Payload: {"category":"tech","title":"Rust in action"}
  Total: 1 result(s)

Batch Search Results (query 2)
  1. ID: 2 (score: 1.0000)
     Payload: {"category":"math","title":"Graph theory"}
  Total: 1 result(s)
```

**`query explain` formats:** `tree` (default, human-readable plan) or `json`.

```
Plan:
  Scan: docs
    Filter: category = 'tech'
    Limit: 10
  Estimated cost: 0.150 ms
```

---

## Analyze

```bash
# Collection statistics (point count, deletion ratio, index stats, column stats)
velesdb collection analyze ./data my_vectors
velesdb collection analyze ./data my_vectors --format json
```

---

## Graph

All graph subcommands take a database path and a graph collection name.

Both endpoints of `add-edge` must already exist — store a payload (or an
embedding) on each node first, otherwise the command fails with
`[VELES-022] Node with ID '...' not found`.

```bash
# Add an edge (nodes 100 and 200 already carry payloads — see store-payload below)
velesdb graph add-edge ./data my_graph 1 100 200 "AUTHORED_BY"

# List edges
velesdb graph get-edges ./data my_graph
velesdb graph get-edges ./data my_graph --label "AUTHORED_BY" --format json

# Node degree
velesdb graph degree ./data my_graph 100

# Traverse (BFS/DFS)
velesdb graph traverse ./data my_graph 100 \
  --algorithm bfs \
  --max-depth 3 \
  --limit 50 \
  --rel-types "AUTHORED_BY,CITES"

# Get neighbors
velesdb graph neighbors ./data my_graph 100 --direction both --format json

# Store payload on a graph node
velesdb graph store-payload ./data my_graph 100 '{"name": "Alice", "role": "author"}'

# Store payload + embedding on a node (embeddings-enabled graphs only)
velesdb graph store-payload ./data my_embedded_graph 100 \
  '{"name": "Alice"}' --vector '[0.1, 0.2, 0.3, ...]'

# Retrieve node payload
velesdb graph get-payload ./data my_graph 100

# Remove an edge by ID
velesdb graph remove-edge ./data my_graph 1

# Count edges and nodes
velesdb graph count ./data my_graph
velesdb graph count ./data my_graph --format json

# Search graph nodes by embedding similarity
# (requires a graph created with `collection create-graph --dimension N`)
velesdb graph search ./data my_embedded_graph '[0.1, 0.2, 0.3]' -k 10
velesdb graph search ./data my_embedded_graph '[0.1, 0.2, 0.3]' --format json

# List all nodes (paginated, 20 per page)
velesdb graph nodes ./data my_graph
velesdb graph nodes ./data my_graph --page 2
velesdb graph nodes ./data my_graph --format json
```

**`traverse` flags:**

| Flag | Default | Description |
|------|---------|-------------|
| `--algorithm` | `bfs` | `bfs` or `dfs` |
| `-d, --max-depth` | `3` | Maximum traversal depth |
| `-l, --limit` | `100` | Maximum number of results |
| `-r, --rel-types` | (all) | Comma-separated relationship type filter |
| `-f, --format` | `table` | Output format (`table`, `json`) |

### `graph doctor` — legacy phantom-edge audit

Audits edge-store entries whose source or target is not a stored node — an
id with neither an embedding nor a payload. A node stored with an embedding
alone, or one whose TTL has passed, is stored: its edges are left alone.
This can only happen in a database created before the #1442 `add_edge`
referential-integrity fix. Read-only by default; `--purge` and `--stub` are
mutually exclusive and idempotent.

```bash
velesdb graph doctor ./data my_graph                 # dry-run report
velesdb graph doctor ./data my_graph --purge         # remove phantom edges
velesdb graph doctor ./data my_graph --stub          # seed a {} payload for each missing endpoint
velesdb graph doctor ./data my_graph --format json
```

`graph doctor` is CLI-only — it has no REPL equivalent. See
[GRAPH_PATTERNS.md](GRAPH_PATTERNS.md).

> **Naming note:** the REPL uses `.graph edges` while the CLI uses
> `graph get-edges`. Both do the same thing.

---

## Index management

```bash
# Create a secondary index
velesdb index create ./data my_vectors category

# Create a property index
velesdb index create ./data my_vectors name --index-type property --label Person

# Create a range index
velesdb index create ./data my_vectors price --index-type range --label Product

# List indexes
velesdb index list ./data my_vectors
velesdb index list ./data my_vectors --format json

# Drop an index
velesdb index drop ./data my_vectors Person name
```

`--label` is required for the `property` and `range` index types.

---

## SIMD diagnostics

```bash
# Show the SIMD level detected on this machine
velesdb simd info

# Measures nothing: points to the micro-benchmarks, which run with
# `cargo bench -p velesdb-core --bench simd_benchmark`
velesdb simd benchmark
```

See [SIMD_PERFORMANCE.md](../reference/SIMD_PERFORMANCE.md).

---

## License management

```bash
# Show current license status
velesdb license show

# Activate a license
velesdb license activate <license_key>

# Verify a license without activating it
velesdb license verify <license_key> --public-key <base64_public_key>
```

License keys have the form `base64_payload.base64_signature` (Ed25519).
`license show` and `license activate` read the public key from
`VELESDB_LICENSE_PUBLIC_KEY`; when the variable is unset, a development
fallback key is used and a warning is printed. Set it with:

```bash
export VELESDB_LICENSE_PUBLIC_KEY=<base64_encoded_public_key>
```

---

## Shell completions

```bash
# Bash
velesdb completions bash > /etc/bash_completion.d/velesdb

# Zsh (add ~/.zfunc to fpath in .zshrc)
velesdb completions zsh > ~/.zfunc/_velesdb

# Fish
velesdb completions fish > ~/.config/fish/completions/velesdb.fish

# PowerShell
velesdb completions powershell | Out-String | Invoke-Expression

# Elvish
velesdb completions elvish > ~/.config/elvish/lib/velesdb.elv
```

---

## Agent

`velesdb agent` asks a natural-language question about a database through a
bounded Reason→Act loop (8 iterations by default, `--max-iterations N` for
1..=32) over whitelisted VelesQL tools —
`list`, `describe`, `search`, `hybrid`, `explain`, `aggregate`, `graph`. Every
iteration is logged (thought / action / observation) and the answer cites the
tool outputs it used; `--save <file>` also writes that transcript as JSON. The
same loop is available in the REPL as `.agent <question>`, with `.agent tools`,
`.agent max-iterations [N]` and `.agent save <file>`.

```bash
velesdb agent ./data what collections exist
velesdb agent ./data --format json "find documents about rust"
velesdb agent ./data --max-iterations 4 --save transcript.json "count docs by kind"
```

The agent may only call these whitelisted tools — anything else is refused:

| Tool | Signature | Runs |
|------|-----------|------|
| `list` | `list()` | all collection names |
| `describe` | `describe(<collection>)` | stats + row count |
| `search` | `search(<collection> <field> <term>)` | `SELECT … WHERE field MATCH 'term'` |
| `hybrid` | `hybrid(<collection> <field> <term>)` | same query flagged hybrid (offline: runs the MATCH branch and says so) |
| `explain` | `explain(<collection> <field> <term>)` | `EXPLAIN` of that query |
| `aggregate` | `aggregate(<collection> <field>)` | `SELECT field, COUNT(*) … GROUP BY` |
| `graph` | `graph(<graph> <node_id>)` | BFS traversal from the node |

Verified against the binary with no LLM reachable (deterministic offline
router answers; only the `notice:` cause text varies with the failure):

```
$ velesdb agent ./data what collections exist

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

Backend: if an Ollama instance answers `GET $VELESDB_AGENT_URL/api/tags`
(default `http://127.0.0.1:11434`), reasoning delegates to
`$VELESDB_AGENT_MODEL` (default `qwen3:4b`) — same extractor-style contract
`velesdb-memory` uses. When the LLM is unusable — unreachable, timed out, a
non-2xx answer (404 for an unpulled model, 500…), at the probe or mid-loop — the
agent runs a documented deterministic offline router over the same tools and
prints a `notice:` line with the cause (the JSON `fallback` field; `null` when
the LLM answered). No LLM is ever required; `--format json` prints the full
transcript (`answer`, `backend`, `fallback`, `iterations`, `sources`) for
scripting. In the REPL the backslash alias `\\agent` works too — see the
[REPL reference](CLI_REPL_REFERENCE.md#react-agent).

---

## Building the Debian package

The crate carries a `cargo-deb` configuration
(`[package.metadata.deb]` in `crates/velesdb-cli/Cargo.toml`). It packages the
`velesdb`, `velesdb-server` and `velesdb-migrate` release binaries, so build
them first:

```bash
cargo build --release -p velesdb-cli -p velesdb-server -p velesdb-migrate
cargo deb -p velesdb-cli
sudo dpkg -i target/debian/velesdb-cli_*.deb
```

The binary is installed as `velesdb` in `/usr/bin/`. Prebuilt `.deb` files are
attached to each GitHub release — see [INSTALLATION.md](INSTALLATION.md).

---

## Error reference

Errors actually emitted by the CLI, with their cause and remedy.

| Error | Cause | Fix |
|-------|-------|-----|
| `Collection 'X' not found` | The collection does not exist, or you used a command that expects a specific type (e.g. `data upsert` requires a vector collection but 'X' is a graph collection). | Check the name with `velesdb collection list ./data` or `.collections`. Use the command matching the collection type. |
| `Vector collection 'X' not found` | A vector-specific command (`data upsert`, `data delete`) was used on a graph or metadata collection. `data get` reports the same situation as `Collection 'X' not found`. | Use the correct collection type, or create a vector collection. |
| `Vector collection 'X' not found. Export requires a vector collection.` | `data export` was pointed at a graph or metadata collection. | Export only supports vector collections. Use `.export` in the REPL for metadata collections. |
| `Graph collection 'X' not found` | A graph command was used but the collection is not a graph collection. | Verify the type with `.schema X`, or create it with `collection create-graph`. |
| `[VELES-004] Vector dimension mismatch: expected N, got M` | The vector length does not match the collection's configured dimension. | Fix the vector length. During import, mismatched lines are skipped and counted in `errors`. |
| `Failed to open database` | The database path is incorrect, the directory does not exist, or permissions are insufficient. | Verify the path exists and is writable. |
| `null` from `data get` | The requested point ID does not exist. | `data get` prints `null` in JSON format, or `❌ Point with ID X not found` in table format. |
| `Parse error: …` / `= expected …` | Invalid VelesQL syntax. | Compare against the [VelesQL spec](../VELESQL_SPEC.md). |
| `Empty file` | The import file contains no records. | Verify the file is not empty and uses a supported format. |
| `Unsupported file format: X. Use .csv, .jsonl, or .bin (VRB1)` | `data import` received an unsupported extension. | Convert or rename the file. |
| `config file not found` | `--config` / `VELESDB_CONFIG` points at a missing file. | Fix the path — the CLI fails fast instead of falling back to defaults. |
| `failed to load VelesDB config from velesdb.toml (read implicitly …)` | No `--config`, and the `./velesdb.toml` of the working directory is invalid. | Fix that file, or pass `--config <file>` to use another one. |

Numeric `VELES-*` codes are listed in
[ERROR_CODES.md](../reference/ERROR_CODES.md).

---

Last updated: 2026-11-11 · Applies to: velesdb-core 8.2.0
