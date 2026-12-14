//! The `WITH` rules in the browser build, where core is compiled without
//! its `persistence` feature.
//!
//! The value rules of `mode` (`V013`) and `ef_search` (`V014`) were compiled
//! only with that feature, so this build accepted `WITH (mode = 'warp')`.
//! Every native suite builds core with the feature on; only this target
//! sees the validator the browser ships. Run with `wasm-pack test --node`.

#![cfg(target_arch = "wasm32")]

use wasm_bindgen_test::*;

use velesdb_wasm::WasmDatabase;

const NEAR: &str = "SELECT * FROM vecs WHERE vector NEAR [1.0, 0.0] LIMIT 2";

fn vecs() -> WasmDatabase {
    let mut db = WasmDatabase::new();
    db.execute_query(
        "CREATE COLLECTION vecs (dimension = 2, metric = 'cosine')",
        None,
    )
    .expect("test: create");
    db
}

/// The message of the error `sql` is refused with, coded or not.
fn refusal(db: &mut WasmDatabase, sql: &str) -> String {
    let err = db
        .execute_query(sql, None)
        .err()
        .unwrap_or_else(|| panic!("{sql} must be refused"));
    js_sys::Reflect::get(&err, &"message".into())
        .ok()
        .and_then(|message| message.as_string())
        .or_else(|| err.as_string())
        .unwrap_or_default()
}

#[wasm_bindgen_test]
fn a_recall_hint_is_accepted_and_its_value_checked() {
    let mut db = vecs();
    let hinted = format!("{NEAR} WITH (mode = 'fast', ef_search = 64, rerank = true)");
    assert!(db.execute_query(&hinted, None).is_ok(), "{hinted}");
    for (option, code) in [
        ("mode = 'warp'", "V013"),
        ("quality = 5", "V013"),
        ("ef_search = -1", "V014"),
        ("ef_search = 'many'", "V014"),
    ] {
        let sql = format!("{NEAR} WITH ({option})");
        let message = refusal(&mut db, &sql);
        assert!(message.contains(code), "{sql}: {message}");
    }
}

#[wasm_bindgen_test]
fn an_option_no_statement_reads_is_refused() {
    let mut db = vecs();
    let sql = format!("{NEAR} WITH (quantization = 'dual')");
    let message = refusal(&mut db, &sql);
    assert!(message.contains("V022"), "{sql}: {message}");
}

#[wasm_bindgen_test]
fn a_rerank_beside_a_perfect_mode_is_refused() {
    let mut db = vecs();
    let sql = format!("{NEAR} WITH (mode = 'perfect', rerank = true)");
    let message = refusal(&mut db, &sql);
    assert!(message.contains("V022"), "{sql}: {message}");
    assert!(message.contains("rerank"), "{sql}: {message}");
}

#[wasm_bindgen_test]
fn a_time_budget_is_refused_by_name() {
    let mut db = vecs();
    let sql = format!("{NEAR} WITH (timeout_ms = 500)");
    let message = refusal(&mut db, &sql);
    assert!(message.contains("timeout_ms"), "{sql}: {message}");
}
