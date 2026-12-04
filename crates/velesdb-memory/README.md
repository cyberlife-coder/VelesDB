# velesdb-memory

> The explainable, local-first memory engine for AI agents, as a single MCP server.

[![crates.io](https://img.shields.io/crates/v/velesdb-memory?logo=rust&label=crates.io)](https://crates.io/crates/velesdb-memory)
[![docs.rs](https://img.shields.io/docsrs/velesdb-memory?logo=docsdotrs&label=docs.rs)](https://docs.rs/velesdb-memory)
[![npm](https://img.shields.io/npm/v/%40wiscale%2Fvelesdb-memory-node?logo=npm&label=npm)](https://www.npmjs.com/package/@wiscale/velesdb-memory-node)
[![PyPI](https://img.shields.io/pypi/v/velesdb?logo=pypi&logoColor=white&label=PyPI)](https://pypi.org/project/velesdb/)
[![MCP registry](https://img.shields.io/badge/MCP_registry-io.github.cyberlife--coder%2Fvelesdb--memory-1f6feb?logo=modelcontextprotocol&logoColor=white)](https://registry.modelcontextprotocol.io)
[![MCP Toplist](https://mcptoplist.com/badge/io.github.cyberlife-coder%2Fvelesdb-memory.svg)](https://mcptoplist.com/server/io.github.cyberlife-coder%2Fvelesdb-memory)
[![License](https://img.shields.io/badge/license-VelesDB_Core_1.0_(source--available)-e8702a)](https://github.com/cyberlife-coder/VelesDB/blob/main/LICENSE)

> **Portability**: ✅ the server and all of its tools work in any MCP client
> over stdio · ⚙️ sharing one store between several clients at once requires
> the HTTP transport (`--features http`) · ⚠️ the `.mcpb` bundles are a
> one-click packaging format (Claude Desktop and registry-aware clients), not
> a transport, and are built stdio-only · ⚠️ the automatic
> [agent hooks](../../integrations/agent-hooks/README.md) are harness-specific,
> and tool-result replacement (`updatedToolOutput`) is Claude Code only.

## Objective

A coding agent forgets everything between sessions, and a vector store only
gives it back text that *looks like* the question. Neither can answer "why did
we do this?", because the answer is usually a fact that shares no words with
the question — the ticket behind the decision, the incident behind the
constant.

velesdb-memory gives an agent durable memory that never leaves the machine: it
remembers facts, recalls them semantically, **connects** them with typed links,
and walks those links to return the evidence trail behind an answer. It also
ships a deterministic context compiler that shrinks an agent's prompt under a
hard token budget with no model call at all.

## What you actually gain

Two problems cost you real money and real quality every day, and this fixes both.

**Your agent forgets.** Close the session, and everything it learned about your
codebase is gone. Tomorrow you explain it again. velesdb-memory keeps those
facts on your disk and hands them back at the start of the next session.

**Every turn re-sends the whole conversation.** That is what you are billed for,
and a context stuffed with repeated logs is also a context where the model pays
less attention to what matters. The compiler shrinks that payload before it is
sent — deterministically, with no AI call of its own.

| What improves | Measured | How it was measured |
|---|---|---|
| Context sent to the model | **82.5 % smaller** on a 12-turn coding session (80–87 % per turn as it grows) | [committed corpus, `o200k_base` tokenizer](examples/context_savings) — recompiled twice per run, byte-identical |
| Your actual bill | **10.9 % to 21.9 %** saved on the same session, A/B, real billing | [billed campaign](../../examples/real-session-benchmark#billed-campaign-results-2026-07-19-cli-runner-claude-sonnet-5) |
| Cost of storing a memory | **zero AI calls** — nothing is sent anywhere | the write path never calls a model |
| A 55 KB build log entering context | **767 characters**, error and file:line kept | the [`PostToolUse` hook](../../integrations/agent-hooks/README.md) |

The honest part: those percentages come from *our* corpus on *our* sessions.
The spread is published as prominently as the best figure, and every number
above is pinned to its source by a [contract the CI
enforces](../../docs/reference/promise-contract.json) — if a figure drifts from
what the code produces, the build goes red.

## How it works, in four steps

Nothing here needs an AI provider. Everything runs on your machine.

**1. It stores facts, not transcripts.** You (or your agent) call `remember`
with one fact: *"the API port is 6333 because 3000 collided with the web UI"*.
It is written to a local file store. No model call, no network.

**2. It finds them by meaning, not keywords.** `recall` matches on sense, so
asking about *"which port did we settle on"* finds that fact even though the
words differ. This uses a local embedding model of your choosing — and the
honest caveat is that until you pick one, the out-of-the-box default is a
deterministic offline embedder that matches **surface form, not meaning**
(great for zero-dependency demos, wrong for real recall). Picking a real
model is one env var, no rebuild: [two commands, below](#real-semantic-recall-in-5-minutes).

**3. It connects them, which is the part that matters.** Facts are linked to
the topics they mention. `why` starts from the best match and then *walks those
links*, so it returns the answer **plus the facts that explain it** — including
ones sharing no words with your question. A plain search cannot do that.

> Those links have to exist. If you only ever call `remember`, the graph stays
> flat and `why` behaves like a search. Point `remember_extracted` at a
> paragraph and it splits it into facts and wires the links for you.

**4. It compresses what is too big, at the right moment.** Five [agent
hooks](../../integrations/agent-hooks/README.md) fire automatically in Claude
Code: two remind it to save and reload its state around a session, one does the
same before a compaction, `PreToolUse` requires successful recall before an
opted-in repository edit, and `PostToolUse` is the one that *replaces* an
oversized `Bash` result with a schema-compatible compiled view — so the bulky
text never enters the conversation when Claude accepts the replacement.
Nothing is deleted: the complete original Bash output object is serialized as
JSON and its path is quoted in the replacement, so the agent can read the full
thing whenever the compiled view is not enough.

## Use cases

- A coding agent that must still know, three weeks later, *why* a timeout is
  set to 8 s — and can show the PR and the incident it came from.
- Regulated or air-gapped work where context cannot transit a third-party LLM
  API, and "show why it recalled that" has to be answerable.
- Long agent sessions that hit the context window: compile the prompt instead
  of summarizing and restarting.

## Prerequisites

| Requirement | Minimum version | Note |
|---|---|---|
| Rust | 1.90 | Only to install or build. The binary itself has no runtime dependency. |
| An MCP client | — | Claude Code, Claude Desktop, Codex CLI, Cursor, Cline, Zed, opencode, Windsurf, Devin CLI. |
| Ollama, **or any OpenAI-compatible server** | any | **Optional** — only for real semantic recall and for model-based extraction. Both backends are compiled into the default binary: enabling one is a runtime env-var switch (`VELESDB_MEMORY_EMBEDDER`), never a rebuild. The default embedder is offline and dependency-free. `openai` names a protocol, not a vendor: oMLX, llama.cpp, LM Studio, vLLM and hosted providers all speak it, and each is reached by URL rather than by a backend name of its own. See [MCP_SERVER_SETUP.md](../../docs/guides/MCP_SERVER_SETUP.md#embedding-backend). |
| Node.js | any LTS | **Optional** — only for the Claude Desktop stdio→HTTPS bridge. |

## Installation

The guided installer installs the binary, wires every detected harness
(single-client stdio, or the shared daemon when the store is locked) and adds
the skills and agent hooks:

```bash
# Linux · macOS
curl -fsSL https://raw.githubusercontent.com/cyberlife-coder/VelesDB/main/scripts/install-wizard.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/cyberlife-coder/VelesDB/main/scripts/install-wizard.ps1 | iex
```

It needs a `velesdb-memory` release that publishes the wizard (the release
workflow attaches it from now on). With a Rust toolchain, the binary alone:

```bash
cargo install velesdb-memory
```

No Rust toolchain? velesdb-memory is on the
[MCP registry](https://registry.modelcontextprotocol.io) as
`io.github.cyberlife-coder/velesdb-memory`, with prebuilt `.mcpb` bundles on
each [release](https://github.com/cyberlife-coder/VelesDB/releases). Full
options: [MCP server setup](../../docs/guides/MCP_SERVER_SETUP.md#install).

## First success in 60 seconds

Wire it into Claude Code:

```bash
claude mcp add velesdb-memory \
  --env VELESDB_MEMORY_PATH="$HOME/.velesdb-memory" \
  -- ~/.cargo/bin/velesdb-memory
```

Then ask your agent to store a decision and recall it. These are the MCP calls
it makes, and exactly what comes back:

```jsonc
remember { "fact": "we chose parking_lot to avoid lock poisoning",
           "metadata": { "project": "checkout" } }
→ { "id": 9876543210, "id_str": "9876543210" }

recall { "query": "locking strategy", "k": 5 }
→ { "memories": [ { "id": 9876543210, "id_str": "9876543210",
                    "score": 0.59,
                    "content": "we chose parking_lot to avoid lock poisoning",
                    "metadata": { "project": "checkout", "_veles_date": 20260725 } } ] }
```

A non-empty `memories` array means the server is wired and the store is
writable. (`_veles_date` is stamped automatically — see
[automatic dating](../../docs/reference/MCP_TOOLS.md#automatic-dating-_veles_date).)

Every other client — Cursor, Zed, Codex CLI, Claude Desktop, Windsurf, Devin
CLI — is one config block away in
[MCP server setup](../../docs/guides/MCP_SERVER_SETUP.md#configure-your-client-stdio).

## Real semantic recall in 5 minutes

The 60-second setup above runs the offline `hash` embedder: deterministic,
zero-dependency — and **lexical**, not semantic. Both semantic backends are
compiled into the binary you just installed, so upgrading is configuration,
not a rebuild. With [Ollama](https://ollama.com) installed, the recommended
model is `bge-m3` (multilingual, 1024-dim):

```bash
ollama pull bge-m3
claude mcp add velesdb-memory \
  --env VELESDB_MEMORY_PATH="$HOME/.velesdb-memory" \
  --env VELESDB_MEMORY_EMBEDDER=ollama \
  --env VELESDB_MEMORY_EMBEDDER_MODEL=bge-m3 \
  -- ~/.cargo/bin/velesdb-memory
```

No Ollama? Any OpenAI-compatible server (oMLX, llama.cpp, LM Studio, vLLM)
works with `VELESDB_MEMORY_EMBEDDER=openai` and a URL — the model still runs
on your machine, and memory still never leaves it. All options:
[embedding backend](../../docs/guides/MCP_SERVER_SETUP.md#embedding-backend).

Two things to know when switching:

- **Your agent can check.** The `memory_status` tool reports which embedder
  actually runs and whether recall is semantic — ask *"call memory_status"*
  and read `embedder.semantic`. The server also flags a degraded (hash) run
  in its instructions to every connecting client.
- **Your memories survive the switch.** The store records which model filled
  it; on a mismatch the server refuses to serve nonsense and names the
  migration command (`velesdb-memory migrate-embeddings`, dry-run first),
  which re-embeds every fact under its original id. Switching embedders
  never costs you your memories.

Recall quality is a separate dial: `VELESDB_MEMORY_SEARCH_QUALITY` (or
`[search] quality` in the config file) trades the vector search's latency for
recall — `fast`, `balanced`, `accurate`, `perfect`, `autotune`, `custom:<ef>`
or `adaptive:<min_ef>:<max_ef>`. Unset keeps the collection's own quality; a
value that is none of these stops the daemon at startup. See
[recall quality](../../docs/guides/MCP_SERVER_SETUP.md#recall-quality).

## See the wedge (offline, one command)

![velesdb-memory wow demo: a vector recall misses the 2-hop ticket; why() reaches it through the graph](https://raw.githubusercontent.com/cyberlife-coder/VelesDB/develop/crates/velesdb-memory/media/wow.gif)

```bash
cargo run -p velesdb-memory --example wow_offline
```

```text
recall("why we chose parking_lot")   [vector similarity only]
   0.47  we chose parking_lot to avoid lock poisoning after a panic
   0.18  PR #42 swaps the std Mutex for parking_lot
   └─ EPIC-317 is nowhere here — it shares no words with the question.

why("why we chose parking_lot")      [vector seed + graph traversal]
   hop 0  we chose parking_lot ...
   hop 1  PR #42 ...
   hop 2  EPIC-317: intermittent CI hang under load
   └─ the graph reached the very ticket the decision fixed.
```

A vector search ranks by resemblance, so it is blind to the ticket. `why()`
follows the typed links and reaches it. That gap is the product.

| Runnable demo | What it shows |
|---|---|
| [`why_across_sessions.py`](../../examples/agent_memory/why_across_sessions.py) | the reason survives a process restart — recall of the top 5 of 16 memories stays blind, `why()` reaches it |
| [`why_magic_constant.py`](../../examples/agent_memory/why_magic_constant.py) | *why* a magic constant has its value — a business reason sharing no words with the code |
| [`memory_builds_its_own_graph.py`](../../examples/agent_memory/memory_builds_its_own_graph.py) | paste raw prose → a local model auto-wires the graph (no `relate()`), `why()` walks it to the root cause |
| [`why_magic_constant.mjs`](../velesdb-node/examples/why_magic_constant.mjs) | the same engine and wedge in the Node binding |

> **Not a weak-embedder trick.** In each retrieval demo, recall stays blind to
> the reason **even under a real semantic embedder** (`ollama` / `all-minilm`),
> not just the offline `hash` default.

### The graph's contribution, isolated

`cargo run --release -p velesdb-memory --example bench_multihop` runs 24
`decision → PR → problem` chains with the same embedder throughout and only the
graph toggled. Each question (`"why did we adopt <tech>"`) has a 1-hop answer
(the decision, which shares words) and a 2-hop answer (the original problem,
which shares none):

| embedder | direct recall | multi-hop, vector-only | multi-hop, **vector + graph** |
|---|:-:|:-:|:-:|
| `hash` (deterministic) | 100% | 0% | **100%** |
| real model (Ollama `all-minilm`) | 100% | 33% | **100%** |

The **direct** control confirms the vector engine is healthy — it aces
look-alike retrieval. On **multi-hop**, a real semantic embedder still recovers
only a third of the answers; the graph recovers all of them, **+67 pp** with a
real model. Run that arm yourself:

```bash
cargo build --release -p velesdb-memory --features embedder-http && ollama pull all-minilm
VELESDB_MEMORY_EMBEDDER=ollama \
  cargo run --release -p velesdb-memory --features embedder-http --example bench_multihop
```

`bench_multihop` measures the *engine's* contribution on controlled data with
the graph pre-wired, so the numbers reflect retrieval, not an LLM. The
end-to-end *extraction* comparison on the real
[LoCoMo](https://github.com/snap-research/locomo) dataset lives in
[`examples/locomo/`](examples/locomo/README.md).

## What the server exposes

27 MCP tools in the default build, in four families:

| Family | Tools |
|---|---|
| Durable memory | `remember`, `recall`, `recall_where`, `recall_fused`, `relate`, `unrelate`, `forget`, `entity`, `why`, `feedback`, `remember_extracted`, `extraction_status`, `memory_status`, `list_memories` |
| Online embedding migration | `migration_start`, `migration_status`, `migration_cancel`, `migration_recover` |
| Context compiler | `compile_context`, `compile_transcript`, `explain_compilation`, `retrieve_context_source`, `context_savings`, `suggest_budget` |
| Session resumption | `save_working_context`, `load_working_context`, `list_working_contexts` |

Parameters, returns, and error codes for every one:
**[MCP tool reference](../../docs/reference/MCP_TOOLS.md)**.

### Learned confidence and stale lessons

`feedback(id, success)` moves a fact's learned confidence, and `recall` blends
it into the ranking (the reported `score` stays the raw similarity). Concurrent
`feedback` on one fact is atomic: the read and the update of its confidence and
tallies happen under that fact's write lock, so every call is counted once.

A lesson about specific files can be **anchored** to them: `remember` with
`anchors` (repository-relative paths, at most 8) and `anchor_root` (the
absolute checkout they are relative to) makes the server read each file and
record its SHA-256 in a reserved key that never appears in `metadata`. A later
`recall` with the same `anchor_root` re-reads the anchored files and gives each
anchored fact a `freshness`: `fresh`, `stale` (a file changed or was deleted;
the paths are in `changed`, and the fact's ranking key is halved) or
`unverified` (a file could not be checked, which says nothing either way).
Staleness is recomputed on every such recall and never stored: it changes the
order, not the learned confidence, and restoring the file makes the lesson
fresh again. Remembering the fact again with `anchors` re-anchors it; without
`anchors`, it keeps the ones it had. Anchors record the canonical checkout
root they were read under, so a `recall` naming a *different* checkout
reports `unverified`, never `stale`, and does not demote the lesson. An
`anchor_root` sent without `anchors` is validated, not silently ignored.

The server computes every digest itself — the agent never supplies one — and
reads only below an `anchor_root` that lies inside `VELESDB_MEMORY_INGEST_ROOTS`:
paths are refused unless they are plain relative names (no root, `.` or `..`),
a symlink resolving out of the checkout is refused rather than followed, only
regular files of at most 1 MiB are read — the type check runs on the opened
handle, so a FIFO swapped under an anchored path reports `unverified` instead
of blocking the recall — and one request reads at most 256 files and 16 MiB.
Without ingest roots, anchoring is refused. Plain `recall`,
`recall_where` and `recall_fused` do not read anchors. In Rust, the same is
`MemoryService::remember_anchored` and `MemoryService::recall_anchored` with an
`anchor::AnchorRoot`; the language bindings do not expose it yet.

By design the server exposes **memory semantics only** — never raw database
capabilities (`query`, `create_collection`, `upsert`, `traverse`).

## Where to go next

| Guide | What it covers |
|---|---|
| [MCP server setup](../../docs/guides/MCP_SERVER_SETUP.md) | every client config, the shared HTTPS daemon, the local CA, Windows, embedding and extraction backends |
| [MCP tool reference](../../docs/reference/MCP_TOOLS.md) | one section per tool: parameters, returns, limits, error model |
| [Context compiler](../../docs/guides/CONTEXT_COMPILER.md) | budgets, preservation rules, `risk`, retrieval handles, media, `path` ingestion, transcripts, the `compile-stdin` CLI and the `PostToolUse` hook |
| [Agent Memory SDK](../../docs/guides/AGENT_MEMORY.md) | the *other* path: the embedded, language-native `AgentMemory` API |
| [Migrating embedding models](../../docs/guides/MIGRATE_EMBEDDINGS.md) | online daemon migration and offline `migrate-embeddings`: control, recovery, the switch, and measured cost |
| [`BENCHMARK.md`](BENCHMARK.md) | every published retrieval number, its method, and how to reproduce it |
| [`POSITIONING.md`](POSITIONING.md) | honest comparison against Mem0 and Zep/Graphiti, and where local-first is a hard requirement |
| [`CHANGELOG.md`](CHANGELOG.md) | what changed in each release |

Measured, generation-free retrieval lift against a pure-vector baseline on
public datasets — HotpotQA **+7.2 pp**, 2WikiMultiHopQA **+2.1 pp** overall,
TimeQA **+9.7 pp**, tri-engine **+29 pp** — is tabulated with its full method
in [`BENCHMARK.md`](BENCHMARK.md).

## Compatibility

| Environment | Status | Note |
|---|---|---|
| Any MCP client | Supported | stdio by default; streamable-HTTP with `--features http`. |
| Claude Code | Supported, with a caveat | `claude mcp add`, stdio or `--transport http`. Also the only harness with the `PostToolUse` replacing hook. Over HTTP, its native client does not re-initialize on an expired-session `404` *within* a call: that one call surfaces as a timeout and writes nothing, and the **next** call re-initializes and succeeds (proven from the daemon's own request log — see the [idle-sessions guide](../../docs/guides/MCP_SERVER_SETUP.md#idle-sessions-and-why-a-timeout-is-not-a-failed-write)). After any timeout, verify the write before trusting it. |
| Claude Desktop | Supported, with a caveat | Its config file accepts stdio only; for the shared daemon the installers wire a pinned `mcp-remote` stdio→HTTPS bridge, whose current dependency tree needs Node.js 20.18.1 or newer. That bridge does not yet recover transparently from an idle-expired session; restart Desktop after such a timeout. |
| Codex CLI | Supported | `codex mcp add`, or a `[mcp_servers.*]` table. The shared-daemon installers require Codex 0.113+ and use its native Streamable HTTP transport so an expired-session `404` is re-initialized instead of hanging behind a bridge. Four lifecycle hooks ship: `SessionStart` resumes rolling context, `PreToolUse`/`PostToolUse` require a successful recall before an opted-in `apply_patch`, and `Stop` saves context with the learning-loop checklist. `PreCompact`/`PostCompact` are not wired — they have no documented context channel; `SessionStart` handles the post-compaction continuation. |
| Windsurf | Supported | stdio (`mcp_config.json`) or `serverUrl` against the daemon. One advisory `pre_user_prompt` hook is wired; it is shown to the user, not injected into the model context. |

Other verified clients: Cursor, Cline, Zed, opencode, Devin CLI.

## Known limits

- **Memory semantics only.** No `query`, `create_collection`, `upsert`, or
  `traverse` — deliberate, and enforced by the tool surface.
- **One process per store.** The store takes a single-writer `flock`, so two
  stdio clients against the same `VELESDB_MEMORY_PATH` fail with
  `Storage(DatabaseLocked)`. Run the [HTTP daemon](../../docs/guides/MCP_SERVER_SETUP.md#http-transport-multi-client)
  to share one memory across clients.
- **The HTTP transport has no authentication.** It binds loopback-only by
  default; a non-loopback bind is refused unless you explicitly allow it, and
  is only safe behind an authenticating reverse proxy.
- **A store is fixed to one embedder.** The embedding dimension is probed from
  the model, so do not switch embedders on an existing store.
- **Bring-your-own-links by default.** The graph is built by `relate` and
  `links`; automatic extraction needs `--features extractor-http` plus a local
  model. The former `extract` feature remains a compatibility alias.
- **`path` ingestion and file anchoring are off unless allowlisted** via
  `VELESDB_MEMORY_INGEST_ROOTS`.
- **Anchors are judged by `recall` only**, and only when it is given an
  `anchor_root`; `recall_where` and `recall_fused` return anchored facts
  without a freshness verdict.
- **Binding parity is incomplete.** `compile_transcript` is MCP-only; the Node
  binding has no `context_savings` / `explain_compilation`; the published PyPI
  wheel predates the compiler entirely — see the
  [surface matrix](../../docs/guides/CONTEXT_COMPILER.md#where-the-compiler-is-available).
- **No selective source purge.** Compiled sources are kept permanently by
  default; you can set a TTL going forward, or delete the whole store.
- **The daemon never uses the GPU — by design, not omission.** This crate
  pins `velesdb-core` with `default-features = false` plus `persistence`
  only: an agent-memory store is thousands of facts, far below the scale
  where core's GPU paths (PQ k-means, HNSW traversal) pay for their
  transfer overhead, and a daemon that quietly initialized a GPU context
  would be a strange neighbor on a developer machine. The same applies to
  the Node binding (`@wiscale/velesdb-memory-node`), which wraps this crate
  and is forbidden a direct `velesdb-core` dependency by its license
  boundary. An opt-in `gpu` passthrough feature now exists for bindings
  consumers (`velesdb-memory/gpu` → `velesdb-core/gpu`); the daemon's
  default is unchanged, and revisiting that default still requires the
  measurement (#1965).

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `Storage(DatabaseLocked)` | Two processes opened the same store — usually a second client, or a stray stdio process next to the daemon. | Run one `--http` daemon and point every client at it, or give the second client its own `VELESDB_MEMORY_PATH`. |
| The server never starts from a JSON/TOML config | `~` is not expanded: those configs spawn the binary without a shell. | Use an absolute path, e.g. `/home/you/.cargo/bin/velesdb-memory`. |
| `extraction backend not configured` from `remember_extracted` | The call omitted `extractor` and `VELESDB_MEMORY_EXTRACTOR` is unset. | Pass `extractor: "outline"`, or configure the daemon default; see [auto-extraction](../../docs/guides/MCP_SERVER_SETUP.md#auto-extraction-backend-opt-in). |
| A `remember_extracted` client timed out | The durable job may still be running or committed; a transport timeout is not an outcome. | Retry with the same `idempotency_key`, then poll `extraction_status` using the returned `request_id`. |
| `IngestDisabled` on a `path` fragment | `VELESDB_MEMORY_INGEST_ROOTS` is unset or empty — path ingestion is off by default. | Start the server with an allowlist of absolute directories. |
| `relate` / `forget` reports a missing id from a JS client | Ids exceed 2^53 and lose precision as JSON numbers. | Relay the `id_str` field, or set `"policy": {"ids_as_strings": true}` on compiler calls. |

## License

The distributed binary embeds `velesdb-core` and is governed by the **VelesDB
Core License 1.0** (source-available): a derivative of the Elastic License 2.0,
not an OSI-approved license. The wrapper source in this crate is intentionally
readable and forkable.

- **Can you use it at work, or in a commercial product?** Yes. Running the
  server locally, or embedding the library inside your own application where
  *your* users only ever receive results, is the license's expressly-permitted
  **embedded, local-first use**.
- **What is forbidden?** Re-hosting VelesDB as a multi-tenant *service* where
  third parties drive the database. This server makes that impossible by
  design: memory semantics only, never raw `query` / `create_collection` /
  `upsert` / `traverse`.
- **What do you owe when redistributing?** Keep the LICENSE file and copyright
  notices, and add a [velesdb.com](https://velesdb.com) attribution in any
  public app that ships the binary. Internal, dev, and test use need no
  attribution.

Full terms and the canonical FAQ:
[LICENSE](https://github.com/cyberlife-coder/VelesDB/blob/main/LICENSE).
Questions: contact@wiscale.fr.

---

`velesdb-memory v0.18.0` · Last updated: 2026-11-02 · [Report a docs error](https://github.com/cyberlife-coder/VelesDB/issues)
