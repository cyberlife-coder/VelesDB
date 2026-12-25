//! `ORDER BY similarity(...)` ranks every row a browser statement admits
//! before `LIMIT` / `OFFSET` cut it, as core does on every route: a
//! metadata-filtered scan, a scan without WHERE, a named vector some rows do
//! not store (a null key: last under `ASC`, first under `DESC`), a `NEAR` or
//! a threshold read least similar first, the exact scan under `OR`, and a
//! MATCH whose nodes without an embedding have a null key.
//!
//! Each fixture holds 40 rows whose similarity to `$q` is a permutation of
//! their ids, so any prefix of the insertion order sorts to a wrong window.

use crate::database::DatabaseInner;
use crate::velesql_exec::execute;

const ROWS: u64 = 40;
const QUERY: &str = r#"{"q": [1.0, 0.0]}"#;

#[test]
fn window_alias_keeps_the_input_embedding() {
    let mut db = DatabaseInner::new();
    db.create_collection("docs", 2, "cosine")
        .expect("test: docs");
    let store = db.get_shared_store("docs").expect("test: store");
    for (id, emb) in [(1, [0.0, 1.0]), (2, [1.0, 0.0])] {
        crate::store_insert::insert_with_payload(
            &mut store.borrow_mut(),
            id,
            &[0.0, 1.0],
            Some(serde_json::json!({"emb": emb, "meta": {"emb": emb}})),
        );
    }
    for (alias, order, first) in [
        ("rn", "similarity(emb, $q) DESC", 2),
        ("emb", "similarity(emb, $q) DESC", 2),
        ("meta", "similarity(meta.emb, $q) DESC", 2),
        ("emb", "emb ASC", 1),
        ("emb", "emb DESC", 2),
        ("meta", "(meta * 2) DESC", 2),
    ] {
        let sql = format!(
            "SELECT id, similarity() AS s, ROW_NUMBER() OVER (ORDER BY id) AS {alias} \
             FROM docs WHERE vector NEAR $q ORDER BY {order} LIMIT 1"
        );
        let result = execute(&mut db, &sql, Some(QUERY)).expect("test: order window");
        let rows: serde_json::Value =
            serde_json::from_str(&result.rows_json()).expect("test: rows");
        assert_eq!(result.row_count(), 1, "{sql}");
        assert_eq!(rows[0]["id"], first, "{sql}");
        assert_eq!(rows[0][alias], first, "{sql}");
        let score = if order.starts_with("similarity(") {
            1.0
        } else {
            0.0
        };
        assert_eq!(rows[0]["s"], score, "{sql}");
    }
}

/// `RANK() OVER (ORDER BY similarity() DESC)` ranks the most similar row
/// first under every metric, as core does: under a distance metric the
/// smallest score is the most similar.
#[test]
fn window_similarity_desc_ranks_the_most_similar_row_first() {
    // Against [1, 0], ids 1..=4 are both ever less cosine-similar and ever
    // farther in Euclidean distance.
    let vectors = [
        (1, [1.0, 0.0]),
        (2, [1.0, 1.0]),
        (3, [0.0, 1.0]),
        (4, [-1.0, 1.0]),
    ];
    let sql = "SELECT id, RANK() OVER (ORDER BY similarity() DESC) AS r \
               FROM docs WHERE vector NEAR $q LIMIT 4";
    for metric in ["cosine", "euclidean"] {
        let mut db = DatabaseInner::new();
        db.create_collection("docs", 2, metric).expect("test: docs");
        let store = db.get_shared_store("docs").expect("test: store");
        for (id, vector) in vectors {
            crate::store_insert::insert_with_payload(&mut store.borrow_mut(), id, &vector, None);
        }
        let result = execute(&mut db, sql, Some(QUERY)).expect("test: rank");
        let rows: serde_json::Value =
            serde_json::from_str(&result.rows_json()).expect("test: rows");
        assert_eq!(result.row_count(), 4, "{metric}");
        for row in rows.as_array().expect("test: rows array") {
            assert_eq!(row["r"], row["id"], "{metric}: {row}");
        }
    }
}

/// The rank of row `id` in similarity to `[1, 0]`: its vector is
/// `[1, rank / 10]`, so a smaller rank is more similar. `17 · id mod 41`
/// permutes `1..=40`, far from the id order.
fn rank(id: u64) -> u64 {
    (17 * id) % 41
}

fn vector(id: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let y = rank(id) as f32 / 10.0;
    format!("[1.0, {y}]")
}

/// Whether row `id` stores no `emb` (`docs`) or no embedding (`kg`).
fn unscored(id: u64) -> bool {
    id.is_multiple_of(4)
}

fn ids(db: &mut DatabaseInner, sql: &str, params: &str) -> Vec<u64> {
    let result = execute(db, sql, Some(params)).unwrap_or_else(|e| panic!("test: {sql}: {e:?}"));
    (0..result.row_count() as usize)
        .map(|i| result.row(i).expect("test: row").id())
        .collect()
}

/// `docs`: 40 rows, `cat` alternating `'a'` (even ids) and `'b'`, each
/// row's named vector `emb` equal to its vector except on the rows
/// [`unscored`] names, which store none.
fn docs() -> DatabaseInner {
    let mut db = DatabaseInner::new();
    db.create_collection("docs", 2, "cosine")
        .expect("test: create docs");
    for id in 1..=ROWS {
        let cat = if id.is_multiple_of(2) { "a" } else { "b" };
        let sql = if unscored(id) {
            format!("INSERT INTO docs (id, vector, cat) VALUES ({id}, $v, '{cat}')")
        } else {
            format!("INSERT INTO docs (id, vector, cat, emb) VALUES ({id}, $v, '{cat}', $v)")
        };
        let params = format!(r#"{{"v": {}}}"#, vector(id));
        execute(&mut db, &sql, Some(&params)).expect("test: seed docs");
    }
    db
}

/// `kg`: 40 nodes, each storing its vector as its embedding except the
/// payload-only nodes [`unscored`] names.
fn kg() -> DatabaseInner {
    let mut db = DatabaseInner::new();
    db.create_collection("kg", 2, "cosine")
        .expect("test: create kg");
    for id in 1..=ROWS {
        if unscored(id) {
            let sql = format!("INSERT NODE INTO kg (id = {id}, payload = '{{\"name\":\"n\"}}')");
            execute(&mut db, &sql, None).expect("test: payload-only node");
        } else {
            let sql = format!("INSERT INTO kg (id, vector, name) VALUES ({id}, $v, 'n')");
            let params = format!(r#"{{"v": {}}}"#, vector(id));
            execute(&mut db, &sql, Some(&params)).expect("test: embedded node");
        }
    }
    db
}

/// The rows `admitted` ordered by similarity to `[1, 0]` — `scored` says
/// which rows have one — in `direction`, a null key last under `ASC` and
/// first under `DESC`, ties by ascending id; then `OFFSET`, then `LIMIT`.
fn expected(
    admitted: impl Iterator<Item = u64>,
    scored: impl Fn(u64) -> bool,
    descending: bool,
    offset: usize,
    limit: usize,
) -> Vec<u64> {
    let mut rows: Vec<u64> = admitted.collect();
    let key = |id: u64| std::cmp::Reverse(scored(id).then(|| rank(id)));
    rows.sort_by(|&a, &b| {
        let ascending = key(a).cmp(&key(b));
        let directed = if descending {
            ascending.reverse()
        } else {
            ascending
        };
        directed.then(a.cmp(&b))
    });
    rows.into_iter().skip(offset).take(limit).collect()
}

const WINDOWS: [(&str, usize); 4] = [("ASC", 0), ("ASC", 2), ("DESC", 0), ("DESC", 2)];

fn assert_windows(
    tail: &str,
    key: &str,
    admitted: &dyn Fn(u64) -> bool,
    scored: &dyn Fn(u64) -> bool,
) {
    let mut db = docs();
    for (direction, offset) in WINDOWS {
        let sql = format!("SELECT * {tail} ORDER BY {key} {direction} LIMIT 3 OFFSET {offset}");
        let want = expected(
            (1..=ROWS).filter(|&id| admitted(id)),
            scored,
            direction == "DESC",
            offset,
            3,
        );
        assert_eq!(ids(&mut db, &sql, QUERY), want, "{sql}");
    }
}

#[test]
fn a_metadata_filtered_scan_ranks_every_admitted_row() {
    assert_windows(
        "FROM docs WHERE cat = 'a'",
        "similarity(vector, $q)",
        &|id| id.is_multiple_of(2),
        &|_| true,
    );
}

#[test]
fn a_scan_without_where_ranks_every_row() {
    assert_windows("FROM docs", "similarity(vector, $q)", &|_| true, &|_| true);
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn typed_window_ranks_the_full_input_before_limit() {
    let mut db = docs();
    let sql = "SELECT id, RANK() OVER (ORDER BY similarity) AS null_rank, \
             ROW_NUMBER() OVER (ORDER BY id DESC) AS position \
             FROM docs ORDER BY id ASC LIMIT 1";
    let result = execute(&mut db, sql, None).expect("test: rank");
    let rows: serde_json::Value = serde_json::from_str(&result.rows_json()).expect("test: rows");
    assert_eq!(result.row_count(), 1);
    assert_eq!(rows[0]["id"], 1);
    assert_eq!(rows[0]["null_rank"], 1);
    assert_eq!(rows[0]["position"], ROWS);
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn a_named_vector_ranks_rows_without_one_as_null_keys() {
    assert_windows(
        "FROM docs WHERE id > 0",
        "similarity(emb, $q)",
        &|_| true,
        &|id| !unscored(id),
    );
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn equal_null_keys_keep_ascending_ids_in_both_directions() {
    let mut db = docs();
    for direction in ["ASC", "DESC"] {
        let sql = format!(
            "SELECT * FROM docs WHERE id IN (16, 4, 12, 8) \
             ORDER BY similarity(emb, $q) {direction} LIMIT 2 OFFSET 1"
        );
        assert_eq!(ids(&mut db, &sql, QUERY), [8, 12], "{sql}");
        assert_eq!(
            expected(
                [16, 4, 12, 8].into_iter(),
                |id| !unscored(id),
                direction == "DESC",
                1,
                2
            ),
            [8, 12],
            "oracle for {direction}"
        );
    }
}

#[test]
fn a_near_read_in_another_order_ranks_every_admitted_row() {
    let mut db = docs();
    let sql = "SELECT * FROM docs WHERE vector NEAR $q ORDER BY similarity() ASC LIMIT 3";
    assert_eq!(
        ids(&mut db, sql, QUERY),
        expected(1..=ROWS, |_| true, false, 0, 3),
        "{sql}"
    );
    let sql =
        "SELECT * FROM docs WHERE vector NEAR $q ORDER BY similarity(vector, $far) DESC LIMIT 3";
    let params = r#"{"q": [1.0, 0.0], "far": [0.0, 1.0]}"#;
    assert_eq!(
        ids(&mut db, sql, params),
        expected(1..=ROWS, |_| true, false, 0, 3),
        "{sql}"
    );
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn a_fused_order_reads_beyond_the_small_windows_branch_depth() {
    let mut db = docs();
    let shallow = velesdb_core::fusion::branch_depth(1);
    assert!(usize::try_from(ROWS).expect("test: row count") > shallow);
    let sql = "SELECT * FROM docs WHERE vector NEAR_FUSED [$q, $q] \
               ORDER BY similarity() ASC LIMIT 1";
    assert_eq!(
        ids(&mut db, sql, QUERY),
        expected(1..=ROWS, |_| true, false, 0, 1)
    );
}

#[test]
fn a_threshold_read_least_similar_first_ranks_every_admitted_row() {
    assert_windows(
        "FROM docs WHERE similarity(vector, $q) > 0.0",
        "similarity(vector, $q)",
        &|_| true,
        &|_| true,
    );
}

#[test]
fn the_exact_similarity_scan_ranks_every_admitted_row() {
    assert_windows(
        "FROM docs WHERE cat = 'a' OR similarity(emb, $q) > 0.0",
        "similarity(emb, $q)",
        &|id| id.is_multiple_of(2) || !unscored(id),
        &|id| !unscored(id),
    );
}

#[test]
fn a_match_ranks_every_row_before_its_limit() {
    let mut db = kg();
    let params = r#"{"_collection": "kg", "q": [1.0, 0.0]}"#;
    for direction in ["ASC", "DESC"] {
        let descending = direction == "DESC";
        let sql =
            format!("MATCH (a) RETURN a ORDER BY similarity(a.vector, $q) {direction} LIMIT 3");
        let want = expected(1..=ROWS, |id| !unscored(id), descending, 0, 3);
        assert_eq!(ids(&mut db, &sql, params), want, "{sql}");

        let sql = format!(
            "MATCH (a) WHERE similarity(a.vector, $q) > 0.0 RETURN a \
             ORDER BY similarity() {direction} LIMIT 3"
        );
        let scored = (1..=ROWS).filter(|&id| !unscored(id));
        let want = expected(scored, |_| true, descending, 0, 3);
        assert_eq!(ids(&mut db, &sql, params), want, "{sql}");
    }
}

#[test]
fn window_rank_follows_the_score_produced_by_the_search() {
    let mut db = DatabaseInner::new();
    db.create_collection("docs", 2, "euclidean")
        .expect("test: docs");
    let store = db.get_shared_store("docs").expect("test: store");
    for (id, vector, weight) in [(1, [1.0, 0.0], 3.0), (2, [4.0, 0.0], 1.0)] {
        let mut store = store.borrow_mut();
        crate::store_insert::insert_with_payload(&mut store, id, &vector, None);
        store
            .sparse_insert(id, &[7], &[weight])
            .expect("test: sparse");
    }
    for predicate in [
        "vector SPARSE_NEAR {7: 1.0}",
        "vector NEAR $q AND vector SPARSE_NEAR {7: 1.0}",
        "vector NEAR_FUSED [$q, $q] USING FUSION 'rrf'",
        "vector NEAR_FUSED [$q, $q] USING FUSION 'average'",
        "vector NEAR_FUSED [$q, $q] USING FUSION 'maximum'",
    ] {
        let sql = format!(
            "SELECT id, RANK() OVER (ORDER BY similarity() DESC) AS r FROM docs WHERE {predicate}"
        );
        let result = execute(&mut db, &sql, Some(QUERY)).expect("test: rank");
        let rows: serde_json::Value =
            serde_json::from_str(&result.rows_json()).expect("test: rows");
        assert_eq!(result.row_count(), 2, "{predicate}");
        for row in rows.as_array().expect("test: rows array") {
            assert_eq!(row["r"], row["id"], "{predicate}: {row}");
        }
    }
}

/// A metadata scan scores its rows 1 and a row the right side alone supplies
/// 0, as in core (`outer_join_window_ranks_metadata_scores_above_the_unmatched_right_row`):
/// a window over `similarity()` ranks the base rows first, tied, and the
/// unmatched right row last. The scan used to score every row 0, which tied
/// them all at rank 1.
#[test]
fn metadata_outer_join_window_ranks_the_unmatched_right_row_last() {
    let mut db = DatabaseInner::new();
    for (name, ids) in [("base", [1, 2]), ("side", [2, 3])] {
        db.create_collection(name, 2, "euclidean")
            .expect("test: create");
        let store = db.get_shared_store(name).expect("test: store");
        for id in ids {
            crate::store_insert::insert_with_payload(
                &mut store.borrow_mut(),
                id,
                &[1.0, 0.0],
                None,
            );
        }
    }
    for (join, count) in [("RIGHT", 2), ("FULL", 3)] {
        let sql = format!("SELECT id, RANK() OVER (ORDER BY similarity() DESC) AS r FROM base b {join} JOIN side t ON b.id = t.id");
        let result = execute(&mut db, &sql, None).expect("test: join");
        assert_eq!(result.row_count(), count);
        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&result.rows_json()).expect("test: rows");
        let mut unmatched = 0;
        for (index, row) in rows.into_iter().enumerate() {
            let score = result.row(index).expect("test: row").score();
            if score.to_bits() == 0 {
                unmatched += 1;
                assert_eq!(row["r"], count, "{sql}: {row}");
            } else {
                assert_eq!(score.to_bits(), 1.0_f32.to_bits(), "{sql}: {row}");
                assert_eq!(row["r"], 1, "{sql}: {row}");
            }
        }
        assert_eq!(unmatched, 1, "{sql}: side's row 3 matches no base row");
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn grouped_windows_rank_survivors_before_paging() {
    let mut db = DatabaseInner::new();
    db.create_collection("docs", 2, "cosine")
        .expect("test: create");
    let store = db.get_shared_store("docs").expect("test: store");
    for (id, similarity, price) in [(1, 9, 10), (2, 3, 10), (3, 3, 10), (4, 12, 0), (5, 6, 25)] {
        let team = if similarity == 6 { 2 } else { 1 };
        let row =
            serde_json::json!({"similarity": similarity, "price": price, "meta": {"team": team}});
        crate::store_insert::insert_with_payload(
            &mut store.borrow_mut(),
            id,
            &[if similarity == 3 { 0.0 } else { 1.0 }, 1.0],
            Some(row),
        );
    }
    let sql = "SELECT similarity, COUNT(*) AS id, SUM(price) AS score, \
        RANK() OVER (ORDER BY similarity DESC) AS r, \
        RANK() OVER (ORDER BY id ASC) AS by_count, \
        RANK() OVER (PARTITION BY meta.team ORDER BY score DESC) AS in_team \
        FROM docs GROUP BY similarity, meta.team HAVING FIRST(price) > 0 \
        ORDER BY r DESC LIMIT 1";
    let out = execute(&mut db, sql, None).expect("test: groups");
    let rows: serde_json::Value = serde_json::from_str(&out.rows_json()).expect("test: rows");
    assert_eq!(out.row_count(), 1);
    assert_eq!(rows[0]["similarity"], 3);
    assert_eq!(rows[0]["r"], 3);
    assert_eq!(rows[0]["by_count"], 3);
    assert_eq!(rows[0]["in_team"], 1);

    let sql = "SELECT similarity, COUNT(*) AS n, RANK() OVER (ORDER BY similarity() DESC) AS r \
        FROM docs WHERE similarity(vector,[1.0,0.0]) >= 0.0 GROUP BY similarity HAVING FIRST(price)>0";
    let out = execute(&mut db, sql, None).expect("test: filtered groups");
    let rows: Vec<serde_json::Value> = serde_json::from_str(&out.rows_json()).expect("test: rows");
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row["r"] == 1));

    let global = execute(
        &mut db,
        "SELECT COUNT(*) AS n, RANK() OVER (ORDER BY similarity) AS r FROM docs",
        None,
    )
    .expect("test: global");
    let rows: serde_json::Value = serde_json::from_str(&global.rows_json()).expect("test: rows");
    assert_eq!(rows, serde_json::json!([{"n":5,"r":1}]));
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn vector_group_windows_use_group_scores_fields_and_representative_ids() {
    let mut db = DatabaseInner::new();
    db.create_collection("docs", 2, "euclidean")
        .expect("test: create");
    let store = db.get_shared_store("docs").expect("test: store");
    for (id, team, x) in [(9, "a", 1.0), (3, "b", 7.0), (5, "c", 4.0)] {
        let row = serde_json::json!({"meta":{"team":team}});
        crate::store_insert::insert_with_payload(&mut store.borrow_mut(), id, &[x, 0.0], Some(row));
    }
    let sql = "SELECT meta.team, COUNT(*) AS n, RANK() OVER (ORDER BY similarity() DESC) AS metric_rank, \
            RANK() OVER (ORDER BY meta.team ASC) AS key_rank, RANK() OVER (ORDER BY id ASC) AS id_rank \
            FROM docs WHERE vector NEAR $v GROUP BY meta.team ORDER BY similarity() DESC LIMIT 10";
    let out = execute(&mut db, sql, Some(r#"{"v":[0,0]}"#)).expect("test: vector groups");
    let rows: Vec<serde_json::Value> = serde_json::from_str(&out.rows_json()).expect("test: rows");
    assert_eq!(rows.len(), 3);
    for (row, (team, metric_rank, key_rank, id_rank)) in
        rows.iter()
            .zip([("a", 1, 1, 3), ("c", 2, 3, 2), ("b", 3, 2, 1)])
    {
        assert_eq!(row["meta.team"], team);
        assert_eq!(row["metric_rank"], metric_rank);
        assert_eq!(row["key_rank"], key_rank);
        assert_eq!(row["id_rank"], id_rank);
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn vector_groups_follow_the_score_produced_by_the_search() {
    let mut db = DatabaseInner::new();
    db.create_collection("docs", 2, "euclidean")
        .expect("test: create");
    let store = db.get_shared_store("docs").expect("test: store");
    for (id, team, weight) in [(1, "A", 9_i16), (2, "A", 1), (3, "B", 5)] {
        let payload = serde_json::json!({"team": team, "weight": weight});
        let mut store = store.borrow_mut();
        crate::store_insert::insert_with_payload(
            &mut store,
            id,
            &[10.0 - f32::from(weight), 0.0],
            Some(payload),
        );
        store
            .sparse_insert(id, &[7], &[f32::from(weight)])
            .expect("test: sparse");
    }
    for (predicate, relevance) in [
        ("vector SPARSE_NEAR {7: 1.0}", true),
        ("vector NEAR $v AND vector SPARSE_NEAR {7: 1.0}", true),
        ("vector NEAR_FUSED [$v, $v] USING FUSION 'rrf'", true),
        ("vector NEAR_FUSED [$v, $v] USING FUSION 'average'", false),
        ("vector NEAR $v", false),
    ] {
        let sql = format!("SELECT team, FIRST(weight) AS best, RANK() OVER (ORDER BY similarity() DESC) AS r \
            FROM docs WHERE {predicate} GROUP BY team HAVING FIRST(weight) > 4 ORDER BY similarity() DESC");
        let response = execute(&mut db, &sql, Some(r#"{"v":[0,0]}"#)).expect("test: groups");
        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&response.rows_json()).expect("test: rows");
        // Explicit statement ordering uses the collection metric. The window and FIRST
        // use the primary score produced by this search.
        let expected = if relevance {
            [("B", 5, 2), ("A", 9, 1)]
        } else {
            [("A", 9, 1), ("B", 5, 2)]
        };
        assert_eq!(rows.len(), 2, "{sql}");
        for (row, (team, best, rank)) in rows.iter().zip(expected) {
            assert_eq!(row["team"], team, "{sql}");
            assert_eq!(row["best"].as_i64(), Some(best), "{sql}");
            assert_eq!(row["r"], rank, "{sql}");
        }
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen_test::wasm_bindgen_test)]
#[cfg_attr(not(target_arch = "wasm32"), test)]
fn vector_groups_publish_dotted_keys_counts_and_window_ranks() {
    let mut db = DatabaseInner::new();
    db.create_collection("docs", 2, "euclidean")
        .expect("test: create");
    let store = db.get_shared_store("docs").expect("test: store");
    for (id, team) in [(1, "A"), (2, "B"), (3, "B")] {
        let row = serde_json::json!({"meta":{"team":team}});
        crate::store_insert::insert_with_payload(&mut store.borrow_mut(), id, &[1., 0.], Some(row));
    }
    for alias in ["meta", "ordinary"] {
        let sql = format!(
            "SELECT meta.team, COUNT(*) AS n, RANK() OVER (ORDER BY meta.team ASC) AS {alias} \
            FROM docs WHERE vector NEAR [1,0] GROUP BY meta.team ORDER BY meta.team DESC"
        );
        let out = execute(&mut db, &sql, None).expect("test: grouped window");
        let rows: Vec<serde_json::Value> =
            serde_json::from_str(&out.rows_json()).expect("test: rows");
        assert_eq!(
            rows,
            vec![
                serde_json::json!({"meta.team":"B","n":2,(alias):2}),
                serde_json::json!({"meta.team":"A","n":1,(alias):1})
            ],
            "{sql}"
        );
    }
}
