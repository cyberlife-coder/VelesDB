//! Metadata-only collection creation and retrieval operations.

use crate::collection::MetadataCollection;
use crate::{CollectionType, Result};

use super::Database;

impl Database {
    /// Creates a new metadata-only collection.
    ///
    /// # Errors
    ///
    /// Returns an error if a collection with the same name already exists.
    ///
    /// Returns [`Error::CollectionUnopenable`](crate::Error::CollectionUnopenable)
    /// if the name's directory holds a collection that could not be opened —
    /// the message says why, and [`Database::delete_collection`] is the way
    /// out — or is no collection: no `config.json`, no create's marker. The
    /// message names the directory, which is left as it is; moving it away
    /// frees the name.
    pub fn create_metadata_collection(&self, name: &str) -> Result<()> {
        let mut reserved = self.reserve_collection_name(name)?;
        let path = reserved.directory()?;
        let coll = MetadataCollection::create(path, name)?;
        self.register_created(reserved, &coll, || CollectionType::MetadataOnly);
        Ok(())
    }

    /// Returns a `MetadataCollection` by name.
    ///
    /// A name its registry does not hold is looked for on disk, under the
    /// name's lock: a collection directory put there while the database
    /// runs is opened once, registered, and returned from the registry
    /// afterwards. `None` when there is no such collection, when the one
    /// on disk is of another kind or cannot be opened (logged once as an
    /// error, and remembered: see [`Database::delete_collection`]), or
    /// when its directory is open under another name.
    #[must_use]
    pub fn get_metadata_collection(&self, name: &str) -> Option<MetadataCollection> {
        // Bound before the `if let` — see `get_vector_collection`: the disk
        // fallback takes `metadata_colls` for WRITE.
        let cached = self.metadata_colls.read().get(name).cloned();
        if let Some(c) = cached {
            return Some(c);
        }
        self.open_from_disk(name)
    }
}
