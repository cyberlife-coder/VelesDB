//! The `search.max_results` ceiling at the memory API (#2591): the rows a
//! caller asks a memory read for are admitted with the rule every typed
//! search uses ([`crate::guardrails`] owns it) — refused above the ceiling,
//! never cut. The over-fetch a read makes to survive TTL eviction and filter
//! misses, and the memory's own maintenance reads, stay internal and are
//! never checked.

use super::error::AgentMemoryError;
use super::memory_helpers::get_collection;
use crate::collection::Collection;
use crate::Database;

/// `name`'s collection once `rows`, the rows the caller asked for, is
/// within the ceiling the `Database` pushed into it.
pub(super) fn admitted(
    db: &Database,
    name: &str,
    rows: usize,
) -> Result<Collection, AgentMemoryError> {
    let collection = get_collection(db, name)?;
    collection.admit_result_rows(rows)?;
    Ok(collection)
}
