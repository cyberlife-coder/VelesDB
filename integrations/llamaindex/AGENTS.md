# AGENTS.md — integrations/llamaindex (llama-index-vector-stores-velesdb)

LlamaIndex vector store for VelesDB. Root [`AGENTS.md`](../../AGENTS.md) is the contract; this file holds what only applies here.

- **Implement `VectorStore` per LlamaIndex's current protocol** (query/insert/delete with metadata filters) — protocol drift is the main failure mode; pin to the LlamaIndex version in `pyproject.toml` and test against it.
- **No permissive validators** (root AGENTS.md): metadata filters map to core constraints.
- **Tests:** `PYTHONPATH=integrations/common/src:integrations/llamaindex/src python3 -m pytest integrations/llamaindex/tests` — pytest suites: `unittest discover` collects none of them and reports no failure. CI runs them on the tree build (`python-integrations`) and on the declared `velesdb` floor (`propagation-guard`, "Python Integrations Check").
- Docs: [README.md](README.md).
