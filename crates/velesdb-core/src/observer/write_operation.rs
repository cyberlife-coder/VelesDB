//! The writes an observer is asked about, each with its name and its hook.

use super::DatabaseObserver;
use crate::Result;

/// A write the observer may refuse, asked about with
/// [`Database::authorize_write`](crate::Database::authorize_write).
///
/// Its constants are all there are, and the one list of what the observer
/// hears: a `VelesQL` statement and a write made without one name the same
/// operation, so a policy on one is a policy on both. More may be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WriteOperation {
    hook: Hook,
    name: &'static str,
}

/// The method of the observer a write is asked through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Hook {
    /// [`DatabaseObserver::on_dml_mutation_request`].
    Dml,
    /// [`DatabaseObserver::on_ddl_request`].
    Ddl,
}

impl WriteOperation {
    /// Rows stated whole, `INSERT`.
    pub const INSERT: Self = Self::dml("INSERT");
    /// Rows stated whole, stored over those of their ids, `UPSERT`.
    pub const UPSERT: Self = Self::dml("UPSERT");
    /// Fields of rows the caller chooses, `UPDATE`.
    pub const UPDATE: Self = Self::dml("UPDATE");
    /// The removal of rows the caller chooses, `DELETE`. Under a row scope
    /// only the rows it keeps are removed:
    /// [`Database::delete_points`](crate::Database::delete_points) asks that
    /// too.
    pub const DELETE: Self = Self::dml("DELETE");
    /// An edge, `INSERT_EDGE`.
    pub const INSERT_EDGE: Self = Self::dml("INSERT_EDGE");
    /// The removal of an edge, `DELETE_EDGE`. It reads the graph, which is
    /// asked about apart.
    pub const DELETE_EDGE: Self = Self::dml("DELETE_EDGE");
    /// The payload of a graph node, `INSERT_NODE`.
    pub const INSERT_NODE: Self = Self::dml("INSERT_NODE");
    /// A new collection, `CREATE`.
    pub const CREATE: Self = Self::ddl("CREATE");
    /// The end of a collection, `DROP`.
    pub const DROP: Self = Self::ddl("DROP");
    /// A new index, `CREATE_INDEX`.
    pub const CREATE_INDEX: Self = Self::ddl("CREATE_INDEX");
    /// The end of an index, `DROP_INDEX`.
    pub const DROP_INDEX: Self = Self::ddl("DROP_INDEX");
    /// The statistics of a collection, computed and stored, `ANALYZE`.
    pub const ANALYZE: Self = Self::ddl("ANALYZE");
    /// The removal of every row, `TRUNCATE`.
    pub const TRUNCATE: Self = Self::ddl("TRUNCATE");
    /// The settings of a collection, or the layout of what it stores,
    /// `ALTER`. A `TRAIN QUANTIZER` is one.
    pub const ALTER: Self = Self::ddl("ALTER");

    const fn dml(name: &'static str) -> Self {
        Self {
            hook: Hook::Dml,
            name,
        }
    }

    const fn ddl(name: &'static str) -> Self {
        Self {
            hook: Hook::Ddl,
            name,
        }
    }

    /// The name the observer receives.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.name
    }

    /// Asks `observer` whether this may be done to `collection`.
    pub(crate) fn ask(self, observer: &dyn DatabaseObserver, collection: &str) -> Result<()> {
        match self.hook {
            Hook::Dml => observer.on_dml_mutation_request(self.name, collection),
            Hook::Ddl => observer.on_ddl_request(self.name, collection),
        }
    }
}
