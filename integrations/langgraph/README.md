# langgraph-velesdb

Drop VelesDB's local-first agent memory — the **`why()` knowledge-graph wedge** —
into any [LangGraph](https://github.com/langchain-ai/langgraph) agent in three lines.

Most agent memory is vector recall: it finds text that *looks like* the query.
VelesDB **connects** memories with typed links, so `why()` answers with the
best-matching memory **plus the connected subgraph** — context that shares no
words with the question, which a plain vector recall is blind to. The store is on
disk, so memory persists across agent runs.

![recall() finds the booking but misses the reason; why() reaches it through typed links, across a session restart](https://raw.githubusercontent.com/cyberlife-coder/VelesDB/develop/examples/agent_memory/why_across_sessions.gif)

## Install

```bash
pip install langgraph-velesdb        # pulls langchain-core + velesdb
```

## Use

```python
from langgraph.prebuilt import create_react_agent
from langgraph_velesdb import make_memory_tools

# Offline by default (hash embedder); pass a configured MemoryService for Ollama.
agent = create_react_agent(llm, make_memory_tools("./agent_memory"))
```

`make_memory_tools` returns ten tools the agent can call:

| Tool                   | What it does |
|------------------------|--------------|
| `remember`             | store a fact (optionally with `links`, `metadata`, `ttl_seconds`), return its id |
| `recall`               | semantic (vector) recall; each hit carries its metadata, the auto `_veles_date` stamp included |
| `recall_where`         | the same recall, filtered on metadata (`[field, op, value]` triples) |
| `recall_fused`         | fused vector + graph recall; pass `date_field="_veles_date"` for a dated timeline |
| `relate`               | link two memories with a typed edge |
| `forget`               | delete a memory by id (`True` if it existed, `False` if it was already gone) |
| `feedback`             | reinforce or weaken a memory after using it, closing the self-improving recall loop |
| `why`                  | best-matching memory **+ its connected subgraph** (the wedge) |
| `save_working_context` | persist the current goal/constraints/decisions/pending actions under a project + session |
| `load_working_context` | resume a prior run's working context — call at the start of a session |

For a pre-configured backend (e.g. Ollama embeddings), build the service yourself
and pass it through:

```python
from velesdb import MemoryService
tools = make_memory_tools(service=MemoryService("./agent_memory"))
```

The same route sets the recall quality, which this package never touches: pass
`search_quality` (`"fast"`, `"balanced"`, `"accurate"`, `"perfect"`, `"autotune"`,
`"custom:<ef>"` or `"adaptive:<min_ef>:<max_ef>"`) to `MemoryService`, or export `VELESDB_MEMORY_SEARCH_QUALITY`.
An explicit value wins over the variable.

```python
tools = make_memory_tools(service=MemoryService("./agent_memory", search_quality="accurate"))
```

### Cross-run resumption

`save_working_context` / `load_working_context` let an agent pick up a task
across separate runs instead of restarting from scratch:

`make_memory_tools` returns a *list* of tools, so index them by name first
(the same pattern LangGraph's `ToolNode`/`create_react_agent` use internally):

```python
tools = {t.name: t for t in make_memory_tools("./agent_memory")}

tools["save_working_context"].invoke({
    "project": "veles",
    "session": "issue-1546",
    "working": {
        "goal": "ship the langgraph tool set",
        "pending_actions": ["open the PR"],
    },
})

# ... next run, same project + session:
tools["load_working_context"].invoke({"project": "veles", "session": "issue-1546"})
```

### Dated recall

Every `remember`-ed fact is auto-stamped with `_veles_date` (today, as a
`YYYYMMDD` int) unless you set that metadata key yourself. Point
`recall_fused` at it to get a chronological timeline instead of a ranked list:

```python
tools = {t.name: t for t in make_memory_tools("./agent_memory")}

tools["recall_fused"].invoke({"query": "what changed this week", "date_field": "_veles_date"})
# -> {"memories": [...], "dated_context": "...", "now": "..."}
```

**One database directory, one process.** Within a process, every set of tools built by `make_memory_tools(path)`
on the same `path` shares one `MemoryService` (`velesdb_common.database`, which this package depends on):
two agents in one program read and write the same memory. A LangChain, LlamaIndex or Haystack
store cannot open the tools' directory too, nor the tools a store's: the binding builds a
`MemoryService` on its own handle, so the second one raises a `ValueError` that says so — give
each its own directory. Across processes the engine's lock
remains — a second process that opens the directory gets
`[VELES-031] Database is already opened by another process`; serve several
processes from one `velesdb-server` instead.

## Compatibility

This package declares `velesdb>=8.2.0`, the floor of every VelesDB Python
integration. Each tool calls the `MemoryService` method of its name and
relays its result unchanged:
`load_working_context` returns `{found, working, other_sessions}`,
and `forget` answers `True` or `False`, whether a memory existed under the
id. Nothing stands in for a method an older wheel lacks — that wheel is
below the floor, and pip refuses to install the two together.

`list_working_contexts` (browse saved sessions for a project) is deliberately
not exposed here, though the `velesdb` Python binding does provide it
(`MemoryService.list_working_contexts`, since 0.11.x): `load_working_context`'s
`other_sessions` list already covers the typo-recovery case a listing was
mainly wanted for, and the toolkit stays deliberately narrow. Like every tool
above it would still only ever call the binding — no memory logic is
reimplemented in this MIT-licensed integration.

## License

MIT — see [LICENSE](./LICENSE). Wraps [`velesdb`](https://pypi.org/project/velesdb/),
which is under the VelesDB Core License 1.0.
