# Changelog — velesdb-memory

All notable changes to the `velesdb-memory` crate are documented here. This
crate is versioned independently of the VelesDB workspace (0.x cadence) and is
released on its own `velesdb-memory-vX.Y.Z` tag.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **`limits::whole_count`: the count validator every JS binding shares.** A
  count a binding reads from JavaScript (`k`, `ttlSeconds`, `maxHops`, a token
  reserve, an index) must be a finite whole number in `0..=u32::MAX`; anything
  else is refused with the new `MemoryError::InvalidCount` (`InvalidInput`).
  The Node binding carried this check privately while the WASM binding took
  `usize`/`u64` parameters that `wasm-bindgen` wraps silently; both now call
  this one function. `MemoryError` is `non_exhaustive`, so the variant breaks
  no caller.

- **`compile-stdin --tool-output`: line-level pruning of one command's
  output** (`context::prune_tool_output`). The fragment compiler's critical
  rules are existence tests, so on tool output — digits on nearly every line
  of an `ls -l`, a `git log --stat` or a changelog — every fragment was
  critical and any cut reported `risk: high`, which the `PostToolUse` hook
  refuses: it shipped nothing on those outputs. The pruner keeps diagnostic
  lines (`error:`, `error[E…]`, `FAILED`, `panicked at`, `Traceback`, …)
  first, then negative constraints, the tail, the head, lines naming a query
  argument, context around each diagnostic, and the nearest rest; identical
  runs collapse to `[×N]` and every elided run is marked in place. An output
  that already fits is returned whole. `risk` is `high` only when a diagnostic
  line was dropped. Measured at a 4 000-token budget:
  `git log --stat -40 cd69dd9f` 18 813 → 3 792 tokens, a 400-test run with one
  failure 8 487 → 3 892 tokens with the failure kept verbatim — both `medium`
  where the fragment path was `high`. The default `compile-stdin` path is
  unchanged.

### Changed

- **A session whose client holds its event stream is no longer retired for
  silence** (`rmcp` 3.13.0, HTTP daemon). The idle timeout
  (`VELESDB_MEMORY_HTTP_KEEP_ALIVE_SECS`) used to retire any session that
  received no request for that long, connected client or not; the transport
  now retires only a session with no request in flight and no standalone
  stream open, so a connected client is not answered the expired-session
  `404` after a long pause. A client that holds no stream between calls, or
  that is gone without a `DELETE`, is retired as before, and the session cap
  still evicts by its own rule. The manifest's `rmcp` floor is `3.13`, the
  lowest version the crate compiles against.

### Deprecated

- **`context::wire::parse_id_fields` and `parse_fragment_id_strings`.** They
  rewrote a JS binding's decimal-string ids into numbers before serde, a
  second id parser beside the domain's own: every id the Node and WASM
  bindings read back (`WorkingContext`, `CompileRequest.fragments[].id`)
  already deserializes from a number or a decimal string. Hand the JSON
  straight to `serde_json::from_value` instead. The bindings no longer call
  them, so the two parsers' disagreement on surrounding whitespace is gone:
  `" 7"`, accepted by the MCP tools, is now accepted by Node and WASM too.

### Fixed

- **A relation label is its trimmed text.** The graph stores trim an edge
  label (core's `GraphEdge::new`), but `relate` and `unrelate` compared and
  wrote the label as given: `relate(a, b, " decided_in ")` stored
  `decided_in`, a repeated call was refused as a hash collision on the WASM
  store, and `unrelate` with the same label reported `found: false` and left
  the edge. `relate`, `unrelate`, `remember`'s links and the autograph now
  validate and write the canonical label; a whitespace-only label is refused.

- **A fact whose stored payload cannot be read is not migrated as `null`, nor
  deleted by a migration.** Before: a migration that reuses the vectors wrote
  such a fact at the destination with the payload `null`, then switched to it;
  an online migration that had to copy one again deleted the copy it had. After:
  both stop with an error that names the fact, the store being migrated is as
  it was and stays the one in use, and the copy keeps what it holds. `forget`
  the fact, or store it again, and run the migration again; one that had been
  interrupted is started afresh, by a new diagnosis, since the store changed.
  A fact that has no payload is migrated as before.
  `migration::{scroll_page, enumerate_page, enumerate_collection,
  enumerate_by_cursor, reinsert}` and `diagnose` return that error too, where
  they answered `null`.
- **`export` does not pass a fact it cannot read for an empty one.** It wrote
  the fact with no content and no metadata, and answered success. It now writes
  every fact that reads, then fails, naming the others. `list_memories` still
  lists such a fact, without its content.
- **A working context that cannot be read is not one that was never saved.**
  `load_working_context` answered that nothing was saved, and a save that
  could not read the list of the project's sessions replaced it with a list of
  the one just saved. Loading or listing now returns the error that says the
  stored payload cannot be read, and the next save rebuilds the list from
  those of the sessions' own facts that can be.
- **A context source that cannot be read is stored again.** Its handle
  resolved to nothing (`UnknownHandle`), and compiling the same text again
  handed the handle out without storing the text, for ever.

  A limit is left in the three: a store whose damaged fact is skipped when it
  is opened, its checksum being wrong, reads that fact as it was before its
  last change, or as one without a payload, and nothing here can tell. The
  engine logs a warning at that open.

## [0.18.0] - 2026-11-11

### Added

- **`remember` returns the existing similar memories, and `graph.auto_link`
  wires them (opt-in).** `remember` previously stored without looking: callers
  who wanted dedup ran `recall` first by convention, and semantic
  near-duplicates accumulated under content-addressed ids. The tool now answers
  `{id, id_str, similar}` — `similar` is the at-most-5 pre-existing memories
  nearest to the stored fact, each `{id, id_str, score}` carrying the raw
  vector similarity, best first, the fact itself and internal entity hubs
  excluded. The embedding computed for storage is reused for the lookup — one
  fact, one embedding. With `[graph] auto_link = true` (env
  `VELESDB_MEMORY_AUTO_LINK`, off by default), every hit at or above
  `[graph] auto_link_threshold` (env `VELESDB_MEMORY_AUTO_LINK_THRESHOLD`,
  default `0.95`, must lie in `[0, 1]` — an invalid value aborts startup) also
  gets a neutral `related_to` edge through the same derived-id path `relate`
  uses, so re-remembering never duplicates an auto-edge; labels that imply
  meaning (`supersedes`, `decided_in`, …) stay caller-chosen.
- **`MemoryService::remember_detailed` / `remember_anchored_detailed`** — the
  `RememberOutcome { fact_id, similar }` form of `remember`, for callers that
  want the page.

### Changed

- **BREAKING (bindings): `remember` resolves to `{id, similar}` on Node, WASM,
  Python and the TypeScript SDK, not to the bare id.** Read `.id` where the
  return was used as a string/integer (`const { id } = await
  store.remember(...)`, `mem.remember(...)["id"]`). Rust
  `MemoryService::remember` still returns `Result<u64>` — the id. The 0.x
  minor bump at release covers it.

### Added

- **Opt-in GPU passthrough for binding consumers** (#1965, #2669): the
  memory and Node surfaces accept an explicit GPU preference and route
  embedding/index work through it — off by default, no caller change.
- **Devin CLI agent-hooks harness with cross-registry emit dedupe**
  (#2668) — the Node binding ships the emit-dedupe half.

### Changed

- **BREAKING (MCP wire only): every memory id is now a decimal string, not a JSON number** (#1468 follow-up).
  `id`, `edge_id`, `from`, `to`, `target_id`, `ids` in tool *results* (`remember`,
  `recall`, `recall_where`, `recall_fused`, `list_memories`, `relate`, `forget`,
  `feedback`, `why`, `entity`, `save_working_context`, `extraction_status`)
  serialize as strings, and their `outputSchema` advertises `"type": "string"`. A raw JSON number above 2^53 was
  rounded by float-lossy clients and rejected outright by strict parsers (the
  result of `recall` failed to parse in Vibe with `exceeds safe integer domain`).
  The `*_str` twin fields are unchanged and carry the same value. Migration:
  read `id` (or `id_str`) as a string; inputs still accept number or string.
  The Rust API (`MemoryService`) is untouched — domain types keep `u64` — and
  the Node/Python/WASM/TS surfaces already spoke decimal strings, so only raw
  MCP clients that parsed `id` as a number need to switch to the string form.
  The context compiler's `decisions[].fragment_id` keeps its recorded numeric
  default; `policy.ids_as_strings` still stringifies it on demand.

- **Build dep-graph diet** (#2665): default-members scoping and the
  `native-tls`/`openssl` drop cut the cold-build surface the crate pulls
  in.

### Fixed

- **Parity single-sourcing residuals closed** (#2095, #2683): the
  bindings read the shared condition vocabulary instead of their own
  copies.

## [0.17.1] - 2026-11-06

### Added

- **`MemoryService::open_with_model_name` — the daemon's embedding-provenance
  contract for embedded callers and bindings.** `open` checks nothing about
  which model filled a store: it never did, because it has no model name to
  check against — the provenance record lived in the daemon's startup, so a
  store opened through `MemoryService::open` directly (the Python and Node
  bindings, every embedded use) never got recorded and never got checked. The
  new constructor reads the record, refuses a mismatch, and stamps a fresh
  store, exactly like the daemon — `embedding_provenance::record_if_empty`
  now carries the write-only-when-empty semantics for both call sites.

### Changed

- **The Python and Node bindings check and record embedding provenance at
  open.** Both already know the model they configured — they now pass it to
  `open_with_model_name`, so a store filled by a different model raises at
  open (naming both configurations and the migration path) instead of
  silently serving nonsense recall. No binding API change.

- **BREAKING (MCP wire only): every memory id is now a decimal string, not a JSON number** (#1468 follow-up).
  `id`, `edge_id`, `from`, `to`, `target_id`, `ids` in tool *results* (`remember`,
  `recall`, `recall_where`, `recall_fused`, `list_memories`, `relate`, `forget`,
  `feedback`, `why`, `entity`, `save_working_context`, `extraction_status`)
  serialize as strings, and their `outputSchema` advertises `"type": "string"`. A raw JSON number above 2^53 was
  rounded by float-lossy clients and rejected outright by strict parsers (the
  result of `recall` failed to parse in Vibe with `exceeds safe integer domain`).
  The `*_str` twin fields are unchanged and carry the same value. Migration:
  read `id` (or `id_str`) as a string; inputs still accept number or string.
  The Rust API (`MemoryService`) is untouched — domain types keep `u64` — and
  the Node/Python/WASM/TS surfaces already spoke decimal strings, so only raw
  MCP clients that parsed `id` as a number need to switch to the string form.
  The context compiler's `decisions[].fragment_id` keeps its recorded numeric
  default; `policy.ids_as_strings` still stringifies it on demand.
- **The OpenAI-compatible extractor constrains decoding** (#1944).
  `OpenAiExtractor` sends the prompt's reply contract as `response_format` —
  the OpenAI-protocol spelling (`json_schema`, `strict`) of the `format` the
  Ollama extractor has sent since 5.1.0. The fact-only call carries the array
  schema, the graph call the object schema — the same two contracts
  `extract::wire` states for Ollama, so a reply that satisfies one is a reply
  the parser reads. Strict mode requires every object level closed, so
  `additionalProperties: false` is added at the protocol edge rather than in
  the canonical schema, where Ollama's grammar needs none. A server that does
  not know `response_format` keeps answering as before; one that rejects it
  reports the refusal instead of silently unconstrained output.
- **The extraction reply budget is configurable** as
  `VELESDB_MEMORY_EXTRACTOR_MAX_TOKENS` — a positive integer, sent as
  `num_predict` to Ollama and `max_tokens` to an OpenAI-compatible server.
  The built-in 512-token ceiling fits the facts a short passage serializes;
  a richer passage's reply hits it and is cut mid-JSON, which surfaces as a
  parse failure rather than extracted facts. Raise the variable for those
  passages; unset or blank keeps the default, an invalid value stops
  startup like every other `VELESDB_MEMORY_*` numeric setting.

### Fixed

- **`compile_transcript` reads real agent-harness JSONL.** The JSONL
  segmenter now accepts the `{type, message: {role, content}}` envelope
  every harness writes (content a string or a block array — `text`/
  `thinking` blocks contribute their field, other blocks stay as compact
  JSON), keeps any other JSON line as a role-less verbatim turn, and —
  under `format: "auto"` — detects JSONL whenever every non-empty line
  parses as JSON. Previously an envelope transcript was judged "not JSONL",
  silently fell back to `plain`, and produced one roleless turn covering
  the whole file — a wrong segmentation, or a payload-cap error once the
  file topped the fragment limit (#2357).
- **`IngestDisabled` no longer prescribes a knob the caller cannot turn.**
  The message now states that `VELESDB_MEMORY_INGEST_ROOTS` is operator-side
  startup configuration (a request cannot enable it) and names the
  applicable remedy — passing `content`/`transcript` inline; on builds that
  can configure no ingest roots at all it names no variable (#2357).

## [0.17.0] - 2026-11-02

> **BREAKING for Rust callers (0.x minor).** `velesdb-memory` now builds
> against `velesdb-core` 8.0.0, where 0.16.0 built against 7.1.x. Two variants
> of `MemoryError` carry core types: `Storage` holds a `velesdb_core::Error`
> and `Memory` an `AgentMemoryError`. A crate that names or matches either has
> to depend on `velesdb-core` 8 as well; the breaking changes of that major are
> in [`docs/guides/MIGRATION_v8.0.0.md`](../../docs/guides/MIGRATION_v8.0.0.md).
> The `migrate-embeddings` argument parsers return `MigrateUsageError` /
> `StrategyError` instead of `String`, and a malformed
> `VELESDB_MEMORY_EXTRACTOR_CHAT_TEMPLATE_KWARGS` is a typed `SettingError`;
> each change is listed under *Changed* with the form a caller migrates to. The
> anchor API introduced below settles on `AnchorSet` — `remember_anchored`
> takes `Option<&AnchorSet>` and `AnchorProbe` gains a required `root()` — the
> form listed under *Changed*, so a caller on a 0.17.0 draft build has the same
> migration path.
>
> Nothing changes on disk: a store written by 0.16.0 opens unchanged — file
> anchors are additive metadata a 0.16.0 store cannot carry — and the daemon,
> the MCP tools and the bindings behave as before.

### Added

- **File anchors and stale lessons.** `remember` takes optional `anchors`
  (repository-relative paths, at most 8) and `anchor_root` (an absolute
  checkout inside `VELESDB_MEMORY_INGEST_ROOTS`): the server reads each file and
  records its SHA-256 in the reserved `_veles_anchors` key, which never appears
  in `metadata`. `recall` takes an optional `anchor_root`; each anchored fact
  then carries `freshness` — `fresh`, `stale` with the `changed` paths, or
  `unverified` — and a stale fact's ranking key is halved. Freshness is
  recomputed on every such recall and never stored, so it does not change the
  learned confidence and a restored file makes the lesson fresh again.
  Remembering a fact again with `anchors` re-anchors it; without them it keeps
  its anchors. The server computes every digest itself and reads only below a
  root inside the ingest allowlist: paths with a root, `.` or `..` are refused,
  a symlink resolving out of the checkout is refused rather than followed, only
  regular files up to 1 MiB are read, and a request reads at most 256 files and
  16 MiB (`limits::MAX_ANCHOR_FILE_BYTES`, `MAX_ANCHOR_FILES_PER_RECALL`,
  `MAX_ANCHOR_BYTES_PER_RECALL`). Without ingest roots, anchoring is refused
  with `invalid_params`. `recall_where` and `recall_fused` do not judge anchors.
- **Rust API for anchors:** the `anchor` module (`RepoPath`, `ContentDigest`,
  `FileAnchor`, `AnchorProbe`, `AnchorRoot`, `Freshness`, `assess_freshness`,
  `AnchoredRecollection`, `AnchorError`), `MemoryService::remember_anchored`,
  `MemoryService::recall_anchored`, and `MemoryError::Anchor`. The Node, Python
  and WASM bindings do not expose anchors.

- **`cli_flags::FlagError`**, the two refusals the hand-rolled subcommand parsers
  share: `MissingValue { flag }` (`<flag> requires a value`) and
  `Unknown { command, flag }` (`unknown <command> flag "<flag>"`), with
  `cli_flags::value_after` to read a flag's value. `migrate-embeddings` and
  `compile-stdin` both use it, so the same mistake is worded once.

### Fixed

- **Concurrent `feedback` on one fact no longer loses updates.** The read and
  the write of a fact's confidence and success/failure tallies now happen under
  that fact's write lock, which a re-store of the same fact also takes, so
  concurrent calls are applied one after another and each is counted once.
  Before, two calls could read the same tallies and the second write erased
  the first.
- **Anchored recall can no longer park the daemon on a planted FIFO.** The
  probe opens anchored files with `O_NONBLOCK` and `O_NOFOLLOW` on unix and
  checks type and size on the opened handle, so a FIFO swapped under an
  anchored path is `unverifiable` instead of blocking `open()` forever; and
  `recall_anchored` releases the generation gate before probing, so file I/O
  never happens while a generation writer may be queued.

### Changed

- **BREAKING: anchors now record their checkout root, and the anchor API moves
  to `AnchorSet`.** `remember_anchored` takes `Option<&AnchorSet>` instead of
  `&[FileAnchor]`, `AnchorRoot::resolve_request` returns
  `Option<AnchorSet>` (and validates an `anchor_root` sent without `anchors`),
  `assess_freshness` takes `&AnchorSet`, and `AnchorProbe` gains a required
  `root()` so a probe names the checkout it reads. The stored `_veles_anchors`
  entry is now `{root, files}`; a fact anchored before this change carries a
  rootless entry that reads as `unverified`, never `stale`, and a `recall`
  probing a *different* checkout reports `unverified` instead of wrongly
  demoting the lesson. Migration: build anchors through `AnchorRoot::anchors`
  or `AnchorRoot::resolve_request` and pass the `AnchorSet` on; implement
  `AnchorProbe::root` on custom probes.
- **BREAKING: the `migrate-embeddings` parsers fail with `MigrateUsageError`, not
  `String`.** `migration::parse_migrate_args`, `require_destination` and
  `default_scratch_parent` return `MigrateUsageError` (`Flag(FlagError)`,
  `Strategy(StrategyError)`, `MissingDestination`, `NoScratchParent { store }`),
  and `Strategy::parse` returns `StrategyError` (`Refused { value }` for
  `force-reuse`, `Unknown { value }`). All are `#[non_exhaustive]`. The messages
  are unchanged; a caller that matched the `String` reads `to_string()` or the
  variant.

- **A malformed `VELESDB_MEMORY_EXTRACTOR_CHAT_TEMPLATE_KWARGS` is a
  `SettingError`.** It is the new `SettingError::InvalidChatTemplateKwargs
  { variable, reason }`, like the other startup settings, instead of a bare
  message. The daemon still stops at startup with the same wording, and the
  raw value is still never echoed.

### Documentation

- **The README names the recall-quality setting.** `VELESDB_MEMORY_SEARCH_QUALITY`
  (`[search] quality`) was documented only in `MCP_SERVER_SETUP.md`; the README
  now lists its accepted forms, `adaptive:<min_ef>:<max_ef>` included, and that
  an invalid value stops the daemon at startup.

## [0.16.0] - 2026-10-28

> **BREAKING for Rust callers (0.x minor).** Fallible functions that returned
> `Result<_, String>` now return a typed error, `MemoryError::MigrationCapture` is
> `MigrationError::Capture`, and `ConfigFile` gains a `search` field. Each change is
> listed under *Changed* with the form a caller migrates to. Nothing changes on disk:
> a store written by 0.15.0 opens unchanged, and the daemon, the MCP tools and the
> bindings behave as before (the one message that changes is noted below). Recall quality is opt-in, so a store
> that does not set it searches as before. This version needs `velesdb-core` 7.1.0
> or later.

### Added

- **Recall quality is a setting.** `VELESDB_MEMORY_SEARCH_QUALITY` (`[search] quality`
  in `velesdb-memory.toml`) sets the quality recall searches the vector index at:
  `fast`, `balanced`, `accurate`, `perfect`, `autotune` or `custom:<ef>`, the grammar
  the REST API and the CLI already speak. Unset keeps the collection's own quality,
  so nothing changes for a store that does not opt in; a value that is not a quality
  stops the daemon at startup. Library callers use
  `MemoryService::with_search_quality` / `NativeStore::with_search_quality`, and
  `select_search_quality` parses the setting (`SettingError::InvalidSearchQuality`).
  `resolve_search_quality` is the explicit-then-environment rule the bindings use: the Node
  `MemoryService.open(path, embedder, ollamaUrl, ollamaModel, searchQuality)` and the
  Python `MemoryService(path, ..., search_quality=...)` take it as a trailing optional
  argument, an explicit value winning over `VELESDB_MEMORY_SEARCH_QUALITY`.
  Needs a `velesdb-core` that has `SemanticMemory::query_filtered_with_quality`.

### Changed

- **BREAKING: `MemoryError::MigrationCapture` is `MigrationError::Capture`.** The
  online-migration observer's refusals used a variant of their own on `MemoryError`,
  beside the migration pipeline's `MemoryError::Migration`; both now live under
  `MigrationError` (`Capture(String)`, class `Internal` as before), and the twelve
  private `capture` helpers collapsed into one. A caller that matched
  `MemoryError::MigrationCapture(detail)` matches
  `MemoryError::Migration(MigrationError::Capture(detail))`. The `Display` loses its
  `migration capture error:` prefix and reads `migration error: <detail>`.

- **BREAKING: `IngestRoots::parse` fails with `IngestRootsError`, not `String`.**
  A root that cannot be resolved is `Unresolvable { entry, source }` (the io cause is
  kept as the error source), one that is not a directory is `NotADirectory { entry }`.
  The messages are unchanged.

- **BREAKING: `McpServer::with_extraction_jobs` fails with `ExtractionJobError`, not
  `String`.** The job error enum was private to the MCP layer; it is now public
  (`mcp::ExtractionJobError`, `#[non_exhaustive]`) and is what startup returns when the
  durable job directory cannot be created, read or recovered. The messages are unchanged.

- **BREAKING: the id wire helpers fail with `InvalidId`, not `String`.**
  `context::wire::parse_id_fields` and `parse_fragment_id_strings` returned
  `Result<(), String>`; they return `InvalidId { text }`, whose message is unchanged
  (`invalid id '<text>' (expected a decimal u64 string)`). The Node and WASM bindings
  render it with `to_string()` as before.

- **BREAKING: the embedding record fails with `ProvenanceError`, not `String`.**
  `embedding_provenance::read`, `write` and `check` (`persistence` feature) returned
  `Result<_, String>`, and each caller billed the message as it saw fit: the online
  migration as a capture failure, the migration steps as integrity or environment
  faults. They return `ProvenanceError` (`Read`, `Parse`, `Serialise`, `Write`,
  `ModelMismatch`), which `MemoryError::Provenance` carries: a store filled with
  another model than the configured one is `InvalidInput` (point the daemon back at
  the recorded model, or migrate), the record or the disk failing is `Internal`. The
  messages are unchanged; a caller that matched the `String` reads `to_string()` or
  the variant.

- **BREAKING: the startup settings fail with `SettingError` and
  `LoggingError`, not `String`.** `select_embedder`, `select_extractor`,
  `RemoteEndpoint::require`, `role_auth`, `embedder_env_endpoint` and
  `McpServer::with_named_extractor` used to return `Result<_, String>`, and every
  language binding wrapped the message in its own invalid-argument error. They
  return the new `SettingError` (`UnknownEmbedder`, `UnknownExtractor`,
  `MissingUrl`, `MissingModel`, `BlankToken`, `ExtractionDisabled`), which names the
  setting that is wrong; `logging::init_from_env` returns `LoggingError`
  (`InvalidFilter`, `AlreadyInstalled`). Both are `#[non_exhaustive]` and `Display`
  the same messages as before. A caller that matched the `String` reads
  `to_string()` or the variant; the Node and Python bindings map a `SettingError`
  to their invalid-argument error as they did. The daemon prints a startup
  refusal as `Error: <message>` (its `Display`), no longer through the `Debug`
  rendering `main` returned it with, which showed a typed error as its fields.

- **BREAKING: the migration journal and its lock fail with `MigrationError`,
  not `String`.** `MigrationState::read`, `write` and `may_resume`,
  `MigrationLock::acquire`, `release` and the helpers behind them used to return
  `Result<_, String>`, and every caller guessed a class for the message. The class
  is now decided where the refusal happens: a lock held by another migration, a
  journal from another format version, a request that names another model or an
  invalid identity, a stale or special staging file are `Precondition`; a
  filesystem call that failed is `Environment`; a journal that is not JSON, lost
  a collection or contradicts its own phase, and a source whose fingerprint
  changed under the journal, are `Integrity`. A caller that matched the `String`
  has to read `to_string()` or the variant. The messages are unchanged.
  `DiagnosisReport::parse` follows: a report from another format version is a
  `Precondition` (run a fresh diagnosis), a report that is not JSON or whose derived
  fields contradict each other is `Integrity`; its `TryFrom` error is a
  `MigrationError` too.

- **Migration and export failures are typed, not smuggled through
  `velesdb_core::Error::Query`.** Every refusal of the migration, online
  migration, switchover, diagnostic copy and export paths (a missing workspace,
  a held lock, a failed precondition, a violated integrity check) used to be a
  `Storage(Error::Query(String))`, which `MemoryError::category()` had to read as
  "invalid input" whatever the cause. They now surface as the new
  `MemoryError::Migration(MigrationError)` (`persistence` feature), whose four
  variants (`NotFound`, `Precondition`, `Environment`, `Integrity`) map to the
  right `ErrorCategory` (`NotFound`, `InvalidInput`, `Internal`, `Internal`). The
  detail of each message is unchanged; its prefix reads `migration error:`
  instead of `storage error: [VELES-010] Query error:`, so a caller that parsed
  that prefix has to drop it. `MemoryError` and `MigrationError` are
  `#[non_exhaustive]`, so adding the variant breaks no exhaustive match; a caller
  that matched `Storage(Error::Query(_))` to recognise a migration refusal should
  match `Migration(_)` or read `category()` instead. A test scans the sources and
  fails if a migration path builds an `Error::Query` again.

## [0.15.0] - 2026-10-26

> **BREAKING for Rust callers (0.x minor).** `velesdb-memory` now builds
> against `velesdb-core` 7.0.0, where 0.14.x built against 6.x. Two variants of
> `MemoryError` carry core types: `Storage` holds a `velesdb_core::Error` and
> `Memory` an `AgentMemoryError`. A crate that names or matches either has to
> depend on `velesdb-core` 7 as well; the breaking changes of that major are in
> [`docs/guides/MIGRATION_v7.0.0.md`](../../docs/guides/MIGRATION_v7.0.0.md).
> On disk, core 7 writes `.vectors` v2, a derived file that a 6.x build
> rebuilds from the primary data (`docs/STORAGE_FORMAT.md`), so a store opened
> by this version can still be opened by 0.14.x.

### Added

- **`OpenAiExtractor::with_chat_template_kwargs`** and the
  **`VELESDB_MEMORY_EXTRACTOR_CHAT_TEMPLATE_KWARGS`** daemon variable: a JSON
  object sent as `chat_template_kwargs` in every chat request of the
  `openai` extraction backend, e.g. `{"enable_thinking": false}` to stop a
  thinking model behind a llama.cpp-compatible server from spending the
  generation budget on thinking and truncating the JSON the extractor parses.
  Absent by default, so the request body is unchanged for everyone who does
  not set it. The library never reads the environment for it: the daemon reads
  the variable alongside the other `VELESDB_MEMORY_EXTRACTOR_*` ones and
  refuses to start when it is not a JSON object, naming the variable and
  never echoing the value. The value is redacted from
  `OpenAiExtractor`'s `Debug` output, as `Auth`'s credential is.

- **`http::router_with_session_policy`** (`#[doc(hidden)]`, like its
  `router_with_limits*` siblings): `router_with_limits_and_keep_alive` plus
  an explicit eviction floor, so the HTTP transport's integration tests can
  observe idle-session eviction without waiting out the 300 s default. The
  public API otherwise grows only by the `VELESDB_MEMORY_HTTP_EVICT_MIN_IDLE_SECS`
  environment variable described under Fixed (#2289), and by
  `MemoryError::NotARegularFile` described below.

- **`MemoryError::NotARegularFile { entity }`**: a path backing one of this
  crate's own state files, or a diagnostic-copy source file, turned out not
  to be a lone regular file — a symlink for any of the journal, controller
  state, online-migration job, migration lock, extraction job record, or
  diagnostic copy; also a directory for all of those on unix (on Windows,
  `CreateFileW` cannot open a directory at all without
  `FILE_FLAG_BACKUP_SEMANTICS`, which this crate does not set, so a
  directory surfaces as a generic open failure there instead — unverified,
  Windows CI only type-checks this crate, no test runs there); also a hard
  link (unix only — the only platform that checks `nlink`) for the journal
  alone (the controller state, the online-migration job, the migration lock,
  the extraction job record, and the diagnostic copy accept a hard link
  instead, see Fixed below). The
  journal, controller state, and online-migration job surface this
  variant's own wording unchanged; the extraction job store and the
  diagnostic copy each specifically match this variant and build their
  own message instead. The migration lock does neither: it treats this
  variant the same as any other open failure, including an unrelated
  I/O error, collapsing both into one generic refusal from whichever
  caller asked — `release`'s own, or `MigrationState::write`'s through
  `verify_workspace`. Split out of the shared `MigrationCapture`
  variant so a caller that does match on it can give this one
  specific, expected refusal its own wording without also relabeling
  an unrelated I/O failure (permission denied, too many open files)
  the same open can raise (#2409).

### Fixed

- **Journal compaction no longer reopens the journal by name (#2407).**
  `DirtyJournal::compact_through` closed its handle, renamed the compacted
  staging file over the journal path, then reopened the path — a window in
  which a hard link planted by someone with write access to the workspace
  directory could become the file the next append wrote to. It now keeps the
  staging handle across the rename (a handle follows its inode) and uses it as
  the live one.

- **A controller-state or online-migration-job record that a hard-link backup
  left with `nlink > 1` now loads instead of being refused (#2426).**
  `mutation::controller::state::read_state_bytes` and
  `online_migration::job_state::read_limited` opened their record through
  `open_regular_file`, which refuses a hard link. Both records are only ever
  replaced by renaming a fresh staging file over them, never reopened to write,
  so a hard link planted there intercepts nothing, while `cp -al` /
  `rsync --link-dest` leave one on an untampered record and recovery from that
  backup failed. Both now use `open_regular_file_allow_hard_links`; the
  symlink-swap protection (#2404) is unchanged. A regression test per store
  loads a hard-linked record, and each fails with the fix reverted.

- **Three more check-then-open races outside #2404/#2405's five sites are now
  closed, and a migration lock, a job-record read, or a diagnostic copy
  still accepts a hard-linked source.** `mcp::extraction_job_store`'s
  job-record reads, `migration::state::lock`'s ownership check
  (`owns_current_lock`; its public `holder` lookup followed, see the
  #2424 entry below), and `migration::diagnostic_copy`'s source copies
  each still decided a path was safe from a separate `symlink_metadata`
  call and then reopened the same path by name afterward — the same
  check-then-open shape #2404 closed elsewhere. All three now route
  through `mutation::atomic_file`'s handle-based guards, refusing a
  symlink swap or any other non-regular type, but not a hard link: a
  migration lock and an extraction job record — each only ever replaced
  wholesale by rename or removed outright, never reopened to write into
  — and the diagnostic copy — read-only, over a tree it does not own —
  all accept the `nlink > 1` a hard-link based backup (`cp -al`, `rsync
  --link-dest`) routinely produces on an ordinary file (#2406, #2409).

- **`MigrationLock::holder`, and the "record remains" refusal of
  `MigrationLock::acquire` that quotes it, no longer read through a symlinked
  `migration.lock` nor echo a foreign file's content (#2424).** `holder` still
  reopened the record by name with `std::fs::read_to_string`, so a symlink
  planted there surfaced its target's content in `acquire`'s error. It now
  reads through the same symlink-refusing, size-bounded handle as
  `owns_current_lock` (`None` for a symlink). That handle accepts a hard link
  (hard-link backups), so `holder` now echoes a record only when it is a lock
  record or a single short legacy `held_by=` line, and otherwise reports an
  unrecognised record without its content. A record past the 4 KiB read bound
  is refused whole instead of being parsed truncated, and `acquire` refuses up
  front a holder name whose record would exceed that bound ("holder name too
  long"), so no record that could never be read back, hence never released,
  is ever written.

- **`BoundedSessionManager` dropped the inner session manager's event store.**
  It wraps `rmcp`'s `SessionManager` to cap concurrent MCP HTTP sessions but
  did not forward `event_store()`, so it reported the trait's default
  (`None`) whatever the inner manager was configured with. Harmless today,
  since `velesdb-memory` configures no event store on its
  `LocalSessionManager` — but as soon as one is configured for resumable SSE
  streams (`Last-Event-ID` replay), resumption would silently stop working
  behind the cap wrapper, with no error. `event_store()` is now forwarded to
  `inner` like every other method the wrapper does not deliberately override
  (#2331).

- **At its session cap, the HTTP daemon locked every new client out for up to
  an hour instead of evicting an idle one.** A client that dies without
  sending `DELETE` (a killed agent, a crashed process, a host restart) left
  its slot occupied until `keep_alive` finally expired it — and at the cap,
  every OTHER live client was refused in the meantime, told to "close an
  existing session" it had no way to reach. `BoundedSessionManager` now
  evicts the least-recently-active session that has nothing in flight (no
  request being served, no open stream), has finished its own `initialize`,
  and has been idle for at least `VELESDB_MEMORY_HTTP_EVICT_MIN_IDLE_SECS`
  (new, default 300 s, never above the keep-alive) to admit the new one; it
  refuses only when no live session qualifies (#2289). The floor is the flood
  guard: the transport authenticates no one, so without it any local process
  repeating `initialize` at the cap would evict every client that was merely
  between two requests. The trade-off left: at the cap, a client silent and
  streamless for longer than the floor can be evicted by another client's
  `initialize`, and must re-initialize on the `404` its next request gets.
  A session whose `initialize` never arrived becomes evictable once rmcp's
  handshake deadline (`init_timeout`, 60 s) has passed. A request arriving
  while its session is being evicted gets `404`; one that arrived just before
  marks the session active, so it is not picked while that request is served.

- **`autograph_failed` counted failing steps, not failed enrichments.** Its doc
  and `memory_status` promise enrichments, but one extraction failing at two
  hub writes counted two, and the entity stage counted once per extracted
  fact. It now moves by one per enrichment, however many of its stages
  failed — proven by a new case beside the file's first control whose store
  accepts, without which a counter bumped on every `remember` passed every
  test (#2246, P5).

- **A recovered working-context index forgot which sessions were recent.**
  Rebuilding an unreadable index from the facts gave every session
  `saved_at: 0`, in the store's enumeration order, and stopped at the cap: the
  next save's cap then evicted whichever session the store listed last, not
  the oldest, and the listing silently lost a real session.
  `save_working_context` now stamps `saved_at` on the session's own fact as
  well as in the index; the rebuild reads it back, orders by it, then caps.
  Sessions saved before this version carry no stamp and read as the oldest
  (#2246, P5).

- **That recovery walked the whole store under a process-wide lock.**
  `WORKING_INDEX_WRITE` serializes every project's index writes, and the
  rebuild ran under it — one project's recovery stalled every save in the
  process for a full scan, while its doc called the walk bounded. It now runs
  with the lock released, and the index is read again once the lock is retaken,
  so a concurrent repair wins over the walk (#2246, P5).

- **Tool schemas published rustdoc link syntax as text.** schemars copies each
  field's doc comment into its JSON Schema `description`, so the schemas every
  MCP client reads carried intra-doc links only rustdoc resolves:
  ``[`Name`]``, ``[`Name`](crate::path)``. The input and output schemas now
  show each such link as its text, read with pulldown-cmark rather than a
  hand-written scan: ``[`Name`](crate::path)`` becomes `` `Name` ``. A
  shortcut or collapsed link shows its path as rustdoc does, without a
  disambiguator or a `#` fragment: ``[`fn@f`]`` becomes `` `f` ``,
  `[struct@Foo]` becomes `Foo` and `[Foo#method.id]` becomes `Foo`. A link is
  a rustdoc link when its destination reads as an item path, a `#` fragment
  allowed: an inline or reference-style link to one, a definition of one, and
  a reference no definition resolves whose label is one, a bare `[Name]` or
  `[optional]` included, as rustdoc 1.90 reads it. A definition is removed
  with its line, or alone when that line is all its block quote holds. Web
  links, images, autolinks, code spans, code blocks, escaped brackets and
  prose brackets that name no item (`[0, 1]`) stay. The rewrite is fail
  closed: the rewritten description must parse to the original with those
  links dropped, or it stays as written. Only `description` strings are
  rewritten, never instance data such as a `default`. A test reads every
  description of every tool's live input and output schema, and of
  `docs/reference/mcp-tools.json`, with pulldown-cmark and fails on a rustdoc
  link. (#2261)

### Changed

- **MCP tool and field descriptions condensed (#2442).** The descriptions
  served in `tools/list` are shorter: the compact JSON drops from 142,211 to
  122,740 bytes (about 14%). No tool name, schema, type, default, `required`
  flag or wire format changes; only the prose an agent reads does. The
  `recall_where` description now says that `ne` also matches facts lacking
  the field.
- **HTTP session limiter: the live-session map uses `parking_lot::Mutex`.**
  It was the crate's one `std::sync::Mutex`. `parking_lot`
  does not poison, so the poison-recovery shim is gone; behavior is unchanged.

- **Dependency floors the crate can actually be built with (#1987).** Each was
  measured on this crate's own resolve — the workspace cut down to it, as the
  `minimal-versions` job does — and not on a resolve of every workspace member.
  Seven are exactly what that graph requires: `tempfile` 3.14 (the workspace
  bound velesdb-core declares; the old "3" could never be selected next to it),
  `reqwest` 0.13.2 and `ureq` 2.5.0 and `parking_lot` 0.12.3 (velesdb-core
  again), `hyper` 1.6.0 (hyper-util 0.1.12 requires it), and, through the
  `reqwest` dev-dependency, `hyper-util` 0.1.12 and `rustls` 0.23.27
  (rustls-platform-verifier 0.6.2). Two are above what it requires and are
  declared so deliberately: `schemars` 1.0.2, where rmcp 3.1.0 asks only for
  `^1`, and `time` 0.3.47, where rcgen's `x509-parser` requires `^0.3.35`.
  `ureq` and `tracing` also carry a compile reason: 2.x before 2.4.0 has no
  public `Transport::kind()` and 2.4.0 leaves its `rustls` bound open, and
  `tracing` 0.1.37 and 0.1.38 drop the `%` of the HTTP request log's first
  field, so 0.1.39. A consumer holding one of them lower has to update it.

## [0.14.2] - 2026-09-03

### Fixed

- **`project`/`session` ids reached storage past every declared cap.**
  `save_working_context` wrote them into the fact's metadata (bypassing
  `MAX_METADATA_BYTES`, checked only on `remember`'s own `metadata`), fed them
  to the embedder (bypassing `MAX_EMBEDDABLE_TEXT_BYTES`, likewise), and copied
  the session id into the project index — one fact rewritten whole on every
  save, up to 1000 ids wide. Measured: a 600 KiB session id was accepted and
  stored 614 677 bytes of metadata; the SECOND such save was refused by the
  backend's 1 MiB payload cap AFTER its fact was stored — durable, unlisted,
  and reported to the caller as failed. Both ids are now capped at
  `MAX_WORKING_CONTEXT_KEY_BYTES` (256 bytes, the idempotency-key precedent)
  and refused up front with `MemoryError::WorkingContextKeyTooLong` — additive
  on the `#[non_exhaustive]` enum. Reads are not capped: a store written
  before this release may hold longer ids, and they stay loadable.

- **`list_working_contexts` was alphabetical wherever `saved_at` tied.**
  `saved_at` is whole seconds, so two saves in one second tie; on WASM it is
  always 0 (no clock), so every entry tied and the whole listing — promised
  "most-recently-saved first" on five surfaces, including the MCP tool
  description the model reads — came back in `session` order. An agent taking
  `sessions[0]` as "where I left off" resumed the alphabetically-first
  session. The index's stored order is now recency (the writer moves the saved
  entry to the front), and the read path and the eviction at the cap sort
  stably by `saved_at` alone, so the order holds on every target; the
  `saved_at` VALUE stays 0 on WASM and every surface now says so.

- **Autograph enrichments that failed part-way were invisible.** The wiring
  helpers propagate with `?`, so the first failing write ended the stage —
  and `autograph` discarded that error with `let _`: not counted, not logged,
  and `memory_status` reported a healthy worker while the fact's graph
  structure was partial. The doc's "never silent" covered the QUEUE (drops)
  only. Such failures are now counted in `MemoryService::autograph_failed`,
  logged once per failed stage, and reported by `memory_status` as
  `extraction.autograph_failed`, distinct from `autograph_dropped` (never
  ran): re-remembering the fact completes its wiring.

- **A failed online-migration worker was silent, and could lose its error.**
  The worker recorded its failure on the job record for `migration_status`
  and nothing else; when that record could not be read or written — a disk
  that just failed a migration is a disk likely to fail this write too — the
  error was gone from every channel, and status showed a non-terminal phase
  with no worker and no `last_error`, indistinguishable from a pause. The
  failure is now logged, and each degraded step is logged on its own so the
  original error is never masked by the one that hid it.

- **A corrupt working-context index erased the whole project's listing.**
  `update_working_index` rebuilt an unreadable index from EMPTY and wrote that
  over it. Every other session under the project left `list_working_contexts`
  for good while its fact sat intact on disk, reachable only by someone who
  already knew the exact `project` + `session`. The read path's error — what
  the code's own comment said a human would act on — was destroyed by the
  very next save, and in an agent workload that save is moments away. The
  index is a derived cache and the facts are the ground truth, so it is now
  rebuilt FROM the facts: `MemoryError::WorkingContextCodec` triggers a
  bounded walk (`FactStore::list`, capped at the same
  `MAX_WORKING_SESSIONS_PER_PROJECT` every other write honors) for the facts
  carrying this project's working-context markers. `saved_at` is not
  recoverable — it lives in the index alone, never on a fact — so recovered
  entries carry 0, sorting after anything stamped since. A backend whose
  `list` is the defaulted `Unsupported` refusal degrades to the previous
  empty rebuild rather than failing: not bricking saves was the original
  code's one legitimate goal, and it is preserved.

- **The working-context index grew without bound (#2193).** A project's index
  is one fact rewritten whole on every `save_working_context`; it gained an
  entry per distinct session and shed one only when that session's fact was
  forgotten. A long-lived project therefore paid O(sessions) per save, and
  nothing capped the fact's size. `MAX_WORKING_SESSIONS_PER_PROJECT = 1000`:
  past it the oldest-saved entries leave the *listing* — their facts stay on
  disk and stay loadable by exact `project` + `session` — and the session being
  saved is pinned, so a same-second flood can never evict the write in
  progress. Eviction runs under the lock already held: no new lock, map, or
  per-project state.

- **An empty `project` or `session` was accepted and then unrecoverable.**
  Both are the id the state is filed under and listed by; an empty one hashed,
  encoded and listed fine — as `""` — and nobody who had not thought to ask for
  the empty string could reach it again. `save_working_context` now refuses an
  empty or whitespace-only key up front with
  `MemoryError::EmptyWorkingContextKey`. The variant is additive: `MemoryError`
  is `#[non_exhaustive]`, so downstream already matches it with a wildcard arm.

### Deprecated

- **The `MemoryStore` supertrait alias (#2018).** Since the 0.14 facet split
  no bound in the workspace names it — facet bounds (`S: GraphStore`-style)
  everywhere — so it exists only as a compat shim for pre-facet out-of-tree
  implementors. It now carries `#[deprecated]` pointing at the facet traits,
  and will be removed in 0.15. Unrelated homonym cleaned up on the other
  side of the binding seam: `velesdb-node`'s napi class (JS-visible as
  `MemoryService` via `js_name`) no longer uses the Rust identifier
  `MemoryStore`; being name-mapped, the rename is invisible to JS consumers.

## [0.14.1] - 2026-08-19

### Added

- **`https://` endpoints work for both HTTP roles (#2025).** The outbound
  client was built without TLS, so the `openai` backend — documented as
  reaching "hosted providers" — could in fact only reach `http://` servers.
  rustls now ships inside the existing `embedder-http`/`extractor-http`
  features: the URL's scheme is the whole local-or-cloud switch, with the
  same three variables per role and nothing to rebuild or discover. The
  default posture is unchanged — `hash` stays offline, and no remote host is
  contacted unless the user sets an `https://` URL themselves. A provider
  that serves only chat completions (OpenRouter) can back the extractor
  while the embedder stays local; the roles are independent on purpose.
  Pinned by a transport-level test: an `https://` URL must fail at the
  network, never on a client built without TLS.

## [0.14.0] - 2026-08-19

### Changed

- **BREAKING for trait implementors — `MemoryStore` is now four facets
  (#1959).** The 22-method monolith is split into `FactStore` (write,
  by-id lookup, deletion, `count`, `list`), `RecallStore: FactStore`
  (`query_filtered`, `query_excluding`), `GraphStore` (edges, bounded
  scans, `edge_count`) and `ColumnStore` (`query_columnar`).
  `MemoryStore` remains as their sum with a blanket impl, so **callers
  change nothing**: every `S: MemoryStore` bound, including
  `MemoryService`'s default, compiles as before. An out-of-tree backend
  migrates by replacing `impl MemoryStore` with the four facet impls —
  the methods did not change, they moved. `MemoryService`'s struct bound
  relaxed to `S: FactStore`; each method now carries the bound of the
  facet it actually consumes, so a partial backend (or a test double)
  implements only what it serves and calls to the rest are refused at
  compile time.

### Added

- **`MemoryError::Unsupported` and `ErrorCategory::Unsupported`.** A
  backend's honest capability gap is no longer billed to the caller as
  invalid input: the default `list()` refusal moved from
  `InvalidFilter` (category `InvalidInput`) to `Unsupported`. Adapters
  map the new category explicitly — napi `GenericFailure` with a stable
  `UNSUPPORTED` code, Python `NotImplementedError`, WASM/MCP an
  `UNSUPPORTED`-coded internal error — under the existing
  `ErrorCategory::ALL` coverage guards.

### Fixed

- **The working-context index lock's documented limitation was false, and
  is now corrected and proven (#1958, #2011).** Its doc-comment claimed
  "two processes opening the same store still race" past the intra-process
  mutex. They cannot: the store takes an exclusive `flock` at open and
  holds it for the process's lifetime, so a second process fails with
  `DatabaseLocked` before reaching any read-modify-write. A two-daemon
  process test (`tests/working_index_two_daemons_process.rs`) enacts the
  contention scenario end to end — zero index entries lost — and pins the
  invariant the corrected doc-comment now states.

## [0.13.0] - 2026-08-17

### Added

- **Daemon-owned online embedding migration (#1796).** Four MCP tools now
  start, inspect, cancel, and recover a background re-embedding without
  opening the live source from a second process. A bounded, checksummed dirty
  journal captures every mutation before it reaches the source; catch-up
  reports convergence and refuses an unsafe cutover; the exclusive live
  generation switch enforces the operator's pause budget and recovers across
  either rename. Durable job state, epoch/model witnesses, verified
  cancellation cleanup, process-level concurrent-write coverage, and measured
  no-capture/capture overhead complete the operator contract.

- **Role-named HTTP inference features (#1766).** `embedder-http` enables the
  Ollama and OpenAI-compatible embedding backends; `extractor-http` enables
  their extraction counterparts. The former `ollama` and `extract` features
  remain aliases for compatibility with existing consumers.

- **`openai`: an OpenAI-compatible backend for BOTH roles (#1751).** Set
  `VELESDB_MEMORY_EMBEDDER=openai` or `VELESDB_MEMORY_EXTRACTOR=openai` to
  reach oMLX, llama.cpp's server, LM Studio, vLLM or a hosted provider. The
  value names a **protocol, not a vendor**: reaching a different server is a
  different URL, never a new backend name — which is what stops the selector
  from growing a vendor list.

  Neither the URL nor the model has a default here, deliberately: guessing
  either would pick one of those servers for the operator. Both roles are
  configured independently — embedding on a local Ollama while extracting on
  an OpenAI-compatible server is a supported combination.

  The daemon now dispatches on the backend name the library hands it. It
  previously matched `NeedsRemoteConfig(_)` and built an Ollama client
  regardless, in **two** places (`attach_extractor` and the autograph path),
  so a second backend would have been selected and then silently ignored —
  asking for `openai` answered `VELESDB_MEMORY_EXTRACTOR=ollama requires …`.

- **Role-named configuration for the embedding role.** `VELESDB_MEMORY_EMBEDDER_URL`,
  `_MODEL` and `_API_TOKEN` mirror the extraction role's variables, which were
  role-named from the start. `VELESDB_MEMORY_OLLAMA_URL` / `_MODEL` keep
  working as aliases, so no existing setup changes; when both names are set to
  **different** values the role-named one wins and the daemon says so **once**
  at startup. `velesdb-memory.toml`'s `[embedder]` section now writes the
  role-named variables.

- **API tokens, environment-only.** `VELESDB_MEMORY_EMBEDDER_API_TOKEN` /
  `VELESDB_MEMORY_EXTRACTOR_API_TOKEN`. No token means **no `Authorization`
  header at all** — not an empty one, which a server rejects as a bad
  credential rather than a missing one; a token set to an empty string is
  refused at startup for the same reason. There is deliberately **no
  `api_token` field in the config file**, and one written there is refused:
  a credential at rest in a versionable file is one `git add .` away from a
  public history. The refusal is rewritten rather than passed through, because
  the TOML parser quotes the offending line back — which would have printed
  the secret to stderr.

- **The store records which embedding model filled it.**
  `embedding-provenance.json`, beside the store. `velesdb-core` already refuses
  a collection whose dimension differs, which catches the loud half of the
  problem; two different models of the **same** width open fine and return
  noise (this crate's `hash` embedder is 384-dimensional, and so is
  `all-minilm`). The **backend is not recorded** — it is a transport, and the
  same model served by Ollama, oMLX or a hosted API produces the same vectors,
  so refusing on it would block a valid migration. The record is written only
  for a store holding **no facts**, never over existing data where one open
  with the wrong model would carve a provenance every later check would trust.
  A store created before this stays unrecorded, and its check degrades to the
  dimension alone — saying so explicitly rather than letting a successful open
  read as a verified match. Deleting the file is safe; the store is untouched.

- **`OutlineExtractor`: a deterministic, network-free extraction backend.**
  Until now `OllamaExtractor` was the crate's only `Extractor`, so every
  contract `remember_extracted` publishes was reachable only through a
  network call — which is why `skipped_over_cap` and the incoming half of an
  entity profile had no test on any binding, and were declared known gaps
  instead. This backend reads the structure a passage STATES rather than
  inferring it, one directive per line:

  ```text
  edge: Camille | sister of | Theo
  attr: Theo Durand | age | 15
  fact: Camille ships the parser. | camille
  ```

  It stands to `OllamaExtractor` exactly as `HashEmbedder` does to
  `OllamaEmbedder`: a public, documented, offline choice — not a test double.
  A malformed directive is an `ExtractError::Parse`, never a silently dropped
  line. Selected by name through the new `extractor` parameter on the
  bindings' `remember_extracted` (`"ollama"` by default, `"outline"` for this
  one); an unknown name is refused rather than silently substituted.

- **WASM gains `rememberExtracted`.** Its exemption in the parity guard was
  justified by `OllamaExtractor` being the crate's only `Extractor` — a
  reason the backend above annuls. Note that nothing mechanical caught this:
  the stale-exemption check asks whether a binding started publishing the
  tool, never whether the exemption's REASON is still true.

- **TypeScript SDK gains `entity`, `unrelate` and `rememberExtracted`**, the
  methods it had been missing for its whole life (#1721), and enters a
  guard's perimeter for the first time.

### Fixed

- **The lexical-embedder fallback is surfaced instead of silent (#1911).**
  When the configured embedder cannot serve and recall degrades to the
  lexical path, the degradation is now visible to the caller rather than
  discovered through "recall is bad".

- **The scalar wire tolerance is aligned with the documented schema claim
  (#1938),** so the wire-schema promise and the code compare scalars the
  same way.

- **`why`/`recall_fused`'s graph walk had no width budget: a hub could dump its
  entire neighborhood, full fact content included, into one response (#1743).**
  The only existing guard, `MAX_WHY_HOPS`, bounds traversal *depth* — its own
  comment claimed it "prevents exponential graph fan-out", which was false: an
  entity hub is a super-node by construction (degree scales with the whole
  store), so a single hop through one could still return thousands of
  full-content nodes. Two width caps now bound the walk directly:
  `MAX_WHY_NODE_DEGREE` (64) limits how many outgoing edges are followed from
  any one node, and `MAX_WHY_NODES` (500) caps the total nodes a walk collects
  across every hop. Both apply to `why` and `recall_fused` alike — they share
  the same internal traversal. `MAX_WHY_HOPS`'s comment now says what it
  actually bounds. Review hardening on the same fix: the node ceiling is now
  exact — enforced at the push site, where checking only between expansions
  let the crossing expansion overshoot to a measured 522 of the documented
  500 — and `MAX_WHY_EDGES` (2000) caps the edges a walk records, the half of
  #1743's ask ("nodes AND edges") the first cut left unbounded: 60
  fully-connected nodes returned 3 540 edges against a node count of 60.

- **`recall_fused`'s graph reach is no longer quadratic in a hub's fan-out
  (#1742).** `reach_weight` used to rescan every edge the traversal collected,
  once per reached node, to find the `mentions` edges pointing at it —
  O(hub degree) work repeated for each of O(hub degree) nodes. A user
  accumulating facts about the same entity (the product's nominal use case,
  not an edge case) paid a cost growing with the square of their history on
  that topic. `mentions` edges are now indexed by target once per call
  (`fact_id -> [hub_id, ...]`), turning the whole pass into O(edges + nodes).
  Weighting is unchanged — a fact reached through several hubs still ranks by
  the rarest (highest-idf) one — locked in by a new test
  (`recall_fused_weighs_a_dual_hub_fact_by_its_rarest_hub`) and tracked going
  forward by `benches/fused_recall_benchmark.rs`.

- **TypeScript SDK: `CompileContextFragment` gains `priority`.** The wire has
  accepted it since the context compiler shipped, and this SDK never declared
  it — so a TypeScript caller could reach `compileContext` and not express the
  one input that controls what a tight budget drops. Found by deriving both
  field lists from source rather than reading either one.

  A new parity check in `tests/binding_parity_bdd.rs` holds the SDK's fragment
  against the canonical `ContextFragment`, so a field added to one and not the
  other turns red. Method parity already proved a tool was *reachable*; this
  proves its *input* can be expressed.

  **`path` stays undeclared, on every binding, by decision.** Resolving a path
  fragment is a server-side I/O pre-pass gated on `VELESDB_MEMORY_INGEST_ROOTS`,
  an operator-configured allowlist — the WASM binding has neither a filesystem
  nor that setting, and neither `velesdb-node` nor `velesdb-python` resolves
  paths. Declaring it would publish a field that always fails. The exemption is
  written down next to the check, with its reason, because an absence by
  decision and an absence by oversight look identical from the outside.

- **A base URL carrying the `/v1` prefix no longer doubles it (#1751).**
  Servers advertise their OpenAI-compatible endpoint *with* the version prefix
  — oMLX's console shows `http://127.0.0.1:8019/v1` beside a copy button — and
  concatenating `/v1/embeddings` onto that produced `/v1/v1/embeddings` and a
  `404` whose cause was invisible from the message. Both spellings now reach
  the same endpoint. A trailing `/v1` is stripped only when something precedes
  it, so a host genuinely named `v1` is not truncated to `http:/`.

### Changed

- **BREAKING (MCP) — `remember_extracted` is now a durable asynchronous job
  (#1839).** It returns `{request_id, state, reused}` immediately after an
  `accepted` record is synced, rather than holding the transport open across
  model generation and graph writes. Callers should supply one
  `idempotency_key` per logical operation and poll the new
  `extraction_status` tool for `{state, ids, ids_str, skipped_over_cap,
  error}`. Identical retries reuse the persisted receipt; a changed payload
  under the same key is rejected. Accepted/running jobs recover after restart,
  and the generated extraction is persisted before writes so an interrupted
  commit replays stable output. The Rust `MemoryService` and language-binding
  methods remain synchronous and keep their existing return envelopes.

- **BREAKING — `remember_extracted` returns an envelope**, `{ids,
  skipped_over_cap}` (`{ids, skippedOverCap}` on the JS surfaces), where Node
  returned `Array<string>` and Python `List[int]`. **Migration**: read
  `.ids` / `["ids"]`. A bare list could not say why it was short — nothing
  distinguished a passage holding three facts from one holding twelve of
  which nine were dropped for exceeding the embeddable cap. That is a silence
  about lost data, not a missing convenience (#1692).

- **BREAKING (Python) — `model` is now optional** on `remember_extracted`,
  since it configures the `"ollama"` backend only. Selecting `"ollama"`
  without one raises `ValueError` naming the alternative.

- **`entity` relays `relations_in` on all three bindings** (#1690). Without
  it a question was only answerable from one side: the graph holds
  `camille --sister of--> theo`, so reading Theo's outgoing edges never found
  Camille. WASM's `EntityProfileOut` gained `rename_all = "camelCase"` in the
  same change — a no-op on its five single-word fields, and the only way
  `relationsIn` does not cross as a snake_case key beside the `targetId` of
  the object inside it.

- **The Node binding relays `compile_context.warnings`** (#1691), and
  `compiled_envelope` now drains its input and asserts nothing was left
  behind. The comment that used to bless the loss — "the envelope is the
  binding's contract, not a mirror of the domain type" — was the reading that
  caused it, and is rewritten.

- **All six `KNOWN_GAP` entries are gone** from `SHAPE_DIVERGENCES`, deleted
  by the fixes above; it now holds deliberate unwraps only. The constant
  itself is kept, unused, so the next honest admission has wording to reach
  for. Worth stating plainly: nothing caps how many gaps may be declared, and
  adding a seventh would have been exactly as green as fixing six.

- **The error surface is frozen for semver, enum by enum (#1960).**
  `MemoryError` and `ErrorCategory` are `#[non_exhaustive]` (adding a variant
  is no longer a breaking change), while the selection enums stay deliberately
  exhaustive — a wildcard arm there would silently ignore a new capability.
  `ErrorCategory::ALL` restores enumerability at test time, and each binding
  adapter (Node, Python, WASM) now splits its category mapping into an
  explicit half and a fallback, with a test over `ALL` that fails the moment a
  category is left to the fallback.

- **All HTTP clients are built by one bounded constructor (#1961).**
  `http_client::bounded_agent(AgentBudget)` replaces five hand-rolled `ureq`
  agents; every client now carries explicit connect/write/overall timeouts,
  with the timeout-precedence rules documented in one place.

- **`WorkingContextCodec` carries a structured error (#1963).** A corrupt
  working-context index reports what was in flight and which slot, with the
  underlying serde error attached as a boxed `#[source]`; the degraded-index
  fallback now matches on the variant rather than on message text. The other
  error variants keep prose payloads by recorded decision: a variant earns
  structure only when structure is being lost.

- **The binary's 1708-line `main.rs` is split along its four seams (#1964)**
  — transport/lifecycle, startup assembly, backend builders, and early
  commands — leaving a 92-line entry point. `config.rs` now documents where
  the library is allowed to read the environment; a new `env::var` anywhere
  else is a defect by that doctrine.

- **The two over-threshold functions are under the CCN gate (#1962)**, and
  the graph-extraction model guidance is picked on measurement rather than
  parameter count (#1943).

## [0.12.0] - 2026-07-30

### Changed

- **BREAKING — `load_working_context` returns the same three-field envelope on
  every surface.** The MCP tool has served `{found, working, other_sessions}`
  since V2a-1. The three bindings — Node `loadWorkingContext`, Python
  `load_working_context`, WASM `loadWorkingContext` — and the TypeScript SDK
  returned only the working context, or `null`/`None`. They now return the
  whole envelope.

  **Migration**: read `.working` (JS/Rust) or `["working"]` (Python) where you
  used the returned value directly. A `null`/`None` check becomes a `found`
  check.

  Why this is worth a breaking change rather than a new method: the bare form
  gave one answer to two different questions. "Nothing was ever saved here"
  and "you typed `task-1235`, and `task-1234` is right there" arrived
  identical, so an agent resuming a session silently started over on top of
  work that existed. `other_sessions` names the near-misses, and it is filled
  in on a **hit** as well — a typo that lands on another real session returns
  `found: true`, which is the case a caller can least detect on its own.

  The drift was pre-existing, not introduced here: the bindings, the declared
  type stubs, the guides, the READMEs, the LangGraph tool docstring rendered
  to a model, the three agent-hook scripts injected into a model's context,
  and the ready-made `AGENTS.md` block in `integrations/agent-hooks/codex/`
  all announced `WorkingContext | null`. Every one found is corrected — that
  `AGENTS.md` block last, because the first sweep listed only files naming the
  tool and missed prose describing its RESULT.

  A count is not a guard, so two of those surfaces are now swept mechanically:
  `integrations/agent-hooks/test/hooks.test.sh` fails on any `.sh` or `.md`
  under that tree that still tells a model to expect a null result, and
  asserts the three envelope field names inside each injected context. It
  previously asserted only that the tool's NAME appeared — which the stale
  wording satisfied exactly as well as the correct one.

### Added

- **`MemoryService::resume_working_context(project, session)`** — composes
  `load_working_context` + `list_working_contexts` and owns the three policy
  rules in one place: list on a hit too, never re-emit the requested session,
  and treat an unreadable index as fatal on a MISS but survivable on a HIT.
  Every surface calls it; nothing recomposes the envelope.

  That third rule matters because reading the index is new work on this path
  for the three bindings, which previously only read the session's own fact.
  Propagating its failure unconditionally would have made a corrupt project
  index deny resumption for **every** session of that project, including the
  many that read back perfectly — a fault in an auxiliary hint costing the
  answer the caller actually asked for. On a hit the hint therefore degrades
  to an empty list; the corruption stays reachable through
  `list_working_contexts`, published on every surface. On a **miss** it stays
  fatal: there, `other_sessions: []` is the positive claim "nothing else was
  ever saved here", and an agent told that starts over on top of live work.
- **`LoadedWorkingContext`** in `velesdb_memory::context`, re-exported from
  `context.rs`. The envelope type used to be `pub(super)` inside the
  `mcp` module — a Cargo feature the bindings do not enable — so it could not
  be relayed at all.
- **Shape parity is now guarded, not just method-name parity.**
  `tests/binding_parity_bdd.rs` reads each tool's `output_schema` ROOT KEYS
  off the LIVE server and requires every binding to relay them — by naming the
  server's own output type, by naming the field, or by declaring the drop in
  the new `SHAPE_DIVERGENCES` table (twin of `EXEMPTIONS`, with the same
  staleness check). The old guard compared method NAMES only, which is why
  this defect lived: the method was there, under the right name, and nothing
  looked at what it returned. The guard's limit is written in the file's
  header — it is a text search over source, so it proves DECLARATION, never
  MARSHALLING.

  It found three further divergences on its first run, declared as known gaps
  (six entries, since two of them span more than one binding): all three
  bindings drop `entity.relations_in` (added server-side by #1681), the Node
  binding's `CompiledContextJs` drops `compile_context.warnings`, and both the
  Node and Python bindings drop `remember_extracted.skipped_over_cap`. None is
  a deliberate unwrap — each one really does lose the field.

  For `load_working_context` the text search is **not** accepted as proof.
  Every one of the three bindings satisfied it through prose alone — two
  doc comments and a `ts_return_type` string — on the one tool whose silent
  shape drift is the reason the guard exists; each of those bindings carried
  such a comment throughout the months it was broken, so a text search would
  have been green the entire time. `envelope_tools_are_relayed_by_type_never_
  by_prose_alone` now requires the strong route for it: each binding binds the
  relayed value as `let loaded: LoadedWorkingContext = …`, which the compiler
  enforces and prose cannot fake.

- **Shape-drift detection across package boundaries.** Presence checks
  (`ensureCapability` in the TS SDK, `hasattr` in the LangGraph toolkit) prove
  a method EXISTS; they cannot see that an older resolved build returns the
  pre-envelope shape. Both dependency floors admit exactly such builds, so the
  skew is reachable by an ordinary install. Each surface now inspects the
  returned value and fails loudly — a `ConnectionError` naming the cause in
  the SDK, an `{"error": …}` tool payload in LangGraph — instead of casting
  the bare form into the new type, where `found` reads as `undefined`/`None`,
  is falsy, and sends the agent back to a fresh start on top of live work.

### Fixed

- **`explain_compilation` refused the `fragment_id` it had just emitted.**
  `compile_context` rewrites every id of its response into a decimal string
  when the request carries `policy.ids_as_strings` — the option that exists
  so a float-lossy JSON client keeps its ids intact. `explain_compilation`,
  whose whole job is to explain the decision behind one of those ids, took
  `fragment_id` as a strict `u64` and rejected the string with
  `invalid type: string "…", expected u64`. The fallback was no better: a
  `fragment_id` is an FNV-1a 64 content hash, so it is past 2^53 in ~99.95 %
  of cases and a JavaScript client has already rounded it on arrival. Both
  forms failed, which made the tool unreachable by its own documented
  selector on exactly the clients the id contract was written for. It now
  accepts a number or a decimal string, and advertises the string.

- **The two halves of a working-context round trip disagreed.**
  `save_working_context` advertises its nested `fragment_id`/`memory_id` as
  decimal strings (an input schema may announce only one form), while
  `load_working_context` answered with JSON numbers. An agent that resumed a
  session, enriched what it loaded and saved it back therefore had to
  convert — and on a float-lossy client the value was already rounded at read
  time, so it stored a corrupted id with the apparent exactness of a string.
  `load_working_context` now answers in decimal strings, the exact bytes its
  writing half accepts. The advertised output schema already typed those
  fields `["integer", "string"]`, so no SDK-side validation changes.

### Added

- **`save_working_context` returns `id_str`.** It was the one tool handing
  back an id without its decimal-string twin, while `forget`/`feedback`
  advertise only the string form — leaving no way to relay the id it had just
  returned. A test now derives the rule from the published surface (a name
  the input side wants as a string and the output side answers as an
  `integer` must carry an `_str` twin) instead of relying on the convention
  being remembered.

## [0.11.6] — 2026-07-29

### Added

- **`recall_fused` exposes `pool` over MCP.** The three bindings (Node
  `{pool?}`, WASM `{pool?}`, Python `options={"pool": …}`) had long exposed
  the depth of the oversampled vector pool fusion re-ranks; the MCP tool —
  the server they all sit on — never did, so an MCP caller could not narrow
  or widen it. Worse than merely absent: an undeclared argument is not
  refused, so `{"pool": 1}` looked accepted and still returned a full-depth
  result. The knob is now advertised (carrying a direct `type`, as every slot
  must) and routed through the same `FusionOptions::from_knobs` as the
  bindings, so all four transports share one default (`max(limit × 8, 64)`),
  one floor (1 — `pool: 0` never oversamples an empty set) and one ceiling.

- **`unrelate` — `relate`'s exact undo (#1661).** The graph was the only
  facet whose writes were one-way: a mistaken edge could only be removed by
  destroying the facts at its endpoints. `unrelate(from, to, relation)`
  removes exactly the named edge(s), touches neither the facts nor any
  entity, refuses exactly what `relate` refuses (empty label, self-loop),
  and is idempotent — an absent edge answers `{ found: false }`, not an
  error, so a cleanup is replayable. Exposed as an MCP tool, on
  `MemoryService`, and on the `MemoryStore` trait (native + WASM backends).
  Scope: the store does not distinguish an explicit edge from an
  autograph-derived one, so both are removable — correcting an autograph
  edge is better done by `forget` + `remember` of the source fact.

### Fixed

Five input defects found by a systematic scenario campaign against the 0.11.4
daemon (#1654). All five shared one shape: an input the tools **accepted**,
then did something other than what the caller asked — a silent wrong answer
rather than a refusal.

- **An over-long `remember` came back as a backend fault.** A fact past what
  the embedding model accepts surfaced as
  `embedding error: embedding backend error: ollama embeddings call failed`,
  naming neither a limit nor the offending size. Facts are now capped at
  `limits::MAX_EMBEDDABLE_TEXT_BYTES` (2 KiB — the default `all-minilm`
  backend's 512-token window at this crate's own prose rate), checked *before*
  the embedder, and refused with both numbers and what to do instead
  (`MemoryError::FactTooLarge`). The cap is stated in the tool description.

- **`ttl_seconds: 0` meant "never", silently.** An explicit per-call `0` was
  normalised to "no expiry", so a caller who meant "expire immediately" got a
  **permanent** fact with no signal. It is now refused
  (`MemoryError::ZeroTtl`). A TTL supplied as *configuration*
  (`with_default_ttl`, a compile policy's `source_ttl_seconds`) still reads `0`
  as "no TTL policy" — that is a default about a server, not an intent about
  one fact.

- **`entity` returned an empty name on a miss.** `found: false` came back with
  `name: ""`, so several lookups could not be told apart. A miss now echoes the
  queried name in its canonical (trimmed, lowercased) form — through the same
  `service::canonical_entity_name` a hit goes through, so the two cannot drift.

- **`relate` accepted a self-loop.** `relate(X, X, …)` created an edge that
  states nothing and that `why` then traverses like any other, adding noise to
  the evidence trail. Refused (`MemoryError::SelfRelation`), on `remember`'s
  `links` as well as on `relate` itself.

- **`save_working_context` accepted an entirely empty state.** The write is an
  idempotent upsert, so an empty `working` **replaced** — destroyed — the rich
  state saved under the same project and session: the one tool whose job is
  surviving a context loss could cause one. Refused
  (`MemoryError::EmptyWorkingContext`) unless at least one field carries
  something.

## [0.11.5] — 2026-07-28

### Changed

- **Documentation examples no longer name real people.** The autograph
  examples used the names of an actual family, minors included. The most
  exposed of them sat in the `entity` tool's own description — the text
  every MCP client receives when it lists the tools — and the rest in both
  `SKILL.md` files, the `service`/`extract` rustdoc that ships to docs.rs,
  and the `graph_autocomplete_bdd` suite. Replaced throughout by wholly
  fictional names that keep the same family shape, because that shape is
  exactly what the tests contrast: a parent-child copula, which must stay
  correct, and a sibling possessive, which was the construction inverting
  the triple.

  A documentation example has no reason to carry anyone's identity. No
  behaviour changes: the names are example data, and entity ids are
  content-addressed, so they are recomputed either way.

  Note for anyone reading the registries: **0.11.3 never reached crates.io
  or npm** — its `Validate` job failed and skipped all five downstream
  publish jobs. Only its MCPB bundles exist.

## [0.11.4] — 2026-07-28

### Fixed

- **0.11.3 could not be packaged.** Its TTL fix reached for a
  `store_with_metadata_and_ttl` method added to `velesdb-core` in the same
  train. That compiles in the workspace, where core is resolved by path, but
  `velesdb-memory` publishes independently against the *released* core — which
  does not have it — so `cargo publish` failed to verify the tarball and
  nothing reached crates.io or npm. The fix now uses only published core API:
  the fact is stored with its metadata and **no expiry**, then `set_ttl_durable`
  applies the expiry. Same guarantee — the fact cannot expire mid-write, since
  it has no expiry until the last step — with no new core surface.

  0.11.3 is **not usable**: its MCPB bundles reached the MCP registry before the
  packaging step failed, but no crate or npm package was ever published. Use
  0.11.4.

## [0.11.3] — 2026-07-28

### Fixed

- **`remember_with_ttl` could fail on a perfectly valid fact.** A TTL'd write
  was two store calls — `store_with_ttl` then `update_metadata` — and the fact
  was already live and expiring between them, so a short TTL could lapse in the
  gap and the metadata write then failed with
  `NotFound(... is expired ...)`. Not a narrow edge case: the automatic date
  stamp means metadata is always present, so *every* TTL'd write took that
  path. Core now exposes `store_with_metadata_and_ttl` (its `store_internal`
  always accepted both) and the service issues ONE write. The storage trait
  method carries a default implementation reproducing the old sequence, so a
  backend written before this keeps working. (#1641)
- **The config file was looked up beside the DEFAULT store, not the effective
  one.** `VELESDB_MEMORY_PATH` moves the store and `velesdb-memory.toml` lives
  beside it, so moving the store silently read the config of a store you were
  not using — including a developer's personal `~/.velesdb-memory` in the
  middle of a test run. (#1633)
- **SIGTERM killed the daemon instead of draining it.** Only `ctrl_c` (SIGINT)
  was handled, while `launchctl kickstart`, `systemctl restart` and
  `docker stop` all send SIGTERM. Unhandled, it dropped the streamable-HTTP
  sessions clients hold mid-flight, so the next call on a live session hung
  until the client's own timeout instead of reconnecting — a daemon upgrade
  looked like a broken memory. (#1636)
- **`forget` left the entities its fact had created behind.** Entity hubs
  outlived every fact that created them, so a retraction was silently
  incomplete and the graph accumulated unreachable nodes. `forget` now collects
  the hubs no surviving fact mentions — an entity another fact still refers to
  is kept. (#1634)

### Changed

- **Autograph predicates are bounded and entities must be linked.** On real
  content the extractor answered with restated sentences
  (`est utilisé pour la surveillance de fuites de données`) where a label was
  asked for, and an entity could receive attributes without a single edge — a
  dead end in the graph. The prompt now carries a hard three-word bound, a
  counter-example, and the rule that a related entity appears in at least one
  triple. Measured on the same content: 9 words → 3, and an entity that had no
  edge now has one. (#1635)

## [0.11.2] — 2026-07-26

Patch. Four defects found in real usage, each reproduced by a test that failed
before its fix.

### Fixed

- **`other_sessions` was hard-coded empty on a hit.** `load_working_context`
  returned `Vec::new()` whenever the requested session was found, so the field
  the tool advertises as its typo-recovery aid never helped the one case where
  an agent needs it — a session name off by a character. It is now populated
  from the project index on a hit as well as on a miss.
- **Concurrent saves silently erased each other's index entry.**
  `update_working_index` was an unsynchronised read-modify-write of a single
  shared fact per project, so two overlapping `save_working_context` calls left
  the last writer's view: the other session's record still existed but had
  vanished from `list_working_contexts`, with no error anywhere. Writes are now
  serialised. The lock is intra-process — two processes on the same store still
  race, which needs a CAS on the `MemoryStore` trait and is not in this patch.
- **A lost index body read back as "nothing was ever saved".** The index
  lookup collapsed "absent" and "corrupt" into `None`, so an agent told the
  project was empty started over instead of surfacing a problem a human could
  fix. Corruption is now an error on the read path. The write path deliberately
  rebuilds instead of propagating: the only writer of the index is
  `update_working_index`, so failing there would have bricked every future save
  for that project with no way back.
- **The Ollama embedder never retried a dropped connection.** The client keeps
  a keep-alive pool; Ollama closes an idle connection, `ureq` takes it from the
  pool and gets an `ECONNRESET` — and refuses to replay it, since a POST with a
  body is neither idempotent nor empty. That surfaced as
  `Connection reset by peer (os error 54)` while `/api/tags` answered in 7 ms.
  Transport failures are now replayed on a fresh connection, classified on
  `ureq::Error` variants rather than by matching error text. Timeouts are
  deliberately *not* replayed: `remember_extracted` issues one embed per fact
  plus one per entity hub, so replaying a 60 s timeout would have tripled a
  worst case already measured in minutes. Connect timeout drops from 30 s to
  2 s for a localhost daemon. The error now names the URL, the model, the
  attempts made and the environment variables that change them — and the
  extractor's message names *its* variables, which are not the embedder's.

### Changed

- **MCP input schemas no longer publish untyped `items`.** The schema inliner
  descended only one level and skipped any slot that already carried a `type`,
  so every array-of-struct parameter reached clients as `items: {}` —
  `save_working_context`, `compile_context`, `explain_compilation`, `remember`
  and `recall_where`. Callers had to discover `ContextFact`, `ContextDecisionRef`
  and `SourceReference` by trial and error. Inlining is now recursive, bounded
  by depth and a visited-`$ref` set. `fragment_id` also accepts a decimal
  string, since ids exceed 2^53 and float-lossy clients cannot send them as
  numbers.

## [0.11.1] — 2026-07-24

Patch: fixes the MCP wire-contract bug (harness-stringified parameters) plus
the Claude Desktop onboarding automation — no new memory-shape/API change.

### Added

- `scripts/install-memory-daemon.sh` now wires **Devin CLI**
  (`~/.config/devin/config.json`) alongside Claude Code, Claude Desktop and
  Windsurf; documented in the README's stdio and HTTP-transport client
  sections.
- Both installers now wire **Claude Desktop** automatically (macOS and
  Windows): an `mcp-remote` stdio→HTTPS bridge entry is written into
  `claude_desktop_config.json` (non-destructive merge, timestamped backup)
  with `NODE_EXTRA_CA_CERTS` pointing at the daemon's local CA, so the bridge
  verifies TLS strictly — no manual proxy setup, no
  `NODE_TLS_REJECT_UNAUTHORIZED=0`. The exact TLS path the bridge will use is
  probed (Node HTTPS request to `/health` with `NODE_EXTRA_CA_CERTS`) before
  the entry is written; absolute command paths are resolved so Desktop's
  shell-less, minimal-`PATH` spawn works. Without Node.js the installers fall
  back to printing the Settings → Connectors instructions. Documented in the
  README's new "Claude Desktop (macOS / Windows)" section (happy path,
  troubleshooting, CA-trust removal).
- `--wire-only` (`.sh`) / `-WireOnly` (`.ps1`): re-verify CA trust and
  re-wire all clients against an already-installed daemon — no build, no
  daemon restart, no interactive prompts.

### Fixed

- **MCP tool parameters are now harness-proof on both wire directions**
  (issue #1575). Real MCP client harnesses were observed serializing
  non-string arguments as JSON-encoded strings once their view of the
  advertised schema degraded — `save_working_context`'s `working` object
  arrived as `"{\"goal\": ...}"` and failed with `invalid type: string,
  expected struct WorkingContext`, silently losing session handoffs;
  `recall_fused` rejected `limit: "6"` and stringified `filter` objects
  the same way. Same defensive-interop class as the #1468 string-id
  contract. Two-sided fix: (1) `$ref`-only top-level parameter schemas
  are now inlined so every parameter advertises a direct `type` keyword
  (`working` exposes `type: object`); (2) a lenient deserializer on every
  non-string tool parameter accepts the properly-typed value first and
  falls back to parsing a JSON-encoded string, with a precise error when
  neither form fits.
- The installer no longer writes a `type:"http"` entry into
  `claude_desktop_config.json` — confirmed Desktop's config file never reads
  that shape (silently ignored). Superseded in this same release by the
  `mcp-remote` bridge entry above, which Desktop's config file *does* read.
- The CA-trust step on both platforms now **verifies** after trusting instead
  of assuming: a strict HTTPS request to the daemon (no `--cacert`, i.e.
  against the OS trust store) must succeed, and a trust command that exits 0
  without actually taking effect is reported with the exact command to re-run
  by hand. (Follows up the idempotency ground-truth check from #1537.)

### Changed

- `id::stable_id`/`id::stable_id_bytes` now delegate to
  `velesdb_core::hash_id`/`hash_id_bytes` instead of re-declaring their own
  FNV-1a offset/prime constants — internal dedup only, byte-identical output
  (pinned by a golden-vector regression test). (#1542)

## [0.11.0] — 2026-07-23

Minor, not patch: the metadata shape `remember`/`recall` return changes
observably for every consumer (MCP, Python, Node, WASM) — see "Changed"
below.

### Added

- **HTTPS by default for the HTTP transport.** `--http`/`VELESDB_MEMORY_HTTP=1`
  now serves TLS by default, terminated with a self-signed local CA + a
  short-lived `localhost`/`127.0.0.1`/`::1` leaf certificate, both generated
  natively (`rcgen`, no shelled-out `mkcert`/`openssl`) and cached at
  `$VELESDB_MEMORY_TLS_DIR` (default `~/.velesdb-memory-tls`, a sibling of
  the store). The CA is generated once and never regenerated once present —
  a client only needs to trust it once, and every future leaf cert (even
  across restarts) is trusted automatically after that. Some MCP clients
  (Claude Desktop's "Add custom connector" UI) refuse a non-`https://` URL
  even for `127.0.0.1`, which this closes. `--http-insecure` /
  `VELESDB_MEMORY_HTTP_INSECURE=1` opts back into plain HTTP (loud warning
  at startup) for local debugging or when a trusted TLS-terminating proxy
  already sits in front. `scripts/install-memory-daemon.sh` adds the CA to
  the macOS login keychain (`security add-trusted-cert`, no `sudo`) and
  gained `--tls-dir` and `--skip-ca-trust` flags. See the README's "HTTP
  transport (multi-client)" section.
- **Automatic `_veles_date` stamp.** `remember`/`remember_with_ttl` (and
  `remember_extracted`, which delegates to `remember` per extracted fact)
  now auto-stamp every fact's metadata with `_veles_date` — today's date as
  a `YYYYMMDD` integer, read from the system clock at write time — unless
  the caller already set that key explicitly (an explicit value, e.g. for
  retroactive dating, is never overwritten). `recall_fused`'s `date_field`
  can now be pointed at `_veles_date` to get a correct `dated_context`
  timeline with zero caller setup — previously every temporal capability
  depended entirely on the caller managing a numeric date field itself,
  documented but never guaranteed. The new `AUTO_DATE_FIELD` constant is
  exported at the crate root as the single source of truth for the key
  name. The context compiler (`compile_context` and friends) reads no
  clock and is unaffected — the auto-stamp lives exclusively on the
  `remember` write path.

### Changed

- **Breaking (observable shape, not a compile break): `metadata` is no
  longer `None`/`null` for a fact stored with no caller metadata.** Because
  of the `_veles_date` auto-stamp above, `recall`/`recall_where`/
  `recall_fused` now return `metadata: {"_veles_date": <today>}` instead of
  `metadata: None`/`null` for such a fact, on every binding (MCP JSON-RPC,
  Python, Node, WASM). Callers that previously branched on "metadata is
  `None`" to mean "nothing was ever stored" should check for the
  caller-specific key(s) they care about instead.

## [0.10.1] — 2026-07-21

### Fixed

- The `compile_context` prompt-cache prefix could churn when only the query
  changed: `selection_order` (`src/context/budget.rs`) used lexical
  relevance to the query as a packing tie-break for every fragment,
  including `cache: true` ones, so when a budget was too tight to fit two
  same-priority cache-marked fragments, a query change alone could flip
  which one won, silently changing the Cache section's bytes and defeating
  provider prompt-caching on exactly the turn a new question was asked. A
  cache-marked fragment's rank now never consults relevance: it always
  outranks a non-cache fragment at the same criticality/priority (a fixed,
  query-independent tier), and two cache-marked fragments tied on priority
  fall straight to `seq`. **Trade-off, assumed:** cache stability over
  relevance, for cache-marked fragments only — a more-relevant non-cache
  fragment can now lose a tight-budget race it would have won before this
  fix against a same-tier cache fragment. Non-cache fragments are
  unaffected. (issue #1455)

## [0.10.0] — 2026-07-20

### Added

- **Binding parity for the compiler's read tools (V2d-2/A4).**
  `MemoryService::explain_compilation` is now a library method (extracted
  from the MCP-only implementation, behavior byte-identical — the MCP tool
  delegates to it), exposed as `explainCompilation` on Node and
  `explain_compilation` on Python; `contextSavings` lands on Node; the WASM
  binding (and the TypeScript SDK wrapping it) gains `retrieveContextSource`
  over its in-memory, per-session store.
- **`velesdb-memory --version` / `-V`.** The MCP server binary now
  short-circuits the version flags before opening the store — a sanity
  check for a fresh install that previously had no CLI surface at all.
- **Path-referenced context fragments.** A `compile_context`/
  `explain_compilation` fragment may set `path` (an absolute filesystem
  path) instead of inline `content` to ingest a file by reference — exactly
  one of `path`, `content`, or `media` per fragment. Opt-in via
  `VELESDB_MEMORY_INGEST_ROOTS` (a `PATH`-list of allowlisted directories,
  parsed fail-fast at startup); the resolved file must be a plain UTF-8
  text file under 1 MiB, and the resolved content flows through the same
  pipeline as an inline fragment (dedup, classification, budget packing,
  `ctx://source/` handles).
- **`compile_transcript` MCP tool.** A one-call shortcut over
  `compile_context` for a raw agent-session transcript: deterministically
  segments it into turns (plain marker-based —
  `System:`/`User:`/`Human:`/`Assistant:`/`AI:`/`Tool:`/`### User`/
  `### Assistant` — or JSONL, one line per turn) and, within each plain
  turn, into fenced-code/log-run/body sub-segments (fenced code stays
  atomic; runs of 8+ log-like lines collapse the same way
  `abstract.log_dedup` would), then compiles the result exactly like
  `compile_context`. Accepts `transcript` (inline) or `path` (reusing the
  ingest allowlist, capped at a wider 8 MiB since the transcript is
  segmented into sub-1-MiB pieces immediately after being read). Returns
  the compiled context plus a `segmentation` audit report (detected
  format, one entry per segment with turn/role/kind/byte range/
  `fragment_id`, and how many segments normalization merged).
  **Node/Python bindings: follow-up.** `compile_transcript` is MCP-only in
  this release — neither `@wiscale/velesdb-memory-node` nor the Python
  `MemoryService` binding exposes a one-call convenience method yet; Rust
  and Node/Python callers compose `context::segment_transcript` +
  `compile_context` themselves in the meantime.

## [0.9.2] — 2026-07-20

### Added

- **Agentic quick wins for the MCP surface.** `get_info().instructions` now
  covers all three tool families (memory, context compiler, working-context
  resumption) instead of just memory. New `list_working_contexts` tool
  (per-project index, updated on every `save_working_context`) so an agent
  can discover resumable sessions instead of guessing a session id;
  `load_working_context`'s response gains `found` (explicit hit/miss) and
  `other_sessions` (surfaced on a miss, to recover from a session-id typo) —
  wire-additive, the existing `working` field is unchanged. `compile_context`
  gains `warnings[]` (a mechanical shortlist of externalized fragments
  relevant enough to the query to double-check) and `policy.slim_response`
  (empties `sections`/`decisions` from the response once auditing is done).
  New `suggest_budget` tool: a starting `token_budget` for a named model,
  from a static, committed model→window table (never a network call).

### Fixed

- **Memory-tool id strings now tolerate surrounding whitespace.** Follow-up
  to issue #1468/#1471: some MCP harnesses (Claude Code included) coerce any
  all-digit scalar back into a JSON number even when the client sends a
  string, which defeats the `id_str` string-id workaround and reintroduces
  precision loss above 2^53. A caller working around this by padding the id
  with whitespace (e.g. `" 12732540571541475285"`) was rejected by the
  string-or-number id parser used by `relate`/`forget`/`feedback` (and
  `Link.target`) with "expected a u64 number or a decimal u64 string" — the
  id string is now trimmed before parsing. The `+`-prefixed workaround
  (`"+12732540571541475285"`, already accepted since `u64::from_str` allows a
  leading `+`) keeps working unchanged.

- **`recall_where`'s type-strict comparisons are now documented (issue
  #1473).** Behavior is unchanged (no runtime coercion added): a numeric
  filter value never matched a string-stored metadata value, and vice
  versa, silently returning an empty set. The tool description and the
  velesdb-memory skill now say so explicitly and recommend storing
  comparable values (dates, counters) numerically.

- **Memory-tool ids now survive float-lossy JSON clients (issue #1468).**
  `remember`, `recall`/`recall_where`/`recall_fused`, `relate`, `forget`,
  `feedback`, `remember_extracted`, and `why` return `u64` ids as plain JSON
  numbers, which a client whose JSON layer round-trips numbers through an
  IEEE-754 `f64` (JS `number`, Claude Code included) silently rounds once the
  id exceeds 2^53 — the rounded id is then rejected by `relate`/`forget`/
  `feedback` with "memory does not exist", reported from real dogfooding.
  Every MCP response now also carries a decimal-string twin of each id
  (`id_str` on `remember`/`recall*`/`forget`/`feedback`/`why`'s nodes,
  `edge_id_str` on `relate`, `ids_str` on `remember_extracted`,
  `from_str`/`to_str` on `why`'s edges) — purely additive, the numeric field
  is unchanged so 0.9.x callers are unaffected. `relate`'s `from`/`to`,
  `forget`/`feedback`'s `id`, and `remember`'s `links[].target` also accept
  that decimal-string form on input (in addition to a plain number), with the
  advertised tool schemas updated to match, so a client can safely resubmit
  an `id_str` it received. **Wire-only, no Rust API change**: the string
  twins live entirely in the MCP DTO layer (`mcp::dto`); the public domain
  types (`Recollection`, `MemoryNode`, `MemoryEdge`, `Explanation`) are
  unchanged, so library consumers of the crate (bindings, crates.io users)
  see no breakage — the only `model` change is that `Link::target`
  *deserialization* additionally tolerates a decimal string, which is
  strictly widening. (#1468)

## [0.9.1] — 2026-07-19

### Security

- **Metadata is now size-capped.** Caller-supplied `metadata` on
  `remember`/`remember_with_ttl` and per-fragment metadata in the context
  compiler were unbounded — only fact/fragment content was capped — letting
  an arbitrarily large JSON blob be persisted as a DoS vector. Added
  `MAX_METADATA_BYTES` (64 KiB) and a typed `MemoryError::MetadataTooLarge`,
  enforced centrally so every adapter (MCP, Python, Node, WASM) picks it up
  through the existing error mapping with no adapter-side changes. (#1458)
- **Working context integrity.** `save_working_context` had no size guard,
  unlike every other stored fact (now capped at the same 1 MiB
  `MAX_FACT_BYTES` ceiling), and `load_working_context` skipped the
  reserved-marker check every other bridge-stored slot uses — a slot
  squatted by an unrelated or forged fact would be deserialized and served
  back as a working context. `load_working_context` now requires the
  `_veles_ctx_working` marker and returns `None` (not an error) for
  anything else. (#1458)

### Fixed

- **A permanent `ctx://source/` handle can no longer expire silently.**
  `store_context_sources()` unconditionally skipped an already-occupied
  slot, so a source first written under a TTL was never promoted when a
  later compile asked for permanent storage. Added a never-downgrade
  upgrade rule: permanent always wins over an existing TTL, a TTL never
  downgrades an existing permanent slot, and a TTL-to-TTL request only
  extends. (#1454)
- **Two byte-identical screenshots of the same target no longer both drop
  from compiled context.** Media dedup anchored on the first occurrence
  while screenshot supersession keeps only the last, so with two identical
  copies both were dropped instead of one surviving. Dedup now re-anchors
  onto the freshest non-superseded occurrence in the chain. (#1453)

### Added

- **Python**: `MemoryService.feedback` is now exposed, closing the RL
  feedback loop from the Python binding (previously MCP/Rust/Node only).
  (#1452)

### Documentation

- Per-surface parity for the context compiler is now stated honestly (MCP
  and Rust: full; Node: everything except `context_savings` and
  `explain_compilation`; Python: merged on `develop` but not yet in the
  published wheel; WASM: `compileContext` only). Fixed
  `retrieve_context_source`'s documented Python return type (`str` ->
  `dict`), harmonized the estimator over-count margins across docs to the
  numbers the `exact_estimator` harness actually produces, and clarified
  that images are never resized (oversized media is externalized behind a
  `ctx://source/<hash>` handle instead). (#1459)
- Documented a known limitation: the compiled-context cache prefix is
  byte-stable only while the compile `query` stays the same — under a tight
  budget, a query change can reorder competing cache-marked fragments
  (issue #1455). (#1456)
- Regenerated the billed A/B campaign on a new 19-turn vibe-coding
  scenario (cli runner, claude-sonnet-5, 5 runs/turn/arm, raw logs
  committed under `examples/real-session-benchmark/results/`): with
  screenshots, 10.9% billed dollars saved at unchanged answer adequacy
  (raw 22.8/23 vs compiled 23.0/23); without screenshots, 2.5% — the
  delta is the measured value of the media supersession/dedup mechanisms.
  The realistic metadata ceiling was also validated against the new 64 KiB
  cap (largest realistic fragment: 7% of the cap). (#1462)

### Changed

- CI now runs on `examples/**` changes; a test guards the generated Node
  `index.d.ts` against stale hand edits; four previously-unpinned
  context-compiler behaviors are now covered by regression tests. (#1456)

## [0.9.0] — 2026-07-18

### Added

- **Media source storage & screenshot supersession (complete as of PR3: MCP schemas, Node retrieve, WASM compile, TS types of
  US-009 in EPIC-P-071)** — the memory bridge now persists a media
  fragment's base64 payload alongside its caption when storing a compiled
  source (reserved key `_veles_ctx_source_media`, embedded with a
  deterministic bytes-hash-derived placeholder vector rather than the text
  embedder — `retrieve_context_source` resolves media sources by
  content-addressed hash only, never by vector search). A media fragment's
  handle — and its storage slot, still under the same salted system-fact
  namespace — is keyed on the **raw decoded bytes' hash** (the identity
  PR1's dedup already uses), never the caption text: two different images
  always get two different, independently resolving handles even with
  identical (typically blank) captions, while byte-identical images share
  one handle and resolve the same stored bytes with the kept instance's
  caption. Storage note: each distinct media source fact carries its full
  base64 payload — up to 4 MiB (`limits::MAX_MEDIA_BYTES`), above the 1 MiB
  `MAX_FACT_BYTES` ceiling which only guards MCP `remember`/`extract` text
  input — bounded per request by `MAX_MEDIA_BYTES`/`MAX_TOTAL_MEDIA_BYTES`
  and by `policy.source_ttl_seconds` over time. PR1's provisional
  `drop.media_unavailable` verdict is gone: a media fragment that cannot fit
  the budget now externalizes exactly like text (`budget.externalize`, a
  resolvable `ctx://source` handle), and a duplicate media fragment whose
  twin also failed to pack recovers through its own handle too.
  `MemoryService::retrieve_context_source` returns the new `ContextSource {
  content, media? }` shape (`media` is `#[serde(default)]`, so every
  pre-PR2 text-only source round-trips unchanged); the MCP
  `retrieve_context_source` tool result gained the same optional `media`
  field, and the Python `retrieve_context_source` binding now returns a
  dict instead of a bare string.
  **Screenshot supersession**: fragments sharing `media` + `kind:
  "screenshot"` + the same `metadata.target` value are a succession
  series — only the LAST one (input order, no clock) stays inline
  (`Preserve`, budget permitting); every earlier one is proactively
  reclassified `retrieve.screenshot_superseded` and externalized behind a
  resolvable handle, regardless of budget, with an explicit reason. A
  screenshot with no `metadata.target` is never superseded (no target is no
  evidence of succession). Opt out per request via
  `policy.disabled_rules: ["retrieve.screenshot_superseded"]`. Byte-compat:
  a request with no media is unaffected.
- **Media fragments — foundational primitive (PR1 of 3 for US-009 in
  EPIC-P-071; wired end-to-end by the entry above)** —
  `ContextFragment.media: Option<MediaRef>` lets a fragment carry an inline
  base64-encoded image (`mime` + `bytes_b64`) alongside its text/caption
  `content`. A media fragment packs as one atomic, unsplittable piece (never
  chunked mid-image), is deduplicated on its *raw decoded bytes* (never the
  caption text, and never near-duplicated), and its token cost comes from a
  new dependency-free `ImageTokenEstimator` (PNG/JPEG header dimensions,
  `ceil(width * height / 750)`; unsupported mimes or unreadable headers fall
  back to a safe text-based over-count). Capped at 4 MiB of base64
  (`limits::MAX_MEDIA_BYTES`), separate from the existing per-fragment text
  cap; malformed base64 is rejected at validation time. Wire-compatible:
  `media` is `#[serde(default)]`, so every existing request still
  deserializes unchanged.
- **Usage-driven importance blend in `context_memories`** —
  `CompilePolicy.importance` (`{confidence: 0.2, recency: 0.1,
  recency_field: null}`, serde-defaulted so 0.8.0 requests stay
  wire-compatible) folds the RL confidence `feedback` trains and a
  batch-relative recency term into the fused ranking of pulled memories:
  `fused_norm + w_c·(confidence−0.5)·2 + w_r·recency_norm`. Applies only to
  the similarity-selected pool (confidence is not relevance — an adversarial
  test pins that an over-reinforced off-topic fact never enters), reads no
  clock (recency is min-max normalised within the batch; an absent key or a
  degenerate batch contributes 0), composes with the
  `compile_context_reranked` seam, and ventilates all four signals in each
  decision's `reason` (`vector …, graph …, confidence …, recency …`). Both
  weights at 0 reproduce the 0.8.0 output byte for byte (golden-pinned).
  **Behavioral change**: with the default policy the blend is active
  (`confidence: 0.2`), so RL-reinforced memories now rank higher out of the
  box after an upgrade; set the importance weights to 0 to restore the exact
  0.8.0 ordering (byte-identical, golden-tested). Recommended weight range
  is `[0, 1]`; out-of-range values are accepted verbatim, never clamped
  (documented and regression-tested). [EPIC-P-071/US-002]
- **Node** (`@wiscale/velesdb-memory-node`): `feedback(id, success)` binding
  (resolves to the fact's new learned confidence), and a committed RL×graph
  synergy case in the `tri_engine_rescue` benchmark: a fact reinforced by
  `feedback` and reachable only through the typed-edge walk out-ranks a
  merely-similar fact once `policy.importance` is active — reproducible
  across runs. [EPIC-P-071/US-002]
- **Benchmark**: `examples/context_savings`, reproducible (75–82 % estimated
  token savings on the committed corpus in ~2 ms; figures are local
  estimates, not billed tokens — cross-checked against a real cl100k
  tokenizer by the committed `real_measures/` scripts).
- **MCP**: two working-context tools on the one existing server —
  `save_working_context` / `load_working_context` (pure delegation to the
  memory bridge), so an agent can persist its distilled session state and a
  later session can resume from it; the committed `mcp_e2e.py` harness
  proves the round-trip **across two separate server processes** on one
  store. [EPIC-P-071/US-003]
- **Node** (`@wiscale/velesdb-memory-node`): `saveWorkingContext` /
  `loadWorkingContext` — same wire shape, ids as decimal strings in both
  directions (u64::MAX-safe), `null` when nothing was saved; the spec suite
  proves the cross-process round-trip via a child-process save.
  [EPIC-P-071/US-003]
- **`velesdb-memory`**: `CompilePolicy.normalize_log_timestamps` (default
  `false`, serde-defaulted so existing requests stay wire-compatible) — an
  opt-in, deterministic mask of `kind: "log"` fragments' volatile prefixes
  (ISO/syslog timestamps, bracketed hex/pid counters, fixed patterns only)
  applied before `abstract.log_dedup` groups repeated lines, so lines
  identical modulo timestamp now collapse; the emitted line is still the
  first occurrence's exact bytes, and the decision `reason` says so when
  normalization actually changed the grouping. Off by default: byte-exact
  grouping is unchanged for existing callers (pinned by a golden test).
  [EPIC-P-071/US-006]
- **Proof harness**: `examples/context_savings/real_measures/cache_prefix.mjs`
  measures the `cache: true` section's byte-stable-prefix percentage across
  10 consecutive compiles with changing volatile content (100 % stable
  prefix on all 9 consecutive turn pairs, reproducible) and frames the
  naive full-input-rate cost of not caching it against an injected,
  never-hardcoded `policy.pricing` table. [EPIC-P-071/US-008]
- **Proof harness**: `examples/node-llm-middleware/` — a minimal
  middleware wrapper measuring `compile_context` savings offline (real
  cl100k via `gpt-tokenizer`, always) and, opt-in
  (`RUN_BILLED_MEASURE=1` + an API key never asked for by the harness), the
  provider's own billed `usage` on a real minimal-cost call.
  [EPIC-P-071/US-007]
- **MCP**: `CompilePolicy.ids_as_strings` (default `false`) — opts the
  `compile_context` / `explain_compilation` response into decimal-string ids
  (`fragment_id`, `content_hash`, `memory_id`, `fragment_ids`), reusing the
  same tree walk the Node/WASM bindings already apply, for raw MCP clients
  without u64-safe JSON number parsing. `fragments[].id` on input now also
  accepts either a JSON number or a decimal string, and the advertised tool
  schemas type every such field `["integer", "string"]` so schema-validating
  clients accept the opt-in form. [EPIC-P-071]
- **MCP**: `explain_compilation` gains an optional `fragment_index` (0-based
  position in `request.fragments`), so byte-identical fragments — which
  share a content-addressed `fragment_id` — can be disambiguated instead of
  always resolving to the deduplication survivor's decision. Default
  behavior (no `fragment_index`) is unchanged. [EPIC-P-071]
- **Benchmark**: `examples/real-session-benchmark/` — realistic agentic
  sessions (screenshots with US-009 dedup/supersession, CI logs for
  `normalize_log_timestamps`, re-injected docs, re-read code files) run A/B:
  raw ("vraie vie", everything resent every turn) vs compiled
  (`compileContext`; the compiled arm is billed for the `ctx://source/`
  handles it sends). OFFLINE (default; real cl100k tokenizer + the API's own
  pixels/750 image-token formula; every variant reproduced twice,
  byte-identical) measures, on the committed corpora: **17.2%** saved on the
  base 14-turn session in lossless mode (pure redundancy elimination, zero
  unique information removed — externalized: 0), **20.3%** in
  window-enforcement mode (budget 8000; the extra ~3 points explicitly
  attributed to `budget.externalize` of unique content, not redundancy),
  **30.9%** lossless / **55.1%** windowed on the 36-turn long-session
  variant (with per-arm context-growth curves and labeled projected headroom
  to a configurable compaction threshold: raw ~234 tokens/turn vs compiled
  ~35/turn), and **18.4%** on the memory-enabled variant (docs stored once
  via `remember`/`relate`, pulled back per turn via the default
  `memory_scope` — the product's intended pattern, untuned k=5). ONLINE
  (opt-in, `RUN_BILLED_MEASURE=1` + `CONFIRM_SPEND=1`) bills the same
  session for real on `claude-sonnet-5` — reading the provider's own
  `usage.input_tokens` with cache fields reported separately — AND grades
  real generated answers in both arms against committed per-turn fact
  checklists (deterministic substring grader): token savings and answer
  adequacy are reported side by side, so a saving that costs answers is a
  reported failure. Runners: native `fetch` (`ANTHROPIC_API_KEY`) or the
  Claude Code CLI's headless mode (`BENCH_RUNNER=cli`, no key — the user's
  own authenticated account; wire shapes verified by a real calibration
  call). [EPIC-P-071]
- **CI gate — ground-truth facts survive compilation** (EPIC-P-071/A1):
  `examples/real-session-benchmark/test/facts-survive.test.mjs` turns the
  benchmark's per-turn fact checklists (`corpus/questions.mjs`) into an
  executable non-regression check: for every turn of the base session, in
  BOTH the lossless and the window-8000 compiled arms, every ground-truth
  fact must be present in what that arm would actually send to the model —
  inline, or PROVEN recoverable by really resolving its `ctx://source/`
  handle via `retrieveContextSource` (never assumed from a listed handle).
  Runs offline, no network, in CI's `Node Binding Tests` job (reuses the
  napi addon already built there). [EPIC-P-071]

### Changed

- **`forget` now reports whether the id actually existed** on every surface
  (Rust bridge → `bool`, MCP `{found}`, Node/WASM/TS `boolean`,
  Python `bool`): deleting an unknown id used to read as success, so an
  agent could not tell a real deletion from a typo'd or stale id. Wire-compatible
  everywhere (the MCP result gains an additive `found` field); the Node
  typings and the TS SDK's `forget` widen `Promise<void>` → `Promise<boolean>`
  — only a caller with an explicit `: Promise<void>`/`: void` annotation on
  the result needs a touch.
  [EPIC-P-071/US-004]

### Fixed

- **MCP server hardened against a leaked client process (#1448)**. The
  server itself was already healthy (it exits cleanly on stdin EOF), but a
  client that leaks its child process — observed in practice with a
  headless `claude -p` run — never closes stdin, so the server correctly
  kept serving forever and held the store's single-writer lock, making every
  later session fail with an opaque `Storage (DatabaseLocked)` / "Failed to
  connect". Two defensive fixes: (1) the server now detects a dead parent
  (`std::os::unix::process::parent_id()` polled every ~2s, Unix-only, no new
  dependency) and self-exits, releasing the lock, even when stdin is
  artificially held open; (2) a `DatabaseLocked` at startup now retries
  briefly (3 × 500ms, covering a normal close/reopen handover) and, if the
  store is still locked, prints an actionable message on stderr naming the
  fix (`pkill velesdb-memory` or set `VELESDB_MEMORY_PATH` elsewhere)
  instead of a bare error dump — and exits non-zero so client health-checks
  can detect the failure. Net effect: one leaked client can no longer brick
  every later session, and when a store really is locked, the user is told
  what to do about it.

## [0.8.0] — 2026-07-17

Retroactive cut — this release shipped without its own section here (its
full detail lives in the workspace-root CHANGELOG under "EPIC-P-070").

### Added

- **The deterministic context compiler** (`context` feature, on by default):
  `compile_context` / `retrieve_context_source` / `explain_compilation` /
  `context_savings` over MCP, plus the memory bridge (`memory_scope`
  tri-engine pull, content-addressed recoverable sources, compilation
  events) and `save_working_context`/`load_working_context` on the bridge.
  No LLM, no network, no clock: same request ⇒ byte-identical output.
- Node binding `@wiscale/velesdb-memory-node` 0.8.0 (`compileContext`),
  bundling the `velesdb-context-optimizer` agent skill.

## [0.7.0] — 2026-07-15

Retroactive cut — versions realigned with the workspace release train; no
crate-level feature change beyond dependency refreshes.

## [0.6.0] - 2026-07-06

### Changed

- Richer MCP tool descriptions and parameter docs for `relate` and `forget`
  (when to use them, directionality, examples, durability) — improves the
  schema quality MCP clients and directories surface.

## [0.5.0] - 2026-07-06

### Added

- **`format_dated_context` / `DatedContext` (new `dated_context` module)** —
  formats recalled facts into a chronological, "now"-anchored timeline for dated
  recall; the primitive behind `recall_fused`'s `date_field` (MCP/Python) and
  `recallFusedDated` (Node/WASM/TypeScript SDK). (#1315, #1316)
- **Node binding `recallFusedDated`** — fused recall returning the dated timeline
  plus a `now` anchor in a single call. (#1316)

## [0.4.0] - 2026-07-03

### Added

- **Fused vector+graph recall (`recall_fused` / `recall_fused_reranked`)**:
  vector recall combined with the graph reach `why()` walks, re-ranked with
  the entity-idf weighting validated on HotpotQA/TimeQA/LoCoMo. Exposed on
  the Node binding as `recallFused` (with `{hops, graphBoost, pool}` options,
  all DoS-clamped). Optional second-stage re-ranking via a bring-your-own
  `Reranker`.
- **Every recall path now includes the fact's caller-supplied metadata
  (`Recollection.metadata`)** — `recall`, `recall_where`, and `recall_fused`
  alike — enabling dated/chronological recall recipes (see
  `docs/guides/TEMPORAL_MEMORY.md`). Reserved system keys are never exposed.
- **Pluggable storage backend (`MemoryStore` trait)**: the wedge
  orchestration is now generic over its storage, with the native file-backed
  engine as the default `NativeStore` (existing callers see no change) and
  `velesdb-wasm` providing an in-memory backend so the full wedge runs in
  the browser. `persistence` becomes an optional, default-on feature.
- New `MemoryError::RollbackFailed` variant: a `remember` whose edge write
  failed after the fact was stored AND whose compensating delete also failed
  now reports both errors instead of silently keeping the fact.

### Fixed

- `recall_fused`'s metadata `filter` is enforced on graph-reached facts, not
  just the vector seed — a fact outside the caller's scope (e.g. another
  tenant) can no longer leak in through a graph connection.
- Score normalisation no longer sign-inverts a negative (in-range Cosine)
  vector score into an unbounded magnitude that dwarfed the whole ranking.
- The fused pool depth is DoS-clamped at the crate level (the default
  `k × 8` was previously unbounded), and metadata lookups across
  `recall`/`recall_fused` are batched into single storage round trips.
- An empty-but-present filter (`{}` at a JS boundary) now behaves exactly
  like no filter: entity hubs stay excluded from `recall`, `why`, and
  `recall_fused`; `recall_where` with no predicates routes through `recall`.
- `remember` validates all link input (targets AND relation labels) before
  any write, and rolls back a freshly-created fact if an edge write fails —
  a failed call can no longer overwrite a pre-existing fact's metadata or
  arm a TTL on a permanent memory.

## [0.3.1] - 2026-06-30

### Security

- **Upgraded `rmcp` 1.8.0 → 2.0.0**, which patches three advisories: OAuth token
  spoofing, SSRF via crafted MCP URLs, and a session-id leak in error responses.
  No code changes were needed — the MCP server/macros API stayed compatible.

### Fixed

- **`truncate()` UTF-8 panic** (extract error previews): the budget is now checked
  *before* appending a word, dropping the post-hoc `String::truncate` that could
  panic when the 120-byte limit fell mid-multibyte-character.
- **Dead code in `validate_relation`**: removed the redundant `is_ascii()` guard
  (`char::is_ascii_control()` is already `false` for non-ASCII code points).

## [0.3.0] - 2026-06-30

### Added

- **Durable TTL on `remember`.** Facts can now expire. `remember` (MCP tool) and
  `MemoryService::remember_with_ttl` take an optional `ttl_seconds`; the expiry is
  persisted with the fact (`_veles_expires_at`), so it survives a restart, and
  expired facts stop being recalled. Metadata and a TTL combine. Set a server-wide
  default with `VELESDB_MEMORY_DEFAULT_TTL` (seconds); `0` means permanent. The
  Node binding's `remember` gains the matching `ttlSeconds` argument.

### Fixed

- **Cleaner MCP tool schemas.** Stripped `schemars`' non-standard integer `format`
  keywords (`uint64`/`uint`) from the generated tool schemas, so strict MCP clients
  no longer log `unknown format "uint64" ignored` for every id field.

## [0.2.0] - 2026-06-29

Benchmark milestone: the tri-engine is no longer just *wired* — each leg is
*measured* to beat pure-vector retrieval on its specialty, generation-free, on
public/real data, and the engines are shown to compound.

### Added
- **Generation-free retrieval benchmarks** isolating each engine's contribution,
  reproducible from bundled examples (`examples/{multihop,timeqa,colfilter,triengine}`):
  - **Graph (`why()` BFS) — multi-hop supporting-fact recall.** On **HotpotQA**
    (3 000 dev, distractor) fused vector+graph lifts supporting-fact recall
    **+3.3pp** overall and **+5.6pp** on retrieving *both* bridge facts, with an
    idf-weighted bridge that suppresses the flooding a naive boost causes. The
    win **replicates on a second independent dataset, 2WikiMultiHopQA**,
    concentrated on the genuinely multi-hop question types.
  - **ColumnStore (`recall_where` numeric range) — time-scoped recall.** On real
    **TimeQA** Wikipedia bios, the year-range predicate lifts gold-sentence recall
    **+9.7pp** (+18.6pp on a controlled synthetic pilot) where cosine alone cannot
    disambiguate candidates that differ only by a number.
  - **Tri-engine compounding capstone** (`examples/triengine`): on a task that is
    multi-hop *and* time-scoped at once, Graph and ColumnStore together lift recall
    more than the sum of their individual gains — the engines stack.
- **LoCoMo harness** (`examples/locomo/`) extended into a tuning/diagnostic
  workbench: retrieval-only and explanation modes, per-category diagnostics, BM25
  baseline, idf-weighted graph fusion, date-context/date-routing and a temporal
  scaffold, an optional Claude judge/generator, and a configurable evidence budget.
- Positioning and benchmark write-ups (`POSITIONING.md`, `BENCHMARK.md`) grounding
  every claim in a reproducible measurement, with each engine's honest limit
  disclosed.

### Notes
- No public API change — this release adds benchmarks, examples and documentation
  around the existing `MemoryService` / MCP surface introduced in 0.1.0.

## [0.1.0] - Unreleased

First release of the local-first MCP memory server for AI agents.

### Added
- MCP tools over stdio mapping onto VelesDB's in-core Agent Memory SDK:
  `remember`, `recall`, `recall_where` (fused vector + ColumnStore range/filter
  recall), `relate`, `forget`, `why` (vector recall + multi-hop graph traversal —
  the connected-subgraph differentiator), and `remember_extracted` (auto text →
  fact↔topic graph via an `Extractor`).
- The same high-level `MemoryService` is consumed beyond the MCP server by the
  Python binding (`velesdb-python`) and the Node.js binding (`velesdb-node` /
  `@wiscale/velesdb-memory-node`); the library is feature-gated (`default-features
  = false` drops the rmcp/tokio MCP stack) so bindings link a lean core.
- `recall_where` activates a secondary bitmap-prefilter index on first use, so
  filtered recall stays flat as the collection grows (instead of an O(n) scan).
- Pluggable embeddings: a deterministic, offline `HashEmbedder` by default and an
  optional on-device `OllamaEmbedder` (`--features ollama`).
- Structured metadata (ColumnStore facet) with exact-match filtering on `recall`
  and `why`.
- Input guards (max fact size, capped recall limit and hop depth) and clean
  MCP error-code mapping: client-input errors map to `invalid_params`, faults to
  `internal_error`. `relate` validates both endpoints exist up front, so an
  unknown id is reported as `invalid_params` (not an internal fault) and the
  graph never gains an edge dangling off an unstored memory.
- License boundary by construction: memory semantics only, never raw database
  capabilities.

[0.3.1]: https://github.com/cyberlife-coder/VelesDB/releases/tag/velesdb-memory-v0.3.1
[0.3.0]: https://github.com/cyberlife-coder/VelesDB/releases/tag/velesdb-memory-v0.3.0
[0.2.0]: https://github.com/cyberlife-coder/VelesDB/releases/tag/velesdb-memory-v0.2.0
[0.1.0]: https://github.com/cyberlife-coder/VelesDB/releases/tag/velesdb-memory-v0.1.0
