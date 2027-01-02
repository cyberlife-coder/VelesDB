//! Under a row scope a row whose payload cannot be read is not there for the
//! caller: no scope can be shown to keep it. An `UPDATE` or a `DELETE`
//! answers for it as for an id no row has, and does not write it.

use std::sync::Arc;

use serde_json::{json, Value};

use super::unread_row_tests::{fill, payloads, run, Damaged, KINDS};
use super::Database;
use crate::error::Result;
use crate::velesql::{Condition, Parser};
use crate::{AccessDecision, AccessScope, DatabaseObserver, QueryAccessContext, SearchResult};

/// Answers every read with a scope, `None` one that keeps every row.
struct Scoped(Option<Condition>);

impl DatabaseObserver for Scoped {
    fn on_query_request(&self, _: &QueryAccessContext<'_>) -> Result<AccessDecision> {
        Ok(AccessDecision::AllowWithScope(AccessScope {
            filter: self.0.clone(),
            ..AccessScope::default()
        }))
    }
}

/// Row 2 is of tenant b, rows 1 and 3 of tenant a.
fn payload(id: u64) -> Value {
    let tenant = if id == 2 { "b" } else { "a" };
    json!({ "tag": format!("old{id}"), "keep": id, "tenant": tenant })
}

/// The database of a caller scoped to `scope`.
fn scoped_to(scope: Option<&str>) -> (tempfile::TempDir, Database) {
    let filter = scope.and_then(|scope| {
        let probe = Parser::parse(&format!("SELECT * FROM c WHERE {scope}"));
        probe.expect("test: scope").select.where_clause
    });
    let dir = tempfile::tempdir().expect("test: tempdir");
    let db =
        Database::open_with_observer(dir.path(), Arc::new(Scoped(filter))).expect("test: database");
    fill(&db, payload);
    (dir, db)
}

/// What a caller sees of an answer.
fn seen(answer: Result<Vec<SearchResult>>) -> std::result::Result<Vec<(u64, Value)>, String> {
    let row = |row: SearchResult| (row.point.id, row.point.payload.unwrap_or_default());
    answer
        .map(|rows| rows.into_iter().map(row).collect())
        .map_err(|error| error.to_string())
}

fn affected(count: u64) -> Vec<(u64, Value)> {
    vec![(0, json!({ "affected_count": count }))]
}

/// A statement naming `id`, whose payload cannot be read, answers as one
/// naming an id no row has, and writes nothing.
fn is_not_there(scope: &str, id: u64) {
    for name in KINDS {
        let (dir, db) = scoped_to(Some(scope));
        let damaged = Damaged::row(dir.path(), name, id);

        let update = format!("UPDATE {name} SET x = 1");
        for statement in [update, format!("DELETE FROM {name}")] {
            let missing = seen(run(&db, &format!("{statement} WHERE id = 99")));
            let unread = seen(run(&db, &format!("{statement} WHERE id = {id}")));
            assert_eq!(unread, missing, "{statement}, {scope}: row {id}");
            assert!(unread.is_ok(), "{statement}, {scope}: {unread:?}");
            let several = seen(run(&db, &format!("{statement} WHERE id IN (99, {id})")));
            assert_eq!(several, missing, "{statement}, {scope}: ids");
        }

        damaged.repair();
        let stored: Vec<_> = (1..=3).map(|id| Some(payload(id))).collect();
        assert_eq!(payloads(&db, name), stored, "{name}, {scope}");
    }
}

#[test]
fn a_damaged_row_outside_the_scope_answers_as_a_missing_one() {
    is_not_there("tenant = 'a'", 2);
}

#[test]
fn a_damaged_row_of_the_scope_answers_as_a_missing_one() {
    is_not_there("tenant = 'a'", 3);
}

/// A scope that keeps a row without the field keeps no row that cannot be
/// shown to be without it.
#[test]
fn a_scope_an_absent_field_satisfies_does_not_keep_a_damaged_row() {
    is_not_there("tenant IS NULL", 2);
    is_not_there("NOT (tenant = 'a')", 2);
}

/// A statement over every row writes and counts the ones of the scope that
/// read, whichever side of the scope the damaged row is on.
#[test]
fn a_scan_leaves_a_damaged_row_out() {
    for (damaged, written) in [(2, vec![1, 3]), (3, vec![1])] {
        for name in KINDS {
            let (dir, db) = scoped_to(Some("tenant = 'a'"));
            let unread = Damaged::row(dir.path(), name, damaged);

            let update = seen(run(&db, &format!("UPDATE {name} SET x = 1")));
            assert_eq!(
                update,
                Ok(affected(written.len() as u64)),
                "{name}: {damaged}"
            );
            let none = seen(run(&db, &format!("DELETE FROM {name} WHERE tag IS NULL")));
            assert_eq!(none, Ok(Vec::new()), "{name}: {damaged}");
            let updated = |id: u64| {
                let mut row = payload(id);
                if written.contains(&id) {
                    row["x"] = json!(1);
                }
                Some(row)
            };
            unread.repair();
            let expected: Vec<_> = (1..=3).map(updated).collect();
            assert_eq!(payloads(&db, name), expected, "{name}: updated");

            let unread = Damaged::row(dir.path(), name, damaged);
            let delete = seen(run(&db, &format!("DELETE FROM {name} WHERE keep >= 1")));
            assert_eq!(delete, Ok(Vec::new()), "{name}: {damaged}");
            unread.repair();
            let left = |id: u64| updated(id).filter(|_| !written.contains(&id));
            let expected: Vec<_> = (1..=3).map(left).collect();
            assert_eq!(payloads(&db, name), expected, "{name}: deleted");
        }
    }
}

/// A caller of every row is told: the row is theirs.
#[test]
fn an_answer_that_narrows_nothing_leaves_the_error() {
    let (dir, db) = scoped_to(None);
    let _damaged = Damaged::row(dir.path(), "docs", 2);

    for sql in [
        "UPDATE docs SET x = 1",
        "UPDATE docs SET x = 1 WHERE id = 2",
        "DELETE FROM docs WHERE tag IS NULL",
    ] {
        let refused = run(&db, sql).expect_err(sql);
        assert_eq!(refused.code(), "VELES-011", "{sql}: {refused}");
    }
}

/// A scoped read fails as any other: the row may be the caller's, and an
/// answer without it would hide that. What it is told is neither which row
/// nor whose.
#[test]
fn a_scoped_read_fails_without_telling_which_row() {
    for damaged in [2, 3] {
        for name in KINDS {
            let (dir, db) = scoped_to(Some("tenant = 'a'"));
            let _unread = Damaged::row(dir.path(), name, damaged);

            let told = seen(run(&db, &format!("SELECT * FROM {name} WHERE keep >= 1")));
            let told = told.expect_err("test: a row of the answer cannot be read");
            assert!(told.contains("cannot be read"), "{told}");
            for what in [
                name,
                &format!("id={damaged}"),
                &format!("old{damaged}"),
                "tenant",
            ] {
                assert!(!told.contains(what), "{name}, row {damaged}: {told}");
            }
        }
    }
}
