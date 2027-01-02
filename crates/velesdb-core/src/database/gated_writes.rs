//! Governed (gated) writes at the [`Database`] facade.
//!
//! The write counterpart of `gated_search.rs`: a write that is no `VelesQL`
//! statement asks the observer what the statement would, before anything else
//! is looked at, so that a refused caller learns nothing of the collection. A
//! method of a collection handle asks nothing: it is the internal API.

use std::ffi::OsStr;
use std::path::PathBuf;

use crate::collection::expiry::now_unix_secs;
use crate::collection::{Collection, RowSelection, VectorCollection};
use crate::observer::WriteOperation;
use crate::{Error, Filter, Result};

use super::Database;

/// The right to delete points of one collection, which
/// [`Database::admit_delete`] gives once the observer has allowed it, with
/// the rows it may choose. Like a [`ReadGrant`](crate::ReadGrant), it lets a
/// caller ask first, and only then look the collection up and check what it
/// was sent.
#[derive(Debug)]
#[must_use = "an admitted delete is made, or the gate was asked for nothing"]
pub struct DeleteGrant {
    scope: Option<Filter>,
    /// What it was granted for: the directory `name` of the data directory
    /// `data_dir`. A collection is told by where it is, never by the name its
    /// configuration gives it: a directory moved by hand keeps the old one.
    data_dir: PathBuf,
    name: String,
}

impl DeleteGrant {
    /// Deletes the points `ids` of `collection` and returns how many were
    /// removed. [`Database::delete_points`] says which are.
    ///
    /// # Errors
    ///
    /// [`Error::AccessDenied`] when `collection` is not the one this was
    /// granted for; those of [`VectorCollection::delete_counted`].
    pub fn delete_from(self, collection: &VectorCollection, ids: &[u64]) -> Result<usize> {
        self.delete_rows(&collection.inner, ids)
    }

    /// Without a scope a point is removed by its id alone, whatever it
    /// holds: nothing of it is read to decide.
    fn delete_rows(self, collection: &Collection, ids: &[u64]) -> Result<usize> {
        self.require_granted(collection)?;
        let Some(scope) = &self.scope else {
            return collection.delete_counted(ids);
        };
        let rows = RowSelection::named_within(ids.to_vec(), scope);
        collection
            .delete_selected(&rows)
            .map(|removed| removed.len())
    }

    fn require_granted(&self, collection: &Collection) -> Result<()> {
        let dir = collection.data_path();
        let granted = dir.parent() == Some(self.data_dir.as_path())
            && dir.file_name() == Some(OsStr::new(&self.name));
        if granted {
            return Ok(());
        }
        Err(Error::AccessDenied(format!(
            "the delete was allowed for the collection '{}', not for this one",
            self.name
        )))
    }
}

impl Database {
    /// Asks the observer whether `operation` may be done to `collection`, as
    /// a `VelesQL` statement does. It is asked whether the collection exists
    /// or not: a caller that asks before it looks the collection up tells a
    /// refused one nothing of it.
    ///
    /// A method of a collection handle asks nothing: a caller that writes
    /// through one on behalf of someone else asks here first. To delete
    /// points, ask with [`admit_delete`](Self::admit_delete) or call
    /// [`delete_points`](Self::delete_points) instead: a scope may keep some
    /// of them from the caller.
    ///
    /// With no observer registered this is a single `Option` check.
    ///
    /// # Errors
    ///
    /// The observer's refusal.
    pub fn authorize_write(&self, operation: WriteOperation, collection: &str) -> Result<()> {
        match &self.observer {
            Some(observer) => operation.ask(observer.as_ref(), collection),
            None => Ok(()),
        }
    }

    /// Asks the observer whether points of `collection` may be deleted, then
    /// which of its rows the caller may choose, as a `DELETE` does, and
    /// answers the right to delete them, in that collection alone.
    ///
    /// With no observer registered nothing is asked.
    ///
    /// # Errors
    ///
    /// The observer's refusal; [`Error::Config`] for a scope a filter of rows
    /// cannot express.
    pub fn admit_delete(&self, collection: &str) -> Result<DeleteGrant> {
        self.authorize_write(WriteOperation::DELETE, collection)?;
        let scope = self.written_rows_scope(WriteOperation::DELETE, collection)?;
        Ok(DeleteGrant {
            scope,
            data_dir: self.data_dir.clone(),
            name: collection.to_owned(),
        })
    }

    /// Deletes the points `ids` of `collection`, of any kind, and returns how
    /// many were removed: an id that is not there is not counted, one named
    /// twice counts once.
    ///
    /// It is a `DELETE` to the observer, whose
    /// [`on_dml_mutation_request`](crate::DatabaseObserver::on_dml_mutation_request)
    /// is asked first. Then
    /// [`on_query_request`](crate::DatabaseObserver::on_query_request) says
    /// which rows the caller may choose. Within a scope, a row the scope does
    /// not keep, or whose payload cannot be read to tell, is not there: it
    /// stays, and is not counted. Without one, a point is removed whatever it
    /// holds, and counted as [`VectorCollection::delete_counted`] counts it.
    ///
    /// # Errors
    ///
    /// Those of [`admit_delete`](Self::admit_delete); then [`Error::CollectionNotFound`] and the
    /// other errors of [`Database::find_collection`]; those of
    /// [`VectorCollection::delete_counted`].
    pub fn delete_points(&self, collection: &str, ids: &[u64]) -> Result<usize> {
        let grant = self.admit_delete(collection)?;
        let found = self.resolve_writable_collection(collection)?;
        grant.delete_rows(&found, ids)
    }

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
        self.authorize_write(WriteOperation::UPDATE, collection)?;
        let scope = self.written_rows_scope(WriteOperation::UPDATE, collection)?;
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
