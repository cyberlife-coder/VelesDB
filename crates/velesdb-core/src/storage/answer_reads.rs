//! What an answer reads of a row.
//!
//! A row the answer depends on, which is there and cannot be read, is an
//! error. It is not an absent row: the answer would miss it without a word.
//! It is not a row without a payload either: a caller that writes back what
//! it read would remove the payload, and a `WHERE field IS NULL` would find
//! the row. An index built from the payloads follows a rule of its own
//! (`collection::core::row_reads::payload_to_index`).

use std::cell::Cell;
use std::io;

use serde_json::Value;

use super::{MmapStorage, PayloadStorage, VectorSliceGuard, VectorStorage};
use crate::error::Result;

/// The payload of `id`, `None` when it has none.
///
/// # Errors
///
/// That of a payload that is there and cannot be read ([`unread`]).
pub(crate) fn payload_of(payloads: &dyn PayloadStorage, id: u64) -> Result<Option<Value>> {
    Ok(payloads
        .retrieve(id)
        .map_err(|error| unread("payload", id, &error))?)
}

/// The vector of `id`, `None` when it has none.
///
/// # Errors
///
/// As [`payload_of`].
pub(crate) fn vector_of(vectors: &dyn VectorStorage, id: u64) -> Result<Option<Vec<f32>>> {
    Ok(vectors
        .retrieve(id)
        .map_err(|error| unread("vector", id, &error))?)
}

/// The vector of `id` where it is stored, `None` when it has none.
///
/// # Errors
///
/// As [`payload_of`].
pub(crate) fn vector_ref_of(
    vectors: &MmapStorage,
    id: u64,
) -> Result<Option<VectorSliceGuard<'_>>> {
    Ok(vectors
        .retrieve_ref(id)
        .map_err(|error| unread("vector", id, &error))?)
}

/// The error of an answer that needs the `what` of row `id`, which cannot be
/// read. It does not name the row: the caller may have asked for others, or
/// have no right to know of it. The log names it.
pub(crate) fn unread(what: &str, id: u64, error: &io::Error) -> io::Error {
    tracing::warn!(id, %error, "a {what} that is there cannot be read");
    io::Error::new(
        error.kind(),
        format!(
            "the {what} of a row cannot be read: {error}. The log names the row: \
             write it again, or delete it by its id"
        ),
    )
}

/// The first error met by reads that have none to give: those of a closure
/// that answers yes or no, or of a memo. Whoever makes the answer asks
/// [`Self::settle`] before it gives it.
#[derive(Default)]
pub(crate) struct FirstError(Cell<Option<crate::error::Error>>);

impl FirstError {
    /// What was read; the default, and the error kept, when it was not.
    pub(crate) fn keep<T: Default>(&self, read: Result<T>) -> T {
        read.unwrap_or_else(|error| {
            self.0.set(Some(self.0.take().unwrap_or(error)));
            T::default()
        })
    }

    /// # Errors
    ///
    /// The first error kept since the last call.
    pub(crate) fn settle(&self) -> Result<()> {
        self.0.take().map_or(Ok(()), Err)
    }
}
