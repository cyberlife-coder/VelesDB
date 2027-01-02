//! `config.json`, the collection's authoritative configuration: one owner
//! of its writes.
//!
//! It is not reconstructible — the HNSW parameters, the storage mode, the
//! tracked index fields — so it is replaced whole and durably
//! (`storage::atomic_write`), and two saves at once, a flush's and an index
//! change's, follow each other: each reads the state it writes once it is
//! the only one saving, so the last file written holds the newest state.

use std::path::{Path, PathBuf};

use crate::collection::collection_config::CollectionConfig;
use crate::error::{Error, Result};

/// The `config.json` of one collection, shared by its handles.
#[derive(Debug)]
pub(crate) struct ConfigFile {
    path: PathBuf,
    /// Held over the read of the state and the write of the file.
    ///
    /// Lock order position: **0a** — after the directory's life, before
    /// every other lock of the collection, which the read takes.
    saving: parking_lot::Mutex<()>,
}

impl ConfigFile {
    /// The file of the collection in `dir`.
    pub(crate) fn new(dir: &Path) -> Self {
        Self {
            path: dir.join("config.json"),
            saving: parking_lot::Mutex::new(()),
        }
    }

    /// Replaces the file with the `state` of the collection, read once no
    /// other save is under way, then lets `saved` make it the collection's
    /// own before another save reads it.
    ///
    /// # Errors
    ///
    /// A state that does not serialize, or the write's error; the file is
    /// then the one before, and `saved` is not called.
    pub(crate) fn save(
        &self,
        state: impl FnOnce() -> CollectionConfig,
        saved: impl FnOnce(),
    ) -> Result<()> {
        let saving = self.saving.lock();
        let config = serde_json::to_string_pretty(&state())
            .map_err(|error| Error::Serialization(error.to_string()))?;
        crate::storage::atomic_write::atomic_write(&self.path, config.as_bytes())?;
        saved();
        drop(saving);
        Ok(())
    }
}
