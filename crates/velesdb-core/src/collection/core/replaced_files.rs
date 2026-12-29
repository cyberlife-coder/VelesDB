//! The files of a collection directory that are replaced whole, by
//! `storage::atomic_write`: what an open looks for when it removes what a
//! crash left of a replacement.

use std::path::Path;

/// Every such file but those of the sparse indexes, whose names hold the
/// index's (`index::sparse::persistence::is_index_file`).
const REPLACED: [&str; 22] = [
    "bm25.coverage",
    "bm25.snapshot",
    "bm25.wal",
    "codebook.pq",
    "collection.stats.json",
    "config.json",
    "edge_store.bin",
    "edges.wal",
    "index.recheck",
    "native_hnsw.gen",
    "native_hnsw.graph",
    "native_hnsw.vectors",
    "native_mappings.bin",
    "native_meta.bin",
    "native_vectors.bin",
    "payloads.snapshot",
    "property_index.bin",
    "rabitq.idx",
    "range_index.bin",
    "rotation.opq",
    "sq8.idx",
    "vectors.idx",
];

/// Whether a collection replaces the file `name` of its directory whole.
pub(crate) fn is_replaced(name: &str) -> bool {
    REPLACED.contains(&name) || crate::index::sparse::persistence::is_index_file(name)
}

/// Removes the temporary files a crash left in the collection directory
/// `dir`. For the database's open of the collection, which holds
/// `velesdb.lock`: without it another process may be writing one, which
/// only its own process knows of.
pub(crate) fn sweep_temporaries(dir: &Path) {
    crate::storage::temporary_files::sweep(dir, is_replaced);
}
