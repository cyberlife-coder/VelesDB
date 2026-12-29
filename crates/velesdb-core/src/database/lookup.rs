//! A collection looked up by its name: given, not there, or open elsewhere.
//!
//! The answer is made in one step, under the name's lock. Asked in two — is it
//! given, and if not, why — the collection could be opened in between by
//! another request, once the process that had it lets it go: it was then
//! neither given nor in use, and said not to be there.
//!
//! The `get_*` functions are the `find_*` ones without the reason.

use std::collections::HashSet;

use crate::collection::{
    AnyCollection, Collection, GraphCollection, MetadataCollection, VectorCollection,
};
use crate::{Error, Result};

use super::open_dirs::Unopened;
use super::registration::{Kind, OnDisk};
use super::Database;

/// The collections of a database, by name ([`Database::collection_names`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CollectionNames {
    /// Those the database has open.
    pub open: Vec<String>,
    /// The others of its data directory: another process has it open, nothing
    /// has asked for it yet, it is open under another name, or its files cannot
    /// be opened. [`Database::find_collection`] opens it, or says why not.
    pub not_open: Vec<String>,
}

impl Database {
    /// The collection `name`, whatever its kind.
    ///
    /// One that is not open here is looked for on disk, under the name's lock:
    /// a collection put in the data directory while the database runs, or one
    /// another process has let go, is opened once and registered.
    ///
    /// The lock of another process is waited for at most 250 ms, by the first
    /// who asks: see [`is_collection_open`](Self::is_collection_open) for a caller
    /// that must not wait.
    ///
    /// # Errors
    ///
    /// [`Error::CollectionInUse`] when another process, or another database of
    /// this one, has it open; [`Error::CollectionNotFound`] when there is none,
    /// when its directory is open under another name, or when what is in its
    /// files cannot be opened, which is logged once and remembered
    /// ([`Database::delete_collection`]).
    pub fn find_collection(&self, name: &str) -> Result<AnyCollection> {
        self.find_with(name, || self.collection_if_open(name))
    }

    /// The vector collection `name`.
    ///
    /// # Errors
    ///
    /// Those of [`find_collection`](Self::find_collection); a collection of
    /// another kind is [`Error::CollectionNotFound`].
    pub fn find_vector_collection(&self, name: &str) -> Result<VectorCollection> {
        self.find_as(name)
    }

    /// The graph collection `name`.
    ///
    /// # Errors
    ///
    /// Those of [`find_vector_collection`](Self::find_vector_collection).
    pub fn find_graph_collection(&self, name: &str) -> Result<GraphCollection> {
        self.find_as(name)
    }

    /// The metadata collection `name`.
    ///
    /// # Errors
    ///
    /// Those of [`find_vector_collection`](Self::find_vector_collection).
    pub fn find_metadata_collection(&self, name: &str) -> Result<MetadataCollection> {
        self.find_as(name)
    }

    /// Any collection as a [`VectorCollection`] view: a vector collection as
    /// is, a graph or metadata collection through its structural
    /// `into_vector_view`. Gated reads resolve through it, so a graph
    /// collection's node embeddings answer a dense search, and a metadata
    /// collection refuses one on its dimension — never "not found" for a
    /// collection that exists.
    ///
    /// # Errors
    ///
    /// Those of [`find_collection`](Self::find_collection).
    pub fn find_collection_view(&self, name: &str) -> Result<VectorCollection> {
        Ok(match self.find_collection(name)? {
            AnyCollection::Vector(c) => c,
            AnyCollection::Graph(g) => g.into_vector_view(),
            AnyCollection::Metadata(m) => m.into_vector_view(),
        })
    }

    /// Whether the database has the collection `name` open now, so that a lookup
    /// of it gives it at once. Neither the disk nor another process is asked.
    #[must_use]
    pub fn is_collection_open(&self, name: &str) -> bool {
        self.collection_exists_in_registry(name)
    }

    /// The collection `name` if the database has it open now.
    pub(super) fn collection_if_open(&self, name: &str) -> Option<AnyCollection> {
        let vector = self.registered::<VectorCollection>(name);
        let graph = || self.registered::<GraphCollection>(name);
        let metadata = || self.registered::<MetadataCollection>(name);
        vector
            .map(AnyCollection::Vector)
            .or_else(|| graph().map(AnyCollection::Graph))
            .or_else(|| metadata().map(AnyCollection::Metadata))
    }

    /// [`find_collection`](Self::find_collection) without the reason: `None`
    /// for a collection that is in use as for one that is not there.
    #[must_use]
    pub fn get_any_collection(&self, name: &str) -> Option<AnyCollection> {
        self.find_collection(name).ok()
    }

    /// [`find_vector_collection`](Self::find_vector_collection) without the
    /// reason: `None` for a collection that is in use as for one that is not
    /// there.
    #[must_use]
    pub fn get_vector_collection(&self, name: &str) -> Option<VectorCollection> {
        self.find_as(name).ok()
    }

    /// [`find_graph_collection`](Self::find_graph_collection) without the
    /// reason: `None` for a collection that is in use as for one that is not
    /// there.
    #[must_use]
    pub fn get_graph_collection(&self, name: &str) -> Option<GraphCollection> {
        self.find_as(name).ok()
    }

    /// [`find_metadata_collection`](Self::find_metadata_collection) without the
    /// reason: `None` for a collection that is in use as for one that is not
    /// there.
    #[must_use]
    pub fn get_metadata_collection(&self, name: &str) -> Option<MetadataCollection> {
        self.find_as(name).ok()
    }

    /// [`find_collection_view`](Self::find_collection_view) without the reason.
    #[must_use]
    pub fn get_collection_view(&self, name: &str) -> Option<VectorCollection> {
        self.find_collection_view(name).ok()
    }

    /// The names of the collections of the database, each once: those it has
    /// open, and those that are in its data directory only. None is opened, nor
    /// waited for: a collection may be on its way there, copied file by file.
    ///
    /// The directory is read once. What is not open is looked at there, what is
    /// open is not.
    ///
    /// # Errors
    ///
    /// Returns an error if the data directory cannot be read.
    pub fn collection_names(&self) -> Result<CollectionNames> {
        let open = self.list_collections();
        let known: HashSet<&str> = open.iter().map(String::as_str).collect();
        let mut not_open = self.names_on_disk(|name| {
            !known.contains(name) && crate::validation::validate_collection_name(name).is_ok()
        })?;
        not_open.sort_unstable();
        Ok(CollectionNames { open, not_open })
    }

    /// The collection `name`, whatever its kind, for a statement.
    ///
    /// # Errors
    ///
    /// Those of [`Database::find_collection`].
    pub(super) fn resolve_collection(&self, name: &str) -> Result<Collection> {
        self.find_with(name, || self.handle(name))
    }

    fn find_as<C: Kind>(&self, name: &str) -> Result<C> {
        self.find_with(name, || self.registered(name))
    }

    /// What `registered` gives of the collection `name`, opened first if it is
    /// on disk only.
    fn find_with<C>(&self, name: &str, registered: impl Fn() -> Option<C>) -> Result<C> {
        if let Some(found) = registered() {
            return Ok(found);
        }
        self.open_by_name(name)?;
        registered().ok_or_else(|| Error::CollectionNotFound(name.to_string()))
    }

    /// The registry is let go before the caller goes on: the open of a
    /// collection writes to it.
    fn registered<C: Kind>(&self, name: &str) -> Option<C> {
        C::registry(self).read().get(name).cloned()
    }

    /// Opens the collection `name` and registers it, unless it is registered,
    /// holding the name's lock across the look and the open (the `names`
    /// field).
    ///
    /// Without the lock, two lookups of one name would both find it in no
    /// registry and both open its directory: two handles over one set of files.
    /// So would a lookup and the create that is writing the collection, or the
    /// delete that is removing it.
    ///
    /// The directory is claimed for the name before it is opened (the
    /// `open_dirs` field). One that another name holds — a link to it, or
    /// another spelling of its name on a file system that folds case — is not
    /// opened a second time, which the log says once for the name and its
    /// holder.
    fn open_by_name(&self, name: &str) -> Result<()> {
        let not_found = || Error::CollectionNotFound(name.to_string());
        self.collection_dir(name).map_err(|_| not_found())?;
        let _opening = self.names.lock(name);
        if self.collection_exists_in_registry(name) {
            return Ok(());
        }
        #[cfg(test)]
        super::open_hooks::reached(super::open_hooks::At::Claiming);
        match self.open_any_from_disk(name) {
            OnDisk::Opened => Ok(()),
            OnDisk::Unopenable(Unopened::InUse) => Err(Error::CollectionInUse(name.to_string())),
            OnDisk::OpenAs(holder) => {
                self.log_refusal(name, &holder, || {
                    format!("its directory is open as collection '{holder}'")
                });
                Err(not_found())
            }
            OnDisk::Nothing | OnDisk::Unopenable(Unopened::Damaged(_)) => Err(not_found()),
        }
    }
}

#[cfg(test)]
#[path = "lookup_tests.rs"]
mod tests;
