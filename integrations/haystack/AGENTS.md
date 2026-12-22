# AGENTS.md — integrations/haystack (haystack-velesdb)

Haystack 2.x `DocumentStore` backed by VelesDB. Root [`AGENTS.md`](../../AGENTS.md) is the contract; this file holds what only applies here.

- **Implement the full `DocumentStore` protocol**, not a happy-path subset: `write_documents`, `count_documents`, `delete_documents`, `filter_documents`, and the query paths Haystack calls. A missing method fails at runtime in someone's pipeline, not in CI.
- **Validators are never more permissive than the core** (root AGENTS.md security rule): metadata filters map to VelesQL/ColumnStore constraints, not to ad-hoc Python filtering.
- **Tests:** `PYTHONPATH=integrations/common/src:integrations/haystack/src python3 -m pytest integrations/haystack/tests` — pytest suites: `unittest discover` collects none of them and reports no failure. CI runs them on the tree build (`python-integrations`) and on the declared `velesdb` floor (`propagation-guard`, "Python Integrations Check").
- Docs: [README.md](README.md).
