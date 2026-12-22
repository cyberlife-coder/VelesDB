//! `WasmObserver` — wasm-local read-path control-plane hook (audit F-5.4, #1392).
//!
//! # Why a wasm-dedicated trait (not core's `DatabaseObserver`)
//!
//! `velesdb-core`'s `DatabaseObserver` (`persistence`-gated, so not linkable here) is
//! bound by `Send + Sync` because the core `Database` is a multi-threaded
//! server component. The WASM store graph is single-threaded and built on
//! `Rc<RefCell<VectorStore>>` (see [`crate::database::DatabaseInner`]), which
//! is neither `Send` nor `Sync`. A `Send + Sync` observer therefore cannot be
//! wired into the WASM store, and requiring one would be a lie about the
//! runtime. This module mirrors the core *contract* (borrowed context, an
//! `AccessDecision` return, allow-by-default, zero cost when absent) with a
//! trait that is deliberately **non-`Send`, non-`Sync`, and synchronous** —
//! there is no async on the read hot path.
//!
//! # Contract (replicated from core)
//!
//! - `on_query_request` has a default `Allow` implementation, so an observer
//!   overriding nothing behaves exactly as no observer at all.
//! - Implementations MUST NOT panic.
//! - Access denial flows through [`WasmAccessDecision::Deny`], **not** through
//!   an out-of-band error channel: `Deny` carries the message surfaced to the
//!   caller (empty result set + error string), `Allow` executes unmodified.
//! - When no observer is registered the gate is a single `Option` check and an
//!   early return — no context is built, nothing is allocated (zero overhead
//!   on the hot path, matching the core contract).

use std::rc::Rc;

/// The read operation being gated: three of the five kinds of core's
/// `QueryOperationKind`. The gated reads include no full-text search, so
/// core's `TextSearch` and `HybridSearch` have no counterpart here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WasmQueryOperationKind {
    /// Vector search: `WasmCollectionHandle::search`, and a VelesQL `SELECT`
    /// — or an operand of a set operation — whose WHERE holds a `NEAR`, a
    /// `NEAR_FUSED` or a `SPARSE_NEAR`.
    VectorSearch,
    /// A read that runs no vector search: any other VelesQL `SELECT` or
    /// set-operation operand (incl. JOIN / aggregation / a `similarity()`
    /// threshold), a JOIN's secondary collection whatever the source's
    /// kind, the rows an `UPDATE` or a `DELETE` selects, the count a
    /// `TRUNCATE` answers, `DESCRIBE COLLECTION`, `ANALYZE`, and
    /// `WasmCollectionHandle::len` / `is_empty` / `dimension`. Every VelesQL statement,
    /// its `EXPLAIN` included, asks what core's walk lists
    /// (`gate_statement`).
    Select,
    /// Graph traversal: VelesQL `MATCH`, `SELECT EDGES` and the edge a
    /// `DELETE EDGE` selects, and the graph
    /// API's edge listing and edge count.
    GraphTraversal,
}

/// Read-time context handed to the wasm read-path hook.
///
/// A borrowed view over the resolved query — no allocation on the fast path.
/// `principal` and `tenant_hint` are opaque, caller-supplied strings that the
/// gate never interprets; they exist so a future JS-registered observer can
/// carry identity/tenant hints through untouched (mirrors core's context).
#[derive(Debug, Clone)]
pub struct WasmQueryAccessContext<'a> {
    /// The collection the read is asked about. A `MATCH` is asked about its
    /// target — the `_collection` param, or the default `graph` store — and
    /// then about each `@collection` its pattern names.
    pub collection: &'a str,
    /// Which read path is executing.
    pub operation: WasmQueryOperationKind,
    /// Opaque caller-supplied principal hint, forwarded untouched.
    pub principal: Option<&'a str>,
    /// Opaque caller-supplied tenant hint, forwarded untouched.
    pub tenant_hint: Option<&'a str>,
}

/// The control-plane decision returned by the read-path hook.
///
/// Kept intentionally small for WASM: `Allow` executes the read unmodified,
/// `Deny(msg)` aborts with `msg` and zero results. Scope narrowing
/// (`AllowWithScope` in core) is deliberately **not** replicated here yet —
/// see the module-level follow-up note; adding it later is additive.
pub enum WasmAccessDecision {
    /// Execute the read unmodified. Default decision.
    Allow,
    /// Abort the read and surface this message without producing results.
    Deny(String),
}

/// Wasm-local, single-threaded read-path observer port.
///
/// Deliberately **not** `Send`/`Sync` (see module docs). Register an
/// implementation via
/// [`WasmDatabase::register_observer`](crate::WasmDatabase::register_observer);
/// the reads [`WasmQueryOperationKind`] lists consult it before touching
/// the store.
pub trait WasmObserver {
    /// Called immediately before a read executes. Returns [`WasmAccessDecision`].
    ///
    /// The default allows every read unmodified, so an observer that overrides
    /// nothing is equivalent to no observer.
    fn on_query_request(&self, ctx: &WasmQueryAccessContext<'_>) -> WasmAccessDecision {
        let _ = ctx;
        WasmAccessDecision::Allow
    }
}

/// Read-path gate shared by every governed read.
///
/// Zero-overhead when `observer` is `None`: a single `Option` discriminant
/// check and an early return — the context struct is not even constructed.
/// Only when an observer is present do we build the borrowed context and
/// dispatch. `Deny` is mapped to core's `Error::AccessDenied` (`VELES-037`),
/// the error core's own read gate refuses with, which the FFI boundary
/// throws as a JS `Error` whose `code` is `VELES-037`.
///
/// # Errors
///
/// Returns `Error::AccessDenied(msg)` when the observer denies the read;
/// `msg` is the observer-supplied denial reason.
#[inline]
pub(crate) fn gate(
    observer: Option<&Rc<dyn WasmObserver>>,
    collection: &str,
    operation: WasmQueryOperationKind,
) -> Result<(), velesdb_core::Error> {
    // Fast path: no observer → nothing to build, nothing to check.
    let Some(obs) = observer else {
        return Ok(());
    };
    let ctx = WasmQueryAccessContext {
        collection,
        operation,
        principal: None,
        tenant_hint: None,
    };
    match obs.on_query_request(&ctx) {
        WasmAccessDecision::Allow => Ok(()),
        WasmAccessDecision::Deny(msg) => Err(velesdb_core::Error::AccessDenied(msg)),
    }
}

/// The kind a WASM observer is asked about for a read core's walk lists:
/// a vector or hybrid read is a vector search, a graph read a traversal,
/// any other read a select (no full-text search runs here).
pub(crate) fn operation_kind(access: velesdb_core::velesql::ReadAccess) -> WasmQueryOperationKind {
    use velesdb_core::velesql::ReadAccess;
    match access {
        ReadAccess::VectorSearch | ReadAccess::HybridSearch => WasmQueryOperationKind::VectorSearch,
        ReadAccess::GraphTraversal => WasmQueryOperationKind::GraphTraversal,
        _ => WasmQueryOperationKind::Select,
    }
}

/// The read gate of a whole VelesQL statement: `observer` is asked about
/// every read core's walk lists ([`velesdb_core::velesql::Query::gate_reads`])
/// — the collections core's own gate decides, in the same order — before
/// the executor looks any collection up, so a refused caller learns nothing
/// about which collections exist. A `MATCH` naming no `_collection` reads
/// the default graph store `default_graph`, and is asked about it.
///
/// # Errors
///
/// The observer's `Error::AccessDenied` (`VELES-037`), or core's
/// `QueryParameter` (`VELES-038`) for a `_collection` that is not a
/// non-empty string.
pub(crate) fn gate_statement(
    observer: Option<&Rc<dyn WasmObserver>>,
    query: &velesdb_core::velesql::Query,
    params: &std::collections::HashMap<String, serde_json::Value>,
    default_graph: &str,
) -> Result<(), velesdb_core::Error> {
    if observer.is_none() {
        return Ok(());
    }
    let planned = query.explained().unwrap_or(query);
    let params = velesdb_core::velesql::with_collection_param(planned, params, Some(default_graph));
    for read in query.gate_reads(&params)? {
        gate(observer, read.collection, operation_kind(read.access))?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "observer_tests.rs"]
mod tests;
