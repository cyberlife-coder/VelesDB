//! The read gate's one choke point for a `VelesQL` statement.
//!
//! A statement can read more than the collection its `FROM` names: each
//! operand of a set operation, a JOIN's secondary collection, the collection a
//! `MATCH` or an aggregate reaches through the `_collection` parameter, the
//! `@collection` a `MATCH` node is enriched from, the graph a `MATCH`
//! predicate of a `WHERE` walks, the graph `SELECT EDGES` lists.
//! [`Database::authorize_statement`] asks the observer about each of them and
//! folds what it answers into the statement. The executors that read on a
//! statement's behalf take the [`AuthorizedQuery`] it returns, and that method
//! is the type's only constructor, so a read that skips the gate does not
//! compile.
//!
//! Each decision is enforced where it can be:
//!
//! * `Deny(err)` aborts the statement with exactly `err`;
//! * a scope filter on a collection the statement filters row by row — the
//!   collection it reads first, and each set-operation operand — narrows the
//!   rows read of it, before anything the statement writes sees them: joined
//!   to the `WHERE` of a select on that one table, and, beside a JOIN, whose
//!   `WHERE` holds on joined rows, to the read of its `FROM` side
//!   ([`AuthorizedQuery::scope_of`]). The answer is the one the statement
//!   gives over a copy of the collection holding only the rows in scope;
//! * a scope filter on a read that has no row filter to compose into (a graph
//!   traversal, by a `MATCH` statement or a `MATCH` predicate of a `WHERE`,
//!   whose nodes and edges are no row of the statement, a JOIN's secondary
//!   collection, `@collection` enrichment, `SELECT EDGES`) refuses the
//!   statement with [`Error::Config`] rather than run it unscoped — what the
//!   server's graph endpoints and the Python binding already answer.
//!
//! A write that selects the rows it writes reads them, so the same gate
//! decides it before anything is written: a denial refuses an `UPDATE` or a
//! `DELETE`, and a scope joins its `WHERE`, so a row outside it is neither
//! written nor counted — to the caller it is not there. Nor is a row whose
//! payload cannot be read, which no scope can be shown to keep
//! ([`Database::unread_written_row`]). The edge a `DELETE EDGE` removes is a graph read, decided as `SELECT EDGES` is. A write that
//! states its rows selects none; what it returns of them is decided by
//! [`Database::readable_unscoped`].
//!
//! What a statement reads is one walk's answer, [`Query::read_sites`] —
//! the same walk [`Query::read_collections`] lists and the scalar-subquery
//! resolver finds its subqueries by — so the gate decides exactly the
//! collections a statement is listed as reading. An executing statement's
//! scalar subqueries are not decided here: they are resolved before the
//! statement reaches the gate, each through [`Database::execute_query`] or
//! [`Database::execute_aggregate`], so each one is decided by its own
//! collection's answer. A plan-only `EXPLAIN` decides them here, unscoped,
//! with every other collection the statement reads.
//!
//! However a statement reaches a collection, the observer is consulted about
//! each `(collection, operation)` **once per statement** (issue #2588): a
//! self-JOIN, a set operation over one collection, a `MATCH` naming one
//! `@collection` twice, a scalar subquery on the outer collection, or the
//! plan read an `EXPLAIN`/`EXPLAIN ANALYZE` makes ahead of the row read all
//! replay the first answer through [`GateDecisions`], so a logging or
//! metering observer never sees the same collection decided twice.

use std::borrow::Cow;
use std::collections::HashMap;

use crate::collection::UnreadRow;
use crate::observer::{AccessScope, QueryOperationKind, WriteOperation};
use crate::velesql::{CompoundQuery, Condition, DmlStatement, Query, ReadSite, SelectStatement};
use crate::{Error, Result};

use super::operation_kind::{
    derive_operation_kind, derive_select_operation_kind, site_operation_kind,
};
use super::query_engine::RawGateOutcome;
use super::Database;

/// The parameters a statement executes with.
type Params = HashMap<String, serde_json::Value>;

/// A statement the read gate has admitted, together with the collection it
/// reads first. Every scope the observer returned is folded into it, but for
/// the one on the `FROM` side of a JOIN, which the executor of the JOIN asks
/// for ([`scope_of`](Self::scope_of)).
///
/// Built only by [`Database::authorize_statement`]. The executors that read
/// collection data for a statement take this type rather than a [`Query`],
/// and they resolve the collection to read from [`target`](Self::target), the
/// name the gate decided on — never by deriving it again.
pub(super) struct AuthorizedQuery<'q> {
    query: Cow<'q, Query>,
    target: Option<&'q str>,
    /// What the gate decided, `None` when no observer decides anything.
    decisions: Option<&'q GateDecisions>,
}

impl<'q> AuthorizedQuery<'q> {
    /// The statement to execute, narrowed by every scope the gate applied.
    pub(super) fn query(&self) -> &Query {
        &self.query
    }

    /// The collection the statement reads first
    /// ([`crate::velesql::collection_target`]: its `FROM`, else a top-level
    /// MATCH's `_collection`), else none — and a statement with none is
    /// refused by its executor before anything is read
    /// ([`Database::resolve_read_target`]).
    pub(super) fn target(&self) -> Option<&'q str> {
        self.target
    }

    /// The scope on the rows `select`, one of the statement's own with a
    /// JOIN, reads of its `FROM` collection, their columns written as the
    /// row's own; `None` when it reads them all.
    ///
    /// # Errors
    ///
    /// [`Error::Config`] when the gate decided no such read: it does not run
    /// unscoped.
    pub(super) fn scope_of(&self, select: &SelectStatement) -> Result<Option<Condition>> {
        let Some(decisions) = self.decisions else {
            return Ok(None);
        };
        match decisions.find(&select.from, derive_select_operation_kind(select)) {
            Some(StoredDecision::Allow) => Ok(None),
            Some(StoredDecision::Scope(scope)) => Ok(scope
                .filter
                .map(|filter| crate::velesql::resolve_base_qualifiers(&filter, &select.from))),
            None => Err(Error::Config(format!(
                "the read gate decided no read of '{}' for this statement; refusing to run it \
                 unscoped",
                select.from
            ))),
        }
    }

    /// The statement as the gate handed it back, borrowed when nothing was
    /// narrowed — what the zero-overhead tests inspect.
    #[cfg(test)]
    pub(super) fn into_query(self) -> Cow<'q, Query> {
        self.query
    }
}

/// AND-composes `filter` into a `WHERE` slot. The existing predicate stays the
/// left operand and is never rewritten, so the composition can only narrow.
pub(super) fn narrow_where(slot: &mut Option<Condition>, filter: Condition) {
    *slot = Some(match slot.take() {
        Some(existing) => Condition::And(Box::new(existing), Box::new(filter)),
        None => filter,
    });
}

/// The read gate's per-statement decision memo (issue #2588).
///
/// One statement can reach the same `(collection, operation)` consultation
/// more than once — see the module documentation. The observer is asked only
/// the first time; later consultations replay the recorded answer, so the
/// statement sees one policy snapshot and a logging/metering observer sees
/// each collection decided once. Created at each statement entry point
/// (`execute_query`, `execute_aggregate`, `explain_query` /
/// `explain_query_with_params`, `explain_analyze_query`) and threaded through
/// the gate; a fresh empty memo also serves call sites that consult once per
/// invocation.
///
/// Only `Allow` and `Scope` outcomes are recorded: a `Deny` or an observer
/// failure aborts the statement on first sight, so nothing downstream could
/// consult the same collection again.
#[derive(Debug, Default)]
pub(super) struct GateDecisions {
    /// Linear memo: a statement reads a handful of collections, so a scan
    /// beats a `HashMap` (and spares `QueryOperationKind` a public `Hash`).
    decided: std::cell::RefCell<Vec<(String, QueryOperationKind, StoredDecision)>>,
}

/// A replayable gate answer. `Deny` is absent by construction — see
/// [`GateDecisions`].
#[derive(Debug, Clone)]
enum StoredDecision {
    /// The read was allowed unmodified.
    Allow,
    /// The read was allowed narrowed by this scope.
    Scope(AccessScope),
}

impl StoredDecision {
    /// The recorded answer as a fresh [`RawGateOutcome`].
    fn replay(&self) -> RawGateOutcome {
        match self {
            Self::Allow => RawGateOutcome::Allow,
            Self::Scope(scope) => RawGateOutcome::Scope(scope.clone()),
        }
    }
}

impl GateDecisions {
    /// The recorded answer for `(collection, operation)`, when this statement
    /// already decided it.
    fn find(&self, collection: &str, operation: QueryOperationKind) -> Option<StoredDecision> {
        self.decided
            .borrow()
            .iter()
            .find(|(name, op, _)| name == collection && *op == operation)
            .map(|(_, _, decision)| decision.clone())
    }

    /// Records an `Allow`/`Scope` outcome; a `Deny` aborts the statement and
    /// is never replayed, so it is not stored.
    fn record(&self, collection: &str, operation: QueryOperationKind, outcome: &RawGateOutcome) {
        let stored = match outcome {
            RawGateOutcome::Allow => StoredDecision::Allow,
            RawGateOutcome::Scope(scope) => StoredDecision::Scope(scope.clone()),
            RawGateOutcome::Deny(_) => return,
        };
        self.decided
            .borrow_mut()
            .push((collection.to_string(), operation, stored));
    }
}

/// Refuses a scope one of whose columns is qualified with a collection that
/// `select` joins (fail closed, `VELES-009`). A scope is a predicate on the
/// *scoped* collection's own rows, and is read on them alone: a policy that
/// names another collection meant rows this read cannot narrow.
fn require_own_columns(select: &SelectStatement, scope: &Condition) -> Result<()> {
    use crate::velesql::condition_tree::{any_subtree, leaf_column};
    let qualifies = |table: &str| {
        any_subtree(scope, &|leaf| {
            let column = leaf_column(leaf).and_then(|column| column.split_once('.'));
            column.is_some_and(|(qualifier, _)| qualifier == table)
        })
    };
    match select.joins.iter().find(|join| qualifies(&join.table)) {
        None => Ok(()),
        Some(join) => Err(Error::Config(format!(
            "observer scope on '{}' has a column of '{}', a JOIN table; a scope must predicate on \
             the scoped collection's own rows (unqualified payload paths) — refusing to run \
             unscoped",
            select.from, join.table
        ))),
    }
}

impl Database {
    /// Puts a statement through the read gate: asks the observer about every
    /// collection the statement reads and enforces each answer (see the
    /// module documentation), returning the statement to execute.
    ///
    /// With no observer registered this is a single `Option` check and the
    /// statement comes back borrowed. Statements that read nothing (DDL, an
    /// `INSERT`, admin, TRAIN) carry their own gates and come back borrowed
    /// too.
    ///
    /// # Errors
    ///
    /// The observer's `Deny` error, its own failure, or [`Error::Config`] for
    /// a scope the read it narrows has no way to apply.
    pub(super) fn authorize_statement<'q>(
        &self,
        query: &'q Query,
        params: &'q Params,
        decisions: &'q GateDecisions,
    ) -> Result<AuthorizedQuery<'q>> {
        let target = crate::velesql::collection_target(query, params)?;
        let admitted = |query| AuthorizedQuery {
            query,
            target,
            decisions: self.observer.is_some().then_some(decisions),
        };
        // No observer: the zero-overhead fast path.
        if self.observer.is_none() {
            return Ok(admitted(Cow::Borrowed(query)));
        }
        if let Some(dml) = &query.dml {
            return self
                .authorize_dml(query, dml, decisions)
                .map(|narrowed| admitted(narrowed.map_or(Cow::Borrowed(query), Cow::Owned)));
        }
        if self.decided_unscoped(query, params, target, decisions)? {
            return Ok(admitted(Cow::Borrowed(query)));
        }
        self.authorize_select(query, target, decisions)
            .map(admitted)
    }

    /// Decides a statement no scope narrows — the statement an `EXPLAIN`
    /// carries, a statement off the read path (its sites only), a `MATCH` —
    /// and says whether it did: `false` leaves a `SELECT` to
    /// [`Self::authorize_select`], which narrows it. A DML statement never
    /// gets here ([`Self::authorize_dml`]).
    fn decided_unscoped(
        &self,
        query: &Query,
        params: &Params,
        target: Option<&str>,
        decisions: &GateDecisions,
    ) -> Result<bool> {
        if let Some(inner) = query.explained() {
            self.authorize_unscoped_statement(inner, params, decisions)?;
        } else if !Self::is_read_path(query) {
            self.authorize_sites(query, false, decisions)?;
        } else if query.is_match_query() {
            self.authorize_match_target(target, decisions)?;
            self.authorize_sites(query, false, decisions)?;
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Decides every read a DML statement makes: the scope of the rows an
    /// `UPDATE` or a `DELETE` selects joins its `WHERE`, every other read has
    /// no scope channel ([`unscoped_read`]). Returns the narrowed statement,
    /// `None` when no scope narrowed it.
    fn authorize_dml(
        &self,
        query: &Query,
        dml: &DmlStatement,
        decisions: &GateDecisions,
    ) -> Result<Option<Query>> {
        let mut narrowed = None;
        for site in query.read_sites() {
            self.authorize_site(&site, false, decisions)?;
            if let ReadSite::WrittenRows(table) = site {
                let scope = self.scope_filter(table, site_operation_kind(&site), decisions)?;
                narrowed = scope.map(|scope| narrow_written_rows(dml, table, &scope));
            }
        }
        Ok(narrowed.map(|dml| Query {
            dml: Some(dml),
            ..query.clone()
        }))
    }

    /// Whether the observer lets the caller read every row of `collection`:
    /// asked before a write whose answer would tell more of the rows than the
    /// write states, as how many an index was rebuilt over. A read that is
    /// denied, or narrowed to some rows, answers `false`.
    ///
    /// With no observer registered this is `true`, and asks nothing.
    ///
    /// # Errors
    ///
    /// The observer's own failure.
    pub fn reads_every_row(&self, collection: &str) -> Result<bool> {
        self.readable_unscoped(collection, &GateDecisions::default())
    }

    /// Whether the caller may read `collection` with no scope: what a write
    /// returns of its target beyond what the statement itself states — the
    /// rows an `INSERT` left stored, how many rows a `TRUNCATE` removed — is
    /// a read of it, returned only then. Asked before the write runs, so no
    /// refusal follows a commit.
    ///
    /// # Errors
    ///
    /// The observer's own failure, or a scope it cannot express: before any
    /// row is written.
    pub(super) fn readable_unscoped(
        &self,
        collection: &str,
        decisions: &GateDecisions,
    ) -> Result<bool> {
        let outcome = self.gated_read(collection, QueryOperationKind::Select, decisions)?;
        Ok(match outcome {
            RawGateOutcome::Allow => true,
            RawGateOutcome::Scope(scope) => scope.filter.is_none(),
            RawGateOutcome::Deny(_) => false,
        })
    }

    /// What a row of `table` whose payload cannot be read is to the `UPDATE`
    /// or the `DELETE` that selects it: the answer to the read its gate
    /// decided says. Under a scope the row cannot be shown to be one of the
    /// caller's, so it is not there for them, and an error would tell them of
    /// it. A caller of every row is told: it is theirs.
    ///
    /// # Errors
    ///
    /// The observer's, as [`Self::scope_filter`]: none once the gate has
    /// decided the statement.
    pub(super) fn unread_written_row(
        &self,
        table: &str,
        decisions: &GateDecisions,
    ) -> Result<UnreadRow> {
        let operation = site_operation_kind(&ReadSite::WrittenRows(table));
        let scope = self.scope_filter(table, operation, decisions)?;
        Ok(scope.map_or(UnreadRow::Fails, |_| UnreadRow::IsAbsent))
    }

    /// The rows of `table` the caller may choose to write, `None` for every
    /// one: what narrows an `UPDATE` or a `DELETE` (`operation`) that names
    /// its rows without `VelesQL`.
    ///
    /// # Errors
    ///
    /// The observer's refusal.
    pub(super) fn written_rows_scope(
        &self,
        operation: WriteOperation,
        table: &str,
    ) -> Result<Option<crate::Filter>> {
        let read = site_operation_kind(&ReadSite::WrittenRows(table));
        let scope = self.scope_filter(table, read, &GateDecisions::default())?;
        let own = scope.map(|scope| crate::velesql::resolve_base_qualifiers(&scope, table));
        own.map(|own| Self::build_dml_filter(operation.name(), &own))
            .transpose()
    }

    /// A `MATCH` traverses its target with no row filter a scope could
    /// join: it must be allowed unscoped.
    fn authorize_match_target(
        &self,
        target: Option<&str>,
        decisions: &GateDecisions,
    ) -> Result<()> {
        if let Some(name) = target {
            let graph = QueryOperationKind::GraphTraversal;
            self.require_unscoped(name, graph, MATCH_TRAVERSAL, decisions)?;
        }
        Ok(())
    }

    /// The MATCH gate for a bare clause (REST `/match`, see `match_query`):
    /// the target, then every `@collection` a node names
    /// ([`crate::velesql::MatchClause::read_sites`]), each allowed unscoped.
    pub(super) fn authorize_match_clause(
        &self,
        target: Option<&str>,
        clause: Option<&crate::velesql::MatchClause>,
        decisions: &GateDecisions,
    ) -> Result<()> {
        self.authorize_match_target(target, decisions)?;
        for site in clause.iter().flat_map(|clause| clause.read_sites()) {
            self.authorize_site(&site, false, decisions)?;
        }
        Ok(())
    }

    /// Decides every read `query` makes that has no scope channel, each
    /// site of the one walk that lists what a statement reads
    /// ([`Query::read_sites`], also behind [`Query::read_collections`]):
    /// a JOIN's secondary collection, a MATCH `@collection`, the graph a
    /// `MATCH` predicate walks, `SELECT EDGES`, a `DESCRIBE` — and,
    /// `plan_only`, each set-operation operand and each scalar subquery, whose
    /// statistics a plan reads and never row-narrows. An executing statement's
    /// own target and operands take their scope in [`Self::authorize_select`],
    /// and each scalar subquery is decided as it is resolved, before the
    /// statement runs.
    ///
    /// A `DESCRIBE COLLECTION` reads a collection's metadata — its
    /// `point_count` and type — and a scope, with no row to narrow, refuses
    /// it rather than leak the unscoped count. `SHOW COLLECTIONS` names the
    /// collections only and reads none. Threat model: it does leak name
    /// *existence* (a caller learns a collection exists even when its reads
    /// are denied) — the accepted leak every `list`/`SHOW` surface shares;
    /// a policy that must hide existence denies at the transport.
    fn authorize_sites(
        &self,
        query: &Query,
        plan_only: bool,
        decisions: &GateDecisions,
    ) -> Result<()> {
        for site in query.read_sites() {
            self.authorize_site(&site, plan_only, decisions)?;
        }
        Ok(())
    }

    /// One site of [`Self::authorize_sites`], allowed unscoped when it has
    /// no scope channel ([`unscoped_read`]).
    fn authorize_site(
        &self,
        site: &ReadSite<'_>,
        plan_only: bool,
        decisions: &GateDecisions,
    ) -> Result<()> {
        match unscoped_read(site, plan_only) {
            Some((operation, what)) => {
                self.require_unscoped(site.collection(), operation, what, decisions)
            }
            None => Ok(()),
        }
    }

    /// Decides every collection `query` reads with no scope channel — a
    /// plan-only `EXPLAIN`'s calibrated statistics cannot be row-narrowed, so
    /// a scope refuses the statement rather than leak them: its target, and
    /// every site [`Self::authorize_sites`] decides for a plan, scalar
    /// subqueries included — the statement reads them, though the plan does
    /// not run them.
    ///
    /// `pub(super)` so the sibling `query_engine` module can route the public
    /// [`Database::explain_query`] facade through the same decision —
    /// gating here means every surface (REST, CLI, Python, the introspection
    /// executor) inherits it instead of each remembering its own.
    pub(super) fn authorize_unscoped_statement(
        &self,
        query: &Query,
        params: &Params,
        decisions: &GateDecisions,
    ) -> Result<()> {
        if Self::is_read_path(query) {
            let target = crate::velesql::collection_target(query, params)?;
            if query.is_match_query() {
                self.authorize_match_target(target, decisions)?;
            } else if let Some(name) = target {
                self.require_unscoped(
                    name,
                    derive_operation_kind(query),
                    "a plan-only EXPLAIN",
                    decisions,
                )?;
            }
        }
        self.authorize_sites(query, true, decisions)
    }

    /// A SELECT reads its target, each set-operation operand, and the
    /// secondary collection of every JOIN. The scope of the target and of each
    /// operand joins that select's `WHERE`, or stays decided for its base read
    /// when it has a JOIN ([`Self::where_scope`]); a JOIN's secondary side
    /// must be allowed unscoped. The statement is cloned only when a scope
    /// narrows it.
    fn authorize_select<'q>(
        &self,
        query: &'q Query,
        target: Option<&str>,
        decisions: &GateDecisions,
    ) -> Result<Cow<'q, Query>> {
        let mut scoped: Option<Query> = None;
        if target.is_some() {
            if let Some(filter) = self.where_scope(&query.select, decisions)? {
                let select = &mut scoped.get_or_insert_with(|| query.clone()).select;
                narrow_where(&mut select.where_clause, filter);
            }
        }
        self.authorize_sites(query, false, decisions)?;
        self.authorize_operands(query, &mut scoped, decisions)?;
        Ok(scoped.map_or(Cow::Borrowed(query), Cow::Owned))
    }

    /// Decides each set-operation operand on its own collection, and folds
    /// every scope into that operand's `WHERE`.
    fn authorize_operands(
        &self,
        query: &Query,
        scoped: &mut Option<Query>,
        decisions: &GateDecisions,
    ) -> Result<()> {
        let Some(compound) = query.compound.as_ref() else {
            return Ok(());
        };
        let filters = self.operand_filters(compound, decisions)?;
        if filters.iter().all(Option::is_none) {
            return Ok(());
        }
        let owned = scoped.get_or_insert_with(|| query.clone());
        // `owned` is `query` or a clone of it whose compound part no step
        // above touched, so its operands pair one to one with `filters`.
        let operands = owned
            .compound
            .iter_mut()
            .flat_map(|c| c.operations.iter_mut());
        for ((_, operand), filter) in operands.zip(filters) {
            if let Some(filter) = filter {
                narrow_where(&mut operand.where_clause, filter);
            }
        }
        Ok(())
    }

    /// The scope that joins the `WHERE` of each set-operation operand, in
    /// order (its JOINs were allowed with every other site,
    /// [`Self::authorize_sites`]).
    fn operand_filters(
        &self,
        compound: &CompoundQuery,
        decisions: &GateDecisions,
    ) -> Result<Vec<Option<Condition>>> {
        let operands = compound.operations.iter();
        operands
            .map(|(_, operand)| self.where_scope(operand, decisions))
            .collect()
    }

    /// Decides what `select` reads of its `FROM` collection, and answers the
    /// scope that joins its `WHERE`, its columns the row's own
    /// ([`crate::velesql::resolve_base_qualifiers`]): none when it reads every
    /// row, and none when it has a JOIN, whose base read takes it from the decision
    /// ([`AuthorizedQuery::scope_of`]).
    fn where_scope(
        &self,
        select: &SelectStatement,
        decisions: &GateDecisions,
    ) -> Result<Option<Condition>> {
        let operation = derive_select_operation_kind(select);
        let scope = self.scope_filter(&select.from, operation, decisions)?;
        if let Some(scope) = &scope {
            require_own_columns(select, scope)?;
        }
        Ok(scope
            .filter(|_| select.joins.is_empty())
            .map(|scope| crate::velesql::resolve_base_qualifiers(&scope, &select.from)))
    }

    /// [`read_gate_raw`](Self::read_gate_raw) behind the statement memo: the
    /// observer is consulted only when this statement has not already decided
    /// `(collection, operation)`; a stored answer is replayed otherwise
    /// (issue #2588). The statement gate never carries principal or tenant
    /// hints, so the two-field memo key is complete.
    fn gated_read(
        &self,
        collection: &str,
        operation: QueryOperationKind,
        decisions: &GateDecisions,
    ) -> Result<RawGateOutcome> {
        if let Some(stored) = decisions.find(collection, operation) {
            return Ok(stored.replay());
        }
        let outcome = self.read_gate_raw(collection, operation, None, None)?;
        decisions.record(collection, operation, &outcome);
        Ok(outcome)
    }

    /// The observer's answer for one read: `Ok(None)` to read unmodified,
    /// `Ok(Some(filter))` to read narrowed by `filter`, `Err` when denied.
    pub(super) fn scope_filter(
        &self,
        collection: &str,
        operation: QueryOperationKind,
        decisions: &GateDecisions,
    ) -> Result<Option<Condition>> {
        match self.gated_read(collection, operation, decisions)? {
            RawGateOutcome::Allow => Ok(None),
            RawGateOutcome::Deny(err) => Err(err),
            RawGateOutcome::Scope(scope) => Ok(scope.filter),
        }
    }

    /// The observer's answer for a read that cannot apply a scope filter: a
    /// filter refuses the statement instead of letting it run unscoped.
    ///
    /// `pub(super)` so sibling `database` modules gate their public metadata
    /// reads (`analyze_collection`, `collection_diagnostics`) with the same
    /// fail-closed answer the statement gate gives.
    pub(super) fn require_unscoped(
        &self,
        collection: &str,
        operation: QueryOperationKind,
        what: &str,
        decisions: &GateDecisions,
    ) -> Result<()> {
        match self.scope_filter(collection, operation, decisions)? {
            None => Ok(()),
            Some(_) => Err(Error::Config(format!(
                "scope narrowing is not supported for {what}"
            ))),
        }
    }

    /// The statement to run, once the gate has decided it
    /// ([`Self::authorize_statement`]) and every collection it reads exists
    /// ([`Self::resolve_read_sources`]) — in that order, so a refused caller
    /// learns nothing about which collections exist, and before its target
    /// is resolved, so a run answers a missing collection as its `EXPLAIN`
    /// does (`VELES-002`), even a `MATCH` that names no target.
    ///
    /// # Errors
    ///
    /// The gate's refusal, then [`Error::CollectionNotFound`].
    pub(super) fn admit_statement<'q>(
        &self,
        query: &'q Query,
        params: &'q std::collections::HashMap<String, serde_json::Value>,
        decisions: &'q GateDecisions,
    ) -> Result<AuthorizedQuery<'q>> {
        let authorized = self.authorize_statement(query, params, decisions)?;
        self.resolve_read_sources(query, params)?;
        Ok(authorized)
    }

    /// Resolves the collection an admitted statement reads first, refusing a
    /// statement that names none before anything is read.
    pub(super) fn resolve_read_target(
        &self,
        authorized: &AuthorizedQuery<'_>,
        missing: &str,
    ) -> Result<crate::collection::Collection> {
        let name = authorized
            .target()
            .ok_or_else(|| Error::Query(missing.to_string()))?;
        self.resolve_collection(name)
    }
}

/// `dml`, an `UPDATE` or a `DELETE`, selecting only the rows of `table` that
/// `scope` keeps: the scope, its columns the row's own
/// ([`crate::velesql::resolve_base_qualifiers`]), joins the `WHERE`, which it
/// can only narrow.
fn narrow_written_rows(dml: &DmlStatement, table: &str, scope: &Condition) -> DmlStatement {
    let scope = crate::velesql::resolve_base_qualifiers(scope, table);
    let mut narrowed = dml.clone();
    match &mut narrowed {
        DmlStatement::Update(stmt) => narrow_where(&mut stmt.where_clause, scope),
        DmlStatement::Delete(stmt) => {
            stmt.where_clause =
                Condition::And(Box::new(stmt.where_clause.clone()), Box::new(scope));
        }
        DmlStatement::Insert(_)
        | DmlStatement::Upsert(_)
        | DmlStatement::InsertEdge(_)
        | DmlStatement::DeleteEdge(_)
        | DmlStatement::SelectEdges(_)
        | DmlStatement::InsertNode(_) => {}
    }
    narrowed
}

/// How a site with no scope channel is read, and what a refusal names it.
/// `None` for a site the executing statement scopes itself: its target, its
/// operands and subqueries — read unscoped when `plan_only`, a plan reading
/// their statistics — and the rows a write selects.
fn unscoped_read(
    site: &ReadSite<'_>,
    plan_only: bool,
) -> Option<(QueryOperationKind, &'static str)> {
    unscoped_name(site)
        .or_else(|| planned_name(site).filter(|_| plan_only))
        .map(|what| (site_operation_kind(site), what))
}

/// What a refusal calls the walk of a graph by a `MATCH`, a statement or a
/// predicate of a `WHERE`.
const MATCH_TRAVERSAL: &str = "MATCH queries";

/// What a refusal calls a site that only a plan reads with no scope: the
/// statement that runs narrows it by its own.
const fn planned_name(site: &ReadSite<'_>) -> Option<&'static str> {
    match site {
        ReadSite::Operand(_) => Some("a set-operation operand"),
        ReadSite::Subquery { .. } => Some("a plan-only EXPLAIN's subquery"),
        _ => None,
    }
}

/// What a refusal calls a site always read with no scope; `None` for one the
/// statement that runs narrows.
const fn unscoped_name(site: &ReadSite<'_>) -> Option<&'static str> {
    Some(match site {
        ReadSite::Join(_) => "a JOIN's secondary collection",
        ReadSite::MatchNode(_) => "MATCH @collection enrichment",
        ReadSite::GraphPredicate(_) => MATCH_TRAVERSAL,
        ReadSite::SelectEdges(_) => "SELECT EDGES",
        ReadSite::RemovedEdge(_) => "DELETE EDGE",
        ReadSite::Describe(_) => "DESCRIBE COLLECTION",
        ReadSite::Target(_)
        | ReadSite::WrittenRows(_)
        | ReadSite::Operand(_)
        | ReadSite::Subquery { .. } => return None,
    })
}

#[cfg(test)]
#[path = "read_authorization_tests.rs"]
mod tests;
