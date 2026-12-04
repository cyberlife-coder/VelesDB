use crate::{database::DatabaseInner, velesql_exec::execute};
use serde_json::{json, Value};

fn database() -> DatabaseInner {
    let mut db = DatabaseInner::new();
    db.create_collection("docs", 2, "cosine")
        .expect("test: create");
    let store = db.get_shared_store("docs").expect("test: collection");
    for (id, team) in [(1, "A"), (2, "B"), (3, "C"), (4, "C")] {
        crate::store_insert::insert_with_payload(
            &mut store.borrow_mut(),
            id,
            &[1., 0.],
            Some(json!({"meta":{"team":team}})),
        );
    }
    db
}

fn rows(db: &mut DatabaseInner, columns: &str, order: &str) -> Value {
    let sql = format!(
        "SELECT {columns} FROM docs WHERE vector NEAR [1,0] GROUP BY meta.team ORDER BY {order}"
    );
    let out = execute(db, &sql, None).expect("test: execute GROUP BY");
    serde_json::from_str(&out.rows_json()).expect("test: rows_json")
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn distinct_groups_rank_only_the_visible_aggregate_values() {
    let mut db = database();
    assert_eq!(
        rows(&mut db, "DISTINCT COUNT(*) AS n", "meta.team"),
        json!([{"n":1},{"n":2}])
    );
    let ranked = "DISTINCT COUNT(*) AS n, RANK() OVER (ORDER BY n DESC) AS r";
    assert_eq!(
        rows(&mut db, ranked, "meta.team"),
        json!([{"n":1,"r":2},{"n":2,"r":1}])
    );
    assert_eq!(
        rows(&mut db, ranked, "meta.team LIMIT 1 OFFSET 1"),
        json!([{"n":2,"r":1}])
    );
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn group_projection_preserves_selected_aliases_and_encodes_system_ids() {
    let mut db = database();
    let large_id = 9_007_199_254_740_993_u64;
    let store = db.get_shared_store("docs").expect("test: docs");
    crate::store_insert::insert_with_payload(
        &mut store.borrow_mut(),
        large_id,
        &[1., 0.],
        Some(json!({"meta":{"team":"Z"}})),
    );
    let order = "meta.team DESC LIMIT 1";
    assert_eq!(
        rows(
            &mut db,
            "id AS selected_id, meta.team AS team, COUNT(*) AS n, similarity() AS s",
            order
        ),
        json!([{"selected_id":large_id.to_string(),"team":"Z","n":1,"s":1.0}]),
    );
    assert_eq!(
        rows(&mut db, "*", order),
        json!([{"id":large_id.to_string(),"meta.team":"Z"}])
    );
}
