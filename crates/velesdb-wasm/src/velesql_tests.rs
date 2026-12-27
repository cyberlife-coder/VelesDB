use velesdb_core::velesql::Parser;

// === MATCH Query Tests (EPIC-053 US-004) ===

#[test]
fn test_parse_match_query() {
    let parsed = Parser::parse("MATCH (p:Person)-[:KNOWS]->(f:Person) RETURN f.name");
    assert!(parsed.is_ok(), "MATCH query should parse: {parsed:?}");
    let query = parsed.unwrap();
    assert!(query.is_match_query());
    assert!(!query.is_select_query());
}

#[test]
fn test_match_query_node_count() {
    let parsed = Parser::parse("MATCH (p:Person)-[:KNOWS]->(f:Person) RETURN f.name").unwrap();
    let mc = parsed
        .match_clause
        .as_ref()
        .expect("should have match_clause");
    assert_eq!(mc.patterns[0].nodes.len(), 2);
}

#[test]
fn test_match_query_relationship_count() {
    let parsed = Parser::parse("MATCH (a)-[:REL1]->(b)-[:REL2]->(c) RETURN a, b, c").unwrap();
    let mc = parsed
        .match_clause
        .as_ref()
        .expect("should have match_clause");
    assert_eq!(mc.patterns[0].relationships.len(), 2);
}

#[test]
fn test_match_query_node_labels() {
    let parsed = Parser::parse("MATCH (p:Person:Author) RETURN p").unwrap();
    let mc = parsed
        .match_clause
        .as_ref()
        .expect("should have match_clause");
    let node = &mc.patterns[0].nodes[0];
    assert!(node.labels.contains(&"Person".to_string()));
}

#[test]
fn test_match_query_relationship_types() {
    let parsed = Parser::parse("MATCH (a)-[:WROTE]->(b) RETURN b").unwrap();
    let mc = parsed
        .match_clause
        .as_ref()
        .expect("should have match_clause");
    let rel = &mc.patterns[0].relationships[0];
    assert!(rel.types.contains(&"WROTE".to_string()));
}

#[test]
fn test_match_query_without_where() {
    // MATCH queries without WHERE work correctly
    let parsed = Parser::parse("MATCH (p:Person) RETURN p.name").unwrap();
    let mc = parsed
        .match_clause
        .as_ref()
        .expect("should have match_clause");
    assert!(mc.where_clause.is_none());
}

#[test]
fn test_match_query_return_items() {
    let parsed = Parser::parse("MATCH (p:Person) RETURN p.name, p.age AS years").unwrap();
    let mc = parsed
        .match_clause
        .as_ref()
        .expect("should have match_clause");
    assert_eq!(mc.return_clause.items.len(), 2);
    assert_eq!(mc.return_clause.items[1].alias, Some("years".to_string()));
}

#[test]
fn test_match_query_limit() {
    let parsed = Parser::parse("MATCH (p:Person) RETURN p LIMIT 10").unwrap();
    let mc = parsed
        .match_clause
        .as_ref()
        .expect("should have match_clause");
    assert_eq!(mc.return_clause.limit, Some(10));
}

// === DDL/DML Introspection Tests (VelesQL v3.3) ===

#[test]
fn test_ddl_create_collection_detected() {
    let query =
        Parser::parse("CREATE COLLECTION docs (dimension = 768, metric = 'cosine');").unwrap();
    assert!(query.is_ddl_query());
    assert!(!query.is_dml_query());
    assert!(!query.is_select_query());
}

#[test]
fn test_ddl_drop_collection_detected() {
    let query = Parser::parse("DROP COLLECTION docs;").unwrap();
    assert!(query.is_ddl_query());
    assert!(!query.is_dml_query());
}

#[test]
fn test_dml_insert_edge_detected() {
    let query =
        Parser::parse("INSERT EDGE INTO kg (source = 1, target = 2, label = 'KNOWS');").unwrap();
    assert!(query.is_dml_query());
    assert!(!query.is_ddl_query());
    assert!(!query.is_select_query());
    assert!(matches!(
        &query.dml,
        Some(velesdb_core::velesql::DmlStatement::InsertEdge(_))
    ));
}

#[test]
fn test_dml_delete_detected() {
    let query = Parser::parse("DELETE FROM docs WHERE id = 1;").unwrap();
    assert!(query.is_dml_query());
    assert!(!query.is_ddl_query());
    assert!(matches!(
        &query.dml,
        Some(velesdb_core::velesql::DmlStatement::Delete(_))
    ));
}

#[test]
fn test_dml_delete_edge_detected() {
    let query = Parser::parse("DELETE EDGE 42 FROM kg;").unwrap();
    assert!(query.is_dml_query());
    assert!(matches!(
        &query.dml,
        Some(velesdb_core::velesql::DmlStatement::DeleteEdge(_))
    ));
}

#[test]
fn test_select_is_not_ddl_or_dml() {
    let query = Parser::parse("SELECT * FROM docs LIMIT 10").unwrap();
    assert!(!query.is_ddl_query());
    assert!(!query.is_dml_query());
    assert!(query.is_select_query());
}

// === Original SELECT Tests ===

#[test]
fn test_parse_simple_select() {
    let parsed = Parser::parse("SELECT * FROM documents LIMIT 10");
    assert!(parsed.is_ok());
    let query = parsed.unwrap();
    assert!(query.is_select_query());
    assert!(!query.is_match_query());
    assert_eq!(query.select.from, "documents");
    assert_eq!(query.select.limit, Some(10));
}

#[test]
fn test_parse_invalid_query() {
    let parsed = Parser::parse("SELEC * FROM docs");
    assert!(parsed.is_err());
}

#[test]
fn test_is_valid() {
    assert!(Parser::parse("SELECT * FROM docs").is_ok());
    assert!(Parser::parse("SELECT id FROM docs WHERE x = 1").is_ok());
    assert!(Parser::parse("SELEC * FROM docs").is_err());
}

#[test]
fn test_parse_with_where() {
    let parsed = Parser::parse("SELECT * FROM docs WHERE category = 'tech'").unwrap();
    assert!(parsed.select.where_clause.is_some());
}

#[test]
fn test_parse_vector_search() {
    let parsed = Parser::parse("SELECT * FROM docs WHERE vector NEAR $v LIMIT 10").unwrap();
    assert!(parsed.select.where_clause.is_some());
}

#[test]
fn test_parse_with_order_by() {
    let parsed = Parser::parse("SELECT * FROM docs ORDER BY created_at DESC").unwrap();
    assert!(parsed.select.order_by.is_some());
}

#[test]
fn test_parse_with_join() {
    let parsed =
        Parser::parse("SELECT * FROM orders JOIN products ON orders.product_id = products.id")
            .unwrap();
    assert!(!parsed.select.joins.is_empty());
    assert_eq!(parsed.select.joins.len(), 1);
}

#[test]
fn test_parse_with_group_by() {
    let parsed =
        Parser::parse("SELECT category, COUNT(*) FROM products GROUP BY category").unwrap();
    assert!(parsed.select.group_by.is_some());
}

#[test]
fn test_contract_version_is_cores() {
    // The version a browser engine reports in `meta.velesqlContractVersion`
    // is core's, as REST reports it — one source, no copy to drift.
    assert_eq!(
        super::velesql_contract_version(),
        velesdb_core::api_types::VELESQL_CONTRACT_VERSION
    );
}

// ---------------------------------------------------------------------------
// ParsedQuery.isAggregation — the routing predicate core's server and CLI use
// (`SelectStatement::is_aggregation_query`), exposed so a JS caller classifies
// a statement from its AST instead of scanning its text for keywords.
// ---------------------------------------------------------------------------

fn parsed(sql: &str) -> super::ParsedQuery {
    super::VelesQL::parse(sql).expect("test: parse")
}

#[test]
fn given_a_grouped_count_when_parsed_then_it_is_an_aggregation() {
    assert!(parsed("SELECT category, COUNT(*) FROM docs GROUP BY category").is_aggregation());
}

#[test]
fn given_an_ungrouped_count_when_parsed_then_it_is_an_aggregation() {
    assert!(parsed("SELECT COUNT(*) FROM docs").is_aggregation());
}

#[test]
fn given_aggregate_words_inside_a_string_literal_when_parsed_then_it_is_not_an_aggregation() {
    let query = parsed("SELECT * FROM docs WHERE title = 'Having fun with COUNT(x) and GROUP BY'");

    assert!(!query.is_aggregation());
    assert!(query.is_select());
}

#[test]
fn given_a_vector_group_by_when_parsed_then_it_is_not_an_aggregation() {
    // `NEAR ... GROUP BY` is post-processed by the search path, as core routes it.
    assert!(
        !parsed("SELECT * FROM docs WHERE vector NEAR $v GROUP BY category LIMIT 5")
            .is_aggregation()
    );
}

// === Collections a statement reads (core's AST walk) ===

#[test]
fn test_read_collections_is_the_engine_s_reading() {
    for (sql, expected) in [
        (
            "SELECT * FROM own WHERE x = (SELECTid FROM other)",
            &["own", "other"][..],
        ),
        (
            "SELECT * FROM own WHERE x = 1 UNIONSELECT * FROM other",
            &["own", "other"],
        ),
        (
            "SELECT * FROM own AS o JOINother ON o.id = other.id",
            &["own", "other"],
        ),
        ("MATCH (a)<--(b@other) RETURN b LIMIT 10", &["other"]),
        ("MATCH (a)<--(b) RETURN a LIMIT 5", &[]),
        ("SELECTEDGES FROM own", &["own"]),
    ] {
        assert_eq!(parsed(sql).read_collections(), expected, "{sql}");
    }
}

#[test]
fn test_select_edges_is_no_dml() {
    for sql in ["SELECTEDGES FROM own", "LET a = 1 SELECT EDGES FROM own"] {
        assert!(!parsed(sql).is_dml(), "{sql}");
    }
    assert!(parsed("DELETE FROM own WHERE id = 1").is_dml());
}

// ParsedQuery.isSelectEdges — core's `Query::is_select_edges_query`: how a
// JS caller finds the `SELECT EDGES` read now that `isDml` is false for it.
#[test]
fn test_select_edges_has_its_own_getter() {
    for sql in ["SELECT EDGES FROM own", "SELECTEDGES FROM own"] {
        assert!(parsed(sql).is_select_edges(), "{sql}");
    }
    for sql in ["SELECT * FROM own", "DELETE EDGE 7 FROM own"] {
        assert!(!parsed(sql).is_select_edges(), "{sql}");
    }
}
