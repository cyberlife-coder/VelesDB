//! The EXPLAIN contract on the WASM executor, one table for every surface:
//! `conformance/explain_contract_cases.json` (`VELESQL_SPEC`, EXPLAIN). The
//! browser engine has the statement form only, `executeQuery("EXPLAIN
//! <sql>")`: the table's `text` column. Its plan is core's plan of the
//! same read, every compound operand included.

use crate::database::DatabaseInner;
use crate::exec_error::ExecError;
use crate::velesql_exec::execute;

fn table() -> serde_json::Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/explain_contract_cases.json");
    serde_json::from_str(&std::fs::read_to_string(path).expect("test: read the table"))
        .expect("test: table JSON")
}

/// `docs` and `other`, as the table describes them.
fn fixture() -> DatabaseInner {
    let mut db = DatabaseInner::new();
    for name in ["docs", "other"] {
        db.create_collection(name, 4, "cosine")
            .expect("test: create");
        for id in 1..=6_u8 {
            let cat = if id.is_multiple_of(2) { "a" } else { "b" };
            let params = serde_json::json!({ "v": [1.0, f32::from(id) * 0.1, 0.0, 0.0] });
            let sql =
                format!("INSERT INTO {name} (id, vector, cat, x) VALUES ({id}, $v, '{cat}', {id})");
            execute(&mut db, &sql, Some(&params.to_string())).expect("test: insert");
        }
        let edge = format!("INSERT EDGE INTO {name} (source = 1, target = 2, label = 'REL')");
        execute(&mut db, &edge, None).expect("test: edge");
    }
    db
}

/// The class of what the executor answered `text`, as the table names it;
/// `refusal` are the words of an `invalid` one.
fn class(
    outcome: &Result<crate::velesql_result::QueryResult, ExecError>,
    text: &str,
    refusal: Option<&str>,
) -> String {
    match outcome {
        Ok(_) => "ok".to_string(),
        Err(ExecError::Core(velesdb_core::Error::CollectionNotFound(_))) => "missing".to_string(),
        Err(ExecError::Core(velesdb_core::Error::Query(message)))
            if refusal.is_some_and(|words| message.contains(words)) =>
        {
            "invalid".to_string()
        }
        Err(ExecError::Refused(_)) => "refused".to_string(),
        Err(_) if velesdb_core::velesql::Parser::parse(text).is_err() => "syntax".to_string(),
        Err(other) => format!("unexpected: {other:?}"),
    }
}

#[test]
fn the_statement_form_answers_the_table() {
    let table = table();
    let mut db = fixture();
    let mut wrong = Vec::new();
    for case in table["cases"].as_array().expect("test: cases") {
        let sql = case["sql"].as_str().expect("test: sql");
        let params = case.get("params").unwrap_or(&table["default_params"]);
        let text = format!("EXPLAIN {sql}");
        let outcome = execute(&mut db, &text, Some(&params.to_string()));
        let want = case.get("wasm_text").unwrap_or(&case["text"]);
        let got = class(&outcome, &text, case["refusal"].as_str());
        if got != *want {
            wrong.push(format!("{}: {got}, table says {want}", case["name"]));
        }
        let plan = outcome.map(|r| r.rows_json()).unwrap_or_default();
        for collection in case["tree_mentions"].as_array().into_iter().flatten() {
            let named = collection.as_str().expect("test: name");
            if !plan.contains(named) {
                wrong.push(format!(
                    "{} plan does not name {named}: {plan}",
                    case["name"]
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let count = execute(&mut db, "SELECT COUNT(*) FROM docs", None).expect("test: count");
    assert!(
        count.rows_json().contains('6'),
        "a case wrote: {}",
        count.rows_json()
    );
}
