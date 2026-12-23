#![cfg(feature = "persistence")]
//! The score-variable table of `docs/VELESQL_SPEC.md`, held to the engine.
//!
//! A score variable does not always read the score its name says: on a row
//! the engine tagged with no component, every variable reads the row's
//! primary score. The page states what each variable reads for each kind of
//! statement; this file measures it and requires the page to print that row.
//!
//! The measure is an order. Each fixture row has a `rank` that runs against
//! every score, so `ORDER BY <variable> * 100000 + rank DESC` returns the
//! order of the score the variable reads, and the order of `rank` alone when
//! it reads `0`.
//!
//! When the engine changes what a variable reads, the case here and the row
//! of the page change together.
//!
//! The page also has two "Variable | Reads" tables, one per variable: the
//! full one under Score Variables and its summary further down. Each of their
//! cells is held here beside the fact it states, and the fact is checked
//! against the measured cases, or measured itself for `similarity()`.

use std::collections::HashMap;

use serde_json::{json, Value};
use tempfile::TempDir;
use velesdb_core::{velesql::Parser, Database, DistanceMetric, GraphEdge, Point, SearchResult};

const VARIABLES: [&str; 5] = [
    "vector_score",
    "bm25_score",
    "sparse_score",
    "graph_score",
    "fused_score",
];

/// What a variable reads, with the order of ids that proves it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Reads {
    Zero,
    Dense,
    Bm25,
    Sparse,
    Fused(&'static [u64]),
    Similarity,
}

impl Reads {
    /// The cell of the page.
    fn cell(self) -> &'static str {
        match self {
            Self::Zero => "0",
            Self::Dense => "Dense score",
            Self::Bm25 => "BM25 score",
            Self::Sparse => "Sparse score",
            Self::Fused(_) => "Fused score",
            Self::Similarity => "Similarity score",
        }
    }

    /// The ids in the order of the score read, best first; `rank` runs the
    /// other way on every fixture.
    fn order(self) -> &'static [u64] {
        match self {
            Self::Zero => &[4, 3, 2, 1],
            Self::Dense => &[1, 2, 3, 4],
            Self::Bm25 => &[3, 1, 2, 4],
            Self::Sparse => &[3, 1, 4, 2],
            Self::Fused(order) => order,
            Self::Similarity => &[2, 3, 4],
        }
    }
}

/// One row of the page: a kind of statement and what the five variables read.
struct Case {
    row: &'static str,
    /// The statement up to its ORDER BY.
    statement: &'static str,
    reads: [Reads; 5],
}

const NEAR_SPARSE: Reads = Reads::Fused(&[1, 3, 2, 4]);
const NEAR_TEXT: Reads = Reads::Fused(&[1, 3, 2, 4]);
const MULTI_VECTOR: Reads = Reads::Fused(&[1, 4, 2, 3]);

const SELECT_CASES: [Case; 8] = [
    Case {
        row: "`NEAR`",
        statement: "SELECT * FROM docs WHERE vector NEAR $v",
        reads: [
            Reads::Dense,
            Reads::Zero,
            Reads::Zero,
            Reads::Zero,
            Reads::Dense,
        ],
    },
    Case {
        row: "`similarity()` threshold",
        statement: "SELECT * FROM docs WHERE similarity(vector, $v) > 0.1",
        reads: [
            Reads::Dense,
            Reads::Zero,
            Reads::Zero,
            Reads::Zero,
            Reads::Dense,
        ],
    },
    Case {
        row: "Text `MATCH`",
        statement: "SELECT * FROM docs WHERE content MATCH 'alpha'",
        reads: [
            Reads::Zero,
            Reads::Bm25,
            Reads::Zero,
            Reads::Zero,
            Reads::Bm25,
        ],
    },
    Case {
        row: "`NEAR` + text `MATCH`",
        statement: "SELECT * FROM docs WHERE vector NEAR $v AND content MATCH 'alpha'",
        reads: [
            Reads::Dense,
            Reads::Bm25,
            Reads::Zero,
            Reads::Zero,
            NEAR_TEXT,
        ],
    },
    Case {
        row: "`SPARSE_NEAR`",
        statement: "SELECT * FROM docs WHERE vector SPARSE_NEAR $sv",
        reads: [Reads::Sparse; 5],
    },
    Case {
        row: "`NEAR` + `SPARSE_NEAR`",
        statement: "SELECT * FROM docs WHERE vector NEAR $v AND vector SPARSE_NEAR $sv",
        reads: [NEAR_SPARSE; 5],
    },
    Case {
        row: "`NEAR_FUSED`",
        statement: "SELECT * FROM docs WHERE vector NEAR_FUSED [$v, $v2] USING FUSION 'maximum'",
        reads: [MULTI_VECTOR; 5],
    },
    Case {
        row: "No search clause",
        statement: "SELECT * FROM docs WHERE rank > 0",
        reads: [Reads::Zero; 5],
    },
];

const MATCH_CASES: [Case; 2] = [
    Case {
        row: "Graph `MATCH` with a `similarity()` condition",
        statement:
            "MATCH (a:Hub)-[:LINK]->(b:Item) WHERE similarity(b.embedding, $v) > 0.0 RETURN b",
        reads: [Reads::Similarity; 5],
    },
    Case {
        row: "Graph `MATCH` without one",
        statement: "MATCH (a:Hub)-[:LINK]->(b:Item) RETURN b",
        reads: [Reads::Zero; 5],
    },
];

fn point(id: u64, vector: [f32; 4], sparse: f32, content: &str) -> Point {
    serde_json::from_value(json!({
        "id": id,
        "vector": vector,
        "sparse_vector": {"indices": [7], "values": [sparse]},
        "payload": {"content": content, "rank": id},
    }))
    .expect("test: the point deserializes")
}

fn node(id: u64, vector: [f32; 4], label: &str) -> Point {
    Point::new(
        id,
        vector.to_vec(),
        Some(json!({"_labels": [label], "rank": id})),
    )
}

/// `docs`: four points whose dense, BM25 and sparse orders all differ, and
/// differ from `rank`. `graph`: a hub linked to three items, closest first.
fn database() -> (TempDir, Database) {
    let dir = TempDir::new().expect("test: a temp dir");
    let db = Database::open(dir.path()).expect("test: the database opens");
    for name in ["docs", "graph"] {
        db.create_vector_collection(name, 4, DistanceMetric::Cosine)
            .expect("test: the collection is created");
    }
    let docs = db.get_vector_collection("docs").expect("test: docs exists");
    docs.upsert(vec![
        point(1, [1.0, 0.0, 0.0, 0.0], 0.6, "alpha alpha beta"),
        point(2, [0.9, 0.3, 0.0, 0.0], 0.1, "alpha beta gamma delta"),
        point(3, [0.6, 0.6, 0.0, 0.0], 0.9, "alpha alpha alpha"),
        point(4, [0.2, 0.9, 0.0, 0.0], 0.3, "gamma"),
    ])
    .expect("test: the points are stored");
    let graph = db
        .get_vector_collection("graph")
        .expect("test: graph exists");
    graph
        .upsert(vec![
            node(1, [1.0, 0.0, 0.0, 0.0], "Hub"),
            node(2, [1.0, 0.0, 0.0, 0.0], "Item"),
            node(3, [0.5, 0.5, 0.0, 0.0], "Item"),
            node(4, [0.1, 0.9, 0.0, 0.0], "Item"),
        ])
        .expect("test: the nodes are stored");
    for target in 2..=4 {
        let edge = GraphEdge::new(target, 1, target, "LINK").expect("test: the edge is valid");
        graph.add_edge(edge).expect("test: the edge is stored");
    }
    (dir, db)
}

fn params() -> HashMap<String, Value> {
    HashMap::from([
        ("v".to_string(), json!([1.0, 0.0, 0.0, 0.0])),
        ("v2".to_string(), json!([0.0, 1.0, 0.0, 0.0])),
        ("sv".to_string(), json!({"indices": [7], "values": [1.0]})),
    ])
}

/// The ids `statement` returns, in order, or the error it is refused with.
fn ids(db: &Database, statement: &str) -> Result<Vec<u64>, String> {
    let query = Parser::parse(statement).map_err(|e| e.to_string())?;
    let rows = if statement.starts_with("MATCH") {
        db.get_vector_collection("graph")
            .expect("test: graph exists")
            .execute_query(&query, &params())
    } else {
        db.execute_query(&query, &params())
    };
    rows.map(|rows| rows.iter().map(row_id).collect())
        .map_err(|e| e.to_string())
}

/// The id a row stands for: the node bound to `b` in a MATCH row, the point
/// of a SELECT row.
fn row_id(row: &SearchResult) -> u64 {
    row.point
        .payload
        .as_ref()
        .and_then(|payload| payload["_bindings"]["b"].as_u64())
        .unwrap_or(row.point.id)
}

/// `order`, kept to the ids the statement returns.
fn within(order: &[u64], returned: &[u64]) -> Vec<u64> {
    order
        .iter()
        .copied()
        .filter(|id| returned.contains(id))
        .collect()
}

fn assert_reads(db: &Database, case: &Case) {
    let returned = ids(db, &format!("{} LIMIT 10", case.statement))
        .unwrap_or_else(|e| panic!("{}: the statement runs: {e}", case.row));
    for (variable, reads) in VARIABLES.iter().zip(case.reads) {
        let ordered = format!(
            "{} ORDER BY {variable} * 100000 + rank DESC LIMIT 10",
            case.statement
        );
        assert_eq!(
            ids(db, &ordered),
            Ok(within(reads.order(), &returned)),
            "{}: `{variable}` reads {reads:?} ({ordered})",
            case.row
        );
    }
}

fn page_row(case: &Case) -> String {
    let cells = case.reads.map(Reads::cell);
    format!("| {} | {} |", case.row, cells.join(" | "))
}

#[test]
fn a_select_reads_what_the_case_says_for_each_variable() {
    let (_dir, db) = database();

    for case in &SELECT_CASES {
        assert_reads(&db, case);
    }
}

#[test]
fn a_graph_match_reads_the_similarity_score_or_zero_under_every_name() {
    let (_dir, db) = database();

    for case in &MATCH_CASES {
        assert_reads(&db, case);
    }
}

/// The variable alone is a SELECT form: it ranks by the score the arithmetic
/// form reads.
#[test]
fn a_variable_alone_ranks_a_select_by_the_score_it_reads() {
    let (_dir, db) = database();

    for case in &SELECT_CASES {
        for (variable, reads) in VARIABLES.iter().zip(case.reads) {
            if reads == Reads::Zero {
                continue;
            }
            let ordered = format!("{} ORDER BY {variable} DESC LIMIT 10", case.statement);
            let returned = ids(&db, &ordered).expect("test: the statement runs");
            assert_eq!(
                returned,
                within(reads.order(), &returned),
                "{}: {ordered}",
                case.row
            );
        }
    }
}

#[test]
fn a_variable_alone_is_refused_in_a_graph_match() {
    let (_dir, db) = database();

    for variable in VARIABLES {
        let ordered = format!(
            "{} ORDER BY {variable} DESC LIMIT 10",
            MATCH_CASES[0].statement
        );
        let refusal = ids(&db, &ordered).expect_err("test: the statement is refused");
        assert!(refusal.contains("V015"), "{ordered}: {refusal}");
    }
}

#[test]
fn similarity_is_refused_where_no_vector_search_runs() {
    let (_dir, db) = database();

    for statement in [SELECT_CASES[2].statement, SELECT_CASES[7].statement] {
        let ordered = format!("{statement} ORDER BY similarity() * 100000 + rank DESC LIMIT 10");
        let refusal = ids(&db, &ordered).expect_err("test: the statement is refused");
        assert!(refusal.contains("V006"), "{ordered}: {refusal}");
    }
}

#[test]
fn the_page_prints_the_row_of_every_case() {
    let path =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/VELESQL_SPEC.md");
    let page = std::fs::read_to_string(path).expect("test: the spec is readable");

    for case in SELECT_CASES.iter().chain(&MATCH_CASES) {
        let row = page_row(case);
        assert!(
            page.lines().any(|line| line == row),
            "docs/VELESQL_SPEC.md has no line `{row}`: the page and the engine disagree on that case"
        );
    }
}

const VARIABLE_HEADER: &str = "| Variable | Reads |";

/// One row of the two "Variable | Reads" tables: the cell of the full table,
/// the cell of the summary, and the check of what they state.
struct Claim {
    variable: &'static str,
    cells: [&'static str; 2],
    holds: fn(&Database),
}

const CLAIMS: [Claim; 6] = [
    Claim {
        variable: "vector_score",
        cells: [
            "The dense similarity, on a row the engine tagged with one: a `NEAR` row (with or without a metadata filter or a text `MATCH`), a row a `similarity()` threshold scored, `ORDER BY similarity(field, $v)` on a row no search scored",
            "The dense similarity, on a row a dense search scored",
        ],
        holds: vector_score_is_the_dense_score_of_a_dense_search,
    },
    Claim {
        variable: "bm25_score",
        cells: [
            "The BM25 score, on a row a text `MATCH` scored",
            "The BM25 score, on a row a text `MATCH` scored",
        ],
        holds: bm25_score_is_the_score_of_a_text_match,
    },
    Claim {
        variable: "sparse_score",
        cells: [
            "Never recorded as a component. On a `SPARSE_NEAR` row it reads the row's primary score, which is the sparse score",
            "Never recorded as a component; on a `SPARSE_NEAR` row it reads the primary (sparse) score",
        ],
        holds: sparse_score_is_the_primary_score_of_a_sparse_row,
    },
    Claim {
        variable: "graph_score",
        cells: [
            "Reserved: no execution path computes a graph relevance score, and none is ever recorded",
            "Reserved, never recorded",
        ],
        holds: graph_score_reads_no_score_of_its_own,
    },
    Claim {
        variable: "fused_score",
        cells: [
            "The row's primary score, fused or not",
            "The row's primary score, fused or not",
        ],
        holds: fused_score_is_the_fused_score_of_a_fused_row,
    },
    Claim {
        variable: "similarity()",
        cells: [
            "The row's primary score. Refused with `V006` in a statement that runs no vector search (a text `MATCH` alone, a metadata filter alone)",
            "The row's primary score; refused (`V006`) where no vector search runs",
        ],
        holds: similarity_is_the_primary_score_where_a_vector_search_runs,
    },
];

const DENSE_ROWS: [&str; 3] = [
    "`NEAR`",
    "`similarity()` threshold",
    "`NEAR` + text `MATCH`",
];
const TEXT_ROWS: [&str; 2] = ["Text `MATCH`", "`NEAR` + text `MATCH`"];
const FUSED_ROWS: [&str; 3] = [
    "`NEAR` + text `MATCH`",
    "`NEAR` + `SPARSE_NEAR`",
    "`NEAR_FUSED`",
];

fn every_case() -> impl Iterator<Item = &'static Case> {
    SELECT_CASES.iter().chain(MATCH_CASES.iter())
}

/// The rows of the statement table on which the variable of `column` reads
/// what `test` accepts.
fn rows_where(column: usize, test: impl Fn(Reads) -> bool) -> Vec<&'static str> {
    every_case()
        .filter(|case| test(case.reads[column]))
        .map(|case| case.row)
        .collect()
}

/// The rows on which the variable of `column` reads a score that is neither
/// `0` nor the row's primary score (`fused_score`).
fn rows_apart_from_the_primary(column: usize) -> Vec<&'static str> {
    every_case()
        .filter(|case| case.reads[column] != Reads::Zero && case.reads[column] != case.reads[4])
        .map(|case| case.row)
        .collect()
}

fn vector_score_is_the_dense_score_of_a_dense_search(_: &Database) {
    assert_eq!(rows_where(0, |reads| reads == Reads::Dense), DENSE_ROWS);
}

fn bm25_score_is_the_score_of_a_text_match(_: &Database) {
    assert_eq!(rows_where(1, |reads| reads == Reads::Bm25), TEXT_ROWS);
}

fn sparse_score_is_the_primary_score_of_a_sparse_row(_: &Database) {
    assert_eq!(
        rows_where(2, |reads| reads == Reads::Sparse),
        ["`SPARSE_NEAR`"]
    );
    assert_eq!(rows_apart_from_the_primary(2), Vec::<&str>::new());
}

fn graph_score_reads_no_score_of_its_own(_: &Database) {
    assert_eq!(rows_apart_from_the_primary(3), Vec::<&str>::new());
}

fn fused_score_is_the_fused_score_of_a_fused_row(_: &Database) {
    assert_eq!(
        rows_where(4, |reads| matches!(reads, Reads::Fused(_))),
        FUSED_ROWS
    );
}

/// What `similarity()` reads on the rows of `case`: the primary score, a
/// refusal, or what it reads instead.
fn similarity_reads(db: &Database, case: &Case) -> String {
    let ordered = format!(
        "{} ORDER BY similarity() * 100000 + rank DESC LIMIT 10",
        case.statement
    );
    match ids(db, &ordered) {
        Ok(returned) if returned == within(case.reads[4].order(), &returned) => {
            "the primary score".to_string()
        }
        Ok(returned) => format!("the order {returned:?}"),
        Err(refusal) if refusal.contains("V006") => "refused with V006".to_string(),
        Err(refusal) => format!("an error: {refusal}"),
    }
}

fn similarity_is_the_primary_score_where_a_vector_search_runs(db: &Database) {
    let measured: Vec<(&str, String)> = every_case()
        .map(|case| (case.row, similarity_reads(db, case)))
        .collect();
    let stated: Vec<(&str, String)> = every_case()
        .map(|case| {
            let reads = match case.row {
                "Text `MATCH`" | "No search clause" => "refused with V006",
                _ => "the primary score",
            };
            (case.row, reads.to_string())
        })
        .collect();
    assert_eq!(measured, stated);
}

/// The `(variable, reads)` rows of every "| Variable | Reads |" table.
fn variable_tables(page: &str) -> Vec<Vec<(String, String)>> {
    page.split(VARIABLE_HEADER)
        .skip(1)
        .map(|table| {
            table
                .lines()
                .skip(2)
                .take_while(|line| line.starts_with('|'))
                .map(|line| {
                    let (variable, reads) = line
                        .trim_matches('|')
                        .split_once('|')
                        .expect("test: a row has two cells");
                    let variable = variable.trim().trim_matches('`');
                    (variable.to_string(), reads.trim().to_string())
                })
                .collect()
        })
        .collect()
}

#[test]
fn both_variable_tables_print_what_the_engine_bears_out() {
    let path =
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/VELESQL_SPEC.md");
    let page = std::fs::read_to_string(path).expect("test: the spec is readable");
    let tables = variable_tables(&page);
    let (_dir, db) = database();

    assert_eq!(
        tables.len(),
        2,
        "docs/VELESQL_SPEC.md has two Variable | Reads tables"
    );
    for (index, table) in tables.iter().enumerate() {
        let printed: Vec<(&str, &str)> = table
            .iter()
            .map(|(variable, reads)| (variable.as_str(), reads.as_str()))
            .collect();
        let held: Vec<(&str, &str)> = CLAIMS
            .iter()
            .map(|claim| (claim.variable, claim.cells[index]))
            .collect();
        assert_eq!(
            printed, held,
            "Variable | Reads table {index} of docs/VELESQL_SPEC.md"
        );
    }
    for claim in &CLAIMS {
        (claim.holds)(&db);
    }
}
