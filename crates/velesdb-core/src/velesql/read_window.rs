//! A statement as a read: the `LIMIT` it states, and the one a client may
//! add to a read written without one. The result ceiling
//! (`guardrails::result_ceiling`) measures reads by the first; the CLI REPL
//! writes its session default by the second.

use super::ast::{DmlStatement, Query, SelectStatement};

/// Where a read states its `LIMIT`.
#[derive(Clone, Copy)]
enum ReadSlot {
    /// `SELECT EDGES ... LIMIT`.
    Edges,
    /// A MATCH `RETURN ... LIMIT`.
    Return,
    /// The window of a SELECT, or of a compound (its last operand).
    Window,
}

impl Query {
    /// The `LIMIT` this statement states as a read — the window of a SELECT
    /// or a compound, the `RETURN` of a MATCH, the `LIMIT` of
    /// `SELECT EDGES` — `Some(None)` for a read written without one, `None`
    /// for a statement that hands back no read rows: a write, SHOW,
    /// DESCRIBE, EXPLAIN, DDL, TRAIN, FLUSH.
    #[must_use]
    pub fn read_limit(&self) -> Option<Option<u64>> {
        Some(match (self.read_slot()?, &self.dml, &self.match_clause) {
            (ReadSlot::Edges, Some(DmlStatement::SelectEdges(edges)), _) => edges.limit,
            (ReadSlot::Return, _, Some(clause)) => clause.return_clause.limit,
            _ => self.window().limit,
        })
    }

    /// The `LIMIT` a client may write into this read when it states none, at
    /// most `wanted`: `None` when it states one, is no read
    /// ([`Self::read_limit`]), is a scalar aggregate (one row, no window),
    /// or is refused as written. Never one that turns the statement into a
    /// refusal: a page that holds its leading rows
    /// ([`SelectStatement::page_materialises`]) reads at most down to row
    /// [`MAX_SELECT_LIMIT`](super::MAX_SELECT_LIMIT).
    #[must_use]
    pub fn default_read_limit(&self, wanted: u64) -> Option<u64> {
        if self.read_limit()?.is_some() {
            return None;
        }
        match self.read_slot()? {
            ReadSlot::Edges | ReadSlot::Return => Some(wanted),
            ReadSlot::Window => self.default_window_limit(wanted),
        }
    }

    /// Writes `limit` into the `LIMIT` of this read
    /// ([`Self::read_limit`]); a statement that is no read is left as it is.
    pub fn set_read_limit(&mut self, limit: u64) {
        let Some(slot) = self.read_slot() else {
            return;
        };
        match (slot, &mut self.dml, &mut self.match_clause) {
            (ReadSlot::Edges, Some(DmlStatement::SelectEdges(edges)), _) => {
                edges.limit = Some(limit);
            }
            (ReadSlot::Return, _, Some(clause)) => clause.return_clause.limit = Some(limit),
            _ => match self.compound.as_mut().and_then(|c| c.operations.last_mut()) {
                Some((_, last)) => last.limit = Some(limit),
                None => self.select.limit = Some(limit),
            },
        }
    }

    /// [`Self::default_read_limit`] for a SELECT or compound window.
    fn default_window_limit(&self, wanted: u64) -> Option<u64> {
        let window = self.window();
        if window.is_aggregation_query() && window.group_by.is_none() {
            return None;
        }
        if !window.page_materialises() {
            return Some(wanted);
        }
        let as_written = if self.compound.is_some() {
            window.operand_limit(super::MAX_SELECT_LIMIT)
        } else {
            super::DEFAULT_SELECT_LIMIT
        };
        let room = super::MAX_SELECT_LIMIT.checked_sub(window.offset.unwrap_or(0))?;
        (as_written <= room).then(|| wanted.min(room))
    }

    fn read_slot(&self) -> Option<ReadSlot> {
        let control = self.admin.is_some()
            || self.introspection.is_some()
            || self.ddl.is_some()
            || self.train.is_some();
        match (control, &self.dml, &self.match_clause) {
            (true, _, _) => None,
            (false, Some(DmlStatement::SelectEdges(_)), _) => Some(ReadSlot::Edges),
            (false, Some(_), _) => None,
            (false, None, Some(_)) => Some(ReadSlot::Return),
            (false, None, None) => Some(ReadSlot::Window),
        }
    }

    /// The SELECT whose clauses are the window: the last operand of a
    /// compound, else the SELECT.
    fn window(&self) -> &SelectStatement {
        self.compound
            .as_ref()
            .and_then(|c| c.operations.last())
            .map_or(&self.select, |(_, last)| last)
    }
}

#[cfg(test)]
#[path = "read_window_tests.rs"]
mod tests;
