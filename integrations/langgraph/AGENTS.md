# AGENTS.md — integrations/langgraph (langgraph-velesdb)

The `why()` knowledge-graph wedge for LangGraph agents. Root [`AGENTS.md`](../../AGENTS.md) is the contract; this file holds what only applies here.

- **This is the package that owns the `why()` / typed-link surface** — keep it thin: it delegates to `velesdb-memory`'s MCP tools, it does not reimplement graph traversal.
- **Checkpointer/state semantics belong to LangGraph, not here:** don't cache memory state in the integration; the store is the source of truth.
- **Tests:** `PYTHONPATH=integrations/common/src:integrations/langgraph/src python3 -m pytest integrations/langgraph/tests` — pytest suites: `unittest discover` collects none of them and reports no failure. CI runs them on the tree build (`python-integrations`) and on the declared `velesdb` floor (`propagation-guard`, "Python Integrations Check").
- Docs: [README.md](README.md).
