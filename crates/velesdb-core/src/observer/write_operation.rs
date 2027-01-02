//! The writes an observer is asked about, each with its name and its hook.

use super::DatabaseObserver;
use crate::Result;

/// A write the observer may refuse, asked about with
/// [`Database::authorize_write`](crate::Database::authorize_write).
///
/// It is the one table of what the observer hears: a `VelesQL` statement and
/// a write made without one name the same operation, so a policy on one is a
/// policy on both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum WriteOperation {
    /// Rows stated whole, `INSERT`.
    Insert,
    /// Rows stated whole, stored over those of their ids, `UPSERT`.
    Upsert,
    /// Fields of rows the caller chooses, `UPDATE`.
    Update,
    /// The removal of rows the caller chooses, `DELETE`. Under a row scope
    /// only the rows it keeps are removed:
    /// [`Database::delete_points`](crate::Database::delete_points) asks that
    /// too.
    Delete,
    /// An edge, `INSERT_EDGE`.
    InsertEdge,
    /// The removal of an edge, `DELETE_EDGE`. It reads the graph, which is
    /// asked about apart.
    DeleteEdge,
    /// The payload of a graph node, `INSERT_NODE`.
    InsertNode,
    /// A new collection, `CREATE`.
    Create,
    /// The end of a collection, `DROP`.
    Drop,
    /// A new index, `CREATE_INDEX`.
    CreateIndex,
    /// The end of an index, `DROP_INDEX`.
    DropIndex,
    /// The statistics of a collection, computed and stored, `ANALYZE`.
    Analyze,
    /// The removal of every row, `TRUNCATE`.
    Truncate,
    /// The settings of a collection, or the layout of what it stores,
    /// `ALTER`. A `TRAIN QUANTIZER` is one. The last one: the table of names is checked against it.
    Alter,
}

/// The method of the observer a write is asked through.
#[derive(Clone, Copy)]
enum Hook {
    /// [`DatabaseObserver::on_dml_mutation_request`].
    Dml,
    /// [`DatabaseObserver::on_ddl_request`].
    Ddl,
}

/// The hook and the name of each operation, in the order of the enum.
const ASKED_AS: [(Hook, &str); 14] = [
    (Hook::Dml, "INSERT"),
    (Hook::Dml, "UPSERT"),
    (Hook::Dml, "UPDATE"),
    (Hook::Dml, "DELETE"),
    (Hook::Dml, "INSERT_EDGE"),
    (Hook::Dml, "DELETE_EDGE"),
    (Hook::Dml, "INSERT_NODE"),
    (Hook::Ddl, "CREATE"),
    (Hook::Ddl, "DROP"),
    (Hook::Ddl, "CREATE_INDEX"),
    (Hook::Ddl, "DROP_INDEX"),
    (Hook::Ddl, "ANALYZE"),
    (Hook::Ddl, "TRUNCATE"),
    (Hook::Ddl, "ALTER"),
];

/// The table goes as far as the last operation: one added without its name
/// does not compile.
const _: () = assert!(ASKED_AS.len() == WriteOperation::Alter as usize + 1);

impl WriteOperation {
    /// The name the observer receives.
    #[must_use]
    pub const fn name(self) -> &'static str {
        ASKED_AS[self as usize].1
    }

    /// Asks `observer` whether this may be done to `collection`.
    pub(crate) fn ask(self, observer: &dyn DatabaseObserver, collection: &str) -> Result<()> {
        match ASKED_AS[self as usize] {
            (Hook::Dml, name) => observer.on_dml_mutation_request(name, collection),
            (Hook::Ddl, name) => observer.on_ddl_request(name, collection),
        }
    }
}
