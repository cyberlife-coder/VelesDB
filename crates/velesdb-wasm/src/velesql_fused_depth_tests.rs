//! A `NEAR_FUSED` read ordered least similar first ranks every row, not
//! only the rows its fusion branches read: the collection here holds more
//! rows than the branch depth of a one-row page
//! ([`velesdb_core::fusion::branch_depth`]), and the least similar row is
//! neither the first nor the last inserted.

use crate::database::DatabaseInner;
use crate::velesql_exec::execute;

/// The rank of row `id` in similarity to `[1, 0]`: its vector is
/// `[1, rank / 100]`, so a larger rank is less similar. `37 · id mod 1009`
/// is a permutation of the ids below 1009, far from the id order.
fn rank(id: u64) -> u16 {
    u16::try_from(id * 37 % 1009).expect("test: rank below 1009")
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn a_fused_order_reads_beyond_the_small_windows_branch_depth() {
    let rows = u64::try_from(velesdb_core::fusion::branch_depth(1)).expect("test: depth") + 20;
    assert!(rows < 1009, "premise: rank permutes 1..={rows}");
    let mut db = DatabaseInner::new();
    db.create_collection("docs", 2, "cosine")
        .expect("test: docs");
    let store = db.get_shared_store("docs").expect("test: store");
    for id in 1..=rows {
        let y = f32::from(rank(id)) / 100.0;
        crate::store_insert::insert_with_payload(&mut store.borrow_mut(), id, &[1.0, y], None);
    }
    let least_similar = (1..=rows).max_by_key(|&id| rank(id)).expect("test: rows");
    assert!(
        least_similar != 1 && least_similar != rows,
        "premise: {least_similar}"
    );

    let sql = "SELECT * FROM docs WHERE vector NEAR_FUSED [$q, $q] \
               ORDER BY similarity() ASC LIMIT 1";
    let result = execute(&mut db, sql, Some(r#"{"q": [1.0, 0.0]}"#)).expect("test: fused read");
    let page: serde_json::Value = serde_json::from_str(&result.rows_json()).expect("test: rows");
    assert_eq!(page[0]["id"], least_similar, "{page}");
}
