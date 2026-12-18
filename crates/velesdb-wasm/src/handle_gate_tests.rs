//! Every read a [`WasmCollectionHandle`] answers asks the read gate first,
//! through the handle's one gated accessor (`WasmCollectionHandle::read`):
//! the vectors a search ranks, the count, the emptiness, the dimension.
//!
//! The FFI methods return `JsValue`, which cannot be built off `wasm32`, so
//! the guard is twofold: every method of the handle's `#[wasm_bindgen]`
//! block is classified here — a read that does not go through `read`, or a
//! method nobody classified, fails — and `read` itself is shown to refuse a
//! denied read before it touches the store.

use std::rc::Rc;

use crate::database::WasmDatabase;
use crate::observer::{WasmAccessDecision, WasmObserver, WasmQueryAccessContext};

const SOURCE: &str = include_str!("database.rs");

/// The handle's reads, each with the operation the gate is asked about.
const READS: &[(&str, &str)] = &[
    ("search", "VectorSearch"),
    ("len", "Select"),
    ("is_empty", "Select"),
    ("dimension", "Select"),
];

/// The handle's writes: no read gate (a write is no read).
const WRITES: &[&str] = &["insert", "insert_batch_raw", "remove"];

/// `(name, body)` of every `pub fn` of the handle's `#[wasm_bindgen]` block.
fn handle_methods() -> Vec<(&'static str, &'static str)> {
    let opening = "#[wasm_bindgen]\nimpl WasmCollectionHandle {";
    let block = &SOURCE[SOURCE.find(opening).expect("test: the handle's FFI block")..];
    let block = &block[..block.find("\n}\n").expect("test: its end")];
    let marker = "    pub fn ";
    let mut methods = Vec::new();
    let mut rest = block;
    while let Some(at) = rest.find(marker) {
        let after = &rest[at + marker.len()..];
        let name_end = after
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .expect("test: a name");
        let next = after.find(marker).unwrap_or(after.len());
        methods.push((&after[..name_end], &after[..next]));
        rest = &after[next..];
    }
    methods
}

#[test]
fn every_handle_method_is_a_gated_read_or_a_write() {
    let methods = handle_methods();
    let mut wrong = Vec::new();
    for (name, body) in &methods {
        if let Some((_, operation)) = READS.iter().find(|(read, _)| read == name) {
            let asks = format!("self.read(WasmQueryOperationKind::{operation}");
            if !body.contains(&asks) {
                wrong.push(format!(
                    "{name} reads without asking `read` about {operation}"
                ));
            }
        } else if !WRITES.contains(name) {
            wrong.push(format!(
                "{name} is neither a gated read nor a write: classify it"
            ));
        }
    }
    let names: Vec<&str> = methods.iter().map(|(name, _)| *name).collect();
    let listed = READS.iter().map(|(name, _)| name).chain(WRITES);
    for name in listed.filter(|name| !names.contains(name)) {
        wrong.push(format!("{name} is listed but is no method of the handle"));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

struct DenyAll;

impl WasmObserver for DenyAll {
    fn on_query_request(&self, ctx: &WasmQueryAccessContext<'_>) -> WasmAccessDecision {
        WasmAccessDecision::Deny(format!("denied '{}'", ctx.collection))
    }
}

#[test]
fn a_denied_handle_read_never_reaches_the_store() {
    let mut db = WasmDatabase::new();
    db.create_collection("docs", 4, "cosine")
        .expect("test: create");
    db.register_observer(Rc::new(DenyAll));
    let handle = db.get_collection("docs").expect("test: handle");
    for operation in [
        crate::observer::WasmQueryOperationKind::VectorSearch,
        crate::observer::WasmQueryOperationKind::Select,
    ] {
        let mut reached = false;
        let err = handle
            .read(operation, |_| reached = true)
            .expect_err("test: denied");
        assert_eq!(err.code(), "VELES-037", "{err}");
        assert!(!reached, "the store was read past a denial");
    }
}

/// A delete is a write: under an observer that denies every read, the
/// handle's `remove` and the database's `removePoints` still report what
/// they removed, as core's `delete_counted` does under the same observer
/// (`velesdb-core/tests/delete_under_read_denial.rs`).
#[test]
fn a_delete_reports_what_it_removed_whatever_the_read_gate_says() {
    let mut db = WasmDatabase::new();
    db.create_collection("docs", 4, "cosine")
        .expect("test: create");
    let handle = db.get_collection("docs").expect("test: handle");
    for id in 1..=3 {
        handle
            .insert(id, &[1.0, 0.0, 0.0, 0.0])
            .expect("test: insert");
    }
    db.register_observer(Rc::new(DenyAll));
    let handle = db.get_collection("docs").expect("test: gated handle");
    assert!(handle.remove(1), "an id that was there");
    assert!(!handle.remove(1), "an id that is gone");
    assert_eq!(
        db.remove_points("docs", vec![2, 9]).expect("test: remove"),
        1
    );
}
