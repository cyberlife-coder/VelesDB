use crate::velesql::Parser;

fn materialises(sql: &str) -> bool {
    Parser::parse(sql)
        .expect("test: parse")
        .select
        .page_materialises()
}

#[test]
fn a_scan_in_storage_or_id_order_streams() {
    for sql in [
        "SELECT * FROM m",
        "SELECT * FROM m WHERE k = 1 LIMIT 10 OFFSET 99995",
        "SELECT * FROM m WHERE k > 1 AND name LIKE '%a%' OFFSET 5",
        "SELECT * FROM m ORDER BY id",
        "SELECT * FROM m WHERE k = 1 ORDER BY id DESC",
    ] {
        assert!(!materialises(sql), "{sql}");
    }
}

#[test]
fn a_ranked_reshaped_or_reordered_page_materialises() {
    for sql in [
        "SELECT * FROM m WHERE vector NEAR $v",
        "SELECT * FROM m WHERE k = 1 AND vector SPARSE_NEAR $s",
        "SELECT * FROM m WHERE vector NEAR_FUSED [$a, $b]",
        "SELECT * FROM m WHERE similarity(vector, $v) > 0.5",
        "SELECT * FROM m WHERE content MATCH 'rust'",
        "SELECT * FROM m WHERE MATCH (d:Doc)-[:CITES]->(x)",
        "SELECT * FROM m ORDER BY price",
        "SELECT * FROM m ORDER BY id, price",
        "SELECT DISTINCT k FROM m",
        "SELECT k, COUNT(*) FROM m GROUP BY k",
        "SELECT * FROM m JOIN n ON m.id = n.id",
    ] {
        assert!(materialises(sql), "{sql}");
    }
}
