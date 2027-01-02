//! Core Collection implementation (Lifecycle & CRUD).
//!
//! This module provides the main implementation of Collection:
//! - Lifecycle: create, open, flush, save
//! - CRUD: upsert, get, delete
//! - Index management: `create_property_index`, `create_range_index`,
//!   `list_indexes`, `drop_index`

mod advanced_config;
#[cfg(all(test, feature = "persistence"))]
mod advanced_config_tests;
#[cfg(feature = "persistence")]
mod bm25_coverage;
#[cfg(all(test, feature = "persistence"))]
mod bm25_coverage_tests;
#[cfg(all(test, feature = "persistence"))]
mod bm25_durability_tests;
#[cfg(all(test, feature = "persistence"))]
mod bm25_flush_race_tests;
mod bulk_import;
mod config_file;
#[cfg(all(test, feature = "persistence"))]
mod config_file_tests;
mod crud;
mod crud_bulk;
#[cfg(all(test, feature = "persistence"))]
mod crud_bulk_fault_tests;
#[cfg(all(test, feature = "persistence"))]
mod crud_bulk_flush_tests;
#[cfg(all(test, feature = "persistence"))]
mod crud_bulk_tests;
mod crud_helpers;
mod crud_histogram;
mod crud_indexing;
mod crud_read_delete;
#[cfg(all(test, feature = "persistence"))]
mod crud_read_delete_tests;
#[cfg(test)]
mod crud_tests;
#[cfg(all(test, feature = "persistence"))]
mod delete_cascade_tests;
#[cfg(all(test, feature = "persistence"))]
mod delete_fault_tests;
#[cfg(all(test, feature = "persistence"))]
mod delete_whole_tests;
mod expired_rows;
mod flush;
#[cfg(all(test, feature = "persistence"))]
mod flush_defer_tests;
mod graph_api;
mod graph_api_node_payload;
#[cfg(test)]
mod graph_api_tests;
#[cfg(all(test, feature = "persistence"))]
mod graph_edge_endpoint_tests;
#[cfg(all(test, feature = "persistence"))]
mod graph_edge_wal_recovery_tests;
mod graph_property_index_wiring;
#[cfg(test)]
mod graph_traversal_source_tests;
pub(crate) mod held_rows;
mod index_management;
#[cfg(test)]
mod index_management_tests;
#[cfg(all(test, feature = "persistence"))]
mod index_moves_tests;
#[cfg(all(test, feature = "persistence"))]
mod legacy_tear_tests;
mod lifecycle;
mod lifecycle_create;
mod lifecycle_load;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(all(test, feature = "persistence"))]
mod metadata_rows_tests;
#[cfg(all(test, feature = "persistence"))]
mod open_reload_tests;
#[cfg(feature = "persistence")]
mod quantizer_restore;
#[cfg(all(test, feature = "persistence"))]
mod quantizer_restore_tests;
#[cfg(all(test, feature = "persistence"))]
mod rayon_caller_tests;
mod recovery;
#[cfg(all(test, feature = "persistence"))]
mod recovery_tests;
#[cfg(all(test, feature = "persistence"))]
mod refused_write_tests;
pub(crate) mod replaced_files;
#[cfg(all(test, feature = "persistence"))]
mod replaced_files_tests;
pub(crate) mod row_changes;
pub(crate) mod row_reads;
#[cfg(all(test, feature = "persistence"))]
mod row_sparse_span_tests;
mod row_undo;
#[cfg(all(test, feature = "persistence"))]
mod row_undo_tests;
#[cfg(all(test, feature = "persistence"))]
mod row_undo_unread_tests;
mod rows;
#[cfg(all(test, feature = "persistence"))]
mod rows_tests;
mod run_to_end;
mod scroll;
#[cfg(all(test, feature = "persistence"))]
mod scroll_tests;
mod size;
#[cfg(all(test, feature = "persistence"))]
mod size_tests;
#[cfg(all(test, feature = "persistence"))]
mod snapshot_race_tests;
mod sparse_lifecycle;
#[cfg(all(test, feature = "persistence"))]
mod sparse_open_tests;
#[cfg(all(test, feature = "persistence"))]
mod sq8_reopen_tests;
mod statistics;
#[cfg(all(test, feature = "persistence"))]
mod stop_tests;
mod storing;
#[cfg(all(test, feature = "persistence"))]
mod storing_tests;
#[cfg(feature = "persistence")]
mod streaming_ops;
#[cfg(all(test, feature = "persistence"))]
mod torn_id_frame_tests;
mod traversals;
#[cfg(test)]
mod traversals_tests;
#[cfg(all(test, feature = "persistence"))]
mod ttl_read_tests;
#[cfg(all(test, feature = "persistence"))]
mod unread_payload_tests;
#[cfg(all(test, feature = "persistence"))]
mod vector_rows_tests;
#[cfg(all(test, feature = "persistence"))]
mod wal_appender_registry_tests;
#[cfg(all(test, feature = "persistence"))]
mod wal_corruption_tests;
#[cfg(all(test, feature = "persistence"))]
mod wal_fault_tests;
#[cfg(all(test, feature = "persistence"))]
mod wal_tail_tests;
#[cfg(all(test, feature = "persistence"))]
mod wal_zero_tail_tests;
#[cfg(test)]
pub(crate) mod write_hooks;

pub use crate::validation::{MAX_DIMENSION, MIN_DIMENSION};
pub(crate) use config_file::ConfigFile;
pub use index_management::IndexInfo;
pub use scroll::ScrollBatch;
pub(crate) use size::NodeLocks;
pub(crate) use storing::{Idle, Storing, StoringRows};

// All implementations are in submodules, no re-exports needed here
// as they extend the Collection type defined in types.rs
