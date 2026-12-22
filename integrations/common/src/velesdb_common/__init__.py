"""velesdb_common — shared utilities for VelesDB Python integrations.

This package contains code that is identical across the LangChain and
LlamaIndex integration packages.  It is *not* a public API; downstream
users should import from ``langchain_velesdb`` or ``llamaindex_velesdb``
directly.
"""

from velesdb_common.aggregates import is_aggregate_row
from velesdb_common.collection_admin import CollectionAdminMixin
from velesdb_common.graph_ops_base import GraphOpsBase
from velesdb_common.ids import make_initial_id_counter, point_id, stable_hash_id
from velesdb_common.memory import (
    chronological,
    format_procedural_results,
    newest_event_timestamp,
    next_event_timestamp,
    open_event_clock,
    parse_event_entry,
    resolve_procedure_id,
    store_procedure,
)
from velesdb_common.security import (
    SecurityError,
    ALLOWED_CONDITION_TYPES,
    ALLOWED_METRICS,
    ALLOWED_STORAGE_MODES,
    STORAGE_MODE_ALIASES,
    DEFAULT_STORAGE_MODE,
    DEFAULT_TIMEOUT_MS,
    MAX_BATCH_SIZE,
    MAX_DIMENSION,
    MAX_K_VALUE,
    MAX_PATH_LENGTH,
    MAX_QUERY_LENGTH,
    MAX_SPARSE_VECTOR_SIZE,
    MAX_TEXT_LENGTH,
    MIN_DIMENSION,
    validate_batch_size,
    validate_collection_name,
    validate_column_name,
    validate_dimension,
    validate_k,
    validate_metric,
    validate_named_sparse_vector,
    validate_path,
    validate_query,
    validate_search_quality,
    validate_sparse_vector,
    validate_optional_storage_mode,
    validate_storage_mode,
    validate_text,
    validate_timeout,
    validate_url,
    validate_weight,
)
from velesdb_common.fusion import build_fusion_strategy
from velesdb_common.scores import (
    fused_higher_is_better,
    metric_higher_is_better,
    score_to_similarity,
    to_similarity,
)
from velesdb_common.graph import (
    build_graph_rest_payload,
    is_timeout_exception,
    open_native_graph,
    parse_graph_traverse_response,
    parse_graph_traverse_results,
    refuse_other_mode_arguments,
    traversal_strategy,
    traverse_graph_rest,
)

__all__ = [
    # aggregates
    "is_aggregate_row",
    # fusion
    "build_fusion_strategy",
    # collection admin
    "CollectionAdminMixin",
    # graph ops
    "GraphOpsBase",
    # ids
    "make_initial_id_counter",
    "point_id",
    "stable_hash_id",
    # memory
    "chronological",
    "format_procedural_results",
    "newest_event_timestamp",
    "next_event_timestamp",
    "open_event_clock",
    "parse_event_entry",
    "resolve_procedure_id",
    "store_procedure",
    # security
    "SecurityError",
    "ALLOWED_CONDITION_TYPES",
    "ALLOWED_METRICS",
    "ALLOWED_STORAGE_MODES",
    "STORAGE_MODE_ALIASES",
    "DEFAULT_STORAGE_MODE",
    "DEFAULT_TIMEOUT_MS",
    "MAX_BATCH_SIZE",
    "MAX_DIMENSION",
    "MAX_K_VALUE",
    "MAX_PATH_LENGTH",
    "MAX_QUERY_LENGTH",
    "MAX_SPARSE_VECTOR_SIZE",
    "MAX_TEXT_LENGTH",
    "MIN_DIMENSION",
    "validate_batch_size",
    "validate_collection_name",
    "validate_column_name",
    "validate_dimension",
    "validate_k",
    "validate_metric",
    "validate_named_sparse_vector",
    "validate_path",
    "validate_query",
    "validate_search_quality",
    "validate_sparse_vector",
    "validate_optional_storage_mode",
    "validate_storage_mode",
    "validate_text",
    "validate_timeout",
    "validate_url",
    "validate_weight",
    # scores
    "fused_higher_is_better",
    "metric_higher_is_better",
    "score_to_similarity",
    "to_similarity",
    # graph
    "build_graph_rest_payload",
    "is_timeout_exception",
    "open_native_graph",
    "parse_graph_traverse_response",
    "parse_graph_traverse_results",
    "refuse_other_mode_arguments",
    "traversal_strategy",
    "traverse_graph_rest",
]
