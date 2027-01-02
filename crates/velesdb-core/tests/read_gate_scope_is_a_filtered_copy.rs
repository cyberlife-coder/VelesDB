//! What a row scope means, whatever the statement writes: the answer under a
//! scope on `c` is the answer of the same statement over a copy of `c` that
//! holds only the rows in scope.
//!
//! Every statement of the corpus runs under names chosen to reach the scope:
//! a `LET`, an alias, an output or a payload field called like the scope's
//! column, like the collection, or like another side.

#![cfg(feature = "persistence")]

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde_json::{json, Value};
use tempfile::TempDir;
use velesdb_core::velesql::{Condition, Parser};
use velesdb_core::{
    AccessDecision, AccessScope, Database, DatabaseObserver, DistanceMetric, HandleRead, Point,
    QueryAccessContext, Result,
};

/// The scopes the policy puts on `c`. The copy holds the rows each keeps.
const SCOPES: [&str; 6] = [
    "tenant = 'a'",
    "c.tenant = 'a'",
    "NOT (tenant = 'b')",
    "tenant IS NULL",
    "meta.tenant = 'a' OR k = 3",
    "id < 3",
];

/// What a statement binds before its SELECT.
const LETS: [&str; 5] = [
    "",
    "LET tenant = 1.0 ",
    "LET c = 1.0 ",
    "LET k = 9.0 ",
    "LET meta = 2.0 LET id = tenant ",
];

/// The names the sides `c`, `d` and `e` go by.
const NAMES: [[&str; 3]; 9] = [
    ["c", "d", "e"],
    ["x", "y", "z"],
    ["tenant", "y", "z"],
    ["x", "tenant", "meta"],
    ["x", "c", "z"],
    ["d", "c", "e"],
    ["meta", "k", "tenant"],
    ["c", "c", "e"],
    ["x", "y", "x"],
];

/// What reads one table, `{f}` its name.
const TABLE: [&str; 15] = [
    "SELECT * FROM {from}",
    "SELECT * FROM {from} WHERE {f}.k > 1 OR {f}.tenant = 'b'",
    "SELECT * FROM {from} WHERE {f}.tenant IS NULL OR c.tenant = 'b'",
    "SELECT * FROM {from} WHERE vector NEAR $v LIMIT 3",
    "SELECT * FROM {from} WHERE similarity(vector, $v) > 0.1 ORDER BY similarity(vector, $v)",
    "SELECT DISTINCT {f}.k AS tenant FROM {from}",
    "SELECT {f}.body AS tenant, ROW_NUMBER() OVER (ORDER BY {f}.id) AS c FROM {from}",
    "SELECT COUNT(*) AS tenant, SUM({f}.k) AS s FROM {from}",
    "SELECT {f}.k, COUNT(*) AS tenant FROM {from} GROUP BY {f}.k",
    "SELECT * FROM {from} WHERE {f}.k > (SELECT MIN(k) FROM c) ORDER BY {f}.id LIMIT 2",
    "SELECT {f}.k FROM {from} UNION SELECT k FROM c WHERE k > 1",
    "SELECT * FROM d EXCEPT SELECT * FROM {from} WHERE tenant = 'b' OR id < 9",
    // By the indexed column, in its order: a word out of scope finds no row.
    // No MATCH ranks here: a BM25 score weighs the terms of the whole
    // collection, so a copy scores the same rows otherwise.
    "SELECT * FROM {from} ORDER BY {f}.k LIMIT 2",
    "SELECT * FROM {from} WHERE {f}.body MATCH 'c2' OR {f}.body MATCH 'c4' ORDER BY {f}.k DESC LIMIT 3",
    "SELECT * FROM {from} WHERE {f}.k > 0 AND NOT ({f}.body MATCH 'c1') ORDER BY {f}.k LIMIT 2",
];

/// What reads a JOIN, `{f}`, `{g}` its first two sides.
const JOINED: [&str; 19] = [
    "SELECT * FROM {from}",
    "SELECT * FROM {from} WHERE {f}.id IS NOT NULL",
    "SELECT * FROM {from} WHERE {f}.id IS NULL OR {f}.tenant = 'b'",
    "SELECT * FROM {from} WHERE {g}.tenant = 'b' AND NOT ({f}.k = 1)",
    "SELECT * FROM {from} WHERE tenant = 'b' OR {g}.k > 1",
    "SELECT * FROM {from} WHERE vector NEAR $v",
    "SELECT * FROM {from} WHERE {f}.k > (SELECT MIN(k) FROM c)",
    "SELECT * FROM {from} ORDER BY similarity({f}.vector, $v)",
    "SELECT DISTINCT {f}.k AS tenant, {g}.k AS c FROM {from}",
    "SELECT {f}.body AS tenant, RANK() OVER (ORDER BY {g}.k) AS c FROM {from}",
    "SELECT COUNT(*) AS tenant, COUNT({f}.k) AS s FROM {from}",
    "SELECT {g}.k, COUNT(*) AS tenant FROM {from} GROUP BY {g}.k",
    "SELECT * FROM {from} UNION ALL SELECT * FROM c",
    "SELECT k FROM c WHERE k > 0 UNION SELECT {f}.k AS k FROM {from}",
    // The operand's own scope, not that of the statement's first read.
    "SELECT * FROM d UNION ALL SELECT * FROM {from}",
    "SELECT * FROM {from} ORDER BY {f}.k DESC, {f}.id, {g}.id LIMIT 3",
    // Words of rows in and out of scope, and of no row.
    "SELECT * FROM {from} WHERE NOT ({f}.body MATCH 'c2')",
    "SELECT COUNT(*) AS n FROM {from} WHERE NOT ({f}.body MATCH 'c1' OR {f}.body MATCH 'c4')",
    "SELECT * FROM {from} WHERE {f}.body MATCH 'c5' OR NOT ({g}.body MATCH 'd8' AND {f}.body MATCH 'c3')",
];

/// What writes the rows its `WHERE` selects.
const WRITES: [&str; 10] = [
    "UPDATE c SET seen = 1",
    "UPDATE c SET seen = 1 WHERE tenant = 'b' OR k = 2",
    "UPDATE c SET tenant = 'b' WHERE c.tenant IS NOT NULL",
    "UPDATE c SET seen = 1 WHERE id IN (1, 2, 3)",
    "UPDATE c SET seen = 1 WHERE k > (SELECT MIN(k) FROM c)",
    "DELETE FROM c WHERE tenant = 'b' OR k = 2",
    "DELETE FROM c WHERE c.tenant IS NULL OR c.k = 1",
    "DELETE FROM c WHERE id IN (2, 3, 4)",
    "DELETE FROM c WHERE c.id = 2 OR c.id = 1",
    "DELETE FROM c WHERE k = (SELECT MAX(k) FROM c)",
];

/// Narrows every read of `c`.
struct ScopeOnC(Condition);

impl DatabaseObserver for ScopeOnC {
    fn on_query_request(&self, ctx: &QueryAccessContext<'_>) -> Result<AccessDecision> {
        if ctx.collection != "c" {
            return Ok(AccessDecision::Allow);
        }
        // `AccessScope` is `#[non_exhaustive]`: no literal outside its crate.
        let mut scope = AccessScope::default();
        scope.filter = Some(self.0.clone());
        Ok(AccessDecision::AllowWithScope(scope))
    }
}

type Rows = Vec<(u64, Value)>;

fn rows(collection: &str) -> Rows {
    let row = |id: u64, tenant: Value, k: u64| {
        let body = format!("{collection}{id}");
        // Fields that bear the names of the sides hold the other tenant.
        let decoy = json!({ "tenant": if tenant == "a" { "b" } else { "a" }, "k": 7, "id": 1 });
        let payload = json!({
            "tenant": tenant, "k": k, "body": body, "meta": { "tenant": tenant },
            "c": decoy, "x": decoy, "d": decoy,
        });
        (id, payload)
    };
    match collection {
        "c" => vec![
            row(1, json!("a"), 1),
            row(2, json!("b"), 2),
            row(3, json!("a"), 2),
            row(4, json!("b"), 1),
            row(5, Value::Null, 3),
            (6, json!({ "k": 4, "body": "c6" })),
        ],
        "d" => vec![
            row(1, json!("b"), 1),
            row(2, json!("a"), 2),
            row(4, json!("a"), 9),
            row(8, json!("b"), 2),
        ],
        _ => vec![row(2, json!("a"), 1), row(4, json!("b"), 3)],
    }
}

fn fill(db: &Database, name: &str, rows: Rows) {
    db.create_vector_collection(name, 2, DistanceMetric::Euclidean)
        .expect("test: create");
    let collection = db.get_vector_collection(name).expect("test: registered");
    let points = rows.into_iter().map(|(id, payload)| {
        let x = f32::from(u8::try_from(id).expect("test: small id"));
        Point::new(id, vec![x, 1.0], Some(payload))
    });
    collection.upsert(points).expect("test: rows");
    collection.create_index("k").expect("test: index k");
}

/// The database a policy scopes, and one whose `c` holds only the rows in
/// scope, under no policy.
fn scoped_and_copy(scope: &str) -> [(TempDir, Database); 2] {
    let probe = Parser::parse(&format!("SELECT * FROM c WHERE {scope}")).expect("test: scope");
    let policy = ScopeOnC(probe.select.where_clause.clone().expect("test: a WHERE"));
    let open = |policy: Option<ScopeOnC>| {
        let dir = TempDir::new().expect("test: tempdir");
        let db = match policy {
            Some(policy) => Database::open_with_observer(dir.path(), Arc::new(policy)),
            None => Database::open(dir.path()),
        };
        (dir, db.expect("test: open"))
    };
    let whole = open(None);
    fill(&whole.1, "c", rows("c"));
    let kept = whole.1.execute_query(&probe, &HashMap::new());
    let kept: Vec<u64> = kept
        .expect("test: probe")
        .iter()
        .map(|r| r.point.id)
        .collect();
    assert!(
        !kept.is_empty() && kept.len() < 6,
        "{scope} splits the rows"
    );
    let (scoped, copy) = (open(Some(policy)), open(None));
    for (db, held) in [
        (&scoped.1, rows("c")),
        (
            &copy.1,
            rows("c")
                .into_iter()
                .filter(|(id, _)| kept.contains(id))
                .collect(),
        ),
    ] {
        fill(db, "c", held);
        fill(db, "d", rows("d"));
        fill(db, "e", rows("e"));
    }
    [scoped, copy]
}

/// What `sql` answers: its rows whole, in one order whatever the read's, or
/// its refusal.
fn answer(db: &Database, sql: &str) -> Result<Vec<String>> {
    let query = Parser::parse(sql).unwrap_or_else(|e| panic!("test: {sql}: {e}"));
    let params = HashMap::from([("v".to_string(), json!([0.0, 1.0]))]);
    let mut rows = match db.execute_statement(&query, &params)? {
        HandleRead::Rows(rows) => rows
            .iter()
            .map(|row| json!([row.point.id, row.score, row.point.payload]).to_string())
            .collect(),
        HandleRead::Aggregate(Value::Array(groups)) => {
            groups.iter().map(ToString::to_string).collect()
        }
        HandleRead::Aggregate(row) => vec![row.to_string()],
        other => panic!("test: {sql}: {other:?}"),
    };
    rows.sort_unstable();
    Ok(rows)
}

fn side(table: &str, name: &str) -> String {
    if table == name {
        table.to_string()
    } else {
        format!("{table} {name}")
    }
}

/// The FROM clauses of a JOIN, of every type, on several keys, and of chains.
fn joins([f, g, h]: [&str; 3]) -> Vec<String> {
    let [base, first, last] = [side("c", f), side("d", g), side("e", h)];
    let of_kind = |kind| {
        [
            format!("{base} {kind} JOIN {first} ON {f}.id = {g}.id"),
            format!("{base} {kind} JOIN {first} ON {f}.k = {g}.k"),
            format!(
                "{base} {kind} JOIN {first} ON {f}.id = {g}.id RIGHT JOIN {last} ON {g}.id = {h}.id"
            ),
            format!("{base} JOIN {first} ON {f}.k = {g}.k {kind} JOIN {last} ON {f}.id = {h}.id"),
        ]
    };
    ["INNER", "LEFT", "RIGHT", "FULL"]
        .into_iter()
        .flat_map(of_kind)
        .collect()
}

/// The statements of the corpus that read, under one set of names. A JOIN is
/// asked for one `LET` in `turn`, each of them over the scopes and the names.
fn reads(names: [&str; 3], turn: usize) -> Vec<String> {
    let [f, g, _] = names;
    let table = TABLE.iter().map(|sql| sql.replace("{from}", &side("c", f)));
    let table = table.flat_map(|sql| LETS.map(|bound| format!("{bound}{sql}")));
    let joined = joins(names)
        .into_iter()
        .flat_map(|from| JOINED.map(|sql| sql.replace("{from}", &from)))
        .enumerate()
        .filter(|(at, _)| (at + turn).is_multiple_of(3))
        .map(|(at, sql)| format!("{}{sql}", LETS[(at / 3 + turn) % LETS.len()]));
    let written = table.chain(joined);
    written
        .map(|sql| sql.replace("{f}", f).replace("{g}", g))
        .collect()
}

#[test]
fn a_read_under_a_scope_is_the_read_of_a_filtered_copy() {
    let mut differ = BTreeMap::new();
    let (mut ran, mut refused) = (0, 0);
    for (turn, scope) in SCOPES.into_iter().enumerate() {
        let [(_scoped, scoped), (_copy, copy)] = scoped_and_copy(scope);
        let named = NAMES.into_iter().enumerate();
        for sql in named.flat_map(|(at, names)| reads(names, turn + at)) {
            let (under, over) = (answer(&scoped, &sql), answer(&copy, &sql));
            let same = match (&under, &over) {
                (Ok(under), Ok(over)) => under == over,
                (Err(under), Err(over)) => under.to_string() == over.to_string(),
                _ => false,
            };
            *(if over.is_ok() { &mut ran } else { &mut refused }) += 1;
            if !same {
                differ.insert(format!("{scope}: {sql}"), (under, over));
            }
        }
    }
    assert!(ran > 5_000, "the corpus runs: {ran} ran, {refused} refused");
    let first: Vec<_> = differ.iter().take(3).collect();
    let (count, asked) = (differ.len(), ran + refused);
    assert!(count == 0, "{count} of {asked} differ, first {first:#?}");
}

/// The rows `c` holds, by id, read past the gate.
fn stored(db: &Database) -> BTreeMap<u64, Option<Value>> {
    let c = db.get_vector_collection("c").expect("test: c");
    let held = c
        .get(&[1, 2, 3, 4, 5, 6])
        .expect("test: read")
        .into_iter()
        .flatten();
    held.map(|point| (point.id, point.payload)).collect()
}

#[test]
fn a_write_under_a_scope_is_the_write_of_a_filtered_copy() {
    for scope in SCOPES {
        for sql in WRITES {
            let [(_scoped, scoped), (_copy, copy)] = scoped_and_copy(scope);
            let (before, mut kept) = (stored(&scoped), stored(&copy));
            let query = Parser::parse(sql).expect("test: parse");
            let written = copy.execute_query(&query, &HashMap::new());
            let written = written.unwrap_or_else(|e| panic!("test: {sql}: {e}"));
            let answer = scoped.execute_query(&query, &HashMap::new());
            let answer = answer.unwrap_or_else(|e| panic!("{scope}: {sql}: {e}"));

            let touched = stored(&copy);
            let expected = before.into_iter().filter_map(|(id, row)| {
                // A row out of scope stays as it was.
                match kept.remove(&id) {
                    None => Some((id, row)),
                    Some(_) => touched.get(&id).map(|row| (id, row.clone())),
                }
            });
            assert_eq!(stored(&scoped), expected.collect(), "{scope}: {sql}");
            if sql.starts_with("UPDATE") {
                let count = json!({ "affected_count": written.len() });
                assert_eq!(answer[0].point.payload, Some(count), "{scope}: {sql}");
            }
        }
    }
}

#[test]
fn an_explain_counts_nothing_under_a_scope() {
    let [(_scoped, scoped), (_copy, copy)] = scoped_and_copy("tenant = 'a'");
    for sql in [
        "SELECT * FROM c",
        "SELECT * FROM c x RIGHT JOIN d y ON x.id = y.id",
        "SELECT * FROM d UNION SELECT * FROM c",
        "SELECT * FROM d WHERE k > (SELECT MIN(k) FROM c)",
    ] {
        let query = Parser::parse(sql).expect("test: parse");
        let explained = Parser::parse(&format!("EXPLAIN {sql}")).expect("test: parse");
        for (db, refuses) in [(&scoped, true), (&copy, false)] {
            let params = HashMap::new();
            let analyzed = db.explain_analyze_query(&query, &params).err();
            let planned = db.execute_query(&explained, &params).err();
            for refusal in [analyzed, planned] {
                let told = refusal.map(|error| error.to_string());
                let scope = |text: &String| text.contains("scope narrowing is not supported");
                assert_eq!(told.as_ref().is_some_and(scope), refuses, "{sql}: {told:?}");
            }
        }
    }
}
