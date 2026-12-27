//! A joined page and the deployment's result ceiling.

use super::*;

/// A joined page above `search.max_results` is refused as a capacity
/// error, not cut to the ceiling; one within it is answered, its joined
/// cardinality counted on the page it returns.
#[test]
fn a_joined_page_above_the_deployment_ceiling_is_refused() {
    let dir = tempdir().unwrap();
    let mut config = crate::config::VelesConfig::default();
    config.search.max_results = 1;
    let db = Database::open_with_config(dir.path(), config).unwrap();
    seed_indexed_join_fixtures(&db);
    db.update_guardrails(&crate::guardrails::QueryLimits::new().with_max_cardinality(1));
    let sql = |limit: u32| {
        format!(
            "SELECT i.id AS child, ROW_NUMBER() OVER (ORDER BY i.id) AS rn FROM products p \
             JOIN inventory i ON i.sku = p.sku WHERE p.id = 1 ORDER BY i.id DESC LIMIT {limit}"
        )
    };
    assert!(matches!(
        run_sql(&db, &sql(2)),
        Err(crate::Error::GuardRail {
            kind: crate::error::GuardRailKind::Capacity,
            ..
        })
    ));
    let rows = run_sql(&db, &sql(1)).expect("the deployment returns one joined row");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].point.payload.as_ref().unwrap()["rn"], 2);
}
