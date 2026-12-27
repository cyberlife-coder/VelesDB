//! Steps that run to the end: each runs whatever an earlier one did, and
//! the first error is returned once all have run.
//!
//! The one owner of that rule for the operations that must not stop half
//! way once they changed something: a flush, which is how a collection
//! reaches disk — on shutdown the last chance to — and a delete, once it
//! removed a row, whose later steps bring every index in line with what
//! storage then holds.

use crate::error::{Error, Result};

/// The steps of one operation that runs to its end. See the module
/// documentation.
#[must_use = "the first error is returned by `finish`"]
pub(crate) struct RunToEnd {
    operation: &'static str,
    first_error: Option<Error>,
}

impl RunToEnd {
    /// The steps of `operation`, the name a failed step is logged under.
    pub(crate) const fn new(operation: &'static str) -> Self {
        Self {
            operation,
            first_error: None,
        }
    }

    /// Records `result` of the step `name`; returns whether it succeeded.
    /// A failure is logged at `warn` and kept when it is the first.
    pub(crate) fn run(&mut self, name: &str, result: Result<()>) -> bool {
        match result {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("{}: {name} failed: {e}", self.operation);
                self.first_error.get_or_insert(e);
                false
            }
        }
    }

    /// The first error any step returned.
    pub(crate) fn finish(self) -> Result<()> {
        self.first_error.map_or(Ok(()), Err)
    }
}
