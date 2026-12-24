//! What an executor may read of a statement the gate admitted.

use super::*;
use crate::velesql::Parser;

/// `sql` as admitted under an observer whose answers `decisions` records.
fn admitted<'q>(query: &'q Query, decisions: Option<&'q GateDecisions>) -> AuthorizedQuery<'q> {
    AuthorizedQuery {
        query: Cow::Borrowed(query),
        target: Some(&query.select.from),
        decisions,
    }
}

fn parse(sql: &str) -> Query {
    Parser::parse(sql).expect("test: parse")
}

/// GIVEN a statement admitted by an observer
/// WHEN an executor asks for the scope of a read the gate decided nothing of
/// THEN it is refused: no answer is not an answer of no scope
#[test]
fn a_read_the_gate_did_not_decide_is_refused() {
    let query = parse("SELECT * FROM c JOIN d ON c.id = d.id");
    let decisions = GateDecisions::default();

    let undecided = admitted(&query, Some(&decisions)).scope_of(&query.select);
    let refusal = undecided.expect_err("nothing was decided");
    assert_eq!(refusal.code(), "VELES-009");
    assert!(refusal.to_string().contains("no read of 'c'"), "{refusal}");

    // An answer about another collection, or another kind of read of this
    // one, decides nothing of this read.
    decisions.record("d", QueryOperationKind::Select, &RawGateOutcome::Allow);
    let graph = QueryOperationKind::GraphTraversal;
    decisions.record("c", graph, &RawGateOutcome::Allow);
    let undecided = admitted(&query, Some(&decisions)).scope_of(&query.select);
    assert!(undecided.is_err(), "{undecided:?}");

    decisions.record("c", QueryOperationKind::Select, &RawGateOutcome::Allow);
    let decided = admitted(&query, Some(&decisions)).scope_of(&query.select);
    assert_eq!(decided.expect("test: decided"), None);
}

/// GIVEN a decided scope
/// WHEN an executor asks for it
/// THEN it is that read's, written on the row's own columns, and no other
/// select of the statement is given it
#[test]
fn a_scope_is_given_to_the_read_it_was_decided_for() {
    let query =
        parse("SELECT * FROM d JOIN c ON c.id = d.id UNION SELECT * FROM c JOIN d ON c.id = d.id");
    let probe = parse("SELECT * FROM c WHERE c.tenant = 'a'")
        .select
        .where_clause;
    let decisions = GateDecisions::default();
    let scope = AccessScope {
        filter: probe,
        ..AccessScope::default()
    };
    decisions.record("d", QueryOperationKind::Select, &RawGateOutcome::Allow);
    let scoped = RawGateOutcome::Scope(scope);
    decisions.record("c", QueryOperationKind::Select, &scoped);

    let admitted = admitted(&query, Some(&decisions));
    assert_eq!(admitted.scope_of(&query.select).expect("test: d"), None);
    let operand = &query.compound.as_ref().expect("test: compound").operations[0].1;
    let expected = parse("SELECT * FROM c WHERE tenant = 'a'")
        .select
        .where_clause;
    assert_eq!(admitted.scope_of(operand).expect("test: c"), expected);
}

/// GIVEN no observer
/// WHEN an executor asks for a scope
/// THEN every row is read
#[test]
fn without_an_observer_no_read_is_scoped() {
    let query = parse("SELECT * FROM c JOIN d ON c.id = d.id");
    let scope = admitted(&query, None).scope_of(&query.select);
    assert_eq!(scope.expect("test: no gate"), None);
}
