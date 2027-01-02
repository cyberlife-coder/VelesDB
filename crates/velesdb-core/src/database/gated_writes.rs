//! Governed (gated) writes at the [`Database`] facade.
//!
//! The write counterpart of `gated_search.rs`: a write that is no `VelesQL`
//! statement asks the observer what the statement would, before anything else
//! is looked at, so that a refused caller learns nothing of the collection. A
//! method of a collection handle asks nothing: it is the internal API.

use crate::collection::expiry::now_unix_secs;
use crate::collection::RowSelection;
use crate::{Error, Result};

use super::Database;

impl Database {
    /// Sets, or refreshes, when the point `id` of `collection` expires:
    /// `ttl_seconds` from now, at once for `0`. The expiry is stored in the
    /// point's payload, under the reserved
    /// [`EXPIRES_AT_KEY`](crate::EXPIRES_AT_KEY), so it survives a restart.
    ///
    /// Nothing else of the point changes: a field another write gives it
    /// meanwhile stays, and its vector is neither stored nor indexed again.
    ///
    /// It is an `UPDATE` to the observer, whose
    /// [`on_dml_mutation_request`](crate::DatabaseObserver::on_dml_mutation_request)
    /// is asked first. Then
    /// [`on_query_request`](crate::DatabaseObserver::on_query_request) says
    /// which rows the caller may choose, as for the `WHERE` of an `UPDATE`:
    /// one outside its scope is answered as one that is not there.
    ///
    /// # Errors
    ///
    /// The observer's refusal; then [`Error::CollectionNotFound`] and the
    /// other errors of [`Database::find_collection`];
    /// [`Error::PointNotFound`] when there is no such point, or it has
    /// expired already; [`Error::SchemaValidation`] when its payload is not
    /// an object, so that no field can be set in it; those of an upsert of
    /// the payload.
    pub fn set_point_ttl(&self, collection: &str, id: u64, ttl_seconds: u64) -> Result<()> {
        self.check_dml_mutation("UPDATE", collection)?;
        let scope = self.written_rows_scope(collection)?;
        let found = self.resolve_writable_collection(collection)?;
        let row = RowSelection::one_within(id, scope.as_ref());
        let expires_at = now_unix_secs().saturating_add(ttl_seconds);
        if found.expire_row_at(&row, expires_at)? {
            Ok(())
        } else {
            Err(Error::PointNotFound(id))
        }
    }
}

#[cfg(test)]
#[path = "gated_writes_tests.rs"]
mod tests;
