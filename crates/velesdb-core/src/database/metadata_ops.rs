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
    /// out — or is no collection: no `config.json`. The
    /// message names the directory, which is left as it is; moving it away
    /// frees the name.
    pub fn create_metadata_collection(&self, name: &str) -> Result<()> {
        let mut reserved = self.reserve_collection_name(name)?;
        let path = reserved.directory()?;
        let coll = MetadataCollection::create(path, name)?;
        self.register_created(reserved, coll, || CollectionType::MetadataOnly)
    }
}
