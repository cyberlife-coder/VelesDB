"""Internal helpers shared across the llamaindex_velesdb package.

Not part of the public API — import from the top-level package instead.
"""

from __future__ import annotations

# Re-export shared helpers so existing intra-package imports keep working.
from velesdb_common.ids import make_initial_id_counter  # noqa: F401
# The point a node id is stored under is the integrations' one rule:
# ``VelesDBVectorStore`` inserts, reads and deletes a node under it,
# ``GraphLoader`` gives a native graph node that id, and ``GraphRetriever``
# expands a seed from it and fetches a neighbour by it.
from velesdb_common.ids import point_id
from velesdb_common.database import open_database
from velesdb_common.graph import (  # noqa: F401
    build_graph_rest_payload,
    is_timeout_exception,
    open_native_graph,
    parse_graph_traverse_results,
)

__all__ = [
    "make_initial_id_counter", "build_graph_rest_payload",
    "is_timeout_exception", "open_native_graph", "parse_graph_traverse_results",
    "open_database", "point_id",
]
