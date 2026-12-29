//! Typed collection resolver for CLI commands.
//!
//! Provides type-safe dispatch over the three collection kinds
//! (Vector, Graph, Metadata) so that CLI commands can display
//! type-specific details and call the correct APIs.

use velesdb_core::{
    AnyCollection, CollectionNames, Database, Error, GraphCollection, MetadataCollection,
    VectorCollection,
};

use crate::repl_commands::CommandResult;

/// A typed handle to one of the three collection kinds.
pub enum TypedCollection {
    Vector(VectorCollection),
    Graph(GraphCollection),
    Metadata(MetadataCollection),
}

/// The collection `name`, as its typed variant.
///
/// Delegates to core's [`Database::find_collection`], the one lookup every
/// surface shares. `AnyCollection` is `#[non_exhaustive]`: a kind core adds
/// later is one the CLI cannot show, and is not found.
///
/// # Errors
///
/// `VELES-002` when there is none, `VELES-041` when another process has it open.
pub fn find_collection(db: &Database, name: &str) -> Result<TypedCollection, Error> {
    match db.find_collection(name)? {
        AnyCollection::Vector(c) => Ok(TypedCollection::Vector(c)),
        AnyCollection::Graph(c) => Ok(TypedCollection::Graph(c)),
        AnyCollection::Metadata(c) => Ok(TypedCollection::Metadata(c)),
        _ => Err(Error::CollectionNotFound(name.to_string())),
    }
}

/// [`find_collection`] without the reason.
#[must_use]
pub fn resolve_collection(db: &Database, name: &str) -> Option<TypedCollection> {
    find_collection(db, name).ok()
}

/// Why a lookup of a collection, a `kind` of one, gave none: it is not there, or
/// another process has it open.
#[must_use]
pub fn why_not_given(error: &Error, kind: &str) -> String {
    match error {
        Error::CollectionNotFound(name) => format!("{kind} '{name}' not found"),
        in_use => in_use.to_string(),
    }
}

/// [`why_not_given`], as a REPL command answers it.
pub(crate) fn refused(error: &Error, kind: &str) -> CommandResult {
    CommandResult::Error(why_not_given(error, kind))
}

/// Refuses what works on every collection of the database while another process
/// has one open: that one would be left out, or read while it is written.
///
/// # Errors
///
/// `VELES-041`, naming the first; the error of the look at the data directory.
pub fn refuse_if_one_is_in_use(db: &Database) -> anyhow::Result<()> {
    for name in db.collection_names()?.not_open {
        if let Err(in_use @ Error::CollectionInUse(_)) = db.find_collection(&name) {
            return Err(in_use.into());
        }
    }
    Ok(())
}

/// Says on stderr, whatever the output format, which collections a list of
/// `names` does not show.
pub fn name_those_not_open(names: &CollectionNames) {
    if let Some(note) = note_of_those_not_open(names) {
        eprintln!("{note}");
    }
}

/// The sentence that names the collections that are not open, `None` when there
/// is none.
#[must_use]
pub fn note_of_those_not_open(names: &CollectionNames) -> Option<String> {
    let not_open = names.not_open.join(", ");
    (!not_open.is_empty()).then(|| {
        format!(
            "Not shown: {not_open}. Open in another process, not opened yet, or damaged: ask for \
             one by its name"
        )
    })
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
