# VelesDB Storage Format Specification

**Version**: 1.0.0<br>
Last updated: 2026-08-12 · Applies to: velesdb-core 8.2.0<br>
**Status**: Stable

## Overview

VelesDB persists data in a binary format optimized for:
- Fast memory-mapped access (mmap)
- Crash recovery via Write-Ahead Log (WAL)
- Incremental updates with append-only logs
- Fast cold-start via snapshots

## File Layout

```
collection_directory/
├── config.json          # Collection configuration (JSON)
├── collection.lock      # Empty: locked by the process that has the collection open
├── vectors.dat          # Memory-mapped vector data
├── vectors.idx          # Vector ID → offset index
├── vectors.wal          # Vector WAL for durability
├── index.recheck        # Empty: the next open compares every vector with the HNSW index (transient)
├── payloads.log         # Append-only payload WAL
├── payloads.snapshot    # Payload index snapshot (optional)
├── native_meta.bin      # HNSW metadata sidecar (dimension, metric, generation)
├── native_mappings.bin  # HNSW id ↔ internal-index mappings sidecar
├── native_hnsw.gen      # HNSW save-generation marker
├── native_hnsw.*        # HNSW graph dump files (incl. native_hnsw.vectors, the single vector store)
├── edge_store.bin       # Graph edge store (whole-file snapshot, any collection with edges)
├── edges.wal            # Graph edge WAL (any collection that writes edges)
├── property_index.bin   # Graph property index (graph collections)
├── bm25.snapshot        # BM25 full-text index snapshot (when text-indexed)
├── bm25.wal             # BM25 WAL (when text-indexed)
├── bm25.coverage        # What the BM25 snapshot covers (when text-indexed)
├── sparse[-name].snapshot             # Sparse generation manifest (commit point)
├── sparse[-name].wal                  # Generation-tagged sparse WAL
├── sparse[-name].{idx,terms,meta}      # Sparse slot 0 / legacy layout
├── .sparse[-name].next.{idx,terms,meta} # Hidden sparse slot 1
├── sparse[-name].moving-aside         # Marker of a sparse index being moved aside (transient)
└── <file>.unreadable-<unix ms>[-<n>]  # Bytes an open could not read, kept (see Quarantine Files)
```

A create builds the collection in a staging directory of its own,
`.creating-<unix ms>-<n>/<name>` in the data directory, and renames it onto
its name, in one step, once `config.json` — the last file it writes — and
the directory's entries are durable: a crash at any point leaves the
whole collection under the name, or nothing. A create that fails removes
the staging directory with all it wrote; one that finds something under
the name when it renames — a directory another program made meanwhile —
is refused (`VELES-001`) and replaces nothing (an empty directory aside,
which a rename on Unix replaces). A data directory can also hold
`<collection>.unreadable-<unix ms>[-<n>]` directories beside its
collections: collections that could not be opened and were dropped (see
Quarantine Files). They are no collections: start-up skips them.

A delete renames the collection's directory aside first, in one step, to
`.deleting-<unix ms>-<n>-<name>` in the data directory, then removes it
from there: a crash, or a file that cannot be removed, leaves the whole
collection under its name, or nothing under it. The rename is made with
the collection open; Windows refuses it then, and so can a mount point.
The collection's `config.json` is renamed to `.velesdb-deleted` instead,
the tombstone, and the directory is no collection from there on: it holds
no `config.json`, which 8.2.0 takes for no collection too. Its files are
removed once the database has closed them, or, if Windows keeps one that
something else has open or mapped, by the next create of the name — refused with `VELES-039`
until it can — or the next open of the database. When both renames fail,
the delete fails and has changed nothing. A directory with both
`config.json` and the tombstone is a collection, and the tombstone is
ignored: a delete never leaves the pair, so someone put the
`config.json` back. No file is removed before the rename is on disk. A
collection's name
never starts with a dot, so a `.creating-*` or `.deleting-*` entry is
never a collection: it is a create a crash stopped before its rename, or
a removal a crash stopped or that failed, and the database's open
removes it — for a link, what it leads to, then the link — before it
loads any collection, and so it does with a directory left under a
collection's name with the tombstone.

Any other directory of the data directory without `config.json` — another
program's state kept there, or what a create of an earlier build, which
built in place, left when it stopped part way — is not the database's:
start-up skips it and leaves it as it is, it is listed nowhere, and a
create or a delete of its name is refused with `VELES-039`, the message
naming the directory, nothing changed. It is moved out of the data
directory by hand.

### Files replaced whole

`config.json`, `collection.stats.json`, `vectors.idx`, `index.recheck`,
`payloads.snapshot`, the `native_*`, `rabitq.idx`, `sq8.idx`,
`codebook.pq`, `rotation.opq`, `edge_store.bin`, `property_index.bin`,
`range_index.bin`, `bm25.snapshot`, `bm25.coverage` and the sparse
snapshots are never written in place, nor is a WAL that is cut down, with
one exception: `native_hnsw.vectors`, which the graph reads through a memory
map, also takes new vectors at its end; a save rewrites its header, and a
reorder of the index moves the vectors it holds, `index.recheck` written
before either. Otherwise the new content goes to
`<file>.tmp.<6 letters or digits>` beside the file, is synced, and is renamed
over it. A file has the mode and the group of the one it replaces — where the
process may not give it that group, the group it has gets no right that others
have not — and `0666` less the umask when it replaces none; an access control
list is not kept. A link is replaced by a file, and what it led to is left. A
temporary file a crash left is never read, and the next open of the collection,
which holds `collection.lock`, removes it: one whose name is that of a file
above, no other.

## Configuration File (config.json)

The file is the `CollectionConfig` struct of
`crates/velesdb-core/src/collection/collection_config.rs`, written by
`serde_json::to_string_pretty` (`save_config` in `collection/core/flush.rs`). This
is what the engine writes for a new, empty vector collection in a directory named
`documents`, of dimension 128, cosine, full-precision storage, created by
`VectorCollection::create_with_hnsw_params` with
`HnswParams::custom(64, 400, 50_000)`:

```json
{
  "name": "documents",
  "dimension": 128,
  "metric": "Cosine",
  "point_count": 0,
  "schema_version": 2,
  "storage_mode": "full",
  "metadata_only": false,
  "pq_rescore_oversampling": 4,
  "hnsw_params": {
    "max_connections": 64,
    "ef_construction": 400,
    "max_elements": 50000,
    "storage_mode": "full",
    "link_alpha": 1.0
  }
}
```

A collection created without explicit HNSW parameters has no `hnsw_params` key:
the engine then derives them from the dimension (`HnswParams::auto`).

The two keys do not go together the same way on every creation path. The
constructors that take HNSW parameters and nothing else write
`"pq_rescore_oversampling": null` beside them, not `4`:

| Created through | `pq_rescore_oversampling` | `hnsw_params` |
|-----------------|---------------------------|---------------|
| `Database::create_vector_collection`, `create_vector_collection_with_options`, and `create_vector_collection_with_overrides` given no override and `None` for the factor (it falls back to `create_vector_collection_with_options`); `create_vector_collection_with_settings` given neither an override nor the factor; REST `POST /collections` with no `hnsw_*` field and no `pq_rescore_oversampling` | `4` | absent |
| The same calls on a database whose configuration has an `[hnsw]` section that sets `m` or `ef_construction`; `VectorCollection::create_with_hnsw_params` | `4` | present |
| REST `POST /collections` with `hnsw_m`, `hnsw_ef_construction`, `hnsw_max_elements` or `hnsw_alpha`; `Database::create_vector_collection_with_hnsw` and `VectorCollection::create_with_hnsw`; `create_vector_collection_with_overrides` given at least one override and `None` for the factor; `create_vector_collection_with_settings` given at least one override and no factor; `create_vector_collection_with_params` and `VectorCollection::create_with_params` given `None` for the factor | `null` | present |
| REST `POST /collections` with `pq_rescore_oversampling: N`; `create_vector_collection_with_settings` given the factor `N` | `N` | present when an `hnsw_*` field, or an override, is given too or the configuration's `[hnsw]` section sets `m` or `ef_construction`, absent otherwise |
| `create_vector_collection_with_overrides`, `create_vector_collection_with_params` and `VectorCollection::create_with_params` given `Some(n)` | `n` | present |

`null` is a value, not a missing key: the serde default of `4` applies only to a
file that has no such key, and a `null` read back stays `null`, which turns the
rescoring pass off (see the table below).

### Fields

"Required" is what `Collection::open()` needs to read the file back: a required
field has no serde default, and a file without it is rejected.

| Field | Type | Required | Description |
|-------|------|----------|-------------|
| `name` | string | yes | Collection name: the name of its directory |
| `dimension` | integer | yes | Vector dimension (`0` for a metadata-only collection, or a graph collection without embeddings) |
| `metric` | string | yes | Distance metric, by its variant name: `"Cosine"`, `"Euclidean"`, `"DotProduct"`, `"Hamming"` or `"Jaccard"` |
| `point_count` | integer | yes | Number of points at the last save |
| `schema_version` | integer | no (absent reads as `1`) | On-disk format version, written as `2` (see below) |
| `storage_mode` | string | no (`"full"`) | Vector storage, lowercase: `"full"`, `"sq8"`, `"binary"`, `"productquantization"` or `"rabitq"` |
| `metadata_only` | boolean | no (`false`) | A collection that holds payloads and no vectors |
| `pq_rescore_oversampling` | integer or `null` | no (`4`) | Oversampling factor of the rescoring pass under product quantization; `null` turns the pass off |
| `hnsw_params` | object | no (omitted) | The HNSW parameters the collection was created with: `max_connections`, `ef_construction`, `max_elements` (all three required inside the object), `storage_mode` (`"full"` when absent) and `link_alpha`, the `alpha` of the rule that chooses links (`1.0` when absent). Up to 8.x the key was `alpha`, whose sense was the reverse: it is not read |
| `indexed_fields` | string[] | no (`[]`) | Payload fields with a secondary index (`CREATE INDEX`); rebuilt from payloads on open (EPIC-081). Omitted when empty |

Six more optional fields are written only when set: `graph_schema` and
`embedding_dimension` (graph collections), `deferred_indexing`,
`async_index_builder`, `auto_reindex_config` and `streaming_config`.

### schema_version

The `schema_version` field tracks the on-disk format version for forward-compatibility protection.

| Value | Behavior |
|-------|----------|
| absent | Treated as `1` (backward compatibility with pre-versioned collections) |
| `0` | Treated as `1` (backward compatibility) |
| `1` | Older version -- read with serde defaults for the fields added in v2 |
| `2` | Current version -- normal operation |
| `> CURRENT_SCHEMA_VERSION` | Rejected with `VELES-036 IncompatibleSchemaVersion` |

This field is validated at collection load time (`Collection::open()`). When a newer VelesDB writes a collection with a higher schema version, older binaries refuse to open it rather than silently corrupting data. The current schema version is defined as `CURRENT_SCHEMA_VERSION = 2` in `crates/velesdb-core/src/collection/collection_config.rs`.

## Vector Storage (vectors.dat)

### Architecture

```
┌─────────────────────────────────────────────────────────────────┐
│                    MEMORY-MAPPED DATA FILE                       │
├─────────────────────────────────────────────────────────────────┤
│ Vector 0: [f32; dimension]                                       │
│ Vector 1: [f32; dimension]                                       │
│ Vector 2: [f32; dimension]                                       │
│ ...                                                              │
│ Vector N: [f32; dimension]                                       │
└─────────────────────────────────────────────────────────────────┘
```

### Vector Entry Format

| Field | Size | Type | Description |
|-------|------|------|-------------|
| data | dimension × 4 | [f32] | Vector components (little-endian) |

### Alignment Guarantees

- All vectors are 4-byte aligned (f32 alignment)
- Each vector occupies exactly `dimension × 4` bytes
- Offsets are verified at runtime before pointer casting

### Pre-allocation Strategy

| Parameter | Value | Description |
|-----------|-------|-------------|
| Initial size | 16 MB | Handles small-medium datasets |
| Min growth | 64 MB | Minimum resize increment |
| Growth factor | 2× | Exponential growth for amortized O(1) |

## Vector Index (vectors.idx)

Maps vector IDs to file offsets in the data file.

```
┌─────────────────────────────────────────────────────────────────┐
│                      INDEX ENTRIES                               │
├─────────────────────────────────────────────────────────────────┤
│ Entry: ID (8 bytes, u64) + Offset (8 bytes, u64)                │
│ ...                                                              │
└─────────────────────────────────────────────────────────────────┘
```

The file is always replaced atomically: a persist writes a staging file of
its own name (`vectors.idx.tmp.<random>`), fsyncs it, renames it over
`vectors.idx` and fsyncs the directory (POSIX), so a crash mid-persist, or
two persists at once, leave a complete index. `config.json` and
`payloads.snapshot` are replaced the same way.
A 0-byte `vectors.idx` (torn in-place rewrite by older versions) is treated
as absent and the index is rebuilt from WAL replay; any other unreadable
index fails `open()` as corrupt.

## Vector WAL (vectors.wal)

Write-Ahead Log for vector durability.

### WAL Entry Format

```
STORE entry:
┌──────────┬──────────┬──────────┬─────────────────────┬───────────┐
│ Op (1B)  │ ID (8B)  │ Len (4B) │ Data (Len bytes)    │ CRC32 (4B)│
│ 0x01     │ u64 LE   │ u32 LE   │ [f32; dimension] LE │ u32 LE    │
└──────────┴──────────┴──────────┴─────────────────────┴───────────┘

DELETE entry:
┌──────────┬──────────┬───────────┐
│ Op (1B)  │ ID (8B)  │ CRC32 (4B)│
│ 0x02     │ u64 LE   │ u32 LE    │
└──────────┴──────────┴───────────┘
```

The CRC32 covers all preceding fields of the record (`op + id [+ len + data]`).

### WAL Entry Types

| Type | Value | Description |
|------|-------|-------------|
| STORE | 0x01 | Vector insertion/update |
| DELETE | 0x02 | Vector deletion |
| Legacy compaction marker | 0x04 | Bare byte appended after compaction by earlier versions; carries no payload and is skipped on replay |

### CRC32 Framing and Bounded Lengths

The vector WAL is **CRC32-framed**: each record carries a trailing CRC that is
verified before the record is applied. Length fields read from the WAL (payload
byte length, vector dimension) are bounded against the remaining file size
before any buffer is allocated, so a corrupt or malicious length field cannot
drive an unbounded allocation. A WAL in which the scan from its first byte
reaches *no* record that validates its CRC is
treated as the pre-CRC **legacy format**: it is not replayed (the persisted
index is authoritative for that data) and it is emptied at open, because a CRC
frame appended behind bytes replay cannot read would itself be unreadable on
the next open (2026-12-13).

### Durability (`DurabilityMode`)

| Mode | STORE / DELETE acknowledgement |
|------|--------------------------------|
| `Fsync` | The WAL record is written **and `fsync`-ed** before the call returns `Ok`. This now holds for single `store` **and** `delete`: a delete is made durable *before* the destructive on-disk hole-punch, so a crash can never lose a delete and silently resurrect the id on replay. |
| `FlushOnly` | WAL buffer is flushed (not fsynced); durability is the caller's responsibility via `flush()`. |
| `None` | WAL is skipped entirely (bulk-import fast path); those writes are not crash-recoverable. |

## Payload Storage (payloads.log)

Append-only log for JSON payloads. Records are CRC32-protected.

### Log Entry Format

```
STORE entry:
┌──────────┬──────────┬──────────┬─────────────────────┬───────────┐
│ Type (1B)│ ID (8B)  │ Len (4B) │ JSON Data (Len B)   │ CRC32 (4B)│
│ 0xC3     │ u64 LE   │ u32 LE   │ UTF-8 JSON          │ u32 LE    │
└──────────┴──────────┴──────────┴─────────────────────┴───────────┘

DELETE entry:
┌──────────┬──────────┬───────────┐
│ Type (1B)│ ID (8B)  │ CRC32 (4B)│
│ 0xC4     │ u64 LE   │ u32 LE    │
└──────────┴──────────┴───────────┘
```

The CRC32 covers all preceding fields of the record.

The JSON data is the payload as one document, read back with `serde_json`,
which parses at most 127 nested arrays and objects and, with the
`float_roundtrip` feature core enables, returns every float bit for bit
(edge-WAL records and snapshot properties are read the same way). Every ingest path
refuses, with `VELES-017` and before writing anything, a payload nested
deeper than `MAX_VALUE_DEPTH` (124, the payload counting as the first
level): the payload log itself would read back up to 127, but the deepest
document core writes a payload into, the agent-memory snapshot, holds it
three levels down, and one bound for every stored value (edge properties
have the same) keeps every collection's data portable into agent memory.

### Entry Types

| Type | Value | Description |
|------|-------|-------------|
| STORE | 0xC3 | CRC-protected payload insertion/update |
| DELETE | 0xC4 | CRC-protected payload deletion (tombstone) |
| Legacy STORE | 0x01 | Pre-CRC store record (read-compat only) |
| Legacy DELETE | 0x02 | Pre-CRC delete record (read-compat only) |

## Payload Snapshot (payloads.snapshot)

Binary snapshot of the payload index for fast cold-start recovery.

### Snapshot Format

```
┌─────────────────────────────────────────────────────────────────┐
│                    SNAPSHOT HEADER                               │
├──────────┬──────────┬──────────────┬────────────────────────────┤
│ Magic(4B)│ Ver (1B) │ WAL Pos (8B) │ Entry Count (8B)           │
│ "VSNP"   │ 0x01     │              │                            │
├──────────┴──────────┴──────────────┴────────────────────────────┤
│                    INDEX ENTRIES                                 │
├─────────────────────────────────────────────────────────────────┤
│ Entry: ID (8B, u64) + Offset (8B, u64)                          │
│ ...                                                              │
├─────────────────────────────────────────────────────────────────┤
│                    FOOTER                                        │
├─────────────────────────────────────────────────────────────────┤
│ CRC32 (4B)                                                       │
└─────────────────────────────────────────────────────────────────┘
```

### Header Fields

| Offset | Size | Type | Description |
|--------|------|------|-------------|
| 0 | 4 | bytes | Magic: `VSNP` (0x56534E50) |
| 4 | 1 | u8 | Snapshot format version |
| 5 | 8 | u64 | WAL position at snapshot time |
| 13 | 8 | u64 | Number of entries |

### Snapshot Threshold

Default: 10 MB of WAL since last snapshot triggers automatic snapshot creation.

## Sparse Index Snapshots

Sparse compaction publishes `idx`, `terms`, and `meta` as one logical
generation. It first fsyncs the current WAL, writes every file into the
inactive slot through the durable atomic-replacement primitive, and then
atomically replaces the small `.snapshot` manifest. The manifest is the sole
commit point and records both the active slot and its non-zero generation.

Only after that manifest replacement is durable is the sparse WAL reset to a
generation header. Replay applies a WAL only when its generation matches the
committed snapshot, so a crash cannot combine files or mutations from
different generations. A crash before the commit keeps the previous slot plus
its WAL authoritative; a crash after it uses the new complete slot and ignores
the now-stale WAL until the durable reset completes. Before a later mutation
is appended, the writer verifies the WAL header and durably realigns any stale
WAL to the committed generation.

A flush writes the snapshot without holding the index. It copies the index,
and reads the point its WAL's acknowledged entries end at, under the locks
every sparse change holds; writes and publishes the snapshot with them
released, while changes keep appending to the WAL; then rewrites the WAL,
atomically, as the new generation's header followed by the entries appended
since. The manifest (version 2) records that point — the generation of the
WAL's header then (none for a headerless WAL) and the byte offset its
acknowledged entries ended at — so until the rewrite is durable, a WAL still
of that generation is replayed from that offset: the entries before it are
in the snapshot, the ones after it were appended while the snapshot was
written. A writer appending to such a WAL leaves it as it is. A version-1
manifest records no point and is read as before; what 8.2.0, which reads
only version 1, does with a version-2 manifest is in "Going back to 8.2.0",
below.

A write whose points carry vectors for several sparse indexes appends to
each index's WAL in turn, each append synced. When one refuses, what the
batch appended to the others is cut back off them, and each cut synced,
before the write's error is returned (`BatchAppends::all_or_none`); a cut
that fails leaves its WAL refusing appends until it is settled. The WALs
are separate files with no commit record across them, and this is the
limit of that rule: a process that stops after an earlier WAL synced the
batch's entry and before that WAL's cut is synced — or after its cut
failed — leaves the entry there, and the next open replays it. The write,
refused or never answered, is then in that one index and in none of the
others. A caller that gets an error from such a write, or no answer,
writes the point again or deletes it, which makes the indexes agree.

Collections without a `.snapshot` manifest remain backward compatible: the
unprefixed or named `idx`/`terms`/`meta` files are loaded as the legacy slot,
and the headerless WAL is replayed as before. The first manifested compaction
uses the hidden slot so loss of that first manifest still leaves the legacy
slot and WAL available.

A sparse index that is on disk and does not load is never left out of an
open collection — the collection would write a new index over its files.
What the open does depends on why the load failed:

| What the open finds | What it does |
|---------------------|--------------|
| A file that was read and does not decode (a damaged `idx`, `terms` or `meta`, a manifest naming a slot or a generation no version writes, a WAL header cut short, a framed WAL entry whose body is not an entry) | Moves **every** file of the index aside, each to `<file name>.unreadable-<unix ms>`, logs an error with the paths, and opens the collection without the index |
| A file the manifest or the directory names that is not there; a WAL that carries a generation where no manifest is | Fails the collection's open; no file is moved or changed |
| A file that cannot be read; a manifest, `meta` file or WAL header of a format version this build does not read; a WAL tail that cannot be kept or cut; a compaction that fails | Fails the collection's open; no file is moved or changed |

The move aside is marked. `sparse[-name].moving-aside`, holding the time
of the move in milliseconds, is written durably before the first rename
and removed after the last; the files are renamed manifest first. An open
that finds the marker finishes that move, under the marker's time, before
it loads the index. Nothing else makes an open move a file it did not
itself find undecodable: a quarantine file lying beside an index says
nothing of the files that are there now.

A named index is discovered by its manifest, its `meta` file, its WAL or
its marker — an index written to and never flushed has a WAL and nothing
else.

## Quarantine Files

Bytes the database cannot read are never removed and never written over:
they are kept beside where they were, under `<name>.unreadable-<unix
milliseconds>`, with a `-<n>` suffix while that name is taken. The name
is reserved exclusively first, so an earlier quarantine is never
replaced. Nothing under such a name is read again by the database; it is
there for a manual recovery and can be removed.

| Name | What it holds | Written by |
|------|---------------|------------|
| `edge_store.bin.unreadable-<ms>` | An edge snapshot that could not be decoded, whole | `open()` (see Graph Edge Snapshot) |
| `edges.wal.unreadable-<ms>`, `bm25.wal.unreadable-<ms>`, `sparse[-name].wal.unreadable-<ms>` | What the WAL held and its replay could not read: its torn tail — a last frame cut short or failing its CRC, or a run of zero bytes to the end — and the torn frames 8.2.0 left before others (Torn tail vs mid-stream corruption); for a `bm25.wal` with such a frame, or a corrupt one, the whole WAL | `open()`, which writes and syncs the copy, then takes the bytes out of the WAL, so the next append is read back. An open that can neither keep them nor take them out fails, and leaves the WAL as it was |
| `payloads.log.unreadable-<ms>`, `vectors.wal.unreadable-<ms>` | What the replay of the log could not read: of the payload log, everything from the first record it cannot read on; of the vector log, that and each record it skipped because it fails its CRC or holds no vector of the collection's dimension; the whole vector log when no record of it validates (a log of the format without CRCs included) | `open()`, which writes and syncs the copy, then cuts the bytes off the payload log, or empties the vector log, whose readable records are in the data file by then. An open that cannot keep them fails, and leaves the log as it was |
| `sparse[-name].*.unreadable-<ms>`, `.sparse[-name].next.*.unreadable-<ms>` | Every file of a sparse index that could not be decoded, under one time | `open()` (see Sparse Index Snapshots) |
| `<collection>.unreadable-<ms>/` (in the data directory) | The whole directory of a collection that could not be opened | `Database::delete_collection` / `DROP COLLECTION` on that name: the directory is renamed, nothing in it is removed, and the name is free again |

## Graph Edge Snapshot (edge_store.bin)

Every edge of the collection, written whole by `flush()` as a postcard
encoding of the edge store, atomically (fsynced `*.tmp` renamed over the
file). The edge WAL (`edges.wal`) records each mutation before it is applied
(an added edge as its JSON object, a removal as an 8-byte little-endian id);
`flush()` writes the snapshot of the store as it was when the WAL's
acknowledged entries ended at some length, then drops the entries before
that length from the WAL — truncating it when nothing was appended since,
else replacing it, atomically, by the entries appended since — and
`open()` loads the snapshot and replays the WAL on top of it. A stop between
the snapshot and the drop replays entries the snapshot already holds: an
edge replay applies them idempotently. The snapshot carries no checksum:
a damaged byte makes the whole file undecodable (see below).

The snapshot holds the `edges`, `outgoing` and `incoming` maps, in that
order. Each edge is its id, source, target and label, then its properties.
Those are written as **one JSON string** (the empty string when there are
none), because a `serde_json::Value` cannot be decoded from postcard, a
format that does not describe itself. An empty string and an empty map have
the same postcard bytes, so a snapshot of edges without properties has the
same bytes as the one 7.1.0 and earlier wrote, in both directions; one that
7.1.0 or earlier wrote with properties cannot be decoded, and 7.x cannot
decode one 8.0 wrote with properties either. The form is private to the
snapshot: `GraphEdge`'s serde form, in the WAL and the API, keeps the
properties as a JSON object, and `EdgeStore` has no serde form.

Properties may nest at most `MAX_VALUE_DEPTH` (124) levels of arrays and
objects, the properties map counting as the first: `serde_json` reads back
127 (`MAX_JSON_NESTING`), and the deepest JSON document core writes an edge
into, the agent-memory snapshot, holds it three levels down. `add_edge`
refuses deeper ones with `VELES-017`. The snapshot itself refuses only
properties past 127 levels, which it could not read back, so an edge a 7.x
edge WAL replays at 125 or 126 levels still snapshots.

A missing `edge_store.bin` opens as an empty edge store (a collection that
never had edges, or one from before edges were persisted). One that cannot
be decoded is **quarantined**: `open()` logs the decode error, renames the
file to `edge_store.bin.unreadable-<unix milliseconds>` (the name is
reserved exclusively first, with a `-<n>` suffix while it is taken, so an
earlier quarantine is never replaced; the rename is synced to disk, and a
failed sync is logged, never undone), and opens the collection with the
edges the WAL still holds. An empty `.unreadable-*` file is a reservation a
crash left unused. Left in place, the file
would be overwritten by the next flush; moved aside, it keeps every byte for
a manual recovery. Edge ids allocated afterwards (the server picks the
highest id + 1) may reuse ids the quarantined file holds, which a recovery
that merges it back must resolve. A snapshot that cannot be read at all
(permissions, I/O), or cannot be moved aside, fails the collection's open
with an I/O error (`VELES-011`) and is left untouched; `Database::open` then
leaves that collection out and logs the reason as an error, as it does for
any collection that fails to open. Such a collection is in no registry: a
create of its name is refused with the reason, and a delete moves its
directory aside whole (see Quarantine Files).

## Endianness

All multi-byte integers are stored in **little-endian** format.

## Checksums

### Algorithm

- **CRC32** (IEEE 802.3 polynomial: 0xEDB88320)
- Used for snapshot integrity validation

### Validation

- Snapshot CRC32 verified on load
- Invalid checksum triggers WAL replay fallback

## Recovery Process

```
┌─────────────────────────────────────────────────────────────────┐
│                    RECOVERY FLOW                                 │
├─────────────────────────────────────────────────────────────────┤
│                                                                  │
│  1. Load config.json                                             │
│     │                                                            │
│     ▼                                                            │
│  2. Try load payloads.snapshot                                   │
│     │                                                            │
│     ├─── CRC OK ──► Load index from snapshot                     │
│     │               Replay WAL from snapshot position            │
│     │                                                            │
│     └─── CRC FAIL ► Replay entire payloads.log                   │
│                                                                  │
│  3. Load vectors.idx + vectors.dat                               │
│     │                                                            │
│     ▼                                                            │
│  4. Replay vectors.wal (crash-safe order, see below)             │
│     │                                                            │
│     ▼                                                            │
│  5. Create HNSW index (see note below)                           │
│     │                                                            │
│     ▼                                                            │
│  6. Reconcile the HNSW index with storage                        │
│     │                                                            │
│     ├─── Id missing on one side ──► Index it, or remove it       │
│     │                                                            │
│     └─── Id named by vectors.wal ─► Compare its vector (every    │
│                                     id if index.recheck exists)  │
│                                                                  │
└─────────────────────────────────────────────────────────────────┘
```

> **Note on step 5.** `Collection::open()` loads the persisted HNSW index from
> the `native_*` sidecars when `native_meta.bin` — the generation-stamped
> commit point written last by `HnswIndex::save` — is present
> (`load_or_create_hnsw` / `try_load_hnsw` in
> `crates/velesdb-core/src/collection/core/lifecycle.rs`). If the sidecar load
> fails (corruption, generation mismatch) or the persisted dimension/metric
> disagree with the collection config, it falls back to an empty index and
> step 6 re-indexes all stored vectors (O(N) rebuild at open).

### Crash-safe WAL replay ordering

Vector WAL replay is ordered so that no acknowledged write can be lost across a
crash mid-recovery:

1. **Apply** each CRC-valid WAL entry into the in-memory index and mmap.
2. **`mmap.flush()`** — make the recovered vector bytes durable.
3. **Persist `vectors.idx`** — write the rebuilt index so recovered state
   survives even if the mmap flush is later lost.
4. **Write `index.recheck`** — from the next step until the HNSW index is
   saved, the log no longer names the rows that index may hold stale
   ([CONCURRENCY_MODEL.md](CONCURRENCY_MODEL.md), "When every row is
   compared").
5. **Only then truncate the WAL** (`set_len(0)` + `fsync`).

Truncating the WAL before the mmap and index are durable would lose the
replayed writes on a crash in the window, so the order is strict.

### Torn tail vs mid-stream corruption

Replay distinguishes two failure shapes:

| Shape | Detection | Policy |
|-------|-----------|--------|
| **Torn tail** | A record that ends behind the end of the log, or a CRC failure at EOF with no validly framed bytes after it (normal after a crash mid-write). A record whose length was altered on the disk looks the same: the records behind it are not looked for. | Stop replay cleanly; everything before it is recovered, and the bytes from there on are kept beside the log (Quarantine Files). |
| **Mid-stream corruption** | A CRC failure followed by further validly framed records (bit-rot / tampering). | Skip the bad record, emit a metric + warning, and continue replaying the later valid entries. |

An unknown opcode mid-stream is treated as a torn tail (framing is no longer
trustworthy), so replay stops rather than fabricating further entries. One
exception: a bare `0x04` byte (the legacy compaction marker written by earlier
versions) is recognized and skipped so post-compaction entries written by
those versions are still recovered.

The table above is the vector and payload WALs'. `edges.wal`, `bm25.wal`
and a sparse index's WAL (`sparse[-name].wal`) are length-framed, and every
frame carries a CRC32, written and read by one owner
(`index::wal_framing::frame`, `replay_frames`):

```
┌──────────────────────────────┬──────────────────────────┬────────────────┐
│ Len (4B)                     │ Body (Len bytes)         │ CRC32 (4B)     │
│ u32 LE: body length | 1<<31  │ opcode (1B), then fields │ u32 LE         │
└──────────────────────────────┴──────────────────────────┴────────────────┘
```

The CRC32 covers the length prefix and the body, as the vector WAL's covers
its record. The high bit of the length says the frame carries a CRC: a
frame without it is one an earlier version wrote — its length, its body,
and no CRC — so a WAL of an earlier version opens, and takes frames with a
CRC behind its own (written 2026-12-18). Without a CRC a frame torn after its first bytes reached the
disk can read as another entry: `remove(261)` whose high id bytes are
zeros is `remove(5)`. With one, it fails its CRC and is a torn tail. What 8.2.0 makes of such a frame is in "Going back to 8.2.0", below.

They share one replay rule for the frames that carry a CRC. This version cuts
a torn tail before it appends, so nothing but whole frames follows a frame of
its own:

| What the replay finds | What it is | What the open does |
|-----------------------|------------|--------------------|
| A last frame cut short: too few bytes left for its length prefix, or for the body and the CRC the prefix declares; a frame that is no entry — it fails its CRC, or its body does not decode — whose bytes are zeros from some offset to the end of the file (its length reached the disk before all its bytes did, and the frames after it, if any, are zeros too); or a last frame that fails its CRC | A torn tail — what a crash during an append leaves | Replays every entry before it, copies the tail to `<wal>.unreadable-<ms>` (synced), then cuts it off the file, so a later append is read back; an open that can do neither fails, with the WAL as it was |
| Any other whole frame that is no entry: it fails its CRC with a frame behind it, or its body is empty, an unknown opcode, longer or shorter than its opcode's entry, or bytes that do not decode — and it does not end the file in zero bytes; or one whose prefix declares more bytes than the file holds, with a whole frame that carries a CRC behind it | Corruption — an append of one entry cut short by a crash never leaves it, and an acknowledged entry may follow it. An append of several entries can, if the power fails with its last sectors on the disk and not the first: nothing tells that from an altered file | Never cuts or skips it. `edges.wal`: the collection's open fails, naming the file and the frame's offset; no file is moved or changed. A sparse WAL: the index is moved aside whole, as any of its files that does not decode (Sparse Index Snapshots). `bm25.wal`: the only copy of nothing, it is kept beside whole and emptied, and the index rebuilt from the payload store |

In two cases a damaged frame of this version that still says it carries a CRC
is not told from what 8.2.0 left. Both need no frame of this version directly
before it. In the first, its first bytes begin no entry any more, and entries of
8.2.0 are behind it, before the next whole frame of this version if there is
one. In the second, in `edges.wal` and with no whole frame of this version
anywhere behind it, it begins as a removal does: so do a removal 8.2.0 tore at
its third byte and an edge behind it. Such a frame is read as theirs, below: set
aside, with the damaged frames behind it, and kept beside the file.

8.2.0 and earlier never cut a torn tail: their next session, or the writes
after one that was refused, appended behind the bytes that had reached the
file. A frame without a CRC that cannot be read is therefore a normal state
of their files, never corruption, and no open fails or sets an index aside
for it. What such a file holds is whole entries and beginnings of entries —
tears —, one behind the other, with nothing that says where one ends:

- What such a version left ends where the next frame that carries a CRC and
  holds it begins, and is read as if the file ended there: what this version
  appends behind it never changes how it is read. A frame of this version
  that lost, on the disk, the bit that says it carries a CRC reads as one of
  those: its CRC is then set aside, as bytes that are no entry, or the log is
  refused as corrupt where that CRC begins as a frame that carries one.
- Whole entries that hide no other are read as they come. A log of nothing
  else is read to its end and stays as it is. Bytes at the end that no entry
  is behind are a torn tail, kept and cut as above.
- Elsewhere `edges.wal` and a sparse WAL are read by the reading that
  supposes least (`index::wal_framing`, `reading`): of all the ways to divide
  the bytes into entries and tears, the one that costs least: 2 for each tear,
  8 for bytes that begin no entry (altered on the disk), and 3 for each
  header of an entry left inside any of these pieces. A removal is told by
  its length and its opcode, an edge by those and the beginning of its JSON,
  a sparse vector by a length, an opcode and a count that agree. The one
  header that costs nothing is that of a removal where a pair of a sparse
  vector begins: the index 9 and a weight are the same bytes. Between equals,
  the fewest bytes are set aside.
- The bytes of the tears are copied to `<wal>.unreadable-<ms>` (synced), and
  the WAL is replaced whole, atomically, by its entries, each in a frame with
  a CRC. The next open decides nothing again, whatever was appended since.
- A text may hold the bytes of any entry, so no reading of a `bm25.wal` is
  chosen: one with an entry behind a tear, or inside a text, is kept beside,
  emptied, and the index rebuilt from the payload store, whose texts it holds.

A sparse vector with more indices than values, which 8.2.0 accepted, is in
its log as a frame that declares more pairs than it holds
(`index::sparse::persistence_unpaired`). A row torn between two pairs is the
same bytes. Both are a tear that is read, with the pairs it holds, up to where
the next entry begins; as the last of the file, a torn tail.

What the bytes cannot tell stays so: a torn removal or sparse row that the
bytes behind it, torn too, make whole is read as it then is; and a torn sparse
row that was cut between two pairs replaces an older vector of its point, or
takes a removal behind it for its pairs when another tear ends the file.

## Compaction (vectors.dat)

`compact()` rewrites `vectors.dat` without deleted holes, under a staged
commit protocol. The staging step (1) runs under the caller's exclusive
write access to the storage; the WAL lock is held only for the commit
(steps 2–4), so no writer can append an entry between the data swap and the
WAL truncation:

1. *Staging (storage write exclusivity, no WAL lock)*: the compacted data is
   written to `vectors.dat.tmp` and fsynced; the matching rebuilt index is
   staged as a fsynced sidecar `vectors.idx.tmp`.
2. **Commit point** *(WAL lock held from here through step 4)*:
   `vectors.dat.tmp` atomically replaces `vectors.dat`.
3. The staged sidecar is promoted onto `vectors.idx` and the directory is
   fsynced (POSIX) so the renames are durable.
4. The WAL is flushed, `index.recheck` is written, and the WAL is
   **truncated** (`set_len(0)` + fsync) — compaction renders all prior WAL
   entries obsolete. The collection then saves the HNSW index, which removes
   `index.recheck` unless a write ran beside the save.

The promoted `vectors.idx` is the final on-disk index of the compaction:
no rewrite of it follows the commit. Outside compaction, every
`vectors.idx` persist (flush, WAL-replay recovery) is itself atomic — staged
as a fsynced file of its own name, renamed over `vectors.idx`, directory
fsynced — so no crash can leave a torn index next to the truncated WAL.

Crash recovery of a partial compaction: a leftover `vectors.dat.tmp` means the
commit never happened, so both staged files are discarded (the old state is
authoritative); a leftover `vectors.idx.tmp` alone means the swap committed,
so the sidecar is promoted. A leftover staging file of a persist
(`vectors.idx.tmp.<random>`; `vectors.idx.new` from 8.2.0) is never promoted
(it may be torn; the current `vectors.idx`, or WAL replay, is authoritative).
A non-truncated WAL replayed over the compacted
file converges, because every STORE record carries the full vector value and
deletes replay in order.

## Versioning

### Format Version

Explicit via `schema_version` in `config.json` (current: v2). See [schema_version](#schema_version) above.

### Compatibility Rules

| Scenario | Behavior |
|----------|----------|
| Same version | Full support |
| Newer reader, older file | Read with migration if needed |
| Older reader, newer file | A `schema_version` it does not know is refused with an upgrade message. What changed under the same `schema_version` is not: see below |

### Going back to 8.2.0

Copy the data directory before the upgrade, and go back on that copy: 8.2.0
opens a directory a later version wrote to, with no error and no warning to
the caller, and does not see all of it. What it does, as run against
directories this version wrote (2026-12-24):

| Written by this version | What 8.2.0 shows | What it then does |
|-------------------------|------------------|-------------------|
| Vectors and payloads | All of them, from the snapshots and the logs | Reads and writes them as its own |
| Edges, texts and sparse vectors not flushed yet, in frames with a CRC in `edges.wal`, `bm25.wal` and `sparse[-name].wal` | None: the first such frame reads as one longer than the file, where its replay stops. What they removed is there again: a deleted edge, the sparse vector of a deleted point. What it appends behind it is not read back at its next open either | It keeps the bytes until it flushes. Its flush, once it holds an entry of that kind, replaces the log by what it holds: the edges and the sparse vectors it did not see are lost for good, in this version too. The texts come back in this version, from the payloads |
| A log of 8.2.0 that was torn, or one where an entry holds by chance the bytes another begins with (a sparse vector, or a removal of an id such as `(2 << 32) + 9`), once this version opened it: its entries have frames with a CRC from then on | None, as above: also those 8.2.0 showed before. Any other log is as 8.2.0 wrote it, up to what this version appended | As above |
| A sparse index with a version-2 manifest: any this version flushed | The collection opens without that index | A write with a sparse vector for it stores the row and returns `VELES-030`. The index's files stay, and this version reads them again |

A directory 8.2.0 only read, and did not flush, opens in this version with
everything.

## Migration Strategy

When a breaking change is needed:

1. Increment format version
2. Provide migration tool: `velesdb migrate --from 1 --to 2`
3. Document breaking changes in CHANGELOG
4. Support reading old format for at least 1 major version

## Known Limitations

| Limit | Value | Reason |
|-------|-------|--------|
| Max vector dimension | 65,536 | `MAX_DIMENSION` in `validation.rs` (covers all known embedding models) |
| Max file size | 16 EB | Filesystem limit |
| Max vectors per collection | 2^64 - 1 | u64 ID space |

## Corruption Handling

VelesDB handles corruption gracefully:

| Corruption Type | Behavior |
|-----------------|----------|
| Truncated WAL (torn tail) | Replay up to last valid entry, then stop cleanly. In `edges.wal`, `bm25.wal` and a sparse WAL — where only a last frame cut short or failing its CRC, or a run of zero bytes to the end, is a torn tail — the tail is then copied to `<wal>.unreadable-<ms>` and cut off the file, so later appends are read back; an open that can do neither fails. In `payloads.log` and `vectors.wal`, what replay could not read is kept in the same way before it leaves the file |
| Graph, BM25 or sparse WAL append that fails midway | The file is cut back to the length the append started from, and the cut synced, before the error returns; if the cut fails too, the WAL refuses appends until it could be cut back, or a flush emptied or replaced it |
| Vector or payload WAL append that fails: its write, its flush or its sync (e.g. `ENOSPC`) | The whole batch leaves the writer and the file, and the cut is synced, before the error returns (`storage::append_log`), so no later record lands behind it; if the cut fails too, the WAL refuses writes and flushes until it could be cut back. A process that stops before then can replay the refused batch |
| Disk full when new vectors are stored, or a compaction copies them | `vectors.dat` is written through a mapping, where a full disk cannot answer an error. On Linux the disk is asked for the blocks first (`fallocate`): refused, the write or the compaction fails with the I/O error and changes nothing. On a file system without it, and on macOS, the store stops the process (`SIGBUS`); the next open replays the log |
| Row write (`upsert`, `upsert_bulk`, node payloads) that one log refuses after another accepted it | Taken back before the error returns: its records are cut off the payload log and the vector log, which a full disk allows, the vectors they replaced being synced in `vectors.dat` first; what they replaced is written behind them instead when a record of another write is, when a snapshot or `vectors.idx` was written since, or when a consumer reads the vector log. A payload is copied there byte for byte: one that does not decode is put back as it was, and the others with it. One that cannot be read whole then, because the disk fails the read or its length field is damaged, is replaced by a payload of no bytes, which no read decodes, and an error is logged. The sparse logs take a batch whole or not at all. No read and no later open finds any of it. When a log refuses that too, an error is logged, and the log refuses writes and flushes until it is done, tried first at each of them and at its close; a process that stops, or a power cut, before then can leave a part of the write |
| `bm25.wal` append that fails | The write is accepted: the text index changes in memory, a warning is logged, and an open indexes the texts of the payload log the snapshot and the WAL do not hold |
| `fsync` of the vector or payload WAL that fails with accepted records behind the last one that succeeded (a deferred batch) | The system may have dropped what it could not write and answer `Ok` to the next `fsync` without it. The WAL remembers the length it has synced: the records from there on are written again, from the file, and synced before anything more is accepted or a flush answers `Ok`; until that succeeds every write and flush is refused |
| Mid-stream WAL CRC failure (vector, payload WAL) | Skip the bad record, emit a metric, continue replaying later valid entries |
| Torn frame of 8.2.0 or earlier with entries behind it, in `edges.wal`, `bm25.wal` or a sparse WAL | The entries behind it are read; its bytes are kept in `<wal>.unreadable-<ms>` and taken out of the file (Torn tail vs mid-stream corruption) |
| Whole `edges.wal` frame with a CRC that is no entry | The collection's open fails, naming the file and the frame's offset; nothing is cut, skipped or moved (Torn tail vs mid-stream corruption) |
| Whole `bm25.wal` frame with a CRC that is no entry | The WAL is kept in `bm25.wal.unreadable-<ms>` and emptied, the index rebuilt from the payload store |
| Whole sparse WAL frame with a CRC that is no entry | Every file of the index renamed to `<file>.unreadable-<ms>`, error logged, collection opened without the index |
| Invalid snapshot CRC | Fall back to full WAL replay |
| Missing files | Return explicit error |
| Bitflip in vector data (`vectors.dat`) | **Not detected** — the raw vector file carries no checksum; CRC32 protection covers WAL records and snapshots only |
| Out-of-range length/count field | Rejected at load (`InvalidData`); never used to size an allocation |
| Undecodable `edge_store.bin` | Renamed to `edge_store.bin.unreadable-<ms>`, error logged, collection opened with the edges `edges.wal` holds |
| Undecodable sparse index (any of its files) | Every file of the index renamed to `<file>.unreadable-<ms>`, error logged, collection opened without the index |
| Missing sparse index file (one the manifest or the directory names) | The collection's open fails; nothing is moved. A quarantine file beside the index changes nothing |
| Sparse index file of a format version this build does not read, or that cannot be read | The collection's open fails; nothing is moved |
| `.creating-*` or `.deleting-*` entry of the data directory (a create a crash stopped before its rename; a delete's removal that a crash stopped, or that failed) | Removed by the database's open before any collection is loaded; never loaded |
| Collection directory with `.velesdb-deleted` and no `config.json` (a delete that could not move the directory, its files still held) | No collection: never loaded or listed. Removed by the database's open and by a create of the name, which is refused (`VELES-039`) while it cannot be |
| Collection that fails to open | Left out of the database, the reason logged as an error; a create of its name is refused with the reason (`VELES-039`), `DROP COLLECTION` moves its directory to `<name>.unreadable-<ms>` and frees the name |
| Directory of the data directory without `config.json` or `.velesdb-deleted` (not the database's) | Left as it is and listed nowhere; a create or a delete of its name is refused (`VELES-039`), naming it |

See `tests/crash_recovery/corruption.rs` for comprehensive corruption tests.

## Load-time validation of persisted artifacts

Persisted artifacts are treated as **untrusted input** and validated at load
time so that a corrupt or maliciously crafted file is rejected rather than
reaching an unchecked memory access. Every count/length/dimension field is
bounded against the actual file size (and a sane maximum) before it is used to
size an allocation.

| Artifact | Validation at load |
|----------|--------------------|
| **HNSW graph** (`.graph`) | Header `count_check` must equal the trusted vector count; `entry_point < count`; every neighbor ID `< count`; `num_neighbors` capped; node iteration bounded by the file length (not a static ceiling). Any violation returns `InvalidData`, so the search hot path can rely on in-bounds IDs. |
| **PQ codebook** | Every PQ code must be `< num_centroids` and the OPQ rotation matrix length must equal `dim × dim`. An invalid code is skipped gracefully rather than reaching the SIMD/scalar ADC gather. |
| **Sparse index** | Version, term count, and per-term offset/length fields bounded; 32-bit offset overflow guarded. |
| **BM25 snapshot** | `version` must match `BM25_SNAPSHOT_VERSION` (2, migrating 1) or the load is rejected — every kind of collection keeps the version an older binary reads; `doc_count`/`total_doc_length` are recomputed from the **scorable** corpus (documents present in `point_to_doc`) so a tampered counter cannot produce inf/NaN `avgdl`. A snapshot is loaded only where `bm25.coverage` vouches for it: the marker (postcard: a format number, the snapshot's byte length and CRC32, and the payload log position read before the index was serialized) is written after every snapshot, durably. On open, a marker for these exact snapshot bytes loads the snapshot, then indexes again, from the payload store, every id its WAL names and every payload written to the payload log since that position, and drops every text whose payload is gone — which covers a write a crash stopped between the payload log and the BM25 WAL, and a node an older binary, which never indexed a node without an embedding and never writes the marker, stored meanwhile. No text is read from the WAL: a refused append leaves it without the newest one, and a flush a crash stopped before it emptied the WAL leaves it older than the snapshot. No marker, another snapshot's, a corrupt one, a position past the log's end, or a WAL with a torn frame of 8.2.0 before others, or a corrupt one, rebuilds the index from the payloads: the WAL is emptied, the snapshot rewritten, then the marker, each durable before the next, so a crash in between rebuilds again. A collection 8.2.0 wrote is rebuilt once, at its first open. |
| **Vector index** (`vectors.idx`) | Every persisted offset is validated against the backing file size. |

A high global allocation backstop (`AllocGuard`, default 1 TiB, configurable via
`set_alloc_byte_limit`) catches any wrapped/pathological size that slips past a
local check; it is sized never to reject a legitimately large index.

## References

- [SQLite File Format](https://www.sqlite.org/fileformat.html)
- [LMDB Data Format](http://www.lmdb.tech/doc/)
- [RocksDB Format](https://github.com/facebook/rocksdb/wiki/Rocksdb-BlockBasedTable-Format)
