//! Typed collection resolver for CLI commands.
//!
//! Provides type-safe dispatch over the three collection kinds
//! (Vector, Graph, Metadata) so that CLI commands can display
//! type-specific details and call the correct APIs.

use velesdb_core::{
    AnyCollection, Database, GraphCollection, MetadataCollection, VectorCollection,
};

/// A typed handle to one of the three collection kinds.
pub enum TypedCollection {
    Vector(VectorCollection),
    Graph(GraphCollection),
    Metadata(MetadataCollection),
}

/// Resolves a collection name to its typed variant.
///
/// Delegates to core's [`Database::get_any_collection`], the one registry
/// walk (Vector → Graph → Metadata) every surface shares. `AnyCollection` is
/// `#[non_exhaustive]`: a variant core adds later maps to `None` here —
/// matching the prior behaviour for a kind the CLI cannot dispatch — rather
/// than being silently reachable.
///
/// Returns `None` if the collection does not exist in any registry.
#[must_use]
pub fn resolve_collection(db: &Database, name: &str) -> Option<TypedCollection> {
    match db.get_any_collection(name)? {
        AnyCollection::Vector(c) => Some(TypedCollection::Vector(c)),
        AnyCollection::Graph(c) => Some(TypedCollection::Graph(c)),
        AnyCollection::Metadata(c) => Some(TypedCollection::Metadata(c)),
        _ => None,
    }
}

/// Why the collection `name`, a `kind` of one, was not given by a getter: it is
/// not there, or another process has it open.
#[must_use]
pub fn missing(db: &Database, name: &str, kind: &str) -> String {
    match db.missing_collection(name) {
        velesdb_core::Error::CollectionNotFound(_) => format!("{kind} '{name}' not found"),
        in_use => in_use.to_string(),
    }
}

/// Refuses what works on every collection of the database while another process
/// has one open: that one would be left out, or read while it is written.
///
/// # Errors
///
/// `VELES-041`, naming the first; the error of the look at the data directory.
pub fn refuse_if_one_is_in_use(db: &Database) -> anyhow::Result<()> {
    match db.collections_in_use()?.into_iter().next() {
        Some(name) => Err(velesdb_core::Error::CollectionInUse(name).into()),
        None => Ok(()),
    }
}

/// Says on stderr, whatever the output format, which collections a list of the
/// database leaves out because another process has them open.
///
/// # Errors
///
/// The error of the look at the data directory.
pub fn name_those_in_use(db: &Database) -> anyhow::Result<()> {
    if let Some(note) = note_of_those_in_use(&db.collections_in_use()?) {
        eprintln!("{note}");
    }
    Ok(())
}

/// The sentence that names `in_use`, `None` when there is none.
#[must_use]
pub fn note_of_those_in_use(in_use: &[String]) -> Option<String> {
    let names = in_use.join(", ");
    (!in_use.is_empty()).then(|| format!("Open in another process, not shown: {names}"))
}

/// Returns a human-readable label for the collection type.
///
/// Falls back to `"unknown"` if the collection is not found in any typed registry.
#[must_use]
pub fn collection_type_label(db: &Database, name: &str) -> &'static str {
    match db.get_any_collection(name) {
        Some(AnyCollection::Vector(_)) => "Vector",
        Some(AnyCollection::Graph(_)) => "Graph",
        Some(AnyCollection::Metadata(_)) => "Metadata",
        _ => "unknown",
    }
}

#[cfg(test)]
#[path = "collection_helpers_tests.rs"]
mod collection_helpers_tests;
